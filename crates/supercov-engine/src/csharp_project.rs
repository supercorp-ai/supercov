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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    const LIBRARY: &str = "<Project Sdk=\"Microsoft.NET.Sdk\"></Project>";
    const XUNIT: &str = "<Project><PackageReference Include=\"xunit\" /></Project>";

    /// A project of `files`, each a path and what is in it.
    fn project(files: &[(&str, &str)]) -> TestDirectory {
        let root = TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
        for (file, text) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    fn found(files: &[(&str, &str)]) -> CSharpFiles {
        discover_csharp_files(&project(files)).unwrap()
    }

    /// Why each file that is not measured is not.
    fn reasons(files: &CSharpFiles) -> Vec<String> {
        let reasons = files.excluded.iter();
        let reasons = reasons.map(|(file, reason)| format!("{file}: {reason}"));
        reasons.collect()
    }

    fn paths(files: &[PathBuf]) -> Vec<&str> {
        files.iter().map(|file| file.to_str().unwrap()).collect()
    }

    /// A project is what its name and its directories say, and else what it
    /// asks NuGet for.
    #[test]
    fn a_project_is_the_product_its_tests_or_beside_it() {
        let files = found(&[
            ("src/Shop/Shop.csproj", LIBRARY),
            ("src/Shop/Price.cs", ""),
            ("src/Shop/Build/Contest.cs", ""),
            ("src/Shop/Tests/Fixtures.cs", ""),
            ("src/Shop.Testing/Shop.Testing.csproj", LIBRARY),
            ("src/Shop.Testing/Latest.cs", ""),
            ("src/Shop.UnitTests/Shop.UnitTests.csproj", LIBRARY),
            ("src/Shop.UnitTests/Price.cs", ""),
            ("src/TestHelpers/TestHelpers.csproj", LIBRARY),
            ("src/TestHelpers/Clock.cs", ""),
            ("src/Checks/Checks.csproj", XUNIT),
            ("src/Checks/PriceChecks.cs", ""),
            ("src/Shop.Sample/Shop.Sample.csproj", LIBRARY),
            ("src/Shop.Sample/Program.cs", ""),
            ("src/Shop.Benchmarks/Shop.Benchmarks.csproj", LIBRARY),
            ("src/Shop.Benchmarks/Program.cs", ""),
            ("docs/Site/Site.csproj", LIBRARY),
            ("docs/Site/Program.cs", ""),
            ("build/Targets/Targets.csproj", LIBRARY),
            ("build/Targets/Program.cs", ""),
            ("shared/Guard.cs", ""),
            ("shared/tests/Fake.cs", ""),
        ]);
        assert!(!files.alone);
        assert_eq!(
            files.sources,
            [
                "shared/Guard.cs",
                "src/Shop/Build/Contest.cs",
                "src/Shop/Price.cs",
                "src/Shop/Tests/Fixtures.cs",
                "src/Shop.Testing/Latest.cs",
            ]
        );
        assert_eq!(
            reasons(&files),
            [
                "build/Targets/Program.cs: build script",
                "docs/Site/Program.cs: documentation",
                "shared/tests/Fake.cs: test file",
                "src/Checks/PriceChecks.cs: test file",
                "src/Shop.Benchmarks/Program.cs: benchmark",
                "src/Shop.Sample/Program.cs: example",
                "src/Shop.UnitTests/Price.cs: test file",
                "src/TestHelpers/Clock.cs: test file",
            ]
        );
    }

    /// What every project below a directory asks for is written once, and one
    /// of them may say that it is no project of tests.
    #[test]
    fn a_directory_s_projects_share_what_they_ask_for() {
        let files = found(&[
            ("Directory.Build.props", XUNIT),
            ("src/Shop.csproj", LIBRARY),
            ("src/Price.cs", ""),
            ("checks/Directory.Build.targets", LIBRARY),
            ("checks/Directory.Build.props", XUNIT),
            ("checks/Prices/Prices.csproj", LIBRARY),
            ("checks/Prices/Price.cs", ""),
            (
                "checks/Common/Common.csproj",
                "<Project><IsTestProject>false</IsTestProject></Project>",
            ),
            ("checks/Common/Clock.cs", ""),
            // Of several in one directory, the product's counts.
            ("both/Both.csproj", LIBRARY),
            ("both/Checks.csproj", XUNIT),
            ("both/More.csproj", XUNIT),
            ("both/Both.cs", ""),
            ("last/Checks.csproj", XUNIT),
            ("last/Last.csproj", LIBRARY),
            ("last/Last.cs", ""),
        ]);
        assert_eq!(
            files.sources,
            [
                "both/Both.cs",
                "checks/Common/Clock.cs",
                "last/Last.cs",
                "src/Price.cs"
            ]
        );
        assert_eq!(reasons(&files), ["checks/Prices/Price.cs: test file"]);
    }

    /// Where no project is the product's, the tests are the files that have
    /// some, and what is beside them is measured.
    #[test]
    fn a_project_of_tests_alone_is_measured_beside_them() {
        let files = found(&[
            ("Kata.csproj", XUNIT),
            ("Bowling.cs", "class Bowling { }"),
            ("BowlingShould.cs", "class A { [Fact] void B() { } }"),
            ("Helpers/tests/Clock.cs", ""),
            ("samples/Demo.cs", ""),
        ]);
        assert!(files.alone);
        assert_eq!(files.sources, ["Bowling.cs"]);
        assert_eq!(files.tests, ["BowlingShould.cs", "Helpers/tests/Clock.cs"]);
        assert_eq!(
            reasons(&files),
            [
                "BowlingShould.cs: test file",
                "Helpers/tests/Clock.cs: test file",
                "samples/Demo.cs: example",
            ]
        );
        // No project, and so none of tests.
        assert!(!found(&[("Bowling.cs", "")]).alone);
        assert_eq!(found(&[]), CSharpFiles::default());
    }

    /// What a build wrote, what NuGet unpacked and what is hidden is nobody's
    /// source; `bin` is a good name for scripts too.
    #[test]
    fn what_a_build_or_a_package_brought_is_left_out() {
        let files = found(&[
            ("Shop.sln", ""),
            ("NuGet.config", ""),
            ("global.json", ""),
            ("Directory.Packages.props", ""),
            (".editorconfig", ""),
            ("src/Shop/Shop.csproj", LIBRARY),
            ("src/Shop/packages.lock.json", ""),
            ("src/Shop/Price.cs", ""),
            ("src/Shop/Form.Designer.cs", ""),
            ("src/Shop/Api.g.cs", ""),
            ("src/Shop/Index.cshtml", ""),
            ("src/Shop/Strings.resx", ""),
            ("src/Shop/appsettings.Development.json", ""),
            ("src/Shop/appsettings.txt", ""),
            ("src/Shop/settings.json", ""),
            ("src/Shop/bin/Debug/net8.0/Shop.dll", ""),
            ("src/Shop/obj/Shop.AssemblyInfo.cs", ""),
            ("src/Shop/node_modules/a/B.cs", ""),
            ("src/Shop/.vs/C.cs", ""),
            ("tests/Shop.Tests/Shop.Tests.csproj", XUNIT),
            ("tests/Shop.Tests/xunit.runner.json", ""),
            ("tests/Shop.Tests/TestResults/D.cs", ""),
            ("tools/bin/Deploy.cs", ""),
            ("tools/obj/Release/E.cs", ""),
            ("tools/restored/project.assets.json", ""),
            ("tools/out/Supercov.Runtime.dll", ""),
            ("packages/Json/json.1.0.0.nupkg", ""),
            ("packages/Json/src/F.cs", ""),
            ("packages/Log/.nupkg.metadata", ""),
            ("packages/Log/src/G.cs", ""),
            ("artifacts/bin/Shop/debug/Shop.dll", ""),
            ("mine/artifacts/obj/Shop/debug/Shop.cs", ""),
            ("mine/kept/artifacts/Vase.cs", ""),
        ]);
        assert_eq!(
            files.sources,
            [
                "mine/kept/artifacts/Vase.cs",
                "src/Shop/Price.cs",
                "tools/bin/Deploy.cs"
            ]
        );
        assert_eq!(
            reasons(&files),
            [
                "src/Shop/Api.g.cs: generated code",
                "src/Shop/Form.Designer.cs: generated code",
            ]
        );
        assert_eq!(
            Vec::from_iter(&files.outputs),
            [
                "artifacts",
                "mine/artifacts",
                "src/Shop/bin",
                "src/Shop/obj",
                "tools/obj",
                "tools/out",
                "tools/restored",
            ]
        );
        assert_eq!(
            paths(&files.dependency_files),
            [
                "Directory.Packages.props",
                "NuGet.config",
                "Shop.sln",
                "global.json",
                "src/Shop/Shop.csproj",
                "src/Shop/packages.lock.json",
                "tests/Shop.Tests/Shop.Tests.csproj",
            ]
        );
        assert_eq!(
            paths(&files.configuration_files),
            [
                "src/Shop/Index.cshtml",
                "src/Shop/Strings.resx",
                "src/Shop/appsettings.Development.json",
                "tests/Shop.Tests/xunit.runner.json",
            ]
        );
    }

    /// What is in the copy and has probes in it stays there: what a build made,
    /// packed or not, and not the reports of the tests, wherever they are.
    #[test]
    fn what_a_build_made_stays_in_the_copy() {
        let copy = project(&[
            ("src/Shop/Shop.csproj", LIBRARY),
            ("src/Shop/bin/Debug/Shop.dll", ""),
            ("src/Shop/bin/Debug/TestResults/report.trx", ""),
            ("out/shop", "\0Supercov.Runtime\0"),
            ("out/image.png", "\0\0"),
            ("out/notes.txt", "Supercov.Runtime"),
            ("out/Shop.1.0.0.nupkg", ""),
            ("out/Shop.1.0.0.SNUPKG", ""),
        ]);
        let mut builds = Builds::of(&copy);
        for (file, made) in [
            ("src/Shop/bin/Debug/Shop.dll", true),
            ("src/Shop/bin/Debug/more/Shop.pdb", true),
            ("src/Shop/bin/Debug/TestResults/report.trx", false),
            ("out/shop", true),
            ("out/image.png", false),
            ("out/notes.txt", false),
            ("out/gone", false),
            ("out/Shop.1.0.0.nupkg", true),
            ("out/Shop.1.0.0.SNUPKG", true),
            ("root.txt", false),
        ] {
            assert_eq!(builds.made(Path::new(file)), made, "{file}");
        }
    }

    #[test]
    fn a_solution_or_a_project_says_that_dotnet_is_here() {
        assert!(is_here(&project(&[("Shop.sln", "")])));
        assert!(is_here(&project(&[("Shop.csproj", LIBRARY)])));
        assert!(!is_here(&project(&[("Program.cs", ""), ("Shop.slnf", "")])));
        let (solutions, projects) = solutions_and_projects(&project(&[
            ("B.slnx", ""),
            ("A.sln", ""),
            ("C.fsproj", ""),
            ("D.csproj", ""),
        ]));
        assert_eq!(solutions, ["A.sln", "B.slnx"]);
        assert_eq!(projects, ["C.fsproj", "D.csproj"]);
    }

    #[test]
    fn a_directory_that_cannot_be_read_is_an_error() {
        let root = project(&[]);
        let missing = root.join("missing");
        let error = discover_csharp_files(&missing).unwrap_err();
        assert!(error.starts_with("could not read "), "{error}");
        assert!(error.contains("missing"), "{error}");
        // It has none, as a copy that is not there yet.
        assert_eq!(outputs_of(&missing), BTreeSet::new());
    }

    /// What a link leads to is measured where it is, and a name that no
    /// report could write is left alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn links_and_names_that_are_no_text_are_left_alone() {
        use std::os::unix::ffi::OsStrExt;
        let root = project(&[("src/Shop.csproj", LIBRARY), ("src/Price.cs", "")]);
        std::os::unix::fs::symlink(root.join("src/Price.cs"), root.join("src/Link.cs")).unwrap();
        fs::write(root.join(std::ffi::OsStr::from_bytes(b"src/\xff.cs")), "").unwrap();
        let files = discover_csharp_files(&root).unwrap();
        assert_eq!(files.sources, ["src/Price.cs"]);
    }
}
