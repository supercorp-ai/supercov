//! C# project discovery: what Supercov measures, and what it leaves out.
//!
//! Which files a project compiles is known once it was built, and the maps
//! its build leaves say so (`crate::csharp_map`). Before that, a file is of
//! the project whose directory it is in, which is where a project looks for
//! its files unless told otherwise. That is enough to say what a run was of,
//! and what was there and is not in it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::fault_fs as fs;
use crate::integrity::ExplicitIntegrityInputs;

pub(crate) const TEST: &str = "test file";
pub(crate) const GENERATED: &str = "generated code";
const SAMPLE: &str = "example";

/// How the files that say what a project is made of end.
const DEPENDENCY_ENDINGS: [&str; 10] = [
    ".csproj",
    ".fsproj",
    ".vbproj",
    ".proj",
    ".props",
    ".targets",
    ".sln",
    ".slnf",
    ".slnx",
    "packages.lock.json",
];

/// How those end that decide how its tests run, or that become a part of its
/// code and are not C#.
const CONFIGURATION_ENDINGS: [&str; 9] = [
    ".cshtml",
    ".fs",
    ".razor",
    ".resx",
    ".runsettings",
    ".testsettings",
    ".vb",
    "testconfig.json",
    "xunit.runner.json",
];

/// The packages a project of tests asks for, as its file names them. Libraries
/// that only help with tests ask for `xunit.assert` and the like.
const TEST_PACKAGES: [&str; 10] = [
    "\"Microsoft.NET.Test.Sdk\"",
    "\"MSTest\"",
    "\"MSTest.TestFramework\"",
    "\"NUnit\"",
    "\"TUnit\"",
    "\"xunit\"",
    "\"xunit.v3\"",
    "Sdk=\"MSTest.Sdk",
    "<IsTestProject>true",
    "<IsTestingPlatformApplication>true",
];

/// How a test is marked, in a project that has its tests beside its code.
const TEST_MARKS: [&str; 8] = [
    "[Fact",
    "[Theory",
    "[Test]",
    "[Test(",
    "[TestCase",
    "[TestFixture",
    "[TestMethod",
    "[TestClass",
];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CSharpFiles {
    /// Relative, `/`-separated paths of the files measured, where the command
    /// builds the projects they are of.
    pub sources: Vec<String>,
    pub tests: Vec<String>,
    pub dependency_files: Vec<PathBuf>,
    pub configuration_files: Vec<PathBuf>,
    pub excluded: Vec<(String, &'static str)>,
    /// The directories builds write to: they are the copy's own there.
    pub outputs: BTreeSet<String>,
    /// Whether every project has tests, so that what is measured is in one of
    /// those.
    pub alone: bool,
}

/// What a project's code is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Product,
    Tests,
    /// Beside the product, for the reason given.
    Beside(&'static str),
}

#[derive(Default)]
struct Tree {
    files: Vec<String>,
    outputs: BTreeSet<String>,
}

fn has_ending(name: &str, endings: &[&str]) -> bool {
    let name = name.to_ascii_lowercase();
    endings.iter().any(|ending| name.ends_with(ending))
}

fn is_project(name: &str) -> bool {
    has_ending(name, &[".csproj", ".fsproj", ".vbproj"])
}

/// The names of what is in `directory`: none where it cannot be read.
fn names(directory: &Path) -> impl Iterator<Item = String> {
    // fault-site: csharp-project.names
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    entries.filter_map(|entry| entry.file_name().into_string().ok())
}

/// The name of the project whose directory this is.
pub(crate) fn project_in(directory: &Path) -> Option<String> {
    names(directory).filter(|name| is_project(name)).min()
}

/// Whether .NET builds write to `directory`, which then holds nothing anyone
/// wrote: a project's `bin` and `obj`, or where the project has them instead.
pub(crate) fn is_output(directory: &Path) -> bool {
    let name = directory.file_name().unwrap_or_default().to_string_lossy();
    let named = |wanted: &str| name.eq_ignore_ascii_case(wanted);
    let holds = |wanted: &str| directory.join(wanted).is_dir();
    if named("bin") || named("obj") {
        let parent = directory.parent().unwrap_or(directory);
        if holds("Debug") || holds("Release") || names(parent).any(|name| is_project(&name)) {
            return true;
        }
    }
    named("artifacts") && (holds("bin") || holds("obj"))
        || directory.join("project.assets.json").is_file()
        || directory.join(crate::csharp_tools::LIBRARY).is_file()
}

/// What the builds of a copy made there, where every project is compiled with
/// probes in it.
pub(crate) struct Builds<'a> {
    copy: &'a Path,
    /// Whether a directory of the copy is one that builds write to.
    known: BTreeMap<PathBuf, bool>,
}

impl<'a> Builds<'a> {
    pub(crate) fn of(copy: &'a Path) -> Self {
        Self {
            copy,
            // The copy itself is none.
            known: BTreeMap::from([(PathBuf::new(), false)]),
        }
    }

    fn wrote_to(&mut self, directory: &Path) -> bool {
        if let Some(known) = self.known.get(directory) {
            return *known;
        }
        let above = directory.parent().is_some_and(|above| self.wrote_to(above));
        // Microsoft.Testing.Platform writes its reports below what it runs.
        let is = directory.file_name() != Some("TestResults".as_ref())
            && (above || is_output(&self.copy.join(directory)));
        self.known.insert(directory.to_owned(), is);
        is
    }

    /// Whether a build made `file`, or something that a build made is in it.
    pub(crate) fn made(&mut self, file: &Path) -> bool {
        let packed = file.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("nupkg") || extension.eq_ignore_ascii_case("snupkg")
        });
        if packed
            || file
                .parent()
                .is_some_and(|directory| self.wrote_to(directory))
        {
            return true;
        }
        // fault-site: csharp-project.made
        let bytes = fs::read(self.copy.join(file)).unwrap_or_default();
        let library = crate::csharp_tools::LIBRARY.trim_end_matches(".dll");
        bytes.contains(&0) && memchr::memmem::find(&bytes, library.as_bytes()).is_some()
    }
}

/// Whether somebody else's files are in `directory`: NuGet unpacks a package
/// with its own archive, or a note about it, beside what was in it.
fn is_installed(directory: &Path) -> bool {
    names(directory).any(|name| name == ".nupkg.metadata" || has_ending(&name, &[".nupkg"]))
}

impl Tree {
    fn of(root: &Path) -> Result<Self, String> {
        let mut tree = Self::default();
        tree.walk(root, "")?;
        Ok(tree)
    }

    fn walk(&mut self, root: &Path, directory: &str) -> Result<(), String> {
        let at = root.join(directory);
        let unreadable = |error| format!("could not read {}: {error}", at.display());
        // fault-site: csharp-project.walk.read-dir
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
            // fault-site: csharp-project.walk.file-type
            let kind = fs::file_type(&entry).map_err(unreadable)?;
            if kind.is_file() {
                self.files.push(path);
            } else if kind.is_dir() && !name.starts_with('.') && name != "node_modules" {
                let inside = at.join(&name);
                if is_output(&inside) {
                    self.outputs.insert(path);
                } else if name != "TestResults" && !is_installed(&inside) {
                    self.walk(root, &path)?;
                }
            }
        }
        Ok(())
    }
}

/// The directories below `root` that builds write to.
pub(crate) fn outputs_of(root: &Path) -> BTreeSet<String> {
    // Where there is no copy yet, there are none.
    Tree::of(root).unwrap_or_default().outputs
}

/// The directory `path` is in: the root's is empty.
pub(crate) fn directory_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `directory` and each it is in, the root last.
pub(crate) fn upwards(directory: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(directory), |at| {
        (!at.is_empty()).then(|| directory_of(at))
    })
}

/// The parts of a name that say something each: `Shop.Api.UnitTests` has
/// three.
fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split(['.', '_', '-'])
}

/// Whether a directory or a project of this name holds tests, or what only
/// tests use.
fn names_tests(name: &str) -> bool {
    parts(name).any(|part| {
        let lower = part.to_ascii_lowercase();
        // `ShopTests` and `UnitTest`, and neither `Contest` nor `Latest`.
        let ends = ["Test", "Tests", "Specs"].iter().any(|word| {
            part.strip_suffix(word)
                .is_some_and(|before| before.ends_with(|last: char| !last.is_ascii_uppercase()))
        });
        // `TestHelpers`, `TestUtilities`, `TestApp`: and no `Testing`, which
        // is what a library for its users' tests is called.
        let begins = part
            .strip_prefix("Test")
            .is_some_and(|after| after.starts_with(|first: char| first.is_ascii_uppercase()));
        ends || begins
            || matches!(
                lower.as_str(),
                "test" | "tests" | "spec" | "specs" | "unittest" | "unittests"
            )
    })
}

/// Why a directory or a project of this name is no part of the product.
fn names_no_product(name: &str) -> Option<&'static str> {
    let last = parts(name).last().unwrap_or(name);
    match last.to_ascii_lowercase().as_str() {
        "sample" | "samples" | "example" | "examples" | "demo" | "demos" => Some(SAMPLE),
        "benchmark" | "benchmarks" | "perf" | "performance" => Some("benchmark"),
        _ => None,
    }
}

/// What a file or a project is by the directories it is in and, for a project,
/// by its name.
fn role_by_name(path: &str) -> Option<Role> {
    let stem = name_of(path);
    let stem = if is_project(stem) {
        stem.rsplit_once('.').map_or(stem, |(stem, _)| stem)
    } else {
        ""
    };
    let directories = || directory_of(path).split('/').chain([stem]);
    if directories().any(names_tests) {
        return Some(Role::Tests);
    }
    let first = directory_of(path).split('/').next().unwrap_or_default();
    // Only at the top: `Build` is a good name for a part of a product.
    let builds = matches!(first.to_ascii_lowercase().as_str(), "build" | "bld" | "eng");
    directories()
        .find_map(names_no_product)
        .or_else(|| crate::source_discovery::beside_the_product(path))
        .or_else(|| builds.then_some("build script"))
        .map(Role::Beside)
}

/// The text of a file: none where it cannot be read.
fn text_of(path: &Path) -> String {
    // fault-site: csharp-project.text-of
    let bytes = fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn asks_for_tests(text: &str) -> bool {
    TEST_PACKAGES.iter().any(|package| text.contains(package))
}

/// What each directory with a project in it is.
fn roles(root: &Path, files: &[String]) -> BTreeMap<String, Role> {
    // What a directory's projects have in common, where that is not every
    // project of the repository.
    let common = files
        .iter()
        .filter(|file| {
            let name = name_of(file).to_ascii_lowercase();
            matches!(
                name.as_str(),
                "directory.build.props" | "directory.build.targets"
            ) && !directory_of(file).is_empty()
        })
        .filter(|file| asks_for_tests(&text_of(&root.join(file))))
        .map(|file| directory_of(file))
        .collect::<BTreeSet<_>>();
    let mut roles = BTreeMap::<String, Role>::new();
    for project in files.iter().filter(|file| is_project(name_of(file))) {
        let directory = directory_of(project);
        let role = role_by_name(project).unwrap_or_else(|| {
            let text = text_of(&root.join(project));
            let tests = asks_for_tests(&text)
                || upwards(directory).any(|at| common.contains(at))
                    && !text.contains("<IsTestProject>false");
            if tests { Role::Tests } else { Role::Product }
        });
        // Of several in one directory, the product's counts.
        roles
            .entry(directory.to_owned())
            .and_modify(|known| {
                if role == Role::Product {
                    *known = role;
                }
            })
            .or_insert(role);
    }
    roles
}

/// Whether a project's build or a tool wrote the file, by its name.
fn is_generated(name: &str) -> bool {
    has_ending(name, &[".designer.cs", ".g.cs", ".g.i.cs", ".generated.cs"])
}

/// The project's files.
pub fn discover_csharp_files(root: &Path) -> Result<CSharpFiles, String> {
    let tree = Tree::of(root)?;
    let roles = roles(root, &tree.files);
    let alone = !roles.is_empty() && roles.values().all(|role| *role == Role::Tests);
    let mut files = CSharpFiles {
        outputs: tree.outputs,
        alone,
        ..CSharpFiles::default()
    };
    for file in tree.files {
        let name = name_of(&file);
        let lower = name.to_ascii_lowercase();
        if has_ending(name, &DEPENDENCY_ENDINGS)
            || matches!(
                lower.as_str(),
                "global.json" | "nuget.config" | "packages.config"
            )
        {
            files.dependency_files.push(PathBuf::from(file));
            continue;
        }
        let project = upwards(directory_of(&file)).find_map(|at| roles.get(at));
        let role = match project {
            // A file of tests is one that has some.
            Some(Role::Tests) if alone => {
                let text = text_of(&root.join(&file));
                if TEST_MARKS.iter().any(|mark| text.contains(mark)) {
                    Role::Tests
                } else {
                    role_by_name(&file).unwrap_or(Role::Product)
                }
            }
            Some(role) => *role,
            // Several projects may have a file in common that is in none's
            // directory.
            None => role_by_name(&file).unwrap_or(Role::Product),
        };
        let settings = lower.starts_with("appsettings") && lower.ends_with(".json");
        if settings || has_ending(name, &CONFIGURATION_ENDINGS) {
            files.configuration_files.push(PathBuf::from(file));
            continue;
        }
        if !lower.ends_with(".cs") {
            continue;
        }
        match role {
            Role::Tests => {
                files.excluded.push((file.clone(), TEST));
                files.tests.push(file);
            }
            Role::Beside(reason) => files.excluded.push((file, reason)),
            Role::Product if is_generated(name) => files.excluded.push((file, GENERATED)),
            Role::Product => files.sources.push(file),
        }
    }
    Ok(files)
}

/// The solutions and the projects in `root` itself, by their names.
pub(crate) fn solutions_and_projects(root: &Path) -> (Vec<String>, Vec<String>) {
    let mut names = names(root).collect::<Vec<_>>();
    names.sort();
    let (projects, mut others) = names
        .into_iter()
        .partition::<Vec<_>, _>(|name| is_project(name));
    others.retain(|name| has_ending(name, &[".sln", ".slnx"]));
    (others, projects)
}

/// Whether .NET projects are here, for a command that does not say what it
/// runs.
pub(crate) fn is_here(root: &Path) -> bool {
    let (solutions, projects) = solutions_and_projects(root);
    !solutions.is_empty() || !projects.is_empty()
}

/// Integrity inputs: sources and tests are hashed separately, dependency and
/// configuration files identify the environment, and the test command
/// identifies execution.
pub fn csharp_integrity_inputs(files: &CSharpFiles, command: &[String]) -> ExplicitIntegrityInputs {
    ExplicitIntegrityInputs {
        source_files: files.sources.iter().map(PathBuf::from).collect(),
        test_files: files.tests.iter().map(PathBuf::from).collect(),
        dependency_files: files.dependency_files.clone(),
        configuration_files: files.configuration_files.clone(),
        execution_configuration: command.join("\0").into_bytes(),
    }
}
