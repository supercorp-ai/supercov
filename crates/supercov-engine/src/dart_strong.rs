//! The strong pass for Dart and Flutter: every mutant a plan runs, in one
//! compiled program for each package with tests.
//!
//! The pass copies the project and writes the mutants into their files, each
//! behind a switch (`dart_mutants`). One program that holds every test file of
//! a package is compiled once, and processes that stay up run each mutant's
//! tests, a test file in an isolate of its own, or in Flutter an engine of its
//! own, so that every static variable starts afresh (`dart_runners`,
//! `dart_judge`). A mutant the compiler refuses where it stands is moved: to
//! another way to write it, to a copy of the whole function body, and then to
//! a program of its own. One that compiles nowhere is `unviable`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::dart_compiler::{Compiler, Problem, Sdk, path_of};
use crate::dart_instrumenter::{build_dart_obligations, with_import};
use crate::dart_mutants::{DartFileMutants, Place, Placed, Written, find, write};
use crate::dart_project::{DartFiles, dart_string, resolve, text_of, upwards};
use crate::fault_fs as fs;
use crate::strong_driver::StrongPass;
use crate::strong_plan::Verdict;
use crate::workspace::file_url;

/// The number of the mutant that is on, as the runtime reads it.
pub(crate) const MUTANT_VARIABLE: &str = "SUPERCOV_MUTANT";

const RUNTIME: [(&str, &str); 5] = [
    (
        "engines.dart",
        include_str!("../runtime-assets/dart/engines.dart"),
    ),
    (
        "hybrid.dart",
        include_str!("../runtime-assets/dart/hybrid.dart"),
    ),
    (
        "mutants.dart",
        include_str!("../runtime-assets/dart/mutants.dart"),
    ),
    (
        "runner.dart",
        include_str!("../runtime-assets/dart/runner.dart"),
    ),
    (
        "titles.dart",
        include_str!("../runtime-assets/dart/titles.dart"),
    ),
];

#[derive(Deserialize)]
struct Plan {
    tests: Vec<PlanTest>,
    mutants: Vec<PlanMutant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanTest {
    pub id: String,
    #[serde(default)]
    pub file: Option<String>,
    pub name: String,
    #[serde(default)]
    pub runnable: bool,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanMutant {
    pub id: String,
    pub file: String,
    pub index: usize,
    #[serde(default)]
    pub decided: Option<Value>,
    #[serde(default)]
    pub candidates: Vec<PlanCandidate>,
    #[serde(default)]
    pub whole_files: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct PlanCandidate {
    pub test: usize,
}

/// Takes the test files that do not load a mutant's file away from a mutant
/// that has them all. That is one where no probe can stand, as in a constant:
/// the run cannot tell who used it.
fn narrow(plan: &mut Plan, root: &Path) {
    let Plan { tests, mutants } = plan;
    let runnable = tests.iter().filter(|test| test.runnable);
    let all = runnable.filter_map(|test| test.file.as_deref());
    let all = all.collect::<BTreeSet<_>>();
    let imports = crate::test_loads::Imports::new(root);
    let mut loads = BTreeMap::new();
    let undecided = mutants.iter_mut().filter(|mutant| mutant.decided.is_none());
    undecided.for_each(|mutant| {
        let of = |candidate: &PlanCandidate| file_of(tests, candidate);
        let candidates = mutant.candidates.iter().filter_map(of);
        let whole = mutant.whole_files.iter().map(String::as_str);
        if !all.is_subset(&candidates.chain(whole).collect()) {
            return;
        }
        let loading = all.iter().copied().filter(|file| {
            let loads = loads.entry(*file).or_insert_with(|| imports.loads([*file]));
            loads.open.is_some() || loads.files.contains(&mutant.file)
        });
        let loading = loading.collect::<BTreeSet<_>>();
        if !loading.is_empty() {
            let kept = |candidate: &PlanCandidate| {
                of(candidate).is_some_and(|file| loading.contains(file))
            };
            mutant.candidates.retain(kept);
            mutant
                .whole_files
                .retain(|file| loading.contains(file.as_str()));
        }
    });
}

/// The file of a candidate's test, where it is known.
fn file_of<'a>(tests: &'a [PlanTest], candidate: &PlanCandidate) -> Option<&'a str> {
    let test = tests.get(candidate.test);
    test.and_then(|test| test.file.as_deref())
}

/// An I/O failure, as the pass says it.
fn failed(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

/// The verdicts, as they are reached.
pub(crate) struct Results {
    file: Mutex<std::fs::File>,
    /// There once the pass was told to stop.
    pub stop: PathBuf,
}

impl Results {
    /// Writes a verdict, unless the pass was told to stop: what a stop cut
    /// short says nothing.
    pub fn record(&self, id: &str, verdict: &Verdict) {
        if self.stop.exists() {
            return;
        }
        let mut line = serde_json::to_value(verdict).expect("plain data serializes");
        line["id"] = id.into();
        self.line(&line);
    }

    fn line(&self, line: &Value) {
        let mut file = self.file.lock().expect("the results");
        // fault-site: dart-strong.results
        let _ = fs::write_all(&mut file, format!("{line}\n").as_bytes());
    }
}

/// A verdict without a test that reached it.
pub(crate) fn verdict(status: &str, reason: Option<String>) -> Verdict {
    Verdict {
        status: status.into(),
        killed_by: None,
        tests: 0,
        duration_ms: 0,
        reason,
    }
}

/// A file with mutants the pass runs.
struct MutatedFile {
    source: String,
    found: DartFileMutants,
    /// The numbers of the ones it runs.
    numbers: Vec<usize>,
    written: Written,
}

/// Where a mutant stands: in which file, which of its mutants it is, and how
/// it is written.
struct Standing {
    file: String,
    index: usize,
    place: Place,
    text: usize,
    refused: Option<String>,
}

/// The mutants in the copy, each known by its number: 0 is none.
struct Mutated {
    files: BTreeMap<String, MutatedFile>,
    standing: BTreeMap<usize, Standing>,
    /// The runtime, as a string of Dart's that imports it.
    runtime: String,
}

impl Mutated {
    fn placed(&self, number: usize) -> Placed<'_> {
        let standing = &self.standing[&number];
        Placed {
            number,
            mutant: &self.files[&standing.file].found.mutants[standing.index],
            place: standing.place,
            text: standing.text,
        }
    }

    /// Writes `file` in the copy at `workspace`, with `own` in place for good.
    fn write(&mut self, workspace: &Path, file: &str, own: Option<usize>) -> Result<(), String> {
        let mutated = &self.files[file];
        let placed = mutated.numbers.iter().map(|number| self.placed(*number));
        let placed = placed.collect::<Vec<_>>();
        let written = write(&mutated.source, &mutated.found, &placed, own, &self.runtime);
        let path = workspace.join(file);
        // fault-site: dart-strong.write-mutants
        fs::write(&path, &written.text).map_err(failed(&path))?;
        if own.is_none() {
            self.files.get_mut(file).expect("it was just read").written = written;
        }
        Ok(())
    }

    /// Moves the mutants behind `problems` to where they may compile, and says
    /// which files that changes.
    fn settle(&mut self, problems: &[(String, Problem)]) -> BTreeSet<String> {
        let mut moved = BTreeMap::<usize, (bool, String)>::new();
        let known = problems.iter().filter_map(|(file, problem)| {
            let mutated = self.files.get(file);
            mutated.map(|mutated| (mutated, problem))
        });
        for (mutated, problem) in known {
            let offset = mutated.written.offset(problem.line, problem.column);
            let blamed = match mutated.written.mutant_at(offset) {
                Some(number) => vec![(number, false)],
                None => self.around(mutated, mutated.written.source_line(offset)),
            };
            blamed.into_iter().for_each(|(number, alone)| {
                let entry = moved.entry(number);
                let moved = entry.or_insert_with(|| (alone, problem.message.clone()));
                moved.0 |= alone;
            });
        }
        let mut touched = BTreeSet::new();
        moved.into_iter().for_each(|(number, (alone, message))| {
            let texts = self.placed(number).mutant.texts.len();
            let body = self.placed(number).mutant.body.is_some();
            let standing = self.standing.get_mut(&number).expect("it has a number");
            if !alone && standing.text + 1 < texts {
                standing.text += 1;
            } else {
                // Only one that stands in this program is blamed, and one with
                // a body around it for its body's sake before it is alone.
                standing.place = match standing.place {
                    Place::Here if body => Place::Body,
                    Place::Body if !alone => Place::Nowhere,
                    _ => Place::Own,
                };
                standing.text = 0;
            }
            standing.refused = Some(message);
            touched.insert(standing.file.clone());
        });
        touched
    }

    /// The mutants to move where the code around the switches no longer
    /// compiles at a line of the source: what a condition had proved is lost.
    /// With each, whether only a program of its own can help.
    fn around(&self, file: &MutatedFile, line: usize) -> Vec<(usize, bool)> {
        let line_of = |offset: usize| {
            let before = &file.source.as_bytes()[..offset];
            1 + memchr::memchr_iter(b'\n', before).count()
        };
        let placed = file.numbers.iter().map(|number| self.placed(*number));
        let placed = placed.collect::<Vec<_>>();
        let bodies = placed.iter().filter_map(|placed| placed.mutant.body);
        let bodies = bodies.map(|((start, end), _)| (line_of(start), line_of(end)));
        let bodies = bodies.collect::<BTreeSet<_>>();
        // That a function can end without a value is said of its name, which is
        // above its body where its parameters take several lines.
        let inside = bodies
            .iter()
            .any(|(start, end)| *start <= line && line <= *end);
        // One in a program of its own is not what this one has there.
        let stands = |placed: &&Placed| {
            matches!(placed.place, Place::Here | Place::Body)
                && line_of(placed.mutant.range.0) == line
        };
        let below = bodies.iter().map(|(start, _)| *start);
        let below = below.filter(|start| *start > line).min();
        let below = below.filter(|_| !inside && !placed.iter().any(|placed| stands(&placed)));
        let within = below.unwrap_or(line);
        let holds = |placed: &&Placed| {
            placed
                .mutant
                .body
                .is_some_and(|((start, end), _)| line_of(start) <= within && within <= line_of(end))
        };
        // Each then has a copy of the function body to itself. If that is no
        // better, one of the copies ends differently, as by leaving a loop
        // that never ended.
        for (place, alone) in [(Place::Here, false), (Place::Body, true)] {
            let blamed = placed.iter().filter(|placed| placed.place == place);
            let blamed = blamed.filter(holds).map(|placed| (placed.number, alone));
            let blamed = blamed.collect::<Vec<_>>();
            if !blamed.is_empty() {
                return blamed;
            }
        }
        // A statement of several lines may be refused below the switch that
        // changed what its first ones are of: `(a ?? b)\n.map(…)\n.toSet()`.
        let begins = |placed: &&Placed| line_of(placed.mutant.range.0);
        let standing = placed
            .iter()
            .filter(|placed| matches!(placed.place, Place::Here | Place::Body));
        let nearest = standing.clone().map(|placed| begins(&placed));
        let nearest = nearest.filter(|begins| *begins <= line).max();
        let there = standing.filter(|placed| Some(begins(placed)) == nearest);
        there.map(|placed| (placed.number, true)).collect()
    }
}

/// A package with tests, and the program that holds them.
pub(crate) struct Program<'a> {
    pub sdk: Sdk,
    pub flutter: bool,
    /// Its directory in the copy.
    pub directory: PathBuf,
    pub root: &'a Path,
    /// Its test files, by their paths in the project, in the program's order.
    pub files: Vec<String>,
    pub main: PathBuf,
    /// The programs of the mutants that need one of their own.
    pub own: BTreeMap<usize, PathBuf>,
    packages: PathBuf,
    environment: Vec<(&'static str, std::ffi::OsString)>,
    pub work: PathBuf,
}

impl Program<'_> {
    /// The command that runs `program`, one of this one's, with `mutant` also
    /// on in the isolates and processes that the code under test starts.
    pub fn command(&self, program: &Path, mutant: usize) -> Result<std::process::Command, String> {
        let mut command = self.sdk.run(self.flutter, &self.packages, program)?;
        if let Some((_, assets)) = self
            .environment
            .iter()
            .find(|(name, _)| *name == "UNIT_TEST_ASSETS")
        {
            command.arg(crate::dart_compiler::option(
                "--flutter-assets-dir=",
                Path::new(assets),
            ));
        }
        if self.flutter {
            // Its options come before the program.
            command.arg(program);
        }
        command
            .current_dir(&self.directory)
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .env("SUPERCOV_ISOLATES", self.isolates());
        if mutant == 0 {
            command.env_remove(MUTANT_VARIABLE);
        } else {
            command.env(MUTANT_VARIABLE, mutant.to_string());
        }
        Ok(command)
    }

    /// The file that is there once code with a switch ran in an isolate or a
    /// process that the code under test started.
    pub fn isolates(&self) -> PathBuf {
        self.work.join("isolates")
    }

    pub fn log(&self) -> PathBuf {
        self.work.join("dart.log")
    }
}

#[cfg(test)]
impl<'a> Program<'a> {
    /// The program of a package at `root` with these test files, in an SDK
    /// that is not there.
    pub fn of_test(root: &'a Path, flutter: bool, files: Vec<String>) -> Self {
        Self {
            sdk: Sdk {
                dart: root.join("sdk"),
                flutter: flutter.then(|| root.join("flutter")),
            },
            flutter,
            directory: root.to_path_buf(),
            root,
            files,
            main: root.join("main.dill"),
            own: BTreeMap::new(),
            packages: root.join("package_config.json"),
            environment: Vec::new(),
            work: root.to_path_buf(),
        }
    }
}

#[cfg(test)]
impl Results {
    /// Those in the file `results` at `root`.
    pub fn of_test(root: &Path) -> Self {
        Self {
            file: Mutex::new(std::fs::File::create(root.join("results")).unwrap()),
            stop: root.join("stop"),
        }
    }
}

/// What is around every package of the pass.
struct Pass<'a> {
    root: PathBuf,
    /// Where tools are looked for.
    path: Option<std::ffi::OsString>,
    command: &'a [String],
    /// The copy, and where everything besides it is.
    workspace: PathBuf,
    work: PathBuf,
    files: DartFiles,
    results: Results,
}

/// What of `.dart_tool` a copy needs.
const RESOLVED: [&str; 2] = ["package_config.json", "package_graph.json"];

/// What is not copied, wherever it is.
const LEFT: [&str; 8] = [
    ".dart_tool",
    ".fvm",
    ".git",
    ".gradle",
    ".supercov",
    ".symlinks",
    "Pods",
    "node_modules",
];

/// Every file of the project at `root` that its tests may need, by its path
/// there, links included. Directories are made in `workspace` on the way.
fn copied(
    root: &Path,
    workspace: &Path,
    packages: &DartFiles,
    directory: &str,
    files: &mut Vec<String>,
) -> Result<(), String> {
    let made = workspace.join(directory);
    // fault-site: dart-strong.copied.create-dir-all
    fs::create_dir_all(&made).map_err(failed(&made))?;
    let at = root.join(directory);
    // fault-site: dart-strong.copied.read-dir
    let entries = fs::read_dir(&at).map_err(failed(&at))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if directory.is_empty() {
            name.clone()
        } else {
            format!("{directory}/{name}")
        };
        // What a build left can be a hundred times the project.
        let built = name == "build"
            && packages.packages.contains_key(directory)
            && !packages.packages.contains_key(&path);
        if name == ".dart_tool" {
            let resolved = RESOLVED.map(|name| format!("{path}/{name}"));
            files.extend(
                resolved
                    .into_iter()
                    .filter(|file| root.join(file).is_file()),
            );
        }
        if built || LEFT.contains(&name.as_str()) {
            continue;
        }
        // fault-site: dart-strong.copied.file-type
        if fs::file_type(&entry).map_err(failed(&at))?.is_dir() {
            copied(root, workspace, packages, &path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

impl Pass<'_> {
    fn copy(&self) -> Result<(), String> {
        let mut files = Vec::new();
        copied(&self.root, &self.workspace, &self.files, "", &mut files)?;
        crate::threads::parallel_map(&files, |file| {
            let (from, to) = (self.root.join(file), self.workspace.join(file));
            if from.is_symlink() {
                // fault-site: dart-strong.copy.read-link
                let target = fs::read_link(&from).map_err(failed(&from))?;
                // One that cannot be made is one whose file is missed, if at
                // all, by a test that then fails without a mutant.
                let _ = crate::workspace::create_link(&target, &to, from.is_dir());
                return Ok(());
            }
            // One of `.dart_tool` is not made yet.
            let folder = to.parent().expect("it is in the copy");
            // fault-site: dart-strong.copy.create-dir-all
            fs::create_dir_all(folder).map_err(failed(folder))?;
            // fault-site: dart-strong.copy.copy
            fs::copy(&from, &to).map(drop).map_err(failed(&from))
        })
        .into_iter()
        .collect()
    }

    /// The configuration that says where the packages are that the one at
    /// `package` depends on, with those of the project taken from the copy.
    fn packages(&self, package: &str) -> Result<Value, String> {
        let name = ".dart_tool/package_config.json";
        let copy = self.workspace.join(package);
        let find = || {
            let checkout = self.root.join(package);
            let above = checkout.ancestors().map(|at| at.join(name));
            let above = above.collect::<Vec<_>>();
            let made = [copy.join(name)];
            above.into_iter().chain(made).find(|file| file.is_file())
        };
        let found = match find() {
            Some(found) => found,
            None => {
                // The run's own command resolved them in its copy.
                let flutter = self.files.packages[package].flutter;
                let program = if flutter { "flutter" } else { "dart" };
                let mut get = std::process::Command::new(program);
                get.args(["pub", "get"]).current_dir(&copy);
                get.envs(self.path.iter().map(|path| ("PATH", path)));
                let got = crate::child_signal_guard::output(&mut get);
                let got = got.map_err(|error| format!("{program} pub get: {error}"))?;
                find().ok_or_else(|| {
                    let said = String::from_utf8_lossy(&got.stderr).trim().to_owned();
                    format!("{program} pub get did not resolve the packages: {said}")
                })?
            }
        };
        // fault-site: dart-strong.packages.read
        let text = fs::read(&found).map_err(failed(&found))?;
        let mut packages =
            serde_json::from_slice::<Value>(&text).map_err(|error| failed(&found)(error.into()))?;
        let from = found.parent().expect("it is in a directory");
        let known = packages["packages"].as_array_mut();
        known.into_iter().flatten().for_each(|package| {
            let said = package["rootUri"].as_str().unwrap_or_default().to_owned();
            // A path of its own has no scheme, and is written as in a URI.
            let path = path_of(&said).or_else(|| path_of(&format!("file://{said}")));
            let path = from.join(path.unwrap_or_default());
            let path = crate::source_discovery::lexical_normalize(&path);
            let inside = path.strip_prefix(&self.root);
            let path = inside.map_or(path.clone(), |inside| self.workspace.join(inside));
            package["rootUri"] = format!("{}/", file_url(&path).trim_end_matches('/')).into();
        });
        Ok(packages)
    }

    /// The assets `flutter test` built for the package, if it has any.
    fn assets(&self, package: &str) -> Option<PathBuf> {
        let ours = self.workspace.join(package).join("build/unit_test_assets");
        let nothing = DartFiles::default();
        let mut files = Vec::new();
        let built = built_assets(&self.root, package);
        let taken = built.is_some_and(|built| {
            copied(&built, &ours, &nothing, "", &mut files).is_ok()
                && files.iter().all(|file| {
                    // fault-site: dart-strong.assets
                    fs::copy(built.join(file), ours.join(file)).is_ok()
                })
        });
        taken.then_some(ours)
    }

    /// The path in the project of a file as the compiler named it.
    fn local(&self, packages: &Value, file: &str) -> Option<String> {
        let path = if let Some(rest) = file.strip_prefix("package:") {
            let (name, rest) = rest.split_once('/').unwrap_or((rest, ""));
            let mut known = packages["packages"].as_array().into_iter().flatten();
            let package = known.find(|package| package["name"] == name);
            package.and_then(|package| {
                let uri = package["packageUri"].as_str().unwrap_or("lib/");
                let root = package["rootUri"].as_str().and_then(path_of);
                root.map(|root| root.join(uri).join(rest))
            })
        } else {
            Some(path_of(file).unwrap_or_else(|| self.workspace.join(file)))
        };
        path.and_then(|path| {
            let path = crate::source_discovery::lexical_normalize(&path);
            let local = path.strip_prefix(&self.workspace).ok();
            local.map(|local| local.to_string_lossy().replace('\\', "/"))
        })
    }
}

/// The assets that `flutter test` built last for the package at `package`: in one
/// of the copies its runs were in, or else in the project.
fn built_assets(root: &Path, package: &str) -> Option<PathBuf> {
    let copies = (1..=COPIES).filter_map(|copy| crate::workspace::copy_path(root, copy).ok());
    let built = |place: PathBuf| {
        let assets = place.join(package).join("build/unit_test_assets");
        // fault-site: dart-strong.built-assets
        let time = fs::metadata(&assets).and_then(|said| said.modified());
        time.ok().map(|time| (time, assets))
    };
    let last = copies.filter_map(built).max();
    last.or_else(|| built(root.to_path_buf()))
        .map(|(_, assets)| assets)
}

/// The source of the program that holds `files`, each with the file that wraps
/// the tests of its folder, if there is one. `hybrid` says whether the tests
/// can ask for servers.
fn main_of(
    runtime: &Path,
    (flutter, hybrid): (bool, bool),
    files: &[(PathBuf, Option<PathBuf>)],
) -> String {
    let import =
        |path: &Path, name: &str| format!("import {} as {name};\n", dart_string(&file_url(path)));
    let mut text = String::from("// @dart=3.0\n");
    text += &import(&runtime.join("runner.dart"), "r");
    if flutter {
        text += &import(&runtime.join("engines.dart"), "e");
    }
    let mut first = "";
    if hybrid {
        text += &import(&runtime.join("hybrid.dart"), "h");
        first = "  r.channel = h.channel;\n";
    }
    let mut listed = String::new();
    let files = files.iter().enumerate();
    files.for_each(|(number, (file, wrap))| {
        text += &import(file, &format!("t{number}"));
        let path = dart_string(&file.to_string_lossy());
        listed += &format!("  r.TestFile({path}, () => t{number}.main");
        if let Some(wrap) = wrap {
            text += &import(wrap, &format!("c{number}"));
            listed += &format!(", c{number}.testExecutable");
        }
        listed += "),\n";
    });
    text += &format!("\nList<r.TestFile> files() {{\n{first}  return [\n{listed}  ];\n}}\n\n");
    text += if flutter {
        "@pragma('vm:entry-point')\nvoid child() => e.child(files());\n\nvoid main() => e.run(files());\n"
    } else {
        "void main() => r.run(files);\n"
    };
    text
}

/// In how many copies of the project Flutter's assets are looked for: runs side
/// by side have one each.
const COPIES: usize = 16;

/// How often the compiler is asked before the pass gives up on a program.
const ROUNDS: usize = 16;

impl<'a> Pass<'a> {
    /// Compiles the program of the package at `package`, which holds `tests`,
    /// moving each mutant it cannot be built with, and one more program for
    /// each of `numbers` that needs its own.
    fn build(
        &'a self,
        mutated: &mut Mutated,
        package: &str,
        tests: Vec<String>,
        numbers: &BTreeSet<usize>,
    ) -> Result<Program<'a>, String> {
        let work = self
            .work
            .join(format!("program-{}", package.replace('/', "-")));
        // fault-site: dart-strong.build.create-dir-all
        fs::create_dir_all(&work).map_err(failed(&work))?;
        let configuration = self.packages(package)?;
        let packages = work.join("package_config.json");
        // fault-site: dart-strong.build.write-packages
        fs::write(&packages, configuration.to_string()).map_err(failed(&packages))?;
        let sdk = Sdk::find(&configuration, self.path.as_deref())?;
        let pubspec = &self.files.packages[package];
        let flutter = pubspec.flutter && sdk.flutter.is_some();
        let mut environment = Vec::new();
        if flutter {
            environment.push(("APP_NAME", pubspec.name.clone().into()));
            if let Some(assets) = self.assets(package) {
                environment.push(("UNIT_TEST_ASSETS", assets.into()));
            }
            let fonts = work.join("fonts.conf");
            let at = sdk.fonts().expect("it is of Flutter");
            let text = format!(
                "<fontconfig>\n  <dir>{}</dir>\n  <cachedir>/var/cache/fontconfig</cachedir>\n</fontconfig>\n",
                at.display()
            );
            // fault-site: dart-strong.build.write-fonts
            fs::write(&fonts, text).map_err(failed(&fonts))?;
            environment.push(("FONTCONFIG_FILE", fonts.into()));
        }
        let wrapped = tests.iter().map(|file| {
            let above = upwards(file).skip(1);
            let within = above.take_while(|at| at.len() >= package.len());
            let mut wraps =
                within.map(|at| self.workspace.join(at).join("flutter_test_config.dart"));
            let wrap = wraps.find(|wrap| flutter && wrap.is_file());
            (self.workspace.join(file), wrap)
        });
        let known = configuration["packages"].as_array();
        let has = |name: &str| known.into_iter().flatten().any(|at| at["name"] == name);
        let hybrid = !flutter
            && ["async", "stream_channel", "test_core"]
                .into_iter()
                .all(has);
        let main = work.join("main.dart");
        let text = main_of(
            &self.work.join("runtime"),
            (flutter, hybrid),
            &wrapped.collect::<Vec<_>>(),
        );
        // fault-site: dart-strong.build.write-main
        fs::write(&main, text).map_err(failed(&main))?;
        let entry = file_url(&main);
        let log = work.join("compiler.log");
        let output = work.join("output.dill");
        let mut compiler =
            Compiler::start(&sdk, flutter, &packages, &output, &self.workspace, log)?;
        let uri = |file: &str| file_url(&self.workspace.join(file));
        let mut program = Program {
            sdk,
            flutter,
            directory: self.workspace.join(package),
            root: &self.workspace,
            files: tests,
            main: work.join("main.dill"),
            own: BTreeMap::new(),
            packages,
            environment,
            work,
        };
        let mut changed = Vec::new();
        let mut round = 0;
        loop {
            round += 1;
            let compiled = compiler.compile(&entry, &changed)?;
            if compiled.problems.is_empty() {
                // fault-site: dart-strong.build.copy
                fs::copy(&compiled.program, &program.main).map_err(failed(&program.main))?;
                break;
            }
            let first = compiled.problems[0].clone();
            let problems = compiled.problems.into_iter().filter_map(|problem| {
                let file = self.local(&configuration, &problem.file);
                file.map(|file| (file, problem))
            });
            let touched = mutated.settle(&problems.collect::<Vec<_>>());
            if touched.is_empty() || round == ROUNDS {
                return Err(format!(
                    "the tests do not compile as one program: {}:{}: {}",
                    first.file, first.line, first.message
                ));
            }
            let mut files = touched.iter();
            files.try_for_each(|file| mutated.write(&self.workspace, file, None))?;
            changed = touched.iter().map(|file| uri(file)).collect();
        }
        let mut last = None::<String>;
        let own = |number: &&usize| mutated.standing[*number].place == Place::Own;
        let own = numbers.iter().filter(own).collect::<Vec<_>>();
        for number in own {
            let file = mutated.standing[number].file.clone();
            if let Some(last) = last.take_if(|last| *last != file) {
                mutated.write(&self.workspace, &last, None)?;
                changed = vec![uri(&last)];
            } else {
                changed = Vec::new();
            }
            changed.push(uri(&file));
            let texts = mutated.placed(*number).mutant.texts.len();
            let mut text = 0;
            loop {
                let standing = mutated.standing.get_mut(number).expect("it was read");
                standing.text = text;
                mutated.write(&self.workspace, &file, Some(*number))?;
                last = Some(file.clone());
                let compiled = compiler.compile(&entry, &changed)?;
                let standing = mutated.standing.get_mut(number).expect("it was read");
                let Some(problem) = compiled.problems.first() else {
                    let own = program.work.join(format!("own-{number}.dill"));
                    // fault-site: dart-strong.build.copy-own
                    fs::copy(&compiled.program, &own).map_err(failed(&own))?;
                    program.own.insert(*number, own);
                    break;
                };
                standing.refused = Some(problem.message.clone());
                text += 1;
                if text == texts {
                    standing.place = Place::Nowhere;
                    break;
                }
            }
        }
        if let Some(last) = last {
            mutated.write(&self.workspace, &last, None)?;
        }
        Ok(program)
    }

    /// Finds the planned mutants again in their files, and writes them into
    /// the copy. One whose file is not as it was is an `error`.
    fn mutate(&self, planned: &[&PlanMutant]) -> Result<Mutated, String> {
        let mut wanted = BTreeMap::<&str, Vec<usize>>::new();
        let places = planned.iter().enumerate();
        places.for_each(|(place, mutant)| wanted.entry(&mutant.file).or_default().push(place));
        let runtime = self.work.join("runtime");
        // fault-site: dart-strong.mutate.create-dir-all
        fs::create_dir_all(&runtime).map_err(failed(&runtime))?;
        for (name, text) in RUNTIME {
            let place = runtime.join(name);
            // fault-site: dart-strong.mutate.write-runtime
            fs::write(&place, text).map_err(failed(&place))?;
        }
        let mut mutated = Mutated {
            files: BTreeMap::new(),
            standing: BTreeMap::new(),
            runtime: dart_string(&file_url(&runtime.join("mutants.dart"))),
        };
        let wanted = wanted.into_iter().collect::<Vec<_>>();
        let found = crate::threads::parallel_map(&wanted, |(file, _)| {
            let source = text_of(&self.root.join(file));
            let found = find(&source);
            found.map(|found| (source, found))
        });
        wanted
            .iter()
            .zip(found)
            .for_each(|((file, places), found)| {
                let found = found.and_then(|(source, found)| {
                    let mut places = places.iter();
                    let changed = places.any(|place| planned[*place].index >= found.mutants.len());
                    let why = "its file has changed since it was listed";
                    (!changed).then_some((source, found)).ok_or(why.to_owned())
                });
                let (source, found) = match found {
                    Ok(found) => found,
                    Err(reason) => {
                        let error = verdict("error", Some(reason));
                        let ids = places.iter().map(|place| &planned[*place].id);
                        return ids.for_each(|id| self.results.record(id, &error));
                    }
                };
                let numbers = places.iter().map(|place| place + 1).collect::<Vec<_>>();
                places.iter().for_each(|place| {
                    let index = planned[*place].index;
                    let own = found.mutants[index].own;
                    let standing = Standing {
                        file: (*file).to_owned(),
                        index,
                        place: if own { Place::Own } else { Place::Here },
                        text: 0,
                        refused: None,
                    };
                    mutated.standing.insert(place + 1, standing);
                });
                let file = (*file).to_owned();
                let written = MutatedFile {
                    source,
                    found,
                    numbers,
                    written: Written::default(),
                };
                mutated.files.insert(file, written);
            });
        let files = mutated.files.keys().cloned().collect::<Vec<_>>();
        let mut files = files.iter();
        files.try_for_each(|file| mutated.write(&self.workspace, file, None))?;
        self.import_for_parts(&mutated)?;
        Ok(mutated)
    }

    /// A part has its library's imports: a library that has no mutant itself
    /// is given the runtime's for the parts of it that have.
    fn import_for_parts(&self, mutated: &Mutated) -> Result<(), String> {
        let parts = mutated.files.iter().filter(|(_, file)| file.found.part);
        let parts = parts
            .map(|(file, _)| file.as_str())
            .collect::<BTreeSet<_>>();
        if parts.is_empty() {
            return Ok(());
        }
        let import = format!("import {} as _$s;", mutated.runtime);
        let mut sources = self.files.sources.iter();
        sources.try_for_each(|library| {
            if mutated.files.contains_key(library) {
                return Ok(());
            }
            let text = text_of(&self.root.join(library));
            let directory = library.rsplit_once('/').map_or("", |(outer, _)| outer);
            let read = build_dart_obligations(library, &text, true);
            let mut named = read.map(|read| read.parts).unwrap_or_default().into_iter();
            if named.any(|part| {
                resolve(directory, &part).is_some_and(|part| parts.contains(part.as_str()))
            }) {
                let place = self.workspace.join(library);
                let text = with_import(&text, &import).expect("it was just read");
                // fault-site: dart-strong.import-for-parts
                return fs::write(&place, text).map_err(failed(&place));
            }
            Ok(())
        })
    }
}

/// Runs the plan's undecided mutants, and writes a verdict for each.
pub fn run_strong_dart(pass: &StrongPass, diagnostics: &mut dyn Write) -> Result<i32, String> {
    run_on(pass, std::env::var_os("PATH"), diagnostics)
}

/// [`run_strong_dart`], with the tools on `path`.
fn run_on(
    pass: &StrongPass,
    path: Option<std::ffi::OsString>,
    diagnostics: &mut dyn Write,
) -> Result<i32, String> {
    // A signal that stops Supercov stops every process the pass started.
    let _guard = crate::child_signal_guard::ChildSignalGuard::install();
    let begun = Instant::now();
    let root = crate::workspace::canonicalize_simplified(&pass.root).map_err(failed(&pass.root))?;
    let plan = &pass.strong.plan;
    // fault-site: dart-strong.plan
    let plan = fs::read(plan).map_err(failed(plan))?;
    let mut plan = serde_json::from_slice::<Plan>(&plan).map_err(|error| error.to_string())?;
    narrow(&mut plan, &root);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    let results = &pass.strong.results;
    // fault-site: dart-strong.open-results
    let file = fs::open_with(&options, results).map_err(failed(results))?;
    let results = Results {
        file: Mutex::new(file),
        stop: results.with_file_name(crate::strong_driver::STOPPED_AT),
    };
    let work = pass.strong.results.with_file_name("dart");
    // fault-site: dart-strong.create-work
    let made = fs::create_dir_all(&work);
    let made = made.and_then(|()| crate::workspace::canonicalize_simplified(&work));
    let work = made.map_err(failed(&work))?;
    // Under the name it has, which its tests may look for.
    let name = root.file_name().unwrap_or("project".as_ref());
    let pass = Pass {
        workspace: work.join("workspace").join(name),
        files: crate::dart_project::discover_dart_files(&root, false)?,
        root,
        path,
        command: &pass.command,
        work,
        results,
    };
    let planned = plan
        .mutants
        .iter()
        .filter(|mutant| mutant.decided.is_none());
    let planned = planned.collect::<Vec<_>>();
    let mut mutated = Mutated {
        files: BTreeMap::new(),
        standing: BTreeMap::new(),
        runtime: String::new(),
    };
    if !planned.is_empty() {
        pass.copy()?;
        mutated = pass.mutate(&planned)?;
    }

    // Which packages' tests run each mutant's code.
    let package_of = |file: &str| pass.files.package_of(file).map(str::to_owned);
    let mut packages = BTreeMap::<String, BTreeSet<usize>>::new();
    let mut open = BTreeMap::<usize, Option<Verdict>>::new();
    for number in mutated.standing.keys() {
        let mutant = planned[number - 1];
        let candidates = mutant.candidates.iter();
        let files = candidates.filter_map(|candidate| file_of(&plan.tests, candidate));
        let files = files.chain(mutant.whole_files.iter().map(String::as_str));
        for package in files.filter_map(package_of) {
            packages.entry(package).or_default().insert(*number);
        }
        open.insert(*number, None);
    }
    let mut left =
        packages
            .values()
            .flatten()
            .fold(BTreeMap::<usize, usize>::new(), |mut left, number| {
                *left.entry(*number).or_default() += 1;
                left
            });
    let shared = left.iter().filter(|(_, packages)| **packages > 1);
    let shared = shared.map(|(number, _)| *number).collect();
    let nobody = "no test file that ran its code is in a package of the project";
    let nobody = verdict("error", Some(nobody.into()));
    let alone = mutated.standing.keys();
    for number in alone.filter(|number| !left.contains_key(number)) {
        pass.results.record(&planned[number - 1].id, &nobody);
    }
    let mut counts = crate::dart_judge::Counts::default();
    let mut compiled = std::time::Duration::ZERO;
    for (package, mut numbers) in packages {
        if pass.results.stop.exists() {
            break;
        }
        numbers.retain(|number| open.contains_key(number));
        // The tests of the packages before it caught them all.
        if numbers.is_empty() {
            continue;
        }
        let tests = plan.tests.iter().filter(|test| test.runnable);
        let tests = tests.filter_map(|test| test.file.clone());
        let tests = tests.filter(|file| package_of(file).as_deref() == Some(&package));
        let tests = tests
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let phase = pass
            .results
            .stop
            .with_file_name(crate::strong_driver::PHASE);
        let doing = format!(
            "compiling {} test file(s) with {} mutant(s)",
            tests.len(),
            numbers.len()
        );
        // Only for whoever watches.
        let _ = fs::write(&phase, doing);
        let since = Instant::now();
        let built = pass.build(&mut mutated, &package, tests, &numbers);
        compiled += since.elapsed();
        let _ = fs::remove_file(&phase);
        let verdicts = match built {
            Ok(program) => {
                let refused = |number: &usize| {
                    let standing = &mutated.standing[number];
                    let nowhere = standing.place == Place::Nowhere;
                    nowhere.then(|| standing.refused.clone().unwrap_or_default())
                };
                let refused = numbers.iter().filter_map(|number| {
                    let reason = refused(number);
                    reason.map(|reason| (*number, verdict("unviable", Some(reason))))
                });
                let mut verdicts = refused.collect::<BTreeMap<_, _>>();
                let run = numbers
                    .iter()
                    .filter(|number| !verdicts.contains_key(number));
                let run = run
                    .map(|number| (*number, planned[number - 1]))
                    .collect::<Vec<_>>();
                let judged = crate::dart_judge::judge(&crate::dart_judge::Trial {
                    program: &program,
                    tests: &plan.tests,
                    mutants: &run,
                    shared: &shared,
                    command: pass.command,
                    results: &pass.results,
                });
                counts.add(judged.1);
                verdicts.extend(judged.0);
                verdicts
            }
            Err(reason) => {
                let _ = writeln!(diagnostics, "[supercov] {reason}");
                let broken = verdict("error", Some(reason));
                numbers
                    .iter()
                    .map(|number| (*number, broken.clone()))
                    .collect()
            }
        };
        numbers.iter().for_each(|number| {
            let more = left.get_mut(number).expect("it was counted");
            *more -= 1;
            // Told to stop, the pass does not know.
            let Some(verdict) = verdicts.get(number) else {
                return;
            };
            // It survives where the tests of every package let it, and could
            // not be told where those of one could not tell.
            let caught = matches!(verdict.status.as_str(), "killed" | "timeout" | "unviable");
            let before = open.get_mut(number).expect("it is open");
            let now = match before.take() {
                Some(before) if !caught && before.status == "error" => before,
                Some(before) => Verdict {
                    tests: before.tests + verdict.tests,
                    duration_ms: before.duration_ms + verdict.duration_ms,
                    ..verdict.clone()
                },
                None => verdict.clone(),
            };
            if caught || *more == 0 {
                pass.results.record(&planned[number - 1].id, &now);
                open.remove(number);
            } else {
                *before = Some(now);
            }
        });
    }
    let places = |place: Place| {
        let standing = mutated.standing.values();
        standing.filter(|standing| standing.place == place).count()
    };
    pass.results.line(&json!({
        "summary": true,
        "driver": "dart",
        "durationMs": begun.elapsed().as_millis() as u64,
        "compileMs": compiled.as_millis() as u64,
        "switched": places(Place::Here),
        "bodies": places(Place::Body),
        "soloBuilds": places(Place::Own),
        "unviable": places(Place::Nowhere),
        "counts": counts,
    }));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_assets_are_those_of_the_last_run_also_below_the_repository_s_top() {
        let top = tempfile::tempdir().unwrap();
        let top = crate::workspace::canonicalize_simplified(top.path()).unwrap();
        let root = top.join("packages/app");
        std::fs::create_dir_all(top.join(".git")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(built_assets(&root, ""), None);
        crate::workspace::ensure_container(&root).unwrap();
        let mut places = vec![root.clone()];
        places.extend([2, 1].map(|copy| crate::workspace::copy_path(&root, copy).unwrap()));
        for place in places {
            let assets = place.join("build/unit_test_assets");
            // Windows gives a folder no other time than that of its making.
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::fs::create_dir_all(&assets).unwrap();
            assert_eq!(built_assets(&root, ""), Some(assets));
        }
    }

    #[test]
    fn a_mutant_no_probe_stands_at_is_for_the_tests_that_load_its_file() {
        let root =
            std::env::temp_dir().join(format!("supercov-dart-narrow-{}", std::process::id()));
        for (file, text) in [
            ("pubspec.yaml", "name: a\n"),
            ("lib/a.dart", "const a = 1;\n"),
            ("lib/b.dart", "const b = 1;\n"),
            ("test/a_test.dart", "import 'package:a/a.dart';\n"),
            ("test/b_test.dart", "import 'package:a/b.dart';\n"),
            (
                "test/open_test.dart",
                "main() => Process.run('dart', ['run', 'a']);\n",
            ),
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let test = |name: &str| json!({ "id": name, "name": name, "runnable": true, "file": format!("test/{name}_test.dart") });
        let all = json!([{ "test": 0 }, { "test": 1 }, { "test": 2 }]);
        let mutant = |id: &str, file: &str, candidates: &Value| json!({ "id": id, "file": file, "index": 0, "candidates": candidates });
        let mut plan = serde_json::from_value::<Plan>(json!({
            "tests": [test("a"), test("b"), test("open")],
            "mutants": [
                mutant("a constant", "lib/a.dart", &all),
                mutant("measured", "lib/a.dart", &json!([{ "test": 1 }])),
                mutant("one nobody loads", "lib/c.dart", &all),
                mutant("of no known test", "lib/a.dart", &json!([{ "test": 9 }])),
                json!({
                    "id": "of whole files",
                    "file": "lib/a.dart",
                    "index": 0,
                    "wholeFiles": ["test/a_test.dart", "test/b_test.dart", "test/open_test.dart"],
                }),
            ],
        }))
        .unwrap();
        narrow(&mut plan, &root);
        std::fs::remove_dir_all(root).unwrap();
        let kept = plan.mutants.iter().map(|mutant| {
            let tests = mutant.candidates.iter().map(|candidate| candidate.test);
            tests.collect::<Vec<_>>()
        });
        assert_eq!(
            kept.collect::<Vec<_>>(),
            [vec![0, 2], vec![1], vec![2], vec![9], vec![]]
        );
        let whole = &plan.mutants[4].whole_files;
        assert_eq!(*whole, ["test/a_test.dart", "test/open_test.dart"]);
    }

    /// The mutants of one file, each where it is.
    fn mutated(source: &str) -> Mutated {
        let found = crate::dart_mutants::find(source).unwrap();
        let numbers = (1..=found.mutants.len()).collect::<Vec<_>>();
        let standing = numbers.iter().map(|number| {
            let standing = Standing {
                file: "a.dart".into(),
                index: number - 1,
                place: Place::Here,
                text: 0,
                refused: None,
            };
            (*number, standing)
        });
        let standing = standing.collect();
        let written = write(source, &found, &[], None, "'r'");
        let file = MutatedFile {
            source: source.into(),
            found,
            numbers,
            written,
        };
        let mut mutated = Mutated {
            standing,
            files: BTreeMap::from([("a.dart".into(), file)]),
            runtime: "'r'".into(),
        };
        rewritten(&mut mutated);
        mutated
    }

    fn rewritten(mutated: &mut Mutated) {
        let file = &mutated.files["a.dart"];
        let placed = file.numbers.iter().map(|number| mutated.placed(*number));
        let placed = placed.collect::<Vec<_>>();
        let written = write(&file.source, &file.found, &placed, None, "'r'");
        mutated.files.get_mut("a.dart").unwrap().written = written;
    }

    /// Where each mutant stands after the compiler refused what is at `text`
    /// of the written source.
    fn refused(mutated: &mut Mutated, text: &str) -> Vec<(Place, usize)> {
        let written = &mutated.files["a.dart"].written.text;
        let (before, _) = written.split_once(text).expect(written);
        let problem = Problem {
            file: "a.dart".into(),
            line: before.matches('\n').count() + 1,
            column: before.len() - before.rfind('\n').map_or(0, |at| at + 1) + 1,
            message: "it does not compile".into(),
        };
        mutated.settle(&[("a.dart".into(), problem)]);
        rewritten(mutated);
        let standing = mutated.standing.values();
        standing
            .map(|standing| (standing.place, standing.text))
            .collect()
    }

    #[test]
    fn a_refused_mutant_is_written_another_way_until_none_is_left() {
        let mut mutated = mutated("f(a) {\n  return [a * b];\n}\n");
        assert_eq!(refused(&mut mutated, "a / b"), [(Place::Here, 1)]);
        assert_eq!(refused(&mut mutated, "a ~/ b"), [(Place::Body, 0)]);
        assert_eq!(refused(&mut mutated, "a / b"), [(Place::Body, 1)]);
        assert_eq!(refused(&mut mutated, "a ~/ b"), [(Place::Nowhere, 0)]);
        let why = mutated.standing[&1].refused.as_deref();
        assert_eq!(why, Some("it does not compile"));
    }

    /// The compiler says of the function's name that it can end without a
    /// value, because a loop it ends in no longer is one without an end.
    #[test]
    fn what_a_function_no_longer_proves_is_blamed_on_its_mutants() {
        let source = "int f(\n  int a,\n) {\n  while (true) {\n    if (a > b) return c;\n  }\n}\nint g(int a) {\n  return a + b;\n}\n";
        let mut mutated = mutated(source);
        let of_f = mutated.standing.len() - 2;
        let stand = |moved: &[(Place, usize)], place: Place| {
            assert!(
                moved[..of_f].iter().all(|(at, _)| *at == place),
                "{moved:?}"
            );
            assert!(moved[of_f..].iter().all(|(at, _)| *at == Place::Here));
        };
        stand(&refused(&mut mutated, "f(\n"), Place::Body);
        stand(&refused(&mut mutated, "f(\n"), Place::Own);
    }

    /// A problem the compiler has in the written source, away from every
    /// changed copy: `at` is what is there.
    #[test]
    fn what_no_longer_compiles_is_blamed_on_what_stands_near() {
        // Outside of any function, on those of its line.
        let mut of_a_line = mutated("final a = b > c; final d = !e;\nfinal f = !g;\n");
        let own = Place::Own;
        let moved = [(own, 0), (own, 0), (Place::Here, 0)];
        assert_eq!(refused(&mut of_a_line, "final d"), moved);
        // One with a program of its own is not in this one, and another
        // problem on its line is not of its making.
        assert_eq!(refused(&mut of_a_line, "final d"), moved);
        // On a line of a function with no mutant, on all of the function; and
        // on none of the one before it.
        let source = "f() {\n  return [!a];\n}\ng(b) {\n  b;\n  return [!b];\n}\n";
        let mut of_a_body = mutated(source);
        let moved = [(Place::Here, 0), (Place::Body, 0)];
        assert_eq!(refused(&mut of_a_body, "b;\n"), moved);
        // On a line inside of one function, it is not of the next.
        let mut of_the_first =
            self::mutated("f() {\n  b;\n  return [!a];\n}\ng(b) {\n  return [!b];\n}\n");
        let moved = [(Place::Body, 0), (Place::Here, 0)];
        assert_eq!(refused(&mut of_the_first, "b;\n"), moved);
        // Nor where a mutant stands on the line itself.
        let mut above = self::mutated("final a = !b;\nf() {\n  return [!c];\n}\n");
        let moved = [(Place::Own, 0), (Place::Here, 0)];
        assert_eq!(refused(&mut above, "final a"), moved);
        // One in a program of its own does not stand there.
        let moved = [(Place::Own, 0), (Place::Body, 0)];
        assert_eq!(refused(&mut above, "final a"), moved);
        // Nor of one above it that is followed by others: `(a ?? b)` is the
        // start of what the compiler refuses two lines below.
        let mut of_lines = self::mutated(
            "final a = !b;\nfinal c = (d ?? e)\n    .map(f)\n    .toSet();\nfinal g = !h;\n",
        );
        let moved = refused(&mut of_lines, ".toSet()");
        assert_eq!(moved.first(), Some(&(Place::Here, 0)));
        assert_eq!(moved.last(), Some(&(Place::Here, 0)));
        assert!(
            moved[1..moved.len() - 1].iter().all(|at| *at == (own, 0)),
            "{moved:?}"
        );
        // A file with no mutants says nothing.
        let problem = Problem {
            file: "b.dart".into(),
            line: 1,
            column: 1,
            message: String::new(),
        };
        assert!(of_a_body.settle(&[("b.dart".into(), problem)]).is_empty());
    }

    #[cfg(unix)]
    mod with_a_scripted_sdk {
        use super::*;
        use crate::dart_compiler::tests::{FakeSdk, write};
        use crate::strong_driver::{PHASE, STOPPED_AT, StrongRun};
        use crate::test_directory::TestDirectory;

        /// A project, what its fake tools do, and the plan of a pass on it.
        struct Project {
            at: TestDirectory,
            sdk: FakeSdk,
            says: Value,
            tests: Vec<Value>,
            mutants: Vec<Value>,
        }

        struct Ran {
            result: Result<i32, String>,
            /// Each verdict, as `id status: reason`.
            verdicts: Vec<String>,
            summary: Value,
            diagnostics: String,
        }

        impl Project {
            fn new(flutter: bool, files: &[(&str, &str)]) -> Self {
                let at = tempfile::tempdir().unwrap().keep();
                let at = crate::workspace::canonicalize_simplified(&at).unwrap();
                let made = Self {
                    at: TestDirectory::adopt(at),
                    sdk: FakeSdk::new(flutter),
                    says: json!({}),
                    tests: Vec::new(),
                    mutants: Vec::new(),
                };
                for (file, text) in files {
                    write(&made.root().join(file), text);
                }
                made
            }

            /// One package, `a`, with a library and a test.
            fn small(library: &str) -> Self {
                let packages = r#"{ "packages": [{ "name": "a", "rootUri": "../" }] }"#;
                let mut made = Self::new(
                    false,
                    &[
                        ("pubspec.yaml", "name: a\n"),
                        ("lib/a.dart", library),
                        ("test/a_test.dart", "main() {}\n"),
                        (".dart_tool/package_config.json", packages),
                    ],
                );
                made.test("test/a_test.dart");
                made
            }

            fn root(&self) -> PathBuf {
                self.at.join("project")
            }

            fn test(&mut self, file: &str) {
                self.tests
                    .push(json!({ "id": file, "name": "x", "runnable": true, "file": file }));
            }

            /// Plans the mutant `index` of `file`, reached by these tests.
            fn mutant(&mut self, file: &str, index: usize, tests: &[usize]) {
                let candidates = tests.iter().map(|test| json!({ "test": test }));
                self.mutants.push(json!({
                    "id": format!("{file}#{index}"),
                    "file": file,
                    "index": index,
                    "candidates": candidates.collect::<Vec<_>>(),
                }));
            }

            fn stop(&self) -> PathBuf {
                self.at.join("pass").join(STOPPED_AT)
            }

            fn run(&self) -> Ran {
                self.run_on(Some(self.sdk.path()))
            }

            fn run_on(&self, path: Option<std::ffi::OsString>) -> Ran {
                let pass = self.at.join("pass");
                let (plan, results) = (pass.join("plan.json"), pass.join("results.jsonl"));
                let _ = std::fs::remove_file(&results);
                let _ = std::fs::remove_dir_all(pass.join("dart"));
                write(&self.root().join("fake.json"), &self.says.to_string());
                let planned = json!({ "tests": self.tests, "mutants": self.mutants });
                write(&plan, &planned.to_string());
                let of = StrongPass {
                    root: self.root(),
                    command: vec!["dart".into(), "test".into()],
                    run_id: "r".into(),
                    watchdog_program: None,
                    strong: StrongRun { plan, results },
                };
                let mut diagnostics = Vec::new();
                let result = run_on(&of, path, &mut diagnostics);
                assert!(!pass.join(PHASE).exists());
                let lines = std::fs::read_to_string(&of.strong.results).unwrap_or_default();
                let lines = lines
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap());
                // The last one said of a mutant counts.
                let (mut summary, mut verdicts) = (Value::Null, BTreeMap::new());
                for line in lines {
                    if line["summary"] == true {
                        summary = line;
                        continue;
                    }
                    let why = line["reason"].as_str();
                    let why = why.map_or(String::new(), |why| format!(": {why}"));
                    let (id, status) = (line["id"].as_str(), line["status"].as_str());
                    let id = id.unwrap();
                    verdicts.insert(id.to_owned(), format!("{id} {}{why}", status.unwrap()));
                }
                Ran {
                    result,
                    verdicts: verdicts.into_values().collect(),
                    summary,
                    diagnostics: String::from_utf8(diagnostics).unwrap(),
                }
            }

            /// Where a pass writes, and what is in a file of its copy.
            fn copy(&self, file: &str) -> PathBuf {
                self.at.join("pass/dart/workspace/project").join(file)
            }
        }

        /// Killed and survived mutants, one that compiles nowhere, one that
        /// does by itself, files that are not what they were, and one that no
        /// test of a package reaches.
        #[test]
        fn a_pass_ends_with_a_verdict_for_every_mutant() {
            let library = "f(a) => [a > 1];\nclass A { final int b = 2 * 3; const A(); }\n";
            let mut project = Project::small(library);
            let root = project.root();
            for (file, text) in [
                ("lib/b.dart", "class B { final c = !d; const B(); }\n"),
                ("lib/broken.dart", "f( {\n"),
                ("lib/changed.dart", "f() {}\n"),
                ("lib/whole.dart", "part 'src/part.dart';\nimport broken;\n"),
                ("lib/library.dart", "library l;\npart 'src/part.dart';\n"),
                (
                    "lib/other.dart",
                    "part 'src/none.dart';\npart '../../../x.dart';\n",
                ),
                ("lib/src/part.dart", "part of l;\ng() => [!h];\n"),
                ("lib/build/kept.txt", "a"),
                ("build/left.txt", "b"),
                (".git/config", ""),
            ] {
                write(&root.join(file), text);
            }
            std::fs::create_dir_all(root.join("empty")).unwrap();
            std::os::unix::fs::symlink("lib/a.dart", root.join("link.dart")).unwrap();
            // In the order they are written: `>`, `1`, `*`, `2`, `3`.
            for index in 0..5 {
                project.mutant("lib/a.dart", index, &[0, 99]);
            }
            project.mutant("lib/b.dart", 0, &[0]);
            project.mutant("lib/broken.dart", 0, &[0]);
            project.mutant("lib/changed.dart", 0, &[0]);
            project.mutant("lib/src/part.dart", 0, &[0]);
            project.mutant("lib/src/part.dart", 1, &[0]);
            project.mutants[9]["index"] = 0.into();
            project.mutants[9]["id"] = "unreached".into();
            project.mutants[9]["candidates"] = json!([]);
            let mut decided = project.mutants[0].clone();
            decided["decided"] = "killed".into();
            project.mutants.push(decided);
            // `>=` is refused wherever it stands, and `2 / 3` for a division
            // that gives a whole number.
            let of_a = |text: &str| json!(["package:a/a.dart", "lib/a.dart", text]);
            project.says = json!({
                "refuses": [of_a("a >= 1"), of_a("2 / 3"), ["lib/b.dart", "lib/b.dart", "(d)"]],
                "caught": [2, 9],
            });
            let ran = project.run();
            assert_eq!(ran.result, Ok(0), "{}", ran.diagnostics);
            let gone = "its file has changed since it was listed";
            assert_eq!(
                ran.verdicts[..5],
                [
                    "lib/a.dart#0 unviable: no 'a >= 1'",
                    "lib/a.dart#1 killed: no",
                    "lib/a.dart#2 survived",
                    "lib/a.dart#3 survived",
                    "lib/a.dart#4 survived",
                ]
            );
            assert_eq!(ran.verdicts[5], "lib/b.dart#0 unviable: no '(d)'");
            assert!(ran.verdicts[6].starts_with("lib/broken.dart#0 error: "));
            assert_eq!(ran.verdicts[7], format!("lib/changed.dart#0 error: {gone}"));
            assert_eq!(ran.verdicts[8], "lib/src/part.dart#0 killed: no");
            let nobody =
                "unreached error: no test file that ran its code is in a package of the project";
            assert_eq!(ran.verdicts[9..], [nobody]);
            assert_eq!(ran.summary["unviable"], 2);
            assert_eq!(ran.summary["soloBuilds"], 3);
            // What the copy has of the project.
            let has = |file: &str| project.copy(file).exists();
            assert!(has("lib/build/kept.txt") && has("empty") && has("link.dart"));
            assert!(!has("build/left.txt") && !has(".git"));
            // The library of a part with mutants has the import they need.
            let text = |file: &str| std::fs::read_to_string(project.copy(file)).unwrap();
            assert!(text("lib/library.dart").contains("mutants.dart' as _$s;"));
            assert_eq!(
                text("lib/other.dart"),
                std::fs::read_to_string(root.join("lib/other.dart")).unwrap()
            );
        }

        /// A mutant that the tests of several packages reach is judged by all
        /// of them, until one catches it.
        #[test]
        fn the_packages_of_a_repository_judge_together() {
            let packages = |name: &str| {
                format!(r#"{{ "packages": [{{ "name": "{name}", "rootUri": "../" }}] }}"#)
            };
            let mut project = Project::new(
                false,
                &[
                    ("packages/a/pubspec.yaml", "name: a\n"),
                    ("packages/a/lib/a.dart", "f(a, b) => [!a, !b];\n"),
                    ("packages/a/test/a_test.dart", "main() {}\n"),
                    ("packages/a/.dart_tool/package_config.json", &packages("a")),
                    ("packages/b/pubspec.yaml", "name: b\n"),
                    ("packages/b/test/b_test.dart", "main() {}\n"),
                    ("packages/b/.dart_tool/package_config.json", &packages("b")),
                    ("tools/c_test.dart", "main() {}\n"),
                ],
            );
            for file in [
                "packages/a/test/a_test.dart",
                "packages/b/test/b_test.dart",
                "tools/c_test.dart",
            ] {
                project.test(file);
            }
            let library = "packages/a/lib/a.dart";
            project.mutant(library, 0, &[0, 1, 2]);
            project.mutant(library, 1, &[0, 1]);
            project.says = json!({ "caught": [2] });
            let ran = project.run();
            let named = |of: [&str; 2]| [0, 1].map(|at| format!("{library}#{at} {}", of[at]));
            assert_eq!(ran.verdicts, named(["survived", "killed: no"]));
            // Caught by the first, neither is compiled for the second.
            project.says = json!({ "caught": [1, 2] });
            let ran = project.run();
            assert_eq!(ran.verdicts, named(["killed: no", "killed: no"]));
            let compiled = |package: &str| {
                let program = format!("pass/dart/program-packages-{package}");
                project.at.join(program).exists()
            };
            assert!(compiled("a") && !compiled("b"));
            // One package that does not compile leaves what the other says.
            let broken = |package: &str| {
                let file = format!("packages/{package}/test/{package}_test.dart");
                format!("the tests do not compile as one program: {file}:1: no 'main'")
            };
            let refuses = |package: &str| {
                let file = format!("packages/{package}/test/{package}_test.dart");
                json!([[file, file, "main"]])
            };
            // It fails for both, as the compiler looks at the same files.
            project.says = json!({ "refuses": refuses("a") });
            let ran = project.run();
            let error = format!("error: {}", broken("a"));
            assert_eq!(ran.verdicts, named([&error, &error]));
            assert!(ran.diagnostics.contains(&broken("a")));
            // The packages of the first cannot be found out.
            project.says = json!({ "caught": [2] });
            std::fs::remove_dir_all(project.root().join("packages/a/.dart_tool")).unwrap();
            let ran = project.run();
            let error = "error: dart pub get did not resolve the packages: no network";
            assert_eq!(ran.verdicts, named([error, "killed: no"]));
        }

        /// The packages of a project that never resolved them are asked for in
        /// the copy.
        #[test]
        fn packages_are_resolved_where_nobody_did() {
            let mut project = Project::small("f(a) => [!a];\n");
            project.mutant("lib/a.dart", 0, &[0]);
            let resolved = project.root().join(".dart_tool/package_config.json");
            std::fs::rename(&resolved, project.root().join("get.json")).unwrap();
            assert_eq!(project.run().verdicts, ["lib/a.dart#0 survived"]);
            // Those of a Flutter package by its own tool.
            let pubspec = "name: a\ndependencies:\n  flutter:\n    sdk: flutter\n";
            write(&project.root().join("pubspec.yaml"), pubspec);
            project.sdk = FakeSdk::new(true);
            assert_eq!(project.run().verdicts, ["lib/a.dart#0 survived"]);
            let get = project.root().join("get.json");
            let text = std::fs::read_to_string(&get).unwrap();
            std::fs::remove_file(&get).unwrap();
            let failed = project.run();
            assert!(
                failed.verdicts[0].contains("flutter pub get did not resolve"),
                "{:?}",
                failed.verdicts
            );
            write(&get, &text);
            write(&project.root().join("pubspec.yaml"), "name: a\n");
            project.sdk = FakeSdk::new(false);
            let failed = crate::fault::during("spawn#child-signal-guard.output", || project.run());
            assert!(failed.verdicts[0].starts_with("lib/a.dart#0 error: dart pub get: "));
            write(&resolved, "no json");
            let failed = project.run();
            assert!(
                failed.verdicts[0].contains("package_config.json: "),
                "{:?}",
                failed.verdicts
            );
            write(&resolved, "{}");
            let failed = project.run_on(None);
            assert!(
                failed.verdicts[0].contains("no Dart SDK was found"),
                "{:?}",
                failed.verdicts
            );
        }

        /// What a build left is not copied. A package of that name is.
        #[test]
        fn a_package_named_build_is_copied_and_a_build_is_not() {
            let mut project = Project::small("f(a) => [!a];\n");
            project.mutant("lib/a.dart", 0, &[0]);
            write(&project.root().join("build/lib/b.dart"), "b() {}\n");
            assert_eq!(project.run().verdicts, ["lib/a.dart#0 survived"]);
            assert!(!project.copy("build/lib/b.dart").exists());
            write(&project.root().join("build/pubspec.yaml"), "name: build\n");
            assert_eq!(project.run().verdicts, ["lib/a.dart#0 survived"]);
            assert!(project.copy("build/lib/b.dart").exists());
        }

        /// Flutter's tests run in its engines, with the project's assets where
        /// it has built some, and each in what its folder wraps it.
        #[test]
        fn a_package_of_flutter_runs_in_its_engines() {
            let packages = r#"{ "packages": [{ "name": "a", "rootUri": "../" }] }"#;
            let pubspec = "name: a\ndependencies:\n  flutter:\n    sdk: flutter\n";
            let files = [
                ("pubspec.yaml", pubspec),
                ("lib/a.dart", "f(a) => [!a];\n"),
                ("test/a_test.dart", "main() {}\n"),
                ("test/in/b_test.dart", "main() {}\n"),
                ("test/in/flutter_test_config.dart", "testExecutable() {}\n"),
                (".dart_tool/package_config.json", packages),
            ];
            let planned = |flutter: bool| {
                let mut project = Project::new(flutter, &files);
                project.test("test/a_test.dart");
                project.test("test/in/b_test.dart");
                project.mutant("lib/a.dart", 0, &[0, 1]);
                project
            };
            let survived = ["lib/a.dart#0 survived"];
            let project = planned(true);
            let main = || {
                let main = project.at.join("pass/dart/program-/main.dart");
                std::fs::read_to_string(main).unwrap()
            };
            assert_eq!(project.run().verdicts, survived);
            assert!(main().contains("c1.testExecutable") && !main().contains("c0."));
            let ours = project.copy("build/unit_test_assets/a/b.txt");
            assert!(!ours.exists());
            write(&project.root().join("build/unit_test_assets/a/b.txt"), "b");
            for fault in [
                "fs.copy#dart-strong.assets",
                "fs.create_dir_all#dart-strong.copied.create-dir-all@5",
            ] {
                let ran = crate::fault::during(fault, || project.run());
                assert_eq!(ran.verdicts, survived, "{fault}");
                assert!(!ours.exists(), "{fault}");
            }
            assert_eq!(project.run().verdicts, survived);
            assert!(ours.exists());
            let fault = "fs.write#dart-strong.build.write-fonts";
            let failed = crate::fault::during(fault, || project.run());
            assert!(
                failed.verdicts[0].contains("fonts.conf: "),
                "{:?}",
                failed.verdicts
            );
            // A Dart that is of no Flutter runs them as Dart's.
            assert_eq!(planned(false).run().verdicts, survived);
        }

        /// Tests can ask for servers where the packages that start them are.
        #[test]
        fn a_program_has_servers_where_the_project_can_start_them() {
            for (names, has) in [
                (vec!["a", "async", "stream_channel", "test_core"], true),
                (vec!["a", "async"], false),
            ] {
                let mut project = Project::small("f(a) => [!a];\n");
                project.mutant("lib/a.dart", 0, &[0]);
                let packages = names
                    .iter()
                    .map(|name| json!({ "name": name, "rootUri": "../" }));
                let packages = json!({ "packages": packages.collect::<Vec<_>>() });
                let file = project.root().join(".dart_tool/package_config.json");
                write(&file, &packages.to_string());
                assert_eq!(project.run().verdicts, ["lib/a.dart#0 survived"]);
                let main = project.at.join("pass/dart/program-/main.dart");
                let main = std::fs::read_to_string(main).unwrap();
                assert_eq!(main.contains("hybrid.dart"), has);
            }
        }

        /// The compiler is asked only so often: a program it refuses each time
        /// for another mutant is given up.
        #[test]
        fn a_program_that_is_refused_again_and_again_is_given_up() {
            let lines = "  a > b;\n".repeat(ROUNDS);
            let mut project = Project::small(&format!("f(a, b) {{\n{lines}}}\n"));
            for index in 0..ROUNDS {
                project.mutant("lib/a.dart", index, &[0]);
            }
            project.says = json!({ "refuses": [["lib/a.dart", "lib/a.dart", "a >= b"]] });
            let ran = project.run();
            assert_eq!(ran.verdicts.len(), ROUNDS);
            let why = "the tests do not compile as one program: lib/a.dart:";
            assert!(
                ran.verdicts.iter().all(|verdict| verdict.contains(why)),
                "{:?}",
                ran.verdicts
            );
            // The compiler may also end, whenever it is asked.
            for time in [1, 2] {
                project.says["ends"] = time.into();
                let ran = project.run();
                assert!(ran.verdicts[0].contains("ended before it answered: no memory"));
            }
        }

        /// Each step that fails says at which file.
        #[test]
        fn a_step_that_fails_says_where() {
            // Two files with a mutant that needs a program of its own, so each
            // is written again after it.
            let class = "class A { final a = !b; const A(); }\n";
            let mut project = Project::small(class);
            write(&project.root().join("lib/b.dart"), class);
            write(&project.root().join("lib/l.dart"), "part 'p.dart';\n");
            write(
                &project.root().join("lib/p.dart"),
                "part of 'l.dart';\nf(a) => [!a];\n",
            );
            std::os::unix::fs::symlink("lib", project.root().join("linked")).unwrap();
            for file in ["lib/a.dart", "lib/b.dart", "lib/p.dart"] {
                project.mutant(file, 0, &[0]);
            }
            assert_eq!(project.run().verdicts.len(), 3);
            for fault in [
                "fs.read#dart-strong.plan",
                "fs.open_with#dart-strong.open-results",
                "fs.create_dir_all#dart-strong.create-work",
                "fs.read_dir#dart-project.walk.read-dir",
                "fs.create_dir_all#dart-strong.copied.create-dir-all",
                "fs.read_dir#dart-strong.copied.read-dir",
                "fs.read_dir#dart-strong.copied.read-dir@2",
                "fs.file_type#dart-strong.copied.file-type",
                "fs.read_link#dart-strong.copy.read-link",
                "fs.create_dir_all#dart-strong.copy.create-dir-all",
                "fs.copy#dart-strong.copy.copy",
                "fs.create_dir_all#dart-strong.mutate.create-dir-all",
                "fs.write#dart-strong.mutate.write-runtime",
                "fs.write#dart-strong.write-mutants",
                "fs.write#dart-strong.import-for-parts",
            ] {
                let ran = crate::fault::during(fault, || project.run());
                assert!(ran.result.is_err(), "{fault}: {:?}", ran.verdicts);
            }
            // `write-mutants` after the first three: a program of a's mutant,
            // then a as it was, b's, and b as it was.
            for fault in [
                "fs.create_dir_all#dart-strong.build.create-dir-all",
                "fs.read#dart-strong.packages.read",
                "fs.write#dart-strong.build.write-packages",
                "fs.write#dart-strong.build.write-main",
                "fs.open_with#dart-compiler.create-log",
                "fs.copy#dart-strong.build.copy",
                "fs.copy#dart-strong.build.copy-own",
                "fs.write#dart-strong.write-mutants@4",
                "fs.write#dart-strong.write-mutants@5",
                "fs.write#dart-strong.write-mutants@6",
                "fs.write#dart-strong.write-mutants@7",
            ] {
                let ran = crate::fault::during(fault, || project.run());
                assert_eq!(ran.result, Ok(0), "{fault}");
                let failed = ran
                    .verdicts
                    .iter()
                    .all(|verdict| verdict.contains(" error: "));
                assert!(
                    failed && ran.verdicts.len() == 3,
                    "{fault}: {:?}",
                    ran.verdicts
                );
            }
            // One that is refused is written another way, or not.
            project.says = json!({ "refuses": [["lib/p.dart", "lib/p.dart", "((a))"]] });
            let fault = "fs.write#dart-strong.write-mutants@4";
            let ran = crate::fault::during(fault, || project.run());
            assert!(ran.verdicts[0].contains(" error: "), "{:?}", ran.verdicts);
            // The compiler ends as it compiles a program for one mutant.
            project.says = json!({ "ends": 2 });
            assert!(project.run().verdicts[0].contains("ended before it answered"));
        }

        #[test]
        fn a_pass_without_a_project_or_a_plan_says_so() {
            let mut project = Project::small("f(a) => [!a];\n");
            // Nothing to run.
            let ran = project.run();
            assert_eq!((ran.result, ran.verdicts.len()), (Ok(0), 0));
            assert!(!project.copy("").exists());
            project.mutants.push(json!("no mutant"));
            assert!(project.run().result.is_err());
            std::fs::remove_dir_all(project.root()).unwrap();
            let pass = StrongPass {
                root: project.root(),
                command: Vec::new(),
                run_id: String::new(),
                watchdog_program: None,
                strong: StrongRun {
                    plan: project.at.join("plan"),
                    results: project.at.join("results"),
                },
            };
            assert!(run_strong_dart(&pass, &mut Vec::new()).is_err());
        }

        /// A pass that is told to stop says nothing of what it had not judged.
        #[test]
        fn a_pass_that_is_stopped_leaves_the_rest_open() {
            let mut project = Project::small("f(a) => [!a];\n");
            project.mutant("lib/a.dart", 0, &[0]);
            project.says = json!({ "stop": project.stop() });
            assert!(project.run().verdicts.is_empty());
            // It is there from the start now.
            assert!(project.stop().exists());
            let ran = project.run();
            assert_eq!((ran.result, ran.verdicts.len()), (Ok(0), 0));
        }

        /// The path in the project of what the compiler names.
        #[test]
        fn a_file_the_compiler_names_is_found_in_the_project() {
            let root = PathBuf::from("/p");
            let pass = Pass {
                path: None,
                command: &[],
                workspace: "/w".into(),
                work: "/k".into(),
                files: DartFiles::default(),
                results: Results::of_test(&TestDirectory::adopt(
                    tempfile::tempdir().unwrap().keep(),
                )),
                root,
            };
            let packages = json!({ "packages": [
                { "name": "a", "rootUri": "file:///w/a/", "packageUri": "src/" },
                { "name": "b", "rootUri": "file:///w/b/" },
                { "name": "far", "rootUri": "file:///far/" },
                { "name": "odd" },
            ]});
            for (file, local) in [
                ("package:a/x.dart", Some("a/src/x.dart")),
                ("package:b/x.dart", Some("b/lib/x.dart")),
                ("package:far/x.dart", None),
                ("package:odd/x.dart", None),
                ("package:none/x.dart", None),
                ("package:none", None),
                ("file:///w/c.dart", Some("c.dart")),
                ("../w/d/../e.dart", Some("e.dart")),
                ("../f.dart", None),
            ] {
                assert_eq!(pass.local(&packages, file).as_deref(), local, "{file}");
            }
            assert_eq!(pass.local(&json!({}), "package:a/x.dart"), None);
        }
    }
}
