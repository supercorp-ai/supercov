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

const RUNTIME: [(&str, &str); 4] = [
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
    for mutant in mutants.iter_mut().filter(|mutant| mutant.decided.is_none()) {
        let of = |candidate: &PlanCandidate| tests.get(candidate.test)?.file.as_deref();
        let candidates = mutant.candidates.iter().filter_map(of);
        let whole = mutant.whole_files.iter().map(String::as_str);
        if !all.is_subset(&candidates.chain(whole).collect()) {
            continue;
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
    }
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
        for (file, problem) in problems {
            let Some(mutated) = self.files.get(file) else {
                continue;
            };
            let offset = mutated.written.offset(problem.line, problem.column);
            let blamed = match mutated.written.mutant_at(offset) {
                Some(number) => vec![(number, false)],
                None => self.around(mutated, mutated.written.source_line(offset)),
            };
            for (number, alone) in blamed {
                let entry = moved.entry(number);
                let moved = entry.or_insert_with(|| (alone, problem.message.clone()));
                moved.0 |= alone;
            }
        }
        let mut touched = BTreeSet::new();
        for (number, (alone, message)) in moved {
            let texts = self.placed(number).mutant.texts.len();
            let body = self.placed(number).mutant.body.is_some();
            let standing = self.standing.get_mut(&number).expect("it has a number");
            if !alone && standing.text + 1 < texts && standing.place != Place::Nowhere {
                standing.text += 1;
            } else {
                standing.place = match standing.place {
                    Place::Here | Place::Body if alone => Place::Own,
                    Place::Here if body => Place::Body,
                    Place::Here => Place::Own,
                    Place::Body | Place::Own | Place::Nowhere => Place::Nowhere,
                };
                standing.text = 0;
            }
            standing.refused = Some(message);
            touched.insert(standing.file.clone());
        }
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
        let stands = |placed: &&Placed| {
            placed.place != Place::Nowhere && line_of(placed.mutant.range.0) == line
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
        let there = placed.iter().filter(stands);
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
            command.env_remove("SUPERCOV_MUTANT");
        } else {
            command.env("SUPERCOV_MUTANT", mutant.to_string());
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
            if let Some(tools) = to.parent() {
                // fault-site: dart-strong.copy.create-dir-all
                fs::create_dir_all(tools).map_err(failed(tools))?;
            }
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
                // fault-site: dart-strong.packages.get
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
        for package in packages["packages"].as_array_mut().into_iter().flatten() {
            let said = package["rootUri"].as_str().unwrap_or_default().to_owned();
            // A path of its own has no scheme, and is written as in a URI.
            let path = path_of(&said).or_else(|| path_of(&format!("file://{said}")));
            let path = from.join(path.unwrap_or_default());
            let path = crate::source_discovery::lexical_normalize(&path);
            let inside = path.strip_prefix(&self.root);
            let path = inside.map_or(path.clone(), |inside| self.workspace.join(inside));
            package["rootUri"] = format!("{}/", file_url(&path).trim_end_matches('/')).into();
        }
        Ok(packages)
    }

    /// The assets `flutter test` built for the package, if it has any.
    fn assets(&self, package: &str) -> Option<PathBuf> {
        let built = built_assets(&self.root, package)?;
        let ours = self.workspace.join(package).join("build/unit_test_assets");
        let nothing = DartFiles::default();
        let mut files = Vec::new();
        copied(&built, &ours, &nothing, "", &mut files).ok()?;
        for file in files {
            fs::copy(built.join(&file), ours.join(&file)).ok()?;
        }
        Some(ours)
    }

    /// The path in the project of a file as the compiler named it.
    fn local(&self, packages: &Value, file: &str) -> Option<String> {
        let path = if let Some(rest) = file.strip_prefix("package:") {
            let (name, rest) = rest.split_once('/')?;
            let known = packages["packages"].as_array()?;
            let package = known.iter().find(|package| package["name"] == name)?;
            let uri = package["packageUri"].as_str().unwrap_or("lib/");
            path_of(package["rootUri"].as_str()?)?.join(uri).join(rest)
        } else {
            path_of(file).unwrap_or_else(|| self.workspace.join(file))
        };
        let path = crate::source_discovery::lexical_normalize(&path);
        let local = path.strip_prefix(&self.workspace).ok()?;
        Some(local.to_string_lossy().replace('\\', "/"))
    }
}

/// The assets that `flutter test` built last for the package at `package`: in one
/// of the copies its runs were in, or else in the project.
fn built_assets(root: &Path, package: &str) -> Option<PathBuf> {
    let copies = (1..=COPIES).filter_map(|copy| crate::workspace::copy_path(root, copy).ok());
    let built = |place: PathBuf| {
        let assets = place.join(package).join("build/unit_test_assets");
        // fault-site: dart-strong.built-assets
        let time = fs::metadata(&assets).ok()?.modified().ok()?;
        Some((time, assets))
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
    for (number, (file, wrap)) in files.iter().enumerate() {
        text += &import(file, &format!("t{number}"));
        let path = dart_string(&file.to_string_lossy());
        listed += &format!("  r.TestFile({path}, () => t{number}.main");
        if let Some(wrap) = wrap {
            text += &import(wrap, &format!("c{number}"));
            listed += &format!(", c{number}.testExecutable");
        }
        listed += "),\n";
    }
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
        let sdk = Sdk::find(&configuration, std::env::var_os("PATH").as_deref())?;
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
        for round in 1.. {
            let compiled = compiler.compile(&entry, &changed)?;
            if compiled.problems.is_empty() {
                // fault-site: dart-strong.build.copy
                fs::copy(&compiled.program, &program.main).map_err(failed(&program.main))?;
                break;
            }
            let first = compiled.problems[0].clone();
            let problems = compiled
                .problems
                .into_iter()
                .filter_map(|problem| Some((self.local(&configuration, &problem.file)?, problem)));
            let touched = mutated.settle(&problems.collect::<Vec<_>>());
            if touched.is_empty() || round == ROUNDS {
                return Err(format!(
                    "the tests do not compile as one program: {}:{}: {}",
                    first.file, first.line, first.message
                ));
            }
            for file in &touched {
                mutated.write(&self.workspace, file, None)?;
            }
            changed = touched.iter().map(|file| uri(file)).collect();
        }
        let mut last = None::<String>;
        for number in numbers {
            let standing = &mutated.standing[number];
            if standing.place != Place::Own {
                continue;
            }
            let file = standing.file.clone();
            if let Some(last) = last.take_if(|last| *last != file) {
                mutated.write(&self.workspace, &last, None)?;
                changed = vec![uri(&last)];
            } else {
                changed = Vec::new();
            }
            changed.push(uri(&file));
            let texts = mutated.placed(*number).mutant.texts.len().max(1);
            for text in 0..texts {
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
                if text + 1 == texts {
                    standing.place = Place::Nowhere;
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
        for (place, mutant) in planned.iter().enumerate() {
            wanted.entry(&mutant.file).or_default().push(place);
        }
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
        for ((file, places), found) in wanted.iter().zip(found) {
            let gone = |reason: String| {
                for place in places {
                    let id = &planned[*place].id;
                    self.results
                        .record(id, &verdict("error", Some(reason.clone())));
                }
            };
            let (source, found) = match found {
                Ok(found) => found,
                Err(reason) => {
                    gone(reason);
                    continue;
                }
            };
            if places
                .iter()
                .any(|place| planned[*place].index >= found.mutants.len())
            {
                gone("its file has changed since it was listed".into());
                continue;
            }
            let numbers = places.iter().map(|place| place + 1).collect::<Vec<_>>();
            for place in places {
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
            }
            let file = (*file).to_owned();
            let written = MutatedFile {
                source,
                found,
                numbers,
                written: Written::default(),
            };
            mutated.files.insert(file, written);
        }
        let files = mutated.files.keys().cloned().collect::<Vec<_>>();
        for file in &files {
            mutated.write(&self.workspace, file, None)?;
        }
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
        for library in &self.files.sources {
            if mutated.files.contains_key(library) {
                continue;
            }
            let text = text_of(&self.root.join(library));
            let directory = library.rsplit_once('/').map_or("", |(outer, _)| outer);
            let read = build_dart_obligations(library, &text, true);
            let mut named = read.map(|read| read.parts).unwrap_or_default().into_iter();
            if named.any(|part| {
                resolve(directory, &part).is_some_and(|part| parts.contains(part.as_str()))
            }) {
                let place = self.workspace.join(library);
                // fault-site: dart-strong.import-for-parts
                fs::write(&place, with_import(&text, &import)?).map_err(failed(&place))?;
            }
        }
        Ok(())
    }
}

/// Runs the plan's undecided mutants, and writes a verdict for each.
pub fn run_strong_dart(pass: &StrongPass, diagnostics: &mut dyn Write) -> Result<i32, String> {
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
    let results = Results {
        file: Mutex::new(fs::open_with(&options, results).map_err(failed(results))?),
        stop: results.with_file_name(crate::strong_driver::STOPPED_AT),
    };
    let work = pass.strong.results.with_file_name("dart");
    // fault-site: dart-strong.create-work
    fs::create_dir_all(&work).map_err(failed(&work))?;
    let work = crate::workspace::canonicalize_simplified(&work).map_err(failed(&work))?;
    // Under the name it has, which its tests may look for.
    let name = root.file_name().unwrap_or("project".as_ref());
    let pass = Pass {
        workspace: work.join("workspace").join(name),
        files: crate::dart_project::discover_dart_files(&root, false)?,
        root,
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
        let files =
            candidates.filter_map(|candidate| plan.tests.get(candidate.test)?.file.as_deref());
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
                let mut verdicts = BTreeMap::new();
                for (number, reason) in numbers
                    .iter()
                    .filter_map(|number| Some((*number, refused(number)?)))
                {
                    verdicts.insert(number, verdict("unviable", Some(reason)));
                }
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
        for number in &numbers {
            let more = left.get_mut(number).expect("it was counted");
            *more -= 1;
            // Told to stop, the pass does not know.
            let Some(verdict) = verdicts.get(number) else {
                continue;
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
        }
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
            ],
        }))
        .unwrap();
        narrow(&mut plan, &root);
        std::fs::remove_dir_all(root).unwrap();
        let kept = plan.mutants.iter().map(|mutant| {
            let tests = mutant.candidates.iter().map(|candidate| candidate.test);
            tests.collect::<Vec<_>>()
        });
        assert_eq!(kept.collect::<Vec<_>>(), [vec![0, 2], vec![1]]);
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
}
