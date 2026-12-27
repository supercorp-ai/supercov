//! JVM project discovery for Maven and Gradle layouts.
//!
//! Both build systems put tests under `src/test` and product source under
//! `src/main`, and have done for twenty years. That convention is stronger
//! than any heuristic a coverage tool could invent, so it is the rule here:
//! a file's place in the tree decides what it is, not its name.
//!
//! Where the convention is absent — a loose file outside `src` — the file is
//! reported as out of scope rather than guessed at. Measuring source this
//! project's tests were never pointed at would put obligations in the
//! denominator nobody agreed to.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::coverage_report::CoverageManifest;
use crate::go_instrumenter::GoProbe;
use crate::integrity::ExplicitIntegrityInputs;
use crate::jvm_instrumenter::{JvmLanguage, build_jvm_obligations_in};

/// Directories that never hold this project's measured source.
const EXCLUDED_DIRECTORIES: &[&str] = &[
    ".git",
    ".gradle",
    ".idea",
    ".mvn",
    ".vscode",
    "build",
    "node_modules",
    "out",
    "target",
];

/// Files that pin what the build resolves to, beside every Gradle script: one
/// under another name is applied by path, or is a plugin of the build's own
/// (`buildSrc/src/main/kotlin/conventions.gradle.kts`).
const DEPENDENCY_FILES: &[&str] = &[
    "gradle.properties",
    "libs.versions.toml",
    "pom.xml",
    "gradle-wrapper.properties",
    "build.xml",
    "build.properties",
    "ivy.xml",
    "ivysettings.xml",
];

/// Configuration that decides what actually executes.
const CONFIGURATION_FILES: &[&str] = &[".java-version", ".sdkmanrc", "junit-platform.properties"];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JvmFiles {
    /// Relative, `/`-separated paths of measured application sources, paired
    /// with the language that reads them.
    pub sources: Vec<(String, JvmLanguage)>,
    pub tests: Vec<(String, JvmLanguage)>,
    pub dependency_files: Vec<PathBuf>,
    pub configuration_files: Vec<PathBuf>,
    pub excluded: Vec<(String, &'static str)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreparedJvmProject {
    pub root: PathBuf,
    pub files: JvmFiles,
    pub manifest: CoverageManifest,
    pub probes: std::collections::BTreeMap<u64, GoProbe>,
    pub decision_widths: Vec<u8>,
    /// Each measured source and what it becomes once instrumented, in
    /// discovery order. Carried rather than recomputed: preparing the
    /// obligations already parsed and rewrote every file.
    pub instrumented: Vec<(String, String)>,
    /// Files that did not parse, with the reason. Reported rather than skipped:
    /// a hole in the denominator nobody is told about is a wrong number.
    pub unparseable: Vec<(String, String)>,
    /// Where the run lists its mutants (`SUPERCOV_MUTANTS=1`): each file's
    /// mutants, linked to its points and value probes.
    pub mutants: Option<BTreeMap<String, Vec<crate::mutant_list::CandidateMutant>>>,
    /// The value probes' slots in the probe array, past the coverage
    /// probes'.
    pub value_sites: BTreeMap<u64, crate::jvm_strong::ValueSite>,
}

/// Which build system, decided by what is actually in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JvmBuild {
    Maven,
    Gradle,
    /// `build.xml`: sources wherever its targets name them, tests wherever
    /// its `<batchtest>` scans.
    Ant,
    /// Sources laid out conventionally with no build file; still measurable.
    Plain,
}

/// The build in `root` that `command` runs. Some projects keep files of more
/// than one: a `pom.xml` for its users beside the Gradle build it is
/// developed with. There it is the one the command starts, and the first of
/// Maven, Gradle and Ant where the command does not say.
pub fn detect_build(root: &Path, command: &[String]) -> JvmBuild {
    const FILES: [(JvmBuild, &[&str]); 3] = [
        (JvmBuild::Maven, &["pom.xml"]),
        (
            JvmBuild::Gradle,
            &[
                "build.gradle",
                "build.gradle.kts",
                "settings.gradle",
                "settings.gradle.kts",
            ],
        ),
        (JvmBuild::Ant, &["build.xml"]),
    ];
    let started = started_build(command);
    let present = FILES
        .iter()
        .filter(|(_, names)| names.iter().any(|name| root.join(name).is_file()))
        .map(|(build, _)| *build)
        .collect::<Vec<_>>();
    present
        .iter()
        .find(|build| started == Some(**build))
        .or(present.first())
        .copied()
        .unwrap_or(JvmBuild::Plain)
}

/// The build tool a command names (`./gradlew test`, `mvn -o verify`), or a
/// shell's one argument does (`sh -c "cd app && ./gradlew test"`); none for a
/// script or a `make` target that starts one by itself.
fn started_build(command: &[String]) -> Option<JvmBuild> {
    command
        .iter()
        .flat_map(|argument| argument.split_whitespace())
        .find_map(|word| {
            let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
            let name = name
                .strip_suffix(".bat")
                .or(name.strip_suffix(".cmd"))
                .unwrap_or(name);
            match name {
                "mvn" | "mvnw" | "mvnd" => Some(JvmBuild::Maven),
                "gradle" | "gradlew" => Some(JvmBuild::Gradle),
                "ant" => Some(JvmBuild::Ant),
                _ => None,
            }
        })
}

/// The tasks a Gradle command runs, as it names them: its arguments less the
/// flags and their values.
pub(crate) fn gradle_tasks(command: &[String]) -> Vec<&str> {
    let mut tasks = Vec::new();
    let mut value = false;
    for argument in command.get(1..).unwrap_or_default() {
        if std::mem::take(&mut value) {
            continue;
        }
        if argument.starts_with('-') {
            // Flags whose value is the next argument; `-x :a:test` excludes a
            // task rather than asking for it.
            value = matches!(
                argument.as_str(),
                "-x" | "--exclude-task"
                    | "--tests"
                    | "-p"
                    | "--project-dir"
                    | "-c"
                    | "--settings-file"
                    | "-I"
                    | "--init-script"
                    | "-g"
                    | "--gradle-user-home"
            );
        } else {
            tasks.push(argument.as_str());
        }
    }
    tasks
}

/// The module a `src/main/...` or `src/test/...` path belongs to.
///
/// The build root for a single-project build, and the subdirectory holding
/// that source set otherwise. Derived from the paths themselves rather than
/// from the build file, because Maven's `<modules>` and Gradle's
/// `settings.gradle` say the same thing in two languages and the layout says
/// it in one.
pub(crate) fn module_of(relative: &str) -> String {
    match relative.find("src/") {
        Some(0) | None => ".".to_owned(),
        Some(at) => relative[..at].trim_end_matches('/').to_owned(),
    }
}

/// Whether `relative` of a Gradle build in `root` is one of its projects: it
/// holds a build script, `build.gradle` or one of another name (each of
/// Spring Framework's is named after its project), or its sources lie beside
/// what Gradle built from them, as in Apache Kafka, whose root script builds
/// every project. A script among a project's sources is a plugin it writes.
pub(crate) fn is_gradle_project(root: &Path, relative: &Path) -> bool {
    let directory = root.join(relative);
    let named = [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ]
    .iter()
    .any(|name| directory.join(name).is_file());
    if named {
        return true;
    }
    if relative.iter().any(|part| part == "src") {
        return false;
    }
    // A directory that cannot be read holds no project to build.
    // fault-site: jvm-project.is-gradle-project.read-dir
    let script = crate::fault_fs::read_dir(&directory)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.ends_with(".gradle") || name.ends_with(".gradle.kts"))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        });
    script
        || directory.join("src").is_dir()
            && ["classes", "kotlin", "tmp"]
                .iter()
                .any(|made| directory.join("build").join(made).is_dir())
}

fn language_of(name: &str) -> Option<JvmLanguage> {
    if name.ends_with(".java") {
        return Some(JvmLanguage::Java);
    }
    if name.ends_with(".kt") {
        return Some(JvmLanguage::Kotlin);
    }
    None
}

/// The source set a path is in, `src/<sourceSet>/<language>/...`: `main`,
/// `test`, or a custom one a project defined.
pub(crate) fn source_set_of(relative: &str) -> Option<&str> {
    let mut parts = relative.split('/').skip_while(|part| *part != "src");
    parts.next()?;
    parts.next()
}

/// Maven and Gradle both mean the same thing by these paths, and have for
/// long enough that the convention is more reliable than any name-based guess.
fn role(relative: &str) -> Option<&'static str> {
    Some(match source_set_of(relative)? {
        "test" | "integrationTest" | "testFixtures" => "test",
        "main" => "main",
        // A Kotlin Multiplatform project names its source sets by target:
        // `jvmMain` builds for the JVM and nothing else, so it is measured
        // like any other main. `commonMain` builds for every target the
        // project declares, and a probe there is a call to a runtime that
        // exists only on the JVM -- so it is measured only where the command
        // builds it for the JVM alone (`shared_is_built_for_the_jvm`).
        "jvmMain" => "main",
        "commonMain" => "common",
        // Tests are never instrumented on the JVM -- attribution comes
        // from the framework's own lifecycle -- so recognising a test
        // source set only decides whether a module has tests at all.
        set if set.ends_with("Test") => "test",
        _ => "other",
    })
}

/// Where an Ant build keeps its tests and writes its outputs, relative to
/// the project. Ant has no convention: `<batchtest>` says which directories
/// hold the tests, and every other `src` directory holds what they test.
#[derive(Debug, Clone, Default)]
struct AntLayout {
    tests: Vec<String>,
    outputs: Vec<String>,
    /// What the build's `<javac>` tasks compile, where it can be read.
    sources: Vec<String>,
    /// Whether some of what they compile cannot be.
    sources_unread: bool,
}

impl AntLayout {
    fn of(root: &Path) -> AntLayout {
        let build = crate::ant_build::read_ant_build(root, &BTreeMap::new());
        let relative = |paths: &[PathBuf]| {
            paths
                .iter()
                .filter_map(|path| path.strip_prefix(root).ok())
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .filter(|path| !path.is_empty())
                .collect::<Vec<_>>()
        };
        // A build that names its tests where this cannot see them (a path
        // built at run time) says so in SUPERCOV_TEST_ROOTS instead.
        let tests = match std::env::var("SUPERCOV_TEST_ROOTS") {
            Ok(roots) if !roots.trim().is_empty() => roots
                .split(',')
                .map(|given| {
                    let given = Path::new(given.trim());
                    given
                        .strip_prefix(root)
                        .unwrap_or(given)
                        .to_string_lossy()
                        .replace('\\', "/")
                        .trim_matches('/')
                        .to_owned()
                })
                .filter(|root| !root.is_empty())
                .collect(),
            _ => relative(&build.test_roots),
        };
        AntLayout {
            tests,
            outputs: relative(&build.outputs),
            sources: relative(&build.sources),
            sources_unread: build.sources_unread,
        }
    }

    fn under(paths: &[String], relative: &str) -> bool {
        paths
            .iter()
            .any(|path| relative == path || relative.starts_with(&format!("{path}/")))
    }

    fn role(&self, relative: &str) -> Option<&'static str> {
        // A build that names no tests where they can be read -- a plain tree
        // that happens to have a build.xml, a test chosen by name -- keeps the
        // `src/main` and `src/test` convention: counting tests as the code
        // they test would be worse than measuring by convention.
        if self.tests.is_empty() {
            return role(relative);
        }
        if Self::under(&self.tests, relative) {
            return Some("test");
        }
        // What the build compiles is product code wherever it is, and where
        // the build says all it compiles, nothing else is: Apache Ant keeps
        // Java its own tests compile as data in `src/etc/testcases`. A `src`
        // directory is product code where the build names its product's
        // sources only at run time, as Ametys's does.
        if Self::under(&self.sources, relative) {
            return Some("main");
        }
        let names_its_product = self
            .sources
            .iter()
            .any(|source| !Self::under(&self.tests, source));
        if names_its_product && !self.sources_unread {
            return Some("unbuilt");
        }
        relative
            .split('/')
            .rev()
            .skip(1)
            .any(|part| part == "src")
            .then_some("main")
    }
}

/// The names a build script calls with arguments or a block: `jvm()`,
/// `js(IR) {`, `wasmJs {`.
fn called(script: &str) -> impl Iterator<Item = &str> {
    script.match_indices(['(', '{']).map(|(at, _)| {
        let before = script[..at].trim_end_matches([' ', '\t']);
        let name = |c: char| c.is_alphanumeric() || c == '_';
        &before[before.trim_end_matches(name).len()..]
    })
}

/// Whether the code that a Kotlin Multiplatform module's targets share is
/// built for the JVM alone.
///
/// `commonMain` is compiled for every target the module declares.
/// Instrumenting it inserts a call to a runtime that exists on the JVM and
/// nowhere else, so where the command builds another target too that source is
/// left alone: losing its coverage is a cost, and breaking the build that
/// produces the other targets is not a trade worth making. `jvmTest` builds
/// the JVM's alone whatever the others are, and so does the `test` of a JVM
/// module that uses this one, unless Android, whose tests are run by a `test`
/// as well, is among them.
fn shared_is_built_for_the_jvm(root: &Path, module: &str, command: &[String]) -> bool {
    // The root's script may declare the targets of every module.
    let scripts = [root.to_owned(), root.join(module)]
        .iter()
        .flat_map(|directory| ["build.gradle.kts", "build.gradle"].map(|name| directory.join(name)))
        .filter_map(|script| crate::fault_fs::read_to_string(script).ok())
        .collect::<Vec<_>>()
        .join("\n");
    // Targets a plugin of the project's own declares leave their source sets.
    // fault-site: jvm-project.shared-is-built-for-the-jvm
    let source_sets = crate::fault_fs::read_dir(root.join(module).join("src"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.strip_suffix("Main").map(str::to_owned)
        })
        .filter(|target| !matches!(target.as_str(), "common" | "jvm"))
        .collect::<Vec<_>>();
    let android = called(&scripts)
        .chain(source_sets.iter().map(String::as_str))
        .any(|target| matches!(target, "android" | "androidTarget" | "androidLibrary"));
    let another = called(&scripts).any(|target| {
        matches!(target, "js" | "wasmJs" | "wasmWasi")
            || [
                "ios",
                "macos",
                "tvos",
                "watchos",
                "linux",
                "mingw",
                "androidNative",
            ]
            .iter()
            .any(|family| target.starts_with(family))
    });
    if !android && !another && source_sets.is_empty() {
        return true;
    }
    let tasks = gradle_tasks(command);
    started_build(command) == Some(JvmBuild::Gradle)
        && !tasks.is_empty()
        && tasks.iter().all(|task| {
            let task = task.rsplit(':').next().unwrap_or(task);
            matches!(task, "clean" | "compileKotlinJvm" | "compileTestKotlinJvm")
                || task
                    .strip_prefix("jvm")
                    .is_some_and(|rest| rest.starts_with(char::is_uppercase))
                || !android && matches!(task, "test" | "classes" | "testClasses")
        })
}

/// A walk over a project's tree.
struct Walk<'a> {
    root: &'a Path,
    command: &'a [String],
    ant: Option<AntLayout>,
    /// Of each Multiplatform module met, whether its shared code is measured.
    shared: std::collections::BTreeMap<String, bool>,
    files: JvmFiles,
}

fn walk(walked: &mut Walk, directory: &Path) -> Result<(), String> {
    let root = walked.root;
    // fault-site: jvm-project.walk
    let entries = crate::fault_fs::read_dir(directory)
        .map_err(|error| format!("could not read {}: {error}", directory.display()))?;
    let mut sorted = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("could not read {}: {error}", directory.display()))?;
    sorted.sort_by_key(std::fs::DirEntry::path);
    for entry in sorted {
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .expect("a walked entry lies under the root it started from");
        let relative = relative.to_string_lossy().replace('\\', "/");
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let file_type = crate::fault_fs::file_type(&entry)
            .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
        if file_type.is_dir() {
            if EXCLUDED_DIRECTORIES.contains(&name.as_str())
                || name.starts_with('.')
                || walked
                    .ant
                    .as_ref()
                    .is_some_and(|ant| AntLayout::under(&ant.outputs, &relative))
            {
                walked
                    .files
                    .excluded
                    .push((relative, "build output or tooling directory"));
                continue;
            }
            walk(walked, &path)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if DEPENDENCY_FILES.contains(&name.as_str())
            || [".gradle", ".gradle.kts"]
                .iter()
                .any(|script| name.ends_with(script))
        {
            walked.files.dependency_files.push(PathBuf::from(&relative));
            continue;
        }
        if CONFIGURATION_FILES.contains(&name.as_str()) {
            walked
                .files
                .configuration_files
                .push(PathBuf::from(&relative));
            continue;
        }
        let Some(language) = language_of(&name) else {
            continue;
        };
        let role = match &walked.ant {
            Some(ant) => ant.role(&relative),
            None => role(&relative),
        };
        let files = &mut walked.files;
        match role {
            Some("main") => files.sources.push((relative, language)),
            Some("test") => files.tests.push((relative, language)),
            Some("common") => {
                let module = module_of(&relative);
                let measured = *walked
                    .shared
                    .entry(module.clone())
                    .or_insert_with(|| shared_is_built_for_the_jvm(root, &module, walked.command));
                if measured {
                    files.sources.push((relative, language));
                } else {
                    files.excluded.push((
                        relative,
                        "shared with a target that has no Supercov runtime",
                    ));
                }
            }
            // `role` names nothing else.
            Some(_) => files
                .excluded
                .push((relative, "a source set that is neither main nor test")),
            // A loose file outside `src` was never pointed at by this
            // project's build, so measuring it would add obligations nobody
            // agreed to.
            None => files.excluded.push((relative, "outside a src source set")),
        }
    }
    Ok(())
}

/// A project's sources, tests and build files, as `command` builds them.
pub fn discover_jvm_files(root: &Path, command: &[String]) -> Result<JvmFiles, String> {
    let mut walked = Walk {
        root,
        command,
        ant: (detect_build(root, command) == JvmBuild::Ant).then(|| AntLayout::of(root)),
        shared: Default::default(),
        files: JvmFiles::default(),
    };
    walk(&mut walked, root)?;
    let mut files = walked.files;
    files.sources.sort();
    files.tests.sort();
    files.dependency_files.sort();
    files.configuration_files.sort();
    files.excluded.sort();
    Ok(files)
}

const LANGUAGE: &str = "jvm";

/// A file the parser could not read is a hole in the denominator, and a hole
/// nobody can see is worse than one they can. A diagnostic line scrolls past;
/// this puts the file in the manifest, so it reaches the declaration's
/// structural limitations and `supercov runs latest` can still name it long
/// after the build log is gone.
fn unparseable_limitation(file: &str, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "id": crate::go_instrumenter::stable_obligation_id(LANGUAGE, file, "unparseable", 0, 0),
        "kind": "file-does-not-parse",
        "file": file,
        // The surface is the whole file: there is no construct to quote,
        // because nothing in it parsed.
        "source": file,
        "line": 1,
        "column": 1,
        "reason": format!(
            "{reason}; the file carries no obligations and nothing in it counts towards this run"
        ),
    })
}

/// A file whose instrumented copy the project's build refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The file stays as written. Otherwise it goes without its mutants'
    /// value probes only.
    pub whole: bool,
    /// The line and what the build said there.
    pub said: String,
}

/// The files a measured run's build refused, by name.
pub type Refused = BTreeMap<String, Refusal>;

pub fn prepare_jvm_project(
    root: &Path,
    command: &[String],
    roots: Option<&crate::source_discovery::ExplicitSourceRoots>,
) -> Result<PreparedJvmProject, String> {
    prepare_jvm_project_without(root, command, roots, &Refused::new())
}

/// [`prepare_jvm_project`], leaving out what an earlier build `refused`.
pub fn prepare_jvm_project_without(
    root: &Path,
    command: &[String],
    roots: Option<&crate::source_discovery::ExplicitSourceRoots>,
    refused: &Refused,
) -> Result<PreparedJvmProject, String> {
    // A run that lists its mutants places a value probe at each mutant that
    // can take one, and keeps the list.
    let listing = std::env::var("SUPERCOV_MUTANTS").is_ok_and(|value| value == "1");
    prepare_listing(root, command, roots, listing, refused)
}

/// [`prepare_jvm_project`], listing the mutants where `listing`.
fn prepare_listing(
    root: &Path,
    command: &[String],
    roots: Option<&crate::source_discovery::ExplicitSourceRoots>,
    listing: bool,
    refused: &Refused,
) -> Result<PreparedJvmProject, String> {
    let mut files = discover_jvm_files(root, command)?;
    if let Some(roots) = roots {
        roots.narrow(
            &mut files.sources,
            &mut files.excluded,
            |(file, _): &(String, JvmLanguage)| file.as_str(),
        );
        roots.refuse_if_empty(files.sources.len(), "Java or Kotlin")?;
    }
    if files.sources.is_empty() && files.tests.is_empty() {
        return Err(
            "no Java or Kotlin sources were found under src/main or src/test; Supercov measures the source sets Maven and Gradle define"
                .into(),
        );
    }
    let mut manifest = CoverageManifest {
        metrics: None,
        decisions: Vec::new(),
        points: Vec::new(),
        branches: Vec::new(),
        limitations: Vec::new(),
        unmeasured: Vec::new(),
        scope: None,
        assertion_sites: Vec::new(),
        probe_tables: Default::default(),
    };
    let mut probes = std::collections::BTreeMap::new();
    let mut widths = Vec::new();
    let mut instrumented = Vec::new();
    let mut unparseable = Vec::new();
    let mut next_probe = 0_u64;
    let mut next_decision = 0_u32;
    let index = listing.then(|| {
        let sources = files
            .sources
            .iter()
            .map(|(file, _)| file.clone())
            .collect::<Vec<_>>();
        crate::jvm_strong::index_of(root, &sources)
    });
    let mut mutants = listing.then(BTreeMap::new);
    let mut value_sites = BTreeMap::new();
    let texts = files
        .sources
        .iter()
        .map(|(relative, language)| {
            let text = crate::fault_fs::read_to_string(root.join(relative)).ok();
            (text, *language)
        })
        .collect::<Vec<_>>();
    // Parsed at once; a file's probes are numbered from the last one's, so
    // the rest goes in order.
    let trees = crate::threads::parallel_map_up_to(&texts, texts.len(), |(text, language)| {
        let text = text.as_deref()?;
        Some(crate::jvm_instrumenter::parse(text, *language))
    });
    for (((relative, language), (text, _)), tree) in files.sources.iter().zip(&texts).zip(trees) {
        let refusal = refused.get(relative);
        if let Some(refusal) = refusal.filter(|refusal| refusal.whole) {
            manifest
                .limitations
                .push(refused_limitation(relative, &refusal.said));
            continue;
        }
        let (Some(source), Some(tree)) = (text, tree) else {
            let reason = "file could not be read as UTF-8";
            manifest
                .limitations
                .push(unparseable_limitation(relative, reason));
            unparseable.push((relative.clone(), reason.to_owned()));
            continue;
        };
        match tree {
            Ok(tree) => {
                let obligations = build_jvm_obligations_in(
                    &tree,
                    relative,
                    source,
                    *language,
                    &mut next_probe,
                    &mut next_decision,
                );
                manifest.decisions.extend(obligations.manifest.decisions);
                manifest.points.extend(obligations.manifest.points);
                manifest.branches.extend(obligations.manifest.branches);
                manifest
                    .limitations
                    .extend(obligations.manifest.limitations);
                probes.extend(obligations.probes);
                widths.extend(obligations.decision_widths);
                let mut edits = obligations.edits;
                let mut plain = false;
                if let (Some(index), Some(mutants)) = (&index, &mut mutants) {
                    let mut found = crate::jvm_mutants::enumerate(source, &tree, *language, index);
                    if refusal.is_some() {
                        found.iter_mut().for_each(|mutant| mutant.probe = None);
                    }
                    let mut listed = found
                        .iter()
                        .map(|mutant| {
                            crate::jvm_strong::candidate(mutant, &obligations.point_spans)
                        })
                        .collect::<Vec<_>>();
                    // Kotlin mutants no point or value probe places take a
                    // reach probe, which says which tests ran them.
                    let reach = crate::jvm_strong::ReachSpans::of(*language, &tree, source, &found);
                    let (probe_edits, sites) = crate::jvm_strong::probe_edits(
                        relative,
                        source,
                        &found,
                        &mut listed,
                        &reach,
                        &mut next_probe,
                    );
                    plain = !probe_edits.is_empty();
                    edits.extend(probe_edits);
                    value_sites.extend(sites);
                    if !listed.is_empty() {
                        mutants.insert(relative.clone(), listed);
                    }
                }
                instrumented.push((
                    relative.clone(),
                    if plain {
                        // A probe hides an operator in a comment, which a
                        // comment the rewrite places inside it would end.
                        crate::jvm_instrumenter::rewrite_plain(source, &edits)
                    } else {
                        crate::jvm_instrumenter::rewrite(source, &edits)
                    },
                ));
            }
            Err(error) => {
                manifest
                    .limitations
                    .push(unparseable_limitation(relative, &error.to_string()));
                unparseable.push((relative.clone(), error.to_string()));
            }
        }
    }
    let scope = match roots {
        Some(roots) => {
            let kept = files
                .sources
                .iter()
                .map(|(file, _)| file.clone())
                .collect::<Vec<_>>();
            roots
                .scope(&kept, &files.excluded)
                .map_err(|error| error.to_string())?
        }
        None => {
            let left_out = |file: &String| {
                if unparseable.iter().any(|(path, _)| path == file) {
                    return Some("could not be parsed");
                }
                refused
                    .get(file)
                    .filter(|refusal| refusal.whole)
                    .map(|_| "did not compile with Supercov's probes")
            };
            let named = |language: &JvmLanguage| match language {
                JvmLanguage::Java => "Java",
                JvmLanguage::Kotlin => "Kotlin",
            };
            crate::source_discovery::automatic_scope(
                files
                    .sources
                    .iter()
                    .filter(|(file, _)| left_out(file).is_none())
                    .map(|(file, language)| {
                        (
                            file.clone(),
                            format!("{} application source", named(language)),
                        )
                    }),
                files
                    .sources
                    .iter()
                    .filter_map(|(file, _)| Some((file.clone(), left_out(file)?.to_owned())))
                    .chain(
                        files
                            .tests
                            .iter()
                            .map(|(file, _)| (file.clone(), "test file".to_owned())),
                    )
                    .chain(
                        files
                            .excluded
                            .iter()
                            .filter(|(file, _)| language_of(file).is_some())
                            .map(|(file, reason)| (file.clone(), (*reason).to_owned())),
                    ),
            )
        }
    };
    manifest.scope = Some(serde_json::to_value(scope).expect("plain data serializes"));
    Ok(PreparedJvmProject {
        root: root.to_owned(),
        files,
        manifest,
        probes,
        decision_widths: widths,
        instrumented,
        unparseable,
        mutants,
        value_sites,
    })
}

/// A file the build refused with Supercov's probes in it, named in the
/// manifest as one that does not parse is.
fn refused_limitation(file: &str, said: &str) -> serde_json::Value {
    serde_json::json!({
        "id": crate::go_instrumenter::stable_obligation_id(LANGUAGE, file, "refused", 0, 0),
        "kind": "file-does-not-compile-instrumented",
        "file": file,
        "source": file,
        "line": 1,
        "column": 1,
        "reason": format!(
            "the build refused it with Supercov's probes ({said}), so the run used it as written; the file carries no obligations and nothing in it counts towards this run"
        ),
    })
}

/// Integrity inputs: the ambient environment is absent, as it is everywhere.
pub fn jvm_integrity_inputs(files: &JvmFiles, command: &[String]) -> ExplicitIntegrityInputs {
    ExplicitIntegrityInputs {
        source_files: files
            .sources
            .iter()
            .map(|(path, _)| PathBuf::from(path))
            .collect(),
        test_files: files
            .tests
            .iter()
            .map(|(path, _)| PathBuf::from(path))
            .collect(),
        dependency_files: files.dependency_files.clone(),
        configuration_files: files.configuration_files.clone(),
        execution_configuration: command.join("\0").into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_s_source_set_names_its_role() {
        assert_eq!(role("src/main/java/A.java"), Some("main"));
        assert_eq!(role("module/src/integrationTest/java/A.java"), Some("test"));
        assert_eq!(role("src/jvmMain/kotlin/A.kt"), Some("main"));
        assert_eq!(role("src/commonMain/kotlin/A.kt"), Some("common"));
        assert_eq!(role("src/benchTest/kotlin/A.kt"), Some("test"));
        assert_eq!(role("src/custom/java/A.java"), Some("other"));
        assert_eq!(role("src"), None);
        assert_eq!(role("lib/A.java"), None);
    }
    use std::fs;

    /// A script of any name, or sources beside what Gradle built from them.
    /// The state directory `.gradle` is no script, and a script among a
    /// project's sources is a plugin's.
    #[test]
    fn a_gradle_project_has_a_script_or_what_gradle_built() {
        let root = fixture("gradle-projects");
        for file in [
            "core/build.gradle",
            "beans/spring-beans.gradle",
            "web/web.gradle.kts",
            "state/.gradle/checksums.lock",
            "clients/src/Client.java",
            "clients/build/classes/Client.class",
            "docs/src/index.adoc",
            "docs/build/html/index.html",
            "core/src/plugins/lint.gradle",
        ] {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), "").unwrap();
        }
        for (directory, project) in [
            ("core", true),
            ("beans", true),
            ("web", true),
            ("clients", true),
            ("state", false),
            ("docs", false),
            ("core/src/plugins", false),
            ("missing", false),
        ] {
            assert_eq!(
                is_gradle_project(&root, Path::new(directory)),
                project,
                "{directory}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// An Ant build whose `<javac>` compiles `java/`, not a `src` directory,
    /// is measured there; its tests are what its batch scans; a build that
    /// names no tests keeps the `src/test` convention.
    #[test]
    fn an_ant_build_classifies_by_what_it_compiles_and_runs() {
        let root = fixture("ant-layout");
        fs::write(
            root.join("build.xml"),
            r#"<project><target name="t"><javac srcdir="java" destdir="out/classes"/><javac srcdir="checks" destdir="out/tests"/><junit><batchtest><fileset dir="out/tests"/></batchtest></junit></target></project>"#,
        )
        .unwrap();
        for (relative, text) in [
            ("java/app/Calc.java", "package app; class Calc {}"),
            ("checks/app/CalcTest.java", "package app; class CalcTest {}"),
            ("out/classes/Stale.java", "class Stale {}"),
            // Java a test compiles as its input, which no build task does.
            ("src/etc/testcases/src1/Data.java", "class Data {}"),
        ] {
            fs::create_dir_all(root.join(relative).parent().unwrap()).unwrap();
            fs::write(root.join(relative), text).unwrap();
        }
        let files = discover_jvm_files(&root, &[]).unwrap();
        let names = |list: &[(String, JvmLanguage)]| {
            list.iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&files.sources), ["java/app/Calc.java"]);
        assert_eq!(names(&files.tests), ["checks/app/CalcTest.java"]);
        assert!(
            files.excluded.contains(&(
                "src/etc/testcases/src1/Data.java".to_owned(),
                "a source set that is neither main nor test"
            )),
            "{:?}",
            files.excluded
        );
        // A build whose only readable <javac> compiles its tests builds its
        // product somewhere it does not say, and a `src` directory is it.
        fs::write(
            root.join("build.xml"),
            r#"<project><target name="t"><javac srcdir="checks" destdir="out/tests"/><junit><batchtest><fileset dir="out/tests"/></batchtest></junit></target></project>"#,
        )
        .unwrap();
        let files = discover_jvm_files(&root, &[]).unwrap();
        assert_eq!(names(&files.sources), ["src/etc/testcases/src1/Data.java"]);
        assert_eq!(names(&files.tests), ["checks/app/CalcTest.java"]);
        // Nor does one that also compiles from a path made at run time.
        fs::write(
            root.join("build.xml"),
            r#"<project><target name="t"><javac srcdir="java" destdir="out/classes"><src refid="made.at.run.time"/></javac><javac srcdir="checks" destdir="out/tests"/><junit><batchtest><fileset dir="out/tests"/></batchtest></junit></target></project>"#,
        )
        .unwrap();
        let files = discover_jvm_files(&root, &[]).unwrap();
        assert_eq!(
            names(&files.sources),
            ["java/app/Calc.java", "src/etc/testcases/src1/Data.java"]
        );
        fs::write(root.join("build.xml"), "<project/>").unwrap();
        fs::create_dir_all(root.join("src/test/java")).unwrap();
        fs::write(root.join("src/test/java/T.java"), "class T {}").unwrap();
        let files = discover_jvm_files(&root, &[]).unwrap();
        assert_eq!(names(&files.tests), ["src/test/java/T.java"]);
        fs::remove_dir_all(root).unwrap();
    }

    fn fixture(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "supercov-jvm-project-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn explicit_roots(root: &Path, roots: &[&str]) -> crate::source_discovery::ExplicitSourceRoots {
        let roots = roots
            .iter()
            .map(|root| (*root).to_owned())
            .collect::<Vec<_>>();
        crate::source_discovery::ExplicitSourceRoots::resolve(root, &roots).unwrap()
    }

    #[test]
    fn explicit_roots_narrow_the_jvm_to_the_code_they_name() {
        let root = fixture("explicit-roots");
        write(&root, "pom.xml", "<project/>");
        write(
            &root,
            "src/main/java/app/Good.java",
            "class Good { int f(int a) { return a; } }",
        );
        write(
            &root,
            "src/main/java/shaded/Dep.java",
            "class Dep { int g() { return 1; } }",
        );

        let project = prepare_jvm_project(
            &root,
            &[],
            Some(&explicit_roots(&root, &["src/main/java/app"])),
        )
        .unwrap();
        assert_eq!(
            project
                .files
                .sources
                .iter()
                .map(|(file, _)| file.as_str())
                .collect::<Vec<_>>(),
            ["src/main/java/app/Good.java"],
            "{:?}",
            project.files
        );
        assert!(
            project.files.excluded.contains(&(
                "src/main/java/shaded/Dep.java".into(),
                "outside explicit source roots"
            )),
            "{:?}",
            project.files.excluded
        );
        let scope: crate::source_discovery::SourceScope = serde_json::from_value(
            project
                .manifest
                .scope
                .clone()
                .expect("explicit roots leave a scope"),
        )
        .unwrap();
        assert_eq!(
            scope.mode,
            crate::source_discovery::SourceScopeMode::Explicit
        );
        // With no roots named the run lists what it measures all the same:
        // `runs <id> scope` answered that it held no inventory.
        write(
            &root,
            "src/test/java/app/GoodTest.java",
            "class GoodTest {}",
        );
        write(&root, "Loose.java", "class Loose {}");
        let scope: crate::source_discovery::SourceScope = serde_json::from_value(
            prepare_jvm_project(&root, &[], None)
                .unwrap()
                .manifest
                .scope
                .expect("a scope"),
        )
        .unwrap();
        assert_eq!(
            scope.mode,
            crate::source_discovery::SourceScopeMode::Automatic
        );
        assert_eq!(
            scope
                .entries
                .iter()
                .map(|entry| (
                    entry.file.as_str(),
                    entry.status == crate::source_discovery::SourceScopeStatus::Included,
                    entry.reason.as_str()
                ))
                .collect::<Vec<_>>(),
            [
                ("Loose.java", false, "outside a src source set"),
                (
                    "src/main/java/app/Good.java",
                    true,
                    "Java application source"
                ),
                (
                    "src/main/java/shaded/Dep.java",
                    true,
                    "Java application source"
                ),
                ("src/test/java/app/GoodTest.java", false, "test file"),
            ]
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_source_set_decides_what_a_file_is_not_its_name() {
        // Maven and Gradle have meant the same thing by these paths for
        // twenty years, which is a stronger signal than any name-based guess a
        // coverage tool could invent. `TestHelper.java` under src/main is
        // product source; `Calculator.java` under src/test is a test.
        let root = fixture("layout");
        write(&root, "pom.xml", "<project/>");
        write(
            &root,
            "src/main/java/app/TestHelper.java",
            "class TestHelper {}",
        );
        write(&root, "src/main/kotlin/app/Api.kt", "class Api");
        write(
            &root,
            "src/test/java/app/Calculator.java",
            "class Calculator {}",
        );
        write(&root, "src/test/kotlin/app/ApiTest.kt", "class ApiTest");

        let files = discover_jvm_files(&root, &[]).unwrap();
        assert_eq!(
            files.sources,
            [
                (
                    "src/main/java/app/TestHelper.java".to_owned(),
                    JvmLanguage::Java
                ),
                ("src/main/kotlin/app/Api.kt".to_owned(), JvmLanguage::Kotlin),
            ]
        );
        assert_eq!(
            files.tests,
            [
                (
                    "src/test/java/app/Calculator.java".to_owned(),
                    JvmLanguage::Java
                ),
                (
                    "src/test/kotlin/app/ApiTest.kt".to_owned(),
                    JvmLanguage::Kotlin
                ),
            ]
        );
        assert_eq!(detect_build(&root, &[]), JvmBuild::Maven);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn build_output_and_loose_files_are_out_of_scope_rather_than_guessed_at() {
        // `target` and `build` hold compiled copies of the same source, and a
        // file outside `src` was never pointed at by the build. Measuring
        // either adds obligations nobody agreed to.
        let root = fixture("scope");
        write(&root, "build.gradle.kts", "plugins { java }");
        write(&root, "gradle/libs.versions.toml", "[versions]");
        write(&root, ".java-version", "21");
        write(&root, "src/main/java/app/Api.java", "class Api {}");
        write(&root, "target/classes/app/Api.java", "class Api {}");
        write(&root, "build/generated/app/Gen.java", "class Gen {}");
        write(&root, "Scratch.java", "class Scratch {}");
        write(&root, "src/jmh/java/app/Bench.java", "class Bench {}");
        // A link is not followed: what it names is measured where it lies.
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.join("src/main/java/app/Api.java"),
            root.join("src/main/java/app/Alias.java"),
        )
        .unwrap();

        let files = discover_jvm_files(&root, &[]).unwrap();
        assert_eq!(files.sources.len(), 1);
        assert_eq!(files.sources[0].0, "src/main/java/app/Api.java");
        assert!(
            files
                .excluded
                .iter()
                .any(|(path, why)| path == "Scratch.java" && *why == "outside a src source set")
        );
        assert!(files.excluded.contains(&(
            "src/jmh/java/app/Bench.java".to_owned(),
            "a source set that is neither main nor test"
        )));
        assert_eq!(detect_build(&root, &[]), JvmBuild::Gradle);
        assert!(
            files
                .dependency_files
                .contains(&PathBuf::from("gradle/libs.versions.toml"))
        );
        assert_eq!(files.configuration_files, [PathBuf::from(".java-version")]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_file_that_does_not_parse_is_reported_rather_than_skipped() {
        let root = fixture("unparseable");
        write(&root, "pom.xml", "<project/>");
        write(
            &root,
            "src/main/java/app/Good.java",
            "class Good { boolean f(int a, boolean b) { if (a > 1 && b) { return true; } return false; } }",
        );
        write(
            &root,
            "src/main/java/app/Broken.java",
            "class Broken { void f( {",
        );

        let project = prepare_jvm_project(&root, &[], None).unwrap();
        assert_eq!(project.unparseable.len(), 1);
        assert!(project.unparseable[0].0.ends_with("Broken.java"));
        // And the hole it leaves is declared, not merely printed: a
        // diagnostic scrolls past, a limitation reaches the stored run.
        let declared = project
            .manifest
            .limitations
            .iter()
            .filter(|limitation| limitation["kind"] == "file-does-not-parse")
            .collect::<Vec<_>>();
        assert_eq!(declared.len(), 1, "{declared:?}");
        assert!(
            declared[0]["file"]
                .as_str()
                .unwrap()
                .ends_with("Broken.java"),
            "{declared:?}"
        );
        assert!(
            declared[0]["id"].as_str().is_some_and(|id| !id.is_empty()),
            "the declaration needs an id to reference: {declared:?}"
        );
        assert_eq!(project.manifest.decisions.len(), 1);
        assert_eq!(project.decision_widths, [2]);
        assert!(!project.probes.is_empty());
        // A file that is no text is reported the same way.
        fs::write(root.join("src/main/java/app/Bytes.java"), [0xff, 0xfe]).unwrap();
        let project = prepare_jvm_project(&root, &[], None).unwrap();
        assert!(
            project
                .unparseable
                .iter()
                .any(|(file, reason)| file.ends_with("Bytes.java") && reason.contains("UTF-8")),
            "{:?}",
            project.unparseable
        );
        // A listing, an entry, a kind, or a directory below that cannot be
        // read fails discovery.
        for fault in [
            "fs.read_dir",
            "fs.read_dir entry",
            "fs.file_type",
            "fs.read_dir@2",
        ] {
            assert!(
                crate::fault::during(fault, || discover_jvm_files(&root, &[])).is_err(),
                "{fault}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A run that lists its mutants gives a Kotlin expression body whose
    /// mutants nothing else places a reach probe, a call of the runtime's
    /// helper; a Java file has no expression bodies, and none of its mutants
    /// takes one.
    #[test]
    fn a_listing_run_probes_a_kotlin_expression_body() {
        let root = fixture("kotlin-reach");
        write(
            &root,
            "build.gradle.kts",
            "plugins { kotlin(\"jvm\") version \"2.0.0\" }\n",
        );
        write(
            &root,
            "src/main/kotlin/app/Twice.kt",
            // Its return mutants end in braced branches, where no value
            // probe goes: they take the body's reach probe.
            "package app\n\nfun pick(b: Boolean) = if (b) { 1 } else { 2 }\n",
        );
        write(
            &root,
            "src/main/java/app/Half.java",
            "package app;\n\nclass Half { static int half(int n) { return n / 2; } }\n",
        );
        let project = prepare_listing(&root, &[], None, true, &Refused::new()).unwrap();
        let rewritten = |file: &str| {
            project
                .instrumented
                .iter()
                .find(|(path, _)| path == file)
                .map(|(_, text)| text.clone())
                .unwrap_or_default()
        };
        assert!(
            rewritten("src/main/kotlin/app/Twice.kt").contains(crate::kotlin_conditions::REACHED),
            "{}",
            rewritten("src/main/kotlin/app/Twice.kt")
        );
        assert!(
            !rewritten("src/main/java/app/Half.java").contains(crate::kotlin_conditions::CALLED)
        );
        let listed = project.mutants.expect("a listing run keeps its mutants");
        assert!(listed["src/main/kotlin/app/Twice.kt"].iter().any(|mutant| {
            mutant
                .probe
                .as_deref()
                .is_some_and(|probe| probe.ends_with("#reach"))
        }));
        // A file its build refused goes without its value probes, its mutants
        // still listed; refused again, it is as written and named.
        let half = "src/main/java/app/Half.java";
        assert!(listed[half].iter().any(|mutant| mutant.probe.is_some()));
        let refusal = |whole| {
            Refused::from([(
                half.to_owned(),
                Refusal {
                    whole,
                    said: "line 3: no".into(),
                },
            )])
        };
        let without = prepare_listing(&root, &[], None, true, &refusal(false)).unwrap();
        assert!(without.instrumented.iter().any(|(file, _)| file == half));
        let left = &without.mutants.unwrap()[half];
        assert_eq!(left.len(), listed[half].len());
        assert!(left.iter().all(|mutant| mutant.probe.is_none()));
        let without = prepare_listing(&root, &[], None, true, &refusal(true)).unwrap();
        assert!(without.instrumented.iter().all(|(file, _)| file != half));
        assert!(!without.mutants.unwrap().contains_key(half));
        assert!(without.manifest.limitations.iter().any(|limitation| {
            limitation["kind"] == "file-does-not-compile-instrumented" && limitation["file"] == half
        }));
        // Not listing: no mutants, no reach probe.
        let plain = prepare_listing(&root, &[], None, false, &Refused::new()).unwrap();
        assert!(plain.mutants.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_project_with_nothing_to_measure_is_refused() {
        // Zero of zero satisfies every floor, so reporting success for a
        // project that proved nothing is worse than refusing to start.
        let root = fixture("empty");
        write(&root, "pom.xml", "<project/>");
        assert!(prepare_jvm_project(&root, &[], None).is_err());
        // Tests alone are something to run.
        write(&root, "src/test/java/app/ApiTest.java", "class ApiTest {}");
        let project = prepare_jvm_project(&root, &[], None).unwrap();
        assert!(project.files.sources.is_empty());
        assert_eq!(project.files.tests.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_multiplatform_layout_is_measured_where_the_jvm_is_the_only_target() {
        // Kotlin Multiplatform names its source sets by target, so `src/main`
        // never appears and the whole project used to be invisible. jvmMain
        // builds for the JVM and nothing else, so it is measured like any
        // other main; commonMain builds for every target declared, and a probe
        // there calls a runtime that exists only on the JVM.
        let root = fixture("kmp-jvm");
        fs::write(root.join("build.gradle.kts"), "kotlin {\n    jvm()\n}\n").unwrap();
        for (path, body) in [
            ("src/commonMain/kotlin/Shared.kt", "fun shared() {}"),
            ("src/jvmMain/kotlin/Jvm.kt", "fun onlyJvm() {}"),
            ("src/commonTest/kotlin/SharedTest.kt", "fun sharedTest() {}"),
            ("src/jvmTest/kotlin/JvmTest.kt", "fun jvmTest() {}"),
        ] {
            let full = root.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, body).unwrap();
        }
        let files = discover_jvm_files(&root, &[]).expect("discovery");
        assert_eq!(
            files
                .sources
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>(),
            [
                "src/commonMain/kotlin/Shared.kt",
                "src/jvmMain/kotlin/Jvm.kt"
            ]
        );
        assert_eq!(
            files
                .tests
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>(),
            [
                "src/commonTest/kotlin/SharedTest.kt",
                "src/jvmTest/kotlin/JvmTest.kt"
            ]
        );

        // Declare a second target and the shared source is left alone, because
        // instrumenting it would stop the build that produces that target.
        // Losing its coverage costs a measurement; breaking the build costs
        // the thing being measured.
        fs::write(
            root.join("build.gradle.kts"),
            "kotlin {\n    jvm()\n    js(IR) { nodejs() }\n}\n",
        )
        .unwrap();
        let files = discover_jvm_files(&root, &[]).expect("discovery");
        assert_eq!(
            files
                .sources
                .iter()
                .map(|(p, _)| p.as_str())
                .collect::<Vec<_>>(),
            ["src/jvmMain/kotlin/Jvm.kt"]
        );
        assert!(
            files
                .excluded
                .iter()
                .any(|(path, reason)| path == "src/commonMain/kotlin/Shared.kt"
                    && *reason == "shared with a target that has no Supercov runtime"),
            "{:?}",
            files.excluded
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn words(command: &str) -> Vec<String> {
        command.split(' ').map(str::to_owned).collect()
    }

    /// A project that keeps files of several builds is of the one its
    /// command starts, by whatever path or through a shell, and of the first
    /// of them where the command does not say.
    #[test]
    fn a_build_is_the_one_the_command_starts() {
        let root = fixture("several-builds");
        fs::create_dir_all(&root).unwrap();
        assert_eq!(detect_build(&root, &words("mvn test")), JvmBuild::Plain);
        for (file, build) in [
            ("build.xml", JvmBuild::Ant),
            ("settings.gradle.kts", JvmBuild::Gradle),
            ("pom.xml", JvmBuild::Maven),
        ] {
            write(&root, file, "");
            assert_eq!(detect_build(&root, &words("make test")), build, "{file}");
        }
        for (command, build) in [
            ("./gradlew test", JvmBuild::Gradle),
            ("gradlew.bat test", JvmBuild::Gradle),
            ("C:\\app\\gradlew.bat test", JvmBuild::Gradle),
            ("gradle -p app test", JvmBuild::Gradle),
            ("./mvnw.cmd verify", JvmBuild::Maven),
            ("mvnd verify", JvmBuild::Maven),
            ("/usr/bin/ant test", JvmBuild::Ant),
            ("./test.sh", JvmBuild::Maven),
        ] {
            assert_eq!(detect_build(&root, &words(command)), build, "{command}");
        }
        let shell = ["sh", "-c", "cd app && ./gradlew test"].map(str::to_owned);
        assert_eq!(detect_build(&root, &shell), JvmBuild::Gradle);
        // One it has no files of is not what it starts.
        fs::remove_file(root.join("settings.gradle.kts")).unwrap();
        assert_eq!(detect_build(&root, &shell), JvmBuild::Maven);
        fs::remove_dir_all(root).unwrap();
    }

    /// What a Gradle command asks for: no flag, no flag's value, and no task
    /// it leaves out.
    #[test]
    fn a_gradle_command_names_its_tasks() {
        for (command, tasks) in [
            ("gradle", vec![]),
            ("gradle --info", vec![]),
            ("gradle test", vec!["test"]),
            (
                "gradle -x :a:lint :a:test --tests Some.name jvmTest -q",
                vec![":a:test", "jvmTest"],
            ),
            (
                "gradle -p app --settings-file s.gradle.kts check",
                vec!["check"],
            ),
            ("gradle test -I", vec!["test"]),
        ] {
            assert_eq!(gradle_tasks(&words(command)), tasks, "{command}");
        }
        assert!(gradle_tasks(&[]).is_empty());
    }

    /// A Multiplatform module's shared code calls the runtime only where
    /// every target the command builds it for is the JVM.
    #[test]
    fn shared_code_is_measured_where_the_command_builds_it_for_the_jvm_alone() {
        const JVM: &str = "kotlin { jvm() }";
        const JS: &str = "kotlin {\n    jvm()\n    js (IR) { nodejs() }\n}";
        const ANDROID: &str = "kotlin { jvm(); androidTarget() }\nandroid { }";
        for (script, source_sets, command, measured) in [
            (JVM, "commonMain jvmMain", "make test", true),
            (JVM, "commonMain", "gradle build", true),
            // Another target, by the script or by the source set a plugin of
            // the project's own left.
            (JS, "commonMain", "gradle build", false),
            (JS, "commonMain", "gradle test", true),
            (JS, "commonMain", "gradle clean :app:jvmTest", true),
            (JS, "commonMain", "gradle jvmTest jsTest", false),
            (JS, "commonMain", "gradle jvm", false),
            (
                JS,
                "commonMain",
                "gradle compileKotlinJvm testClasses",
                true,
            ),
            (JS, "commonMain", "gradle", false),
            (JS, "commonMain", "make test", false),
            (
                "kotlin { jvm(); wasmJs { } }\nmy_task { }",
                "commonMain",
                "gradle build",
                false,
            ),
            (
                "kotlin { jvm(); iosX64() }",
                "commonMain",
                "gradle build",
                false,
            ),
            (JVM, "commonMain nativeMain", "gradle build", false),
            (JVM, "commonMain nativeMain", "gradle test", true),
            // Android's own `test` builds it for Android too.
            (ANDROID, "commonMain", "gradle test", false),
            (ANDROID, "commonMain", "gradle jvmTest", true),
            (JVM, "commonMain androidMain", "gradle classes", false),
        ] {
            let root = fixture("shared");
            write(&root, "app/build.gradle.kts", script);
            for source_set in source_sets.split(' ') {
                write(&root, &format!("app/src/{source_set}/kotlin/A.kt"), "");
            }
            let why = format!("{script} {source_sets} {command}");
            assert_eq!(
                shared_is_built_for_the_jvm(&root, "app", &words(command)),
                measured,
                "{why}"
            );
            // And so where the root's script declares the targets.
            fs::rename(root.join("app/build.gradle.kts"), root.join("build.gradle")).unwrap();
            assert_eq!(
                shared_is_built_for_the_jvm(&root, "app", &words(command)),
                measured,
                "{why}"
            );
            fs::remove_dir_all(root).unwrap();
        }
        // A module whose sources cannot be listed has no other target there.
        assert!(shared_is_built_for_the_jvm(Path::new("/absent"), ".", &[]));
    }

    /// Every Gradle script says what the build resolves to: one applied by
    /// path, and a plugin of the build's own.
    #[test]
    fn every_gradle_script_is_a_dependency_file() {
        let root = fixture("scripts");
        let scripts = [
            "build.gradle.kts",
            "buildSrc/src/main/kotlin/conventions.gradle.kts",
            "gradle/versions.gradle",
        ];
        for script in scripts {
            write(&root, script, "");
        }
        write(&root, "gradle/versions.txt", "");
        let files = discover_jvm_files(&root, &[]).unwrap();
        assert_eq!(files.dependency_files, scripts.map(PathBuf::from));
        fs::remove_dir_all(root).unwrap();
    }
}
