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
fn upwards(path: &str) -> impl Iterator<Item = &str> {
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
    /// Names `path`, written in a file of `directory`: each of those there
    /// are, where it has wildcards.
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
                places = there.filter(|path| glob.is_match(path)).cloned().collect();
            }
        }
        for place in places {
            self.0.entry(place).or_default().extend_from_slice(forms);
        }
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
            for kind in kinds {
                strings(&manifest[section][kind], &mut paths);
            }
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
        CONFIGURATIONS
            .iter()
            .find_map(|name| there(resolve(directory, name)?))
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
        for package in named.packages.clone() {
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
        }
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
         static function f($a,$b,$c,&$d){{return $a;}}\
         static function m($a,$b,$c,&$d){{return $a;}}\
         static function watch(){{}}\
         static function __callStatic($a,$b){{return $b[0];}}}}');}}"
    )
}

/// `workspace`'s sources, those of `files`, each read and given its probes.
pub fn prepare_php_project(
    workspace: &Path,
    mut files: PhpFiles,
    roots: Option<&ExplicitSourceRoots>,
) -> Result<PreparedPhpProject, String> {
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
        let source = fs::read(workspace.join(file)).map_err(|error| error.to_string())?;
        let obligations =
            build_php_obligations(file, &source).map_err(|error| error.to_string())?;
        Ok::<_, String>((source, obligations))
    });
    let mut project = Merged::new();
    let mut texts = Vec::new();
    let mut unparseable = Vec::new();
    for (file, read) in files.sources.iter().zip(read) {
        match read {
            Ok((source, mut obligations)) => {
                let before = project.add(&mut obligations);
                texts.push((file, source, obligations, before));
            }
            Err(reason) => {
                let limitation = unparseable_limitation(file, &reason);
                project.manifest.limitations.push(limitation);
                unparseable.push((file.clone(), reason));
            }
        }
    }
    let instrumented =
        crate::threads::parallel_map(&texts, |(file, source, obligations, (numbers, sums))| {
            let runtime = loading(workspace, file);
            let written = obligations.render(source, &runtime, *numbers, *sums);
            ((*file).clone(), written)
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
    Ok(PreparedPhpProject {
        files,
        manifest,
        probes,
        decision_widths,
        numbers,
        instrumented,
        unparseable,
    })
}
