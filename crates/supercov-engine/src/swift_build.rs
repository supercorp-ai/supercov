//! Readies a Swift package of the copy for a build with probes in it.
//!
//! The package's sources are rewritten where they stand and its manifest gets
//! three more targets, so SwiftPM builds and tests it as it would the project
//! itself. Nobody can say of every Swift whether a probe can stand in it: what
//! the compiler refuses is taken out again, by itself, and remembered.
//!
//! All of it is done by the `swift` that stands in for the toolchain's
//! (`crate::swift_tools`), as often as a command starts one. What it knows of
//! a package it keeps beside the package's evidence, for the next build and
//! for the run that reads what the tests reached.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{IsTerminal as _, PipeReader};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::csharp_tools::{failed, short};
use crate::fault_fs as fs;
use crate::fault_process::Launch as _;
use crate::swift_command::{Launch, Traits};
use crate::swift_project::MANIFEST;
use crate::swift_tools::{
    CLIENT_VARIABLE, COPY_VARIABLE, HOME_VARIABLE, LINES_VARIABLE, PASS_VARIABLE, Toolchain,
    environment_of, found, text_of, version,
};

/// Where the copy keeps what builds of its packages leave.
pub(crate) const STATE: &str = ".supercov/swift";

/// Where a package has Supercov's targets: SwiftPM looks for no sources in a
/// directory that is hidden.
const OURS: &str = ".supercov-swift";

/// Said to begin what is added to a manifest.
const ADDED: &str = "\n// Added by Supercov, in its copy of the project only.\n";

/// Names the runtime for Swift.
pub(crate) const MAP: &str = concat!(
    "module SupercovRuntime { header \"sc.h\" export * }\n",
    "module SupercovTestSupport { header \"sc_testing.h\" export * }\n",
);

/// The first number a probe has: the runtime keeps those before it.
const FIRST: u32 = 16;

/// How often the compiler may refuse something before the build is given up.
const ATTEMPTS: usize = 40;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Package {
    /// Whether it is an Xcode project.
    #[serde(default)]
    pub(crate) is_project: bool,
    /// The package's directory in the copy, `/`-separated.
    pub(crate) directory: String,
    /// The directory it was last built in, from the copy's.
    pub(crate) output: String,
    /// What the description below is of.
    pub(crate) described: String,
    /// What the last build that ended well was of.
    built: String,
    /// For an Xcode project, whose build is of more than its Swift: all the
    /// other files there, by when they were written.
    #[serde(default)]
    pub(crate) around: String,
    /// Sources compiled without switches in a mutation build.
    #[serde(default)]
    plain: String,
    /// Sources whose bodies Swift can compile into another module.
    #[serde(default)]
    clients: String,
    pub(crate) targets: Vec<Target>,
    /// What the compiler said of each configuration asked for, by its words.
    facts: BTreeMap<String, Value>,
    /// The sources with probes in them, by their paths in the copy.
    pub(crate) files: BTreeMap<String, Source>,
    /// The methods that XCTest may run, by the tests' files.
    pub(crate) cases: BTreeMap<String, Cases>,
    /// Everything that is not as the project has it, and what it was.
    pub(crate) written: BTreeMap<String, Written>,
    /// The edits of each file that the compiler refused.
    refused: BTreeMap<String, Refused>,
    pub(crate) next: u32,
    /// How long its builds took, in milliseconds.
    pub(crate) took: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Target {
    pub(crate) name: String,
    pub(crate) module: String,
    /// `library`, `executable`, `macro`, `test` and so on.
    pub(crate) kind: String,
    pub(crate) swift: bool,
    /// The words that say which code of it is compiled.
    pub(crate) words: Vec<String>,
    /// By their paths in the copy.
    pub(crate) sources: Vec<String>,
}

impl Target {
    /// Whether it is the project's own code. A macro's runs in the compiler,
    /// and in the tests that expand it themselves.
    fn is_measured(&self) -> bool {
        self.swift && matches!(self.kind.as_str(), "library" | "executable" | "macro")
    }
    pub(crate) fn is_tests(&self) -> bool {
        self.swift && self.kind == "test"
    }
}

/// Edits are named by where they are, which is so in one text only, and for
/// one version of the rewriter.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Refused {
    of: String,
    /// Each with what the compiler said of it.
    edits: BTreeMap<String, String>,
}

/// A file in the place of the project's own, by the digests of the two.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Written {
    from: String,
    to: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Source {
    pub(crate) base: u32,
    room: u32,
    pub(crate) slots: u32,
    pub(crate) records: Records,
    /// In the order of their numbers.
    pub(crate) mutants: Vec<Mutant>,
    groups: Vec<String>,
    places: Vec<(usize, usize)>,
    /// Whether another file may be rewritten otherwise for what this one
    /// declares.
    declares: bool,
    /// What it was rewritten from and without.
    #[serde(default)]
    of: String,
}

/// What the rewriter found in a file: places in bytes, and probes counted from
/// the file's first (`runtime/swift/rewriter/Coverage.swift`).
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Records {
    pub(crate) functions: Vec<Function>,
    pub(crate) statements: Vec<Statement>,
    pub(crate) branches: Vec<Branch>,
    pub(crate) decisions: Vec<Decision>,
    pub(crate) limits: Vec<Limit>,
}

/// A change that a test should notice, and what became of it in this build
/// (`runtime/swift/rewriter/Mutants.swift`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Mutant {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
    pub(crate) text: String,
    /// The mark that says its code ran.
    pub(crate) by: u32,
    pub(crate) placed: bool,
    /// Whether it is itself what the compiler refused.
    pub(crate) refused: bool,
    /// Whether this change is inside a guard condition.
    #[serde(default)]
    pub(crate) guarded: bool,
}

impl Mutant {
    /// The name of the edit that puts it into its file.
    fn edit(&self) -> String {
        format!("m:{}:{}:{}", self.start, self.end, self.name)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Function {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
    pub(crate) by: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Statement {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) by: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Branch {
    pub(crate) kind: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) arms: Vec<Arm>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Arm {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) by: Vec<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Decision {
    pub(crate) kind: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) conditions: Vec<(usize, usize)>,
    pub(crate) ends: Vec<End>,
    pub(crate) yes: Vec<u32>,
    pub(crate) no: Vec<u32>,
}

/// A way through a decision: what each condition was, or -1 for one that was
/// not looked at.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct End {
    pub(crate) by: Vec<u32>,
    pub(crate) outcome: bool,
    pub(crate) values: Vec<i8>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Limit {
    pub(crate) kind: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) reason: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Cases {
    of: String,
    pub(crate) found: Vec<Case>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Case {
    #[serde(rename = "type")]
    pub(crate) class: String,
    pub(crate) method: String,
    pub(crate) line: usize,
}

#[derive(Deserialize)]
struct Answer {
    next: u32,
    files: Vec<Source>,
    cases: Vec<Vec<Case>>,
}

/// The modules that `canImport` finds on this system, and that no directory
/// of the toolchain names.
#[cfg(target_os = "macos")]
const OF_THE_SYSTEM: &[&str] = &[
    "AppKit",
    "Combine",
    "CoreFoundation",
    "CoreGraphics",
    "CryptoKit",
    "Darwin",
    "ObjectiveC",
    "Security",
    "SwiftUI",
    "os",
];
#[cfg(not(target_os = "macos"))]
const OF_THE_SYSTEM: &[&str] = &["Glibc"];

pub(crate) fn digest(bytes: &[u8]) -> String {
    short(Sha256::new_with_prefix(bytes))
}

/// A caller can contain the implementation itself, even in a debug build.
/// Check the attribute names without @ to allow whitespace or comments.
fn compiled_by_clients(bytes: &[u8]) -> bool {
    [
        "_alwaysEmitIntoClient",
        "inlinable",
        "_transparent",
        "backDeployed",
        "_backDeploy",
    ]
    .iter()
    .any(|name| memchr::memmem::find(bytes, name.as_bytes()).is_some())
}

/// `path` without the parts that lead back.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

/// Where the copy keeps what it knows of the package in `directory`.
pub(crate) fn place_of(copy: &Path, directory: &str) -> PathBuf {
    let name = match directory {
        "" => "root".to_owned(),
        directory => digest(directory.as_bytes()),
    };
    copy.join(STATE).join(name)
}

/// The directories that the builds of a copy keep what they know in, one for
/// each package.
fn places_in(copy: &Path) -> Vec<PathBuf> {
    // fault-site: swift-build.packages-of
    let entries = fs::read_dir(copy.join(STATE)).into_iter().flatten();
    let places = entries.flatten().map(|entry| entry.path());
    let mut places = places.collect::<Vec<_>>();
    places.sort();
    places
}

/// The packages that the builds of a copy left something of, each with the
/// directory it is kept in.
pub(crate) fn packages_of(copy: &Path) -> Vec<(PathBuf, Package)> {
    places_in(copy)
        .into_iter()
        .filter_map(|place| {
            let state = fs::read(place.join("state.json")).ok()?;
            Some((place, serde_json::from_slice(&state).ok()?))
        })
        .collect()
}

/// Names the files that a build which failed put back.
const UNDONE: &str = "undone.json";

/// What the builds of a copy left in it: that is of no use to the project.
pub(crate) struct Outputs {
    copy: PathBuf,
    written: BTreeSet<PathBuf>,
    directories: Vec<PathBuf>,
}

impl Outputs {
    pub(crate) fn of(copy: &Path) -> Self {
        let mut outputs = Self {
            copy: copy.to_owned(),
            written: BTreeSet::new(),
            directories: Vec::new(),
        };
        for (_, package) in packages_of(copy) {
            outputs
                .written
                .extend(package.written.keys().map(PathBuf::from));
            let directory = Path::new(&package.directory);
            outputs.directories.push(directory.join(OURS));
            outputs.directories.push(PathBuf::from(package.output));
        }
        for place in places_in(copy) {
            let undone = fs::read(place.join(UNDONE)).unwrap_or_default();
            let undone = serde_json::from_slice::<Vec<PathBuf>>(&undone);
            outputs.written.extend(undone.unwrap_or_default());
        }
        outputs
    }

    pub(crate) fn hold(&self, path: &Path) -> bool {
        let mut directories = self.directories.iter();
        // A package that was not measured is built too.
        let mut around = path.ancestors().filter(|it| !it.as_os_str().is_empty());
        self.written.contains(path)
            // What the dependencies of the run are read from: returned, it
            // would make the run that wrote it stale.
            || path.file_name() == Some("Package.resolved".as_ref())
            || directories
                .any(|directory| !directory.as_os_str().is_empty() && path.starts_with(directory))
            || around.any(|directory| crate::swift_project::is_output(&self.copy.join(directory)))
    }
}

/// The directory of `place` that the processes of a run write to.
pub(crate) fn evidence_in(place: &Path) -> PathBuf {
    place.join("evidence")
}

/// Whether a file has the text whose digest is `of`.
fn is(file: &Path, of: &str) -> bool {
    fs::read(file).is_ok_and(|bytes| digest(&bytes) == of)
}

/// Gives a new copy what the one before it had built, and each file that was
/// rewritten there from what the project still has.
pub(crate) fn carry(replaced: &Path, copy: &Path) {
    // What cannot be moved is made again.
    let _ = fs::create_dir_all(copy.join(".supercov"));
    let _ = fs::rename(replaced.join(STATE), copy.join(STATE));
    for (place, package) in packages_of(copy) {
        // What the last run recorded is not of the next.
        let _ = fs::remove_dir_all(evidence_in(&place));
        let unchanged = package.written.iter().filter(|(path, written)| {
            is(&copy.join(path), &written.from) && is(&replaced.join(path), &written.to)
        });
        for (path, _) in unchanged {
            let _ = fs::rename(replaced.join(path), copy.join(path));
        }
        for directory in [&package.output, &format!("{}/{OURS}", package.directory)] {
            let directory = directory.trim_start_matches('/');
            let _ = fs::rename(replaced.join(directory), copy.join(directory));
        }
    }
}

/// What a build said, in failing where it is an error.
type Said = Result<Vec<u8>, Vec<u8>>;

/// A package while it is readied.
pub(crate) struct Build<'a> {
    pub(crate) copy: &'a Path,
    pub(crate) launch: &'a Launch,
    pub(crate) toolchain: &'a Toolchain,
    home: &'a Path,
    /// Where the command runs.
    pub(crate) from: &'a Path,
    /// Where the package is kept, and where it is.
    pub(crate) place: PathBuf,
    directory: PathBuf,
    pub(crate) package: Package,
    /// Whether to say how decisions came out, and not only what ran.
    branches: bool,
    /// For a mutation pass, the files to put switches in.
    mutants: Option<BTreeSet<String>>,
    /// Whether the command may build what was edited.
    leaves: bool,
}

/// A package that was built, for whoever runs its tests.
pub(crate) struct Built {
    pub(crate) copy: PathBuf,
    pub(crate) launch: Launch,
    pub(crate) toolchain: Toolchain,
    /// Where the command runs.
    pub(crate) from: PathBuf,
    /// Where the package is kept.
    pub(crate) place: PathBuf,
    pub(crate) package: Package,
    /// Whether the command is to build it.
    left: bool,
}

impl Package {
    /// What a build now would be of.
    pub(crate) fn state(&self) -> String {
        let mut state = Sha256::new();
        state.update(&self.described);
        state.update(&self.around);
        state.update(&self.plain);
        state.update(&self.clients);
        for source in self.files.values() {
            state.update(&source.of);
        }
        for cases in self.cases.values() {
            state.update(&cases.of);
        }
        short(state)
    }

    fn save(&self, place: &Path) -> Result<(), String> {
        let state = serde_json::to_vec(self).expect("plain data serializes");
        write(&place.join("state.json"), &state)
    }

    /// What the compiler said of a mutant that it refused.
    pub(crate) fn said_of(&self, file: &str, mutant: &Mutant) -> Option<&str> {
        let refused = self.refused.get(file);
        let said = refused.and_then(|refused| refused.edits.get(&mutant.edit()));
        said.map(String::as_str)
    }
}

impl Build<'_> {
    fn local(&self, path: &Path) -> Option<String> {
        let local = path.strip_prefix(self.copy).ok()?.to_str()?;
        Some(local.to_owned())
    }

    /// The file as the project has it.
    fn authored(&self, path: &str) -> PathBuf {
        self.place.join("authored").join(path)
    }

    /// The bytes that the project, or the command itself, has at `path`: what
    /// Supercov wrote there is not that.
    fn bytes(&self, path: &str) -> Result<Vec<u8>, String> {
        let file = self.copy.join(path);
        // fault-site: swift-build.bytes
        let bytes = fs::read(&file).map_err(|error| failed(&file, error))?;
        let ours = self.package.written.get(path);
        if ours.is_none_or(|written| written.to != digest(&bytes)) {
            return Ok(bytes);
        }
        let file = self.authored(path);
        fs::read(&file).map_err(|error| failed(&file, error))
    }

    /// Keeps the project's own file of a path that is about to be written to.
    fn keep(&mut self, path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let kept = self.authored(path);
        write(&kept, bytes)?;
        let written = Written {
            from: digest(bytes),
            to: String::new(),
        };
        self.package.written.insert(path.to_owned(), written);
        // A link would have what it leads to written to.
        let _ = fs::remove_file(self.copy.join(path));
        Ok(kept)
    }

    /// Has every file here be the project's own or this build's: the same code
    /// may be built by `swift test` and by Xcode, and each rewrites it.
    fn claim(&mut self) -> Result<(), String> {
        let mut others = packages_of(self.copy);
        others.retain(|(place, _)| *place != self.place);
        if others.is_empty() {
            return Ok(());
        }
        let theirs = others.iter().flat_map(|(place, other)| {
            let written = other.written.iter();
            written.map(move |(path, written)| (place.join("authored").join(path), path, written))
        });
        let theirs = theirs.map(|(authored, path, it)| (authored, self.copy.join(path), it));
        let mut theirs = theirs.filter(|(_, file, written)| is(file, &written.to));
        theirs.try_for_each(|(authored, file, _)| {
            // fault-site: swift-build.claim
            let copied = fs::copy(authored, &file);
            copied.map(drop).map_err(|error| failed(&file, error))
        })?;
        // What another build put back is written to again.
        let package = &mut self.package;
        let given_up = |path: &String, written: &Written| is(&self.copy.join(path), &written.from);
        for (path, _) in package
            .written
            .extract_if(.., |path, it| given_up(path, it))
        {
            package.built.clear();
            if let Some(source) = package.files.get_mut(&path) {
                source.of.clear();
            }
        }
        Ok(())
    }

    /// Reads what the package is made of: from its manifest as the project has
    /// it, whose answer is kept for as long as that and its files are the same.
    fn describe(&mut self) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        if let Some(project) = &self.launch.project {
            return self.describe_project(project);
        }
        let manifests = self.manifests();
        let mut seen = Sha256::new();
        seen.update(version());
        seen.update(&self.toolchain.identity);
        seen.update(format!("{:?}", self.launch.options));
        let texts = manifests.iter().map(|manifest| self.bytes(manifest));
        let texts = texts.collect::<Result<Vec<_>, _>>()?;
        texts.iter().for_each(|text| seen.update(text));
        let resolved = self.directory.join("Package.resolved");
        seen.update(fs::read(resolved).unwrap_or_default());
        files_below(&self.directory, &mut |file| {
            seen.update(file.as_os_str().as_encoded_bytes());
        });
        let seen = short(seen);
        if seen == self.package.described {
            return Ok(());
        }
        let mut texts = manifests.iter().zip(&texts);
        texts.try_for_each(|(manifest, text)| write(&self.copy.join(manifest), text))?;
        let asked = |last: &[&str]| {
            let place = self.launch.place.iter().map(String::as_str);
            let arguments = std::iter::once("package").chain(place);
            let arguments = arguments.chain(last.iter().copied()).collect::<Vec<_>>();
            let output = self
                .toolchain
                .run("swift", &arguments, Some(self.from))?
                .stdout;
            // SwiftPM may say something before its answer.
            let start = output.iter().position(|byte| *byte == b'{');
            serde_json::from_slice::<Value>(&output[start.unwrap_or_default()..])
                .map_err(|error| format!("swift package {}: {error}", last[0]))
        };
        let (described, dumped) = crate::threads::both(
            || asked(&["describe", "--type", "json"]),
            || asked(&["dump-package"]),
        );
        self.package.targets = self.targets(&described?, &dumped?);
        self.package.described = seen;
        Ok(())
    }

    fn manifests(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.directory).into_iter().flatten();
        let mut names = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.starts_with("Package") && name.ends_with(".swift"))
            .filter_map(|name| self.local(&self.directory.join(name)))
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    fn targets(&self, described: &Value, dumped: &Value) -> Vec<Target> {
        let traits = self.traits(dumped);
        let modes = strings(&dumped["swiftLanguageVersions"]);
        let tools = dumped["toolsVersion"]["_version"].as_str();
        let tools = tools.and_then(|version| version.split('.').next());
        let mode = modes
            .into_iter()
            .max_by_key(|mode| numbers(mode))
            .unwrap_or_else(|| tools.unwrap_or("5").to_owned());
        let settings = |name: &str| {
            let mut targets = dumped["targets"].as_array().into_iter().flatten();
            let target = targets.find(|target| target["name"] == name);
            target.and_then(|target| target["settings"].as_array())
        };
        let text = |target: &Value, key: &str| target[key].as_str().unwrap_or_default().to_owned();
        let targets = described["targets"].as_array().into_iter().flatten();
        targets
            .map(|target| {
                let name = text(target, "name");
                let directory = self.directory.join(text(target, "path"));
                let sources = strings(&target["sources"]).into_iter();
                let sources =
                    sources.filter_map(|source| self.local(&plain(&directory.join(source))));
                Target {
                    module: text(target, "c99name"),
                    kind: text(target, "type"),
                    swift: target["module_type"] == "SwiftTarget",
                    words: self.words(settings(&name).map_or(&[], Vec::as_slice), &traits, &mode),
                    sources: sources.collect(),
                    name,
                }
            })
            .collect()
    }

    /// The traits that are on. Each is also a condition that `#if` can ask
    /// for.
    fn traits(&self, dumped: &Value) -> BTreeSet<String> {
        let all = dumped["traits"].as_array().into_iter().flatten();
        let all = all.map(|one| {
            let name = one["name"].as_str().unwrap_or_default().to_owned();
            (name, strings(&one["enabledTraits"]))
        });
        let mut all = all.collect::<BTreeMap<_, _>>();
        let by_default = all.remove("default").unwrap_or_default();
        let mut left = match &self.launch.traits {
            Traits::All => all.keys().cloned().collect(),
            Traits::Default => by_default,
            Traits::Only(names) => names
                .iter()
                .flat_map(|name| match name.as_str() {
                    "default" | "defaults" => by_default.clone(),
                    name => vec![name.to_owned()],
                })
                .collect(),
        };
        let mut on = BTreeSet::new();
        while let Some(name) = left.pop() {
            left.extend(all.remove(&name).unwrap_or_default());
            on.insert(name);
        }
        on
    }

    /// What the compiler is told of a target that decides which of its code is
    /// compiled.
    fn words(&self, settings: &[Value], traits: &BTreeSet<String>, mode: &str) -> Vec<String> {
        let mut words = vec!["SWIFT_PACKAGE".to_owned()];
        if !self.launch.release {
            words.push("DEBUG".into());
        }
        // SwiftPM's newer build engine is Xcode's, and says so everywhere.
        if !self.launch.native && self.toolchain.version >= (6, 4) {
            words.push("Xcode".into());
        }
        words.extend(traits.iter().cloned());
        let mut words = words
            .into_iter()
            .flat_map(|name| ["-D".to_owned(), name])
            .collect::<Vec<_>>();
        let mut mode = mode.to_owned();
        let configuration = if self.launch.release {
            "release"
        } else {
            "debug"
        };
        for setting in settings {
            let when = &setting["condition"];
            let platforms = strings(&when["platformNames"]);
            let of = strings(&when["traits"]);
            if !platforms.is_empty() && !platforms.iter().any(|name| name == std::env::consts::OS)
                || when["config"]
                    .as_str()
                    .is_some_and(|name| name != configuration)
                || !of.is_empty() && !of.iter().any(|name| traits.contains(name))
            {
                continue;
            }
            let Some((kind, value)) = setting["kind"]
                .as_object()
                .and_then(|kind| kind.iter().next())
            else {
                continue;
            };
            let value = if value.is_object() {
                &value["_0"]
            } else {
                value
            };
            let one = value.as_str().unwrap_or_default().to_owned();
            match kind.as_str() {
                "define" => words.extend(["-D".into(), one]),
                "enableExperimentalFeature" => {
                    words.extend(["-enable-experimental-feature".into(), one]);
                }
                "enableUpcomingFeature" => words.extend(["-enable-upcoming-feature".into(), one]),
                "swiftLanguageMode" | "swiftLanguageVersion" => mode = one,
                "unsafeFlags" => words.extend(telling(&strings(value))),
                _ => {}
            }
        }
        words.extend(telling(&self.launch.compiler));
        words.extend(["-swift-version".into(), mode]);
        words
    }

    /// The compiler's own answers to what `#if` may ask, for each of the
    /// `words` that targets are compiled with.
    fn ask(&mut self) -> Result<(), String> {
        let targets = self.package.targets.iter().filter(|it| it.is_measured());
        let words = targets.clone().map(|target| &target.words);
        let words = words.collect::<BTreeSet<_>>();
        let mut facts = BTreeMap::new();
        let mut names = None;
        for words in words {
            let key = words.join(" ");
            let known = self.package.facts.remove(&key);
            let mut asked = vec!["-frontend", "-print-static-build-config"];
            asked.extend(words.iter().map(String::as_str));
            let told = || {
                let output = self.toolchain.run("swiftc", &asked, None).ok()?;
                serde_json::from_slice(&output.stdout).ok()
            };
            // One that was told holds for any source, and one that was asked
            // for holds for the names that the sources had then.
            let known = known.filter(|known| known["asked"].is_null()).or_else(told);
            let known = match known {
                Some(known) => known,
                None => {
                    let paths = targets.clone().flat_map(|target| &target.sources);
                    let names = names.get_or_insert_with(|| {
                        let texts = paths.filter_map(|path| self.bytes(path).ok());
                        texts
                            .flat_map(|text| crate::swift_facts::asked_of(&text))
                            .collect()
                    });
                    crate::swift_facts::ask(self.toolchain, &self.place, words, names)?
                }
            };
            facts.insert(key, known);
        }
        self.package.facts = facts;
        Ok(())
    }

    /// What `canImport` may answer yes to.
    fn modules(&self) -> Vec<String> {
        let targets = self.package.targets.iter();
        let mut found = targets
            .map(|target| target.module.clone())
            .collect::<BTreeSet<_>>();
        #[cfg(target_os = "macos")]
        if self.launch.project.is_some() {
            found.extend(self.project_modules());
            return found.into_iter().collect();
        }
        let common = [
            "Dispatch",
            "Foundation",
            "Swift",
            "Testing",
            "XCTest",
            "_Concurrency",
        ];
        found.extend(
            OF_THE_SYSTEM
                .iter()
                .chain(&common)
                .map(|name| (*name).to_owned()),
        );
        for directory in &self.toolchain.modules {
            let entries = fs::read_dir(directory).into_iter().flatten().flatten();
            let names = entries.map(|entry| entry.file_name().to_string_lossy().into_owned());
            found.extend(names.filter_map(|name| {
                let name = name.strip_suffix(".swiftmodule");
                name.map(str::to_owned)
            }));
        }
        found.into_iter().collect()
    }

    /// Puts probes into every file that has changed, or whose refused edits
    /// have.
    fn rewrite(&mut self, rewriter: &Path) -> Result<(), String> {
        let configurations = self.package.facts.keys().cloned().collect::<Vec<_>>();
        let mut files = Vec::new();
        let mut jobs = Vec::new();
        let mut others = Vec::new();
        // What another version of the rewriter wrote is written again.
        let version = version();
        let targets = std::mem::take(&mut self.package.targets);
        let mut kept = BTreeSet::new();
        let mut plain = Sha256::new();
        let mut clients = None;
        for target in targets.iter().filter(|target| target.is_measured()) {
            let words = target.words.join(" ");
            let configuration = configurations.iter().position(|known| *known == words);
            for path in &target.sources {
                let bytes = self.bytes(path)?;
                let from = digest(&bytes);
                if compiled_by_clients(&bytes) {
                    let state = clients.get_or_insert_with(Sha256::new);
                    state.update(digest(path.as_bytes()));
                    state.update(&from);
                }
                if self
                    .mutants
                    .as_ref()
                    .is_some_and(|files| !files.contains(path))
                {
                    // The rewriter still needs their operator declarations
                    // and type information, even though Swift builds them as is.
                    others.push(self.copy.join(path));
                    plain.update(digest(path.as_bytes()));
                    plain.update(from);
                    continue;
                }
                let refused = self.package.refused.get(path);
                let refused = refused.filter(|refused| refused.of == format!("{version} {from}"));
                let refused =
                    refused.map(|refused| refused.edits.keys().cloned().collect::<Vec<_>>());
                let mode = (self.branches, self.mutants.is_some());
                let of =
                    digest(format!("{version} {from} {words} {refused:?} {mode:?}").as_bytes());
                kept.insert(path.clone());
                let known = self.package.files.get(path);
                if let Some(known) = known.filter(|known| known.of == of) {
                    if known.declares {
                        others.push(self.authored(path));
                    }
                    continue;
                }
                let (base, room) = known.map_or((0, 0), |known| (known.base, known.room));
                let skip = refused.unwrap_or_default();
                jobs.push(json!({
                    "from": self.keep(path, &bytes)?,
                    "to": self.copy.join(path),
                    "config": configuration,
                    "base": base,
                    "room": room,
                    "skip": skip,
                }));
                files.push((path.clone(), from, of));
            }
        }
        if self.mutants.is_some() {
            self.package.plain = short(plain);
        }
        self.package.clients = clients.map(short).unwrap_or_default();
        // Where the compiler refused edits of a file before, it may again.
        self.leaves &= !files.iter().any(|(path, ..)| {
            let refused = self.package.refused.get(path);
            refused.is_some_and(|refused| !refused.edits.is_empty())
        });
        // Files that have gone, or are no longer measured.
        self.package.files.retain(|path, _| kept.contains(path));
        self.package.refused.retain(|path, _| kept.contains(path));
        let mut tests = Vec::new();
        let mut cases = BTreeMap::new();
        for path in targets
            .iter()
            .filter(|target| target.is_tests())
            .flat_map(|target| &target.sources)
        {
            let of = format!("{version} {}", digest(&self.bytes(path)?));
            match self.package.cases.remove(path) {
                Some(known) if known.of == of => {
                    cases.insert(path.clone(), known);
                }
                _ => tests.push((path.clone(), of)),
            }
        }
        self.package.cases = cases;
        self.package.targets = targets;
        if jobs.is_empty() && tests.is_empty() {
            return Ok(());
        }
        let job = json!({
            "files": jobs,
            "branches": self.branches,
            "mutants": self.mutants.is_some(),
            "configs": self.package.facts.values().collect::<Vec<_>>(),
            "modules": self.modules(),
            "others": others,
            "tests": tests.iter().map(|(path, _)| self.copy.join(path)).collect::<Vec<_>>(),
            "next": self.package.next.max(FIRST),
        });
        let (asked, answered) = (self.place.join("job.json"), self.place.join("answer.json"));
        write(&asked, job.to_string().as_bytes())?;
        let words = [&asked, &answered].map(|path| path.display().to_string());
        self.toolchain.run(
            &rewriter.display().to_string(),
            &words.each_ref().map(String::as_str),
            None,
        )?;
        // fault-site: swift-build.answer
        let answer = fs::read(&answered)
            .and_then(|answer| Ok(serde_json::from_slice::<Answer>(&answer)?))
            .map_err(|error| failed(&answered, error))?;
        self.package.next = answer.next;
        for ((path, from, of), mut source) in files.into_iter().zip(answer.files) {
            let file = self.copy.join(&path);
            // fault-site: swift-build.rewritten
            let to = digest(&fs::read(&file).map_err(|error| failed(&file, error))?);
            source.of = of;
            self.package
                .written
                .insert(path.clone(), Written { from, to });
            self.package.files.insert(path, source);
        }
        for ((path, of), found) in tests.into_iter().zip(answer.cases) {
            self.package.cases.insert(path, Cases { of, found });
        }
        Ok(())
    }

    /// The runtime's own settings, and its header with a function for each
    /// number.
    pub(crate) fn numbers_and_folder(&self) -> (String, String) {
        // One function for each number is in a header that everything waits
        // for: it is another only once a thousand more are needed.
        let slots = self.package.next.max(FIRST).next_multiple_of(1024);
        let hits = (0..slots)
            .map(|at| {
                let kind = if at < 4096 { "LOW" } else { "HIGH" };
                format!("SC_{kind}({at})\n")
            })
            .collect::<String>();
        let folder = evidence_in(&self.place);
        let settings = format!("#define SC_SLOTS {slots}\n#define SC_FOLDER {folder:?}\n");
        (settings, hits)
    }

    /// The runtime, and the manifest's targets for it. The project's own
    /// targets get no file.
    fn furnish(&mut self) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        if self.launch.project.is_some() {
            return self.furnish_project();
        }
        let (settings, hits) = self.numbers_and_folder();
        let ours = self.directory.join(OURS);
        for (path, text) in [
            ("Runtime/include/sc.h", text_of("sc.h")),
            ("Runtime/include/sc_testing.h", text_of("sc_testing.h")),
            ("Runtime/include/sc_hits.h", &hits),
            ("Runtime/include/module.modulemap", MAP),
            ("Runtime/sc.c", text_of("sc.c")),
            ("Runtime/sc_config.h", &settings),
            (
                "Probes/SupercovProbes.swift",
                text_of("SupercovProbes.swift"),
            ),
            ("Tests/SupercovTests.swift", text_of("SupercovTests.swift")),
        ] {
            write(&ours.join(path), text.as_bytes())?;
        }
        let names = |of: fn(&Target) -> bool| {
            let targets = self.package.targets.iter().filter(|target| of(target));
            let names = targets.map(|target| &target.name).collect::<Vec<_>>();
            serde_json::to_string(&names).expect("names serialize")
        };
        // SwiftPM can miss a body-only change in another module. Make that
        // change an input to the compiler for callers, including the tests.
        let clients = match self.package.clients.as_str() {
            "" => String::new(),
            key => format!(r#", "-D__SUPERCOV_CLIENT_{key}""#),
        };
        let added = format!(
            r#"{ADDED}for target in package.targets where {all}.contains(target.name) {{
  target.dependencies += ["SupercovProbes", "SupercovRuntime"]
  target.swiftSettings = (target.swiftSettings ?? []) + [.unsafeFlags(["-no-warnings-as-errors", "-index-ignore-system-modules", "-index-ignore-clang-modules"{clients}])]
}}
for target in package.targets where {tests}.contains(target.name) {{
  target.dependencies += ["SupercovTests"]
}}
package.targets += [
  .target(name: "SupercovRuntime", path: "{OURS}/Runtime", publicHeadersPath: "include", cSettings: [.unsafeFlags(["-O2"])]),
  .target(name: "SupercovProbes", dependencies: ["SupercovRuntime"], path: "{OURS}/Probes", swiftSettings: [.unsafeFlags(["-enable-experimental-feature", "BuiltinModule"])]),
  .target(name: "SupercovTests", dependencies: ["SupercovRuntime"], path: "{OURS}/Tests"),
]
"#,
            all = names(|target| target.is_measured() || target.is_tests()),
            tests = names(Target::is_tests),
        );
        for manifest in self.manifests() {
            let bytes = self.bytes(&manifest)?;
            let text = [&settable(&bytes), added.as_bytes()].concat();
            let written = Written {
                from: digest(&bytes),
                to: digest(&text),
            };
            if self.package.written.get(&manifest) != Some(&written) {
                self.keep(&manifest, &bytes)?;
            }
            write(&self.copy.join(&manifest), &text)?;
            self.package.written.insert(manifest, written);
        }
        Ok(())
    }

    /// The command that builds all that the user's own is about to.
    fn build_command(&self) -> (&'static str, Vec<String>) {
        #[cfg(target_os = "macos")]
        if let Some(project) = &self.launch.project {
            return ("xcodebuild", self.words_of_build(project).1);
        }
        let tests = self.launch.tests.then(|| "--build-tests".to_owned());
        let words = std::iter::once("build".to_owned()).chain(tests);
        let words = words.chain(self.launch.options.iter().cloned());
        ("swift", words.collect())
    }

    /// Builds the package and takes out what the compiler refuses, until it
    /// builds. What the build said comes back where it does not: then the
    /// project itself does not compile, or was not told how.
    fn build(&mut self, rewriter: &Path) -> Result<Said, String> {
        let before = self.package.refused.clone();
        let mut errors = BTreeMap::new();
        let (program, words) = self.build_command();
        let words = words.iter().map(String::as_str).collect::<Vec<_>>();
        let mut attempts = 0;
        loop {
            let mut command = Command::new(found(&self.toolchain.environment, program));
            let environment = self.toolchain.environment.iter();
            command
                .args(&words)
                .env_clear()
                .envs(environment.map(|(name, value)| (name, value)))
                .current_dir(self.from)
                .stdin(Stdio::null());
            let output = command
                // fault-site: swift-build.build
                .launch_output()
                .map_err(|error| format!("{program} build: {error}"))?;
            let said = [output.stdout, output.stderr].concat();
            if output.status.success() {
                return Ok(Ok(said));
            }
            let blamed = self.blame(&without_colours(&said), &mut errors);
            if attempts == ATTEMPTS || !blamed {
                // The project's own mistake says nothing of the edits.
                self.package.refused = before;
                return Ok(Err(said));
            }
            self.rewrite(rewriter)?;
            attempts += 1;
        }
    }

    /// Notes the edits that the compiler's errors point into, the innermost of
    /// each: whether there are any. `errors` counts how often each was seen:
    /// one that stays when two edits have gone is of the project itself, or
    /// of all that is around it.
    fn blame(&mut self, said: &str, errors: &mut BTreeMap<(String, String), usize>) -> bool {
        let mut any = false;
        let mut seen = BTreeSet::new();
        // Places where something smaller than a whole body was at fault, and
        // the bodies where nothing was.
        let (mut small, mut bodies) = (Vec::new(), Vec::new());
        for (path, line, column, message) in said.lines().filter_map(error_in) {
            let Some(path) = self.named(path) else {
                continue;
            };
            let Some(source) = self.package.files.get(&path) else {
                continue;
            };
            if !seen.insert((path.clone(), line, column)) {
                continue;
            }
            let times = errors
                .entry((path.clone(), format!("{line} {message}")))
                .or_default();
            *times += 1;
            let bytes = fs::read(self.copy.join(&path)).unwrap_or_default();
            let at = offset_of(&bytes, line, column);
            let of = format!("{} {}", version(), self.package.written[&path].from);
            let refused = self.package.refused.entry(path.clone()).or_default();
            if refused.of != of {
                *refused = Refused {
                    of,
                    edits: BTreeMap::new(),
                };
            }
            let around = source.groups.iter().zip(&source.places);
            let around = around.filter(|(_, (start, end))| *start <= at && at <= *end);
            let mut around = around
                .filter(|(name, _)| !refused.edits.contains_key(*name))
                .collect::<Vec<_>>();
            around.sort_by_key(|(_, (start, end))| end - start);
            if *times > 2 {
                any |= !around.is_empty();
                let names = around
                    .iter()
                    .map(|(name, _)| ((*name).clone(), message.to_owned()));
                refused.edits.extend(names);
                continue;
            }
            let Some((name, place)) = around.first() else {
                continue;
            };
            if name.starts_with("f:") {
                bodies.push((path, (*name).clone(), **place, message));
                continue;
            }
            refused.edits.insert((*name).clone(), message.to_owned());
            small.push((path, at));
            any = true;
        }
        // Where something in it was, the rest may be what followed from that.
        for (path, name, (start, end), message) in bodies {
            let explained = small
                .iter()
                .any(|(file, at)| *file == path && start <= *at && *at <= end);
            if !explained {
                let refused = self.package.refused.entry(path).or_default();
                any |= refused.edits.insert(name, message.to_owned()).is_none();
            }
        }
        any
    }

    /// The file of the copy that a tool names `path`.
    pub(crate) fn named(&self, path: &str) -> Option<String> {
        let path = Path::new(path);
        self.local(path)
            .or_else(|| self.local(&fs::canonicalize(path).ok()?))
    }

    /// Puts back every file as the project has it, and forgets the rest. One
    /// that is not as it was left is the project's already, and newer.
    fn undo(&self) {
        for (path, written) in &self.package.written {
            let file = self.copy.join(path);
            if written.to.is_empty() || is(&file, &written.to) {
                // What cannot be put back the build that comes next reports.
                let _ = fs::copy(self.authored(path), file);
            }
        }
        let _ = fs::remove_dir_all(self.directory.join(OURS));
        let _ = fs::remove_dir_all(&self.place);
        // They are newer than when the command began, and not by its doing.
        let undone = self.package.written.keys().collect::<Vec<_>>();
        let undone = serde_json::to_vec(&undone).expect("plain data serializes");
        let _ = write(&self.place.join(UNDONE), &undone);
    }

    fn can_start_tests(&self, os: &str) -> bool {
        os == "linux"
            && self.launch.tests
            && self.package.built.is_empty()
            && !self.toolchain.rewriter_directory(self.home).is_dir()
    }

    /// On Linux the test observer imports XCTest. Let SwiftPM compile it
    /// while swiftc builds the rewriter. No project target needs to build
    /// yet. The ordinary build below gets the final slot count and rebuilds
    /// the runtime if its headers changed. It also reports any build error.
    fn start_tests(&mut self) -> Result<(), String> {
        self.furnish()?;
        let mut words = vec!["build", "--target", "SupercovTests"];
        words.extend(self.launch.options.iter().map(String::as_str));
        let _ = self.toolchain.run("swift", &words, Some(self.from));
        Ok(())
    }

    /// Readies the package and builds it: whether it was built already, and
    /// what the build said. What the package is made of is known before it is
    /// built, and so are the edits the compiler refuses.
    fn all(&mut self, clock: Option<Instant>) -> Result<(bool, Said), String> {
        let ms = || clock.map_or(0.0, |time| time.elapsed().as_secs_f64() * 1000.0);
        self.claim()?;
        // The rewriter builds alongside package discovery and, on Linux,
        // the test observer. Only the later finish delays rewriting.
        let (toolchain, home) = (self.toolchain, self.home);
        let start = self.can_start_tests(std::env::consts::OS);
        let setup = ms();
        let ((rewriter, ready), asked) = crate::threads::both(
            || (toolchain.rewriter(home), ms()),
            || -> Result<_, String> {
                self.describe()?;
                self.ask()?;
                let discovered = ms();
                let prepared = if start {
                    self.start_tests()?;
                    ms()
                } else {
                    discovered
                };
                Ok((discovered, prepared))
            },
        );
        let (discovered, prepared) = asked?;
        let rewriter = rewriter?;
        let joined = ms();
        self.rewrite(&rewriter)?;
        let rewritten = ms();
        self.furnish()?;
        let furnished = ms();
        // Where nothing is new, the command's own build has nothing to refuse.
        let is_built = self.package.state() == self.package.built;
        // Little of an edit is ever refused, and the command builds what it
        // tests in the time that a build of its own takes to start.
        let left = !is_built && self.leaves && !self.package.built.is_empty();
        let built = if is_built || left {
            Ok(Vec::new())
        } else {
            let what = if self.mutants.is_some() {
                "its mutants"
            } else {
                "probes"
            };
            eprintln!("[supercov] building the copy with {what}");
            self.build(&rewriter)?
        };
        self.package.built = match built {
            Ok(_) if !left => self.package.state(),
            _ => String::new(),
        };
        self.leaves = left;
        if clock.is_some() {
            let done = ms();
            eprintln!(
                "[supercov] Swift build timings setup={setup:.1}ms parallel={:.1}ms \
                 (rewriter-ready={:.1}ms discovery={:.1}ms early-observer={start} observer={:.1}ms wait-for-rewriter={:.1}ms) \
                 rewrite={:.1}ms furnish={:.1}ms package-build={:.1}ms total={done:.1}ms",
                joined - setup,
                ready - setup,
                discovered - setup,
                prepared - discovered,
                (ready - prepared).max(0.0),
                rewritten - joined,
                furnished - rewritten,
                done - furnished,
            );
        }
        Ok((is_built || left, built))
    }
}

/// The words of `flags` that decide which code is compiled.
pub(crate) fn telling(flags: &[String]) -> Vec<String> {
    let mut words = Vec::new();
    let mut flags = flags.iter().filter(|flag| *flag != "-Xfrontend");
    while let Some(flag) = flags.next() {
        match flag.as_str() {
            "-Xcc" => drop(flags.next()),
            "-D" | "-enable-experimental-feature" | "-enable-upcoming-feature" => {
                words.push(flag.clone());
                words.extend(flags.next().cloned());
            }
            _ => {
                let name = flag.strip_prefix("-D");
                words.extend(
                    name.into_iter()
                        .flat_map(|name| ["-D".into(), name.to_owned()]),
                );
            }
        }
    }
    words
}

pub(crate) fn strings(value: &Value) -> Vec<String> {
    let values = value.as_array().into_iter().flatten();
    values
        .filter_map(|value| value.as_str().map(str::to_owned))
        .collect()
}

pub(crate) fn numbers(version: &str) -> Vec<u32> {
    let numbers = version.split('.');
    numbers
        .map(|number| number.parse().unwrap_or_default())
        .collect()
}

/// Writes a file only where it changes: nothing is compiled again for it.
pub(crate) fn write(file: &Path, text: &[u8]) -> Result<(), String> {
    if fs::read(file).is_ok_and(|before| before == text) {
        return Ok(());
    }
    // fault-site: swift-build.write
    fs::create_dir_all(file.parent().unwrap_or(file))
        .and_then(|()| fs::write(file, text))
        .map_err(|error| failed(file, error))
}

/// Every file of a package that SwiftPM may look at, in order.
pub(crate) fn files_below(directory: &Path, seen: &mut impl FnMut(&Path)) {
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    let mut entries = entries.collect::<Vec<_>>();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let hidden = entry.file_name().as_encoded_bytes().starts_with(b".");
        let path = entry.path();
        if hidden || crate::swift_project::is_output(&path) {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            files_below(&path, seen);
        } else {
            seen(&path);
        }
    }
}

/// What was said without the codes that a terminal takes for colours.
fn without_colours(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    let mut parts = said.split("\u{1b}[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let code = part.find(|letter: char| !(letter.is_ascii_digit() || letter == ';'));
        plain.push_str(code.map_or("", |end| {
            part[end..].strip_prefix('m').unwrap_or(&part[end..])
        }));
    }
    plain
}

/// The file, the line, the column and the words of an error the compiler
/// reports.
fn error_in(line: &str) -> Option<(&str, usize, usize, &str)> {
    let split = |mark| line.split_once(mark);
    let (place, message) = split(": error: ").or_else(|| split(": fatal error: "))?;
    let (place, column) = place.rsplit_once(':')?;
    let (path, line) = place.rsplit_once(':')?;
    let (line, column) = (line.parse().ok()?, column.parse().ok()?);
    // Now and then Swift 6.4 does not end the line that says how far it is:
    // `[7 / 11] Shop/a.swift:3:14: error: …`, where the path is `/a.swift`.
    let path = path.trim_start();
    let far = path
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("] "));
    let path = far.map_or(path, |(_, rest)| {
        rest.find('/').map_or(rest, |at| &rest[at..])
    });
    Some((path, line, column, message))
}

/// The byte at a line and a column, both from 1.
fn offset_of(bytes: &[u8], line: usize, column: usize) -> usize {
    let mut lines = memchr::memchr_iter(b'\n', bytes).map(|end| end + 1);
    let start = match line {
        0 | 1 => Some(0),
        line => lines.nth(line - 2),
    };
    start.unwrap_or(bytes.len()) + column.saturating_sub(1)
}

/// Stands in for the first of `arguments`, `swift` or `xcodebuild`, which the
/// others are for. Returns what it exits with, where it could not be started in
/// this one's place.
pub fn stand_in(arguments: &[OsString]) -> i32 {
    let of = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let home = of(HOME_VARIABLE).unwrap_or_default();
    let environment = environment_of(std::env::vars_os());
    let Some((program, arguments)) = arguments.split_first() else {
        return 2;
    };
    let program = program.to_string_lossy();
    let mut arguments = arguments.to_vec();
    let pass = std::env::var_os(PASS_VARIABLE).map(PathBuf::from);
    if let Some(copy) = of(COPY_VARIABLE) {
        let from = std::env::current_dir().unwrap_or_default();
        let terminals = [
            std::io::stdout().is_terminal(),
            std::io::stderr().is_terminal(),
        ];
        let run = Run {
            home: &home,
            copy: &copy,
            from: &from,
            environment: &environment,
            mutants: pass.is_some(),
            // A build's progress is drawn on a terminal as it goes.
            leaves: pass.is_none() && !terminals.contains(&true),
        };
        let given = arguments.clone();
        let ready = |arguments: &mut Vec<OsString>| {
            #[cfg(target_os = "macos")]
            if program == XCODE {
                return run.ready_project(arguments);
            }
            run.ready(arguments)
        };
        let readied = ready(&mut arguments);
        match readied {
            Ok(None) => {}
            Ok(Some(Ok(built))) => {
                if let Some(results) = pass.filter(|_| built.launch.tests) {
                    return crate::swift_judge::judge(built, &results, &arguments);
                }
                let words = words_of(&given);
                let wanted = crate::swift_again::Wanted {
                    copy: &copy,
                    from: &from,
                    place: &built.place,
                    package: &built.package,
                    words: &words,
                    environment: &environment,
                    drawn: terminals,
                };
                let again = wanted.noted().filter(|_| !built.left);
                if let Some(again) = again {
                    return again.run(&wanted);
                }
                if built.left {
                    return run.left(built, &arguments, &given);
                }
            }
            Ok(Some(Err(said))) => {
                say(&program, &said);
                #[cfg(target_os = "macos")]
                if program == XCODE {
                    // What it exits with then.
                    return 65;
                }
                return 1;
            }
            Err(why) => {
                eprintln!("[supercov] this is built as it is, and not measured: {why}");
            }
        }
    }
    let (program, command) = command_of(&environment, &program, &arguments);
    instead(command, &program)
}

/// The toolchain's own `program`, and how it is started.
fn command_of(
    environment: &[(OsString, OsString)],
    program: &str,
    arguments: &[OsString],
) -> (PathBuf, Command) {
    let program = found(environment, program);
    let mut command = Command::new(&program);
    command
        .args(arguments)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)));
    (program, command)
}

/// What a command says, kept until it may be said: each part with whether it
/// is of its errors.
pub(crate) struct Held {
    kept: Option<Vec<(bool, Vec<u8>)>>,
    opens: Box<dyn Fn() -> bool + Send>,
}

impl Held {
    fn pass(&mut self) {
        for (errors, text) in self.kept.take().into_iter().flatten() {
            Self::say(errors, &text);
        }
    }

    fn passes(&mut self) -> bool {
        if self.kept.is_some() && (self.opens)() {
            self.pass();
        }
        self.kept.is_none()
    }

    fn hear(&mut self, errors: bool, text: &[u8]) {
        match &mut self.kept {
            Some(kept) => kept.push((errors, text.to_vec())),
            None => Self::say(errors, text),
        }
        self.passes();
    }

    fn say(errors: bool, text: &[u8]) {
        use std::io::Write as _;
        let _ = match errors {
            true => std::io::stderr().write_all(text),
            false => {
                let mut stdout = std::io::stdout();
                stdout.write_all(text).and_then(|()| stdout.flush())
            }
        };
    }
}

/// Whether what this process says and its errors go to one place, where lines
/// are to keep their order.
fn is_one_place() -> bool {
    use crate::process_supervision::{one_place, own_handle};
    let handles = own_handle(&std::io::stdout()).zip(own_handle(&std::io::stderr()));
    handles.is_some_and(|(stdout, stderr)| one_place(&stdout, &stderr))
}

/// Has `command` say all it says into pipes, each with whether it is of its
/// errors: into one where `together` says what all of it is.
fn piped(
    command: &mut Command,
    together: Option<bool>,
) -> std::io::Result<Vec<(bool, PipeReader)>> {
    let pipe = || crate::fault::io("swift-build-pipe", std::io::ErrorKind::Other, std::io::pipe);
    pipe().and_then(|(errors, to)| {
        let mut heard = vec![(together.unwrap_or(true), errors)];
        let stdout = if together.is_some() {
            to.try_clone()
        } else {
            pipe().map(|(said, to)| {
                heard.push((false, said));
                to
            })
        };
        stdout.map(|stdout| {
            command.stdout(stdout).stderr(to);
            heard
        })
    })
}

/// Starts `command`, tells `begun` its number, waits for it, and says what it
/// says from when `opens` says so. Without pipes it says all of it itself.
pub(crate) fn held(
    mut command: Command,
    program: &Path,
    together: Option<bool>,
    begun: impl FnOnce(u32),
    opens: impl Fn() -> bool + Send + 'static,
) -> (Ended, Arc<Mutex<Held>>) {
    let held = Arc::new(Mutex::new(Held {
        kept: Some(Vec::new()),
        opens: Box::new(opens),
    }));
    let pipes = piped(&mut command, together).unwrap_or_default();
    let heard = pipes.into_iter().map(|(errors, mut from)| {
        let (held, (done, ended)) = (held.clone(), std::sync::mpsc::channel());
        crate::threads::background(move || {
            use std::io::Read as _;
            let mut text = vec![0; 1 << 16];
            while let Ok(count @ 1..) = from.read(&mut text) {
                let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
                held.hear(errors, &text[..count]);
            }
            let _ = done.send(());
        });
        ended
    });
    let heard = heard.collect::<Vec<_>>();
    let ended = ended(command, program, begun);
    // A process that the tests left behind may hold a pipe open.
    let grace = crate::process_supervision::RELAY_GRACE;
    for heard in heard {
        let _ = heard.recv_timeout(grace);
    }
    (ended, held)
}

/// Says what a build said, where its program would have.
fn say(program: &str, said: &[u8]) {
    use std::io::Write as _;
    let _ = match program {
        #[cfg(target_os = "macos")]
        XCODE => std::io::stdout().write_all(said),
        _ => std::io::stderr().write_all(said),
    };
}

#[cfg(target_os = "macos")]
const XCODE: &str = "xcodebuild";

/// Starts `command` in this process's place.
#[cfg(unix)]
fn instead(mut command: Command, program: &Path) -> i32 {
    use std::os::unix::process::CommandExt as _;
    eprintln!("{}: {}", program.display(), command.exec());
    127
}

#[cfg(not(unix))]
fn instead(command: Command, program: &Path) -> i32 {
    waited(command, program)
}

/// How a program ended, or nothing where it could not be started.
pub(crate) type Ended = Option<ExitStatus>;

/// Starts `command` and waits for it.
fn ended(mut command: Command, program: &Path, begun: impl FnOnce(u32)) -> Ended {
    // fault-site: swift-build.waited
    let child = command.launch();
    let status = child.and_then(|mut child| {
        begun(child.id());
        child.wait()
    });
    status
        .inspect_err(|error| eprintln!("{}: {error}", program.display()))
        .ok()
}

/// What this process exits with for one that ended so.
fn code_of(ended: Ended) -> i32 {
    ended.map_or(127, |status| status.code().unwrap_or(1))
}

fn waited(command: Command, program: &Path) -> i32 {
    code_of(ended(command, program, |_| ()))
}

/// Where a stand-in was started, and what for.
pub(crate) struct Run<'a> {
    home: &'a Path,
    pub(crate) copy: &'a Path,
    pub(crate) from: &'a Path,
    environment: &'a [(OsString, OsString)],
    mutants: bool,
    /// Whether the command may build what was edited.
    leaves: bool,
}

/// `None` where a command is about nothing that is measured, and what the
/// build said where the project does not compile.
pub(crate) type Readied = Result<Option<Result<Built, Vec<u8>>>, String>;

impl Run<'_> {
    /// Builds the package that `arguments` are about, with probes in it or its
    /// mutants.
    fn ready(&self, arguments: &mut Vec<OsString>) -> Readied {
        let words = words_of(arguments);
        let Some(launch) = Launch::read(&words) else {
            return Ok(None);
        };
        let named = plain(&self.from.join(&launch.package));
        // SwiftPM looks for the package upwards from where it is started. One
        // that is not of the copy, as a test may make one, is left alone.
        let around = named.ancestors().filter_map(|around| {
            let local = around.strip_prefix(self.copy).ok()?;
            Some((around, local))
        });
        let mut around = around.filter(|(around, _)| around.join(MANIFEST).is_file());
        let Some((directory, local)) = around.next() else {
            return Ok(None);
        };
        let (directory, local) = (directory.to_owned(), local.to_string_lossy());
        let place = place_of(self.copy, &local);
        let output = launch.scratch_in(&directory, self.from);
        let events = launch.events.clone();
        let skips = words.iter().any(|word| word == "--skip-build");
        let run = Run {
            leaves: self.leaves && launch.tests && !skips,
            ..*self
        };
        let (is_built, built) = match run.build(launch, place, directory, output)? {
            Ok(built) => built,
            Err(said) => return Ok(Some(Err(said))),
        };
        if built.launch.tests {
            if !is_built && !skips {
                arguments.insert(1, "--skip-build".into());
            }
            // Swift Testing says how each test ended to whoever asks for it.
            let file = evidence_in(&built.place).join(format!("{}.events", std::process::id()));
            match &events {
                Some(own) => {
                    let own = format!("{}", self.from.join(own).display());
                    write(&file.with_extension("elsewhere"), own.as_bytes())?;
                }
                None => arguments
                    .splice(
                        1..1,
                        [
                            "--event-stream-output-path".into(),
                            file.into_os_string(),
                            "--event-stream-version".into(),
                            "0".into(),
                        ],
                    )
                    .for_each(drop),
            }
        }
        Ok(Some(Ok(built)))
    }

    /// Has the command, `swift` with `ready`, build the package that was left
    /// to it, and run its tests. Where the compiler refuses an edit, the
    /// package is built without it and the command, which was given
    /// `arguments`, is run again. Returns what it exits with.
    fn left(&self, mut built: Built, ready: &[OsString], arguments: &[OsString]) -> i32 {
        let evidence = evidence_in(&built.place);
        let recorded = move || {
            let mut count = 0;
            files_below(&evidence, &mut |file| {
                count += usize::from(file.extension().is_some_and(|ending| ending == "hits"));
            });
            count
        };
        let before = recorded();
        let (program, command) = command_of(self.environment, "swift", ready);
        // What the compiler says of the copy's code is not of the project's.
        let together = is_one_place().then_some(true);
        let (ended, said) = held(
            command,
            &program,
            together,
            |pid| {
                // Without it the next run has SwiftPM start its tests too.
                let _ = crate::swift_again::tell(&built.place, pid, self.environment);
            },
            move || recorded() > before,
        );
        let code = code_of(ended);
        let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
        // Tests that ran were built.
        if said.passes() {
            built.package.built = built.package.state();
            // What is not noted is built again.
            let _ = built.package.save(&built.place);
            return code;
        }
        // It was asked for something else than tests.
        if code == 0 {
            said.pass();
            return code;
        }
        let run = Run {
            leaves: false,
            ..*self
        };
        let mut again = arguments.to_vec();
        match run.ready(&mut again) {
            Ok(Some(Ok(_))) => {
                let (program, command) = command_of(self.environment, "swift", &again);
                waited(command, &program)
            }
            // What the compiler says of the project's own code, if that is it.
            why => {
                let why = why.map(|built| built.and_then(Result::err).unwrap_or_default());
                say(
                    "swift",
                    &why.unwrap_or_else(|why| format!("[supercov] {why}\n").into_bytes()),
                );
                code
            }
        }
    }

    /// Readies what `launch` is about, kept in `place`, and builds it: whether
    /// it was built already.
    pub(crate) fn build(
        &self,
        launch: Launch,
        place: PathBuf,
        directory: PathBuf,
        output: PathBuf,
    ) -> Result<Result<(bool, Built), Vec<u8>>, String> {
        let started = Instant::now();
        let toolchain = Toolchain::of(self.environment.to_vec(), self.home)?;
        let known = fs::read(place.join("state.json")).ok();
        let known = known.and_then(|state| serde_json::from_slice::<Package>(&state).ok());
        let mut build = Build {
            copy: self.copy,
            launch: &launch,
            toolchain: &toolchain,
            home: self.home,
            from: self.from,
            place,
            package: known.unwrap_or_default(),
            directory,
            branches: std::env::var_os(LINES_VARIABLE).is_none(),
            mutants: self
                .mutants
                .then(|| {
                    let file = self.copy.join(crate::swift_run::PLANNED);
                    // fault-site: swift-build.planned
                    fs::read(&file)
                        .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
                        .map_err(|error| failed(&file, error))
                })
                .transpose()?,
            leaves: self.leaves,
        };
        #[cfg(target_os = "macos")]
        {
            build.package.is_project = launch.project.is_some();
            // Only `swift test` builds an edit itself (`left`).
            build.leaves &= launch.project.is_none();
        }
        build.package.directory = build.local(&build.directory).unwrap_or_default();
        if self.mutants {
            // What an earlier `swift test` of the same command recorded.
            let _ = fs::remove_dir_all(evidence_in(&build.place));
        }
        // How long the last run's took is not of this one.
        if !evidence_in(&build.place).is_dir() {
            build.package.took = 0;
        }
        build.package.output = build.local(&plain(&output)).unwrap_or_default();
        fs::create_dir_all(evidence_in(&build.place))
            .map_err(|error| failed(&build.place, error))?;
        let clock =
            (std::env::var("SUPERCOV_PHASE_TIMING").as_deref() == Ok("1")).then_some(started);
        let done = build.all(clock).and_then(|done| {
            build.package.took += started.elapsed().as_millis() as u64;
            build.package.save(&build.place).map(|()| done)
        });
        let program = build.build_command().0;
        let (is_built, said) = done.inspect_err(|_| build.undo())?;
        let left = build.leaves;
        let Build { place, package, .. } = build;
        Ok(said.map(|said| {
            say(program, &said);
            let built = Built {
                copy: self.copy.to_owned(),
                launch,
                toolchain,
                from: self.from.to_owned(),
                place,
                package,
                left,
            };
            (is_built, built)
        }))
    }
}

pub(crate) fn words_of(arguments: &[OsString]) -> Vec<String> {
    let words = arguments.iter().map(|word| word.to_string_lossy());
    words.map(std::borrow::Cow::into_owned).collect()
}

/// The variables that a stand-in finds its run by.
pub(crate) fn variables(program: &Path, copy: &Path, home: &Path) -> Vec<(OsString, OsString)> {
    let mut variables = vec![
        (CLIENT_VARIABLE.into(), program.into()),
        (COPY_VARIABLE.into(), copy.into()),
        (HOME_VARIABLE.into(), home.into()),
    ];
    if !crate::metric_selection::selected().branches {
        variables.push((LINES_VARIABLE.into(), "1".into()));
    }
    variables
}

/// A manifest whose targets can be given compiler settings. Those came with
/// tools version 5, so one of version 4 becomes that and keeps the language it
/// had: the languages named in it, which 4.0 wrote as whole numbers, or else the
/// one its tools version stands for.
fn settable(manifest: &[u8]) -> Vec<u8> {
    const VERSION: &str = "swift-tools-version:";
    const LANGUAGES: &str = "swiftLanguageVersions:";
    let kept = || manifest.to_vec();
    let Ok(text) = std::str::from_utf8(manifest) else {
        return kept();
    };
    let Some((before, after)) = text.split_once(VERSION) else {
        return kept();
    };
    let said = after.trim_start();
    let end = said.find(|c: char| c != '.' && !c.is_ascii_digit());
    let (version, rest) = said.split_at(end.unwrap_or(said.len()));
    let mut parts = version.split('.');
    if parts.next() != Some("4") {
        return kept();
    }
    let minor = parts.next().and_then(|minor| minor.parse::<u32>().ok());
    let language = if minor.unwrap_or(0) < 2 { "4" } else { "4.2" };
    let list = rest.split_once(LANGUAGES).and_then(|(before, after)| {
        let (list, after) = after.split_once('[')?.1.split_once(']')?;
        Some((before, list, after))
    });
    let rest = list.map_or_else(
        || rest.to_owned(),
        |(before, list, after)| {
            let named = list.split(',').map(|one| {
                let one = one.trim();
                let whole = !one.is_empty() && one.bytes().all(|byte| byte.is_ascii_digit());
                if whole {
                    format!(".version(\"{one}\")")
                } else {
                    one.replace(".v3", ".version(\"3\")")
                }
            });
            let named = named.collect::<Vec<_>>().join(", ");
            format!("{before}{LANGUAGES} [{named}]{after}")
        },
    );
    format!(
        "{before}{VERSION}5.0{rest}\nif package.swiftLanguageVersions == nil {{ package.swiftLanguageVersions = [.version(\"{language}\")] }}\n"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_build_wrote_is_not_the_command_s() {
        let outputs = Outputs {
            copy: PathBuf::from("/nowhere/at/all"),
            written: [PathBuf::from("Sources/a.swift")].into(),
            directories: vec![PathBuf::new(), PathBuf::from("ours")],
        };
        for held in [
            "Sources/a.swift",
            "a/Package.resolved",
            "ours/b",
            ".build/c",
        ] {
            assert!(outputs.hold(Path::new(held)), "{held}");
        }
        assert!(!outputs.hold(Path::new("Sources/b.swift")));
    }

    #[test]
    fn parts_of_a_path_that_lead_back_are_taken_out() {
        for (path, read) in [
            ("/a/./b/../c", "/a/c"),
            ("a/..", ""),
            ("/a", "/a"),
            ("", ""),
        ] {
            assert_eq!(plain(Path::new(path)), Path::new(read), "{path}");
        }
    }

    #[test]
    fn only_flags_that_decide_what_is_compiled_are_told() {
        let words = |text: &str| {
            text.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        for (flags, told) in [
            ("-DA -O -D B", "-D A -D B"),
            ("-Xcc -DNOT -warn-concurrency", ""),
            (
                "-Xfrontend -enable-experimental-feature -Xfrontend Extern",
                "-enable-experimental-feature Extern",
            ),
            (
                "-enable-upcoming-feature ExistentialAny -D",
                "-enable-upcoming-feature ExistentialAny -D",
            ),
        ] {
            assert_eq!(telling(&words(flags)), words(told), "{flags}");
        }
    }

    #[test]
    fn a_terminal_s_colours_are_taken_out_of_what_was_said() {
        for (said, plain) in [
            ("\u{1b}[1;31merror\u{1b}[0m: no", "error: no"),
            ("\u{1b}[2Kdone", "Kdone"),
            ("cut \u{1b}[31", "cut "),
            ("none", "none"),
        ] {
            assert_eq!(without_colours(said.as_bytes()), plain);
        }
    }

    #[test]
    fn a_compiler_s_error_is_read_with_its_place() {
        assert_eq!(
            error_in("  /a b/c:d.swift:3:14: error: no such 'x': error: y"),
            Some(("/a b/c:d.swift", 3, 14, "no such 'x': error: y"))
        );
        assert_eq!(
            error_in("[7\u{2009}/\u{2009}11] Shop/a b/[c] d.swift:3:14: error: y"),
            Some(("/a b/[c] d.swift", 3, 14, "y"))
        );
        assert_eq!(
            error_in("/a.swift:1:2: fatal error: module"),
            Some(("/a.swift", 1, 2, "module"))
        );
        for other in [
            "/a.swift:1:2: warning: x",
            "/a.swift:1:x: error: y",
            "/a.swift:x:1: error: y",
            "a.swift:1: error: y",
            "error: y",
            "swift: error: y",
        ] {
            assert_eq!(error_in(other), None, "{other}");
        }
    }

    #[test]
    fn a_line_and_a_column_are_a_byte_of_the_text() {
        let text = b"ab\ncd\nef";
        for ((line, column), at) in [
            ((0, 0), 0),
            ((1, 2), 1),
            ((2, 1), 3),
            ((3, 2), 7),
            ((9, 1), 8),
        ] {
            assert_eq!(offset_of(text, line, column), at, "{line}:{column}");
        }
    }

    /// The innermost edit around an error is at fault; a whole body where
    /// nothing smaller in it was; and everything around an error that stays.
    #[test]
    fn the_edits_that_errors_point_into_are_refused() {
        let root =
            std::env::temp_dir().join(format!("supercov-swift-blame-{}", std::process::id()));
        let text = "0123456789\n0123456789\n";
        write(&root.join("a.swift"), text.as_bytes()).unwrap();
        write(&root.join("b.swift"), text.as_bytes()).unwrap();
        let launch = Launch::default();
        let toolchain = Toolchain {
            environment: Vec::new(),
            identity: String::new(),
            version: (6, 4),
            modules: Vec::new(),
            host: PathBuf::new(),
        };
        let source = Source {
            base: 0,
            room: 0,
            slots: 0,
            records: Records::default(),
            mutants: Vec::new(),
            groups: ["f:0", "c:1", "s:2", "f:11"].map(str::to_owned).to_vec(),
            places: vec![(0, 9), (1, 8), (2, 5), (11, 20)],
            declares: false,
            of: String::new(),
        };
        let written = Written {
            from: "now".into(),
            to: String::new(),
        };
        let package = Package {
            files: BTreeMap::from([("a.swift".into(), source)]),
            written: BTreeMap::from([("a.swift".into(), written)]),
            refused: BTreeMap::from([(
                "a.swift".into(),
                Refused {
                    of: "another text".into(),
                    edits: [("s:2".to_owned(), "no".to_owned())].into(),
                },
            )]),
            ..Package::default()
        };
        let mut build = Build {
            copy: &root,
            launch: &launch,
            toolchain: &toolchain,
            home: &root,
            from: &root,
            place: root.join("place"),
            directory: root.clone(),
            package,
            branches: true,
            mutants: None,
            leaves: false,
        };
        let mut errors = BTreeMap::new();
        let mut blamed = |places: &[(usize, usize)]| {
            let said = places.iter().map(|(line, column)| {
                format!(
                    "{}/a.swift:{line}:{column}: error: no {column}\n",
                    root.display()
                )
            });
            // Neither what is not of the copy nor what is not measured.
            let others = format!(
                "/elsewhere.swift:1:1: error: no\n{}/b.swift:1:1: error: no\n",
                root.display()
            );
            let said = said.collect::<String>() + &others;
            let any = build.blame(&said, &mut errors);
            let refused = &build.package.refused["a.swift"].edits;
            (any, refused.keys().cloned().collect::<Vec<_>>().join(" "))
        };
        // The body of the first line is not at fault for what is in it, and
        // what was refused of another text is forgotten.
        assert_eq!(blamed(&[(1, 4), (1, 4), (1, 1)]), (true, "s:2".into()));
        assert_eq!(blamed(&[(2, 3)]), (true, "f:11 s:2".into()));
        assert_eq!(blamed(&[(1, 4)]), (true, "c:1 f:11 s:2".into()));
        assert_eq!(blamed(&[(1, 4)]), (true, "c:1 f:0 f:11 s:2".into()));
        // Nothing is left to take out.
        assert!(!blamed(&[(1, 4)]).0);
        assert!(!blamed(&[(2, 3)]).0);
        assert!(!blamed(&[]).0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_copy_without_builds_holds_only_what_builds_write() {
        let outputs = Outputs::of(Path::new("/nowhere"));
        assert!(outputs.hold(Path::new("tools/.build/debug/a.o")));
        assert!(!outputs.hold(Path::new("report.txt")));
        // A package at the root that is built outside of the copy.
        let outputs = Outputs {
            directories: vec![PathBuf::new()],
            ..outputs
        };
        assert!(!outputs.hold(Path::new("report.txt")));
    }

    /// A body is at fault only where no smaller edit in it was: one of
    /// another file, before it or after it is not in it.
    #[cfg(unix)]
    #[test]
    fn what_was_at_fault_elsewhere_does_not_explain_a_body() {
        let work = Work::new("bodies", "", "");
        let text = "0123456789\n0123456789\n";
        let mut package = Package::default();
        for name in ["a.swift", "b.swift"] {
            write(&work.root.join(name), text.as_bytes()).unwrap();
            let groups = ["f:0", "s:3", "f:11", "s:14"];
            let places = vec![(0, 9), (3, 4), (11, 20), (14, 15)];
            package
                .files
                .insert(name.into(), source_of(&groups, places));
            let written = Written {
                from: name.into(),
                to: String::new(),
            };
            package.written.insert(name.into(), written);
        }
        for (small, body, refused) in [
            ("a.swift:1:4", "a.swift:2:1", "f:11 s:3"),
            ("a.swift:2:4", "a.swift:1:1", "f:0 s:14"),
            ("b.swift:1:4", "a.swift:1:1", "f:0"),
            ("a.swift:1:4", "a.swift:1:1", "s:3"),
        ] {
            let mut build = work.build(Package {
                refused: BTreeMap::new(),
                files: std::mem::take(&mut package.files),
                written: std::mem::take(&mut package.written),
                ..Package::default()
            });
            // As the compiler names it, which may be by another way to it.
            let link = work.root.with_extension("link");
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(&work.root, &link).unwrap();
            let link = link.display();
            let said = format!("{link}/{small}: error: a\n{link}/{body}: error: b\n");
            assert!(build.blame(&said, &mut BTreeMap::new()));
            let edits = build.package.refused["a.swift"].edits.keys();
            let edits = edits.cloned().collect::<Vec<_>>().join(" ");
            assert_eq!(edits, refused, "{small} {body}");
            package = build.package;
        }
        fs::remove_file(work.root.with_extension("link")).unwrap();
    }

    /// A copy with a toolchain of scripts, `swift` and `swiftc`.
    #[cfg(unix)]
    struct Work {
        root: PathBuf,
        launch: Launch,
        toolchain: Toolchain,
    }

    #[cfg(unix)]
    impl Work {
        fn new(name: &str, swift: &str, swiftc: &str) -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let name = format!("supercov-swift-{name}-{}", std::process::id());
            let root = fs::canonicalize(std::env::temp_dir()).unwrap().join(name);
            let _ = fs::remove_dir_all(&root);
            let bin = root.join("bin");
            for (name, script) in [("swift", swift), ("swiftc", swiftc)] {
                let file = bin.join(name);
                write(&file, format!("#!/bin/sh\n{script}\n").as_bytes()).unwrap();
                fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let path = std::env::join_paths([&*bin, "/usr/bin".as_ref(), "/bin".as_ref()]);
            Self {
                launch: Launch {
                    package: ".".into(),
                    ..Launch::default()
                },
                toolchain: Toolchain {
                    environment: vec![("PATH".into(), path.unwrap())],
                    identity: "scripts".into(),
                    version: (6, 4),
                    modules: Vec::new(),
                    host: PathBuf::new(),
                },
                root,
            }
        }

        fn build(&self, package: Package) -> Build<'_> {
            Build {
                copy: &self.root,
                launch: &self.launch,
                toolchain: &self.toolchain,
                home: &self.root,
                from: &self.root,
                place: self.root.join("place"),
                directory: self.root.join("package"),
                package,
                branches: true,
                mutants: None,
                leaves: false,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Work {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn source_of(groups: &[&str], places: Vec<(usize, usize)>) -> Source {
        Source {
            base: 0,
            room: 0,
            slots: 0,
            records: Records::default(),
            mutants: Vec::new(),
            groups: groups.iter().map(|name| (*name).to_owned()).collect(),
            places,
            declares: false,
            of: String::new(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_first_linux_test_build_can_start_the_observer_early() {
        let mut work = Work::new("observer", "echo '{}'", "");
        assert!(!work.build(Package::default()).can_start_tests("linux"));
        work.launch.tests = true;
        let mut build = work.build(Package::default());
        assert!(!build.can_start_tests("macos"));
        assert!(build.can_start_tests("linux"));
        // A file where the observer would go must stop the build
        // even on this first run.
        write(&build.directory.join(OURS), b"occupied").unwrap();
        assert!(build.all(None).unwrap_err().contains(OURS));
        assert_eq!(fs::read(build.directory.join(OURS)).unwrap(), b"occupied");
    }

    #[cfg(unix)]
    #[test]
    fn an_early_test_build_never_sets_the_final_number_of_probes() {
        let mut work = Work::new("early", r#"echo "$@" > arguments; exit 1"#, "");
        work.launch.options = vec!["--configuration".into(), "release".into()];
        let mut build = work.build(Package::default());
        let manifest = build.directory.join("Package.swift");
        let original = b"let package = Package(name: \"Shop\")\n";
        write(&manifest, original).unwrap();
        build.start_tests().unwrap();
        assert_eq!(
            fs::read_to_string(work.root.join("arguments")).unwrap(),
            "build --target SupercovTests --configuration release\n"
        );
        let before = fs::read(&manifest).unwrap();
        let header = build.directory.join(OURS).join("Runtime/sc_config.h");
        let include = build.directory.join(OURS).join("Runtime/include");
        let observer = include.join("sc_testing.h");
        let stable = fs::read_to_string(&observer).unwrap();
        assert!(stable.contains("__sc_test_begin"));
        assert!(!stable.contains("sc_hits.h"));
        let probes = include.join("sc_hits.h");
        let first = fs::read(&probes).unwrap();
        let initial = fs::read(&header).unwrap();
        build.package.next = 5000;
        build.furnish().unwrap();
        let final_header = fs::read_to_string(&header).unwrap();
        assert_ne!(initial, final_header.as_bytes());
        assert_ne!(first, fs::read(&probes).unwrap());
        assert_eq!(stable, fs::read_to_string(&observer).unwrap());
        assert!(final_header.contains("#define SC_SLOTS 5120\n"));
        assert_eq!(fs::read(&manifest).unwrap(), before);
        assert_eq!(build.bytes("package/Package.swift").unwrap(), original);
    }

    /// A package that says nothing of itself has nothing to rewrite or to
    /// furnish but the runtime, and one that Swift cannot read says why.
    #[cfg(unix)]
    #[test]
    fn a_package_of_nothing_is_readied_and_built() {
        let work = Work::new("nothing", "echo '{}'", "");
        let mut build = work.build(Package {
            next: 5000,
            ..Package::default()
        });
        assert_eq!(
            build.all(Some(Instant::now())).unwrap(),
            (false, Ok(b"{}\n".to_vec()))
        );
        assert!(build.package.targets.is_empty() && build.manifests().is_empty());
        let hits = build.directory.join(OURS).join("Runtime/include/sc_hits.h");
        let hits = fs::read_to_string(hits).unwrap();
        assert!(hits.contains("SC_LOW(4095)\nSC_HIGH(4096)\n"));
        assert_eq!(build.all(None).unwrap(), (true, Ok(Vec::new())));
        // Where the runtime would go is a file.
        fs::remove_dir_all(build.directory.join(OURS)).unwrap();
        fs::write(build.directory.join(OURS), "").unwrap();
        assert!(build.all(None).unwrap_err().contains(OURS));
        // A name of the copy that is no text is no file of the package.
        use std::os::unix::ffi::OsStrExt as _;
        let odd = work.root.join(std::ffi::OsStr::from_bytes(b"\xff"));
        assert_eq!(build.local(&odd), None);
        for (swift, why) in [
            ("exit 3", "swift package: "),
            ("echo hello", "swift package describe: "),
        ] {
            let work = Work::new("unread", swift, "");
            let why_not = work.build(Package::default()).describe().unwrap_err();
            assert!(why_not.starts_with(why), "{why_not}");
        }
    }

    #[test]
    fn a_manifest_of_tools_version_4_can_be_given_settings() {
        let own = |language: &str| {
            format!(
                "\nif package.swiftLanguageVersions == nil {{ package.swiftLanguageVersions = [.version(\"{language}\")] }}\n"
            )
        };
        for (manifest, settable_one) in [
            (
                "// swift-tools-version:4.0\nlet a = 1",
                format!("// swift-tools-version:5.0\nlet a = 1{}", own("4")),
            ),
            (
                "// swift-tools-version: 4.2.1\nP(swiftLanguageVersions: [.v3, .v4_2])",
                format!(
                    "// swift-tools-version:5.0\nP(swiftLanguageVersions: [.version(\"3\"), .v4_2]){}",
                    own("4.2")
                ),
            ),
            (
                "// swift-tools-version:4\nP(swiftLanguageVersions: [3, 4])",
                format!(
                    "// swift-tools-version:5.0\nP(swiftLanguageVersions: [.version(\"3\"), .version(\"4\")]){}",
                    own("4")
                ),
            ),
            (
                "// swift-tools-version:4.2\nP(swiftLanguageVersions: [4,])",
                format!(
                    "// swift-tools-version:5.0\nP(swiftLanguageVersions: [.version(\"4\"), ]){}",
                    own("4.2")
                ),
            ),
            // One that is made elsewhere, and one that does not end.
            (
                "// swift-tools-version:4.0\nP(swiftLanguageVersions: all)",
                format!(
                    "// swift-tools-version:5.0\nP(swiftLanguageVersions: all){}",
                    own("4")
                ),
            ),
            (
                "// swift-tools-version:4.0\nP(swiftLanguageVersions: [4",
                format!(
                    "// swift-tools-version:5.0\nP(swiftLanguageVersions: [4{}",
                    own("4")
                ),
            ),
            (
                "// swift-tools-version:4.0",
                format!("// swift-tools-version:5.0{}", own("4")),
            ),
        ] {
            let said = String::from_utf8(settable(manifest.as_bytes())).unwrap();
            assert_eq!(said, settable_one);
        }
        for kept in [
            b"// swift-tools-version:5.9\nlet a = 1".as_slice(),
            b"let a = 1",
            b"// swift-tools-version:4.0 \xff",
        ] {
            assert_eq!(settable(kept), kept);
        }
    }

    /// Only a manifest is one, whatever is beside it.
    #[cfg(unix)]
    #[test]
    fn manifests_are_found_by_their_names() {
        let work = Work::new("manifests", "echo '{}'", "");
        let mut build = work.build(Package::default());
        for name in ["Package.swift", "Package@swift-6.swift", "Package.resolved"] {
            write(&build.directory.join(name), b"// one\n").unwrap();
        }
        write(&build.directory.join("Make.swift"), b"").unwrap();
        let names = ["package/Package.swift", "package/Package@swift-6.swift"];
        assert_eq!(build.manifests(), names);
        build.describe().unwrap();
        build.furnish().unwrap();
        let text = fs::read_to_string(work.root.join(names[0])).unwrap();
        assert!(text.starts_with("// one\n") && text.contains("SupercovRuntime"));
        // It is read as the project has it, once it is written to.
        assert_eq!(build.bytes(names[0]).unwrap(), b"// one\n");
        // Nothing is a manifest that is a directory, though it is named so.
        fs::create_dir(build.directory.join("Package@swift-7.swift")).unwrap();
        assert!(build.describe().is_err());
    }

    /// What a manifest says of a target that decides what is compiled.
    #[cfg(unix)]
    #[test]
    fn a_target_s_settings_are_told_as_the_compiler_has_them() {
        let mut work = Work::new("settings", "", "");
        let settings = [
            json!({ "kind": "none" }),
            json!({ "kind": { "define": "PLAIN" } }),
            json!({ "kind": { "define": { "_0": "LOUD" } } }),
            json!({ "kind": { "unsafeFlags": { "_0": ["-O", "-DUNSAFE"] } } }),
            json!({ "kind": { "interoperabilityMode": { "_0": "Cxx" } } }),
            json!({ "kind": { "swiftLanguageMode": { "_0": "5" } } }),
        ];
        let words = |work: &Work| {
            let build = work.build(Package::default());
            let words = build.words(&settings, &BTreeSet::new(), "6");
            words.join(" ")
        };
        let rest = "-D PLAIN -D LOUD -D UNSAFE -swift-version 5";
        let common = "-D SWIFT_PACKAGE -D DEBUG";
        assert_eq!(words(&work), format!("{common} -D Xcode {rest}"));
        work.launch.native = true;
        assert_eq!(words(&work), format!("{common} {rest}"));
        work.launch.native = false;
        work.toolchain.version = (6, 3);
        assert_eq!(words(&work), format!("{common} {rest}"));
        // The newest mode that the package names is what is compiled with.
        let dumped = json!({ "swiftLanguageVersions": ["5", "6", "4.2"] });
        let described = json!({ "targets": [{ "name": "A", "sources": [] }] });
        let targets = work.build(Package::default()).targets(&described, &dumped);
        assert!(targets[0].words.join(" ").ends_with("-swift-version 6"));
    }

    #[cfg(unix)]
    fn target(module: &str, kind: &str, sources: &[&str]) -> Target {
        Target {
            name: module.into(),
            module: module.into(),
            kind: kind.into(),
            swift: true,
            words: Vec::new(),
            sources: sources.iter().map(|source| (*source).to_owned()).collect(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_malformed_mutation_plan_or_file_list_names_the_bad_file() {
        let work = Work::new("malformed-plan", "echo '{}'", "echo '{}'");
        let root = &work.root;
        let plan = root.join("plan.json");
        write(&plan, br#"{"mutants":["#).unwrap();
        let why = crate::swift_judge::planned_files(&plan).unwrap_err();
        assert!(why.contains(&plan.display().to_string()), "{why}");

        let file = root.join(crate::swift_run::PLANNED);
        write(&file, br#"[42]"#).unwrap();
        write(&root.join(MANIFEST), b"").unwrap();
        let run = Run {
            home: root,
            copy: root,
            from: root,
            environment: &work.toolchain.environment,
            mutants: true,
            leaves: false,
        };
        let why = run.ready(&mut vec!["test".into()]).err().unwrap();
        assert!(why.contains(&file.display().to_string()), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn an_edit_outside_the_mutation_plan_still_changes_the_build() {
        let work = Work::new("unselected", "", "");
        let mut build = work.build(Package {
            targets: vec![target("A", "library", &["other.swift"])],
            ..Package::default()
        });
        build.mutants = Some(BTreeSet::from(["selected.swift".to_owned()]));
        let path = work.root.join("other.swift");
        let mut state = |text: &[u8]| {
            write(&path, text).unwrap();
            build.rewrite(Path::new("unused")).unwrap();
            assert!(build.package.files.is_empty());
            build.package.state()
        };
        let first = state(b"let value = 1");
        assert_eq!(first, state(b"let value = 1"));
        assert_ne!(first, state(b"let value = 2"));
    }

    #[cfg(unix)]
    #[test]
    fn a_body_used_by_callers_changes_their_compiler_inputs() {
        let work = Work::new("client-body", "", "");
        let mut build = work.build(Package {
            targets: vec![target("A", "library", &["other.swift", "local.swift"])],
            ..Package::default()
        });
        build.mutants = Some(BTreeSet::from(["selected.swift".to_owned()]));
        let manifest = build.directory.join(MANIFEST);
        write(&manifest, b"var package = Package(name: \"A\")\n").unwrap();
        let mut settings = |body: &str, local: &str| {
            write(&work.root.join("other.swift"), body.as_bytes()).unwrap();
            write(&work.root.join("local.swift"), local.as_bytes()).unwrap();
            build.rewrite(Path::new("unused")).unwrap();
            build.furnish().unwrap();
            fs::read_to_string(&manifest).unwrap()
        };
        let plain = settings("let n = 1", "let a = 1");
        assert!(!plain.contains("-D__SUPERCOV_CLIENT_"));
        let first = "@inlinable public func f() -> Int { 1 }";
        let original = settings(first, "let a = 1");
        assert!(original.contains("-D__SUPERCOV_CLIENT_"));
        assert_eq!(original, settings(first, "let a = 2"));
        assert_ne!(
            original,
            settings("@inlinable public func f() -> Int { 2 }", "let a = 2")
        );
        assert_eq!(plain, settings("let n = 2", "let a = 2"));
    }

    /// The rewriter's answer is checked, and so is what it is said to have
    /// written.
    #[cfg(unix)]
    #[test]
    fn a_rewriter_that_goes_wrong_is_an_error() {
        // The compiler makes a rewriter that copies the answer beside it.
        let swiftc = "while [ \"$1\" != -o ]; do shift; done\nprintf '#!/bin/sh\\n[ ! -e %s/stop ] || exit 3\\ncat %s/told > \"$2\"\\n' \"$HERE\" \"$HERE\" > \"$2\"\nchmod +x \"$2\"";
        let mut work = Work::new("rewriter", "echo '{}'", swiftc);
        let here = work.root.clone();
        work.toolchain
            .environment
            .push(("HERE".into(), here.clone().into()));
        let rewriter = work.toolchain.rewriter(&here).unwrap();
        let told = |text: &str| fs::write(here.join("told"), text).unwrap();
        write(&here.join("a.swift"), b"let a = 1\n").unwrap();
        write(&here.join("t.swift"), b"let t = 1\n").unwrap();
        let of = |targets: Vec<Target>| Package {
            targets,
            ..Package::default()
        };
        // A target may have no source at all.
        let measured = || {
            vec![
                target("None", "library", &[]),
                target("A", "library", &["a.swift"]),
            ]
        };
        told("no answer");
        let why = work.build(of(measured())).rewrite(&rewriter).unwrap_err();
        assert!(why.contains("answer.json"), "{why}");
        fs::write(here.join("stop"), "").unwrap();
        let why = work.build(of(measured())).rewrite(&rewriter).unwrap_err();
        assert!(why.contains("rewriter"), "{why}");
        fs::remove_file(here.join("stop")).unwrap();
        let source = serde_json::to_value(source_of(&["s:0"], vec![(0, 9)])).unwrap();
        let answer = json!({ "next": 9, "files": [source], "cases": [] });
        told(&answer.to_string());
        // It took the file's place with nothing.
        let why = work.build(of(measured())).rewrite(&rewriter).unwrap_err();
        assert!(why.contains("a.swift"), "{why}");
        for (kind, missing) in [("library", "b.swift"), ("test", "u.swift")] {
            let mut build = work.build(of(vec![target("B", kind, &[missing])]));
            assert!(build.rewrite(&rewriter).unwrap_err().contains(missing));
        }
        // One that cannot be kept, or asked for.
        write(&here.join("a.swift"), b"let a = 1\n").unwrap();
        for (place, targets) in [
            ("authored", measured()),
            ("job.json", vec![target("T", "test", &["t.swift"])]),
        ] {
            let mut build = work.build(of(targets));
            build.place = here.join(format!("blocked-{place}"));
            match place {
                "authored" => write(&build.place.join(place), b"").unwrap(),
                _ => fs::create_dir_all(build.place.join(place)).unwrap(),
            }
            let why = build.rewrite(&rewriter).unwrap_err();
            assert!(why.contains(place), "{place}: {why}");
        }
    }

    /// Each build takes out something more, and there is an end to it.
    #[cfg(unix)]
    #[test]
    fn a_package_that_never_builds_is_given_up() {
        let swiftc = "while [ \"$1\" != -o ]; do shift; done\nprintf '#!/bin/sh\\necho x >> %s/again; [ ! -e %s/stop ] || exit 3\\necho \"let a = 1\" > %s/a.swift; cat %s/told > \"$2\"\\n' \"$HERE\" \"$HERE\" \"$HERE\" \"$HERE\" > \"$2\"\nchmod +x \"$2\"";
        let swift = "echo x >> $HERE/builds; at=$(wc -l < $HERE/builds)\necho \"$HERE/a.swift:1:$((at + 1)): error: no $at\"; exit 1";
        let mut work = Work::new("never", swift, swiftc);
        let here = work.root.clone();
        work.toolchain
            .environment
            .push(("HERE".into(), here.clone().into()));
        write(&here.join("a.swift"), b"let a = 1\n").unwrap();
        let names = (0..60).map(|at| format!("s:{at}")).collect::<Vec<_>>();
        let names = names.iter().map(String::as_str).collect::<Vec<_>>();
        let source = source_of(&names, (0..60).map(|at| (at, at)).collect());
        let source = serde_json::to_value(source).unwrap();
        let answer = json!({ "next": 9, "files": [source], "cases": [] });
        fs::write(here.join("told"), answer.to_string()).unwrap();
        let package = Package {
            targets: vec![target("A", "library", &["a.swift"])],
            ..Package::default()
        };
        let rewriter = work.toolchain.rewriter(&here).unwrap();
        let mut build = work.build(package);
        build.rewrite(&rewriter).unwrap();
        assert!(build.build(&rewriter).unwrap().is_err());
        let builds = fs::read_to_string(here.join("builds")).unwrap();
        assert_eq!(builds.lines().count(), ATTEMPTS + 1);
        assert!(build.package.refused.is_empty());
        // And where it cannot be rewritten without what was refused.
        fs::remove_file(here.join("builds")).unwrap();
        fs::write(here.join("stop"), "").unwrap();
        assert!(build.build(&rewriter).unwrap_err().contains("rewriter"));
    }

    /// A new copy gets what was built, and a rewritten file only where the
    /// project's and Supercov's are both as they were.
    #[test]
    fn a_new_copy_gets_what_is_as_it_was() {
        let root =
            std::env::temp_dir().join(format!("supercov-swift-carry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (old, new) = (root.join("old"), root.join("new"));
        let mut package = Package::default();
        for (name, now, was) in [
            ("same.swift", "one", "ours"),
            ("edited.swift", "two", "ours"),
            ("touched.swift", "one", "theirs"),
        ] {
            write(&new.join(name), now.as_bytes()).unwrap();
            write(&old.join(name), was.as_bytes()).unwrap();
            let written = Written {
                from: digest(b"one"),
                to: digest(b"ours"),
            };
            package.written.insert(name.into(), written);
        }
        for (place, state) in [
            ("a", serde_json::to_vec(&package).unwrap()),
            ("b", serde_json::to_vec(&Package::default()).unwrap()),
            ("c", b"not one".to_vec()),
        ] {
            write(&old.join(STATE).join(place).join("state.json"), &state).unwrap();
        }
        carry(&old, &new);
        let now = |name: &str| fs::read_to_string(new.join(name)).unwrap();
        assert_eq!(now("same.swift"), "ours");
        assert_eq!(now("edited.swift"), "two");
        assert_eq!(now("touched.swift"), "one");
        assert_eq!(packages_of(&new).len(), 2);
        fs::remove_dir_all(&root).unwrap();
    }

    /// A command that is about no package of the copy is Swift's own.
    #[cfg(unix)]
    #[test]
    fn a_package_is_looked_for_upwards_and_only_in_the_copy() {
        let work = Work::new("ready", "echo '{}'", "echo '{}'");
        let environment = work.toolchain.environment.clone();
        let readied = |from: &Path, words: &str| {
            let words = words.split_whitespace();
            let mut words = words.map(OsString::from).collect::<Vec<_>>();
            let home = work.root.join("home");
            let run = Run {
                home: &home,
                copy: &work.root,
                from,
                environment: &environment,
                mutants: false,
                leaves: false,
            };
            let ready = run.ready(&mut words);
            ready.map(|built| (built.is_some(), words))
        };
        let inside = work.root.join("app/Sources");
        fs::create_dir_all(&inside).unwrap();
        for (from, words) in [
            (&*inside, "test"),
            (Path::new("/"), "build"),
            (Path::new(""), "build"),
            (&*inside, "--version"),
        ] {
            assert!(!readied(from, words).unwrap().0, "{from:?} {words}");
        }
        write(&work.root.join("app/Package.swift"), b"").unwrap();
        let (is_built, words) = readied(&inside, "test --event-stream-output-path a").unwrap();
        assert!(is_built);
        assert!(words.contains(&"--skip-build".into()));
        // Where the events are to go is not to be noted, and then nothing is
        // to be recorded at all.
        let evidence = evidence_in(&place_of(&work.root, "app"));
        let note = evidence.join(format!("{}.elsewhere", std::process::id()));
        fs::remove_file(&note).unwrap();
        fs::create_dir_all(&note).unwrap();
        assert!(readied(&inside, "test --event-stream-output-path a").is_err());
        fs::remove_dir_all(&evidence).unwrap();
        fs::write(&evidence, "").unwrap();
        assert!(readied(&inside, "test").is_err());
    }

    /// After an edit the command builds the package itself, and is told not to
    /// where it did not get to its tests.
    #[cfg(unix)]
    #[test]
    fn an_edit_is_built_by_the_command_itself() {
        let work = Work::new(
            "edit",
            "case \"$1\" in package) echo '{}'; exit;; esac\ncase \"$*\" in 'build --target SupercovTests'*) echo observer >> \"$HERE/did\"; exit;; *--skip-build*) skips=' built';; esac\necho \"$1$skips\" >> \"$HERE/did\"\n[ \"$1\" = test ] || exec test ! -e \"$HERE/refused\"\n[ -z \"$skips\" ] || exit 4\n[ ! -e \"$HERE/spoiled\" ] || { at=$(cat \"$HERE/spoiled\"); rm -r \"$at\"; touch \"$at\"; }\n[ ! -e \"$HERE/runs\" ] || touch \"$(cat \"$HERE/runs\")/$$.hits\"\nexit $(cat \"$HERE/ends\")",
            "echo '{}'",
        );
        let here = &work.root;
        let mut environment = work.toolchain.environment.clone();
        environment.push(("HERE".into(), here.into()));
        write(&here.join("Package.swift"), b"").unwrap();
        let place = place_of(here, "");
        let run = Run {
            home: here,
            copy: here,
            from: here,
            environment: &environment,
            mutants: false,
            leaves: true,
        };
        let did = || fs::read_to_string(here.join("did")).unwrap();
        // What was edited, how the command ends, and with what the tests left.
        let edited = |name: &str, ends: &str| {
            write(&here.join(name), b"").unwrap();
            fs::write(here.join("ends"), ends).unwrap();
            let _ = fs::remove_file(here.join("did"));
            let given = [OsString::from("test")];
            let mut ready = given.to_vec();
            let built = run.ready(&mut ready).unwrap().unwrap().unwrap();
            built.left.then(|| run.left(built, &ready, &given))
        };
        let built = || {
            let state = fs::read(place.join("state.json")).unwrap();
            let state = serde_json::from_slice::<Package>(&state).unwrap();
            !state.built.is_empty()
        };
        // Never built, it is built first.
        assert_eq!(edited("Sources/a.swift", "0"), None);
        // A cold Linux run builds the observer before the package.
        let first = if cfg!(target_os = "linux") {
            "observer\nbuild\n"
        } else {
            "build\n"
        };
        assert_eq!(did(), first);
        fs::write(here.join("runs"), evidence_in(&place).display().to_string()).unwrap();
        for ends in ["0", "3"] {
            let name = format!("Sources/b{ends}.swift");
            assert_eq!(edited(&name, ends), Some(ends.parse().unwrap()));
            assert_eq!(did(), "test\n");
            assert!(built());
        }
        // Nothing ran: it was not asked for tests, or was not built.
        fs::remove_file(here.join("runs")).unwrap();
        assert_eq!(edited("Sources/c.swift", "0"), Some(0));
        assert!(!built());
        assert_eq!(edited("Sources/d.swift", "0"), None);
        // Even a full rebuild now has the rewriter cached.
        assert_eq!(did(), "build\n");
        assert!(built());
        assert_eq!(edited("Sources/e.swift", "5"), Some(4));
        assert_eq!(did(), "test\nbuild\ntest built\n");
        assert!(built());
        fs::write(here.join("refused"), "").unwrap();
        assert_eq!(edited("Sources/f.swift", "5"), Some(5));
        assert!(!built());
        // Nor can it be readied again where nothing is to be recorded in.
        fs::remove_file(here.join("refused")).unwrap();
        assert_eq!(edited("Sources/g.swift", "0"), None);
        let evidence = evidence_in(&place).display().to_string();
        fs::write(here.join("spoiled"), evidence).unwrap();
        assert_eq!(edited("Sources/h.swift", "5"), Some(5));
        assert_eq!(did(), "test\n");
    }

    /// What a command says is kept, in its order, until it may be said.
    #[cfg(unix)]
    #[test]
    fn what_a_command_says_is_held_until_it_may_be_said() {
        let program = Path::new("sh");
        let kept = |together, opens| {
            let mut command = Command::new(program);
            command.args(["-c", "echo one; echo two >&2; exit 3"]);
            let (ended, held) = held(command, program, together, |_| (), move || opens);
            assert_eq!(code_of(ended), 3);
            let mut kept = held.lock().unwrap().kept.take()?;
            kept.sort();
            let texts = kept.iter().map(|(errors, text)| (*errors, &**text));
            let texts = texts.map(|(errors, text)| (errors, String::from_utf8_lossy(text)));
            Some(
                texts
                    .map(|(errors, text)| format!("{errors} {text}"))
                    .collect::<String>(),
            )
        };
        let apart = "false one\ntrue two\n";
        assert_eq!(kept(None, false).as_deref(), Some(apart));
        for errors in [true, false] {
            let one = kept(Some(errors), false).unwrap();
            assert_eq!(one.replace(&format!("{errors} "), ""), "one\ntwo\n");
        }
        assert_eq!(kept(None, true), None);
        // Without a pipe nothing is held.
        let fault = "swift-build-pipe";
        let none = crate::fault::during(fault, || kept(None, false));
        assert_eq!(none.as_deref(), Some(""));
    }

    /// One that a signal ends, and one that is not there.
    #[cfg(unix)]
    #[test]
    fn a_program_that_is_waited_for_says_what_it_exits_with() {
        let program = Path::new("sh");
        for (does, code) in [("exit 3", 3), ("kill -9 $$", 1)] {
            let mut command = Command::new(program);
            command.args(["-c", does]);
            assert_eq!(waited(command, program), code);
        }
        let program = Path::new("/nowhere/swift");
        assert_eq!(waited(Command::new(program), program), 127);
    }
}
