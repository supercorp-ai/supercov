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
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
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
use crate::xcode_command::Xcode;

/// Where the copy keeps what builds of its packages leave.
pub(crate) const STATE: &str = ".supercov/swift";

/// Where a package has Supercov's targets: SwiftPM looks for no sources in a
/// directory that is hidden.
const OURS: &str = ".supercov-swift";

/// Said to begin what is added to a manifest.
const ADDED: &str = "\n// Added by Supercov, in its copy of the project only.\n";

/// Names the runtime for Swift.
pub(crate) const MAP: &str = "module SupercovRuntime { header \"sc.h\" export * }\n";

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

pub(crate) fn digest(bytes: &[u8]) -> String {
    short(Sha256::new_with_prefix(bytes))
}

/// `path` without the parts that lead back.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

/// Where the copy keeps what it knows of the package in `directory`.
fn place_of(copy: &Path, directory: &str) -> PathBuf {
    let name = match directory {
        "" => "root".to_owned(),
        directory => digest(directory.as_bytes()),
    };
    copy.join(STATE).join(name)
}

/// The packages that the builds of a copy left something of, each with the
/// directory it is kept in.
pub(crate) fn packages_of(copy: &Path) -> Vec<(PathBuf, Package)> {
    // fault-site: swift-build.packages-of
    let entries = fs::read_dir(copy.join(STATE)).into_iter().flatten();
    let mut places = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect::<Vec<_>>();
    places.sort();
    places
        .into_iter()
        .filter_map(|place| {
            let state = fs::read(place.join("state.json")).ok()?;
            Some((place, serde_json::from_slice(&state).ok()?))
        })
        .collect()
}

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
    /// Whether to put the mutants in, and no probes.
    mutants: bool,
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
}

impl Package {
    /// What the compiler said of a mutant that it refused.
    pub(crate) fn said_of(&self, file: &str, mutant: &Mutant) -> Option<&str> {
        let refused = self.refused.get(file)?;
        refused.edits.get(&mutant.edit()).map(String::as_str)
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

    /// Reads what the package is made of: from its manifest as the project has
    /// it, whose answer is kept for as long as that and its files are the same.
    fn describe(&mut self) -> Result<(), String> {
        if let Some(project) = &self.launch.project {
            return self.describe_project(project);
        }
        let manifests = self.manifests();
        let mut seen = Sha256::new();
        seen.update(version());
        seen.update(&self.toolchain.identity);
        seen.update(format!("{:?}", self.launch.options));
        for manifest in &manifests {
            seen.update(self.bytes(manifest)?);
        }
        let resolved = self.directory.join("Package.resolved");
        seen.update(fs::read(resolved).unwrap_or_default());
        files_below(&self.directory, &mut |file| {
            seen.update(file.as_os_str().as_encoded_bytes());
        });
        let seen = short(seen);
        if seen == self.package.described {
            return Ok(());
        }
        for manifest in &manifests {
            let bytes = self.bytes(manifest)?;
            write(&self.copy.join(manifest), &bytes)?;
        }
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
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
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
        if self.launch.project.is_some() {
            found.extend(self.project_modules());
            return found.into_iter().collect();
        }
        let known: &[&str] = if cfg!(target_os = "macos") {
            &[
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
            ]
        } else {
            &["Glibc"]
        };
        let common = [
            "Dispatch",
            "Foundation",
            "Swift",
            "Testing",
            "XCTest",
            "_Concurrency",
        ];
        found.extend(known.iter().chain(&common).map(|name| (*name).to_owned()));
        for directory in &self.toolchain.modules {
            let entries = fs::read_dir(directory).into_iter().flatten().flatten();
            found.extend(entries.filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                Some(name.strip_suffix(".swiftmodule")?.to_owned())
            }));
        }
        found.into_iter().collect()
    }

    /// Puts probes into every file that has changed, or whose refused edits
    /// have.
    fn rewrite(&mut self) -> Result<(), String> {
        let configurations = self.package.facts.keys().cloned().collect::<Vec<_>>();
        let mut files = Vec::new();
        let mut jobs = Vec::new();
        let mut others = Vec::new();
        // What another version of the rewriter wrote is written again.
        let version = version();
        let targets = std::mem::take(&mut self.package.targets);
        let mut kept = BTreeSet::new();
        for target in targets.iter().filter(|target| target.is_measured()) {
            let words = target.words.join(" ");
            let configuration = configurations.iter().position(|known| *known == words);
            for path in &target.sources {
                let bytes = self.bytes(path)?;
                let from = digest(&bytes);
                let refused = self.package.refused.get(path);
                let refused = refused.filter(|refused| refused.of == format!("{version} {from}"));
                let refused =
                    refused.map(|refused| refused.edits.keys().cloned().collect::<Vec<_>>());
                let mode = (self.branches, self.mutants);
                let of =
                    digest(format!("{version} {from} {words} {refused:?} {mode:?}").as_bytes());
                kept.insert(path.clone());
                let known = self.package.files.get(path);
                if known.is_some_and(|known| known.of == of)
                    && self
                        .package
                        .written
                        .get(path)
                        .is_some_and(|written| written.from == from)
                {
                    others.push(self.authored(path));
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
            "mutants": self.mutants,
            "configs": self.package.facts.values().collect::<Vec<_>>(),
            "modules": self.modules(),
            "others": others,
            "tests": tests.iter().map(|(path, _)| self.copy.join(path)).collect::<Vec<_>>(),
            "next": self.package.next.max(FIRST),
        });
        let (asked, answered) = (self.place.join("job.json"), self.place.join("answer.json"));
        write(&asked, job.to_string().as_bytes())?;
        let rewriter = self.toolchain.rewriter(self.home)?;
        let words = [&asked, &answered].map(|path| path.display().to_string());
        self.toolchain.run(
            &rewriter.display().to_string(),
            &words.each_ref().map(String::as_str),
            None,
        )?;
        let answer = fs::read(&answered).map_err(|error| failed(&answered, error))?;
        let answer = serde_json::from_slice::<Answer>(&answer)
            .map_err(|error| failed(&answered, error.into()))?;
        self.package.next = answer.next;
        for ((path, from, of), mut source) in files.into_iter().zip(answer.files) {
            let file = self.copy.join(&path);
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
        if self.launch.project.is_some() {
            return self.furnish_project();
        }
        let (settings, hits) = self.numbers_and_folder();
        let ours = self.directory.join(OURS);
        for (path, text) in [
            ("Runtime/include/sc.h", text_of("sc.h")),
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
        let added = format!(
            r#"{ADDED}for target in package.targets where {all}.contains(target.name) {{
  target.dependencies += ["SupercovProbes", "SupercovRuntime"]
  target.swiftSettings = (target.swiftSettings ?? []) + [.unsafeFlags(["-no-warnings-as-errors", "-index-ignore-system-modules", "-index-ignore-clang-modules"])]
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
            let text = [&bytes, added.as_bytes()].concat();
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

    /// What a build now would be of.
    fn state(&self) -> String {
        let mut state = Sha256::new();
        state.update(&self.package.described);
        state.update(&self.package.around);
        for source in self.package.files.values() {
            state.update(&source.of);
        }
        for cases in self.package.cases.values() {
            state.update(&cases.of);
        }
        short(state)
    }

    /// The command that builds all that the user's own is about to.
    fn build_command(&self) -> (&'static str, Vec<String>) {
        let Some(project) = &self.launch.project else {
            let tests = self.launch.tests.then(|| "--build-tests".to_owned());
            let words = std::iter::once("build".to_owned()).chain(tests);
            let words = words.chain(self.launch.options.iter().cloned());
            return ("swift", words.collect());
        };
        let (_, words) = self.words_of_build(project);
        ("xcodebuild", words)
    }

    /// Builds the package and takes out what the compiler refuses, until it
    /// builds. What the build said comes back where it does not: then the
    /// project itself does not compile, or was not told how.
    fn build(&mut self) -> Result<Said, String> {
        let before = self.package.refused.clone();
        let mut errors = BTreeMap::new();
        let (program, words) = self.build_command();
        let words = words.iter().map(String::as_str).collect::<Vec<_>>();
        for attempt in 0.. {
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
            if attempt == ATTEMPTS || !blamed {
                // The project's own mistake says nothing of the edits.
                self.package.refused = before;
                return Ok(Err(said));
            }
            self.rewrite()?;
        }
        unreachable!("the last attempt returns")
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
        let _ = fs::remove_dir_all(&self.place);
    }

    /// Readies the package and builds it: whether it was built already, and
    /// what the build said. What the package is made of is known before it is
    /// built, and so are the edits the compiler refuses.
    fn all(&mut self) -> Result<(bool, Said), String> {
        self.describe()?;
        self.ask()?;
        self.rewrite()?;
        self.furnish()?;
        // Where nothing is new, the command's own build has nothing to refuse.
        let is_built = self.state() == self.package.built;
        let built = if is_built {
            Ok(Vec::new())
        } else {
            let what = if self.mutants {
                "its mutants"
            } else {
                "probes"
            };
            eprintln!("[supercov] building the copy with {what}");
            self.build()?
        };
        self.package.built = match built {
            Ok(_) => self.state(),
            Err(_) => String::new(),
        };
        Ok((is_built, built))
    }

    fn save(&self) -> Result<(), String> {
        let state = serde_json::to_vec(&self.package).expect("plain data serializes");
        write(&self.place.join("state.json"), &state)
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
    let mut parts = place.rsplitn(3, ':');
    let column = parts.next()?.parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    let path = parts.next()?;
    Some((path.trim_start(), line, column, message))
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
    let is_xcode = program == "xcodebuild";
    let mut arguments = arguments.to_vec();
    let pass = std::env::var_os(PASS_VARIABLE).map(PathBuf::from);
    if let (Some(copy), Ok(from)) = (of(COPY_VARIABLE), std::env::current_dir()) {
        let run = Run {
            home: &home,
            copy: &copy,
            from: &from,
            environment: &environment,
            mutants: pass.is_some(),
        };
        let readied = match is_xcode {
            true => run.ready_project(&mut arguments),
            false => run.ready(&mut arguments),
        };
        match readied {
            Ok(None) => {}
            Ok(Some(Ok(built))) => {
                if let Some(results) = pass.filter(|_| built.launch.tests) {
                    return crate::swift_judge::judge(built, &results, &arguments);
                }
            }
            Ok(Some(Err(said))) => {
                say(is_xcode, &said);
                // What each exits with then.
                return if is_xcode { 65 } else { 1 };
            }
            Err(why) => {
                let what = if is_xcode { "project" } else { "package" };
                eprintln!("[supercov] this {what} is built as it is, and not measured: {why}");
            }
        }
    }
    let program = found(&environment, &program);
    let mut command = Command::new(&program);
    command
        .args(&arguments)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)));
    instead(command, &program)
}

/// Says what a build said, where its program would have.
fn say(is_xcode: bool, said: &[u8]) {
    use std::io::Write as _;
    let _ = match is_xcode {
        true => std::io::stdout().write_all(said),
        false => std::io::stderr().write_all(said),
    };
}

/// Starts `command` in this process's place.
#[cfg(unix)]
fn instead(mut command: Command, program: &Path) -> i32 {
    use std::os::unix::process::CommandExt as _;
    eprintln!("{}: {}", program.display(), command.exec());
    127
}

#[cfg(not(unix))]
fn instead(mut command: Command, program: &Path) -> i32 {
    match command.launch_status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("{}: {error}", program.display());
            127
        }
    }
}

/// Where a stand-in was started, and what for.
struct Run<'a> {
    home: &'a Path,
    copy: &'a Path,
    from: &'a Path,
    environment: &'a [(OsString, OsString)],
    mutants: bool,
}

/// `None` where a command is about nothing that is measured, and what the
/// build said where the project does not compile.
type Readied = Result<Option<Result<Built, Vec<u8>>>, String>;

impl Run<'_> {
    /// Builds the package that `arguments` are about, with probes in it or its
    /// mutants.
    fn ready(&self, arguments: &mut Vec<OsString>) -> Readied {
        let words = words_of(arguments);
        let Some(launch) = Launch::read(&words) else {
            return Ok(None);
        };
        let mut directory = plain(&self.from.join(&launch.package));
        // SwiftPM looks for the package upwards from where it is started.
        while !directory.join(MANIFEST).is_file()
            && directory.starts_with(self.copy)
            && directory.pop()
        {}
        let Ok(local) = directory.strip_prefix(self.copy) else {
            // A package that is not of the copy, as a test may make one.
            return Ok(None);
        };
        if !directory.join(MANIFEST).is_file() {
            return Ok(None);
        }
        let place = place_of(self.copy, &local.to_string_lossy());
        let output = launch.scratch_in(&directory, self.from);
        let events = launch.events.clone();
        let (is_built, built) = match self.build(launch, place, directory, output)? {
            Ok(built) => built,
            Err(said) => return Ok(Some(Err(said))),
        };
        if built.launch.tests {
            let skips = words.iter().any(|word| word == "--skip-build");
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

    /// Builds the Xcode project that `arguments` are about, with probes in it,
    /// and has them run what was built.
    fn ready_project(&self, arguments: &mut Vec<OsString>) -> Readied {
        let Some(project) = Xcode::read(&words_of(arguments)) else {
            return Ok(None);
        };
        // One that only runs tests may name what was built, and no project.
        let last = || {
            let mut packages = packages_of(self.copy).into_iter();
            let is_it =
                |place: &Path, package: &Package| package.is_project && evidence_in(place).is_dir();
            Some(packages.find(|(place, package)| is_it(place, package))?.0)
        };
        let file = project.file_in(self.from);
        let file = file.filter(|file| file.starts_with(self.copy));
        let of = |file: &PathBuf| {
            Some(place_of(
                self.copy,
                file.strip_prefix(self.copy).ok()?.to_str()?,
            ))
        };
        let place = match file.as_ref().and_then(of) {
            None if project.builds() => return Ok(None),
            Some(place) => place,
            None => match last() {
                Some(place) => place,
                None => return Ok(None),
            },
        };
        let launch = Launch {
            tests: project.runs_tests(),
            project: Some(project.clone()),
            ..Launch::default()
        };
        let derived = crate::xcode_build::derived(&project, self.copy, self.from, &place);
        let built = if let Some(file) = file.filter(|_| project.builds()) {
            let directory = file.parent().unwrap_or(&file).to_owned();
            match self.build(launch, place.clone(), directory, derived.clone())? {
                Ok((_, built)) => Some(Ok(built)),
                Err(said) => return Ok(Some(Err(said))),
            }
        } else if evidence_in(&place).is_dir() {
            None
        } else {
            return Ok(None);
        };
        let ours = |end: &str| evidence_in(&place).join(format!("{}.{end}", std::process::id()));
        let results = match &project.results {
            Some(own) => self.from.join(own),
            None => ours("xcresult"),
        };
        if project.runs_tests() {
            write(&ours("results"), results.display().to_string().as_bytes())?;
        }
        let settings = crate::xcode_build::settings(&place);
        let (derived, results) = (derived.display().to_string(), results.display().to_string());
        let words = project.itself(built.is_some(), &derived, &results, &settings);
        *arguments = words.into_iter().map(OsString::from).collect();
        Ok(built)
    }

    /// Readies what `launch` is about, kept in `place`, and builds it: whether
    /// it was built already.
    fn build(
        &self,
        launch: Launch,
        place: PathBuf,
        directory: PathBuf,
        output: PathBuf,
    ) -> Result<Result<(bool, Built), Vec<u8>>, String> {
        let started = Instant::now();
        let toolchain = Toolchain::of(self.environment.to_vec())?;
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
            mutants: self.mutants,
        };
        build.package.is_project = launch.project.is_some();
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
        let done = build.all().and_then(|done| {
            build.package.took += started.elapsed().as_millis() as u64;
            build.save().map(|()| done)
        });
        let (is_built, said) = done.inspect_err(|_| build.undo())?;
        let Build { place, package, .. } = build;
        Ok(said.map(|said| {
            say(launch.project.is_some(), &said);
            let built = Built {
                copy: self.copy.to_owned(),
                launch,
                toolchain,
                from: self.from.to_owned(),
                place,
                package,
            };
            (is_built, built)
        }))
    }
}

fn words_of(arguments: &[OsString]) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_a_path_that_lead_back_are_taken_out() {
        for (path, read) in [("/a/./b/../c", "/a/c"), ("a/..", ""), ("/a", "/a")] {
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
            mutants: false,
        };
        let mut errors = BTreeMap::new();
        let mut blamed = |places: &[(usize, usize)]| {
            let said = places.iter().map(|(line, column)| {
                format!(
                    "{}/a.swift:{line}:{column}: error: no {column}\n",
                    root.display()
                )
            });
            let said = said.collect::<String>() + "/elsewhere.swift:1:1: error: no\n";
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
}
