//! PHP project discovery: what Supercov measures, and what it leaves out.
//!
//! A PHP project mostly says itself which files are its own. PHPUnit's
//! configuration names the source its coverage is of, and where that is
//! silent, Composer's manifest names the directories the project's classes
//! are loaded from. What neither names -- an application's settings, its
//! migrations -- runs because the framework reads it, not because a test asked
//! for it, and counting it would put a number on the project that no PHP tool
//! has ever shown its author.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::coverage_report::CoverageManifest;
use crate::fault_fs as fs;
use crate::go_instrumenter::{GoProbe, GoProbeTarget};
use crate::integrity::ExplicitIntegrityInputs;
use crate::php_instrumenter::{PhpFileObligations, PhpRange, build_php_obligations};
use crate::source_discovery::{ExplicitSourceRoots, automatic_scope, beside_the_product};

/// What PHPUnit looks for in a directory, in its order.
pub(crate) const CONFIGURATIONS: [&str; 3] =
    ["phpunit.xml", "phpunit.dist.xml", "phpunit.xml.dist"];

/// Files that pin what Composer installed.
const DEPENDENCY_FILES: [&str; 3] = ["composer.json", "composer.lock", "symfony.lock"];

/// Files that decide how tests run, with PHPUnit's.
const CONFIGURATION_FILES: [&str; 14] = [
    ".env.test",
    ".env.testing",
    ".php-version",
    "behat.dist.yml",
    "behat.yml",
    "behat.yml.dist",
    "codeception.dist.yml",
    "codeception.yml",
    "infection.json",
    "infection.json.dist",
    "infection.json5",
    "php.ini",
    "phpspec.yml",
    "phpspec.yml.dist",
];

/// Directories that never hold what the project's authors wrote: installed
/// packages, and what a framework compiles as it runs.
const NEVER: [&str; 6] = [
    "bootstrap/cache",
    "bower_components",
    "node_modules",
    "storage/framework",
    "var/cache",
    "vendor",
];

/// How the files of a test are named, whichever runner reads them.
const TEST_NAMES: [&str; 4] = ["Test.php", "Cest.php", "Cept.php", ".phpt"];

const TEST: &str = "test file";
const TEMPLATE: &str = "Blade template";
const LEFT_OUT: &str = "left out by phpunit.xml or composer.json";
const NOT_NAMED: &str = "not in the source phpunit.xml or composer.json names";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PhpFiles {
    /// Relative, `/`-separated paths of the files measured.
    pub sources: Vec<String>,
    /// Those of the tests, and of what only tests use.
    pub tests: Vec<String>,
    pub dependency_files: Vec<PathBuf>,
    /// What decides how the code runs, the project's other PHP included: a
    /// route or a migration changes what a test sees and is no test's source.
    pub configuration_files: Vec<PathBuf>,
    pub excluded: Vec<(String, &'static str)>,
    /// The directories Composer installed packages into.
    pub vendors: Vec<String>,
    /// Packages it installed elsewhere, as Drupal and WordPress want theirs.
    pub installed: Vec<String>,
    /// The directories Composer puts the packages' programs in.
    pub tools: Vec<String>,
    /// Those of the project's own packages, the root (an empty path) first.
    pub packages: BTreeSet<String>,
}

impl PhpFiles {
    /// The directory of the package `file` is in, `.` for the project's own.
    pub fn package_of(&self, file: &str) -> &str {
        upwards(file)
            .filter(|at| !at.is_empty())
            .find_map(|at| self.packages.get(at))
            .map_or(".", String::as_str)
    }
}

/// Every file and directory of a project that somebody may have written.
#[derive(Default)]
struct Tree {
    files: Vec<String>,
    directories: Vec<String>,
    vendors: Vec<String>,
    installed: Vec<String>,
}

/// Whether Composer installed packages here.
pub(crate) fn installed_by_composer(directory: &Path) -> bool {
    directory.join("autoload.php").is_file()
        && directory.join("composer/autoload_real.php").is_file()
}

/// The JSON in a file: null where there is none.
pub(crate) fn json_of(path: &Path) -> Value {
    serde_json::from_str(&text_of(path)).unwrap_or_default()
}

/// The files in `directory` of the project at `root`, and in those below it.
pub(crate) fn files_below(root: &Path, directory: &str) -> Result<Vec<String>, String> {
    let mut tree = Tree::default();
    tree.walk(root, directory)?;
    Ok(tree.files)
}

impl Tree {
    fn of(root: &Path) -> Result<Self, String> {
        let mut tree = Self::default();
        tree.walk(root, "")?;
        for vendor in &tree.vendors {
            let composer = format!("{vendor}/composer");
            let installed = json_of(&root.join(&composer).join("installed.json"));
            let packages = installed["packages"].as_array().into_iter().flatten();
            let places = packages.filter_map(|package| {
                let place = resolve(&composer, package["install-path"].as_str()?)?;
                (!place.is_empty() && !Path::new(&place).starts_with(vendor)).then_some(place)
            });
            tree.installed.extend(places);
        }
        if !tree.installed.is_empty() {
            let installed = tree.installed.iter().map(String::as_str);
            let installed = installed.collect::<BTreeSet<_>>();
            let own = |path: &String| !upwards(path).any(|at| installed.contains(at));
            tree.files.retain(own);
            tree.directories.retain(own);
        }
        Ok(tree)
    }

    fn walk(&mut self, root: &Path, directory: &str) -> Result<(), String> {
        let at = root.join(directory);
        let unreadable = |error| format!("could not read {}: {error}", at.display());
        // fault-site: php-project.walk.read-dir
        let mut entries = fs::read_dir(&at)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(unreadable)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            // A name that is no UTF-8 is one no report could write.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = if directory.is_empty() {
                name.clone()
            } else {
                format!("{directory}/{name}")
            };
            // Links are neither followed nor measured: what one leads to is
            // measured where it is.
            // fault-site: php-project.walk.file-type
            let kind = fs::file_type(&entry).map_err(unreadable)?;
            if kind.is_file() {
                self.files.push(path);
            } else if installed_by_composer(&at.join(&name)) {
                // One checkout may link to another's.
                self.vendors.push(path);
            } else if kind.is_dir()
                && !name.starts_with('.')
                && !NEVER.iter().any(|never| Path::new(&path).ends_with(never))
            {
                self.walk(root, &path)?;
                self.directories.push(path);
            }
        }
        Ok(())
    }
}

/// `path` and each directory it is in, the root (an empty path) last.
pub(crate) fn upwards(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |at| {
        (!at.is_empty()).then(|| at.rsplit_once('/').map_or("", |(outer, _)| outer))
    })
}

/// Where `path` leads from `directory`: `None` out of the project, which is
/// also where an absolute path does.
fn resolve(directory: &str, path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    if path.starts_with('/') {
        return None;
    }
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

/// How a file's name begins and ends, for a directory to mean it.
#[derive(Clone)]
struct Form {
    prefix: String,
    suffix: String,
}

impl Form {
    fn ending(suffix: &str) -> Self {
        Self {
            prefix: String::new(),
            suffix: suffix.to_owned(),
        }
    }
}

/// Files and directories a configuration names.
#[derive(Default)]
struct Places(BTreeMap<String, Vec<Form>>);

impl Places {
    /// Names `path`, written in a file of `directory`, and each of those there
    /// are where it has wildcards. One that is not there is named all the
    /// same: what a project says of its source is no less said.
    fn name(&mut self, tree: &Tree, directory: &str, path: &str, forms: &[Form]) {
        let Some(place) = resolve(directory, path) else {
            return;
        };
        let mut places = vec![place];
        if places[0].contains(['*', '?', '[']) {
            // PHP's braces are braces.
            let pattern = places[0].replace('{', "[{]").replace('}', "[}]");
            let glob = globset::GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build();
            if let Ok(glob) = glob {
                let glob = glob.compile_matcher();
                let there = tree.directories.iter().chain(&tree.files);
                places.extend(there.filter(|path| glob.is_match(path)).cloned());
            }
        }
        places.into_iter().for_each(|place| {
            self.0.entry(place).or_default().extend_from_slice(forms);
        });
    }

    /// How long the path is that names `file`, or the nearest directory it is
    /// in: the longer, the more was meant by it.
    fn hold(&self, file: &str) -> Option<usize> {
        let name = file.rsplit('/').next().unwrap_or(file);
        upwards(file)
            .find(|at| {
                self.0.get(*at).is_some_and(|forms| {
                    let formed = |form: &Form| {
                        name.starts_with(&form.prefix) && name.ends_with(&form.suffix)
                    };
                    *at == file || forms.iter().any(formed)
                })
            })
            .map(str::len)
    }
}

/// What the project says of its files.
#[derive(Default)]
struct Named {
    /// PHPUnit's `<source>`, or what it was called before.
    included: Places,
    /// What Composer loads the project's own classes and functions from.
    loaded: Places,
    /// What it loads for development alone.
    development: Places,
    /// What either leaves out of what it named.
    left_out: Places,
    suites: Places,
    out_of_suites: Places,
    /// The directories of the project's packages, the root among them.
    packages: BTreeSet<String>,
}

/// The text a file of a configuration holds: none where it cannot be read,
/// which PHPUnit and Composer say better than Supercov could.
fn text_of(path: &Path) -> String {
    // fault-site: php-project.text-of
    let bytes = fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Every string of `value`, however deep.
fn strings<'v>(value: &'v Value, found: &mut Vec<&'v str>) {
    match value {
        Value::String(string) => found.push(string),
        Value::Array(values) => values.iter().for_each(|value| strings(value, found)),
        Value::Object(values) => values.values().for_each(|value| strings(value, found)),
        _ => {}
    }
}

impl Named {
    /// Reads the PHPUnit configuration `file`.
    fn read_phpunit(&mut self, root: &Path, tree: &Tree, file: &str) {
        let text = text_of(&root.join(file));
        let directory = file.rsplit_once('/').map_or("", |(directory, _)| directory);
        let tags = crate::ant_build::tags(&text);
        let mut open = Vec::new();
        for (tag, next) in tags.iter().zip(tags.iter().skip(1)) {
            if tag.closing {
                open.pop();
                continue;
            }
            if tag.empty {
                continue;
            }
            open.push(tag.name.as_str());
            let (places, suffixes): (_, &[&str]) = match open.as_slice() {
                [_, "source" | "coverage", "include", "directory" | "file"]
                | [_, "filter", "whitelist", "directory" | "file"] => {
                    (&mut self.included, &[".php"])
                }
                [_, "source" | "coverage", "exclude", "directory" | "file"]
                | [_, "filter", "whitelist", "exclude", "directory" | "file"] => {
                    (&mut self.left_out, &[".php"])
                }
                [.., "testsuite", "directory" | "file"] => {
                    (&mut self.suites, &["Test.php", ".phpt"])
                }
                [.., "testsuite", "exclude"] => (&mut self.out_of_suites, &[""]),
                _ => continue,
            };
            let suffix = tag.attribute("suffix");
            let forms = suffix
                .as_ref()
                .map_or(suffixes, std::slice::from_ref)
                .iter()
                .map(|suffix| Form {
                    prefix: tag.attribute("prefix").unwrap_or_default().to_owned(),
                    suffix: (*suffix).to_owned(),
                })
                .collect::<Vec<_>>();
            places.name(tree, directory, &text[tag.end + 1..next.start], &forms);
        }
    }

    /// Reads the `composer.json` of `package`.
    fn read_composer(&mut self, root: &Path, tree: &Tree, package: &str) {
        let manifest = json_of(&root.join(package).join("composer.json"));
        let php = [Form::ending(".php")];
        let read = |places: &mut Places, section: &str, kinds: &[&str]| {
            let mut paths = Vec::new();
            let kinds = kinds.iter();
            kinds.for_each(|kind| strings(&manifest[section][kind], &mut paths));
            for path in paths {
                // A path from here, with a `/` before it or not.
                let path = path.trim_start_matches('/');
                places.name(tree, package, path, &php);
            }
        };
        let kinds = ["psr-4", "psr-0", "classmap", "files"];
        read(&mut self.loaded, "autoload", &kinds);
        read(&mut self.development, "autoload-dev", &kinds);
        read(&mut self.left_out, "autoload", &["exclude-from-classmap"]);
    }

    /// `file` as its package names it.
    fn in_its_package<'f>(&self, file: &'f str) -> &'f str {
        upwards(file)
            .find(|at| self.packages.contains(*at))
            .and_then(|package| file.strip_prefix(package))
            .map_or(file, |inside| inside.trim_start_matches('/'))
    }

    /// Whether a file is a test's by where it is and what it is called.
    fn looks_like_a_test(&self, file: &str) -> bool {
        let inside = self.in_its_package(file);
        let directories = inside.rsplit_once('/').map_or("", |(outer, _)| outer);
        let mut directories = directories.split('/');
        TEST_NAMES.iter().any(|ending| file.ends_with(ending))
            || directories
                .clone()
                .any(|name| matches!(name, "tests" | "Tests"))
            || matches!(directories.next(), Some("test" | "spec" | "features"))
    }

    /// Why a PHP file is not measured: `None` where it is.
    fn left_out(&self, file: &str) -> Option<&'static str> {
        if self.suites.hold(file).is_some() && self.out_of_suites.hold(file).is_none() {
            return Some(TEST);
        }
        if file.ends_with(".blade.php") {
            return Some(TEMPLATE);
        }
        let left_out = self.left_out.hold(file).is_some();
        if self.included.hold(file).is_some() && !left_out {
            return None;
        }
        let loaded = self.loaded.hold(file);
        if self.looks_like_a_test(file) || self.development.hold(file) > loaded {
            return Some(TEST);
        }
        if left_out {
            return Some(LEFT_OUT);
        }
        if loaded.is_some() {
            return None;
        }
        if self.included.0.is_empty() && self.loaded.0.is_empty() {
            return beside_the_product(file);
        }
        Some(NOT_NAMED)
    }
}

/// The PHPUnit configuration a command reads: the one it names, or the one
/// of the project's own directory.
fn configuration_of(tree: &Tree, command: &str) -> Option<String> {
    let there = |file: String| tree.files.binary_search(&file).is_ok().then_some(file);
    let in_directory = |directory: &str| {
        let mut files = CONFIGURATIONS
            .iter()
            .filter_map(|name| resolve(directory, name));
        files.find_map(there)
    };
    let words = command
        .split_whitespace()
        .flat_map(|word| word.split('='))
        .map(|word| word.trim_matches(['"', '\'']))
        .collect::<Vec<_>>();
    words
        .windows(2)
        .filter(|words| matches!(words[0], "-c" | "--configuration"))
        .find_map(|words| {
            let path = resolve("", words[1])?;
            in_directory(&path).or_else(|| there(path).filter(|path| path.contains(".xml")))
        })
        .or_else(|| in_directory(""))
}

/// What the project says of its files, for the test command `command`.
fn named(root: &Path, tree: &Tree, command: &str) -> Named {
    let mut named = Named::default();
    named.packages.insert(String::new());
    let configuration = configuration_of(tree, command);
    if let Some(file) = &configuration {
        named.read_phpunit(root, tree, file);
    }
    let packages = tree.files.iter().filter_map(|file| {
        let package = file.strip_suffix("/composer.json")?;
        // A test's own example of a project is no part of this one.
        (!named.looks_like_a_test(file) && beside_the_product(file).is_none())
            .then(|| package.to_owned())
    });
    let packages = packages.collect::<Vec<_>>();
    named.packages.extend(packages);
    // The configuration in use says all there is to say. Where it names no
    // source, each package's own does, or its manifest.
    if named.included.0.is_empty() {
        named.packages.clone().into_iter().for_each(|package| {
            let before = named.included.0.len();
            let own = CONFIGURATIONS
                .iter()
                .filter_map(|name| resolve(&package, name))
                .find(|file| tree.files.binary_search(file).is_ok());
            if let Some(file) = own.filter(|file| Some(file) != configuration.as_ref()) {
                named.read_phpunit(root, tree, &file);
            }
            if named.included.0.len() == before {
                named.read_composer(root, tree, &package);
            }
        });
    }
    named
}

/// The project's files, for the test command `command` with the scripts it
/// runs written out. Where somebody named the source roots (`roots`), every
/// PHP file that is not a test's is a source until they narrow it.
pub fn discover_php_files(root: &Path, command: &str, roots: bool) -> Result<PhpFiles, String> {
    let mut tree = Tree::of(root)?;
    tree.files.sort();
    let named = named(root, &tree, command);
    let manifest = json_of(&root.join("composer.json"));
    let tools = manifest["config"]["bin-dir"].as_str();
    let tools = tools.and_then(|directory| resolve("", directory));
    // Beside the project's own files a program of that name may be its own.
    let tools = tools.filter(|directory| !directory.is_empty());
    let beside = tree.vendors.iter().map(|vendor| format!("{vendor}/bin"));
    let mut files = PhpFiles {
        tools: beside.chain(tools).collect(),
        vendors: tree.vendors,
        installed: tree.installed,
        packages: named.packages.clone(),
        ..PhpFiles::default()
    };
    for file in tree.files {
        let name = file.rsplit('/').next().unwrap_or(&file);
        if DEPENDENCY_FILES.contains(&name) {
            files.dependency_files.push(PathBuf::from(file));
            continue;
        }
        if CONFIGURATION_FILES.contains(&name) || CONFIGURATIONS.contains(&name) {
            files.configuration_files.push(PathBuf::from(file));
            continue;
        }
        let php = [".php", ".phpt"]
            .iter()
            .any(|ending| name.ends_with(ending))
            || named.included.hold(&file).is_some();
        if !php {
            continue;
        }
        match named.left_out(&file) {
            Some(TEST) => {
                files.excluded.push((file.clone(), TEST));
                files.tests.push(file);
            }
            Some(reason) if !roots || reason == TEMPLATE => {
                if beside_the_product(&file).is_none() {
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
pub fn php_integrity_inputs(files: &PhpFiles, command: &[String]) -> ExplicitIntegrityInputs {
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
pub struct PhpNumbers {
    /// Where in `probes` those of each number begin. The first is no
    /// number's: they count from 1.
    begins: Vec<u32>,
    probes: Vec<u32>,
    /// Those of a decision that adds its conditions up, a space of their own.
    ranges: Vec<PhpRange>,
}

impl PhpNumbers {
    /// The probes `number` proves: none where no file has it, as when the
    /// evidence is of another run.
    pub fn proven_by(&self, number: u32) -> &[u32] {
        let number = number as usize;
        match self.begins.get(number..number + 2) {
            Some(&[begin, end]) => &self.probes[begin as usize..end as usize],
            _ => &[],
        }
    }

    /// The range the added-up `number` is of.
    pub fn range_of(&self, number: u64) -> Option<&PhpRange> {
        let after = self.ranges.partition_point(|range| range.start <= number);
        let range = self.ranges[..after].last();
        range.filter(|range| number < range.end())
    }
}

/// A file no probe is in is a hole in what the run measured, and the manifest
/// says so: a line of the run's output scrolls past.
fn unparseable_limitation(file: &str, reason: &str) -> Value {
    serde_json::json!({
        "id": crate::go_instrumenter::stable_obligation_id("php", file, "unparseable", 0, 0),
        "kind": "file-does-not-parse",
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
    numbers: PhpNumbers,
    /// Where the next file's added-up numbers start.
    sums: u64,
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
            numbers: PhpNumbers {
                begins: vec![0],
                probes: Vec::new(),
                ranges: Vec::new(),
            },
            sums: 0,
        }
    }

    /// Takes a file's obligations out of `file`, and says how many numbers
    /// come before its own, of each kind.
    fn add(&mut self, file: &mut PhpFileObligations) -> (u64, u64) {
        let before = (self.numbers.begins.len() as u64 - 1, self.sums);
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
        for mut range in file.ranges.drain(..) {
            range.start += self.sums;
            range.decision += decisions;
            range.arms = range.arms.map(|arm| arm + probes);
            self.numbers.ranges.push(range);
        }
        self.sums += file.taken_by_ranges;
        before
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreparedPhpProject {
    pub files: PhpFiles,
    pub manifest: CoverageManifest,
    pub probes: BTreeMap<u64, GoProbe>,
    /// Conditions per decision, in the manifest's order.
    pub decision_widths: Vec<u8>,
    pub numbers: PhpNumbers,
    /// Each measured file that was read, and its text with probes.
    pub instrumented: Vec<(String, Vec<u8>)>,
    /// Files that were not, with the reason.
    pub unparseable: Vec<(String, String)>,
}

/// The name of the folder in the copy that holds what the probes need.
pub const RUNTIME: &str = ".supercov/php";

/// The statement a measured file begins with: it loads the runtime by where
/// the copy is, or, where the copy is mounted under another name, by where
/// the file is. A file somebody took elsewhere finds neither, and runs as if
/// nothing asked: whatever its probes call returns what it was given.
pub(crate) fn loading(workspace: &Path, file: &str) -> String {
    let quoted = |path: &str| path.replace('\\', "\\\\").replace('\'', "\\'");
    let runtime = workspace.join(RUNTIME).join("supercov_runtime.php");
    let absolute = quoted(&runtime.to_string_lossy());
    let up = "/..".repeat(file.matches('/').count());
    let beside = quoted(&format!("{up}/{RUNTIME}/supercov_runtime.php"));
    format!(
        "if(!\\class_exists('PHPUnit_Supercov',false)){{\
         if(\\is_file('{absolute}'))require'{absolute}';\
         elseif(\\is_file(__DIR__.'{beside}'))require __DIR__.'{beside}';\
         else eval('final class PHPUnit_Supercov{{\
         public static $h=[];public static $w=[];\
         public static $m=0;public static $n=\\PHP_INT_MAX;\
         static function f($a,$b,$c,&$d){{return $a;}}\
         static function m($a,$b,$c,&$d){{return $a;}}\
         static function watch(){{}}\
         static function __callStatic($a,$b){{return $b[0];}}}}');}}"
    )
}

/// A project's sources read, and not yet written with their probes: that
/// takes the place of the copy they are for.
pub(crate) struct ReadPhpProject {
    project: PreparedPhpProject,
    texts: Vec<ReadPhpFile>,
}

struct ReadPhpFile {
    file: String,
    source: Vec<u8>,
    obligations: PhpFileObligations,
    /// Where its numbers begin, and those of its added-up decisions.
    begins: (u64, u64),
}

impl ReadPhpProject {
    /// The project whose copy is `workspace`.
    pub(crate) fn written_for(self, workspace: &Path) -> PreparedPhpProject {
        let instrumented = crate::threads::parallel_map(&self.texts, |read| {
            let (numbers, sums) = read.begins;
            let runtime = loading(workspace, &read.file);
            let written = read
                .obligations
                .render(&read.source, &runtime, numbers, sums);
            (read.file.clone(), written)
        });
        PreparedPhpProject {
            instrumented,
            ..self.project
        }
    }
}

/// `workspace`'s sources, those of `files`, each read and given its probes.
pub fn prepare_php_project(
    workspace: &Path,
    files: PhpFiles,
    roots: Option<&ExplicitSourceRoots>,
) -> Result<PreparedPhpProject, String> {
    Ok(read_php_project(workspace, files, roots)?.written_for(workspace))
}

/// The sources below `root` that are of `files`, each read and parsed.
pub(crate) fn read_php_project(
    root: &Path,
    mut files: PhpFiles,
    roots: Option<&ExplicitSourceRoots>,
) -> Result<ReadPhpProject, String> {
    if let Some(roots) = roots {
        roots.narrow(&mut files.sources, &mut files.excluded, String::as_str);
        roots.refuse_if_empty(files.sources.len(), "PHP")?;
    }
    if files.sources.is_empty() {
        return Err(
            "no PHP source files were found to measure; Supercov measures the source that phpunit.xml names, or else what composer.json autoloads. Name the directories that hold your own code in SUPERCOV_SOURCE_ROOTS"
                .into(),
        );
    }
    let read = crate::threads::parallel_map(&files.sources, |file| {
        // fault-site: php-project.prepare.read
        let source = fs::read(root.join(file)).map_err(|error| error.to_string())?;
        let obligations =
            build_php_obligations(file, &source).map_err(|error| error.to_string())?;
        Ok::<_, String>((source, obligations))
    });
    let mut project = Merged::new();
    let mut texts = Vec::new();
    let mut unparseable = Vec::new();
    let read = files.sources.iter().zip(read);
    read.for_each(|(file, read)| match read {
        Ok((source, mut obligations)) => {
            let begins = project.add(&mut obligations);
            texts.push(ReadPhpFile {
                file: file.clone(),
                source,
                obligations,
                begins,
            });
        }
        Err(reason) => {
            let limitation = unparseable_limitation(file, &reason);
            project.manifest.limitations.push(limitation);
            unparseable.push((file.clone(), reason));
        }
    });
    let Merged {
        mut manifest,
        probes,
        decision_widths,
        mut numbers,
        ..
    } = project;
    numbers.begins.push(numbers.probes.len() as u32);
    let scope = match roots {
        Some(roots) => roots
            .scope(&files.sources, &files.excluded)
            .map_err(|error| error.to_string())?,
        None => {
            let unread = |file: &&String| unparseable.iter().any(|(path, _)| path == *file);
            let because = |reason: &'static str| move |file: &String| (file.clone(), reason.into());
            automatic_scope(
                files
                    .sources
                    .iter()
                    .filter(|file| !unread(file))
                    .map(because("PHP application source")),
                files
                    .sources
                    .iter()
                    .filter(unread)
                    .map(because("could not be parsed"))
                    .chain(
                        files
                            .excluded
                            .iter()
                            .map(|(file, reason)| (file.clone(), (*reason).to_owned())),
                    ),
            )
        }
    };
    manifest.scope = Some(serde_json::to_value(scope).expect("plain data serializes"));
    let project = PreparedPhpProject {
        files,
        manifest,
        probes,
        decision_widths,
        numbers,
        instrumented: Vec::new(),
        unparseable,
    };
    Ok(ReadPhpProject { project, texts })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_discovery::{SourceScope, SourceScopeMode, SourceScopeStatus};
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

    fn found(root: &Path, command: &str) -> PhpFiles {
        discover_php_files(root, command, false).unwrap()
    }

    fn sources(files: &[(&str, &str)], command: &str) -> Vec<String> {
        found(&project(files), command).sources
    }

    /// Why each file that is not measured is not.
    fn reasons(files: &PhpFiles) -> Vec<String> {
        let reasons = files.excluded.iter();
        let reasons = reasons.map(|(file, reason)| format!("{file}: {reason}"));
        reasons.collect()
    }

    fn paths(files: &[PathBuf]) -> Vec<&str> {
        files.iter().map(|file| file.to_str().unwrap()).collect()
    }

    /// PHPUnit's configuration names the source, by directory and file, by how
    /// a name begins and ends, and names what to leave out of it.
    #[test]
    fn phpunit_says_what_its_coverage_is_of() {
        let root = project(&[
            (
                "phpunit.xml.dist",
                r#"<?xml version="1.0"?>
<phpunit bootstrap="vendor/autoload.php">
  <!-- <source><include><directory>public</directory></include></source> -->
  <testsuites>
    <testsuite name="unit">
      <directory>checks</directory>
      <directory prefix="Check" suffix=".php">more</directory>
      <file>single.php</file>
      <exclude>checks/skipped</exclude>
    </testsuite>
  </testsuites>
  <source>
    <include>
      <directory> ./src </directory>
      <directory suffix=".inc">lib</directory>
      <directory prefix="Kept">pick</directory>
      <file>bin/tool</file>
      <file>/etc/hosts.php</file>
      <directory>../elsewhere</directory>
    </include>
    <exclude>
      <directory>src/Generated</directory>
      <file>src/bootstrap.php</file>
    </exclude>
  </source>
  <php><env name="A" value="b"/></php>
</phpunit>
"#,
            ),
            (
                "composer.json",
                r#"{"autoload": {"psr-4": {"": "other/"}}}"#,
            ),
            ("composer.lock", "{}"),
            (".env.test", ""),
            ("bin/tool", "#!/usr/bin/env php\n<?php\n"),
            ("bin/other", ""),
            ("checks/ATest.php", "<?php\n"),
            ("checks/Helper.php", "<?php\n"),
            ("checks/b.phpt", ""),
            ("checks/skipped/CTest.php", "<?php\n"),
            ("checks/skipped/Kept.php", "<?php\n"),
            ("docs/example.php", "<?php\n"),
            ("lib/c.inc", "<?php\n"),
            ("lib/d.php", "<?php\n"),
            ("more/CheckE.php", "<?php\n"),
            ("more/F.php", "<?php\n"),
            ("other/G.php", "<?php\n"),
            ("pick/H.php", "<?php\n"),
            ("pick/KeptI.php", "<?php\n"),
            ("public/index.php", "<?php\n"),
            ("readme.md", ""),
            ("single.php", "<?php\n"),
            ("src/A.php", "<?php\n"),
            ("src/Deep/B.php", "<?php\n"),
            ("src/Generated/C.php", "<?php\n"),
            ("src/bootstrap.php", "<?php\n"),
            ("src/views/d.blade.php", "@if ($a)\n"),
        ]);
        let files = found(&root, "vendor/bin/phpunit");
        assert_eq!(
            files.sources,
            [
                "bin/tool",
                "lib/c.inc",
                "pick/KeptI.php",
                "src/A.php",
                "src/Deep/B.php",
            ]
        );
        assert_eq!(
            files.tests,
            [
                "checks/ATest.php",
                "checks/b.phpt",
                "checks/skipped/CTest.php",
                "more/CheckE.php",
                "single.php",
            ]
        );
        assert_eq!(
            reasons(&files),
            [
                "checks/ATest.php: test file",
                "checks/Helper.php: not in the source phpunit.xml or composer.json names",
                "checks/b.phpt: test file",
                "checks/skipped/CTest.php: test file",
                "checks/skipped/Kept.php: not in the source phpunit.xml or composer.json names",
                "docs/example.php: not in the source phpunit.xml or composer.json names",
                "lib/d.php: not in the source phpunit.xml or composer.json names",
                "more/CheckE.php: test file",
                "more/F.php: not in the source phpunit.xml or composer.json names",
                "other/G.php: not in the source phpunit.xml or composer.json names",
                "pick/H.php: not in the source phpunit.xml or composer.json names",
                "public/index.php: not in the source phpunit.xml or composer.json names",
                "single.php: test file",
                "src/Generated/C.php: left out by phpunit.xml or composer.json",
                "src/bootstrap.php: left out by phpunit.xml or composer.json",
                "src/views/d.blade.php: Blade template",
            ]
        );
        // What runs without being measured decides what a test sees, unless
        // it is beside the product.
        assert_eq!(
            paths(&files.configuration_files),
            [
                ".env.test",
                "checks/Helper.php",
                "checks/skipped/Kept.php",
                "lib/d.php",
                "more/F.php",
                "other/G.php",
                "phpunit.xml.dist",
                "pick/H.php",
                "public/index.php",
                "src/Generated/C.php",
                "src/bootstrap.php",
                "src/views/d.blade.php",
            ]
        );
        assert_eq!(
            paths(&files.dependency_files),
            ["composer.json", "composer.lock"]
        );
        assert_eq!(files.packages, BTreeSet::from([String::new()]));
        assert_eq!(files.package_of("src/A.php"), ".");
    }

    /// What PHPUnit called it from version 9 on, and before.
    #[test]
    fn older_configurations_say_it_too() {
        for source in [
            "<coverage><include><directory>src</directory></include>\
             <exclude><file>src/B.php</file></exclude></coverage>",
            "<filter><whitelist><directory suffix=\".php\">src</directory>\
             <exclude><file>src/B.php</file></exclude></whitelist></filter>",
            "<filter><whitelist><file>src/A.php</file></whitelist></filter>",
        ] {
            let configuration = format!("<phpunit>{source}</phpunit>");
            let files = [
                ("phpunit.xml", configuration.as_str()),
                ("src/A.php", ""),
                ("src/B.php", ""),
                ("web/index.php", ""),
            ];
            assert_eq!(sources(&files, "phpunit"), ["src/A.php"], "{source}");
        }
    }

    /// Where PHPUnit's configuration names no source, Composer's manifest
    /// does, by what it loads. What it loads for development is the tests'.
    #[test]
    fn composer_says_it_where_phpunit_does_not() {
        let root = project(&[
            (
                "phpunit.xml",
                "<phpunit><testsuite><directory>t</directory></testsuite></phpunit>",
            ),
            (
                "composer.json",
                r#"{
                    "autoload": {
                        "psr-4": {"App\\": "app/", "Both\\": ["/one", "two/"]},
                        "psr-0": {"Old_": "old"},
                        "classmap": ["map", "single/Class.php"],
                        "files": ["functions.php"],
                        "exclude-from-classmap": ["/app/Legacy/", "**/Fixtures"]
                    },
                    "autoload-dev": {
                        "psr-4": {"App\\Testing\\": "app/Testing", "Database\\": "database"}
                    },
                    "config": {"bin-dir": "./scripts/bin"}
                }"#,
            ),
            ("app/A.php", ""),
            ("app/Legacy/B.php", ""),
            ("app/Testing/C.php", ""),
            ("app/Deep/Fixtures/D.php", ""),
            ("app/Deep/Tests/E.php", ""),
            ("config/app.php", ""),
            ("database/F.php", ""),
            ("functions.php", ""),
            ("map/G.php", ""),
            ("old/H.php", ""),
            ("one/I.php", ""),
            ("single/Class.php", ""),
            ("single/Other.php", ""),
            ("t/JTest.php", ""),
            ("two/K.php", ""),
        ]);
        let files = found(&root, "vendor/bin/phpunit");
        assert_eq!(
            files.sources,
            [
                "app/A.php",
                "functions.php",
                "map/G.php",
                "old/H.php",
                "one/I.php",
                "single/Class.php",
                "two/K.php",
            ]
        );
        assert_eq!(
            files.tests,
            [
                "app/Deep/Tests/E.php",
                "app/Testing/C.php",
                "database/F.php",
                "t/JTest.php",
            ]
        );
        assert_eq!(files.tools, ["scripts/bin"]);
        let left_out = reasons(&files);
        assert!(left_out.contains(&format!("app/Legacy/B.php: {LEFT_OUT}")));
        assert!(left_out.contains(&format!("app/Deep/Fixtures/D.php: {LEFT_OUT}")));
        assert!(left_out.contains(&format!("config/app.php: {NOT_NAMED}")));
    }

    /// A project that names no source is measured whole, but for its tests
    /// and what lies beside the product. A manifest that is no JSON names none.
    #[test]
    fn a_project_that_names_no_source_is_measured_whole() {
        let root = project(&[
            ("composer.json", "{"),
            ("a.php", ""),
            ("benchmarks/b.php", ""),
            ("features/bootstrap/c.php", ""),
            ("lib/d.php", ""),
            ("lib/spec/e.php", ""),
            ("lib/tests/f.php", ""),
            ("lib/g.html", ""),
            ("spec/h.php", ""),
            ("test/i.php", ""),
            ("LoginCest.php", ""),
        ]);
        let files = found(&root, "behat");
        assert_eq!(files.sources, ["a.php", "lib/d.php", "lib/spec/e.php"]);
        assert_eq!(
            files.tests,
            [
                "LoginCest.php",
                "features/bootstrap/c.php",
                "lib/tests/f.php",
                "spec/h.php",
                "test/i.php",
            ]
        );
        // A benchmark changes nothing a test sees.
        assert!(files.configuration_files.is_empty());
        assert!(files.tools.is_empty());
        assert_eq!(reasons(&files)[1], "benchmarks/b.php: benchmark");
    }

    /// Each package of a repository says its own source, its configuration
    /// before its manifest, where the configuration in use names none.
    #[test]
    fn each_package_says_its_own_source() {
        let configuration =
            "<phpunit><source><include><directory>lib</directory></include></source></phpunit>";
        let manifest = r#"{"autoload": {"psr-4": {"": "src"}}}"#;
        let files = [
            ("composer.json", r#"{"autoload": {"files": ["root.php"]}}"#),
            (
                "phpunit.xml",
                "<phpunit><testsuite><file>x.php</file></testsuite></phpunit>",
            ),
            ("packages/one/composer.json", manifest),
            ("packages/one/phpunit.xml.dist", configuration),
            ("packages/one/lib/a.php", ""),
            ("packages/one/src/b.php", ""),
            ("packages/two/composer.json", manifest),
            ("packages/two/phpunit.xml", "<phpunit></phpunit>"),
            ("packages/two/src/c.php", ""),
            ("packages/two/test/d.php", ""),
            ("packages/two/tests/example/composer.json", manifest),
            ("packages/two/tests/example/src/e.php", ""),
            ("examples/app/composer.json", manifest),
            ("examples/app/src/f.php", ""),
            ("root.php", ""),
        ];
        let root = project(&files);
        let all = found(&root, "phpunit");
        assert_eq!(
            all.sources,
            [
                "packages/one/lib/a.php",
                "packages/two/src/c.php",
                "root.php",
            ]
        );
        // `test` is a package's own directory of tests.
        assert_eq!(
            all.tests,
            [
                "packages/two/test/d.php",
                "packages/two/tests/example/src/e.php",
            ]
        );
        assert_eq!(all.package_of("packages/two/src/c.php"), "packages/two");
        assert_eq!(all.package_of("root.php"), ".");
        // One in use that names its source is all there is to read.
        let one = found(&root, "phpunit -c packages/one");
        assert_eq!(one.sources, ["packages/one/lib/a.php"]);
        assert_eq!(one.packages.len(), 3);
    }

    /// The configuration is the one the command names, however it does, and
    /// else the project's own.
    #[test]
    fn a_command_names_its_configuration() {
        let of = |directory: &str| {
            format!(
                "<phpunit><source><include><directory>{directory}</directory></include></source></phpunit>"
            )
        };
        let (own, ci, tests) = (of("own"), of("../ci"), of("../named"));
        let files = [
            ("phpunit.dist.xml", own.as_str()),
            ("phpunit.xml.dist", "<phpunit>"),
            ("build/ci.xml", &ci),
            ("tests/phpunit.xml", &tests),
            ("own/a.php", ""),
            ("ci/b.php", ""),
            ("named/c.php", ""),
        ];
        for (command, source) in [
            ("phpunit", "own/a.php"),
            ("phpunit -c build/ci.xml", "ci/b.php"),
            ("phpunit --configuration=\"./build/ci.xml\"", "ci/b.php"),
            ("phpunit --configuration tests/ --testdox", "named/c.php"),
            ("sh -c 'cd . && phpunit -c tests'", "named/c.php"),
            // One that is not there, no configuration, or not the project's.
            ("phpunit -c none.xml", "own/a.php"),
            ("phpunit -c own/a.php", "own/a.php"),
            ("phpunit -c /etc/phpunit.xml", "own/a.php"),
            ("phpunit -c", "own/a.php"),
        ] {
            assert_eq!(sources(&files, command), [source], "{command}");
        }
    }

    /// A path of a configuration may have wildcards, which name what there
    /// is. A brace is one of the name's.
    #[test]
    fn a_configuration_s_wildcards_name_what_is_there() {
        let named = |path: &str| {
            let configuration = format!(
                "<phpunit><source><include><directory>{path}</directory></include></source></phpunit>"
            );
            sources(
                &[
                    ("phpunit.xml", &configuration),
                    ("modules/a/src/A.php", ""),
                    ("modules/b/src/B.php", ""),
                    ("modules/b/lib/C.php", ""),
                    ("modules/{c}/src/D.php", ""),
                    ("modules/[d/src/E.php", ""),
                ],
                "phpunit",
            )
        };
        assert_eq!(
            named("modules/*/src"),
            [
                "modules/[d/src/E.php",
                "modules/a/src/A.php",
                "modules/b/src/B.php",
                "modules/{c}/src/D.php",
            ]
        );
        assert_eq!(named("modules/?/lib"), ["modules/b/lib/C.php"]);
        assert_eq!(named("modules/{?}/src"), ["modules/{c}/src/D.php"]);
        // No pattern, though it has what one begins with.
        assert_eq!(named("modules/[d"), ["modules/[d/src/E.php"]);
        assert_eq!(named("nowhere/*"), Vec::<String>::new());
    }

    /// Composer's packages are nobody's source, wherever it installed them,
    /// nor is what a framework compiles, nor a hidden directory.
    #[test]
    fn what_composer_installed_is_not_the_project_s() {
        let root = project(&[
            ("composer.json", "{}"),
            ("vendor/autoload.php", ""),
            ("vendor/composer/autoload_real.php", ""),
            (
                "vendor/composer/installed.json",
                r#"{"packages": [
                    {"name": "a/a", "install-path": "../a/a"},
                    {"name": "drupal/core", "install-path": "../../web/core"},
                    {"name": "x/outside", "install-path": "../../../elsewhere"},
                    {"name": "x/root", "install-path": "../.."},
                    {"name": "x/meta", "install-path": null}
                ]}"#,
            ),
            ("vendor/a/a/A.php", ""),
            ("tools/libraries/autoload.php", ""),
            ("tools/libraries/composer/autoload_real.php", ""),
            ("tools/libraries/b/B.php", ""),
            // No packages of Composer's, though the name is what it calls them.
            ("lib/vendor/C.php", ""),
            ("lib/autoload.php", ""),
            ("web/core/D.php", ""),
            ("web/core/deep/E.php", ""),
            ("web/core.php", ""),
            ("web/index.php", ""),
            (".hidden/F.php", ""),
            ("node_modules/g/G.php", ""),
            ("var/cache/H.php", ""),
            ("var/I.php", ""),
            ("bootstrap/cache/J.php", ""),
        ]);
        let files = found(&root, "phpunit");
        assert_eq!(
            files.sources,
            [
                "lib/autoload.php",
                "var/I.php",
                "web/core.php",
                "web/index.php"
            ]
        );
        assert!(files.excluded.is_empty());
        assert_eq!(files.vendors, ["tools/libraries", "vendor"]);
        assert_eq!(files.installed, ["web/core"]);
        assert_eq!(files.tools, ["tools/libraries/bin", "vendor/bin"]);
        // Of the packages' files, only what one of them needs is read.
        let below = files_below(&root, "vendor/a").unwrap();
        assert_eq!(below, ["vendor/a/a/A.php"]);
    }

    /// Programs beside the project's own files are not Composer's to name.
    #[test]
    fn a_directory_of_programs_outside_the_project_is_not_read() {
        for directory in [".", "../bin", "/usr/local/bin"] {
            let manifest = format!(r#"{{"config": {{"bin-dir": "{directory}"}}}}"#);
            let root = project(&[("composer.json", &manifest), ("a.php", "")]);
            assert!(found(&root, "phpunit").tools.is_empty(), "{directory}");
        }
    }

    /// What a link leads to is measured where it is, and packages that are
    /// another checkout's are packages.
    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        use std::os::unix::fs::symlink;
        let packages = project(&[
            ("autoload.php", ""),
            ("composer/autoload_real.php", ""),
            ("a/A.php", ""),
        ]);
        let root = project(&[("src/a.php", ""), ("composer.json", "{}")]);
        symlink(root.join("src"), root.join("again")).unwrap();
        symlink(root.join("src/a.php"), root.join("b.php")).unwrap();
        symlink("nowhere", root.join("c.php")).unwrap();
        symlink(&*packages, root.join("vendor")).unwrap();
        let files = found(&root, "phpunit");
        assert_eq!(files.sources, ["src/a.php"]);
        assert_eq!(files.vendors, ["vendor"]);
    }

    /// A name no report could write is passed over.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_is_passed_over() {
        use std::os::unix::ffi::OsStrExt;
        let root = project(&[("a.php", "")]);
        fs::write(root.join(std::ffi::OsStr::from_bytes(b"\xff.php")), "").unwrap();
        assert_eq!(found(&root, "phpunit").sources, ["a.php"]);
    }

    /// A directory with nothing in it, a configuration that says nothing, and
    /// a project without a file.
    #[test]
    fn what_is_empty_holds_nothing() {
        let root = project(&[("phpunit.xml", ""), ("src/a.php", "")]);
        fs::create_dir(root.join("cache")).unwrap();
        assert_eq!(found(&root, "phpunit").sources, ["src/a.php"]);
        let root = project(&[]);
        assert_eq!(found(&root, "phpunit"), {
            let packages = [String::new()].into();
            PhpFiles {
                packages,
                ..PhpFiles::default()
            }
        });
    }

    #[test]
    fn a_walk_that_cannot_read_a_directory_fails_discovery() {
        let root = project(&[("src/a.php", "")]);
        for (fault, directory) in [
            ("fs.read_dir#php-project.walk.read-dir", ""),
            ("fs.read_dir entry#php-project.walk.read-dir", ""),
            ("fs.read_dir#php-project.walk.read-dir@2", "src"),
            ("fs.file_type#php-project.walk.file-type", ""),
        ] {
            let failed = crate::fault::during(fault, || discover_php_files(&root, "", false));
            let error = failed.unwrap_err();
            let named = format!("could not read {}: ", root.join(directory).display());
            assert!(error.starts_with(&named), "{fault}: {error}");
        }
        assert!(files_below(&root, "none").is_err());
    }

    /// With roots of somebody's choosing, all PHP that is no test's is there
    /// to choose from.
    #[test]
    fn roots_choose_from_all_that_is_no_test_s() {
        let root = project(&[
            ("composer.json", r#"{"autoload": {"files": ["a.php"]}}"#),
            ("a.php", ""),
            ("b.blade.php", ""),
            ("config/c.php", ""),
            ("tests/d.php", ""),
        ]);
        let files = discover_php_files(&root, "phpunit", true).unwrap();
        assert_eq!(files.sources, ["a.php", "config/c.php"]);
        assert_eq!(files.tests, ["tests/d.php"]);
        assert_eq!(
            reasons(&files),
            ["b.blade.php: Blade template", "tests/d.php: test file"]
        );
        let inputs = php_integrity_inputs(&files, &["phpunit".into(), "--testdox".into()]);
        assert_eq!(paths(&inputs.source_files), files.sources);
        assert_eq!(paths(&inputs.test_files), files.tests);
        assert_eq!(paths(&inputs.dependency_files), ["composer.json"]);
        assert_eq!(paths(&inputs.configuration_files), ["b.blade.php"]);
        assert_eq!(inputs.execution_configuration, b"phpunit\0--testdox");
    }

    fn prepared(root: &Path) -> Result<PreparedPhpProject, String> {
        prepare_php_project(root, found(root, "phpunit"), None)
    }

    /// Each file's numbers, probes and decisions go on from those of the file
    /// before, and what each number stands for is what it was in its file.
    #[test]
    fn a_project_s_numbers_go_on_from_file_to_file() {
        let one = "<?php function f($a) { if (($a || g()) && h()) { return 1; } k(); }";
        let two = "<?php $x = ($a || $b) && $c; $y = $a ?: 1;";
        let root = project(&[
            ("src/a.php", one),
            ("src/b.php", two),
            ("src/c.php", "<?php f("),
            ("src/d.php", "<?php\n"),
        ]);
        let project = prepared(&root).unwrap();
        assert_eq!(project.decision_widths, [3, 3]);
        assert_eq!(project.manifest.decisions.len(), 2);
        // They count from one.
        let last = *project.probes.last_key_value().unwrap().0;
        assert_eq!(project.probes.len() as u64, last);
        let texts = project.instrumented.iter();
        let texts = texts.map(|(file, text)| (file.as_str(), String::from_utf8_lossy(text)));
        let texts = texts.collect::<Vec<_>>();
        assert_eq!(
            texts.iter().map(|(file, _)| *file).collect::<Vec<_>>(),
            ["src/a.php", "src/b.php", "src/d.php"]
        );
        // The first file takes four plain numbers and 54 added-up ones.
        assert!(texts[1].1.contains("$h[5]=1;$x = "), "{}", texts[1].1);
        assert!(texts[1].1.contains("$w[60+"), "{}", texts[1].1);
        let named = |probe: &u32| &project.probes[&u64::from(*probe)].target;
        let statements = |number: u32| {
            let proven = project.numbers.proven_by(number).iter().map(named);
            proven.cloned().collect::<Vec<_>>()
        };
        assert_eq!(statements(1).len(), 2, "{:?}", statements(1));
        assert_eq!(statements(5).len(), 1, "{:?}", statements(5));
        assert!(statements(0).is_empty() && statements(1000).is_empty());
        for (number, decision) in [(8, 0), (53, 0), (54 + 8, 1), (107, 1)] {
            let range = project.numbers.range_of(number).unwrap();
            assert_eq!(range.decision, decision);
            let alternative = &project.probes[&range.arm(number)].target;
            let GoProbeTarget::Alternative { alternative, .. } = alternative else {
                panic!("{alternative:?}");
            };
            let of = &project.manifest.decisions[decision as usize].id;
            assert!(alternative.starts_with(of.as_str()), "{alternative}, {of}");
        }
        assert!(project.numbers.range_of(108).is_none());
        assert!(PhpNumbers::default().range_of(0).is_none());

        // One that cannot be read has nothing measured, and says so.
        assert_eq!(project.unparseable.len(), 1);
        assert_eq!(project.unparseable[0].0, "src/c.php");
        let limitation = project.manifest.limitations.last().unwrap();
        assert_eq!(limitation["kind"], "file-does-not-parse");
        assert_eq!(limitation["file"], "src/c.php");
        let scope = serde_json::from_value::<SourceScope>(project.manifest.scope.unwrap());
        let scope = scope.unwrap();
        assert_eq!(scope.mode, SourceScopeMode::Automatic);
        let entries = scope.entries.iter().map(|entry| {
            let included = entry.status == SourceScopeStatus::Included;
            format!("{} {included} {}", entry.file, entry.reason)
        });
        assert_eq!(
            entries.collect::<Vec<_>>(),
            [
                "src/a.php true PHP application source",
                "src/b.php true PHP application source",
                "src/c.php false could not be parsed",
                "src/d.php true PHP application source",
            ]
        );
    }

    /// A second file's decisions and outcomes are counted on from the first's
    /// where a number says which way a decision ended, too.
    #[test]
    fn a_decision_s_ends_go_on_from_file_to_file() {
        let source = "<?php f($a && $b);";
        let root = project(&[
            ("src/a.php", source),
            ("src/b.php", source),
            ("tests/run.php", "<?php\n"),
        ]);
        let project = prepared(&root).unwrap();
        // Each file: its statement, and the three ends of its decision.
        for (number, place) in [(2, 0), (3, 0), (4, 0), (6, 1), (7, 1), (8, 1)] {
            let [probe] = project.numbers.proven_by(number) else {
                panic!("{number}: {:?}", project.numbers.proven_by(number));
            };
            let target = &project.probes[&u64::from(*probe)].target;
            let GoProbeTarget::End {
                decision,
                alternative,
                ..
            } = target
            else {
                panic!("{number}: {target:?}");
            };
            assert_eq!(*decision, place, "{number}");
            let taken = &project.probes[&u64::from(*alternative)].target;
            let GoProbeTarget::Alternative { branch, .. } = taken else {
                panic!("{number}: {taken:?}");
            };
            let of = &project.manifest.decisions[place as usize].id;
            assert!(branch.starts_with(of.as_str()), "{number}: {branch}, {of}");
        }
        let scope = serde_json::from_value::<SourceScope>(project.manifest.scope.unwrap());
        let last = scope.unwrap().entries.pop().unwrap();
        assert_eq!(
            (last.file.as_str(), last.reason.as_str()),
            ("tests/run.php", TEST)
        );
    }

    /// A range of one file ends where the next one's begins, even when a file
    /// between them has none.
    #[test]
    fn a_number_between_two_files_ranges_is_the_first_s() {
        let wide = "<?php f(($a || $b) && $c);";
        let root = project(&[("a.php", wide), ("b.php", "<?php f();"), ("c.php", wide)]);
        let project = prepared(&root).unwrap();
        assert_eq!(project.numbers.range_of(53).unwrap().decision, 0);
        assert_eq!(project.numbers.range_of(54).unwrap().decision, 1);
    }

    #[test]
    fn a_source_that_cannot_be_read_is_one_nothing_is_measured_in() {
        let root = project(&[("a.php", "<?php f();"), ("b.php", "<?php f();")]);
        let project =
            crate::fault::during("fs.read#php-project.prepare.read", || prepared(&root)).unwrap();
        assert_eq!(project.unparseable.len(), 1);
        assert_eq!(project.unparseable[0].0, "a.php");
        assert_eq!(project.instrumented.len(), 1);
    }

    #[test]
    fn explicit_roots_narrow_php_to_the_code_they_name() {
        let root = project(&[("lib/a.php", "<?php\n"), ("web/b.php", "<?php\n")]);
        let roots = |named: &[&str]| {
            let named = named.iter().map(|root| (*root).to_owned());
            ExplicitSourceRoots::resolve(&root, &named.collect::<Vec<_>>()).unwrap()
        };
        let prepare = |named: &[&str]| {
            let files = discover_php_files(&root, "phpunit", true).unwrap();
            prepare_php_project(&root, files, Some(&roots(named)))
        };
        let project = prepare(&["lib"]).unwrap();
        assert_eq!(project.files.sources, ["lib/a.php"]);
        assert_eq!(
            reasons(&project.files),
            ["web/b.php: outside explicit source roots"]
        );
        let scope = serde_json::from_value::<SourceScope>(project.manifest.scope.unwrap());
        assert_eq!(scope.unwrap().roots, ["lib"]);
        let empty = prepare(&["none"]).unwrap_err();
        assert!(empty.contains("left no PHP source to measure"), "{empty}");
        let outside = tempfile::tempdir().unwrap();
        let refused = prepare(&["lib", outside.path().to_str().unwrap()]);
        assert!(refused.unwrap_err().contains("outside"));
    }

    #[test]
    fn a_project_with_no_source_says_where_supercov_looks() {
        let root = project(&[("tests/a.php", "<?php\n")]);
        let error = prepared(&root).unwrap_err();
        assert!(error.contains("SUPERCOV_SOURCE_ROOTS"), "{error}");
    }

    /// The statement finds the runtime by where the copy is, and from where
    /// the file is.
    #[test]
    fn a_file_loads_the_runtime_from_where_it_is() {
        let loads = loading(Path::new("/w/it's"), "a/b/c.php");
        let from_the_copy = if cfg!(windows) {
            r"is_file('/w/it\'s\\.supercov/php\\supercov_runtime.php')"
        } else {
            r"is_file('/w/it\'s/.supercov/php/supercov_runtime.php')"
        };
        assert!(loads.contains(from_the_copy), "{loads}");
        assert!(
            loads.contains("__DIR__.'/../../.supercov/php/supercov_runtime.php'"),
            "{loads}"
        );
        assert!(!loads.contains('\n'));
    }
}
