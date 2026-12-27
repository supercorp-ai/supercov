//! Dart project discovery: what Supercov measures, and what it leaves out.
//!
//! Every Dart package is laid out alike: `lib` is what others import, `bin`
//! its programs and `web` its pages', and tests have directories of their own.
//! So which files are a project's source is known without asking, a repository
//! of many packages included. What a generator wrote beside them says so
//! itself.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::coverage_report::CoverageManifest;
use crate::dart_instrumenter::{
    DartFileObligations, DartPlace, build_dart_obligations, with_call_in_main, with_import,
};
use crate::fault_fs as fs;
use crate::go_instrumenter::{GoProbe, GoProbeTarget};
use crate::integrity::ExplicitIntegrityInputs;
use crate::source_discovery::{ExplicitSourceRoots, automatic_scope, beside_the_product};

/// Files that say what a package depends on.
const DEPENDENCY_FILES: [&str; 3] = ["pubspec.lock", "pubspec.yaml", "pubspec_overrides.yaml"];

/// Files that decide how tests run or what is generated for them.
const CONFIGURATION_FILES: [&str; 7] = [
    ".fvmrc",
    "build.yaml",
    "dart_test.yaml",
    "fvm_config.json",
    "l10n.yaml",
    "melos.yaml",
    "patrol.yaml",
];

/// The directories a package has its tests in, and what only they use.
const TEST_DIRECTORIES: [&str; 6] = [
    "e2e",
    "integration_test",
    "patrol_test",
    "test",
    "test_driver",
    "tests",
];

/// The directories a package has its own code in.
const SOURCE_DIRECTORIES: [&str; 3] = ["bin", "lib", "web"];

/// The first version of Dart with null safety. What is written into the copy
/// is of no use to one before it.
const NULL_SAFETY: (u32, u32) = (2, 12);

/// How generators name what they write beside a package's own files.
const GENERATED_NAMES: [&str; 12] = [
    ".chopper.dart",
    ".freezed.dart",
    ".g.dart",
    ".gr.dart",
    ".mapper.dart",
    ".mocks.dart",
    ".pb.dart",
    ".pbenum.dart",
    ".pbgrpc.dart",
    ".pbjson.dart",
    ".pbserver.dart",
    ".reflectable.dart",
];

const TEST: &str = "test file";
const GENERATED: &str = "generated code";
const NOT_SOURCE: &str = "not in the lib, bin or web of a package";
const APART: &str = "in a package without tests that no other here depends on";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DartFiles {
    /// Relative, `/`-separated paths of the files measured.
    pub sources: Vec<String>,
    /// Those of the tests, and of what only tests use.
    pub tests: Vec<String>,
    pub dependency_files: Vec<PathBuf>,
    /// What decides how the code runs, the project's other Dart included.
    pub configuration_files: Vec<PathBuf>,
    pub excluded: Vec<(String, &'static str)>,
    /// The directories of the project's packages, the root an empty path, each
    /// with what its manifest says.
    pub packages: BTreeMap<String, Pubspec>,
}

/// What a package's `pubspec.yaml` says that matters here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pubspec {
    pub name: String,
    /// The version of Dart its code is written for: major and minor.
    pub language: Option<(u32, u32)>,
    /// Whether it depends on Flutter.
    pub flutter: bool,
    /// Whether it names a package that tests are written with.
    pub tests: bool,
    /// Whether it is of many packages: a workspace of pub's or of Melos's.
    pub many: bool,
    /// The directories of the packages it depends on by where they are.
    pub paths: Vec<String>,
}

/// Packages that a package with tests depends on: each brings the runner's own
/// with it.
const TEST_PACKAGES: [&str; 7] = [
    "bloc_test",
    "flutter_test",
    "integration_test",
    "patrol",
    "test",
    "test_api",
    "test_core",
];

/// The lines of YAML that are `key: value`, each with how far it is indented,
/// without quotes and comments.
pub(crate) fn entries(text: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    text.lines().filter_map(|line| {
        let written = line.trim_start();
        if written.starts_with(['#', '-']) {
            return None;
        }
        let (key, value) = written.split_once(':')?;
        let value = value.split(" #").next().unwrap_or_default();
        Some((
            line.len() - written.len(),
            key.trim().trim_matches(['"', '\'']),
            value.trim().trim_matches(['"', '\'']),
        ))
    })
}

/// What a file of YAML says at `path`, a key in another: an empty text where
/// that is more than a line.
pub(crate) fn value_at<'t>(text: &'t str, path: &[&str]) -> Option<&'t str> {
    // The keys that what is read now is in, each with how far it is indented.
    let mut within = Vec::<(usize, &str)>::new();
    entries(text).find_map(|(indent, key, value)| {
        within.retain(|(outer, _)| *outer < indent);
        within.push((indent, key));
        within
            .iter()
            .map(|(_, key)| *key)
            .eq(path.iter().copied())
            .then_some(value)
    })
}

impl Pubspec {
    pub(crate) fn read(text: &str) -> Self {
        let mut pubspec = Self::default();
        let mut section = "";
        for (indent, key, value) in entries(text) {
            if indent == 0 {
                section = key;
                pubspec.many |= matches!(key, "workspace" | "melos");
                if key == "name" {
                    value.clone_into(&mut pubspec.name);
                }
                continue;
            }
            match section {
                "environment" if key == "sdk" => {
                    pubspec.language = lower_bound(value);
                }
                "dependencies" | "dev_dependencies" | "dependency_overrides" => {
                    let inline = value.split_once("path:").map(|(_, path)| path);
                    let path = if key == "path" { Some(value) } else { inline };
                    pubspec.paths.extend(path.map(|path| {
                        let path = path.split([',', '}']).next().unwrap_or_default();
                        path.trim().trim_matches(['"', '\'']).to_owned()
                    }));
                    pubspec.flutter |= matches!(key, "flutter" | "flutter_test");
                    pubspec.tests |= TEST_PACKAGES.contains(&key);
                }
                _ => {}
            }
        }
        pubspec
    }
}

/// The lowest version a constraint allows, `^3.5.0` or `>=2.17.0 <4.0.0`.
fn lower_bound(constraint: &str) -> Option<(u32, u32)> {
    let digits = constraint.find(|character: char| character.is_ascii_digit())?;
    let mut numbers = constraint[digits..]
        .split(|character: char| !character.is_ascii_digit())
        .map(|number| number.parse().ok());
    numbers.next().flatten().zip(numbers.next().flatten())
}

/// `path` and each directory it is in, the root (an empty path) last.
pub(crate) fn upwards(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |at| {
        (!at.is_empty()).then(|| at.rsplit_once('/').map_or("", |(outer, _)| outer))
    })
}

/// `path` below `directory`, where it is.
fn below<'p>(path: &'p str, directory: &str) -> Option<&'p str> {
    if directory.is_empty() {
        return Some(path);
    }
    let rest = path.strip_prefix(directory);
    rest.and_then(|rest| rest.strip_prefix('/'))
}

fn joined(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

/// Where `path` leads from `directory`, both of the project: `None` out of it.
pub(crate) fn resolve(directory: &str, path: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in directory.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The text of a file: none where it cannot be read, which Dart's own tools
/// say better than Supercov could.
pub(crate) fn text_of(path: &Path) -> String {
    // fault-site: dart-project.text-of
    let bytes = fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl DartFiles {
    /// The directory of the innermost package `file` is in.
    pub fn package_of(&self, file: &str) -> Option<&str> {
        upwards(file)
            .skip(1)
            .find_map(|at| self.packages.get_key_value(at))
            .map(|(package, _)| package.as_str())
    }

    /// Whether a package of the project depends on Flutter.
    pub fn uses_flutter(&self) -> bool {
        self.packages.values().any(|pubspec| pubspec.flutter)
    }

    fn pubspec_of(&self, file: &str) -> Option<&Pubspec> {
        let package = self.package_of(file);
        package.and_then(|package| self.packages.get(package))
    }

    /// The packages beside the one at the root that its tests cannot reach, as
    /// a playground: they have no tests, and no other depends on them. Where
    /// the root is a workspace or no package, all are the project's.
    fn apart(&self, root: &Path) -> BTreeSet<String> {
        let one = |pubspec: &Pubspec| !pubspec.name.is_empty() && !pubspec.many;
        if !self.packages.get("").is_some_and(one) || root.join("melos.yaml").is_file() {
            return BTreeSet::new();
        }
        let named = self.packages.iter().flat_map(|(at, pubspec)| {
            // Melos says where packages are in a file of its own.
            let overrides = root.join(at).join("pubspec_overrides.yaml");
            let overrides = Pubspec::read(&text_of(&overrides)).paths;
            let paths = pubspec.paths.iter().cloned().chain(overrides);
            paths.filter_map(move |path| resolve(at, &path))
        });
        let named = named.collect::<BTreeSet<_>>();
        let packages = self.packages.keys().filter(|at| !at.is_empty());
        let packages = packages.filter(|at| !named.contains(*at));
        let untested = packages.filter(|at| {
            let mut tests = TEST_DIRECTORIES.iter();
            !tests.any(|tests| root.join(at).join(tests).is_dir())
        });
        untested.cloned().collect()
    }

    fn walk(&mut self, root: &Path, directory: &str) -> Result<Vec<String>, String> {
        let at = root.join(directory);
        let unreadable = |error| format!("could not read {}: {error}", at.display());
        // fault-site: dart-project.walk.read-dir
        let mut entries = fs::read_dir(&at)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(unreadable)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        let package = entries
            .iter()
            .any(|entry| entry.file_name() == "pubspec.yaml");
        if package {
            let pubspec = Pubspec::read(&text_of(&at.join("pubspec.yaml")));
            self.packages.insert(directory.to_owned(), pubspec);
        }
        let mut found = Vec::new();
        for entry in entries {
            // A name that is no UTF-8 is one no report could write.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = joined(directory, &name);
            // Links are neither followed nor measured: what one leads to is
            // measured where it is.
            // fault-site: dart-project.walk.file-type
            let kind = fs::file_type(&entry).map_err(unreadable)?;
            if DEPENDENCY_FILES.contains(&name.as_str()) {
                self.dependency_files.push(PathBuf::from(path));
            } else if CONFIGURATION_FILES.contains(&name.as_str()) {
                self.configuration_files.push(PathBuf::from(path));
            } else if kind.is_file() {
                if name.ends_with(".dart") {
                    found.push(path);
                }
            } else if kind.is_dir() {
                let built = package && name == "build";
                if name.starts_with('.')
                    || matches!(name.as_str(), "node_modules" | "Pods")
                    || built && !at.join("build/pubspec.yaml").is_file()
                {
                    continue;
                }
                found.extend(self.walk(root, &path)?);
            }
        }
        Ok(found)
    }

    /// Why a file is not measured, by where it is: `None` where it is, unless
    /// it was generated.
    fn left_out(&self, file: &str) -> Option<&'static str> {
        let packages = upwards(file)
            .skip(1)
            .filter(|at| self.packages.contains_key(*at))
            .collect::<Vec<_>>();
        // A package among another's tests is one of its tests' own, and one
        // among its examples is an example.
        let inside = packages.iter().filter_map(|package| below(file, package));
        for path in inside {
            let first = path.split_once('/').map(|(first, _)| first);
            if first.is_some_and(|first| TEST_DIRECTORIES.contains(&first)) {
                return Some(TEST);
            }
            if let Some(reason) = beside_the_product(path) {
                return Some(reason);
            }
        }
        let own = packages.first().and_then(|package| below(file, package));
        let first = own.and_then(|path| Some(path.split_once('/')?.0));
        if !first.is_some_and(|first| SOURCE_DIRECTORIES.contains(&first)) {
            // `lib/bloc_test.dart` is what the package `bloc_test` offers.
            return Some(if file.ends_with("_test.dart") {
                TEST
            } else {
                NOT_SOURCE
            });
        }
        None
    }
}

/// Whether a file begins by saying that a program wrote it.
fn says_it_was_generated(source: &str) -> bool {
    let mut lines = source
        .lines()
        .map(str::trim)
        .take_while(|line| line.is_empty() || line.starts_with(['/', '*']))
        .map(str::to_ascii_lowercase);
    lines.any(|line| {
        let said = line.trim_start_matches(['/', '*', ' ']);
        said.starts_with("generated by ")
            || said.starts_with("file generated by ")
            || said.contains("generat")
                && ["edit", "modif", "change", "touch"].iter().any(|change| {
                    ["not", "n't", "never"]
                        .iter()
                        .any(|no| said.contains(&format!("{no} {change}")))
                })
    })
}

/// The files `flutter gen-l10n` writes, as `l10n.yaml` of `package` says: how
/// their paths begin.
fn localizations(root: &Path, package: &str) -> Option<String> {
    let file = root.join(package).join("l10n.yaml");
    if !file.is_file() {
        return None;
    }
    let text = text_of(&file);
    let said = |name: &str| {
        let mut entries = entries(&text);
        entries.find_map(|(_, key, value)| (key == name && !value.is_empty()).then_some(value))
    };
    let directory = said("output-dir").or_else(|| said("arb-dir"));
    let name = said("output-localization-file").unwrap_or("app_localizations.dart");
    let name = name.strip_suffix(".dart").unwrap_or(name);
    let directory = resolve(package, directory.unwrap_or("lib/l10n"))?;
    Some(joined(&directory, name))
}

/// The project's files. Where somebody named the source roots (`roots`), every
/// Dart file that is not a test's or a generator's is a source until they
/// narrow it.
pub fn discover_dart_files(root: &Path, roots: bool) -> Result<DartFiles, String> {
    let mut files = DartFiles::default();
    let found = files.walk(root, "")?;
    if files.packages.is_empty() {
        files.packages.insert(String::new(), Pubspec::default());
    }
    let apart = files.apart(root);
    let localizations = files
        .packages
        .keys()
        .filter_map(|package| localizations(root, package))
        .collect::<Vec<_>>();
    let reasons = found.iter().map(|file| {
        let of_its_own = || files.package_of(file).filter(|at| apart.contains(*at));
        files.left_out(file).or_else(|| of_its_own().map(|_| APART))
    });
    let reasons = reasons.collect::<Vec<_>>();
    let generated = crate::threads::parallel_map(
        &found.iter().zip(&reasons).collect::<Vec<_>>(),
        |(file, reason)| {
            let translated = localizations.iter().any(|begins| {
                file.strip_prefix(begins.as_str())
                    .is_some_and(|rest| rest.starts_with(['.', '_']))
            });
            let named = GENERATED_NAMES.iter().any(|name| file.ends_with(name));
            !matches!(reason, Some(TEST))
                && (named || translated || says_it_was_generated(&text_of(&root.join(file))))
        },
    );
    for ((file, reason), generated) in found.into_iter().zip(reasons).zip(generated) {
        let beside = reason.is_some_and(|reason| !matches!(reason, TEST | NOT_SOURCE));
        let reason = if generated { Some(GENERATED) } else { reason };
        match reason {
            Some(TEST) => {
                files.excluded.push((file.clone(), TEST));
                files.tests.push(file);
            }
            Some(reason) if !roots || reason == GENERATED => {
                if !beside {
                    files.configuration_files.push(PathBuf::from(&file));
                }
                files.excluded.push((file, reason));
            }
            _ => files.sources.push(file),
        }
    }
    Ok(files)
}

/// Integrity inputs: sources and tests are hashed separately, dependency and
/// configuration files identify the environment, and the test command
/// identifies execution.
pub fn dart_integrity_inputs(files: &DartFiles, command: &[String]) -> ExplicitIntegrityInputs {
    ExplicitIntegrityInputs {
        source_files: files.sources.iter().map(PathBuf::from).collect(),
        test_files: files.tests.iter().map(PathBuf::from).collect(),
        dependency_files: files.dependency_files.clone(),
        configuration_files: files.configuration_files.clone(),
        execution_configuration: command.join("\0").into_bytes(),
    }
}

/// What the numbers a run writes stand for, every file's counted on from
/// where the one before it left off.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DartNumbers {
    /// Where in `probes` those of each number begin. The first is no
    /// number's: they count from 1.
    begins: Vec<u32>,
    probes: Vec<u32>,
}

impl DartNumbers {
    /// The probes `number` proves: none where no file has it, as when the
    /// evidence is of another run.
    pub fn proven_by(&self, number: u32) -> &[u32] {
        let number = number as usize;
        match self.begins.get(number..number + 2) {
            Some(&[begin, end]) => &self.probes[begin as usize..end as usize],
            _ => &[],
        }
    }

    /// How many numbers there are.
    pub fn count(&self) -> usize {
        self.begins.len().saturating_sub(2)
    }
}

/// A file no probe is in is a hole in what the run measured, and the manifest
/// says so: a line of the run's output scrolls past.
fn unmeasured(file: &str, kind: &str, reason: &str) -> Value {
    serde_json::json!({
        "id": crate::go_instrumenter::stable_obligation_id("dart", file, "unparseable", 0, 0),
        "kind": kind,
        "file": file,
        // The surface is the whole file: nothing in it was read.
        "source": file,
        "line": 1,
        "column": 1,
        "reason": format!(
            "{reason}; the file carries no obligations and nothing in it counts towards this run"
        ),
    })
}

/// The obligations of a project's files, each file's counted on from where
/// the one before it left off.
struct Merged {
    manifest: CoverageManifest,
    probes: BTreeMap<u64, GoProbe>,
    decision_widths: Vec<u8>,
    numbers: DartNumbers,
}

impl Merged {
    fn new() -> Self {
        Self {
            manifest: CoverageManifest {
                metrics: None,
                decisions: Vec::new(),
                points: Vec::new(),
                branches: Vec::new(),
                limitations: Vec::new(),
                unmeasured: Vec::new(),
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: BTreeMap::new(),
            },
            probes: BTreeMap::new(),
            decision_widths: Vec::new(),
            numbers: DartNumbers {
                begins: vec![0],
                probes: Vec::new(),
            },
        }
    }

    /// Takes a file's obligations out of `file`, and says how many numbers come
    /// before its own.
    fn add(&mut self, file: &mut DartFileObligations) -> u64 {
        let before = self.numbers.begins.len() as u64 - 1;
        let probes = self.probes.len() as u64;
        let decisions = self.decision_widths.len() as u32;
        let widths = file.manifest.decisions.iter();
        self.decision_widths
            .extend(widths.map(|decision| decision.conditions.len() as u8));
        let manifest = &mut self.manifest;
        manifest.decisions.append(&mut file.manifest.decisions);
        manifest.points.append(&mut file.manifest.points);
        manifest.branches.append(&mut file.manifest.branches);
        manifest.limitations.append(&mut file.manifest.limitations);
        for (_, mut probe) in std::mem::take(&mut file.probes) {
            probe.id += probes;
            if let GoProbeTarget::End {
                decision,
                alternative,
                ..
            } = &mut probe.target
            {
                *decision += decisions;
                *alternative += probes as u32;
            }
            self.probes.insert(probe.id, probe);
        }
        for number in 1..=file.taken {
            self.numbers.begins.push(self.numbers.probes.len() as u32);
            let proven = file.numbers.get(&number).into_iter().flatten();
            let proven = proven.map(|probe| (probe + probes) as u32);
            self.numbers.probes.extend(proven);
        }
        before
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreparedDartProject {
    pub files: DartFiles,
    pub manifest: CoverageManifest,
    pub probes: BTreeMap<u64, GoProbe>,
    /// Conditions per decision, in the manifest's order.
    pub decision_widths: Vec<u8>,
    pub numbers: DartNumbers,
    /// How many of the sources were read.
    pub measured: usize,
    /// Each file the copy has otherwise, and its text there: the sources with
    /// their probes, and the test files that say which test runs.
    pub written: Vec<(String, String)>,
    /// Files that were not read, with the reason.
    pub unparseable: Vec<(String, String)>,
}

/// The name of the folder in the copy that holds what the probes need.
pub const RUNTIME: &str = ".supercov/dart";

/// `text` as a string of Dart's.
pub(crate) fn dart_string(text: &str) -> String {
    let mut written = String::with_capacity(text.len() + 2);
    written.push('\'');
    text.chars().for_each(|character| {
        if matches!(character, '\\' | '\'' | '$') {
            written.push('\\');
        }
        written.push(character);
    });
    written.push('\'');
    written
}

/// The file of the runtime called `name` in the copy at `workspace`, as a
/// string of Dart's that imports it from anywhere.
fn runtime_file(workspace: &Path, name: &str) -> String {
    let file = workspace.join(RUNTIME).join(name);
    dart_string(&crate::workspace::file_url(&file))
}

/// Whether the package at `package` can import `package:test_api`, which is
/// what the tests' runners are made of. Where nobody ran `pub get` yet, which
/// the tests' command then does, its manifest says.
fn has_test_api(root: &Path, package: &str, pubspec: Option<&Pubspec>) -> bool {
    let at = root.join(package);
    let mut configurations = at
        .ancestors()
        .map(|directory| directory.join(".dart_tool/package_config.json"));
    match configurations.find(|file| file.is_file()) {
        Some(file) => text_of(&file).contains("\"test_api\""),
        None => pubspec.is_some_and(|pubspec| pubspec.tests),
    }
}

/// Which library each part is of, by what the libraries say.
fn owners(read: &[(&String, String, DartFileObligations)]) -> BTreeMap<String, String> {
    let mut owners = BTreeMap::new();
    for (library, _, obligations) in read {
        let directory = library.rsplit_once('/').map_or("", |(outer, _)| outer);
        let parts = obligations.parts.iter();
        let parts = parts.filter_map(|part| resolve(directory, part));
        owners.extend(parts.map(|part| (part, (*library).clone())));
    }
    owners
}

/// The project at `root`, whose files are `files`, each source read and given
/// its probes for the copy that is to be at `workspace`.
pub fn prepare_dart_project(
    root: &Path,
    workspace: &Path,
    mut files: DartFiles,
    roots: Option<&ExplicitSourceRoots>,
) -> Result<PreparedDartProject, String> {
    if let Some(roots) = roots {
        roots.narrow(&mut files.sources, &mut files.excluded, String::as_str);
        roots.refuse_if_empty(files.sources.len(), "Dart")?;
    }
    if files.sources.is_empty() {
        return Err(
            "no Dart source files were found to measure; Supercov measures the lib, bin and web of each package below the current directory. Name the directories that hold your own code in SUPERCOV_SOURCE_ROOTS"
                .into(),
        );
    }
    let parsed = crate::threads::parallel_map(&files.sources, |file| {
        // fault-site: dart-project.prepare.read
        let source = fs::read_to_string(root.join(file)).map_err(|error| error.to_string())?;
        let package = files.pubspec_of(file).and_then(|pubspec| pubspec.language);
        let language = language_of(&source).or(package);
        if let Some((major, minor)) = language.filter(|version| *version < NULL_SAFETY) {
            return Err(format!(
                "it is written for Dart {major}.{minor}, and Supercov measures code with null safety, of Dart 2.12 or later"
            ));
        }
        // Where nothing says, without what older ones do not have.
        let patterns = language.is_some_and(|version| version >= (3, 0));
        let obligations = build_dart_obligations(file, &source, patterns)?;
        Ok::<_, String>((source, obligations))
    });
    let mut unparseable = Vec::new();
    let mut read = Vec::new();
    let parsed = files.sources.iter().zip(parsed);
    parsed.for_each(|(file, parsed)| match parsed {
        Ok((source, obligations)) => read.push((file, source, obligations)),
        Err(reason) => unparseable.push((file.clone(), reason)),
    });
    let import =
        |prefix: &str, name: &str| format!("import {} as {prefix};", runtime_file(workspace, name));
    let mut written = Vec::new();
    // A part has its library's imports, and a library nothing is measured of
    // is given the one its parts need.
    let owners = owners(&read);
    let own = read
        .iter()
        .filter(|(_, _, obligations)| obligations.part_of.is_none())
        .map(|(file, _, _)| (*file).clone())
        .collect::<BTreeSet<_>>();
    let mut given = BTreeSet::new();
    read.retain(|(file, _, obligations)| {
        let Some(said) = &obligations.part_of else {
            return true;
        };
        let directory = file.rsplit_once('/').map_or("", |(outer, _)| outer);
        let library = owners.get(*file).cloned().or_else(|| {
            let named = said.ends_with(".dart").then(|| resolve(directory, said));
            named.flatten()
        });
        let library = library.unwrap_or_default();
        if own.contains(&library) || given.contains(&library) {
            return true;
        }
        let text = fs::read_to_string(root.join(&library)).map_err(|error| error.to_string());
        let text = text.and_then(|text| with_import(&text, &import("_$s", "supercov.dart")));
        match text {
            Ok(text) => {
                written.push((library.clone(), text));
                given.insert(library);
                true
            }
            Err(_) => {
                let reason = format!("the library it is part of, `{said}`, was not found");
                unparseable.push(((*file).clone(), reason));
                false
            }
        }
    });
    let mut project = Merged::new();
    let mut texts = Vec::new();
    for (number, (file, source, mut obligations)) in read.into_iter().enumerate() {
        let before = project.add(&mut obligations);
        texts.push((number + 1, file, source, obligations, before));
    }
    for (file, reason) in &unparseable {
        let limitation = unmeasured(file, "file-does-not-parse", reason);
        project.manifest.limitations.push(limitation);
    }
    let runtime = runtime_file(workspace, "supercov.dart");
    let instrumented =
        crate::threads::parallel_map(&texts, |(number, file, source, obligations, numbers)| {
            let place = DartPlace {
                file: *number,
                numbers: *numbers,
                runtime: &runtime,
            };
            // One with nothing to say is left as it is.
            let silent = obligations.taken == 0 && obligations.parts.is_empty();
            (!silent).then(|| ((*file).clone(), obligations.render(source, &place)))
        });
    written.extend(instrumented.into_iter().flatten());
    let measured = texts.len();
    let attaching = import("_$a", "attach.dart");
    let attached = crate::threads::parallel_map(&files.tests, |file| {
        let package = files.package_of(file).unwrap_or_default();
        let text = text_of(&root.join(file));
        if !text.contains("main") || !has_test_api(root, package, files.packages.get(package)) {
            return None;
        }
        let call = format!("_$a.attach({})", dart_string(file));
        let text = with_call_in_main(&text, &attaching, &call, "_$a.n");
        text.ok().flatten().map(|text| (file.clone(), text))
    });
    written.extend(attached.into_iter().flatten());

    let Merged {
        mut manifest,
        probes,
        decision_widths,
        mut numbers,
    } = project;
    numbers.begins.push(numbers.probes.len() as u32);
    let scope = match roots {
        Some(roots) => roots
            .scope(&files.sources, &files.excluded)
            .map_err(|error| error.to_string())?,
        None => {
            let unread = |file: &&String| unparseable.iter().any(|(path, _)| path == *file);
            let because = |reason: &'static str| move |file: &String| (file.clone(), reason.into());
            let left_out = files.excluded.iter();
            automatic_scope(
                files
                    .sources
                    .iter()
                    .filter(|file| !unread(file))
                    .map(because("Dart application source")),
                files
                    .sources
                    .iter()
                    .filter(unread)
                    .map(because("could not be parsed"))
                    .chain(left_out.map(|(file, reason)| (file.clone(), (*reason).to_owned()))),
            )
        }
    };
    manifest.scope = Some(serde_json::to_value(scope).expect("plain data serializes"));
    Ok(PreparedDartProject {
        files,
        manifest,
        probes,
        decision_widths,
        numbers,
        measured,
        written,
        unparseable,
    })
}

/// The version of Dart a file says it is written for: `// @dart=2.19`.
fn language_of(source: &str) -> Option<(u32, u32)> {
    let mut lines = source
        .lines()
        .map(str::trim)
        .take_while(|line| line.is_empty() || line.starts_with(['/', '*', '#']));
    lines.find_map(|line| {
        let said = line
            .strip_prefix("//")?
            .trim_start()
            .strip_prefix("@dart")?;
        lower_bound(said.trim_start().strip_prefix('=')?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    /// A project of `files`, each a path and what is in it.
    fn project(files: &[(&str, &str)]) -> TestDirectory {
        let root = tempfile::tempdir().unwrap().keep();
        for (file, text) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        TestDirectory::adopt(root)
    }

    fn found(root: &Path) -> DartFiles {
        discover_dart_files(root, false).unwrap()
    }

    fn prepared(root: &Path) -> Result<PreparedDartProject, String> {
        let workspace = Path::new("/copy");
        prepare_dart_project(root, workspace, found(root), None)
    }

    /// Why each file that is not measured is not.
    fn reasons(files: &DartFiles) -> Vec<String> {
        let reasons = files.excluded.iter();
        let reasons = reasons.map(|(file, reason)| format!("{file}: {reason}"));
        reasons.collect()
    }

    fn paths(files: &[PathBuf]) -> Vec<&str> {
        files.iter().map(|file| file.to_str().unwrap()).collect()
    }

    /// What a file has in the copy, if it is not as the project has it.
    fn copied<'p>(project: &'p PreparedDartProject, file: &str) -> Option<&'p str> {
        let mut written = project.written.iter();
        written.find_map(|(path, text)| (path == file).then_some(text.as_str()))
    }

    #[test]
    fn yaml_is_read_by_its_keys() {
        let text =
            "a: 1 # one\n'b':\n  - c: 2\n  d: \"3\"\n  # e: 4\n  f:\n    g: 5#6\nh: 7\nd: 8\n";
        for (path, value) in [
            (["a"].as_slice(), Some("1")),
            (&["b"], Some("")),
            (&["b", "d"], Some("3")),
            (&["b", "f", "g"], Some("5#6")),
            (&["d"], Some("8")),
            (&["b", "c"], None),
            (&["b", "e"], None),
            (&["g"], None),
        ] {
            assert_eq!(value_at(text, path), value, "{path:?}");
        }
    }

    #[test]
    fn a_manifest_says_what_its_package_is_written_for() {
        let read = |text: &str| Pubspec::read(text);
        let flutter = "name: shop\nenvironment:\n  sdk: '>=2.17.0 <4.0.0'\n  flutter: '>=3.0.0'\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n";
        assert_eq!(
            read(flutter),
            Pubspec {
                name: "shop".into(),
                language: Some((2, 17)),
                flutter: true,
                tests: true,
                ..Pubspec::default()
            }
        );
        let dart =
            "name: 'args'\nenvironment:\n  sdk: ^3.5.0\ndev_dependencies:\n  test: ^1.16.0\n";
        assert_eq!(
            read(dart),
            Pubspec {
                name: "args".into(),
                language: Some((3, 5)),
                tests: true,
                ..Pubspec::default()
            }
        );
        // What it is used with is no package that it needs.
        let neither =
            "name: a\nenvironment:\n  sdk: any\n  flutter: 3.0.0\ndependencies:\n  meta: ^1.0.0\n";
        assert_eq!(
            read(neither),
            Pubspec {
                name: "a".into(),
                ..Pubspec::default()
            }
        );
        assert_eq!(lower_bound("3"), None);
        assert_eq!(lower_bound("3.x"), None);
    }

    /// Every package of a repository is measured, each by its own layout.
    #[test]
    fn a_repository_of_packages_is_read_by_their_layout() {
        let root = project(&[
            ("pubspec.yaml", "name: _\nworkspace:\n  - packages/a\n"),
            ("pubspec.lock", ""),
            ("melos.yaml", ""),
            ("tool/release.dart", ""),
            ("packages/a/pubspec.yaml", "name: a\n"),
            ("packages/a/build.yaml", ""),
            ("packages/a/bin/a.dart", ""),
            ("packages/a/lib/a.dart", ""),
            ("packages/a/lib/a_test.dart", ""),
            ("packages/a/lib/a.g.dart", ""),
            ("packages/a/lib/src/test/fake.dart", ""),
            ("packages/a/web/main.dart", ""),
            ("packages/a/build/lib/copied.dart", ""),
            ("packages/a/.dart_tool/build/entry.dart", ""),
            ("packages/a/example/lib/main.dart", ""),
            ("packages/a/example/pubspec.yaml", "name: a_example\n"),
            ("packages/a/test/a_test.dart", ""),
            ("packages/a/test/helper.dart", ""),
            ("packages/a/test/app/lib/app.dart", ""),
            ("packages/a/test/app/pubspec.yaml", "name: app\n"),
            ("packages/a/integration_test/app_test.dart", ""),
            ("packages/a/single_test.dart", ""),
            ("packages/b/pubspec.yaml", "name: b\n"),
            (
                "packages/b/lib/b.dart",
                "// GENERATED CODE - DO NOT MODIFY BY HAND\n",
            ),
            ("packages/b/ios/Pods/c/lib/c.dart", ""),
            ("packages/b/lib/readme.md", ""),
        ]);
        let files = found(&root);
        assert_eq!(
            files.sources,
            [
                "packages/a/bin/a.dart",
                "packages/a/lib/a.dart",
                "packages/a/lib/a_test.dart",
                "packages/a/lib/src/test/fake.dart",
                "packages/a/web/main.dart",
            ]
        );
        assert_eq!(
            files.tests,
            [
                "packages/a/integration_test/app_test.dart",
                "packages/a/single_test.dart",
                "packages/a/test/a_test.dart",
                "packages/a/test/app/lib/app.dart",
                "packages/a/test/helper.dart",
            ]
        );
        assert_eq!(
            reasons(&files),
            [
                "packages/a/example/lib/main.dart: example",
                "packages/a/integration_test/app_test.dart: test file",
                "packages/a/lib/a.g.dart: generated code",
                "packages/a/single_test.dart: test file",
                "packages/a/test/a_test.dart: test file",
                "packages/a/test/app/lib/app.dart: test file",
                "packages/a/test/helper.dart: test file",
                "packages/b/lib/b.dart: generated code",
                "tool/release.dart: not in the lib, bin or web of a package",
            ]
        );
        assert_eq!(
            paths(&files.configuration_files),
            [
                "melos.yaml",
                "packages/a/build.yaml",
                "packages/a/lib/a.g.dart",
                "packages/b/lib/b.dart",
                "tool/release.dart",
            ]
        );
        assert_eq!(
            paths(&files.dependency_files),
            [
                "packages/a/example/pubspec.yaml",
                "packages/a/pubspec.yaml",
                "packages/a/test/app/pubspec.yaml",
                "packages/b/pubspec.yaml",
                "pubspec.lock",
                "pubspec.yaml",
            ]
        );
        for (file, package) in [
            ("packages/a/lib/src/test/fake.dart", Some("packages/a")),
            (
                "packages/a/example/lib/main.dart",
                Some("packages/a/example"),
            ),
            ("packages/c/lib/c.dart", Some("")),
        ] {
            assert_eq!(files.package_of(file), package, "{file}");
        }
        assert!(!files.uses_flutter());
    }

    /// Without a manifest the root is read as a package.
    #[test]
    fn a_package_may_be_called_build() {
        let root = project(&[
            ("pubspec.yaml", "name: a\nworkspace:\n  - build\n"),
            ("build/pubspec.yaml", "name: build\n"),
            ("build/lib/build.dart", ""),
            ("build/build/lib/left.dart", ""),
            ("packages/b/pubspec.yaml", "name: b\n"),
            ("packages/b/build/lib/left.dart", ""),
        ]);
        assert_eq!(found(&root).sources, ["build/lib/build.dart"]);
    }

    #[test]
    fn a_directory_without_a_manifest_is_a_package() {
        let root = project(&[("lib/a.dart", ""), ("test/a_test.dart", "")]);
        let files = found(&root);
        assert_eq!(files.sources, ["lib/a.dart"]);
        assert_eq!(files.tests, ["test/a_test.dart"]);
        assert_eq!(files.packages.keys().collect::<Vec<_>>(), [""]);
    }

    /// A name no report could write is passed over, and so is a directory
    /// with nothing in it. One that cannot be read stops the run.
    #[test]
    fn a_project_is_read_down_to_its_last_directory() {
        let root = project(&[
            ("app/pubspec.yaml", "name: a\n"),
            ("app/lib/src/a.dart", ""),
            ("scripts/build.dart", ""),
        ]);
        fs::create_dir_all(root.join("app/lib/empty")).unwrap();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"app/lib/\xff.dart");
            fs::write(root.join(name), "").unwrap();
        }
        assert_eq!(found(&root).sources, ["app/lib/src/a.dart"]);
        for (fault, at) in [
            ("fs.file_type#dart-project.walk.file-type", ""),
            ("fs.read_dir#dart-project.walk.read-dir@2", "app"),
        ] {
            let failed =
                crate::fault::during(fault, || discover_dart_files(&root, false).map(|_| ()));
            let error = failed.unwrap_err();
            let named = format!("could not read {}: ", root.join(at).display());
            assert!(error.starts_with(&named), "{fault}: {error}");
        }
    }

    #[test]
    fn generated_code_says_so_in_its_name_or_its_first_lines() {
        for (source, generated) in [
            ("// GENERATED CODE - DO NOT MODIFY BY HAND\n", true),
            (
                "\n/// Generated by the protocol buffer compiler.  DO NOT EDIT!\n",
                true,
            ),
            (
                "/*\n * This file was generated. Please don't change it.\n */\n",
                true,
            ),
            ("// Generated file. Do not touch.\n", true),
            ("// File generated by FlutterFire CLI.\n", true),
            (
                "// Autogenerated from Pigeon (v1.0), do not edit directly.\n",
                true,
            ),
            ("// Reads generated code.\n", false),
            ("// Numbers are generated here; edit the seed.\n", false),
            (
                "import 'a.dart';\n// GENERATED CODE - DO NOT MODIFY BY HAND\n",
                false,
            ),
            ("", false),
        ] {
            assert_eq!(says_it_was_generated(source), generated, "{source}");
        }
    }

    /// A package that no test reaches is not the project's to cover, unless
    /// the project is made of many.
    #[test]
    fn a_package_apart_from_the_one_at_the_root_is_not_measured() {
        let measured = |manifest: &str, more: &[(&str, &str)]| {
            let mut files = vec![
                ("pubspec.yaml", manifest),
                ("lib/a.dart", ""),
                ("play/pubspec.yaml", "name: play"),
                ("play/lib/p.dart", ""),
                ("kit/pubspec.yaml", "name: kit"),
                ("kit/lib/k.dart", ""),
                ("app/pubspec.yaml", "name: app"),
                ("app/lib/b.dart", ""),
                ("app/test/b_test.dart", ""),
            ];
            files.extend(more);
            let root = project(&files);
            discover_dart_files(&root, false).unwrap().sources
        };
        let one = "name: a\ndependencies:\n  kit:\n    path: ./kit\n";
        assert_eq!(
            measured(one, &[]),
            ["app/lib/b.dart", "kit/lib/k.dart", "lib/a.dart"]
        );
        let inline = "name: a\ndev_dependencies:\n  kit: {path: 'kit'}\n";
        assert_eq!(measured(inline, &[]).len(), 3);
        let overridden = [(
            "pubspec_overrides.yaml",
            "dependency_overrides:\n  kit:\n    path: kit\n",
        )];
        assert_eq!(measured("name: a\n", &overridden).len(), 3);
        assert_eq!(measured("name: a\n", &[]).len(), 2);
        assert_eq!(measured("name: a\nworkspace:\n  - kit\n", &[]).len(), 4);
        assert_eq!(measured("name: a\n", &[("melos.yaml", "")]).len(), 4);
    }

    /// `flutter gen-l10n` writes nothing about itself into its files.
    #[test]
    fn localizations_are_generated_code() {
        let source = |configuration: &str, file: &str| {
            let root = project(&[
                ("pubspec.yaml", "name: a\n"),
                ("l10n.yaml", configuration),
                (file, "class A {}"),
            ]);
            !found(&root).sources.is_empty()
        };
        let arb = "arb-dir: lib/l10n\n";
        assert!(!source(arb, "lib/l10n/app_localizations.dart"));
        assert!(!source(arb, "lib/l10n/app_localizations_en.dart"));
        assert!(source(arb, "lib/l10n/app_localizations2.dart"));
        assert!(source(arb, "lib/l10n/l10n.dart"));
        assert!(!source("", "lib/l10n/app_localizations.dart"));
        let named = "arb-dir: lib/arb\noutput-dir: lib/said\noutput-localization-file: s.dart\n";
        assert!(!source(named, "lib/said/s_de.dart"));
        assert!(source(named, "lib/arb/app_localizations.dart"));
        // One that says nothing, and one that is not in the project.
        let nothing = "arb-dir: lib/arb\noutput-dir:\n";
        assert!(!source(nothing, "lib/arb/app_localizations.dart"));
        let outside = "output-dir: ../../said\n";
        assert!(source(outside, "lib/l10n/app_localizations.dart"));
    }

    /// Somebody who names the source roots measures what is in them, but no
    /// test and no generated code.
    #[test]
    fn named_roots_hold_the_source_instead_of_the_layout() {
        let files = [
            ("pubspec.yaml", "name: a\n"),
            ("lib/a.dart", "a() {}"),
            ("tool/b.dart", "b() {}"),
            ("tool/b.g.dart", "c() {}"),
            ("tool/test/d_test.dart", "d() {}"),
        ];
        let root = project(&files);
        let files = discover_dart_files(&root, true).unwrap();
        assert_eq!(files.sources, ["lib/a.dart", "tool/b.dart"]);
        let environment = |roots: &str| {
            let said = [("SUPERCOV_SOURCE_ROOTS".to_owned(), roots.to_owned())];
            let roots = ExplicitSourceRoots::from_environment_in(&root, &root, &said.into());
            let roots = roots.unwrap();
            prepare_dart_project(&root, Path::new("/copy"), files.clone(), roots.as_ref())
        };
        let project = environment("tool").unwrap();
        assert_eq!(project.files.sources, ["tool/b.dart"]);
        assert_eq!(project.measured, 1);
        assert_eq!(project.manifest.points[0].file, "tool/b.dart");
        let nothing = environment("test").unwrap_err();
        assert!(nothing.contains("Dart"), "{nothing}");
    }

    /// Each file's numbers, probes and decisions go on where the one before it
    /// left off, and a file is written with its own.
    #[test]
    fn numbers_go_on_from_file_to_file() {
        let root = project(&[
            ("pubspec.yaml", "name: a\nenvironment:\n  sdk: ^3.0.0\n"),
            ("lib/a.dart", "f(a, b) => a && b;"),
            ("lib/b.dart", "g(a, b) => a || b;\nh() {}"),
            ("lib/c.dart", "abstract class C { void c(); }"),
        ]);
        let project = prepared(&root).unwrap();
        assert_eq!(project.measured, 3);
        assert_eq!(project.decision_widths, [2, 2]);
        assert_eq!(project.numbers.count(), 9);
        let import = "import 'file:///copy/.supercov/dart/supercov.dart' as _$s;";
        let second = copied(&project, "lib/b.dart").unwrap();
        assert!(second.starts_with(import), "{second}");
        assert!(second.contains("_$2_1=_$s.h(5)"), "{second}");
        assert!(second.contains("_$2_5=_$s.h(9)"), "{second}");
        assert!(second.ends_with("\nvar _$2_1='',_$2_2='',_$2_3='',_$2_4='',_$2_5='';\n"));
        assert_eq!(copied(&project, "lib/c.dart"), None);
        // The last function's number proves that it was entered.
        let [proven] = project.numbers.proven_by(9) else {
            panic!("{:?}", project.numbers);
        };
        let probe = &project.probes[&u64::from(*proven)];
        assert!(matches!(probe.target, GoProbeTarget::Function { .. }));
        let ends = |numbers: std::ops::RangeInclusive<u32>| {
            let proven = numbers.flat_map(|number| project.numbers.proven_by(number));
            let targets = proven.map(|probe| &project.probes[&u64::from(*probe)].target);
            let ends = targets.filter_map(|target| match target {
                GoProbeTarget::End { decision, .. } => Some(*decision),
                _ => None,
            });
            ends.collect::<Vec<_>>()
        };
        assert_eq!(ends(1..=4), [0, 0, 0]);
        assert_eq!(ends(5..=9), [1, 1, 1]);
        for nothing in [0, 10, 11, u32::MAX] {
            assert!(project.numbers.proven_by(nothing).is_empty(), "{nothing}");
        }
    }

    /// A part has no imports: its library has the one it needs, a generated
    /// one too. Nothing can be measured of one whose library is not there.
    #[test]
    fn parts_are_written_with_their_library_s_import() {
        let generated = "// GENERATED CODE - DO NOT MODIFY BY HAND\nlibrary g;\nimport 'x.dart';\npart 'g_part.dart';\n";
        let root = project(&[
            (
                "lib/a.dart",
                "part 'src/a_part.dart';\npart 'src/a.g.dart';",
            ),
            ("lib/out.dart", "part '../../elsewhere.dart';\n"),
            ("lib/i_part.dart", "part of 'h.freezed.dart';\ni() {}"),
            ("lib/src/a_part.dart", "part of '../a.dart';\nf() {}"),
            ("lib/src/a.g.dart", "part of '../a.dart';\nf() {}"),
            ("lib/g.dart", generated),
            ("lib/g_part.dart", "part of g;\ng() {}"),
            ("lib/h.freezed.dart", "library h;\npart 'h_part.dart';\n"),
            ("lib/h_part.dart", "part of 'h.freezed.dart';\nh() {}"),
            ("lib/lost.dart", "part of somewhere;\nl() {}"),
            ("lib/gone.dart", "part of 'nowhere.dart';\nl() {}"),
        ]);
        let project = prepared(&root).unwrap();
        let import = "import 'file:///copy/.supercov/dart/supercov.dart' as _$s;";
        let library = copied(&project, "lib/a.dart").unwrap();
        assert_eq!(
            library,
            format!("{import}part 'src/a_part.dart';\npart 'src/a.g.dart';")
        );
        let part = copied(&project, "lib/src/a_part.dart").unwrap();
        assert!(part.starts_with("part of '../a.dart';\nf() {if("), "{part}");
        assert_eq!(copied(&project, "lib/src/a.g.dart"), None);
        let part = copied(&project, "lib/h_part.dart").unwrap();
        assert!(part.contains("_$s.h("), "{part}");
        assert_eq!(
            copied(&project, "lib/h.freezed.dart").unwrap(),
            format!("library h;\n{import}part 'h_part.dart';\n")
        );
        assert_eq!(
            project.unparseable,
            [
                (
                    "lib/g_part.dart".to_owned(),
                    "the library it is part of, `g`, was not found".to_owned(),
                ),
                (
                    "lib/gone.dart".to_owned(),
                    "the library it is part of, `nowhere.dart`, was not found".to_owned(),
                ),
                (
                    "lib/lost.dart".to_owned(),
                    "the library it is part of, `somewhere`, was not found".to_owned(),
                ),
            ]
        );
        assert_eq!(project.measured, 5);
        let kinds = project.manifest.limitations.iter();
        let kinds = kinds.map(|limitation| limitation["kind"].as_str().unwrap());
        assert_eq!(kinds.collect::<Vec<_>>(), ["file-does-not-parse"; 3]);
    }

    /// Code from before null safety, in a package or a file of one, is told
    /// apart from code that is no Dart.
    #[test]
    fn code_that_cannot_be_measured_says_why() {
        let root = project(&[
            (
                "pubspec.yaml",
                "name: a\nenvironment:\n  sdk: '>=2.7.0 <3.0.0'\n",
            ),
            ("lib/a.dart", "f() {}"),
            ("lib/b.dart", "// Copyright.\n\n// @dart = 2.19\nf() => 1;"),
            ("lib/c.dart", "// @dart=3.1\nf( {"),
        ]);
        let project = prepared(&root).unwrap();
        assert_eq!(project.measured, 1);
        assert!(copied(&project, "lib/b.dart").unwrap().contains("_$s.h(1)"));
        let [(old, why), (broken, where_)] = project.unparseable.as_slice() else {
            panic!("{:?}", project.unparseable);
        };
        assert_eq!(
            (old.as_str(), broken.as_str()),
            ("lib/a.dart", "lib/c.dart")
        );
        assert!(why.starts_with("it is written for Dart 2.7, and"), "{why}");
        assert!(where_.contains("line 2"), "{where_}");
        assert_eq!(language_of("import 'a.dart';\n// @dart=2.9\n"), None);
        assert_eq!(language_of("// @dartdoc\n// @dart=x\nmain() {}"), None);
    }

    #[test]
    fn a_project_without_source_says_what_would_be_measured() {
        let root = project(&[("pubspec.yaml", "name: a\n"), ("test/a_test.dart", "")]);
        let nothing = prepared(&root).unwrap_err();
        assert!(nothing.contains("the lib, bin and web of each package"));
    }

    /// Only a test file that Dart runs says which test runs: one with a `main`,
    /// in a package whose tests are `package:test`'s.
    #[test]
    fn test_files_say_which_test_runs() {
        let main = "import 'package:test/test.dart';\nvoid main() { test('a', () {}); }";
        let resolved = "{\"packages\": [{\"name\": \"test_api\"}]}";
        let root = project(&[
            ("pubspec.yaml", "name: a\ndev_dependencies:\n  test: any\n"),
            ("lib/a.dart", "f() {}"),
            ("test/a_test.dart", main),
            ("test/b_test.dart", "void main() => run();"),
            ("test/helper.dart", "void run() {}"),
            ("test/broken_test.dart", "void main( {"),
            ("test/it's $5/c_test.dart", "main() {}"),
            ("b/pubspec.yaml", "name: b\n"),
            ("b/test/b_test.dart", main),
            ("c/pubspec.yaml", "name: c\n"),
            ("c/.dart_tool/package_config.json", resolved),
            ("c/test/c_test.dart", main),
            (
                "d/pubspec.yaml",
                "name: d\ndev_dependencies:\n  test: any\n",
            ),
            ("d/.dart_tool/package_config.json", "{\"packages\": []}"),
            ("d/test/d_test.dart", main),
        ]);
        let project = prepared(&root).unwrap();
        let import = "import 'file:///copy/.supercov/dart/attach.dart' as _$a;";
        assert_eq!(
            copied(&project, "test/a_test.dart").unwrap(),
            format!(
                "{import}import 'package:test/test.dart';\nvoid main() {{_$a.attach('test/a_test.dart'); test('a', () {{}}); }}"
            )
        );
        assert_eq!(
            copied(&project, "test/b_test.dart").unwrap(),
            format!("{import}void main() => (_$a.attach('test/b_test.dart')?(run()):_$a.n);")
        );
        let quoted = copied(&project, "test/it's $5/c_test.dart").unwrap();
        assert!(quoted.contains(r"_$a.attach('test/it\'s \$5/c_test.dart')"));
        assert!(copied(&project, "c/test/c_test.dart").is_some());
        for unsaid in [
            "test/helper.dart",
            "test/broken_test.dart",
            "b/test/b_test.dart",
            "d/test/d_test.dart",
        ] {
            assert_eq!(copied(&project, unsaid), None, "{unsaid}");
        }
    }

    #[test]
    fn paths_lead_where_dart_has_them() {
        for (directory, path, leads) in [
            ("lib", "src/a.dart", Some("lib/src/a.dart")),
            ("lib/src", "../a.dart", Some("lib/a.dart")),
            ("", "./a.dart", Some("a.dart")),
            ("lib", "../../a.dart", None),
        ] {
            assert_eq!(resolve(directory, path).as_deref(), leads, "{path}");
        }
        assert_eq!(upwards("a/b").collect::<Vec<_>>(), ["a/b", "a", ""]);
        assert_eq!(below("a/b/c", "a/b"), Some("c"));
        assert_eq!(below("a/bc", "a/b"), None);
        assert_eq!(below("b", "a"), None);
    }
}
