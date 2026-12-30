//! Public, isolated JVM coverage run lifecycle, for Java and Kotlin.
//!
//! Supercov owns the probes, so measuring a project means rewriting its
//! sources. That happens on a copy in an isolated workspace; the tree the
//! author edits is never touched.
//!
//! The build system runs the tests, and Supercov puts three things where that
//! build will find them without being reconfigured:
//!
//! - `Supercov` in the main source set, because instrumented product code
//!   stores into its probe array;
//! - `SupercovListener` and a generated `SupercovConfig` in the test source
//!   set, because attribution comes from the JUnit Platform and only the test
//!   classpath has it;
//! - a services file registering the listener, and a
//!   `junit-platform.properties` that turns parallel execution off.
//!
//! That last one is prevention rather than detection. Two tests running at
//! once share one probe array, so the runtime cannot attribute either, and it
//! notices and says so — but the better outcome is that it never happens, and
//! Supercov owns the workspace, so it can simply make sure of it.

use crate::fault_fs as fs;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    frontend_protocol::validate_frontend_report_request,
    integrity::{
        FrontendIntegrityInputs, GitBeside, create_explicit_run_integrity, explicit_run_integrity,
    },
    jvm_project::{
        JvmBuild, PreparedJvmProject, Refusal, Refused, detect_build, gradle_tasks,
        jvm_integrity_inputs, module_of, prepare_jvm_project, source_set_of,
    },
    lifecycle::{
        ProjectLock, finalize_published_run, note_kept_evidence, publish_archived_run,
        recover_abandoned_runs, remove_stored_tree_deferred,
    },
    orchestration::{ExecutionPhase, ExecutionPlan, PhaseKind, execute_plan},
    owned_evidence::{
        OwnedRunInputs, OwnedTestOutcome, build_frontend_run, jvm_coverage_model, jvm_declaration,
        merge_evidence, read_ends, read_evidence,
    },
    process_supervision::{CommandSpec, SupervisionOptions},
    run_store::{RawEvidenceMetadata, RunMetadata, RunTimings},
    workspace::{canonicalize_simplified, prepare_cached_workspace, recover_cached_workspace},
};

const RUNTIME_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/Supercov.java");
const LISTENER_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovListener.java");

const TESTNG_LISTENER_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovTestNGListener.java");

const ANT_FORMATTER_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovAntFormatter.java");

const ANT_FORMATTER_CLASS: &str = "com.supercorp.supercov.SupercovAntFormatter";

/// What beside an Ant project is copied rather than linked: a wrapper's
/// scripts and build files, not a shared harness.
const SMALL_LINKED_ENTRY: u64 = 4 << 20;

const PACKAGE_DIRECTORY: &str = "com/supercorp/supercov";

/// What the copy's Kotlin calls around its conditions (`kotlin_conditions`).
const KOTLIN_CONDITIONS_FILE: &str = "SupercovConditions.kt";
const KOTLIN_CONDITIONS_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovConditions.kt");

/// Where the JUnit Platform looks for listeners to register.
const SERVICES_FILE: &str = "META-INF/services/org.junit.platform.launcher.TestExecutionListener";

const LISTENER_CLASS: &str = "com.supercorp.supercov.SupercovListener";

/// What a test of the platform is called, for the listener and the driver.
const NAMES_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovNames.java");

/// The strong pass's driver.
const STRONG_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrong.java");
const STRONG_PASS_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrongPass.java");
const STRONG_TESTNG_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrongTestNG.java");
const STRONG_TESTNG_CLASS: &str = "com.supercorp.supercov.SupercovStrongTestNG";
const STRONG_JUNIT4_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrongJUnit4.java");
const STRONG_ANT_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrongAnt.java");
const STRONG_LISTENER_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrongListener.java");
const STRONG_TESTNG_LISTENER_SOURCE: &str =
    include_str!("../runtime-assets/jvm/com/supercorp/supercov/SupercovStrongTestNGListener.java");
const STRONG_CLASS: &str = "com.supercorp.supercov.SupercovStrong";
const FILTER_SERVICES_FILE: &str =
    "META-INF/services/org.junit.platform.launcher.PostDiscoveryFilter";

/// What a strong copy holds in place of probes: each switched file's text.
#[derive(Debug, Clone, Default)]
pub struct StrongWorkspace {
    pub switched: BTreeMap<String, String>,
}

/// Where TestNG looks for listeners to register.
const TESTNG_SERVICES_FILE: &str = "META-INF/services/org.testng.ITestNGListener";

const TESTNG_LISTENER_CLASS: &str = "com.supercorp.supercov.SupercovTestNGListener";

/// Which test frameworks a project actually depends on.
///
/// This decides which listeners are written, and it has to: each is compiled
/// from the project's own test sources, so one whose framework is absent would
/// fail on imports the project never asked for. A project that neither names
/// one nor imports one gets the platform listener, which is what nearly every
/// JVM suite runs on and what Kotest and Spock report through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frameworks {
    platform: bool,
    testng: bool,
    /// JUnit 4 with no platform engine beside it. Supercov cannot attribute
    /// such a suite, and must not try: see `frameworks`.
    junit4: bool,
    /// JUnit 4 tests written with Kotlin's own annotations and assertions
    /// (`kotlin.test`), of which each framework has a variant.
    kotlin_test: bool,
}

/// A Gradle version catalog, read as the accessors a build file writes.
///
/// `testImplementation(libs.junit)` says nothing about which framework that is.
/// `gradle/libs.versions.toml` says `junit = "junit:junit:4.13.2"`. A catalog
/// is how Gradle builds are written now, and to a reader that does not open one
/// every dependency declared through it is invisible: moshi's suite is JUnit 4,
/// was taken for a platform one because nothing said otherwise, and recorded
/// nothing at all while its 25 test classes passed.
///
/// An alias is addressed with dots where it is declared with dashes, so
/// `kotlin-reflect` is written `libs.kotlin.reflect`. Coordinates come back
/// quoted, the shape they would have had written inline, because that is what
/// `frameworks` reads.
fn version_catalog(workspace: &Path) -> BTreeMap<String, String> {
    let mut resolved = BTreeMap::new();
    let Ok(text) = fs::read_to_string(workspace.join("gradle/libs.versions.toml")) else {
        return resolved;
    };
    let Ok(catalog) = text.parse::<toml::Table>() else {
        return resolved;
    };
    let accessor = |alias: &str| alias.replace(['-', '_'], ".");
    if let Some(libraries) = catalog.get("libraries").and_then(toml::Value::as_table) {
        for (alias, value) in libraries {
            let coordinates = match value {
                toml::Value::String(coordinates) => coordinates.clone(),
                toml::Value::Table(table) => {
                    match table.get("module").and_then(toml::Value::as_str) {
                        Some(module) => module.to_owned(),
                        None => match (
                            table.get("group").and_then(toml::Value::as_str),
                            table.get("name").and_then(toml::Value::as_str),
                        ) {
                            (Some(group), Some(name)) => format!("{group}:{name}"),
                            _ => continue,
                        },
                    }
                }
                _ => continue,
            };
            resolved.insert(accessor(alias), format!("\"{coordinates}\""));
        }
    }
    // Naming a bundle depends on every library in it. A bundle is addressed
    // under `libs.bundles.`, a library directly under `libs.`.
    if let Some(bundles) = catalog.get("bundles").and_then(toml::Value::as_table) {
        let libraries = resolved.clone();
        for (alias, value) in bundles {
            let Some(members) = value.as_array() else {
                continue;
            };
            let expanded = members
                .iter()
                .filter_map(toml::Value::as_str)
                .filter_map(|member| libraries.get(&accessor(member)).cloned())
                .collect::<Vec<_>>()
                .join(" ");
            resolved.insert(format!("bundles.{}", accessor(alias)), expanded);
        }
    }
    resolved
}

/// The build text with the coordinates of every catalog accessor it names.
fn with_catalog(text: &str, catalog: &BTreeMap<String, String>) -> String {
    let mut out = text.to_owned();
    for (accessor, coordinates) in catalog {
        // `libs.kotlin` must not answer for `libs.kotlin.reflect`.
        let needle = format!("libs.{accessor}");
        let named = text.match_indices(&needle).any(|(at, _)| {
            text[at + needle.len()..]
                .chars()
                .next()
                .is_none_or(|next| !next.is_alphanumeric() && !matches!(next, '.' | '_' | '-'))
        });
        if named {
            out.push('\n');
            out.push_str(coordinates);
        }
    }
    out
}

/// What a module runs on where nothing says.
const ON_THE_PLATFORM: Frameworks = Frameworks {
    platform: true,
    testng: false,
    junit4: false,
    kotlin_test: false,
};

/// The frameworks a build names; nothing where it names none.
fn frameworks(build_file: &str) -> Option<Frameworks> {
    let testng = build_file.contains("testng");
    // The platform is what Jupiter, Vintage, Kotest and Spock all run on.
    // Kotest's assertions run on anything: Clikt and Mordant use them on
    // JUnit 4.
    let platform = [
        "junit-jupiter",
        "junit-platform",
        "junit-vintage",
        "kotest-runner",
        "kotest-framework",
        "io.kotest.multiplatform",
        "spock",
    ]
    .iter()
    .any(|name| build_file.contains(name));
    // JUnit 4 is not a platform engine and does not run on one. Surefire runs
    // it through a provider of its own, and choosing that provider is decided
    // by what is on the classpath -- so adding the launcher to a JUnit 4
    // project makes surefire switch to the platform provider, find no engine
    // there, and fail the suite outright.
    // `kotlin-test-junit` (Kotlin's assertions on JUnit 4) brings JUnit 4;
    // `kotlin-test-junit5` brings Jupiter.
    let kotlin_junit4 = ["kotlin-test-junit", "kotlin(\"test-junit\")"]
        .iter()
        .any(|name| {
            build_file
                .match_indices(name)
                .any(|(at, _)| !build_file[at + name.len()..].starts_with('5'))
        });
    let junit4 = kotlin_junit4
        || ["<groupId>junit</groupId>", "'junit:junit", "\"junit:junit"]
            .iter()
            .any(|name| build_file.contains(name));
    (platform || testng || junit4).then_some(Frameworks {
        platform,
        testng,
        junit4: junit4 && !platform,
        kotlin_test: false,
    })
}

/// The names a Java or Kotlin file imports. A line of a multi-line string
/// imports nothing: a linter's tests hold whole files in theirs.
fn imports(source: &str) -> impl Iterator<Item = &str> {
    let mut in_string = false;
    source.lines().filter_map(move |line| {
        let was_in_string = in_string;
        in_string ^= line.matches("\"\"\"").count() % 2 == 1;
        if was_in_string {
            return None;
        }
        let name = line.trim_start().strip_prefix("import ")?.trim_start();
        Some(name.strip_prefix("static ").unwrap_or(name).trim_start())
    })
}

/// The frameworks a module's tests are written for, by the names they import.
/// Asked where the build names none, because a plugin of its own or a parent
/// that is not at hand brings it.
///
/// Kotlin's own annotations (`kotlin.test`) are those of the framework the
/// test task runs on: JUnit 4, until the build asks for the platform, which
/// `on_platform` says it does.
fn imported_frameworks(
    imported: &BTreeSet<String>,
    on_platform: impl Fn() -> bool,
) -> Option<Frameworks> {
    let any = |packages: &[&str]| {
        imported
            .iter()
            .any(|name| packages.iter().any(|package| name.starts_with(package)))
    };
    let platform = any(&[
        "org.junit.jupiter.",
        "org.junit.platform.",
        "io.kotest.core.",
        "spock.",
    ]);
    let testng = any(&["org.testng."]);
    let junit4 = any(&["org.junit.", "junit.framework."]);
    if platform || testng || junit4 {
        return Some(Frameworks {
            platform,
            testng,
            junit4: junit4 && !platform,
            kotlin_test: false,
        });
    }
    any(&["kotlin.test."]).then(|| {
        let platform = on_platform();
        Frameworks {
            platform,
            testng: false,
            junit4: !platform,
            kotlin_test: false,
        }
    })
}

/// Whether a Gradle build runs tests on the JUnit Platform: a script of it
/// says so, or a plugin of its own.
fn asks_for_the_platform(workspace: &Path, files: &crate::jvm_project::JvmFiles) -> bool {
    files
        .dependency_files
        .iter()
        .cloned()
        .chain(files.sources.iter().map(|(file, _)| PathBuf::from(file)))
        .any(|file| {
            fs::read_to_string(workspace.join(file))
                .is_ok_and(|text| text.contains("useJUnitPlatform"))
        })
}

/// The modules a test command names, by directory, when it names any:
/// Gradle's project-qualified tasks (`:moshi:test`), Maven's `-pl a,b`.
/// Nothing when the command runs every module, as `gradle test` and
/// `mvn test` do.
fn named_modules(build: JvmBuild, command: &[String]) -> Option<BTreeSet<String>> {
    match build {
        JvmBuild::Gradle => {
            let mut named = BTreeSet::new();
            for task in gradle_tasks(command) {
                // An unqualified task runs in every project; `:test` is the
                // root project's own.
                let qualified = task.strip_prefix(':')?;
                let project = qualified.rsplit_once(':').map_or("", |(p, _)| p);
                named.insert(if project.is_empty() {
                    ".".to_owned()
                } else {
                    project.replace(':', "/")
                });
            }
            (!named.is_empty()).then_some(named)
        }
        JvmBuild::Maven => {
            let arguments = command.get(1..).unwrap_or_default();
            let at = arguments
                .iter()
                .position(|a| a == "-pl" || a == "--projects")?;
            let list = arguments.get(at + 1)?;
            let named = list
                .split(',')
                .map(|m| {
                    m.trim()
                        .trim_start_matches("./")
                        .trim_end_matches('/')
                        .to_owned()
                })
                .collect::<BTreeSet<_>>();
            // `:artifactId` names a module by artifact, not by directory.
            (!named
                .iter()
                .any(|m| m.starts_with(':') || m.starts_with('!')))
            .then_some(named)
        }
        JvmBuild::Ant | JvmBuild::Plain => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectJvmRunRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
    /// Credit every test with what it reached, by running the suite in order.
    ///
    /// Attribution is a sweep of one shared probe array at each test boundary,
    /// so two tests running at once cannot both be credited. Turning JUnit's
    /// parallel execution off is what buys that, and what it costs is the
    /// suite's own parallelism -- 3.6x on sixteen I/O-bound tests across
    /// fifteen cores. Supercov used to spend that without being asked.
    #[serde(default)]
    pub exact_attribution: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DirectJvmRunResult {
    pub run_id: String,
    pub run_directory: PathBuf,
    pub exit_code: i32,
    pub tests: usize,
    pub source_files: usize,
    pub modules: usize,
    pub build: JvmBuild,
    pub recovered_runs: Vec<String>,
    pub metadata: RunMetadata,
}

/// What one copy keeps from its last run so the build compiles only what
/// changed: each Maven module's `target` (or Gradle project's `build`, and
/// each Gradle build's `.gradle`, where it remembers what it ran), and the
/// digest of every Java and Kotlin source of those modules as that run left
/// it.
///
/// A copy is refreshed from the project for every run, so every source in
/// it, and every source the instrumentation rewrites, was newer than any
/// class the last run compiled, and Maven compiled every module again where
/// the project's own build compiled nothing. Carrying the output over is
/// not enough on its own: the instrumentation writes its sources after the
/// output is copied. A source whose bytes are those the last run compiled
/// gets back the time it had in that run (`restore_source_times`), which is
/// older than the class compiled from it, however the copy kept the
/// output's times (a copy that keeps them, as a clone does, leaves each
/// class its old time, older than any time taken during this run); one
/// that changed keeps its new time, and Maven recompiles its module, as it
/// would in the project. Only a module whose output was carried is touched: a
/// module's output copied from the project is the project's own build,
/// uninstrumented, and must never look current.
#[derive(Default)]
struct CarriedBuild {
    /// Build outputs, relative to the copy.
    outputs: Vec<PathBuf>,
    /// Module directories whose output is carried, relative to the copy.
    modules: Vec<PathBuf>,
    /// Sources of those modules, relative to the copy: their SHA-256 and
    /// their time, as the last run left them.
    digests: BTreeMap<PathBuf, ([u8; 32], std::time::SystemTime)>,
}

/// The build outputs and source digests of `previous`, the copy as the last
/// run left it, for a Maven or Gradle project. Anything that cannot be read
/// is left out: what is not carried is built again.
fn carried_build(build: JvmBuild, previous: &Path) -> CarriedBuild {
    let mut carried = CarriedBuild::default();
    // Each module's output.
    let output = match build {
        JvmBuild::Maven => "target",
        JvmBuild::Gradle => "build",
        JvmBuild::Ant | JvmBuild::Plain => return carried,
    };
    let mut pending = Vec::new();
    let mut sources = Vec::new();
    let mut modules = BTreeSet::new();
    // The project's own directory first, then each below it the walk finds.
    let mut relative = PathBuf::new();
    loop {
        let directory = previous.join(&relative);
        let module = if build == JvmBuild::Maven {
            directory.join("pom.xml").is_file()
        } else {
            crate::jvm_project::is_gradle_project(previous, &relative)
        };
        // Gradle keeps its own state beside each build's root script: the
        // project's, an included build's, `buildSrc`'s.
        if build == JvmBuild::Gradle && directory.join(".gradle").is_dir() {
            carried.outputs.push(relative.join(".gradle"));
        }
        if module && directory.join(output).is_dir() {
            carried.outputs.push(relative.join(output));
            carried.modules.push(relative.clone());
        }
        if module {
            modules.insert(relative.clone());
        }
        // A directory that cannot be read holds nothing carried.
        // fault-site: jvm-run.carried-build.read-dir
        for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
            // Outputs, dependencies and tools' own directories hold no
            // source the build compiles from here.
            let skipped = name.starts_with('.') || name == output || name == "node_modules";
            let source = name.ends_with(".java") || name.ends_with(".kt");
            if is_directory && !skipped {
                pending.push(relative.join(&name));
            } else if !is_directory && source {
                sources.push(relative.join(&name));
            }
        }
        let Some(next) = pending.pop() else {
            break;
        };
        relative = next;
    }
    for source in sources {
        let carried_module = source
            .ancestors()
            .skip(1)
            .find(|directory| modules.contains(*directory))
            .is_some_and(|module| carried.modules.iter().any(|carried| carried == module));
        if carried_module {
            // A source that cannot be read is not carried, and is compiled.
            let path = previous.join(&source);
            // fault-site: jvm-run.carried-build.read
            let state = fs::read(&path).ok().and_then(|bytes| {
                let modified = fs::metadata(&path).and_then(|metadata| metadata.modified());
                modified
                    .ok()
                    .map(|modified| (<[u8; 32]>::from(Sha256::digest(&bytes)), modified))
            });
            carried.digests.extend(state.map(|state| (source, state)));
        }
    }
    carried
}

/// Gives each source the last run compiled from the same bytes the time it
/// had in that run, so the output carried over is current for it. A source
/// that cannot be read or touched keeps its new time and is compiled again.
fn restore_source_times(workspace: &Path, carried: &CarriedBuild) {
    for (source, (digest, before)) in &carried.digests {
        let path = workspace.join(source);
        // fault-site: jvm-run.restore-source-times.read
        let unchanged =
            fs::read(&path).is_ok_and(|bytes| <[u8; 32]>::from(Sha256::digest(&bytes)) == *digest);
        if unchanged {
            // fault-site: jvm-run.restore-source-times.open
            let _ = fs::open_with(std::fs::OpenOptions::new().write(true), &path)
                .and_then(|file| file.set_modified(*before));
        }
    }
}

/// Where a run's modules write their evidence: beside the copy, the same
/// for every run of it, so the test configuration that names it compiles to
/// the same bytes. Only the run holding the copy's lock writes here, and it
/// empties it first.
fn stable_evidence_directory(root: &Path, workspace: &Path) -> PathBuf {
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    workspace
        .parent()
        .unwrap_or(workspace)
        .join(format!(".{name}.jvm-evidence"))
}

/// `directory`, emptied: what an earlier run of this copy left is not this
/// run's, and a module that writes nothing now must not be read as having
/// written that.
fn fresh_evidence_directory(root: &Path, directory: &Path) -> Result<(), String> {
    crate::lifecycle::remove_scratch_tree_deferred(root, directory)
        .map_err(said)
        // fault-site: jvm-run.fresh-evidence-directory
        .and_then(|_| fs::create_dir_all(directory).map_err(said))
}

/// An error as its message.
fn said(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

#[track_caller]
fn write(path: &Path, contents: &str) -> Result<(), String> {
    // Every path written is a name joined onto a directory.
    let parent = path.parent().unwrap_or(path);
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// Where the copy holds the helpers its Kotlin calls (`kotlin_conditions`):
/// beside a file that calls them, which its build compiles whatever its
/// directories are called, once for each source set, and once where one
/// source set is part of another: a Multiplatform module's `jvmMain` sees
/// what `commonMain` declares.
fn kotlin_helper_files<'a>(
    instrumented: impl Iterator<Item = (&'a String, &'a String)>,
) -> BTreeSet<String> {
    let mut beside = BTreeMap::<(String, &str), &str>::new();
    for (relative, text) in instrumented {
        let set = source_set_of(relative).unwrap_or_default();
        if relative.ends_with(".kt") && text.contains(crate::kotlin_conditions::CALLED) {
            beside.entry((module_of(relative), set)).or_insert(relative);
        }
    }
    beside
        .iter()
        .filter(|((module, set), _)| {
            *set != "jvmMain" || !beside.contains_key(&(module.clone(), "commonMain"))
        })
        .map(|(_, file)| {
            let directory = file.rsplit_once('/').map_or("", |(directory, _)| directory);
            format!("{directory}/{KOTLIN_CONDITIONS_FILE}")
                .trim_start_matches('/')
                .to_owned()
        })
        .collect()
}

/// The source root Supercov's own Java lands in for a module's source set.
///
/// Maven, Gradle and a plain tree have meant the same thing by these paths for
/// long enough that the convention is more reliable than reading a build file,
/// and a Kotlin project compiles Java from here too. A pom may name one other
/// directory in its place, as Kotlin's own template does with
/// `src/main/kotlin`, and Maven then compiles no Java from anywhere else.
fn source_root(module: &Path, source_set: &str) -> PathBuf {
    let named = fs::read_to_string(module.join("pom.xml"))
        .ok()
        .and_then(|pom| maven_source_directory(&maven_effective(module, &pom), source_set));
    module.join(named.unwrap_or_else(|| format!("src/{source_set}/java")))
}

/// The directory an effective pom names for a source set, from its module;
/// none where it names none, or one that cannot be told from the pom.
fn maven_source_directory(effective: &str, source_set: &str) -> Option<String> {
    let element = match source_set {
        "main" => "sourceDirectory",
        _ => "testSourceDirectory",
    };
    // A profile's `<build>` is read as any other: which one is on is not known.
    let text = without_xml_comments(effective);
    let named = text.split("<build>").skip(1).find_map(|build| {
        let build = build.split("</build>").next().unwrap_or_default();
        xml_children(build)
            .into_iter()
            .find(|(name, _)| name == element)
            .map(|(_, value)| value)
    })?;
    let relative = ["${project.basedir}/", "${basedir}/", "./"]
        .iter()
        .find_map(|base| named.strip_prefix(base))
        .unwrap_or(&named)
        .trim_end_matches('/');
    let inside = !relative.is_empty()
        && !relative.contains("${")
        && Path::new(relative)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
    inside.then(|| relative.to_owned())
}

/// XML without its comments.
fn without_xml_comments(text: &str) -> String {
    let mut parts = text.split("<!--");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str(part.split_once("-->").map_or("", |(_, after)| after));
    }
    out
}

/// Java source escaping for a string literal, so a Windows path or a name with
/// a quote in it cannot end the literal early.
fn java_literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The runtime, sized for this project.
///
/// A probe is a bare store into the array with nothing checking its bounds,
/// which is what makes it cost one instruction. So the array has to be the
/// right size before any product code runs, rather than only once a listener
/// arms it: a run where no listener starts -- a suite in a language Supercov
/// does not parse, a build that never reaches the test task -- would otherwise
/// throw on the first instrumented line, and Supercov would have turned a
/// passing suite into a failing one.
fn runtime_source(probe_count: usize) -> String {
    let marker = "static final int PROBE_COUNT = 0; // supercov:probe-count";
    RUNTIME_SOURCE.replace(
        marker,
        &format!("static final int PROBE_COUNT = {probe_count}; // supercov:probe-count"),
    )
}

/// What the listener reads to know the shape of the run it is recording.
fn configuration(widths: &[u8], evidence: &Path) -> String {
    let widths = widths
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "// Code generated by Supercov. DO NOT EDIT.\npackage com.supercorp.supercov;\n\npublic final class SupercovConfig {{\n  private SupercovConfig() {{}}\n\n  public static final int[] WIDTHS = new int[] {{{widths}}};\n  public static final String EVIDENCE = {};\n}}\n",
        java_literal(&evidence.to_string_lossy())
    )
}

/// Whether the project's own configuration asked for parallel execution.
///
/// Only worth telling someone about when it was on: a project that never
/// enabled it is not having anything taken away, and a line about every run
/// is a line nobody reads.
fn asks_for_parallel_execution(existing: Option<&str>) -> bool {
    existing.unwrap_or("").lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("junit.jupiter.execution.parallel.enabled")
            && line
                .split_once('=')
                .is_some_and(|(_, value)| value.trim().eq_ignore_ascii_case("true"))
    })
}

/// The project's JUnit Platform configuration with parallel execution turned
/// off, keeping whatever else it already said.
///
/// Attribution is a sweep of one shared probe array at each test boundary, so
/// two tests running at once cannot both be credited. The runtime notices and
/// degrades honestly; this is the half that means it never has to.
fn sequential_properties(existing: Option<&str>) -> String {
    let mut out = String::new();
    for line in existing.unwrap_or("").lines() {
        if line
            .trim_start()
            .starts_with("junit.jupiter.execution.parallel.enabled")
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(
        "# Set by Supercov: probes are a store into one shared array, so two tests running\n\
         # at once cannot both be credited with what they reached.\n\
         junit.jupiter.execution.parallel.enabled=false\n",
    );
    out
}

/// The JUnit Platform artifact the listener is written against.
///
/// `junit-jupiter` does not bring it: Maven's surefire and Gradle's test task
/// both put it on the test *runtime* classpath because they need it
/// themselves, but neither offers it at compile time, so a listener declared
/// in the project's own test sources will not compile without it. Supercov
/// owns the workspace copy, so it adds the dependency there — the same line a
/// person would add, in a tree the author never sees.
const LAUNCHER_ARTIFACT: &str = "junit-platform-launcher";

/// The launcher version to ask for.
///
/// JUnit numbers the platform 1.N alongside Jupiter 5.N, so a project that
/// pins its Jupiter version tells us exactly which launcher agrees with the
/// engine it will run on. A project using the BOM has already said how to
/// version every JUnit artifact, and naming a version there would override the
/// answer it gave.
fn launcher_version(build_file: &str) -> Option<String> {
    // The BOM's own version is named, for the projects of the build that do
    // not use it: a version no BOM manages is one Gradle cannot resolve. Only
    // a BOM whose version could not be read is left to say it.
    if let Some((_, version)) = build_file.split_once("junit-bom") {
        return version.strip_prefix(':').and_then(platform_of_jupiter);
    }
    Some(jupiter_version(build_file).unwrap_or_else(|| DEFAULT_LAUNCHER_VERSION.to_owned()))
}

/// The launcher version for a Maven module, read through its parents.
fn maven_launcher_version(directory: &Path, pom: &str) -> Option<String> {
    let effective = maven_effective(directory, pom);
    if effective.contains("junit-bom") {
        return None;
    }
    if let Some(version) = jupiter_version(&effective) {
        return Some(version);
    }
    // A Jupiter the pom names without a version, under a parent that could
    // not be read (not yet downloaded): the parent manages it, and a pinned
    // guess is what broke commons-cli. The effective text starts with the
    // pom's own, so a version the pom names was found above.
    if pom.contains("<parent>") && pom.contains("<artifactId>junit-jupiter") {
        return None;
    }
    Some(DEFAULT_LAUNCHER_VERSION.to_owned())
}

/// The platform version matching whatever Jupiter this build pins, if it pins
/// one. JUnit numbered the platform 1.N alongside Jupiter 5.N; from JUnit 6
/// every artifact shares one version.
fn jupiter_version(build_file: &str) -> Option<String> {
    build_file
        .match_indices("junit-jupiter")
        // `mockito-junit-jupiter` has a version of its own.
        .filter(|(at, _)| !build_file[..*at].ends_with('-'))
        .find_map(|(at, _)| {
            let rest = &build_file[at..];
            // Gradle: `org.junit.jupiter:junit-jupiter-api:5.13.1`.
            let gradle = rest
                .split_once(':')
                .filter(|(artifact, _)| !artifact.contains(char::is_whitespace))
                .map(|(_, tail)| tail);
            // Maven: the `<version>` of the same `<dependency>`.
            let maven = rest
                .split("</dependency>")
                .next()
                .and_then(|dependency| dependency.split_once("<version>"))
                .map(|(_, tail)| tail);
            [gradle, maven]
                .into_iter()
                .flatten()
                .find_map(platform_of_jupiter)
        })
}

/// `5.13.1` -> `1.13.1`; `6.0.1` -> `6.0.1`; anything else (a property left
/// unresolved, say) -> nothing.
fn platform_of_jupiter(text: &str) -> Option<String> {
    let version = text
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .collect::<String>();
    let (major, rest) = version.split_once('.')?;
    let (minor, patch) = rest.split_once('.')?;
    if minor.is_empty() || patch.is_empty() || !minor.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    match major {
        "5" => Some(format!("1.{minor}.{patch}")),
        m if m.parse::<u32>().is_ok_and(|m| m >= 6) => Some(version),
        _ => None,
    }
}

/// A pom as Maven will read it for JUnit's version: its own text, then each
/// parent's (from its `relativePath`, else the local repository), with
/// `${properties}` replaced by the nearest definition.
///
/// commons-parent declares JUnit for every Apache Commons project through a
/// BOM, and the project's own pom names no version at all. Read alone, that
/// pom looks unversioned, and the launcher added for it disagreed with the
/// engine the build actually resolved: JUnit refused to discover a single test.
fn maven_effective(directory: &Path, pom: &str) -> String {
    maven_effective_in(directory, pom, local_repository().as_deref())
}

/// [`maven_effective`], reading parents missing on disk from `repository`.
fn maven_effective_in(directory: &Path, pom: &str, repository: Option<&Path>) -> String {
    let mut chain = vec![pom.to_owned()];
    let mut here = directory.to_path_buf();
    let mut current = pom.to_owned();
    for _ in 0..10 {
        let Some(parent) = xml_block(&current, "parent") else {
            break;
        };
        let field = |name: &str| xml_block(&parent, name).map(|v| v.trim().to_owned());
        let (Some(artifact), Some(version)) = (field("artifactId"), field("version")) else {
            break;
        };
        let group = field("groupId").unwrap_or_default();
        let relative = field("relativePath").unwrap_or_else(|| "../pom.xml".into());
        let mut on_disk = here.join(&relative);
        if on_disk.is_dir() {
            on_disk = on_disk.join("pom.xml");
        }
        let local = fs::read_to_string(&on_disk)
            .ok()
            .filter(|text| maven_artifact(text).is_some_and(|own| own == artifact));
        let (text, found) = match local {
            Some(text) => (text, on_disk),
            None => match repository.map(|repo| {
                repo.join(group.replace('.', "/"))
                    .join(&artifact)
                    .join(&version)
                    .join(format!("{artifact}-{version}.pom"))
            }) {
                Some(path) => match fs::read_to_string(&path) {
                    Ok(text) => (text, path),
                    Err(_) => break,
                },
                None => break,
            },
        };
        chain.push(text.clone());
        current = text;
        // A file's directory: the parent's own `relativePath` is from there.
        here = found.parent().unwrap_or(&here).to_path_buf();
    }
    let mut properties = BTreeMap::new();
    // The pom and each parent read, the nearest first.
    chain.iter().for_each(|text| {
        if let Some(block) = xml_block(text, "properties") {
            for (name, value) in xml_children(&block) {
                properties.entry(name).or_insert(value);
            }
        }
        if let Some(value) = xml_block(text, "version") {
            properties
                .entry("project.version".to_owned())
                .or_insert(value.trim().to_owned());
        }
    });
    let mut out = chain.join("\n");
    for _ in 0..3 {
        for (name, value) in &properties {
            out = out.replace(&format!("${{{name}}}"), value);
        }
    }
    out
}

/// The artifact a pom is: the first it names outside its own `<parent>`.
fn maven_artifact(pom: &str) -> Option<String> {
    let parent = xml_block(pom, "parent").unwrap_or_default();
    let own = xml_block(&pom.replacen(&parent, "", 1), "artifactId")?;
    Some(own.trim().to_owned())
}

/// The text inside the first `<name>...</name>`.
fn xml_block(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{name}>"))?;
    Some(text[start..start + end].to_owned())
}

/// The simple `<name>value</name>` children of a block.
fn xml_children(block: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = block;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else { break };
        let name = &rest[..close];
        if name.starts_with(['/', '!', '?']) || name.contains(char::is_whitespace) {
            rest = &rest[close + 1..];
            continue;
        }
        let end_tag = format!("</{name}>");
        let body = &rest[close + 1..];
        let Some(end) = body.find(&end_tag) else {
            break;
        };
        out.push((name.to_owned(), body[..end].trim().to_owned()));
        rest = &body[end + end_tag.len()..];
    }
    out
}

/// Maven's local repository: `settings.xml`'s `localRepository`, else
/// `~/.m2/repository`.
fn local_repository() -> Option<PathBuf> {
    local_repository_of(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")))
}

/// [`local_repository`] for the home directory `home`; none without one.
fn local_repository_of(home: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let m2 = PathBuf::from(home?).join(".m2");
    let configured = fs::read_to_string(m2.join("settings.xml"))
        .ok()
        .and_then(|text| xml_block(&text, "localRepository"))
        .map(|p| PathBuf::from(p.trim()));
    Some(configured.unwrap_or_else(|| m2.join("repository")))
}

const DEFAULT_LAUNCHER_VERSION: &str = "1.10.2";

/// The engine version matching a platform version: 1.N.P becomes 5.N.P.
fn engine_version_of_platform(platform: &str) -> String {
    // From JUnit 6 the platform and the engines share one version.
    match platform.strip_prefix("1.") {
        Some(rest) => format!("5.{rest}"),
        None => platform.to_owned(),
    }
}

/// `pom.xml` with the launcher among its test dependencies.
fn maven_with_launcher(pom: &str, platform: Option<String>) -> Option<String> {
    maven_with_test_artifacts(pom, &[LAUNCHER_ARTIFACT], platform)
}

/// The engine that runs JUnit 4 tests on the JUnit Platform.
///
/// A JUnit 4 suite is not a platform one and cannot be attributed as it
/// stands. Vintage is the platform's own answer: it discovers and runs exactly
/// the same JUnit 4 tests, through the lifecycle Supercov listens to. Adding
/// it to the copy turns a suite Supercov could only decline into one it can
/// measure, and the author's own build still runs JUnit 4 as before.
const VINTAGE_ARTIFACT: &str = "junit-vintage-engine";

fn maven_with_vintage(pom: &str, platform: Option<String>) -> Option<String> {
    maven_with_test_artifacts(pom, &[LAUNCHER_ARTIFACT, VINTAGE_ARTIFACT], platform)
}

fn maven_with_test_artifacts(
    pom: &str,
    artifacts: &[&str],
    platform: Option<String>,
) -> Option<String> {
    let missing = artifacts
        .iter()
        .filter(|artifact| !pom.contains(**artifact))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return None;
    }
    let dependency = missing
        .iter()
        .map(|artifact| {
            // Vintage is versioned with Jupiter, not with the platform: JUnit
            // numbers the engines 5.N and the platform 1.N, and asking for
            // vintage 1.N asks for something that was never published.
            let (group, version) = if **artifact == VINTAGE_ARTIFACT {
                (
                    "org.junit.vintage",
                    platform.as_deref().map(engine_version_of_platform),
                )
            } else {
                ("org.junit.platform", platform.clone())
            };
            let version = version
                .map(|version| format!("\n      <version>{version}</version>"))
                .unwrap_or_default();
            format!(
                "    <dependency>\n      <groupId>{group}</groupId>\n      <artifactId>{artifact}</artifactId>{version}\n      <scope>test</scope>\n    </dependency>\n"
            )
        })
        .collect::<String>();
    match project_dependencies_end(pom) {
        Some(at) => Some(format!("{}{dependency}{}", &pom[..at], &pom[at..])),
        // A project with no dependencies block of its own still needs one.
        None => pom.rfind("</project>").map(|at| {
            format!(
                "{}  <dependencies>\n{dependency}  </dependencies>\n{}",
                &pom[..at],
                &pom[at..]
            )
        }),
    }
}

/// What a module of a pom reads to run its tests on the class path.
const CLASS_PATH_PROPERTY: &str = "<surefire.useModulePath>false</surefire.useModulePath>";

/// What the user is told of it.
const ON_THE_CLASS_PATH: &str = "ran a named Java module's tests on the class path";

/// A pom whose tests run on the class path. Surefire patches the tests of a
/// module with a `module-info.java` into it, and Java reads the listener's
/// `META-INF/services` from no named module: Logback ran 206 tests and
/// recorded none. Nothing where the pom chooses a path itself.
fn maven_on_the_class_path(pom: &str) -> Option<String> {
    if pom.contains("useModulePath") {
        return None;
    }
    if let Some(at) = project_section_end(pom, "properties") {
        return Some(format!(
            "{}  {CLASS_PATH_PROPERTY}\n  {}",
            &pom[..at],
            &pom[at..]
        ));
    }
    let at = pom.rfind("</project>")?;
    Some(format!(
        "{}  <properties>\n    {CLASS_PATH_PROPERTY}\n  </properties>\n{}",
        &pom[..at],
        &pom[at..]
    ))
}

/// Where the project's own `<dependencies>` ends.
fn project_dependencies_end(pom: &str) -> Option<usize> {
    project_section_end(pom, "dependencies")
}

/// Where a section of the project's own ends, such as its `<dependencies>`.
///
/// Not simply the last one. A pom's `<dependencyManagement>` holds a
/// `<dependencies>` too, and so does every `<profile>` and every `<plugin>`;
/// a dependency added inside `<dependencyManagement>` is a version for
/// something else to ask for rather than something the project depends on, so
/// the module compiles exactly as it did before and the listener still cannot
/// find the API it implements. Depth is what tells them apart.
fn project_section_end(pom: &str, section: &str) -> Option<usize> {
    const NESTED: [&str; 4] = ["dependencyManagement", "profiles", "build", "reporting"];
    let bytes = pom.as_bytes();
    let mut depth = 0usize;
    let mut at = 0usize;
    while at < bytes.len() {
        let Some(open) = pom[at..].find('<') else {
            break;
        };
        let start = at + open;
        let Some(close) = pom[start..].find('>') else {
            break;
        };
        let tag = &pom[start + 1..start + close];
        at = start + close + 1;
        let name = tag.trim_start_matches('/').trim_end_matches('/').trim();
        let name = name.split_whitespace().next().unwrap_or_default();
        if NESTED.contains(&name) {
            if tag.starts_with('/') {
                depth = depth.saturating_sub(1);
            } else if !tag.ends_with('/') {
                depth += 1;
            }
        } else if name == section && tag.starts_with('/') && depth == 0 {
            return Some(start);
        }
    }
    None
}

/// Whether a Gradle script already puts the launcher where test *sources* can
/// see it.
///
/// Presence is not enough. Gradle 9 requires every project to declare the
/// launcher itself, and the configuration its own documentation recommends is
/// `testRuntimeOnly` — which puts the artifact on the classpath the tests run
/// with and not the one they compile against. A project following that advice
/// has the artifact and still cannot compile a listener, so the question is
/// which configuration declares it, not whether one does.
fn declares_launcher_for_compilation(build_file: &str) -> bool {
    // A block may be written on one line, its declarations apart by `;`.
    build_file.split(['\n', ';', '{', '}']).any(|declaration| {
        declaration.contains(LAUNCHER_ARTIFACT)
            && ["testImplementation", "testCompileOnly", "testApi"]
                .iter()
                .any(|configuration| declaration.contains(configuration))
    })
}

/// A Gradle build file with the launcher among its test dependencies, and
/// every JUnit 4 project moved onto the JUnit Platform.
///
/// Appended as its own `allprojects` block rather than edited into the
/// existing one: Gradle merges them, and finding the right brace in a Groovy
/// or Kotlin script by hand is the kind of parsing that works until it does
/// not.
///
/// `junit4` names the projects (by directory, relative to the root) whose
/// tests are JUnit 4. Gradle runs those through a framework of its own, which
/// no platform listener hears; Vintage runs exactly the same tests on the
/// platform, as Maven's copy already gets. Only a task still on Gradle's JUnit
/// 4 framework is switched, so one the build already put on the platform or on
/// TestNG keeps it.
fn gradle_with_launcher(
    build_file: &str,
    kotlin: bool,
    catalog: &str,
    junit4: &[String],
) -> Option<String> {
    let launcher = !declares_launcher_for_compilation(build_file);
    if !launcher && junit4.is_empty() {
        return None;
    }
    let platform = launcher_version(&format!("{build_file}\n{}", catalog_versions(catalog)));
    let coordinate = |group: &str, artifact: &str, version: Option<String>| match version {
        Some(version) => format!("{group}:{artifact}:{version}"),
        None => format!("{group}:{artifact}"),
    };
    // In the Kotlin DSL the typed accessors do not exist inside
    // `allprojects`, so the configurations are named as strings.
    let dependency = |indent: &str, configuration: &str, coordinate: String| {
        if kotlin {
            format!("{indent}\"{configuration}\"(\"{coordinate}\")\n")
        } else {
            format!("{indent}{configuration} '{coordinate}'\n")
        }
    };
    // `allprojects` rather than a bare `dependencies` block, because a
    // multi-project build compiles each subproject's test sources against that
    // subproject's own classpath and a declaration in the root reaches none of
    // them. Guarded by the java plugin so a root that only aggregates -- which
    // has no test source set and no configurations to add to -- is left alone.
    let mut body = String::new();
    if launcher {
        // The version is a preference: the launcher goes with the JUnit the
        // build ends up with, which a rule of its own may have lowered from
        // what its files say.
        let declared = dependency(
            "            ",
            "testImplementation",
            coordinate("org.junit.platform", LAUNCHER_ARTIFACT, None),
        );
        let declared = match &platform {
            Some(version) if kotlin => {
                format!(
                    "{} {{ version {{ prefer(\"{version}\") }} }}\n",
                    declared.trim_end()
                )
            }
            Some(version) => {
                let declared =
                    declared
                        .trim_end()
                        .replacen("testImplementation '", "testImplementation('", 1);
                format!("{declared}) {{ version {{ prefer '{version}' }} }}\n")
            }
            None => declared,
        };
        body.push_str("        dependencies {\n");
        body.push_str(&declared);
        body.push_str("        }\n");
    }
    if !junit4.is_empty() {
        let test_tasks = if kotlin {
            "tasks.withType<Test>().configureEach"
        } else {
            "tasks.withType(Test).configureEach"
        };
        body.push_str(&format!(
            "        if ({GRADLE_DIRECTORY} in {}) {{\n",
            gradle_list(junit4, kotlin)
        ));
        body.push_str("            dependencies {\n");
        // Vintage is versioned with Jupiter, not with the platform.
        body.push_str(&dependency(
            "                ",
            "testRuntimeOnly",
            coordinate(
                "org.junit.vintage",
                VINTAGE_ARTIFACT,
                platform.as_deref().map(engine_version_of_platform),
            ),
        ));
        body.push_str("            }\n");
        // Unconditionally: these projects are on neither TestNG nor the
        // platform, and Gradle 8 finalizes a task's framework when its
        // options are read, so a check of `options` would refuse the switch.
        body.push_str(&format!(
            "            {test_tasks} {{\n                useJUnitPlatform()\n            }}\n"
        ));
        body.push_str("        }\n");
    }
    let plugin = if kotlin { "\"java\"" } else { "'java'" };
    Some(format!(
        "{build_file}\n// Added by Supercov: the JUnit Platform listener that attributes coverage\n// to each test is compiled from each project's own test sources, and the\n// launcher API it implements is on the test runtime classpath but not the\n// compile one. JUnit 4 tests run on the platform through Vintage.\nallprojects {{\n    plugins.withId({plugin}) {{\n{body}    }}\n}}\n"
    ))
}

/// A project's directory relative to its build's root, in a Gradle script of
/// either dialect: with forward slashes on every OS, as Supercov has it.
const GRADLE_DIRECTORY: &str =
    "rootDir.toPath().relativize(projectDir.toPath()).toString().replace('\\\\', '/')";

/// Projects by their [`GRADLE_DIRECTORY`], as a list in a Gradle script.
fn gradle_list(projects: &[String], kotlin: bool) -> String {
    let quoted = projects
        .iter()
        // The root is `.` to Supercov and the empty path to Gradle.
        .map(|project| if project == "." { "" } else { project })
        .map(|project| format!("\"{project}\""))
        .collect::<Vec<_>>()
        .join(", ");
    if kotlin {
        format!("listOf<String>({quoted})")
    } else {
        format!("[{quoted}]")
    }
}

/// Keeps Kotlin's own annotations and assertions (`kotlin.test`) on JUnit 4 in
/// `projects`, whose JUnit 4 tests run on the platform in the copy. Kotlin's
/// plugin gives a module the variant for what its test task runs on, which
/// would be Jupiter's then: a class with JUnit 4's rules would run without
/// them, and one that imports JUnit 4 would not compile.
fn gradle_kotlin_test(kotlin: bool, projects: &[String]) -> String {
    let template = if kotlin {
        GRADLE_KOTLIN_TEST_KOTLIN
    } else {
        GRADLE_KOTLIN_TEST_GROOVY
    };
    template
        .replace("DIRECTORY", GRADLE_DIRECTORY)
        .replace("PROJECTS", &gradle_list(projects, kotlin))
}

const GRADLE_KOTLIN_TEST_KOTLIN: &str = r#"
// Added by Supercov: Kotlin's own test annotations and assertions stay the
// ones on JUnit 4, where Kotlin's plugin would pick the ones on Jupiter.
allprojects {
    if (DIRECTORY in PROJECTS) {
        configurations.matching { it.name == "testImplementation" || it.name == "jvmTestImplementation" }.configureEach {
            project.dependencies.add(name, "org.jetbrains.kotlin:kotlin-test-junit")
        }
        configurations.configureEach {
            resolutionStrategy.capabilitiesResolution.withCapability("org.jetbrains.kotlin:kotlin-test-framework-impl") {
                candidates.find { "kotlin-test-junit:" in it.id.displayName }?.let { select(it) }
            }
        }
    }
}
"#;

const GRADLE_KOTLIN_TEST_GROOVY: &str = r#"
// Added by Supercov: Kotlin's own test annotations and assertions stay the
// ones on JUnit 4, where Kotlin's plugin would pick the ones on Jupiter.
allprojects {
    if (DIRECTORY in PROJECTS) {
        configurations.matching { it.name == 'testImplementation' || it.name == 'jvmTestImplementation' }.configureEach {
            project.dependencies.add(it.name, 'org.jetbrains.kotlin:kotlin-test-junit')
        }
        configurations.configureEach {
            resolutionStrategy.capabilitiesResolution.withCapability('org.jetbrains.kotlin:kotlin-test-framework-impl') {
                def named = candidates.find { it.id.displayName.contains('kotlin-test-junit:') }
                if (named != null) {
                    select(named)
                }
            }
        }
    }
}
"#;

/// What a Kotlin Multiplatform module needs for Supercov's Java beside its
/// Kotlin for the JVM, in the build's script: what [`gradle_with_launcher`]
/// adds, in the configurations such a module has instead. `junit4` names the
/// modules whose tests are JUnit 4, by directory.
///
/// The configurations are added to as they are made: a module makes them when
/// it declares its JVM target, after its plugin is applied. Kotlin before
/// 2.1.20 compiles the Java of a target only where that is asked for, and an
/// Android module refuses it.
fn gradle_multiplatform(kotlin: bool, platform: Option<&str>, junit4: &[String]) -> String {
    let coordinate = |group: &str, artifact: &str, version: Option<String>| {
        let version = version.map_or(String::new(), |version| format!(":{version}"));
        format!("{group}:{artifact}{version}")
    };
    let launcher = coordinate(
        "org.junit.platform",
        LAUNCHER_ARTIFACT,
        platform.map(str::to_owned),
    );
    let vintage = coordinate(
        "org.junit.vintage",
        VINTAGE_ARTIFACT,
        platform.map(engine_version_of_platform),
    );
    let template = if kotlin {
        GRADLE_MULTIPLATFORM_KOTLIN
    } else {
        GRADLE_MULTIPLATFORM_GROOVY
    };
    template
        .replace("LAUNCHER", &launcher)
        .replace("VINTAGE", &vintage)
        .replace("DIRECTORY", GRADLE_DIRECTORY)
        .replace("JUNIT4", &gradle_list(junit4, kotlin))
}

const GRADLE_MULTIPLATFORM_KOTLIN: &str = r#"
// Added by Supercov: the same for a Kotlin Multiplatform module's JVM target.
allprojects {
    plugins.withId("org.jetbrains.kotlin.multiplatform") {
        configurations.matching { it.name == "jvmTestImplementation" }.configureEach {
            project.dependencies.add(name, "LAUNCHER")
        }
        val plugin = plugins.getPlugin("org.jetbrains.kotlin.multiplatform")
        val version = plugin.javaClass.getMethod("getPluginVersion").invoke(plugin).toString().substringBefore('-')
        if (org.gradle.util.GradleVersion.version(version) < org.gradle.util.GradleVersion.version("2.1.20")) {
            val extension = extensions.getByName("kotlin")
            @Suppress("UNCHECKED_CAST")
            val targets = extension.javaClass.getMethod("getTargets").invoke(extension) as DomainObjectCollection<Named>
            targets.all {
                if (name == "jvm" && !plugins.hasPlugin("com.android.base")) {
                    javaClass.getMethod("withJava").invoke(this)
                }
            }
        }
        if (DIRECTORY in JUNIT4) {
            configurations.matching { it.name == "jvmTestRuntimeOnly" }.configureEach {
                project.dependencies.add(name, "VINTAGE")
            }
            tasks.withType<Test>().configureEach {
                useJUnitPlatform()
            }
        }
    }
}
"#;

const GRADLE_MULTIPLATFORM_GROOVY: &str = r#"
// Added by Supercov: the same for a Kotlin Multiplatform module's JVM target.
allprojects {
    plugins.withId('org.jetbrains.kotlin.multiplatform') {
        configurations.matching { it.name == 'jvmTestImplementation' }.configureEach {
            project.dependencies.add(it.name, 'LAUNCHER')
        }
        def version = plugins.getPlugin('org.jetbrains.kotlin.multiplatform').pluginVersion.toString().split('-')[0]
        if (org.gradle.util.GradleVersion.version(version) < org.gradle.util.GradleVersion.version('2.1.20')) {
            extensions.getByName('kotlin').targets.all { target ->
                if (target.name == 'jvm' && !plugins.hasPlugin('com.android.base')) {
                    target.withJava()
                }
            }
        }
        if (DIRECTORY in JUNIT4) {
            configurations.matching { it.name == 'jvmTestRuntimeOnly' }.configureEach {
                project.dependencies.add(it.name, 'VINTAGE')
            }
            tasks.withType(Test).configureEach {
                useJUnitPlatform()
            }
        }
    }
}
"#;

/// A version catalog's JUnit entries in the form the build files use:
/// `junit-bom` when it names the BOM, and
/// `org.junit.jupiter:junit-jupiter:<version>` with `version.ref` resolved.
fn catalog_versions(catalog: &str) -> String {
    let versions = catalog
        .split("[versions]")
        .nth(1)
        .map(|rest| rest.split("\n[").next().unwrap_or(""))
        .unwrap_or("")
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((
                key.trim().to_owned(),
                value.trim().trim_matches('"').to_owned(),
            ))
        })
        .collect::<BTreeMap<_, _>>();
    let mut out = String::new();
    for line in catalog.lines().filter(|l| l.contains("org.junit")) {
        let quoted = |key: &str| {
            line.split(key)
                .nth(1)
                .and_then(|r| r.split('"').nth(1))
                .map(str::to_owned)
        };
        let version = quoted("version.ref")
            .and_then(|key| versions.get(&key).cloned())
            .or_else(|| quoted("version ="))
            .or_else(|| quoted("version="))
            // `"org.junit:junit-bom:5.13.4"`
            .or_else(|| {
                let coordinate = line.split('"').nth(1).unwrap_or_default();
                coordinate.splitn(3, ':').nth(2).map(str::to_owned)
            });
        if line.contains("junit-bom") {
            out.push_str(&format!(
                "org.junit:junit-bom:{}\n",
                version.unwrap_or_default()
            ));
        } else if let Some(version) = version.filter(|_| line.contains("org.junit.jupiter")) {
            out.push_str(&format!("org.junit.jupiter:junit-jupiter:{version}\n"));
        }
    }
    out
}

/// Kotlin's Gradle plugin fails a module whose Kotlin and Java compile for
/// different JVM versions, once it has any Java: a module with none passes
/// until the copy adds Supercov's own. The copy's `gradle.properties` turns
/// that check off, where a Gradle project has Kotlin.
fn ignores_jvm_target_mismatch(
    workspace: &Path,
    build: JvmBuild,
    files: &crate::jvm_project::JvmFiles,
) -> Result<bool, String> {
    let kotlin = files
        .sources
        .iter()
        .chain(&files.tests)
        .any(|(file, _)| file.ends_with(".kt"));
    if build != JvmBuild::Gradle || !kotlin {
        return Ok(false);
    }
    let path = workspace.join("gradle.properties");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    // fault-site: jvm-run.instrument-workspace.jvm-target
    write(
        &path,
        &format!("{existing}\nkotlin.jvm.target.validation.mode=ignore\n"),
    )?;
    Ok(true)
}

/// What relaxing one build file's warning policy changed, each said once
/// however many build files changed it. Switching a static analyser off is
/// named separately: it is a bigger thing than not failing on a warning, and
/// the user should hear it said rather than work it out.
fn note_relaxations(existing: &str, updated: &str, relaxed: &mut Vec<&'static str>) {
    let fail_on_warning = "<failOnWarning>false</failOnWarning>";
    let warnings = updated.contains(fail_on_warning) != existing.contains(fail_on_warning)
        || existing.contains("-Werror") && !updated.contains("-Werror");
    let error_prone =
        existing.contains("Xplugin:ErrorProne") && !updated.contains("Xplugin:ErrorProne");
    let incremental = existing.contains(KOTLIN_INCREMENTAL) != updated.contains(KOTLIN_INCREMENTAL);
    for (changed, note) in [
        (incremental, "compiled all Kotlin in one go"),
        (warnings, "stopped the build failing on warnings"),
        (error_prone, "switched Error Prone off"),
    ] {
        if changed && !relaxed.contains(&note) {
            relaxed.push(note);
        }
    }
}

/// What turns on the incremental Kotlin compiler in a pom.
const KOTLIN_INCREMENTAL: &str = "<kotlin.compiler.incremental>true<";

/// A build file with its warnings-as-errors policy relaxed.
///
/// A project is free to fail its build on any warning, and several good ones
/// do. The instrumented copy contains code that project never wrote and never
/// agreed a style for, so its own policy would reject it -- gson's Error Prone
/// configuration rejects a fully-qualified name, and nothing Supercov can emit
/// satisfies every such rule. The Rust frontend caps lints for the same reason
/// and in the same place: the copy, never the tree the author keeps.
///
/// Only the escalation is removed. The warnings are still emitted, the
/// compiler still compiles exactly what it would have, and the author's own
/// build is untouched.
fn without_warnings_as_errors(build_file: &str) -> Option<String> {
    let mut updated = build_file.to_owned();
    for (from, to) in [
        (
            "<failOnWarning>true</failOnWarning>",
            "<failOnWarning>false</failOnWarning>",
        ),
        (
            "<failOnWarnings>true</failOnWarnings>",
            "<failOnWarnings>false</failOnWarnings>",
        ),
        ("<arg>-Werror</arg>", ""),
        ("<compilerArgument>-Werror</compilerArgument>", ""),
        ("options.compilerArgs << '-Werror'", ""),
        ("allWarningsAsErrors = true", "allWarningsAsErrors = false"),
        // Maven's incremental Kotlin compiler takes what the copy brought of
        // the last build for sources of its own: "Conflicting overloads".
        (KOTLIN_INCREMENTAL, "<kotlin.compiler.incremental>false<"),
    ] {
        updated = updated.replace(from, to);
    }
    updated = without_error_prone(&updated);
    (updated != build_file).then_some(updated)
}

/// The same build file with Error Prone switched off.
///
/// Relaxing warnings is not enough on its own: Error Prone has checks that
/// fail at error severity, and some are about the shape of a method rather
/// than its meaning — an `@InlineMe` method must hold exactly one statement,
/// and a probe makes two. No instrumentation can satisfy a rule like that,
/// because the rule is about source the author wrote and the copy holds source
/// they did not.
///
/// Switching the analyser off in the copy costs nothing: it says nothing about
/// whether the tests pass, and the author's own build still runs it in full.
fn without_error_prone(build_file: &str) -> String {
    let Some(start) = build_file.find("<arg>-Xplugin:ErrorProne") else {
        return build_file.to_owned();
    };
    let Some(end) = build_file[start..].find("</arg>") else {
        return build_file.to_owned();
    };
    let mut updated = build_file.to_owned();
    updated.replace_range(start..start + end + "</arg>".len(), "");
    updated
}

/// Whether a Gradle build names Error Prone's plugin, in its root's script or
/// its version catalog.
fn names_error_prone(workspace: &Path) -> bool {
    [
        "build.gradle.kts",
        "build.gradle",
        "gradle/libs.versions.toml",
    ]
    .iter()
    .filter_map(|name| fs::read_to_string(workspace.join(name)).ok())
    .any(|text| {
        ["net.ltgt.errorprone", "gradle-errorprone-plugin"]
            .iter()
            .any(|name| text.contains(name))
    })
}

/// What makes a Gradle build run its tests each time it is started.
///
/// Gradle skips a test task it finds up to date, or takes its result from the
/// build cache, and a test that does not run records nothing: a run that
/// measured half a suite without saying so is worse than one that took
/// longer. A program the build starts itself (`JavaExec`) may run tests as
/// well: JUnit's own launcher, a tool that drives it. Every other task runs
/// where something changed, as in the project's own build. Said in the
/// build's script, it holds however the command starts Gradle, through
/// `make` or a script too; `--rerun-tasks`, which the command was given
/// before, compiled every source again on every run, 25.4 s for kotlinpoet's
/// tests where its own build took 14.9.
///
/// Maven's lifecycle runs Surefire every time, and Ant's `<junit>` whenever
/// its target runs: neither needs this.
fn gradle_tests_always_run(kotlin: bool) -> String {
    let tasks = |class: &str| {
        let class = if kotlin {
            format!("<{class}>()")
        } else {
            format!("({class})")
        };
        format!(
            "    tasks.withType{class}.configureEach {{\n        outputs.upToDateWhen {{ false }}\n    }}\n"
        )
    };
    format!(
        "\n// Added by Supercov: a test task Gradle finds up to date runs no test, and a\n// test that does not run records no coverage.\nallprojects {{\n{}{}}}\n{}",
        tasks("org.gradle.api.tasks.testing.Test"),
        tasks("org.gradle.api.tasks.JavaExec"),
        java_compiles_in_the_copy(kotlin),
    )
}

/// What lets the copy's Java compile. Set once every script has run, so that
/// it is the last word.
///
/// A Kotlin module that targets an older JVM than its JDK may set the target
/// of its Java tasks alone, which nothing minds while it has no Java, and
/// `javac` refuses a source level above the target. Nothing is left of that to
/// do as the task starts, which the configuration cache would refuse.
///
/// And a build that fails on any warning would fail on one about Supercov's
/// own code, as [`without_warnings_as_errors`] says, and Error Prone goes for
/// what [`without_error_prone`] says. A plugin of the build may add either as
/// well as a script, and through an argument provider: what one gives is
/// known, and may be asked for, only as the task runs.
fn java_compiles_in_the_copy(kotlin: bool) -> &'static str {
    if kotlin {
        GRADLE_JAVA_KOTLIN
    } else {
        GRADLE_JAVA_GROOVY
    }
}

const GRADLE_JAVA_KOTLIN: &str = r#"gradle.projectsEvaluated {
    allprojects {
        tasks.withType<org.gradle.api.tasks.compile.JavaCompile>().configureEach {
            if (org.gradle.api.JavaVersion.toVersion(sourceCompatibility) > org.gradle.api.JavaVersion.toVersion(targetCompatibility)) {
                sourceCompatibility = targetCompatibility
            }
            options.compilerArgs = options.compilerArgs.filterNot { it == "-Werror" || it.startsWith("-Xplugin:ErrorProne") }
            if (options.compilerArgumentProviders.isNotEmpty()) {
                doFirst {
                    val providers = (this as org.gradle.api.tasks.compile.JavaCompile).options.compilerArgumentProviders
                    val given = providers.toList()
                    providers.clear()
                    given.forEach { one ->
                        providers.add(org.gradle.process.CommandLineArgumentProvider { one.asArguments().filterNot { it == "-Werror" || it.startsWith("-Xplugin:ErrorProne") } })
                    }
                }
            }
        }
    }
}
"#;

const GRADLE_JAVA_GROOVY: &str = r#"gradle.projectsEvaluated {
    allprojects {
        tasks.withType(org.gradle.api.tasks.compile.JavaCompile).configureEach {
            if (org.gradle.api.JavaVersion.toVersion(sourceCompatibility) > org.gradle.api.JavaVersion.toVersion(targetCompatibility)) {
                sourceCompatibility = targetCompatibility
            }
            options.compilerArgs = options.compilerArgs.findAll { !(it.toString() ==~ /-Werror|-Xplugin:ErrorProne.*/) }
            if (!options.compilerArgumentProviders.isEmpty()) {
                doFirst { task ->
                    def providers = task.options.compilerArgumentProviders
                    def given = providers.collect()
                    providers.clear()
                    given.each { one ->
                        providers.add({ one.asArguments().findAll { !(it.toString() ==~ /-Werror|-Xplugin:ErrorProne.*/) } } as org.gradle.process.CommandLineArgumentProvider)
                    }
                }
            }
        }
    }
}
"#;

/// The Gradle builds a project's modules with tests belong to, by directory:
/// the project's own, `.`, and each one below it, an included build or
/// `buildSrc`. A build's root script reaches the projects of that build
/// alone.
fn gradle_builds(workspace: &Path, modules: &[JvmModule]) -> BTreeSet<String> {
    let below = modules
        .iter()
        .filter(|module| module.has_tests)
        .flat_map(|module| {
            module
                .directory
                .match_indices('/')
                .map(|(end, _)| &module.directory[..end])
                .chain([module.directory.as_str()])
        })
        .filter(|directory| {
            directory
                .rsplit('/')
                .next()
                .is_some_and(|name| name == "buildSrc")
                || ["settings.gradle", "settings.gradle.kts"]
                    .iter()
                    .any(|name| workspace.join(directory).join(name).is_file())
        });
    [".".to_owned()]
        .into_iter()
        .chain(below.map(str::to_owned))
        .collect()
}

/// Beside Gradle's saved configuration in a copy: the copy that saved it.
const CONFIGURATION_OWNER: &str = ".gradle/supercov-configuration";

/// Leaves a Gradle build of the copy the configuration it saved itself, and
/// none another directory did. Gradle's configuration cache holds every path
/// in full and is taken up again wherever it is found, so with the project's
/// own the copy's build ran the tests in the project, where nothing is
/// measured, and took every file for up to date.
fn keep_own_configuration(workspace: &Path, build: &str) -> Result<(), String> {
    let directory = workspace.join(build);
    let owner = directory.join(CONFIGURATION_OWNER);
    let this = workspace.to_string_lossy();
    if fs::read_to_string(&owner).is_ok_and(|owner| owner == this) {
        return Ok(());
    }
    let saved = directory.join(".gradle/configuration-cache");
    if saved.exists() {
        // fault-site: jvm-run.keep-own-configuration.remove
        fs::remove_dir_all(&saved).map_err(|error| format!("{}: {error}", saved.display()))?;
    }
    // fault-site: jvm-run.keep-own-configuration.write
    write(&owner, &this)
}

/// The root script of one of a project's Gradle builds, as the copy has it.
struct GradleScript {
    /// Where it is, relative to the copy.
    name: String,
    text: String,
    /// Whether the launcher, or Vintage, was added to it.
    launcher: bool,
    vintage: bool,
}

const GRADLE_INIT: &str = ".supercov/init.gradle";

/// A direct wrapper invocation in the root build can take an init script.
/// Keep the build-file path for shells, other build roots, and commands
/// whose own init scripts may need to run first.
fn accepts_gradle_init(command: &[String]) -> bool {
    command.first().is_some_and(|word| word == "./gradlew")
        && !command.iter().any(|word| {
            [
                "-p",
                "-b",
                "-c",
                "-I",
                "--project-dir",
                "--build-file",
                "--settings-file",
                "--init-script",
            ]
            .iter()
            .any(|option| word.starts_with(option))
        })
}

fn with_gradle_init(mut command: Vec<String>, scripts: &[String]) -> Vec<String> {
    if scripts.iter().any(|name| name == GRADLE_INIT) {
        command.splice(1..1, ["--init-script".to_owned(), GRADLE_INIT.to_owned()]);
    }
    command
}

/// The root script of `build`, one of [`gradle_builds`], with what the
/// listeners of its modules need and its tests always run. `tested` are the
/// project's modules whose tests a listener is compiled with.
fn gradle_script(
    workspace: &Path,
    build: &str,
    tested: &[&JvmModule],
    direct: bool,
) -> GradleScript {
    let directory = workspace.join(build);
    let own = tested
        .iter()
        .filter_map(|module| {
            within_build(build, &module.directory)
                .map(|inside| (inside, module.multiplatform, module.frameworks))
        })
        .collect::<Vec<_>>();
    // A module on TestNG as well keeps Gradle's TestNG framework: its own
    // listener attributes it.
    let on_junit4 = |chosen: &dyn Fn(bool, Frameworks) -> bool| {
        own.iter()
            .filter(|(_, multiplatform, frameworks)| {
                frameworks.junit4 && !frameworks.testng && chosen(*multiplatform, *frameworks)
            })
            .map(|(inside, ..)| inside.clone())
            .collect::<Vec<_>>()
    };
    let junit4 = on_junit4(&|multiplatform, _| !multiplatform);
    let listened = |of: bool| {
        own.iter().any(|(_, multiplatform, frameworks)| {
            *multiplatform == of && (frameworks.platform || frameworks.junit4)
        })
    };
    // A build whose root holds only its settings, each project with a build
    // file of its own, gets a root build file in the copy: Gradle reads one
    // there as well, and the `allprojects` block reaches every project from
    // it.
    let name = ["build.gradle.kts", "build.gradle"]
        .into_iter()
        .find(|name| directory.join(name).is_file())
        .unwrap_or(if directory.join("settings.gradle.kts").is_file() {
            "build.gradle.kts"
        } else {
            "build.gradle"
        });
    // Appending to the root Kotlin script makes Gradle recompile it and
    // invalidates compiled accessors. Use the same Groovy rules as a
    // build.gradle project, scoped to this build, outside the user's script.
    let init = direct && build == "." && name.ends_with(".kts");
    let kotlin = name.ends_with(".kts") && !init;
    let existing = fs::read_to_string(directory.join(name)).unwrap_or_default();
    // The build's own version catalog, or the one it shares with the project.
    let catalog = [directory.as_path(), workspace]
        .iter()
        .find_map(|root| fs::read_to_string(root.join("gradle/libs.versions.toml")).ok())
        .unwrap_or_default();
    let with_launcher = listened(false)
        .then(|| gradle_with_launcher(&existing, kotlin, &catalog, &junit4))
        .flatten();
    let mut launcher = with_launcher.is_some();
    let mut vintage = launcher && !junit4.is_empty();
    let mut text = with_launcher.unwrap_or_else(|| existing.clone());
    if listened(true) {
        let junit4 = on_junit4(&|multiplatform, _| multiplatform);
        let platform = launcher_version(&format!("{existing}\n{}", catalog_versions(&catalog)));
        text.push_str(&gradle_multiplatform(kotlin, platform.as_deref(), &junit4));
        launcher = true;
        vintage |= !junit4.is_empty();
    }
    let kotlin_test = on_junit4(&|_, frameworks| frameworks.kotlin_test);
    if !kotlin_test.is_empty() {
        text.push_str(&gradle_kotlin_test(kotlin, &kotlin_test));
    }
    text.push_str(&gradle_tests_always_run(kotlin));
    // A directory below the root with settings of its own may be a project of
    // the build around it, whose script says this already.
    if build != "." {
        let added = text.split_off(existing.len());
        text.push_str(&format!("\nif (project == rootProject) {{{added}}}\n"));
    }
    if init {
        let added = &text[existing.len()..];
        return GradleScript {
            name: GRADLE_INIT.into(),
            text: format!("if (gradle.parent == null) {{{added}}}\n"),
            launcher,
            vintage,
        };
    }
    GradleScript {
        name: if build == "." {
            name.to_owned()
        } else {
            format!("{build}/{name}")
        },
        text,
        launcher,
        vintage,
    }
}

/// `module`'s directory relative to `build`, one of [`gradle_builds`], when
/// the build holds it.
fn within_build(build: &str, module: &str) -> Option<String> {
    if build == "." {
        return Some(module.to_owned());
    }
    let inside = module.strip_prefix(build)?;
    if inside.is_empty() {
        return Some(".".to_owned());
    }
    inside.strip_prefix('/').map(str::to_owned)
}

/// Whether the command starts Maven itself.
fn starts_maven(command: &[String]) -> bool {
    command
        .iter()
        .any(|token| matches!(token.as_str(), "mvn" | "mvnw" | "maven") || token.ends_with("/mvnw"))
}

/// One module of the build, and where its evidence lands.
///
/// A single-project build has exactly one of these, rooted at the workspace.
/// A multi-module build has one per module, because each module compiles only
/// its own source set and forks its own JVM to run its tests: a runtime
/// written once at the top would be invisible to every module, and one
/// evidence path shared by every module's JVM would be overwritten by
/// whichever finished last.
#[derive(Debug, Clone)]
struct JvmModule {
    /// Relative to the workspace, `/`-separated; `.` for the build root.
    directory: String,
    /// Where this module's JVMs write. A directory rather than a file: a build
    /// may fork more than one to run tests in parallel, and each writes under
    /// a name of its own so none overwrites another.
    evidence: PathBuf,
    has_tests: bool,
    /// Kotlin Multiplatform: what is built for the JVM alone is in
    /// `src/jvmMain` and `src/jvmTest`.
    multiplatform: bool,
    frameworks: Frameworks,
}

impl JvmModule {
    fn main(&self) -> &'static str {
        if self.multiplatform {
            "jvmMain"
        } else {
            "main"
        }
    }

    fn test(&self) -> &'static str {
        if self.multiplatform {
            "jvmTest"
        } else {
            "test"
        }
    }
}

struct InstrumentedWorkspace {
    project: PreparedJvmProject,
    build: JvmBuild,
    modules: Vec<JvmModule>,
    /// Which file declared each test class, so a result can point at a source.
    declared_in: BTreeMap<String, String>,
    /// The build files the launcher dependency was added to.
    added_launcher: Vec<String>,
    /// The Gradle scripts told to run every test task again.
    reruns_tests: Vec<String>,
    /// Modules whose own configuration asked for parallel execution and had it
    /// turned off in the copy, so the user hears that their suite ran a
    /// different way rather than discovering it from a test that now hangs.
    serialised: BTreeSet<String>,
    /// Modules left running their tests at once, where what overlaps cannot be
    /// credited to either test that produced it.
    concurrent: BTreeSet<String>,
    /// Whether a JUnit 4 module was given the engine that runs it on the
    /// platform, so the user hears that their suite ran a different way.
    added_vintage: bool,
    /// What had to be relaxed in the copy's build files for instrumented code
    /// to compile, named so the user knows rather than infers.
    relaxed: Vec<&'static str>,
    /// The checks the build runs over every source file (a license header,
    /// a style) that the copy's code would fail, and the properties that
    /// skip them.
    source_checks: Vec<(&'static str, &'static [&'static str])>,
    /// Modules Supercov instrumented but cannot attribute, and why they were
    /// left without a listener rather than broken by one.
    unmeasurable: Vec<String>,
    /// Modules whose tests are a named JPMS module, which cannot take a listener.
    modular: Vec<String>,
}

/// The class a test's reported name belongs to, as JUnit names it:
/// `CalculatorTest#zeroIsNamed()`, or a DSL framework's own wording.
fn class_of(test_name: &str) -> Option<&str> {
    test_name.split('#').next().filter(|name| !name.is_empty())
}

/// The test file that declares a class the framework named in full
/// (`com.example.FooTest`, `com.example.FooTest$Nested`): the file whose path
/// ends in the class's package path, else the only one with its name.
///
/// Keyed on the bare file name alone, no reported class ever matched -- JUnit
/// names classes in full -- so no JVM test had a file, and `tests affected`
/// had no tests to answer about.
fn declaring_file(declared_in: &BTreeMap<String, String>, class: &str) -> Option<String> {
    let top = class.split('$').next().unwrap_or(class);
    let path = top.replace('.', "/");
    let simple = top.rsplit('.').next().unwrap_or(top);
    let by_path = declared_in.values().find(|file| {
        file.rsplit_once('.').is_some_and(|(stem, _)| {
            stem.ends_with(&path) && stem[..stem.len() - path.len()].ends_with('/') || stem == path
        })
    });
    by_path.or_else(|| declared_in.get(simple)).cloned()
}

/// The Kotlin Multiplatform modules among a project's, by directory: their
/// source sets are named for the targets that share them.
fn multiplatform_modules(files: &crate::jvm_project::JvmFiles) -> BTreeSet<String> {
    files
        .sources
        .iter()
        .chain(&files.tests)
        .filter(|(file, _)| {
            matches!(
                source_set_of(file),
                Some("commonMain" | "jvmMain" | "commonTest" | "jvmTest")
            )
        })
        .map(|(file, _)| module_of(file))
        .collect()
}

fn instrument_workspace(
    workspace: &Path,
    evidence_directory: &Path,
    command: &[String],
    exact_attribution: bool,
    roots: Option<&crate::source_discovery::ExplicitSourceRoots>,
    strong: Option<&StrongWorkspace>,
) -> Result<InstrumentedWorkspace, String> {
    prepare_jvm_project(workspace, command, roots).and_then(|project| {
        instrument_prepared(
            workspace,
            evidence_directory,
            command,
            exact_attribution,
            project,
            strong,
        )
    })
}

/// [`instrument_workspace`] of a project already prepared.
fn instrument_prepared(
    workspace: &Path,
    evidence_directory: &Path,
    command: &[String],
    exact_attribution: bool,
    mut project: PreparedJvmProject,
    strong: Option<&StrongWorkspace>,
) -> Result<InstrumentedWorkspace, String> {
    let build = detect_build(workspace, command);

    // A strong copy holds no probe: each file with a mutant the pass runs
    // holds its switches, and every other file is as written.
    if let Some(strong) = strong {
        for (relative, instrumented) in &mut project.instrumented {
            *instrumented = match strong.switched.get(relative) {
                Some(switched) => switched.clone(),
                // fault-site: jvm-run.instrument-workspace.read-unswitched
                None => fs::read_to_string(workspace.join(relative.as_str()))
                    .map_err(|error| format!("{relative}: {error}"))?,
            };
        }
        project.probes.clear();
        project.decision_widths.clear();
    }
    for (relative, instrumented) in &project.instrumented {
        write(&workspace.join(relative), instrumented)?;
    }
    for file in kotlin_helper_files(project.instrumented.iter().map(|(file, text)| (file, text))) {
        // fault-site: jvm-run.instrument-workspace.kotlin-conditions
        write(&workspace.join(file), KOTLIN_CONDITIONS_SOURCE)?;
    }

    if strong.is_some() {
        project.value_sites.clear();
        project.mutants = None;
    }
    let probe_count = project
        .probes
        .keys()
        .chain(project.value_sites.keys())
        .max()
        .map_or(0, |highest| *highest as usize + 1);
    if build == JvmBuild::Ant {
        return instrument_ant(
            workspace,
            evidence_directory,
            project,
            probe_count,
            strong.is_some(),
        );
    }

    // Which frameworks a module runs is a question about that module. A
    // repository can hold a JUnit 4 module beside a JUnit 5 one, and asking
    // the whole tree at once answers neither: the platform listener would go
    // into the JUnit 4 module, where it cannot work, and the launcher with it,
    // where it makes the build choose a provider that finds no engine.
    //
    // Asked before a build file is rewritten: once the root's names the
    // launcher, every module reads as one on the platform.
    let catalog = version_catalog(workspace);
    let frameworks_of = |directory: &str| -> Frameworks {
        let names = ["pom.xml", "build.gradle.kts", "build.gradle"];
        let mut text = names
            .iter()
            .find_map(|name| fs::read_to_string(workspace.join(name)).ok())
            .unwrap_or_default();
        let own = names
            .iter()
            .find_map(|name| fs::read_to_string(workspace.join(directory).join(name)).ok());
        if let Some(own) = own {
            text.push('\n');
            text.push_str(&own);
        }
        let imported = std::cell::LazyCell::new(|| {
            project
                .files
                .tests
                .iter()
                .filter(|(file, _)| module_of(file) == directory)
                .filter_map(|(file, _)| fs::read_to_string(workspace.join(file)).ok())
                .flat_map(|text| imports(&text).map(str::to_owned).collect::<Vec<_>>())
                .collect::<BTreeSet<_>>()
        });
        let text = with_catalog(&text, &catalog);
        let found = frameworks(&text)
            // A build can name Kotest without its runner (a bundle of the
            // catalog, a plugin of its own); its tests say whether they are
            // Kotest's.
            .filter(|_| {
                !(text.contains("kotest")
                    && imported
                        .iter()
                        .any(|name| name.starts_with("io.kotest.core.")))
            })
            .or_else(|| {
                imported_frameworks(&imported, || {
                    build != JvmBuild::Gradle || asks_for_the_platform(workspace, &project.files)
                })
            })
            .unwrap_or(ON_THE_PLATFORM);
        let kotlin_test = || {
            ["kotlin-test", "kotlin(\"test"]
                .iter()
                .any(|name| text.contains(name))
                || imported.iter().any(|name| name.starts_with("kotlin.test."))
        };
        Frameworks {
            kotlin_test: found.junit4 && build == JvmBuild::Gradle && kotlin_test(),
            ..found
        }
    };
    let mut unmeasurable: Vec<String> = Vec::new();
    let mut modular: Vec<String> = Vec::new();

    // One entry per module that has a main or a test source set, keyed by
    // directory so a module contributing both is listed once.
    let mut modules: BTreeMap<String, bool> = BTreeMap::new();
    for (relative, _) in &project.files.sources {
        modules.entry(module_of(relative)).or_insert(false);
    }
    for (relative, _) in &project.files.tests {
        *modules.entry(module_of(relative)).or_default() = true;
    }
    // A module's tests may be in a language Supercov does not parse -- Spock
    // writes them in Groovy, and Supercov measures the Java and Kotlin they
    // exercise rather than the specification itself. Those files are not in
    // `files.tests`, so the source sets are asked directly: a module judged to
    // have no tests gets no listener, and a run with no listener records
    // nothing at all.
    // `prepare_jvm_project` refuses a project with neither, so there is at
    // least one module.
    let listed = modules.keys().cloned().collect::<Vec<_>>();
    listed.into_iter().for_each(|module| {
        if workspace.join(&module).join("src/test").is_dir() {
            modules.insert(module, true);
        }
    });
    let multiplatform = multiplatform_modules(&project.files);

    let modules = modules
        .into_iter()
        .map(|(directory, has_tests)| JvmModule {
            multiplatform: multiplatform.contains(&directory),
            frameworks: frameworks_of(&directory),
            evidence: evidence_directory.join(
                directory
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect::<String>(),
            ),
            directory,
            has_tests,
        })
        .collect::<Vec<_>>();

    // There is at least one module.
    modules
        .iter()
        .try_for_each(|module| -> Result<(), String> {
            let frameworks = module.frameworks;
            let at = |source_set: &str| {
                source_root(&workspace.join(&module.directory), source_set).join(PACKAGE_DIRECTORY)
            };
            // The runtime goes in every module's main source set: instrumented
            // product code stores into its array, and a module compiles only its
            // own sources. The class is identical everywhere, and each module's
            // tests fork a JVM that loads exactly one of them.
            write(
                &at(module.main()).join("Supercov.java"),
                &runtime_source(probe_count),
            )?;
            if !module.has_tests {
                return Ok(());
            }
            if frameworks.junit4 && build == JvmBuild::Plain {
                // Maven's and Gradle's copies get Vintage added below; a plain
                // tree has no build to add it to, so the module keeps its probes
                // and gets no listener, because attributing it is impossible and
                // trying would break it.
                unmeasurable.push(module.directory.clone());
                return Ok(());
            }
            // A test source set with a module-info.java is a named JPMS module,
            // and a named module is closed: every package it holds is its own and
            // every dependency has to be declared in that file. A listener written
            // into it imports org.junit.platform, which the module does not
            // require, and reads the runtime from a package its main module does
            // not export -- so the module stops compiling and takes the build with
            // it. gson's test-jpms is exactly this, and it tests module boundaries
            // rather than product logic, so leaving it alone costs the report
            // nothing it could have had.
            if source_root(&workspace.join(&module.directory), module.test())
                .join("module-info.java")
                .exists()
            {
                modular.push(module.directory.clone());
                return Ok(());
            }
            // The listeners and their configuration go in the test source set,
            // because only the test classpath has the frameworks to listen to.
            let test = at(module.test());
            write(
                &test.join("SupercovConfig.java"),
                &configuration(&project.decision_widths, &module.evidence)
                    .replace(
                        "  public static final String EVIDENCE",
                        &format!(
                            "  public static final String MODULE = {};\n  public static final String EVIDENCE",
                            java_literal(&module.directory)
                        ),
                    ),
            )?;
            if frameworks.platform || frameworks.junit4 {
                write(&test.join("SupercovListener.java"), LISTENER_SOURCE)?;
                write(&test.join("SupercovNames.java"), NAMES_SOURCE)?;
                if strong.is_some() {
                    // fault-site: jvm-run.instrument-workspace.strong-driver
                    write(&test.join("SupercovStrong.java"), STRONG_SOURCE)?;
                }
            }
            if strong.is_some() {
                // fault-site: jvm-run.instrument-workspace.strong-pass
                write(&test.join("SupercovStrongPass.java"), STRONG_PASS_SOURCE)?;
                if frameworks.testng {
                    // fault-site: jvm-run.instrument-workspace.strong-testng
                    write(&test.join("SupercovStrongTestNG.java"), STRONG_TESTNG_SOURCE)?;
                }
            }
            if frameworks.testng {
                // fault-site: jvm-run.instrument-workspace.write-1
                write(
                    &test.join("SupercovTestNGListener.java"),
                    TESTNG_LISTENER_SOURCE,
                )?;
            }
            Ok(())
        })?;

    // A project's warning policy applies to code it wrote. The copy holds code
    // it did not.
    let mut relaxed: Vec<&'static str> = Vec::new();
    for name in ["pom.xml", "build.gradle.kts", "build.gradle"] {
        let path = workspace.join(name);
        let Ok(existing) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(updated) = without_warnings_as_errors(&existing) else {
            continue;
        };
        note_relaxations(&existing, &updated, &mut relaxed);
        // fault-site: jvm-run.instrument-workspace.write-2
        write(&path, &updated)?;
    }
    if ignores_jvm_target_mismatch(workspace, build, &project.files)? {
        relaxed.push("let Kotlin and Java compile for different JVM versions");
    }
    if build == JvmBuild::Gradle && names_error_prone(workspace) {
        relaxed.push("switched Error Prone off");
    }
    let source_checks = if build == JvmBuild::Maven {
        source_checks(workspace)
    } else {
        Vec::new()
    };

    // The platform listener is compiled from the project's own test sources,
    // so the launcher API it implements has to be on the compile classpath. A
    // TestNG-only project needs none of that: it already depends on the
    // framework its own listener implements.
    let mut added_launcher = Vec::new();
    let mut reruns_tests = Vec::new();
    let mut serialised: BTreeSet<String> = BTreeSet::new();
    let mut concurrent: BTreeSet<String> = BTreeSet::new();
    let mut added_vintage = false;
    match build {
        // Per module, not once at the top: the module's own pom is where its
        // JUnit version is in scope, and a module that runs JUnit 4 must not
        // get the launcher at all.
        JvmBuild::Maven => {
            // Only a plain tree leaves a module unmeasurable.
            for module in modules
                .iter()
                .filter(|module| module.has_tests && !modular.contains(&module.directory))
            {
                let directory = workspace.join(&module.directory);
                let pom = directory.join("pom.xml");
                let Ok(existing) = fs::read_to_string(&pom) else {
                    continue;
                };
                // A TestNG module needs no launcher: it already depends on
                // the framework its own listener implements, and the launcher
                // would only change which provider the build chooses. A JUnit
                // 4 module also needs the engine that runs JUnit 4 tests on
                // the platform; without it the launcher would find no engine
                // at all.
                let platform = maven_launcher_version(&directory, &existing);
                let launched = if module.frameworks.junit4 {
                    added_vintage = true;
                    maven_with_vintage(&existing, platform)
                } else if module.frameworks.platform {
                    maven_with_launcher(&existing, platform)
                } else {
                    None
                };
                if launched.is_some() {
                    added_launcher = vec!["pom.xml".to_owned()];
                }
                let on_class_path = directory
                    .join("src/main/java/module-info.java")
                    .exists()
                    .then(|| maven_on_the_class_path(launched.as_ref().unwrap_or(&existing)))
                    .flatten();
                if on_class_path.is_some() && !relaxed.contains(&ON_THE_CLASS_PATH) {
                    relaxed.push(ON_THE_CLASS_PATH);
                }
                if let Some(updated) = on_class_path.or(launched) {
                    write(&pom, &updated)?;
                }
            }
        }
        JvmBuild::Gradle => {
            // A module whose tests take no listener needs nothing to compile
            // one.
            let tested = modules
                .iter()
                .filter(|module| module.has_tests && !modular.contains(&module.directory))
                .collect::<Vec<_>>();
            gradle_builds(workspace, &modules).iter().try_for_each(
                |build| -> Result<(), String> {
                    keep_own_configuration(workspace, build)?;
                    let script = gradle_script(
                        workspace,
                        build,
                        &tested,
                        strong.is_none() && accepts_gradle_init(command),
                    );
                    // fault-site: jvm-run.instrument-workspace.write-3
                    write(&workspace.join(&script.name), &script.text)?;
                    added_vintage |= script.vintage;
                    added_launcher.extend(script.launcher.then(|| script.name.clone()));
                    reruns_tests.push(script.name);
                    Ok(())
                },
            )?;
        }
        // Nothing resolves dependencies for a plain tree; whoever compiles it
        // supplies the classpath. An Ant build returned above.
        JvmBuild::Ant | JvmBuild::Plain => {}
    }

    for module in modules.iter().filter(|module| {
        module.has_tests
            && !unmeasurable.contains(&module.directory)
            && !modular.contains(&module.directory)
    }) {
        // A JUnit 4 module runs on the platform by now, through the Vintage
        // engine added above.
        let on_platform = module.frameworks.platform || module.frameworks.junit4;
        let resources = workspace
            .join(&module.directory)
            .join("src")
            .join(module.test())
            .join("resources");
        if on_platform && strong.is_some() {
            // A strong pass's driver in place of the listener: it measures
            // nothing, and its filter leaves the build's own run empty.
            // fault-site: jvm-run.instrument-workspace.strong-services
            write(&resources.join(SERVICES_FILE), &format!("{STRONG_CLASS}\n"))?;
            // fault-site: jvm-run.instrument-workspace.strong-filter
            write(
                &resources.join(FILTER_SERVICES_FILE),
                &format!("{STRONG_CLASS}\n"),
            )?;
        } else if on_platform {
            // The build output carried over from a strong pass still names its
            // filter, whose class this copy lacks: Maven copies resources and
            // removes none, and the platform starts no test without a class
            // it is told to load. A filter of the project's own is copied
            // there again.
            let _ = fs::remove_file(
                workspace
                    .join(&module.directory)
                    .join("target/test-classes")
                    .join(FILTER_SERVICES_FILE),
            );
            // fault-site: jvm-run.instrument-workspace.services
            write(
                &resources.join(SERVICES_FILE),
                &format!("{LISTENER_CLASS}\n"),
            )?;
            let properties = resources.join("junit-platform.properties");
            let existing = fs::read_to_string(&properties).ok();
            if exact_attribution {
                // Said out loud, because it changes how the suite runs rather
                // than how it is measured. Every other thing Supercov does to
                // the workspace is announced -- the isolated copy, the added
                // launcher, `-count=1` over in Go -- and this is the one with a
                // chance of changing an outcome: a test that waits on another
                // test's thread passes under the project's own command and
                // hangs under this one.
                if asks_for_parallel_execution(existing.as_deref()) {
                    serialised.insert(module.directory.clone());
                }
                // fault-site: jvm-run.instrument-workspace.write-4
                write(&properties, &sequential_properties(existing.as_deref()))?;
            } else if asks_for_parallel_execution(existing.as_deref()) {
                // The suite runs the way its author wrote it. Where that means
                // tests run at once the runtime notices, says what it could
                // not credit, and the run records it -- which is a smaller
                // price than several times the suite's wall time, and not one
                // Supercov gets to spend on somebody's behalf.
                concurrent.insert(module.directory.clone());
            }
        }
        if module.frameworks.testng {
            // fault-site: jvm-run.instrument-workspace.write-5
            write(
                &resources.join(TESTNG_SERVICES_FILE),
                &format!(
                    "{}\n",
                    if strong.is_some() {
                        STRONG_TESTNG_CLASS
                    } else {
                        TESTNG_LISTENER_CLASS
                    }
                ),
            )?;
        }
    }

    // A test class's file, so a result can name where it came from. Matched on
    // the class rather than the test, because the name a framework reports for
    // a test is its own and need not be a method at all.
    let mut declared_in = BTreeMap::new();
    for (relative, _) in &project.files.tests {
        let name = relative
            .rsplit_once('/')
            .map_or(relative.as_str(), |(_, name)| name);
        let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
        declared_in.insert(stem.to_owned(), relative.clone());
    }

    Ok(InstrumentedWorkspace {
        project,
        build,
        modules,
        declared_in,
        added_launcher,
        reruns_tests,
        serialised,
        concurrent,
        added_vintage,
        relaxed,
        source_checks,
        unmeasurable,
        modular,
    })
}

/// The package a Java, Kotlin or Groovy source declares, as it writes it.
fn declared_package(source: &str) -> Option<String> {
    source.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("package ")?;
        Some(rest.trim_end().trim_end_matches(';').trim().to_owned())
    })
}

/// The directory a source file's packages start in, the one a `<javac>`
/// compiling it names: its directory less the path its `package` declares.
/// `src/main/app/Calc.java` in `package app` is under `src/main`; Ametys's
/// `main/plugin-forms/src/org/ametys/...` is under `main/plugin-forms/src`.
fn ant_source_root(relative: &str, source: &str) -> Option<String> {
    let directory = relative
        .rsplit_once('/')
        .map_or("", |(directory, _)| directory);
    let package = declared_package(source).map(|package| package.replace('.', "/"));
    match package {
        None => Some(directory.to_owned()),
        Some(package) if directory == package => Some(String::new()),
        Some(package) => directory
            .strip_suffix(&format!("/{package}"))
            .map(str::to_owned),
    }
}

fn xml_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A build file with Supercov's formatter added to each `<junit>` task: on
/// the task's classpath and among its formatters, and compiled just before
/// the task, from `sources` into `classes`, against the task's own classpath
/// (the formatter needs JUnit, which no other compilation is guaranteed to
/// have) plus Ant's runtime (which holds the formatter interface). The
/// compilation goes in front of whatever holds the task in its target -- a
/// `<jacoco:coverage>` takes exactly one task -- after the target's earlier
/// tasks, which set up the classpath. None when there is no task to change.
///
/// A `<junitlauncher>` runs on the JUnit Platform, and gets the platform
/// listener instead, compiled from `listener_sources`: it needs the platform's
/// launcher API, which only that task's classpath is sure to have.
///
/// A `<testng>` task gets the TestNG listener through its own `listeners`
/// attribute, compiled from `testng_sources`.
fn with_ant_formatter(
    text: &str,
    sources: &Path,
    listener_sources: &Path,
    testng_sources: &Path,
    classes: &Path,
) -> Option<String> {
    let all = crate::ant_build::tags(text);
    let classes = xml_attribute(&classes.to_string_lossy());
    let formatter_sources = xml_attribute(&sources.to_string_lossy());
    let listener_sources = xml_attribute(&listener_sources.to_string_lossy());
    let testng_sources = xml_attribute(&testng_sources.to_string_lossy());
    // (offset, text to insert, length to replace), applied from the end.
    let mut edits: Vec<(usize, String, usize)> = Vec::new();
    let mut stack: Vec<&crate::ant_build::Tag> = Vec::new();
    for (index, tag) in all.iter().enumerate() {
        if tag.closing {
            if let Some(at) = stack.iter().rposition(|open| open.name == tag.name) {
                stack.truncate(at);
            }
            continue;
        }
        if matches!(tag.name.as_str(), "junit" | "junitlauncher" | "testng") {
            let launcher = tag.name == "junitlauncher";
            let testng = tag.name == "testng";
            let sources = if launcher {
                &listener_sources
            } else if testng {
                &testng_sources
            } else {
                &formatter_sources
            };
            // The task's own classpath, copied as written: attributes
            // (`<testng classpathref>`) and nested elements alike.
            let mut classpath = String::new();
            if let Some(reference) = tag.attribute("classpathref") {
                classpath.push_str(&format!(
                    "<classpath refid=\"{}\"/>",
                    xml_attribute(reference)
                ));
            }
            if let Some(path) = tag.attribute("classpath") {
                classpath.push_str(&format!("<classpath path=\"{}\"/>", xml_attribute(path)));
            }
            if !tag.empty {
                let mut depth = 0usize;
                let mut open_at: Option<usize> = None;
                for inner in &all[index + 1..] {
                    // A task holds no task of its own name: its end is the
                    // first closing tag that names it.
                    if inner.closing && inner.name == tag.name {
                        break;
                    }
                    if inner.closing {
                        depth = depth.saturating_sub(1);
                        if depth == 0
                            && inner.name == "classpath"
                            && let Some(start) = open_at.take()
                        {
                            classpath.push_str(&text[start..=inner.end]);
                        }
                        continue;
                    }
                    if depth == 0 && inner.name == "classpath" {
                        if inner.empty {
                            classpath.push_str(&text[inner.start..=inner.end]);
                            continue;
                        }
                        open_at = Some(inner.start);
                    }
                    if !inner.empty {
                        depth += 1;
                    }
                }
            }
            // A copied classpath that defined an id would define it twice.
            let classpath = without_ids(&classpath);
            let compile = format!(
                "<mkdir dir=\"{classes}\"/><javac srcdir=\"{sources}\" destdir=\"{classes}\" includeantruntime=\"true\" debug=\"true\" encoding=\"UTF-8\">{classpath}</javac>"
            );
            // Just before the task, where everything it refers to is defined
            // -- unless what holds it takes one task alone (`<jacoco:coverage>`)
            // or runs its tasks at once (`<parallel>`): then before that.
            let mut holder = tag;
            for open in stack.iter().rev() {
                if runs_its_tasks_in_order(&open.name) {
                    break;
                }
                holder = open;
            }
            edits.push((holder.start, compile, 0));
            if testng {
                // TestNG takes its listeners by class name, comma-separated.
                let listener = TESTNG_LISTENER_CLASS;
                match tag.attribute_at("listeners") {
                    Some(listeners) => {
                        edits.push((listeners.value_end, format!(",{listener}"), 0));
                    }
                    None => {
                        let name_end = tag.start + 1 + tag.name.len();
                        edits.push((name_end, format!(" listeners=\"{listener}\""), 0));
                    }
                }
            }
            let inside = if testng {
                format!("<classpath><pathelement location=\"{classes}\"/></classpath>")
            } else if launcher {
                format!(
                    "<classpath><pathelement location=\"{classes}\"/></classpath><listener classname=\"{LISTENER_CLASS}\"/>"
                )
            } else {
                format!(
                    "<classpath><pathelement location=\"{classes}\"/></classpath><formatter classname=\"{ANT_FORMATTER_CLASS}\" usefile=\"false\"/>"
                )
            };
            if tag.empty {
                let slash = text[..tag.end]
                    .rfind('/')
                    .expect("an empty tag ends with />");
                edits.push((slash, format!(">{inside}</{}", tag.name), 1));
            } else {
                edits.push((tag.end + 1, inside, 0));
            }
        }
        if !tag.empty {
            stack.push(tag);
        }
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut out = text.to_owned();
    // Not empty: an empty list returned above.
    edits
        .into_iter()
        .for_each(|(at, insert, replaced)| out.replace_range(at..at + replaced, &insert));
    Some(out)
}

/// Elements that run the tasks they hold one after another, so a task may be
/// put in front of another inside them.
fn runs_its_tasks_in_order(element: &str) -> bool {
    matches!(
        element,
        "target" | "sequential" | "then" | "else" | "try" | "catch" | "finally" | "project"
    )
}

/// A classpath copied as written, with no `id` of its own.
fn without_ids(classpath: &str) -> String {
    let ids = crate::ant_build::tags(classpath)
        .into_iter()
        .flat_map(|tag| tag.attributes)
        .filter(|attribute| attribute.name == "id")
        .map(|id| (classpath[..id.name_at].trim_end().len(), id.value_end + 1))
        .collect::<Vec<_>>();
    let mut out = classpath.to_owned();
    for (from, to) in ids.into_iter().rev() {
        out.replace_range(from..to, "");
    }
    out
}

/// A test that ran under a name another already reported -- a class two
/// `<junit>` tasks or two of surefire's executions run, a failed test run
/// again, two tests with one display name -- is a run of its own, numbered:
/// two runs cannot share a name.
fn number_repeated_runs(forked: &mut [crate::owned_evidence::OwnedEvidence]) {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for evidence in forked.iter_mut() {
        for test in evidence
            .tests
            .iter_mut()
            .filter(|test| !test.status.starts_with("setup:"))
        {
            let count = seen.entry(test.name.clone()).or_default();
            *count += 1;
            if *count > 1 {
                test.name = format!("{} [{count}]", test.name);
            }
        }
    }
}

/// A class's own work, and what ran outside every test, as one record each
/// however many JVMs recorded it (each JVM the build forks writes its own).
fn merge_setups(evidence: &mut crate::owned_evidence::OwnedEvidence) {
    crate::owned_evidence::merge_repeated(evidence, |test| test.status.starts_with("setup:"));
}

/// An Ant build's copy: one module, the whole build, whose tests run in the
/// JVMs its `<junit>` tasks fork.
///
/// The runtime goes in the first source root the build compiles, which every
/// test classpath holds. The formatter that tells it about tests is compiled
/// by the build itself, just before each task (see `with_ant_formatter`),
/// because only there is a classpath with both Ant and JUnit. A task in a
/// file the build imports from outside the project -- a shared harness -- is
/// changed in the copy's own version of that file, which the links around the
/// copy are turned into for it.
fn instrument_ant(
    workspace: &Path,
    evidence_directory: &Path,
    project: PreparedJvmProject,
    probe_count: usize,
    strong: bool,
) -> Result<InstrumentedWorkspace, String> {
    // The root the build compiles most of the product from: a stray example
    // tree sorting first is not where the runtime belongs.
    let mut roots: BTreeMap<String, usize> = BTreeMap::new();
    for (relative, _) in &project.files.sources {
        // fault-site: jvm-run.instrument-ant.read-to-string-1
        let Ok(source) = fs::read_to_string(workspace.join(relative)) else {
            continue;
        };
        if let Some(root) = ant_source_root(relative, &source) {
            *roots.entry(root).or_default() += 1;
        }
    }
    let Some(first) = roots
        .iter()
        .max_by(|left, right| left.1.cmp(right.1).then_with(|| right.0.cmp(left.0)))
        .map(|(root, _)| root.clone())
    else {
        return Err(
            "no source root of this Ant build holds product code under a src directory; set SUPERCOV_SOURCE_ROOTS to the directories its <javac> tasks compile and SUPERCOV_TEST_ROOTS to the ones its <batchtest> scans"
                .into(),
        );
    };
    // fault-site: jvm-run.instrument-ant.write-1
    write(
        &workspace
            .join(&first)
            .join(PACKAGE_DIRECTORY)
            .join("Supercov.java"),
        &runtime_source(probe_count),
    )?;
    let module = JvmModule {
        directory: ".".into(),
        evidence: evidence_directory.join("ant"),
        has_tests: !project.files.tests.is_empty(),
        multiplatform: false,
        // Its own formatter attributes every JUnit; nothing is added to it.
        frameworks: ON_THE_PLATFORM,
    };
    // The formatter's sources and classes live beside the evidence, in the
    // run's own directory: nothing of the project's, copied or synced.
    let formatter = evidence_directory.join("ant-formatter");
    let sources = formatter.join("src");
    let listener_sources = formatter.join("platform-src");
    let testng_sources = formatter.join("testng-src");
    let classes = formatter.join("classes");
    let config = configuration(&project.decision_widths, &module.evidence);
    // fault-site: jvm-run.instrument-ant.write-2
    write(
        &sources
            .join(PACKAGE_DIRECTORY)
            .join("SupercovAntFormatter.java"),
        ANT_FORMATTER_SOURCE,
    )?;
    // fault-site: jvm-run.instrument-ant.write-3
    write(
        &sources.join(PACKAGE_DIRECTORY).join("SupercovConfig.java"),
        &config,
    )?;
    for (name, text) in [
        ("SupercovListener.java", LISTENER_SOURCE),
        ("SupercovNames.java", NAMES_SOURCE),
    ] {
        // fault-site: jvm-run.instrument-ant.write-4
        write(&listener_sources.join(PACKAGE_DIRECTORY).join(name), text)?;
    }
    // fault-site: jvm-run.instrument-ant.write-5
    write(
        &listener_sources
            .join(PACKAGE_DIRECTORY)
            .join("SupercovConfig.java"),
        &config,
    )?;
    // fault-site: jvm-run.instrument-ant.write-6
    write(
        &testng_sources
            .join(PACKAGE_DIRECTORY)
            .join("SupercovTestNGListener.java"),
        TESTNG_LISTENER_SOURCE,
    )?;
    // fault-site: jvm-run.instrument-ant.write-7
    write(
        &testng_sources
            .join(PACKAGE_DIRECTORY)
            .join("SupercovConfig.java"),
        &config,
    )?;
    if strong {
        // A strong pass's drivers, under the class names the patched build
        // gives its formatter and listeners.
        for (directory, name, text) in [
            (&sources, "SupercovAntFormatter.java", STRONG_ANT_SOURCE),
            (&sources, "SupercovStrongJUnit4.java", STRONG_JUNIT4_SOURCE),
            (&sources, "SupercovStrongPass.java", STRONG_PASS_SOURCE),
            (
                &listener_sources,
                "SupercovListener.java",
                STRONG_LISTENER_SOURCE,
            ),
            (&listener_sources, "SupercovStrong.java", STRONG_SOURCE),
            (
                &listener_sources,
                "SupercovStrongPass.java",
                STRONG_PASS_SOURCE,
            ),
            (
                &testng_sources,
                "SupercovTestNGListener.java",
                STRONG_TESTNG_LISTENER_SOURCE,
            ),
            (
                &testng_sources,
                "SupercovStrongTestNG.java",
                STRONG_TESTNG_SOURCE,
            ),
            (
                &testng_sources,
                "SupercovStrongPass.java",
                STRONG_PASS_SOURCE,
            ),
        ] {
            // fault-site: jvm-run.instrument-ant.strong-driver
            write(&directory.join(PACKAGE_DIRECTORY).join(name), text)?;
        }
        // `<junitlauncher>` reads discovery filters from its class path,
        // which holds the drivers' classes.
        // fault-site: jvm-run.instrument-ant.strong-filter
        write(
            &classes.join(FILTER_SERVICES_FILE),
            &format!("{STRONG_CLASS}\n"),
        )?;
    }

    let build = crate::ant_build::read_ant_build(workspace, &BTreeMap::new());
    // Everything changed outside the project is changed within the copy's
    // own directory, and nowhere else: an import named by an absolute path
    // leads out of the copy, and its file is left as it is.
    let copy = crate::workspace::copy_directory_of(workspace);
    let tree = crate::ant_build::outside_anchor(workspace, &build)
        .filter(|tree| copy.as_ref().is_some_and(|copy| tree.starts_with(copy)));
    let mut candidates = build.junit_files.clone();
    // A file that runs the build from outside -- a wrapper script's own
    // build file beside it, which imports the project's -- holds a task the
    // import chain never reaches. Those sit at the top of the tree the copy
    // is laid out within.
    if let Some(directory) = &tree {
        // fault-site: jvm-run.instrument-ant.read-dir
        let Ok(entries) = fs::read_dir(directory) else {
            return Err(format!("could not read {}", directory.display()));
        };
        let mut found = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "xml"))
            .collect::<Vec<_>>();
        found.sort();
        for path in found {
            if !candidates.contains(&path) {
                candidates.push(path);
            }
        }
    }
    // Small entries above the repository are the copy's own, so a wrapper
    // script writing beside itself writes into the copy.
    if let Some(copy) = copy.as_ref().filter(|_| tree.is_some()) {
        crate::workspace::copy_small_links_around(copy, workspace, SMALL_LINKED_ENTRY)
            .map_err(|error| format!("could not prepare the copy's surroundings: {error}"))?;
    }
    let mut patched = 0usize;
    for file in candidates {
        // fault-site: jvm-run.instrument-ant.read-to-string-2
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        // A file that holds the formatter already is one an earlier run left
        // in the copy: patching it again would run that run's compilation.
        if text.contains(ANT_FORMATTER_CLASS)
            || text.contains(&format!("classname=\"{LISTENER_CLASS}\""))
            || text.contains(TESTNG_LISTENER_CLASS)
        {
            return Err(format!(
                "{} in the copy still holds an earlier run's changes; delete .supercov/workspaces and run again",
                file.display()
            ));
        }
        let Some(updated) = with_ant_formatter(
            &text,
            &sources,
            &listener_sources,
            &testng_sources,
            &classes,
        ) else {
            continue;
        };
        if !file.starts_with(workspace) {
            let Some(copy) = copy.as_ref().filter(|copy| file.starts_with(copy)) else {
                continue;
            };
            crate::workspace::unfold_links_to(copy, &file).map_err(|error| {
                format!("could not prepare {} in the copy: {error}", file.display())
            })?;
        }
        // fault-site: jvm-run.instrument-ant.write-8
        write(&file, &updated)?;
        patched += 1;
    }

    let mut declared_in = BTreeMap::new();
    for (relative, _) in &project.files.tests {
        let name = relative
            .rsplit_once('/')
            .map_or(relative.as_str(), |(_, name)| name);
        let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
        declared_in.insert(stem.to_owned(), relative.clone());
    }
    let unmeasurable = if patched == 0 && module.has_tests {
        vec![module.directory.clone()]
    } else {
        Vec::new()
    };
    Ok(InstrumentedWorkspace {
        project,
        build: JvmBuild::Ant,
        modules: vec![module],
        declared_in,
        added_launcher: Vec::new(),
        reruns_tests: Vec::new(),
        serialised: BTreeSet::new(),
        // `threads` on a `<junit>` forks a JVM per thread, each its own.
        concurrent: BTreeSet::new(),
        added_vintage: false,
        relaxed: Vec::new(),
        source_checks: Vec::new(),
        unmeasurable,
        modular: Vec::new(),
    })
}

/// The build file an `ant -f <file>` command runs, when it is not the
/// `build.xml` of the directory Supercov runs in.
fn ant_build_file_elsewhere(root: &Path, command: &[String]) -> Option<PathBuf> {
    let starts_ant = command
        .first()
        .and_then(|program| Path::new(program).file_name())
        .is_some_and(|name| name == "ant" || name == "ant.bat");
    if !starts_ant {
        return None;
    }
    let at = command
        .iter()
        .position(|argument| matches!(argument.as_str(), "-f" | "-file" | "-buildfile"))?;
    let named = crate::ant_build::normalized(&root.join(command.get(at + 1)?));
    (named != root.join("build.xml")).then(|| named.parent().unwrap_or(root).to_path_buf())
}

/// How the copy's build skips Apache RAT's license check.
#[derive(Debug, PartialEq)]
enum RatSkip {
    /// Properties on the command, which starts Maven itself.
    Arguments(Vec<String>),
    /// The `MAVEN_OPTS` a wrapper passes on to Maven.
    MavenOpts(String),
}

/// The checks a build runs over its sources, its POM or its classes that
/// the copy's would fail: Supercov's runtime and listeners carry no license
/// header and are written for this JDK, not for the oldest or the Android
/// release a library keeps to, and what is instrumented follows no project's
/// style. Each by the plugin that runs it, the properties that skip it and
/// its name.
const SOURCE_CHECKS: &[(&str, &[&str], &str)] = &[
    (
        "animal-sniffer-maven-plugin",
        &["animal.sniffer.skip"],
        "Animal Sniffer",
    ),
    ("apache-rat", &["rat.skip"], "Apache RAT"),
    (
        "maven-checkstyle-plugin",
        &["checkstyle.skip"],
        "Checkstyle",
    ),
    ("detekt-maven-plugin", &["detekt.skip"], "detekt"),
    (
        "editorconfig-maven-plugin",
        &["editorconfig.skip"],
        "EditorConfig",
    ),
    ("fmt-maven-plugin", &["fmt.skip"], "fmt-maven-plugin"),
    ("forbiddenapis", &["forbiddenapis.skip"], "Forbidden APIs"),
    (
        "formatter-maven-plugin",
        &["formatter.skip"],
        "formatter-maven-plugin",
    ),
    ("impsort-maven-plugin", &["impsort.skip"], "ImpSort"),
    ("ktlint-maven-plugin", &["ktlint.skip"], "ktlint"),
    // Two plugins have this name, each with a property of its own.
    (
        "license-maven-plugin",
        &["license.skip", "license.skipCheckLicense"],
        "license-maven-plugin",
    ),
    (
        "modernizer-maven-plugin",
        &["modernizer.skip"],
        "Modernizer",
    ),
    ("maven-pmd-plugin", &["pmd.skip", "cpd.skip"], "PMD"),
    ("sortpom-maven-plugin", &["sort.skip"], "SortPom"),
    ("spotbugs-maven-plugin", &["spotbugs.skip"], "SpotBugs"),
    (
        "spotless-maven-plugin",
        &["spotless.check.skip"],
        "Spotless",
    ),
    (
        "spring-javaformat-maven-plugin",
        &["spring-javaformat.skip"],
        "Spring Java Format",
    ),
];

/// The source checks a Maven build declares, by name, and the properties
/// that skip them.
fn source_checks(workspace: &Path) -> Vec<(&'static str, &'static [&'static str])> {
    let Ok(pom) = fs::read_to_string(workspace.join("pom.xml")) else {
        return Vec::new();
    };
    let effective = maven_effective(workspace, &pom);
    SOURCE_CHECKS
        .iter()
        .filter(|(plugin, _, _)| effective.contains(plugin))
        .map(|(_, properties, name)| (*name, *properties))
        .collect()
}

/// What leaves a build's JaCoCo nothing to do in a strong pass: its agent
/// rewrote each class the build's test JVM loaded, and its goals wrote and
/// checked a report of a JVM that ran no test. Not `jacoco.skip`, which
/// leaves a build's own `@{argLine}` with no value, and its test JVM with an
/// option it cannot read.
const IDLE_JACOCO: &[&str] = &["jacoco.output=none", "jacoco.excludes=*"];

/// The bytes of Java source up to which Maven's own JVM compiles faster with
/// the JIT's first tier alone. commons-csv's and commons-cli's builds
/// (0.6 MB) took a seventh less; gson's (1.8 MB, with Error Prone) took a
/// fifth more, and commons-lang's (7.4 MB) a third.
const QUICK_BUILD_BYTES: u64 = 1_000_000;

/// The `MAVEN_OPTS` that keep a short build's JVM to the JIT's first tier:
/// it ends before what the second tier compiles pays for itself. `None` for
/// a build that is long or not known to be short, one that may run tests in
/// Maven's own JVM (their times would change with it), and one whose options
/// already say how the JIT compiles.
fn quick_build_options(
    effective: &str,
    root: &Path,
    files: &crate::jvm_project::JvmFiles,
    command: &[String],
    maven_opts: Option<&str>,
) -> Option<String> {
    let in_process = |text: &str| text.contains("forkCount") || text.contains("forkMode");
    if in_process(effective)
        || command.iter().any(|argument| in_process(argument))
        || maven_opts.is_some_and(|opts| in_process(opts) || opts.contains("Tiered"))
    {
        return None;
    }
    let mut bytes = 0;
    for (file, language) in files.sources.iter().chain(&files.tests) {
        // kotlinc is a longer build than javac at the same size.
        if *language != crate::jvm_instrumenter::JvmLanguage::Java {
            return None;
        }
        bytes += fs::metadata(root.join(file)).map_or(QUICK_BUILD_BYTES, |file| file.len());
    }
    (bytes < QUICK_BUILD_BYTES).then(|| {
        format!(
            "{} -XX:TieredStopAtLevel=1",
            maven_opts.unwrap_or_default().trim()
        )
        .trim_start()
        .to_owned()
    })
}

/// How to set `properties` (`name`, for `name=true`, or `name=value`),
/// given the user's own `MAVEN_OPTS`; nothing when the command or those
/// options already set each.
fn rat_skip(
    command: &[String],
    maven_opts: Option<String>,
    properties: &[&str],
) -> Option<RatSkip> {
    let wanted = properties
        .iter()
        .map(|property| property.split_once('=').unwrap_or((property, "true")))
        .filter(|(name, _)| {
            !command.iter().any(|a| a.contains(name))
                && !maven_opts
                    .as_deref()
                    .is_some_and(|opts| opts.contains(name))
        })
        .map(|(name, value)| format!("-D{name}={value}"))
        .collect::<Vec<_>>();
    if wanted.is_empty() {
        return None;
    }
    if starts_maven(command) {
        return Some(RatSkip::Arguments(wanted));
    }
    Some(RatSkip::MavenOpts(
        maven_opts
            .filter(|opts| !opts.trim().is_empty())
            .into_iter()
            .chain(wanted)
            .collect::<Vec<_>>()
            .join(" "),
    ))
}

/// The fingerprint a later query compares against the stored run.
pub fn current_jvm_integrity(
    root: &Path,
    command: &[String],
    source_roots: Option<&[String]>,
) -> Result<crate::run_store::RunIntegrity, String> {
    // fault-site: jvm-run.current-jvm-integrity
    let root = canonicalize_simplified(root).map_err(|error| error.to_string())?;
    let files = crate::jvm_project::discover_jvm_files(&root, command)?;
    let mut inputs = jvm_integrity_inputs(&files, command);
    crate::source_discovery::fold_roots_into_configuration(
        &mut inputs.execution_configuration,
        source_roots,
    );
    create_explicit_run_integrity(&root, &inputs, &FrontendIntegrityInputs::embedded_jvm())
        .map_err(|error| error.to_string())
}

pub fn run_direct_jvm(
    request: &DirectJvmRunRequest,
    diagnostics: &mut dyn Write,
) -> Result<DirectJvmRunResult, String> {
    if request.command.is_empty() {
        return Err("test command must not be empty".into());
    }
    let total_started = Instant::now();
    let initialization_started = Instant::now();
    let root = canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    if let Some(elsewhere) = ant_build_file_elsewhere(&root, &request.command) {
        return Err(format!(
            "this command runs the Ant build in {}, and Supercov reads an Ant build from the build.xml where it runs; run Supercov from that file's directory",
            elsewhere.display()
        ));
    }
    let mut lock = ProjectLock::acquire(&root, &request.run_id, &request.started_at)
        .map_err(|error| error.to_string())?;
    let initialization_ms = elapsed_ms(initialization_started);
    let mut git = Some(GitBeside::of(&root));
    let work_directory = root.join(".supercov/work").join(&request.run_id);
    // Whether the tests were measured. A run that failed before that has no
    // evidence worth keeping; one that failed after has evidence that cost the
    // suite its wall clock.
    let measured = std::cell::Cell::new(false);
    // Where the modules write their evidence, once the copy is known.
    let evidence_path = std::cell::RefCell::new(None::<PathBuf>);
    let result = (|| {
        let recovered_runs = recover_abandoned_runs(&root, &request.started_at)
            .map_err(|error| error.to_string())?;
        if !recovered_runs.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] recovered abandoned run(s): {}",
                recovered_runs.join(", ")
            );
        }

        let adapter_started = Instant::now();
        let files = crate::jvm_project::discover_jvm_files(&root, &request.command)?;
        let source_roots = crate::source_discovery::configured_source_roots(
            &std::env::vars().collect::<std::collections::BTreeMap<_, _>>(),
        );
        let mut integrity_inputs = jvm_integrity_inputs(&files, &request.command);
        crate::source_discovery::fold_roots_into_configuration(
            &mut integrity_inputs.execution_configuration,
            source_roots.as_deref(),
        );
        let source_inputs =
            crate::source_capture::capture(&root, "jvm", integrity_inputs.assertion_paths())?;
        let mut integrity = explicit_run_integrity(
            &root,
            &integrity_inputs,
            &FrontendIntegrityInputs::embedded_jvm(),
        )
        .map_err(|error| error.to_string())?;

        let workspace_started = Instant::now();
        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        // A build that refuses a file for Supercov's probes runs again
        // without them, for as long as it refuses another.
        let mut refused = Refused::new();
        let mut captured = Some(source_inputs);
        let mut beside_tests = None;
        let mut builds = 0;
        let (
            workspace,
            instrumented,
            before,
            execution,
            workspace_preparation_ms,
            adapter_setup_ms,
            test_command_ms,
        ) = loop {
            builds += 1;
            let carried = carried_build(
                detect_build(&root, &request.command),
                &crate::workspace::cached_workspace_path(&root, &lock),
            );
            let workspace = prepare_cached_workspace(&root, &lock, &carried.outputs)
                .map_err(|error| error.to_string())?;
            let evidence_directory = stable_evidence_directory(&root, &workspace);
            evidence_path.replace(Some(evidence_directory.clone()));
            fresh_evidence_directory(&root, &evidence_directory)?;
            let ambient = std::env::vars().collect::<std::collections::BTreeMap<_, _>>();
            let roots = crate::source_discovery::ExplicitSourceRoots::from_environment_in(
                &root, &workspace, &ambient,
            )
            .map_err(|error| error.to_string())?;
            let project = crate::jvm_project::prepare_jvm_project_without(
                &workspace,
                &request.command,
                roots.as_ref(),
                &refused,
            )?;
            let instrumented = instrument_prepared(
                &workspace,
                &evidence_directory,
                &request.command,
                request.exact_attribution,
                project,
                None,
            )?;
            restore_source_times(&workspace, &carried);
            let workspace_preparation_ms = elapsed_ms(workspace_started);
            let adapter_setup_ms =
                (elapsed_ms(adapter_started) - workspace_preparation_ms).max(0.0);
            // Said of the first build alone: a second one of the same copy has
            // nothing new to say.
            let mut unsaid = std::io::sink();
            let notes: &mut dyn Write = if refused.is_empty() {
                &mut *diagnostics
            } else {
                &mut unsaid
            };
            let _ = writeln!(
                notes,
                "[supercov] detected {}; instrumenting {} source file(s) in isolated workspace {}",
                match instrumented.build {
                    JvmBuild::Maven => "a Maven project",
                    JvmBuild::Gradle => "a Gradle project",
                    JvmBuild::Ant => "an Ant project",
                    JvmBuild::Plain => "Java/Kotlin sources",
                },
                instrumented.project.instrumented.len(),
                workspace.display()
            );
            if !instrumented.added_launcher.is_empty() {
                let build_file = instrumented.added_launcher.join(", ");
                let _ = writeln!(
                    notes,
                    "[supercov] added a test-scoped {LAUNCHER_ARTIFACT} to the workspace's {build_file}: per-test attribution comes from a JUnit Platform listener, and the API it implements is on the test runtime classpath but not the compile one. Your own {build_file} is untouched."
                );
            }
            if !instrumented.reruns_tests.is_empty() {
                let _ = writeln!(
                    notes,
                    "[supercov] the workspace's {} runs every test task again: Gradle skips one it considers up to date, and a test that does not run records no coverage. What did not change is not compiled again.",
                    instrumented.reruns_tests.join(", ")
                );
            }
            if !instrumented.serialised.is_empty() {
                let _ = writeln!(
                    notes,
                    "[supercov] turned JUnit's parallel execution off in the workspace copy ({}): attribution is a sweep of one shared probe array at each test boundary, so two tests running at once cannot both be credited with what they reached. Your suite runs in order here and your own configuration is untouched.",
                    // A module is the directory `module_of` names: `.` for the
                    // root, never empty.
                    instrumented
                        .serialised
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            if !instrumented.concurrent.is_empty() {
                let _ = writeln!(
                    notes,
                    "[supercov] JUnit runs this suite's tests at once ({}), so what they reach while they overlap is recorded against the run rather than against a test. `--exact-attribution` credits each of them instead, by running the suite in order.",
                    instrumented
                        .concurrent
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            if !instrumented.relaxed.is_empty() {
                let _ = writeln!(
                    notes,
                    "[supercov] in the workspace copy only: {}. The copy holds instrumented code your project never wrote a policy for, and a rule about the shape of a method is one no instrumentation can satisfy. Warnings are still reported, your build file is untouched, and your own build still runs every check in full.",
                    instrumented.relaxed.join("; ")
                );
            }
            if instrumented.added_vintage {
                let _ = writeln!(
                    notes,
                    "[supercov] added junit-vintage-engine to the workspace copy: JUnit 4 is not a JUnit Platform engine, and Vintage is the platform's own way of running exactly these tests through the lifecycle Supercov listens to. Your own build still runs JUnit 4 as it did."
                );
            }
            if !instrumented.modular.is_empty() {
                let _ = writeln!(
                    notes,
                    "[supercov] {} module(s) declare their tests as a Java module and are not attributed: {}. A named module names every package it holds and every dependency it may use, in its own module-info.java, so a listener added to it would not compile -- and neither would the module. Supercov leaves those tests to run exactly as they did.",
                    instrumented.modular.len(),
                    instrumented.modular.join(", ")
                );
            }
            if !instrumented.unmeasurable.is_empty() {
                let (why, remedy) = if instrumented.build == JvmBuild::Ant {
                    (
                        "hold tests their build runs through no <junit>, <junitlauncher> or <testng> task Supercov can find, so they are not attributed",
                        "Supercov listens through those tasks; tests the build runs another way, such as a <java> task starting a runner itself, run exactly as they did.",
                    )
                } else {
                    (
                        "run JUnit 4, which is not a JUnit Platform engine, so they are not attributed",
                        "Supercov listens through the platform's own lifecycle, and putting the platform on a JUnit 4 classpath makes the build choose a provider that finds no engine -- so it leaves those modules alone rather than break them. Adding junit-vintage-engine runs the same tests on the platform, and Supercov measures them.",
                    )
                };
                let _ = writeln!(
                    notes,
                    "[supercov] {} module(s) {why}: {}. {remedy}",
                    instrumented.unmeasurable.len(),
                    instrumented.unmeasurable.join(", ")
                );
            }
            for (file, reason) in &instrumented.project.unparseable {
                let _ = writeln!(
                    notes,
                    "[supercov] could not parse {file}: {reason}; it carries no obligations"
                );
            }

            let mut command = with_gradle_init(request.command.clone(), &instrumented.reruns_tests);
            // Apache RAT fails the build on a file without a license header, and
            // Supercov's runtime and listeners in the copy are such files: every
            // Apache Commons project stopped before its first test.
            // Through a wrapper, the property reaches Maven in MAVEN_OPTS, which
            // it reads as system properties.
            let mut maven_opts = None;
            let properties = instrumented
                .source_checks
                .iter()
                .flat_map(|(_, properties)| properties.iter().copied())
                .collect::<Vec<_>>();
            if let Some(skip) = rat_skip(&command, std::env::var("MAVEN_OPTS").ok(), &properties) {
                let added = match skip {
                    RatSkip::Arguments(arguments) => {
                        let added = arguments.join(" ");
                        command.extend(arguments);
                        added
                    }
                    RatSkip::MavenOpts(opts) => {
                        let added = opts
                            .split_whitespace()
                            .filter(|word| properties.iter().any(|p| word.contains(p)))
                            .collect::<Vec<_>>()
                            .join(" ");
                        maven_opts = Some(opts);
                        added
                    }
                };
                let names = instrumented
                    .source_checks
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(
                    notes,
                    "[supercov] added {added}: {names} check the build's sources or classes, and the workspace copy holds instrumented ones and Supercov's own runtime and listeners, written to no project's license headers, style or API rules. Your own build still runs the checks."
                );
            }
            // The tests may run more than once: what git said before the first
            // time is what they ran on.
            if let Some(git) = git.take() {
                integrity.git = git.said();
            }
            let test_started = Instant::now();
            let heard = crate::process_supervision::HeardLines::new(says_an_error);
            let plan = ExecutionPlan {
                preparation: Vec::new(),
                test: ExecutionPhase {
                    name: "test".into(),
                    kind: PhaseKind::Test,
                    command: CommandSpec {
                        program: command[0].clone().into(),
                        arguments: command[1..].iter().map(OsString::from).collect(),
                        cwd: workspace.clone(),
                        // The run's id, for a test that wants to know it is
                        // measured; and Maven's options where Supercov added any.
                        environment: Some(crate::rust_runtime::measured_environment(
                            std::env::vars_os(),
                            maven_opts.map(|value| ("MAVEN_OPTS", value)),
                            &request.run_id,
                        )),
                        captured_output: None,
                        keep_failed_output: false,
                        console: Some(crate::process_supervision::ConsoleNames {
                            heard: Some(heard.clone()),
                            ..crate::workspace::console_names(&root, &workspace)
                        }),
                    },
                },
            };
            let options =
                SupervisionOptions::from_environment().map_err(|error| error.to_string())?;
            // What is in the copy now is Supercov's; what the command adds to
            // it or changes is the command's, and belongs in the project.
            let before = crate::workspace::workspace_output_baseline(&workspace)
                .map_err(|error| error.to_string())?;
            if let Some(inputs) = captured.take() {
                beside_tests = Some(inputs.manifest_beside_tests(&root));
                crate::lifecycle::sweep_replaced_beside_tests(&root);
            }
            let execution = execute_plan(&plan, options, diagnostics, |_, _| Ok(()))
                .map_err(|error| error.to_string())?;
            let test_command_ms = elapsed_ms(test_started);
            let errors = compile_errors(&heard.text(), &workspace);
            let first = (execution.exit_code != 0 && builds < STRONG_STARTS)
                .then(|| refuse(&errors, &instrumented.project, &mut refused))
                .flatten();
            let Some(first) = first else {
                // Whatever is still refused is the project's own error, and
                // the build has said so.
                if errors.is_empty() {
                    say_refused(&refused, diagnostics);
                }
                break (
                    workspace,
                    instrumented,
                    before,
                    execution,
                    workspace_preparation_ms,
                    adapter_setup_ms,
                    test_command_ms,
                );
            };
            let _ = writeln!(
                diagnostics,
                "[supercov] the build failed at {}:{} ({}), in a file that holds Supercov's probes. It runs again without them there, to tell whether they are why.",
                first.file, first.line, first.message
            );
        };
        let source_inputs = beside_tests.expect("the command ran");
        // `mvn test` left no `target/surefire-reports` in the project and
        // Gradle no `build/test-results`: a step after the tests that
        // publishes them found none. The reports flow back; what the build
        // compiled from the rewritten sources, and its own state, stay.
        let rewritten = instrumented
            .project
            .files
            .sources
            .iter()
            .chain(&instrumented.project.files.tests)
            .map(|(file, _)| PathBuf::from(file))
            .collect::<BTreeSet<_>>();
        let outputs = crate::workspace::sync_outputs_of(
            crate::workspace::CommandOutputs::Jvm,
            &root,
            &workspace,
            &before,
            &rewritten,
        )
        .map_err(|error| error.to_string())?;
        // What stayed is every class the build compiled: a count of them
        // tells nobody anything, so only what flowed back is said.
        for line in crate::workspace::describe_command_outputs(&outputs)
            .into_iter()
            .filter(|line| !line.contains("stayed in the isolated workspace"))
        {
            let _ = writeln!(diagnostics, "{line}");
        }
        if let Some(signal) = execution.interrupted_signal {
            return Err(format!(
                "the test command was interrupted by {}; no run was published",
                signal.name()
            ));
        }
        let exit_code = execution.exit_code;

        let publication_started = Instant::now();
        // One JVM per module, so one evidence file per module.
        let mut parts = Vec::new();
        let mut outcomes = Vec::new();
        let mut silent = Vec::new();
        let named = named_modules(instrumented.build, &request.command);
        for module in instrumented
            .modules
            .iter()
            .filter(|module| module.has_tests)
        {
            // Every JVM the build forked for this module wrote its own file.
            let mut written = fs::read_dir(&module.evidence)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| path.extension().is_some_and(|kind| kind == "bin"))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            written.sort();
            if written.is_empty() {
                // A module the command never asked to run has nothing to
                // say for itself.
                if named
                    .as_ref()
                    .is_none_or(|named| named.contains(&module.directory))
                {
                    silent.push(module.directory.clone());
                }
                continue;
            }
            let forked = written
                .iter()
                .map(|path| {
                    let bytes =
                        fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
                    read_evidence(&bytes).map_err(|error| format!("{}: {error}", path.display()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut forked = forked;
            number_repeated_runs(&mut forked);
            let mut evidence = merge_evidence(forked);
            merge_setups(&mut evidence);
            outcomes.extend(evidence.tests.iter().map(|test| {
                // A test class's own work, written as a record of its own
                // (`Supercov.enterSetup`): every test of the class's file
                // runs after it.
                let setup = test.status.strip_prefix("setup:");
                OwnedTestOutcome {
                    name: test.name.clone(),
                    runner: test.runner.clone(),
                    // The module is the unit that forked a JVM of its own, so
                    // it is what a worker identity means here. The class is
                    // already in the name the framework reported.
                    package: module.directory.clone(),
                    file: class_of(&test.name)
                        .and_then(|class| declaring_file(&instrumented.declared_in, class)),
                    status: setup.unwrap_or(&test.status).to_owned(),
                    // True while the suite runs its tests one at a time, which
                    // is what `--exact-attribution` asks for. Left to run as
                    // written, JUnit may run them at once; the runtime says so
                    // per record, and a test that overlapped is credited with
                    // nothing rather than with a neighbour's work.
                    attributed: !test.unattributed,
                    setup: setup.is_some(),
                }
            }));
            parts.push(evidence);
        }
        if !silent.is_empty() {
            let _ = writeln!(
                diagnostics,
                "[supercov] {} module(s) wrote no evidence and are absent from this run: {}",
                silent.len(),
                silent.join(", ")
            );
        }
        if outcomes.iter().all(|outcome| outcome.setup) {
            // An Ant build reports through its own tasks, and one that exits
            // before them has usually failed to build: say which.
            let lifecycle = if instrumented.build == JvmBuild::Ant {
                "An Ant build reports through its <junit>, <junitlauncher> and <testng> tasks, so the build has to reach one: a build that fails before them (a dependency it cannot resolve, a compile error) records nothing"
            } else {
                "Supercov attributes through each framework's own lifecycle, so the suite has to run on the JUnit Platform or TestNG"
            };
            // A command that failed without one test reporting failed in a
            // build step before the tests (a compile error, a check over the
            // sources): that, not the framework, is what to say.
            if exit_code != 0 && instrumented.build != JvmBuild::Ant {
                return Err(format!(
                    "the test run wrote no coverage evidence: the command exited {exit_code} before any test reported, as a build that fails before its tests does (a compile error, a check over the sources). Its output above says which step failed."
                ));
            }
            return Err(format!(
                "the test run wrote no coverage evidence (the command exited {exit_code}). {lifecycle}."
            ));
        }
        let mut evidence = merge_evidence(parts);
        read_ends(&mut evidence, &instrumented.project.probes);
        measured.set(true);
        let mut run = build_frontend_run(OwnedRunInputs {
            declaration: jvm_declaration(),
            manifest: &instrumented.project.manifest,
            probes: &instrumented.project.probes,
            evidence: &evidence,
            outcomes: &outcomes,
            run_id: &request.run_id,
            generated_at: &request.started_at,
            test_exit_code: exit_code,
            coverage_model: jvm_coverage_model(),
        });
        add_values(&mut run, &evidence, &instrumented.project.value_sites);
        let (valid, mut entries) = crate::threads::both(
            || validate_frontend_report_request(&run.declaration, &run.request),
            || run.archive_entries(),
        );
        valid.map_err(|error| error.to_string())?;
        let archive_path = work_directory.join("evidence.raw.gz");
        if let Some(mutants) = &instrumented.project.mutants {
            // The run's mutants, as it listed them, beside its evidence.
            let list = crate::mutant_list::MutantsFile::listed(
                crate::mutant_list::JVM,
                crate::jvm_mutants::MUTANT_SET,
                mutants.clone(),
            );
            entries.push(crate::evidence_archive::EvidenceArchiveEntry {
                path: "mutants.json".into(),
                contents: serde_json::to_vec(&list).expect("plain data serializes"),
            });
        }
        let inputs = source_inputs.join().unwrap_or_else(crate::threads::rethrow);
        let (raw, archived) = crate::lifecycle::archive_entries(entries, inputs, &archive_path)?;
        let evidence_publication_ms = elapsed_ms(publication_started);

        let timings = RunTimings {
            initialization_ms,
            workspace_preparation_ms,
            adapter_setup_ms,
            instrumented_build_ms: 0.0,
            test_command_ms,
            evidence_publication_ms,
        };
        let metadata = RunMetadata {
            id: request.run_id.clone(),
            started_at: request.started_at.clone(),
            duration_ms: elapsed_ms(total_started),
            command: request.command.clone(),
            test_exit_code: Some(exit_code),
            integrity,
            raw_evidence: RawEvidenceMetadata {
                schema_version: raw.schema_version,
                format: raw.format.into(),
                file: raw.file.into(),
                files: raw.files,
                uncompressed_bytes: raw.uncompressed_bytes,
                compressed_bytes: raw.compressed_bytes,
            },
            isolated_build: Some(true),
            instrumented_build_cache: None,
            timings: Some(timings),
            merged: None,
            parents: None,
            source_roots: source_roots.clone(),
            copy: Some(lock.copy()),
            merged_across: None,
            recorded_by: None,
            companions: None,
            supersedes: None,
            measured_as: None,
            metrics: None,
        };
        let run_directory = publish_archived_run(&root, &metadata, &archive_path, archived)
            .map_err(|error| error.to_string())?;
        // fault-site: jvm-run.finalize-published-run
        finalize_published_run(&root, &request.run_id).map_err(|error| error.to_string())?;
        Ok(DirectJvmRunResult {
            run_id: request.run_id.clone(),
            run_directory,
            exit_code,
            tests: outcomes
                .iter()
                .filter(|outcome| !outcome.setup)
                .map(|outcome| outcome.name.as_str())
                .collect::<BTreeSet<_>>()
                .len(),
            source_files: instrumented.project.instrumented.len(),
            modules: instrumented.modules.len(),
            build: instrumented.build,
            recovered_runs,
            metadata,
        })
    })();
    let result = result.map_err(|error| {
        if !measured.get() {
            return error;
        }
        // Measured, so the copy, and where its modules wrote, is known.
        let evidence = evidence_path
            .borrow()
            .clone()
            .expect("the evidence directory is known once the tests ran");
        note_kept_evidence(&root, &evidence, &request.run_id, error)
    });
    if result.is_err() {
        let _ = remove_stored_tree_deferred(&root, &work_directory);
    }
    let release = lock.release().map_err(|error| error.to_string());
    match (result, release) {
        (Ok(result), Ok(())) => Ok(result),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

/// Each test's value probes, as its snapshot's comparisons: the outcomes a
/// mutant's weak verdict reads (`jvm_strong::value_outcomes`).
fn add_values(
    run: &mut crate::owned_evidence::OwnedFrontendRun,
    evidence: &crate::owned_evidence::OwnedEvidence,
    sites: &BTreeMap<u64, crate::jvm_strong::ValueSite>,
) {
    if sites.is_empty() {
        return;
    }
    let mut by_name = BTreeMap::<&str, BTreeMap<u64, u32>>::new();
    for test in evidence.tests.iter().filter(|test| !test.unattributed) {
        let values = by_name.entry(test.name.as_str()).or_default();
        for (probe, bits) in test.probes.iter() {
            if sites.contains_key(&u64::from(*probe)) {
                *values.entry(u64::from(*probe)).or_default() |= *bits;
            }
        }
    }
    // A test's or a class setup's: the background record is named by no
    // record of the evidence.
    for raw in &mut run.request.raw_results {
        let Some(values) = by_name.get(raw.test.as_str()) else {
            continue;
        };
        let Some(snapshot) = raw.runtime.first_mut() else {
            continue;
        };
        for (probe, bits) in values {
            let site = &sites[probe];
            snapshot
                .comparisons
                .push(crate::coverage_report::ComparisonSnapshot {
                    id: site.site.clone(),
                    outcomes: crate::jvm_strong::value_outcomes(site.kind, *bits),
                });
        }
    }
}

/// The runtime for a server a browser suite starts: sized as for a test run,
/// and with the conditions per decision a listener would otherwise arm it
/// with, since a server has none.
fn server_runtime_source(probe_count: usize, widths: &[u8]) -> String {
    let marker = "static final int[] SERVER_WIDTHS = new int[0]; // supercov:server-widths";
    let widths = widths
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    runtime_source(probe_count).replace(
        marker,
        &format!(
            "static final int[] SERVER_WIDTHS = new int[] {{{widths}}}; // supercov:server-widths"
        ),
    )
}

/// Java or Kotlin measured inside a browser suite's run: a server its tests
/// drive, built from the copy the suite runs in by the command's own build
/// (`./gradlew bootRun`, `mvn spring-boot:run`, `javac`). Its sources there
/// are rewritten with probes, and the runtime in each module's main source
/// set sweeps them on a clock into windows, credited by time; see
/// `owned_server`. A jar built before the run is not this one and is not
/// measured.
pub struct JvmServer {
    project: PreparedJvmProject,
    integrity: crate::run_store::RunIntegrity,
    source_inputs: crate::source_manifest::Inputs,
    source_roots: Option<Vec<String>>,
    directory: PathBuf,
}

impl JvmServer {
    /// Instrument the copy's Java and Kotlin for a server, or None when the
    /// project has none.
    pub fn prepare(
        root: &Path,
        workspace: &Path,
        run_id: &str,
        command: &[String],
    ) -> Result<Option<Self>, String> {
        let files = crate::jvm_project::discover_jvm_files(root, command)?;
        if files.sources.is_empty() {
            return Ok(None);
        }
        let ambient = std::env::vars().collect::<BTreeMap<_, _>>();
        // Roots named for the JavaScript source may hold no Java at all.
        let Ok(roots) = crate::source_discovery::ExplicitSourceRoots::from_environment_in(
            root, workspace, &ambient,
        ) else {
            return Ok(None);
        };
        if roots
            .as_ref()
            .is_some_and(|roots| !files.sources.iter().any(|(file, _)| roots.contains(file)))
        {
            return Ok(None);
        }
        let source_roots = crate::source_discovery::configured_source_roots(&ambient);
        let mut integrity_inputs = jvm_integrity_inputs(&files, command);
        crate::source_discovery::fold_roots_into_configuration(
            &mut integrity_inputs.execution_configuration,
            source_roots.as_deref(),
        );
        let source_inputs =
            crate::source_capture::capture(root, "jvm", integrity_inputs.assertion_paths())?;
        let integrity = create_explicit_run_integrity(
            root,
            &integrity_inputs,
            &FrontendIntegrityInputs::embedded_jvm(),
        )
        .map_err(|error| error.to_string())?;
        let project = prepare_jvm_project(workspace, command, roots.as_ref())?;
        if project.instrumented.is_empty() {
            return Ok(None);
        }
        project
            .instrumented
            .iter()
            .try_for_each(|(relative, instrumented)| {
                // fault-site: jvm-run.prepare.write-1
                write(&workspace.join(relative), instrumented)
            })?;
        let probe_count = project
            .probes
            .keys()
            .max()
            .map_or(0, |highest| *highest as usize + 1);
        kotlin_helper_files(project.instrumented.iter().map(|(file, text)| (file, text)))
            .iter()
            .try_for_each(|file| {
                // fault-site: jvm-run.prepare.kotlin-conditions
                write(&workspace.join(file), KOTLIN_CONDITIONS_SOURCE)
            })?;
        let runtime = server_runtime_source(probe_count, &project.decision_widths);
        let multiplatform = multiplatform_modules(&project.files);
        let modules = project
            .files
            .sources
            .iter()
            .map(|(relative, _)| module_of(relative))
            .collect::<BTreeSet<_>>();
        // A source instrumented above is in a module.
        modules.iter().try_for_each(|module| {
            let main = if multiplatform.contains(module) {
                "jvmMain"
            } else {
                "main"
            };
            // fault-site: jvm-run.prepare.write-2
            write(
                &source_root(&workspace.join(module), main)
                    .join(PACKAGE_DIRECTORY)
                    .join("Supercov.java"),
                &runtime,
            )
        })?;
        let directory = root.join(".supercov/work").join(run_id).join("jvm");
        // fault-site: jvm-run.prepare.create-dir-all
        fs::create_dir_all(directory.join("evidence")).map_err(|error| error.to_string())?;
        Ok(Some(Self {
            project,
            integrity,
            source_inputs,
            source_roots,
            directory,
        }))
    }

    /// The source this server was instrumented from.
    pub fn source_fingerprint(&self) -> String {
        self.integrity.fingerprint.source.clone()
    }

    pub fn source_files(&self) -> usize {
        self.project.instrumented.len()
    }

    /// What the suite's environment needs for a server it builds to write
    /// its windows.
    pub fn environment(&self) -> BTreeMap<String, String> {
        BTreeMap::from([(
            "SUPERCOV_JVM_SERVER_EVIDENCE_DIR".into(),
            self.directory.join("evidence").display().to_string(),
        )])
    }

    /// Build what the server ran as a run of its own, to be published under
    /// the metadata the returned step is given. None when no instrumented
    /// server ran, or no browser test reported.
    pub fn build_run<'a>(
        self,
        root: &'a Path,
        _evidence_run_id: &str,
        _run: &RunMetadata,
        served: &[crate::served_tests::ServedTest],
        _diagnostics: &mut dyn Write,
    ) -> Result<Option<crate::served_tests::PreparedRun<'a>>, String> {
        if !crate::owned_server::has_run(root, &self.directory, "jvm", served)? {
            return Ok(None);
        }
        let served = served.to_vec();
        Ok(Some(Box::new(move |metadata, diagnostics| {
            crate::owned_server::publish(
                root,
                crate::owned_server::OwnedServer {
                    language: "Java/Kotlin",
                    declaration: jvm_declaration(),
                    environment: "jvm",
                    coverage_model: jvm_coverage_model(),
                    manifest: &self.project.manifest,
                    probes: &self.project.probes,
                    widths: &self.project.decision_widths,
                    integrity: &self.integrity,
                    source_inputs: &self.source_inputs,
                    source_roots: self.source_roots.clone(),
                    directory: &self.directory,
                    source_files: self.project.instrumented.len(),
                },
                metadata,
                &served,
                diagnostics,
            )
        })))
    }
}

#[cfg(test)]
mod strong_tests {
    use super::*;

    #[test]
    fn kotlin_s_junit_4_assertions_bring_junit_4() {
        let catalog = "kotlin-junit = { module = \"org.jetbrains.kotlin:kotlin-test-junit\", version.ref = \"kotlin\" }";
        assert!(frameworks(catalog).unwrap().junit4);
        assert!(
            frameworks("testImplementation(kotlin(\"test-junit\"))")
                .unwrap()
                .junit4
        );
        let jupiter = "testImplementation(\"org.jetbrains.kotlin:kotlin-test-junit5\")";
        assert_eq!(frameworks(jupiter), None);
        assert_eq!(
            frameworks("testImplementation(kotlin(\"test-junit5\"))"),
            None
        );
    }

    /// `file:line:column message` of each error read.
    pub(super) fn read_errors(output: &str, workspace: &Path) -> Vec<String> {
        compile_errors(output, workspace)
            .into_iter()
            .map(|error| {
                format!(
                    "{}:{}:{} {}",
                    error.file, error.line, error.column, error.message
                )
            })
            .collect()
    }

    /// javac's and kotlinc's errors as Maven, Gradle and Ant print them, in
    /// Kotlin's old form and its new one.
    #[test]
    fn a_build_s_compiler_errors_are_read_in_every_format() {
        let output = "\
[ERROR] /w/copy/src/main/java/a/A.java:[12,34] no suitable method found for add(int,int,java.lang.String,int)
/w/copy/src/main/java/a/B.java:7: error: incompatible types: int cannot be converted to String
        return com.supercorp.supercov.Supercov.rZ(0, 3, s);
                                                 ^
    [javac] /w/copy/src/a/Ant.java:8: error: cannot find symbol
    [javac]     int a = b;
    [javac]             ^
e: file:///w/copy/src/main/kotlin/a/C.kt:3:9 Unresolved reference 'minus'.
[ERROR] file:///w/copy/src/main/kotlin/a/with%20space/C2.kt:3:19 Unresolved reference 'plus'.
e: /w/copy/src/main/kotlin/a/D.kt: (4, 2): Type mismatch
[ERROR] /w/copy/src/main/kotlin/a/D2.kt: (4, 12) Unresolved reference: it
[ERROR] /elsewhere/E.java:[1,1] not the copy's
[ERROR] /w/copy2/src/E.java:[1,1] not the copy's either
w: file:///w/copy/src/main/kotlin/a/F.kt:3:9 Variable 'x' is never used
/w/copy/src/main/java/a/F.java:7: warning: [removal] stop() is deprecated
";
        assert_eq!(
            read_errors(output, Path::new("/w/copy")),
            [
                "src/main/java/a/A.java:12:34 no suitable method found for add(int,int,java.lang.String,int)",
                "src/main/java/a/B.java:7:50 incompatible types: int cannot be converted to String",
                "src/a/Ant.java:8:13 cannot find symbol",
                "src/main/kotlin/a/C.kt:3:9 Unresolved reference 'minus'.",
                "src/main/kotlin/a/with space/C2.kt:3:19 Unresolved reference 'plus'.",
                "src/main/kotlin/a/D.kt:4:2 Type mismatch",
                "src/main/kotlin/a/D2.kt:4:12 Unresolved reference: it",
            ]
        );
    }

    /// On Windows the same, with its own separators and a drive, and in the
    /// copy's own names always `/`.
    #[test]
    fn a_compiler_s_windows_paths_are_the_copy_s_files() {
        let output = "\
[ERROR] /C:/w/copy/src/main/java/a/A.java:[12,34] cannot find symbol
[ERROR] C:\\w\\copy\\src\\main\\java\\a\\A2.java:[13,34] cannot find symbol
C:\\w\\copy\\src\\main\\java\\a\\B.java:7: error: incompatible types
        return x;
               ^
e: file:///C:/w/copy/src/main/kotlin/a/C.kt:3:9 Unresolved reference 'minus'.
e: C:\\w\\copy\\src\\main\\kotlin\\a\\D.kt: (4, 2): Type mismatch
[ERROR] C:\\w\\copy\\src\\main\\kotlin\\a\\D2.kt: (4, 12) Unresolved reference: it
";
        assert_eq!(
            read_errors(output, Path::new("C:\\w\\copy")),
            [
                "src/main/java/a/A.java:12:34 cannot find symbol",
                "src/main/java/a/A2.java:13:34 cannot find symbol",
                "src/main/java/a/B.java:7:16 incompatible types",
                "src/main/kotlin/a/C.kt:3:9 Unresolved reference 'minus'.",
                "src/main/kotlin/a/D.kt:4:2 Type mismatch",
                "src/main/kotlin/a/D2.kt:4:12 Unresolved reference: it",
            ]
        );
    }

    /// A file that cannot be read is placed by its path below a source
    /// root.
    #[test]
    fn a_class_named_by_its_simple_name_is_found_from_its_file() {
        let nowhere = Path::new("/nonexistent");
        assert_eq!(
            class_of_file(nowhere, "src/test/java/net/x/FooTest.java", "FooTest"),
            "net.x.FooTest"
        );
        assert_eq!(
            class_of_file(nowhere, "module/src/test/kotlin/a/BarTest.kt", "BarTest"),
            "a.BarTest"
        );
        assert_eq!(class_of_file(nowhere, "Top.java", "Top"), "Top");
    }

    /// A file that can be read is in the package it declares, wherever it
    /// is: an Ant tree's `test/app/CalcTest.java` declares `app.CalcTest`,
    /// a Kotlin file says its package with no semicolon, and a file that
    /// declares none is in the default package.
    #[test]
    fn a_class_named_by_its_simple_name_is_in_its_file_s_declared_package() {
        let root = std::env::temp_dir().join(format!(
            "supercov-class-of-file-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for (file, source) in [
            (
                "test/app/CalcTest.java",
                "// header\npackage app;\n\npublic class CalcTest {}\n",
            ),
            ("test/k/KTest.kt", "package a.b\n\nclass KTest\n"),
            ("test/Plain.java", "public class Plain {}\n"),
        ] {
            write(&root.join(file), source).unwrap();
        }
        assert_eq!(
            class_of_file(&root, "test/app/CalcTest.java", "CalcTest"),
            "app.CalcTest"
        );
        assert_eq!(
            class_of_file(&root, "test/k/KTest.kt", "KTest"),
            "a.b.KTest"
        );
        assert_eq!(class_of_file(&root, "test/Plain.java", "Plain"), "Plain");
        // One that cannot be read is placed by its path.
        assert_eq!(
            crate::fault::during("fs.read_to_string#jvm-run.class-of-file", || {
                class_of_file(&root, "test/app/CalcTest.java", "CalcTest")
            }),
            "test.app.CalcTest"
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_jvm_plan_names_runnable_candidates_and_their_modules() {
        let tests = vec![
            StrongTest {
                class: "a.T".into(),
                name: "a.T#one()".into(),
                module: ".".into(),
                limit_ms: 5,
                runnable: true,
            },
            StrongTest {
                class: "a.T".into(),
                name: "a.T#t\two()".into(),
                module: "core".into(),
                limit_ms: 0,
                runnable: true,
            },
            StrongTest {
                class: "a.T".into(),
                name: "a.T#failed()".into(),
                module: ".".into(),
                limit_ms: 0,
                runnable: false,
            },
        ];
        let mutants = vec![StrongMutant {
            id: "src/A.java:1:1-1:5:Math:-".into(),
            file: "src/A.java".into(),
            index: 3,
            candidates: vec![0, 1, 2],
        }];
        let slots = BTreeMap::from([("src/A.java".to_owned(), 7)]);
        assert_eq!(
            strong_plan_text(&tests, &mutants, &slots),
            "T\t0\ta.T\ta.T#one()\t5\t.\nT\t1\ta.T\ta.T#t\\two()\t0\tcore\nM\t0\tsrc/A.java:1:1-1:5:Math:-\t7\t3\t.,core\t0,1\n"
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_ant_command_naming_another_build_file_is_sent_to_its_directory() {
        let root = Path::new("/p");
        let command = |words: &[&str]| {
            words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ant_build_file_elsewhere(root, &command(&["ant", "-f", "sub/build.xml", "test"])),
            Some(PathBuf::from("/p/sub"))
        );
        assert_eq!(
            ant_build_file_elsewhere(
                root,
                &command(&["/opt/ant/bin/ant", "-buildfile", "./build.xml"])
            ),
            None
        );
        assert_eq!(
            ant_build_file_elsewhere(root, &command(&["ant", "test"])),
            None
        );
        assert_eq!(
            ant_build_file_elsewhere(root, &command(&["mvn", "-f", "x/pom.xml"])),
            None
        );
        assert_eq!(
            ant_build_file_elsewhere(root, &command(&["ant", "-f"])),
            None
        );
    }

    /// The runtime class compiles with the project's main sources, under the
    /// project's own `--release`: gson builds for Java 7, where a lambda, a
    /// method reference or a type argument left to a conditional's context
    /// does not compile and the whole build failed.
    #[test]
    fn the_runtime_class_compiles_for_java_7() {
        for (number, line) in RUNTIME_SOURCE.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") || code.starts_with('*') || code.starts_with("/*") {
                continue;
            }
            let code = code.split("//").next().unwrap_or_default();
            assert!(
                !code.contains("->") && !code.contains("::"),
                "Supercov.java:{}: Java 8 syntax in a class built for Java 7: {line}",
                number + 1
            );
            // Java 7 infers no type argument from a conditional's context.
            assert!(
                !code.contains("? as("),
                "Supercov.java:{}: a generic call Java 7 cannot infer: {line}",
                number + 1
            );
        }
    }

    /// The copy's evidence directory is emptied before a run: an earlier
    /// run's file is gone. One outside the project's store is refused.
    #[test]
    fn the_evidence_directory_starts_each_run_empty() {
        let root = std::env::temp_dir().join(format!(
            "supercov-jvm-evidence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let directory = root.join(".supercov/workspaces/workspace/.p.jvm-evidence");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("old.bin"), b"earlier").unwrap();
        fresh_evidence_directory(&root, &directory).unwrap();
        assert!(directory.is_dir());
        assert!(!directory.join("old.bin").exists());
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        assert!(fresh_evidence_directory(&root, &elsewhere).is_err());
        fs::remove_dir_all(&root).ok();
    }

    /// A Maven module's output is carried to the next run with the digest of
    /// each of its sources; a source rewritten to the same bytes is dated
    /// before the copy, so Maven finds the carried classes current for it,
    /// and one that changed keeps its new time. A module whose output was not
    /// carried is never touched.
    #[test]
    fn a_module_s_output_is_carried_and_only_unchanged_sources_look_compiled() {
        let base = std::env::temp_dir().join(format!(
            "supercov-carried-build-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let previous = base.join("previous");
        let file = |root: &Path, relative: &str, text: &str| {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        file(&previous, "pom.xml", "<project/>");
        file(&previous, "target/classes/A.class", "class");
        file(&previous, "src/main/java/A.java", "class A {}");
        file(&previous, "src/main/java/B.java", "class B {}");
        // The time A.java had when the last run compiled it, long before any
        // time this run takes.
        let compiled_from =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(previous.join("src/main/java/A.java"))
            .unwrap()
            .set_modified(compiled_from)
            .unwrap();
        // A module of its own with no output to carry.
        file(&previous, "tool/pom.xml", "<project/>");
        file(&previous, "tool/src/main/java/T.java", "class T {}");

        // Neither a tool's directory nor a dependency's is a module's source.
        file(&previous, ".git/X.java", "class X {}");
        file(&previous, "node_modules/p/Y.java", "class Y {}");
        file(&previous, "src/main/kotlin/K.kt", "class K");

        let carried = carried_build(JvmBuild::Maven, &previous);
        assert_eq!(carried.outputs, [PathBuf::from("target")]);
        assert_eq!(
            carried.digests.keys().cloned().collect::<Vec<_>>(),
            [
                PathBuf::from("src/main/java/A.java"),
                PathBuf::from("src/main/java/B.java"),
                PathBuf::from("src/main/kotlin/K.kt"),
            ]
        );
        assert!(carried_build(JvmBuild::Ant, &previous).outputs.is_empty());
        assert!(carried_build(JvmBuild::Plain, &previous).outputs.is_empty());

        // Gradle's project output and its root directory.
        let gradle = base.join("gradle");
        file(&gradle, "build.gradle.kts", "");
        file(&gradle, "build/classes/G.class", "class");
        file(&gradle, ".gradle/state", "");
        file(&gradle, "src/main/java/G.java", "class G {}");
        // A build of its own below it keeps its state beside its own script,
        // and its scripts among the sources make no project of them.
        file(&gradle, "buildSrc/build.gradle.kts", "");
        file(&gradle, "buildSrc/build/classes/P.class", "class");
        file(&gradle, "buildSrc/.gradle/state", "");
        file(&gradle, "buildSrc/src/main/kotlin/P.kt", "class P");
        file(&gradle, "buildSrc/src/main/kotlin/ours.gradle.kts", "");
        // Named after its directory, as each of Spring Framework's is.
        file(&gradle, "core/core.gradle", "");
        file(&gradle, "core/build/classes/C.class", "class");
        file(&gradle, "core/src/main/java/C.java", "class C {}");
        // Built by the root's script alone, as each of Apache Kafka's is.
        file(&gradle, "client/build/tmp/state", "");
        file(&gradle, "client/src/main/java/D.java", "class D {}");
        // A package of the name of an output is source.
        file(&gradle, "core/src/main/java/build/E.java", "class E {}");
        let carried_gradle = carried_build(JvmBuild::Gradle, &gradle);
        assert_eq!(
            carried_gradle.outputs.iter().collect::<BTreeSet<_>>(),
            [
                ".gradle",
                "build",
                "buildSrc/.gradle",
                "buildSrc/build",
                "client/build",
                "core/build"
            ]
            .map(PathBuf::from)
            .iter()
            .collect()
        );
        assert_eq!(
            carried_gradle.digests.keys().cloned().collect::<Vec<_>>(),
            [
                "buildSrc/src/main/kotlin/P.kt",
                "client/src/main/java/D.java",
                "core/src/main/java/C.java",
                "src/main/java/G.java",
            ]
            .map(PathBuf::from)
        );

        let workspace = base.join("workspace");
        file(&workspace, "src/main/java/A.java", "class A {}");
        file(&workspace, "src/main/java/B.java", "class B { int b; }");
        file(&workspace, "tool/src/main/java/T.java", "class T {}");
        let copied_at = std::time::SystemTime::now();
        restore_source_times(&workspace, &carried);
        let modified = |relative: &str| {
            fs::metadata(workspace.join(relative))
                .unwrap()
                .modified()
                .unwrap()
        };
        let recent = copied_at - std::time::Duration::from_secs(1);
        assert_eq!(modified("src/main/java/A.java"), compiled_from);
        assert!(modified("src/main/java/B.java") >= recent);
        assert!(modified("tool/src/main/java/T.java") >= recent);
        fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn an_ant_source_root_is_the_directory_less_the_package() {
        let root = |relative: &str, package: &str| {
            ant_source_root(relative, &format!("// header\npackage {package};\n"))
        };
        assert_eq!(
            root("main/plugin-forms/src/org/ametys/A.java", "org.ametys").as_deref(),
            Some("main/plugin-forms/src")
        );
        assert_eq!(
            root("src/main/app/Calc.java", "app").as_deref(),
            Some("src/main")
        );
        assert_eq!(root("app/Calc.java", "app").as_deref(), Some(""));
        assert_eq!(
            ant_source_root("src/Loose.java", "class Loose {}").as_deref(),
            Some("src")
        );
        assert_eq!(
            root("src/elsewhere/A.java", "org.acme"),
            None,
            "a package that does not match its directory says nothing"
        );
    }

    /// The Ametys harness: `<junit>` inside `<jacoco:coverage>`, after the
    /// task that resolves its classpath.
    #[test]
    fn the_formatter_joins_each_junit_task_and_is_compiled_against_its_classpath() {
        let build = r#"<project>
    <target name="test" depends="jar">
        <ivy:cachepath conf="test" pathid="test.classpath"/>
        <jacoco:coverage>
            <junit fork="true" printsummary="yes">
                <classpath>
                    <path refid="test.classpath"/>
                    <pathelement location="${classes}"/>
                </classpath>
                <formatter type="xml"/>
                <batchtest todir="x"><fileset dir="test/src"/></batchtest>
            </junit>
        </jacoco:coverage>
    </target>
    <target name="quick"><junit classpath="lib/junit.jar"/></target>
</project>"#;
        let patched = with_ant_formatter(
            build,
            Path::new("/w/src"),
            Path::new("/w/platform"),
            Path::new("/w/testng"),
            Path::new("/w/classes"),
        )
        .expect("changed");
        let compile = "<mkdir dir=\"/w/classes\"/><javac srcdir=\"/w/src\" destdir=\"/w/classes\" includeantruntime=\"true\"";
        // Compiled after the classpath exists and before the coverage wrapper.
        let resolved = patched.find("<ivy:cachepath").unwrap();
        let compiled = patched.find(compile).unwrap();
        let wrapper = patched.find("<jacoco:coverage>").unwrap();
        assert!(resolved < compiled && compiled < wrapper, "{patched}");
        assert!(
            patched[compiled..wrapper].contains("<path refid=\"test.classpath\"/>"),
            "{patched}"
        );
        assert!(patched.contains("<junit fork=\"true\" printsummary=\"yes\"><classpath><pathelement location=\"/w/classes\"/></classpath><formatter classname=\"com.supercorp.supercov.SupercovAntFormatter\" usefile=\"false\"/>"), "{patched}");
        // An empty task gets a body.
        assert!(patched.contains("<junit classpath=\"lib/junit.jar\"><classpath><pathelement location=\"/w/classes\"/></classpath><formatter classname=\"com.supercorp.supercov.SupercovAntFormatter\" usefile=\"false\"/></junit>"), "{patched}");
        assert_eq!(patched.matches("<javac ").count(), 2);
        assert_eq!(
            with_ant_formatter(
                "<project><target name=\"t\"><echo/></target></project>",
                Path::new("/s"),
                Path::new("/p"),
                Path::new("/n"),
                Path::new("/c")
            ),
            None
        );
        // A task on the JUnit Platform gets the platform listener, compiled
        // from its own sources.
        let launcher = with_ant_formatter(
            "<project><target name=\"t\"><junitlauncher><classpath refid=\"cp\"/><testclasses><fileset dir=\"t\"/></testclasses></junitlauncher></target></project>",
            Path::new("/w/src"),
            Path::new("/w/platform"),
            Path::new("/w/testng"),
            Path::new("/w/classes"),
        )
        .expect("changed");
        assert!(
            launcher.contains("<javac srcdir=\"/w/platform\""),
            "{launcher}"
        );
        assert!(
            launcher.contains("<classpath refid=\"cp\"/></javac>"),
            "{launcher}"
        );
        assert!(
            launcher.contains("<listener classname=\"com.supercorp.supercov.SupercovListener\"/>"),
            "{launcher}"
        );
        // Inside a container that runs its tasks in order the compilation
        // goes right before the task, after what defines its classpath; a
        // copied classpath keeps no id of its own.
        let ordered = with_ant_formatter(
            "<project><target name=\"t\"><sequential><path id=\"cp\"/><junit><classpath id=\"x\" refid=\"cp\"/></junit></sequential></target></project>",
            Path::new("/w/src"),
            Path::new("/w/platform"),
            Path::new("/w/testng"),
            Path::new("/w/classes"),
        )
        .expect("changed");
        assert!(
            ordered.find("<path id=\"cp\"/>").unwrap() < ordered.find("<mkdir").unwrap(),
            "{ordered}"
        );
        assert!(ordered.contains("<javac srcdir=\"/w/src\" destdir=\"/w/classes\" includeantruntime=\"true\" debug=\"true\" encoding=\"UTF-8\"><classpath refid=\"cp\"/></javac>"), "{ordered}");
        assert_eq!(
            without_ids("<path id='a' refid=\"b\"/>"),
            "<path refid=\"b\"/>"
        );
        // TestNG takes the listener in its own attribute, kept beside the
        // project's own listeners, and its classpath attribute is copied.
        let testng = with_ant_formatter(
            "<project><target name=\"t\"><testng classpathref=\"cp\" listeners=\"a.Mine\"><classfileset dir=\"out\"/></testng><testng classpathref=\"cp\"/></target></project>",
            Path::new("/w/src"),
            Path::new("/w/platform"),
            Path::new("/w/testng"),
            Path::new("/w/classes"),
        )
        .expect("changed");
        assert!(
            testng.contains("listeners=\"a.Mine,com.supercorp.supercov.SupercovTestNGListener\""),
            "{testng}"
        );
        assert!(testng.contains("<testng listeners=\"com.supercorp.supercov.SupercovTestNGListener\" classpathref=\"cp\">"), "{testng}");
        assert!(testng.contains("<javac srcdir=\"/w/testng\" destdir=\"/w/classes\" includeantruntime=\"true\" debug=\"true\" encoding=\"UTF-8\"><classpath refid=\"cp\"/></javac>"), "{testng}");
    }

    /// What a task holds is read as markup, not as text: a value that
    /// mentions `listeners=` or ` id=` is a value, a stray closing tag closes
    /// nothing, and only the task's own classpath is copied.
    #[test]
    fn a_task_is_patched_by_its_markup_not_its_text() {
        let patch = |build: &str| {
            with_ant_formatter(
                build,
                Path::new("/w/src"),
                Path::new("/w/platform"),
                Path::new("/w/testng"),
                Path::new("/w/classes"),
            )
            .expect("changed")
        };
        let testng = patch(
            "<project><target name=\"t\"><testng description=\"see listeners=x\" classpathref=\"cp\"/></target></project>",
        );
        assert!(
            testng.contains("<testng listeners=\"com.supercorp.supercov.SupercovTestNGListener\" description=\"see listeners=x\""),
            "{testng}"
        );
        let junit = patch(
            "<project><target name=\"t\"></echo><junit></classpath><batchtest><fileset dir=\"t\"><include name=\"**\"/></fileset></batchtest><classpath id=\"own\"><pathelement path=\"a id='b'\"/></classpath></junit></target></project>",
        );
        assert!(
            junit.contains("<javac srcdir=\"/w/src\" destdir=\"/w/classes\" includeantruntime=\"true\" debug=\"true\" encoding=\"UTF-8\"><classpath><pathelement path=\"a id='b'\"/></classpath></javac><junit>"),
            "{junit}"
        );
    }

    /// The tests of a named Java module run on the class path in the copy,
    /// where the listener is found, unless the pom chooses a path itself.
    #[test]
    fn a_named_module_s_tests_run_on_the_class_path() {
        let property = "<surefire.useModulePath>false</surefire.useModulePath>";
        let run = |pom: &str, named: &[&str]| {
            let root = temporary_root("class-path");
            write(&root.join("pom.xml"), pom).unwrap();
            for file in named {
                write(&root.join(file), "module app {}\n").unwrap();
            }
            // A second named module is said once with the first.
            write(&root.join("more/pom.xml"), pom).unwrap();
            for file in named {
                write(&root.join("more").join(file), "module more {}\n").unwrap();
            }
            write(
                &root.join("more/src/test/java/more/MoreTest.java"),
                "package more;\n\nclass MoreTest {}\n",
            )
            .unwrap();
            write(
                &root.join("src/main/java/app/Api.java"),
                "package app;\n\nclass Api { int size() { return 1; } }\n",
            )
            .unwrap();
            write(
                &root.join("src/test/java/app/ApiTest.java"),
                "package app;\n\nclass ApiTest {}\n",
            )
            .unwrap();
            let command = ["mvn".to_owned(), "test".to_owned()];
            let instrumented =
                instrument_workspace(&root, &root.join("evidence"), &command, false, None, None)
                    .expect("instrument");
            let text = fs::read_to_string(root.join("pom.xml")).unwrap();
            fs::remove_dir_all(&root).ok();
            (text, instrumented.relaxed == [ON_THE_CLASS_PATH])
        };
        let info = ["src/main/java/module-info.java"];
        for framework in ["junit-jupiter", "testng"] {
            let pom = format!(
                "<project><build><properties></properties></build><dependencies><dependency><artifactId>{framework}</artifactId></dependency></dependencies></project>"
            );
            let (text, said) = run(&pom, &info);
            assert!(
                text.contains(&format!(
                    "<properties>\n    {property}\n  </properties>\n</project>"
                )),
                "{text}"
            );
            assert!(said);
            assert!(!run(&pom, &[]).1);
        }
        let (text, _) = run(
            "<project><properties>\n    <a>1</a>\n  </properties></project>",
            &info,
        );
        assert!(
            text.contains(&format!("<a>1</a>\n    {property}\n  </properties>")),
            "{text}"
        );
        let own = "<project><properties><surefire.useModulePath>true</surefire.useModulePath></properties></project>";
        let (text, said) = run(own, &info);
        assert!(!text.contains(property) && !said, "{text}");
        assert_eq!(maven_on_the_class_path("<project/>"), None);
    }

    /// A test two batches both run is reported twice, the second numbered.
    #[test]
    fn a_test_run_again_is_numbered() {
        let test = |name: &str| crate::owned_evidence::OwnedTestEvidence {
            duration_ms: None,
            name: name.to_owned(),
            ..Default::default()
        };
        // A JVM that ran no test, as a batch matching no class forks, names
        // nothing; nor does a build that forked none.
        let mut forked = [
            crate::owned_evidence::OwnedEvidence {
                tests: vec![test("A#one"), test("A#two")],
                ..Default::default()
            },
            crate::owned_evidence::OwnedEvidence::default(),
            crate::owned_evidence::OwnedEvidence {
                tests: vec![test("A#one")],
                ..Default::default()
            },
        ];
        number_repeated_runs(&mut forked);
        let names = forked
            .iter()
            .flat_map(|evidence| evidence.tests.iter().map(|test| test.name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(names, ["A#one", "A#two", "A#one [2]"]);
        number_repeated_runs(&mut []);
        // A class's setup recorded by two JVMs is not a test run again.
        let mut setups = [
            crate::owned_evidence::OwnedEvidence {
                tests: vec![setup("A#<class setup>", "setup:passed", &[(1, 1)])],
                ..Default::default()
            },
            crate::owned_evidence::OwnedEvidence {
                tests: vec![setup("A#<class setup>", "setup:passed", &[(1, 2)])],
                ..Default::default()
            },
        ];
        number_repeated_runs(&mut setups);
        assert!(
            setups
                .iter()
                .all(|evidence| evidence.tests[0].name == "A#<class setup>")
        );
    }

    fn setup(
        name: &str,
        status: &str,
        probes: &[(u32, u32)],
    ) -> crate::owned_evidence::OwnedTestEvidence {
        crate::owned_evidence::OwnedTestEvidence {
            duration_ms: None,
            name: name.to_owned(),
            status: status.to_owned(),
            probes: probes.iter().copied().collect(),
            vectors: vec![crate::owned_evidence::PackedVector {
                decision: 0,
                key: probes.len() as u64,
            }],
            ..Default::default()
        }
    }

    /// The records of one class's setup, or of what ran outside every
    /// test, that several JVMs wrote are one: every probe with every bit
    /// any saw, every vector, and failed where any failed. Tests are kept
    /// as they are, in order.
    #[test]
    fn setups_several_jvms_recorded_are_merged() {
        let test = |name: &str| crate::owned_evidence::OwnedTestEvidence {
            duration_ms: None,
            name: name.to_owned(),
            status: "passed".to_owned(),
            ..Default::default()
        };
        let mut evidence = crate::owned_evidence::OwnedEvidence {
            tests: vec![
                setup("#<outside every test>", "setup:passed", &[(1, 1)]),
                test("A#one"),
                setup("#<outside every test>", "setup:failed", &[(1, 2), (2, 1)]),
                test("A#one"),
                setup("#<outside every test>", "setup:passed", &[(3, 1)]),
            ],
            ..Default::default()
        };
        merge_setups(&mut evidence);
        let names = evidence
            .tests
            .iter()
            .map(|test| test.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["#<outside every test>", "A#one", "A#one"]);
        let merged = &evidence.tests[0];
        assert_eq!(merged.status, "setup:failed");
        assert_eq!(
            merged.probes,
            crate::owned_evidence::Probes::from_iter([(1, 3), (2, 1), (3, 1)]),
            "{merged:?}"
        );
        // The first and the last saw the same one.
        assert_eq!(merged.vectors.len(), 2);
    }

    /// A file of no tags -- an XML declaration alone -- has no task to
    /// change; a task the file never closes, at its top level, still gets
    /// the compilation in front of it and the formatter inside.
    #[test]
    fn a_task_alone_or_unclosed_is_still_given_the_formatter() {
        let formatted = |text: &str| {
            with_ant_formatter(
                text,
                Path::new("/w/src"),
                Path::new("/w/platform"),
                Path::new("/w/testng"),
                Path::new("/w/classes"),
            )
        };
        assert_eq!(formatted("<?xml version=\"1.0\"?>"), None);
        let unclosed = formatted("<junit>").expect("changed");
        assert!(
            unclosed.starts_with("<mkdir dir=\"/w/classes\"/><javac srcdir=\"/w/src\""),
            "{unclosed}"
        );
        assert!(
            unclosed.ends_with(&format!(
                "<formatter classname=\"{ANT_FORMATTER_CLASS}\" usefile=\"false\"/>"
            )),
            "{unclosed}"
        );
    }

    use super::*;

    /// A catalog accessor counts only as itself, not as the start of a
    /// longer one; a class's file is found by its path from the source root
    /// or at the root itself; and only plain `<name>value</name>` children
    /// are read.
    #[test]
    fn catalog_accessors_class_files_and_xml_children_are_read_exactly() {
        let catalog = BTreeMap::from([("kotlin".to_owned(), "org.jetbrains:kotlin".to_owned())]);
        for (text, named) in [
            ("implementation(libs.kotlin)", true),
            ("implementation libs.kotlin", true),
            ("libs.kotlin.reflect", false),
            ("libs.kotlinx", false),
            ("libs.kotlin-x", false),
            ("libs.kotlin_x", false),
        ] {
            assert_eq!(
                with_catalog(text, &catalog).ends_with("\norg.jetbrains:kotlin"),
                named,
                "{text}"
            );
        }
        let declared_in = BTreeMap::from([
            ("Foo".to_owned(), "Foo.java".to_owned()),
            ("Bar".to_owned(), "src/MyBar.java".to_owned()),
        ]);
        assert_eq!(
            declaring_file(&declared_in, "Foo").as_deref(),
            Some("Foo.java")
        );
        assert_eq!(
            declaring_file(&declared_in, "pkg.Bar").as_deref(),
            Some("src/MyBar.java")
        );
        let only = BTreeMap::from([("Baz".to_owned(), "src/MyBar.java".to_owned())]);
        assert_eq!(declaring_file(&only, "pkg.Bar"), None);
        assert_eq!(
            xml_children("<a>1</a><!-- c --><b x=\"y\">2</b><?pi?></c><d> 4 </d><e>open"),
            [
                ("a".to_owned(), "1".to_owned()),
                ("d".to_owned(), "4".to_owned())
            ]
        );
        assert!(xml_children("<unclosed").is_empty());
    }

    #[test]
    fn only_a_project_that_asked_for_parallel_execution_is_told_it_lost_it() {
        // The line is worth printing when something was taken away and noise
        // when nothing was: most projects never enable it, and a diagnostic on
        // every run is one nobody reads by the time it matters.
        assert!(asks_for_parallel_execution(Some(
            "junit.jupiter.execution.parallel.enabled=true\n"
        )));
        assert!(asks_for_parallel_execution(Some(
            "  junit.jupiter.execution.parallel.enabled = True  \n"
        )));
        assert!(!asks_for_parallel_execution(Some(
            "junit.jupiter.execution.parallel.enabled=false\n"
        )));
        // Naming the mode without enabling it leaves the suite sequential, so
        // nothing was taken away.
        assert!(!asks_for_parallel_execution(Some(
            "junit.jupiter.execution.parallel.mode.default=concurrent\n"
        )));
        assert!(!asks_for_parallel_execution(None));
        assert!(!asks_for_parallel_execution(Some("")));
    }

    #[test]
    fn parallel_execution_is_turned_off_without_discarding_what_else_was_set() {
        // Two tests running at once share one probe array, so neither can be
        // credited with what it reached. The runtime notices and says so; this
        // is the half that means it never has to.
        let existing = "junit.jupiter.testinstance.lifecycle.default=per_class\n\
                        junit.jupiter.execution.parallel.enabled=true\n\
                        junit.jupiter.displayname.generator.default=org.junit.jupiter.api.DisplayNameGenerator$ReplaceUnderscores\n";
        let updated = sequential_properties(Some(existing));
        assert!(updated.contains("junit.jupiter.execution.parallel.enabled=false"));
        assert!(
            !updated.contains("parallel.enabled=true"),
            "the project's own setting must not survive:\n{updated}"
        );
        // Everything the project chose for reasons of its own stays.
        assert!(updated.contains("testinstance.lifecycle.default=per_class"));
        assert!(updated.contains("displayname.generator.default"));

        // And a project with no properties at all still gets the setting.
        assert!(
            sequential_properties(None).contains("junit.jupiter.execution.parallel.enabled=false")
        );
    }

    #[test]
    fn a_command_that_starts_maven_itself_is_told_from_one_that_does_not() {
        assert!(starts_maven(&["./mvnw".to_owned(), "verify".to_owned()]));
        assert!(starts_maven(&["mvn".to_owned()]));
        assert!(!starts_maven(&["make".to_owned(), "test".to_owned()]));
    }

    /// Only what may run tests is kept from being up to date, in the
    /// dialect of each script.
    #[test]
    fn gradle_is_told_to_run_the_tests_again() {
        let groovy = gradle_tests_always_run(false);
        assert!(
            groovy.contains(
                "    tasks.withType(org.gradle.api.tasks.testing.Test).configureEach {\n        outputs.upToDateWhen { false }\n    }\n"
            ),
            "{groovy}"
        );
        assert!(
            groovy.contains("tasks.withType(org.gradle.api.tasks.JavaExec).configureEach {"),
            "{groovy}"
        );
        let kotlin = gradle_tests_always_run(true);
        assert!(
            kotlin.contains(
                "    tasks.withType<org.gradle.api.tasks.testing.Test>().configureEach {\n        outputs.upToDateWhen { false }\n    }\n"
            ),
            "{kotlin}"
        );
        assert!(kotlin.contains("\nallprojects {\n"), "{kotlin}");
        assert!(groovy.contains("/-Werror|-Xplugin:ErrorProne.*/"));
        assert!(kotlin.contains("\"-Xplugin:ErrorProne\""));
        for (script, java) in [
            (groovy, "(org.gradle.api.tasks.compile.JavaCompile)"),
            (kotlin, "<org.gradle.api.tasks.compile.JavaCompile>()"),
        ] {
            assert!(
                script.contains(&format!("        tasks.withType{java}.configureEach {{\n")),
                "{script}"
            );
        }
    }

    /// A pom that names its source directories compiles no Java from anywhere
    /// else, and Supercov's own is Java.
    #[test]
    fn supercov_s_java_goes_where_the_pom_says() {
        let root = temporary_root("maven-source-directory");
        let build = |main: &str, test: &str| {
            format!(
                "<build><!-- <sourceDirectory>old</sourceDirectory> --><plugins><plugin><configuration><sourceDirectory>not/this</sourceDirectory></configuration></plugin></plugins><sourceDirectory>{main}</sourceDirectory><testSourceDirectory>{test}</testSourceDirectory></build>"
            )
        };
        let pom = |inside: &str| {
            format!("<project><artifactId>p</artifactId><version>1</version>{inside}</project>")
        };
        let named = |main: &str, test: &str| {
            let text = pom(&build(main, test));
            ["main", "test"].map(|set| maven_source_directory(&text, set))
        };
        assert_eq!(
            named("src/main/kotlin", "${project.basedir}/src/test/kotlin/"),
            [
                Some("src/main/kotlin".into()),
                Some("src/test/kotlin".into())
            ]
        );
        assert_eq!(named("${elsewhere}/kotlin", "../shared"), [None, None]);
        assert_eq!(named("./", "./tests"), [None, Some("tests".into())]);

        assert_eq!(source_root(&root, "main"), root.join("src/main/java"));
        write(&root.join("pom.xml"), &pom(&build("kotlin", "tests"))).unwrap();
        assert_eq!(source_root(&root, "main"), root.join("kotlin"));
        assert_eq!(source_root(&root, "test"), root.join("tests"));
        // Taken from the parent, as Maven does.
        write(
            &root.join("child/pom.xml"),
            "<project><parent><artifactId>p</artifactId><version>1</version></parent><artifactId>c</artifactId></project>",
        )
        .unwrap();
        assert_eq!(
            source_root(&root.join("child"), "test"),
            root.join("child/tests")
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn mockito_s_jupiter_extension_says_nothing_of_jupiter() {
        let mockito = "org.mockito:mockito-junit-jupiter:5.16.1";
        assert_eq!(jupiter_version(mockito), None);
        assert_eq!(
            jupiter_version(&format!(
                "{mockito}\norg.junit.jupiter:junit-jupiter:5.11.4"
            )),
            Some("1.11.4".into())
        );
    }

    #[test]
    fn a_file_held_in_a_string_imports_nothing() {
        let source = "import a.B\nval code = \"\"\"\n    import org.testng.annotations.Test\n\"\"\"\nval one = \"\"\"x\"\"\"\nimport c.D\n";
        assert_eq!(imports(source).collect::<Vec<_>>(), ["a.B", "c.D"]);
    }

    /// `buildSrc` and an included build are builds of their own: the root's
    /// script reaches none of their projects.
    #[test]
    fn a_build_inside_a_gradle_project_gets_what_the_root_s_script_cannot_give_it() {
        let root = temporary_root("gradle-builds");
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        write(&root.join("settings.gradle"), "includeBuild 'logic'\n").unwrap();
        java_module(&root, "app", true);
        java_module(&root, "buildSrc", true);
        write(
            &root.join("buildSrc/build.gradle.kts"),
            "plugins { java }\ndependencies { testImplementation(\"junit:junit:4.13.2\") }\n",
        )
        .unwrap();
        write(
            &root.join("logic/settings.gradle.kts"),
            "include(\"rules\")\n",
        )
        .unwrap();
        write(
            &root.join("logic/gradle/libs.versions.toml"),
            "[versions]\njunit = \"5.12.1\"\n[libraries]\njupiter = { module = \"org.junit.jupiter:junit-jupiter\", version.ref = \"junit\" }\n",
        )
        .unwrap();
        java_module(&root, "logic/rules", true);
        write(
            &root.join("logic/rules/build.gradle.kts"),
            "plugins { java }\ndependencies { testImplementation(\"org.testng:testng:7.10.2\") }\n",
        )
        .unwrap();
        // A build of its own with nothing to test is left as it is.
        write(&root.join("tools/settings.gradle"), "").unwrap();
        write(&root.join("tools/build.gradle"), "plugins { id 'java' }\n").unwrap();
        java_module(&root, "tools", false);

        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert_eq!(
            instrumented.added_launcher,
            ["build.gradle", "buildSrc/build.gradle.kts"]
        );
        assert_eq!(
            instrumented.reruns_tests,
            [
                "build.gradle",
                "buildSrc/build.gradle.kts",
                "logic/build.gradle.kts"
            ]
        );
        let script = |build: &str| fs::read_to_string(root.join(build)).unwrap();
        // The root's own holds for its build whatever holds its directory.
        assert!(
            !script("build.gradle").contains("rootProject"),
            "{}",
            script("build.gradle")
        );
        let source = script("buildSrc/build.gradle.kts");
        assert!(
            source.contains("\nif (project == rootProject) {\n"),
            "{source}"
        );
        assert!(source.contains("in listOf<String>(\"\")"), "{source}");
        assert!(
            source.contains("tasks.withType<org.gradle.api.tasks.testing.Test>()"),
            "{source}"
        );
        let logic = script("logic/build.gradle.kts");
        assert!(!logic.contains(LAUNCHER_ARTIFACT), "{logic}");
        assert!(logic.contains("outputs.upToDateWhen { false }"), "{logic}");
        assert_eq!(script("tools/build.gradle"), "plugins { id 'java' }\n");
        fs::remove_dir_all(&root).ok();

        assert_eq!(within_build("logic", "logic").as_deref(), Some("."));
        assert_eq!(
            within_build("logic", "logic/rules").as_deref(),
            Some("rules")
        );
        assert_eq!(within_build("logic", "logical"), None);
        assert_eq!(within_build("logic", "app"), None);
    }

    #[test]
    fn a_configuration_literal_survives_a_path_java_would_have_read_as_escapes() {
        // A Windows path is full of backslashes, and one of them landing
        // before a `t` or a `"` would change the path or end the literal.
        let configuration = configuration(&[2, 3], Path::new(r"C:\tmp\runs\evidence.bin"));
        assert!(
            configuration.contains(r#""C:\\tmp\\runs\\evidence.bin""#),
            "{configuration}"
        );
        assert!(configuration.contains("new int[] {2, 3}"));
    }

    #[test]
    fn a_tests_class_is_read_from_the_name_the_framework_chose() {
        // JUnit reports `CalculatorTest#zeroIsNamed()`; a DSL framework
        // reports its own wording under the same class.
        assert_eq!(
            class_of("CalculatorTest#zeroIsNamed()"),
            Some("CalculatorTest")
        );
        assert_eq!(
            class_of("CalculatorSpec#a sum adds its parts"),
            Some("CalculatorSpec")
        );
        assert_eq!(class_of("Standalone"), Some("Standalone"));
        assert_eq!(class_of(""), None);
    }

    #[test]
    fn the_launcher_version_follows_whatever_junit_the_project_chose() {
        // JUnit numbers the platform 1.N alongside Jupiter 5.N, so a pinned
        // Jupiter says exactly which launcher agrees with the engine that will
        // run. Guessing instead could pair a launcher with an engine it does
        // not understand.
        assert_eq!(
            launcher_version("<artifactId>junit-jupiter</artifactId><version>5.10.2</version>")
                .as_deref(),
            Some("1.10.2")
        );
        assert_eq!(
            launcher_version("testImplementation 'org.junit.jupiter:junit-jupiter:5.13.1'")
                .as_deref(),
            Some("1.13.1")
        );
        // A project using the BOM has already said how every JUnit artifact is
        // versioned; naming one would override the answer it gave.
        assert_eq!(
            launcher_version("<artifactId>junit-bom</artifactId><version>5.11.0</version>"),
            None
        );
        // And one that says nothing gets a launcher new enough to drive an
        // older engine, which is the direction that works.
        assert_eq!(
            launcher_version("<artifactId>junit-jupiter</artifactId>").as_deref(),
            Some(DEFAULT_LAUNCHER_VERSION)
        );
        // Including a file that names no JUnit artifact at all -- an
        // aggregating parent, say, whose children each declare their own.
        // Reading that as "a BOM manages it" writes a versionless dependency
        // into a pom with no BOM to resolve it, and the build stops before a
        // single test runs.
        assert_eq!(
            launcher_version("<artifactId>parent</artifactId>").as_deref(),
            Some(DEFAULT_LAUNCHER_VERSION)
        );
        assert_eq!(
            launcher_version("").as_deref(),
            Some(DEFAULT_LAUNCHER_VERSION)
        );
    }

    #[test]
    fn junit_is_versioned_through_parents_catalogs_and_junit_6() {
        // JUnit 6 numbers every artifact alike.
        assert_eq!(
            launcher_version("<artifactId>junit-jupiter</artifactId><version>6.0.1</version>")
                .as_deref(),
            Some("6.0.1")
        );
        assert_eq!(engine_version_of_platform("6.0.1"), "6.0.1");
        // A version is read from the Jupiter dependency, not from whatever
        // `5.` comes next in the file.
        assert_eq!(
            launcher_version("<artifactId>junit-jupiter</artifactId><version>${junit}</version><plugin><version>5.2.1</version></plugin>")
                .as_deref(),
            Some(DEFAULT_LAUNCHER_VERSION)
        );
        // A version catalog, by reference.
        let catalog = "[versions]\njunit = \"5.11.3\"\n\n[libraries]\njunit-jupiter = { module = \"org.junit.jupiter:junit-jupiter\", version.ref = \"junit\" }\n";
        let updated = gradle_with_launcher("plugins { id 'java' }\n", false, catalog, &[]).unwrap();
        assert!(updated.contains("prefer '1.11.3'"), "{updated}");
        // Under the BOM, the launcher takes the version the BOM gives it.
        let bom = gradle_with_launcher(
            "dependencies { testImplementation(platform('org.junit:junit-bom:5.11.3')) }\n",
            false,
            "",
            &[],
        )
        .unwrap();
        assert!(bom.contains("prefer '1.11.3'"), "{bom}");
        // A version the script computes is the BOM's to give.
        let computed = gradle_with_launcher(
            "dependencies { testImplementation(platform(\"org.junit:junit-bom:$junit\")) }\n",
            false,
            "# org.junit is named by the script\n",
            &[],
        )
        .unwrap();
        assert!(
            computed.contains("'org.junit.platform:junit-platform-launcher'"),
            "{computed}"
        );

        // A parent on disk that imports the BOM, and one that sets a property.
        let root = std::env::temp_dir().join(format!(
            "supercov-junit-parents-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let module = root.join("module");
        fs::create_dir_all(&module).unwrap();
        let child = "<project><parent><groupId>g</groupId><artifactId>p</artifactId><version>1</version></parent><dependencies><dependency><artifactId>junit-jupiter-api</artifactId></dependency></dependencies></project>";
        fs::write(
            root.join("pom.xml"),
            "<project><artifactId>p</artifactId><dependencyManagement><dependencies><dependency><artifactId>junit-bom</artifactId><version>${junit.version}</version></dependency></dependencies></dependencyManagement></project>",
        )
        .unwrap();
        assert_eq!(maven_launcher_version(&module, child), None);
        fs::write(
            root.join("pom.xml"),
            "<project><artifactId>p</artifactId><properties><junit.version>5.14.4</junit.version></properties><dependencyManagement><dependencies><dependency><artifactId>junit-jupiter-api</artifactId><version>${junit.version}</version></dependency></dependencies></dependencyManagement></project>",
        )
        .unwrap();
        assert_eq!(
            maven_launcher_version(&module, child).as_deref(),
            Some("1.14.4")
        );
        // A parent that cannot be read manages the version it left out.
        fs::remove_file(root.join("pom.xml")).unwrap();
        let unknown = child.replace(
            "<artifactId>p</artifactId>",
            "<artifactId>not-downloaded</artifactId>",
        );
        assert_eq!(maven_launcher_version(&module, &unknown), None);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_launcher_is_added_once_and_only_where_it_is_missing() {
        let pom = "<project>\n  <dependencies>\n    <dependency>\n      <groupId>org.junit.jupiter</groupId>\n      <artifactId>junit-jupiter</artifactId>\n      <version>5.10.2</version>\n      <scope>test</scope>\n    </dependency>\n  </dependencies>\n</project>\n";
        let updated =
            maven_with_launcher(pom, launcher_version(pom)).expect("the launcher is missing");
        assert!(updated.contains("junit-platform-launcher"), "{updated}");
        assert!(updated.contains("<version>1.10.2</version>"), "{updated}");
        // Inside the existing block, not after it.
        assert!(
            updated.find("junit-platform-launcher") < updated.find("</dependencies>"),
            "{updated}"
        );
        // A project that already has it is left exactly as it is.
        assert_eq!(
            maven_with_launcher(&updated, launcher_version(&updated)),
            None
        );

        // And one with no dependencies block at all still gets a valid pom.
        let bare = "<project>\n  <artifactId>demo</artifactId>\n</project>\n";
        let updated =
            maven_with_launcher(bare, launcher_version(bare)).expect("a block is created");
        assert!(updated.contains("<dependencies>"), "{updated}");
        assert!(
            updated.find("</dependencies>") < updated.find("</project>"),
            "{updated}"
        );
    }

    #[test]
    fn gradle_gets_the_launcher_in_the_dialect_its_script_is_written_in() {
        let groovy =
            "dependencies {\n    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n}\n";
        let updated =
            gradle_with_launcher(groovy, false, "", &[]).expect("the launcher is missing");
        assert!(
            updated
                .contains("testImplementation('org.junit.platform:junit-platform-launcher') { version { prefer '1.10.2' } }"),
            "{updated}"
        );
        // The project's own block survives: Gradle merges what we append.
        assert!(updated.contains("junit-jupiter:5.10.2"), "{updated}");
        assert_eq!(gradle_with_launcher(&updated, false, "", &[]), None);

        // Gradle 9 makes every project declare the launcher, and the
        // configuration its own documentation recommends is testRuntimeOnly,
        // which the tests run with but do not compile against. A project
        // following that advice has the artifact and still cannot compile a
        // listener, so it gets a compile-visible declaration alongside.
        let runtime_only = "dependencies {\n    testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'\n    testRuntimeOnly 'org.junit.platform:junit-platform-launcher'\n}\n";
        let updated = gradle_with_launcher(runtime_only, false, "", &[])
            .expect("a runtime-only declaration does not reach the compiler");
        assert!(
            updated.contains("testImplementation('org.junit.platform:junit-platform-launcher')"),
            "{updated}"
        );
        assert!(
            updated.contains("testRuntimeOnly 'org.junit.platform:junit-platform-launcher'"),
            "the project's own declaration stays:\n{updated}"
        );

        let kotlin = "dependencies {\n    testImplementation(\"org.junit.jupiter:junit-jupiter:5.10.2\")\n}\n";
        let updated = gradle_with_launcher(kotlin, true, "", &[]).expect("the launcher is missing");
        assert!(
            updated.contains(
                "\"testImplementation\"(\"org.junit.platform:junit-platform-launcher\") { version { prefer(\"1.10.2\") } }"
            ),
            "the Kotlin DSL has no typed accessor inside allprojects:\n{updated}"
        );
        assert!(updated.contains("plugins.withId(\"java\")"), "{updated}");
    }

    /// apache/commons-cli takes RAT from commons-parent, and RAT failed the
    /// copy on Supercov's own files before any test ran.
    #[test]
    fn a_test_class_named_in_full_finds_its_file() {
        let declared_in = BTreeMap::from([
            (
                "AnnotationsTest".to_owned(),
                "src/test/java/com/fasterxml/classmate/AnnotationsTest.java".to_owned(),
            ),
            (
                "CalculatorSpec".to_owned(),
                "src/test/kotlin/app/CalculatorSpec.kt".to_owned(),
            ),
        ]);
        assert_eq!(
            declaring_file(&declared_in, "com.fasterxml.classmate.AnnotationsTest").as_deref(),
            Some("src/test/java/com/fasterxml/classmate/AnnotationsTest.java")
        );
        assert_eq!(
            declaring_file(
                &declared_in,
                "com.fasterxml.classmate.AnnotationsTest$Nested"
            )
            .as_deref(),
            Some("src/test/java/com/fasterxml/classmate/AnnotationsTest.java")
        );
        assert_eq!(
            declaring_file(&declared_in, "app.CalculatorSpec").as_deref(),
            Some("src/test/kotlin/app/CalculatorSpec.kt")
        );
        // A class reported without its package still finds its file by name.
        assert_eq!(
            declaring_file(&declared_in, "CalculatorSpec").as_deref(),
            Some("src/test/kotlin/app/CalculatorSpec.kt")
        );
        assert_eq!(declaring_file(&declared_in, "org.other.Missing"), None);
    }

    #[test]
    fn a_license_header_check_is_found_through_the_parent_pom() {
        let root = std::env::temp_dir().join(format!(
            "supercov-rat-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("parent")).unwrap();
        fs::write(
            root.join("parent/pom.xml"),
            "<project><artifactId>parent</artifactId><build><plugins><plugin><groupId>org.apache.rat</groupId><artifactId>apache-rat-plugin</artifactId></plugin></plugins></build></project>",
        )
        .unwrap();
        fs::write(
            root.join("pom.xml"),
            "<project><parent><groupId>g</groupId><artifactId>parent</artifactId><version>1</version><relativePath>parent/pom.xml</relativePath></parent></project>",
        )
        .unwrap();
        assert_eq!(source_checks(&root), [("Apache RAT", &["rat.skip"][..])]);
        fs::write(
            root.join("pom.xml"),
            "<project><artifactId>plain</artifactId><build><plugins><plugin><artifactId>maven-checkstyle-plugin</artifactId></plugin></plugins></build></project>",
        )
        .unwrap();
        assert_eq!(
            source_checks(&root),
            [("Checkstyle", &["checkstyle.skip"][..])]
        );
        // One that looks at the classes: a library built for Android's API
        // failed on what Supercov's recorder calls (jsoup).
        fs::write(
            root.join("pom.xml"),
            "<project><artifactId>plain</artifactId><build><plugins><plugin><artifactId>animal-sniffer-maven-plugin</artifactId></plugin></plugins></build></project>",
        )
        .unwrap();
        assert_eq!(
            source_checks(&root),
            [("Animal Sniffer", &["animal.sniffer.skip"][..])]
        );
        fs::write(
            root.join("pom.xml"),
            "<project><artifactId>plain</artifactId></project>",
        )
        .unwrap();
        assert!(source_checks(&root).is_empty());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn only_the_modules_a_command_names_are_expected_to_write_evidence() {
        let words = |c: &str| c.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            named_modules(
                JvmBuild::Gradle,
                &words("./gradlew :moshi:test --tests *Reader*")
            ),
            Some(BTreeSet::from(["moshi".to_owned()]))
        );
        assert_eq!(
            named_modules(
                JvmBuild::Gradle,
                &words("gradle :moshi:records-tests:test :test")
            ),
            Some(BTreeSet::from([
                "moshi/records-tests".to_owned(),
                ".".to_owned()
            ]))
        );
        assert_eq!(named_modules(JvmBuild::Gradle, &words("gradle test")), None);
        assert_eq!(
            named_modules(JvmBuild::Gradle, &words("gradle test -x :slow:test")),
            None
        );
        assert_eq!(
            named_modules(JvmBuild::Maven, &words("mvn -pl core,api/ test")),
            Some(BTreeSet::from(["core".to_owned(), "api".to_owned()]))
        );
        assert_eq!(
            named_modules(JvmBuild::Maven, &words("mvn -pl :core test")),
            None
        );
        assert_eq!(named_modules(JvmBuild::Maven, &words("mvn test")), None);
        // A build tool alone runs everything; a module list it was not given
        // names none.
        assert_eq!(named_modules(JvmBuild::Gradle, &words("gradle")), None);
        assert_eq!(named_modules(JvmBuild::Maven, &words("mvn -pl")), None);
        assert_eq!(
            named_modules(JvmBuild::Maven, &words("mvn --projects ./core test")),
            Some(BTreeSet::from(["core".to_owned()]))
        );
        // A module left out is no list of the ones that run.
        assert_eq!(
            named_modules(JvmBuild::Maven, &words("mvn -pl core,!slow test")),
            None
        );
    }

    #[test]
    fn each_relaxation_is_said_once_however_many_build_files_needed_it() {
        let mut relaxed = Vec::new();
        // Two build files, each failing on warnings and running Error Prone.
        for _ in 0..2 {
            note_relaxations("-Werror -Xplugin:ErrorProne", "-Xlint:none", &mut relaxed);
        }
        assert_eq!(
            relaxed,
            [
                "stopped the build failing on warnings",
                "switched Error Prone off"
            ]
        );
        let mut maven = Vec::new();
        note_relaxations(
            "<failOnWarning>true</failOnWarning>",
            "<failOnWarning>false</failOnWarning>",
            &mut maven,
        );
        assert_eq!(maven, ["stopped the build failing on warnings"]);
        let pom = "<kotlin.compiler.incremental>true</kotlin.compiler.incremental>";
        let updated = without_warnings_as_errors(pom).unwrap();
        assert!(updated.contains(">false<"), "{updated}");
        let mut kotlin = Vec::new();
        note_relaxations(pom, &updated, &mut kotlin);
        assert_eq!(kotlin, ["compiled all Kotlin in one go"]);
        let mut unchanged = Vec::new();
        note_relaxations("-Xlint:all", "-Xlint:all", &mut unchanged);
        note_relaxations(
            "-Werror -Xplugin:ErrorProne",
            "-Werror -Xplugin:ErrorProne",
            &mut unchanged,
        );
        assert!(unchanged.is_empty());
    }

    /// A catalog's JUnit entries: the BOM by name, and Jupiter with its
    /// version however it is written; other JUnit modules and a Jupiter
    /// entry with no version add nothing.
    #[test]
    fn a_version_catalog_names_its_junit_bom_and_jupiter_versions() {
        let catalog = "[versions]\njunit = \"5.10.0\"\n\n[libraries]\nbom = { module = \"org.junit:junit-bom\", version.ref = \"junit\" }\njupiter = { module = \"org.junit.jupiter:junit-jupiter\", version.ref = \"junit\" }\napi = { module = \"org.junit.jupiter:junit-jupiter-api\", version = \"5.9.0\" }\nparams = { module = \"org.junit.jupiter:junit-jupiter-params\", version=\"5.8.0\" }\nengine = { module = \"org.junit.jupiter:junit-jupiter-engine\" }\nlauncher = { module = \"org.junit.platform:junit-platform-launcher\" }\nother = { module = \"com.example:x\" }\n";
        assert_eq!(
            catalog_versions(catalog),
            "org.junit:junit-bom:5.10.0\norg.junit.jupiter:junit-jupiter:5.10.0\norg.junit.jupiter:junit-jupiter:5.9.0\norg.junit.jupiter:junit-jupiter:5.8.0\n"
        );
        assert_eq!(catalog_versions("[libraries]\n"), "");
        for (entry, launcher) in [
            ("\"org.junit:junit-bom:5.13.4\"", Some("1.13.4")),
            ("{ module = \"org.junit:junit-bom\" }", None),
            ("\"org.junit.jupiter:junit-jupiter:5.12.1\"", Some("1.12.1")),
        ] {
            let versions = catalog_versions(&format!("junit = {entry}\n"));
            assert_eq!(launcher_version(&versions).as_deref(), launcher, "{entry}");
        }
    }

    #[test]
    fn the_platform_version_follows_jupiter_s() {
        assert_eq!(platform_of_jupiter("5.13.1").as_deref(), Some("1.13.1"));
        assert_eq!(
            platform_of_jupiter("5.10.0-M1</version>").as_deref(),
            Some("1.10.0-M1")
        );
        assert_eq!(platform_of_jupiter("6.0.1").as_deref(), Some("6.0.1"));
        assert_eq!(platform_of_jupiter("5"), None);
        assert_eq!(platform_of_jupiter("5.1"), None);
        for unknown in [
            "${junit.version}",
            "5.10",
            "5..1",
            "5.x.1",
            "4.13.2",
            "five.1.0",
            "5.1.",
        ] {
            assert_eq!(platform_of_jupiter(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn gradle_moves_junit_4_projects_onto_the_platform_through_vintage() {
        let kotlin = "dependencies {\n    testImplementation(\"junit:junit:4.13.2\")\n}\n";
        let updated = gradle_with_launcher(kotlin, true, "", &[".".into(), "moshi".into()])
            .expect("a JUnit 4 project needs Vintage");
        assert!(
            updated
                .contains("\"testRuntimeOnly\"(\"org.junit.vintage:junit-vintage-engine:5.10.2\")"),
            "{updated}"
        );
        assert!(
            updated.contains("in listOf<String>(\"\", \"moshi\")"),
            "{updated}"
        );
        assert!(
            updated.contains("configureEach {\n                useJUnitPlatform()\n"),
            "the tasks are switched without reading their options (Gradle 8 finalizes them):\n{updated}"
        );

        // Already compiling against the launcher, Vintage is still added.
        let groovy = "dependencies {\n    testImplementation 'junit:junit:4.13.2'\n    testImplementation 'org.junit.platform:junit-platform-launcher:1.13.1'\n}\n";
        let updated = gradle_with_launcher(groovy, false, "", &["core".into()])
            .expect("a JUnit 4 project needs Vintage");
        assert!(
            updated.contains("testRuntimeOnly 'org.junit.vintage:junit-vintage-engine:5.10.2'"),
            "{updated}"
        );
        assert!(updated.contains("in [\"core\"]"), "{updated}");
        assert!(
            updated.contains("tasks.withType(Test).configureEach"),
            "{updated}"
        );
        assert!(
            !updated.contains("\n            testImplementation 'org.junit.platform"),
            "the launcher is already there:\n{updated}"
        );
    }

    #[test]
    fn only_the_listeners_a_project_can_compile_are_written() {
        // Each listener is compiled from the project's own test sources, so
        // one whose framework is absent would fail on imports the project
        // never asked for.
        let junit = frameworks("<artifactId>junit-jupiter</artifactId>").unwrap();
        assert!(junit.platform && !junit.testng);

        let testng = frameworks("<artifactId>testng</artifactId>").unwrap();
        assert!(testng.testng && !testng.platform);

        // A migration in progress runs both, and both listeners fire in one
        // JVM against one runtime.
        let both = frameworks("testng ... junit-jupiter").unwrap();
        assert!(both.platform && both.testng);

        // Kotest and Spock are platform engines, so the platform listener
        // reports their tests without either being named.
        assert!(
            frameworks("io.kotest:kotest-runner-junit5")
                .unwrap()
                .platform
        );
        assert!(
            frameworks("org.spockframework:spock-core")
                .unwrap()
                .platform
        );

        // A build that names nothing recognisable says nothing: its tests'
        // imports do.
        assert_eq!(frameworks("<artifactId>demo</artifactId>"), None);
    }

    #[test]
    fn junit_four_is_not_the_platform_and_is_not_treated_as_it() {
        // Surefire picks its provider from what is on the classpath. Adding
        // the platform launcher to a JUnit 4 project makes it choose the
        // platform provider, find no engine there, and fail the suite --
        // Supercov breaking a build it was asked to measure. The word "junit"
        // appears in both, so the artifact is what tells them apart.
        let four = frameworks("<groupId>junit</groupId><artifactId>junit</artifactId>").unwrap();
        assert!(four.junit4 && !four.platform && !four.testng);

        let five = frameworks("<artifactId>junit-jupiter</artifactId>").unwrap();
        assert!(five.platform && !five.junit4);

        // Vintage runs JUnit 4 tests on the platform, so a project with both
        // is a platform project.
        let both = frameworks(
            "<groupId>junit</groupId><artifactId>junit</artifactId><artifactId>junit-vintage-engine</artifactId>",
        )
        .unwrap();
        assert!(both.platform && !both.junit4);

        // Gradle spells its dependencies differently and means the same.
        assert!(
            frameworks("testImplementation 'junit:junit:4.13.2'")
                .unwrap()
                .junit4
        );
        assert!(
            frameworks("testImplementation(\"junit:junit:4.13.2\")")
                .unwrap()
                .junit4
        );
        assert!(
            !frameworks("testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'")
                .unwrap()
                .junit4
        );
    }

    /// Where a build names no framework its tests' imports do. Kotlin's own
    /// annotations are JUnit 4's until the build asks for the platform.
    #[test]
    fn a_test_s_imports_name_its_framework() {
        let source = "package app\n\nimport org.junit.Rule\n  import static  org.junit.Assert.*;\nimport  java.util.List;\nimportant()\n";
        assert_eq!(
            imports(source).collect::<Vec<_>>(),
            ["org.junit.Rule", "org.junit.Assert.*;", "java.util.List;"]
        );
        let of = |names: &str, asked: bool| {
            imported_frameworks(&names.split(' ').map(str::to_owned).collect(), || asked)
                .map(|found| (found.platform, found.testng, found.junit4))
        };
        let platform = Some((true, false, false));
        let testng = Some((false, true, false));
        let junit4 = Some((false, false, true));
        for (names, asked, expected) in [
            ("org.junit.jupiter.api.Test", false, platform),
            ("org.junit.platform.suite.api.Suite;", false, platform),
            ("io.kotest.core.spec.style.StringSpec", false, platform),
            ("spock.lang.Specification", false, platform),
            ("org.testng.annotations.Test;", true, testng),
            ("org.junit.Test;", true, junit4),
            ("junit.framework.TestCase;", false, junit4),
            // A move from one to the other runs both on the platform.
            ("org.junit.Test org.junit.jupiter.api.Test", false, platform),
            (
                "org.junit.Test org.testng.annotations.Test",
                false,
                Some((false, true, true)),
            ),
            ("kotlin.test.Test", false, junit4),
            ("kotlin.test.Test", true, platform),
            ("kotlin.test.Test org.junit.Rule", true, junit4),
            ("app.Test kotlin.testing.Test", true, None),
        ] {
            assert_eq!(of(names, asked), expected, "{names} {asked}");
        }
    }

    #[test]
    fn a_build_asks_for_the_platform_in_a_script_or_in_its_own_plugin() {
        for (file, asks) in [
            ("build.gradle.kts", true),
            ("buildSrc/src/main/kotlin/conventions.gradle.kts", true),
            ("buildSrc/src/main/kotlin/Conventions.kt", true),
            ("README.md", false),
            ("src/test/kotlin/ApiTest.kt", false),
        ] {
            let root = temporary_root("asks-for-the-platform");
            write(&root.join("settings.gradle.kts"), "").unwrap();
            write(&root.join(file), "test.useJUnitPlatform()\n").unwrap();
            let files = crate::jvm_project::discover_jvm_files(&root, &[]).unwrap();
            assert_eq!(asks_for_the_platform(&root, &files), asks, "{file}");
            fs::remove_dir_all(&root).ok();
        }
    }

    /// A copy of a Kotlin module, its `build` file and its one test as given,
    /// with what an instrumentation for `command` adds to it.
    fn kotlin_module(
        build: (&str, &str),
        main: &[&str],
        test: (&str, &str),
        command: &str,
    ) -> (PathBuf, InstrumentedWorkspace) {
        let root = temporary_root("kotlin-module");
        write(&root.join(build.0), build.1).unwrap();
        for file in main {
            write(
                &root.join(file),
                "package app\n\nfun size(a: Int): Int {\n    if (a > 1) return 1\n    return 2\n}\n",
            )
            .unwrap();
        }
        write(&root.join(test.0), test.1).unwrap();
        let command = command.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &command, false, None, None)
                .expect("instrument");
        (root, instrumented)
    }

    /// Tests written with Kotlin's own annotations alone run on JUnit 4 until
    /// the build asks for the platform. The copy runs them there through
    /// Vintage, and keeps Kotlin's annotations the ones on JUnit 4.
    #[test]
    fn kotlin_s_own_annotations_stay_on_the_framework_they_were_on() {
        let kotlin_test = "import kotlin.test.Test\n\nclass ApiTest { @Test fun t() {} }\n";
        let rule = "import org.junit.Rule\n\nclass ApiTest { @Test fun t() {} }\n";
        for name in ["build.gradle.kts", "build.gradle"] {
            let made = |script: &str, test: &str| {
                let (root, instrumented) = kotlin_module(
                    (name, script),
                    &["src/main/kotlin/app/Api.kt"],
                    ("src/test/kotlin/app/ApiTest.kt", test),
                    "gradle test",
                );
                let text = fs::read_to_string(root.join(name)).unwrap();
                assert!(root.join("src/test/resources").join(SERVICES_FILE).exists());
                fs::remove_dir_all(&root).ok();
                assert_eq!(instrumented.added_vintage, text.contains(VINTAGE_ARTIFACT));
                (
                    instrumented.added_vintage,
                    text.contains("kotlin-test-junit"),
                )
            };
            let plugins = "plugins { id(\"org.jetbrains.kotlin.jvm\") }\n";
            let on_platform = format!("{plugins}tasks.test {{ useJUnitPlatform() }}\n");
            let named =
                format!("{plugins}dependencies {{ testImplementation(kotlin(\"test\")) }}\n");
            for (script, test, expected) in [
                (plugins, kotlin_test, (true, true)),
                (&*on_platform, kotlin_test, (false, false)),
                // JUnit 4's own annotations have one variant alone, and are
                // read beside Kotlin's assertions where the build names them.
                (plugins, rule, (true, false)),
                (&*named, rule, (true, true)),
            ] {
                assert_eq!(made(script, test), expected, "{name} {script} {test}");
            }
        }
        // Kotest's assertions run on any framework, its specs on the platform
        // alone, whatever the build calls either.
        let asserted = format!("{kotlin_test}import io.kotest.matchers.shouldBe\n");
        let spec =
            "import io.kotest.core.spec.style.StringSpec\n\nclass ApiTest : StringSpec({})\n";
        for (named, test, vintage) in [
            ("io.kotest:kotest-assertions-core:5.9.1", &*asserted, true),
            (
                "junit:junit:4.13.2\")\n    testImplementation(\"io.kotest:kotest-assertions-core:5.9.1",
                &*asserted,
                true,
            ),
            ("io.kotest:kotest-runner-junit5:5.9.1", spec, false),
            (
                "junit:junit:4.13.2\")\n    testImplementation(\"io.kotest:kotest:4.0",
                spec,
                false,
            ),
        ] {
            let (root, instrumented) = kotlin_module(
                (
                    "build.gradle.kts",
                    &format!("dependencies {{\n    testImplementation(\"{named}\")\n}}\n"),
                ),
                &["src/main/kotlin/app/Api.kt"],
                ("src/test/kotlin/app/ApiTest.kt", test),
                "gradle test",
            );
            assert_eq!(instrumented.added_vintage, vintage, "{named}");
            fs::remove_dir_all(&root).ok();
        }
        // Maven has no such choice to make: the pom names the variant.
        let (root, instrumented) = kotlin_module(
            ("pom.xml", "<project><artifactId>a</artifactId></project>"),
            &["src/main/kotlin/app/Api.kt"],
            ("src/test/kotlin/app/ApiTest.kt", kotlin_test),
            "mvn test",
        );
        assert!(!instrumented.added_vintage);
        fs::remove_dir_all(&root).ok();
        let (root, instrumented) = kotlin_module(
            ("pom.xml", "<project><artifactId>a</artifactId></project>"),
            &["src/main/kotlin/app/Api.kt"],
            ("src/test/kotlin/app/ApiTest.kt", rule),
            "mvn test",
        );
        assert!(instrumented.added_vintage);
        assert!(
            !fs::read_to_string(root.join("pom.xml"))
                .unwrap()
                .contains("kotlin-test")
        );
        fs::remove_dir_all(&root).ok();
    }

    /// A Kotlin Multiplatform module gets in its JVM target's source sets and
    /// configurations what a JVM module gets in its own, and one helper for
    /// the source set the others see.
    #[test]
    fn a_multiplatform_module_is_measured_in_its_jvm_source_sets() {
        let main = [
            "src/commonMain/kotlin/app/Shared.kt",
            "src/jvmMain/kotlin/app/Api.kt",
        ];
        for (name, junit4) in [
            ("build.gradle.kts", true),
            ("build.gradle", true),
            ("build.gradle.kts", false),
        ] {
            let script = if junit4 {
                "kotlin { jvm() }\n"
            } else {
                "kotlin { jvm() }\ntasks.withType<Test> { useJUnitPlatform() }\n// org.junit.jupiter:junit-jupiter:5.11.0\n"
            };
            let (root, instrumented) = kotlin_module(
                (name, script),
                &main,
                (
                    "src/commonTest/kotlin/app/ApiTest.kt",
                    "import kotlin.test.Test\n",
                ),
                "gradle jvmTest",
            );
            for (file, there) in [
                (
                    "src/jvmMain/java/com/supercorp/supercov/Supercov.java",
                    true,
                ),
                (
                    "src/jvmTest/java/com/supercorp/supercov/SupercovListener.java",
                    true,
                ),
                ("src/commonMain/kotlin/app/SupercovConditions.kt", true),
                ("src/jvmMain/kotlin/app/SupercovConditions.kt", false),
                ("src/main", false),
                ("src/test", false),
            ] {
                assert_eq!(root.join(file).exists(), there, "{name} {file}");
            }
            assert!(
                root.join("src/jvmTest/resources")
                    .join(SERVICES_FILE)
                    .exists()
            );
            let text = fs::read_to_string(root.join(name)).unwrap();
            assert_eq!(instrumented.added_launcher, [name]);
            assert_eq!(instrumented.added_vintage, junit4, "{text}");
            assert!(text.contains("jvmTestImplementation"), "{text}");
            assert!(!text.contains("plugins.withId(\"java\")"), "{text}");
            let list = match (name, junit4) {
                ("build.gradle", _) => "in [\"\"]",
                (_, true) => "in listOf<String>(\"\")",
                (_, false) => "in listOf<String>()",
            };
            assert!(text.contains(list), "{text}");
            assert_eq!(text.contains("kotlin-test-junit"), junit4, "{text}");
            let version = if junit4 { "1.10.2" } else { "1.11.0" };
            assert!(
                text.contains(&format!("{LAUNCHER_ARTIFACT}:{version}")),
                "{text}"
            );
            for placeholder in ["LAUNCHER", "VINTAGE", "DIRECTORY", "JUNIT4", "PROJECTS"] {
                assert!(!text.contains(placeholder), "{placeholder}: {text}");
            }
            fs::remove_dir_all(&root).ok();
        }
    }

    /// The helper stands beside a file that calls it: one for each source set
    /// of each module, and one where a source set sees another's.
    #[test]
    fn the_condition_helper_stands_beside_what_calls_it() {
        let files = |list: &[&str]| {
            let texts = list
                .iter()
                .map(|file| {
                    let text = format!("if ({}(1, 2, a)) b()", crate::kotlin_conditions::BRANCH);
                    ((*file).to_owned(), text)
                })
                .collect::<BTreeMap<_, _>>();
            kotlin_helper_files(texts.iter())
                .into_iter()
                .collect::<Vec<_>>()
        };
        for (called_in, beside) in [
            (
                vec![
                    "src/main/java/app/A.java",
                    "src/main/kotlin/app/B.kt",
                    "src/main/kotlin/other/C.kt",
                ],
                vec!["src/main/kotlin/app/SupercovConditions.kt"],
            ),
            (
                vec!["core/src/main/kotlin/A.kt", "src/main/kotlin/A.kt"],
                vec![
                    "core/src/main/kotlin/SupercovConditions.kt",
                    "src/main/kotlin/SupercovConditions.kt",
                ],
            ),
            (
                vec!["src/commonMain/kotlin/A.kt", "src/jvmMain/kotlin/B.kt"],
                vec!["src/commonMain/kotlin/SupercovConditions.kt"],
            ),
            (
                vec!["a/src/commonMain/kotlin/A.kt", "b/src/jvmMain/kotlin/B.kt"],
                vec![
                    "a/src/commonMain/kotlin/SupercovConditions.kt",
                    "b/src/jvmMain/kotlin/SupercovConditions.kt",
                ],
            ),
            (vec!["Main.kt"], vec!["SupercovConditions.kt"]),
            (vec!["src/main/java/app/A.java"], vec![]),
        ] {
            assert_eq!(files(&called_in), beside, "{called_in:?}");
        }
        let plain = ("src/main/kotlin/A.kt".to_owned(), "fun a() {}".to_owned());
        assert!(kotlin_helper_files([(&plain.0, &plain.1)].into_iter()).is_empty());
    }

    /// A pom is the artifact it names itself, not its parent's: the parent
    /// between a module and the root was passed over, and the versions the
    /// root manages with it.
    #[test]
    fn a_pom_s_parent_is_found_through_the_one_between() {
        let parent = |name: &str| {
            format!(
                "<parent><groupId>g</groupId><artifactId>{name}</artifactId><version>1</version></parent>"
            )
        };
        for (pom, artifact) in [
            (
                "<project><artifactId> a </artifactId></project>".to_owned(),
                Some("a"),
            ),
            (
                format!(
                    "<project>{}<artifactId>b</artifactId></project>",
                    parent("a")
                ),
                Some("b"),
            ),
            (format!("<project>{}</project>", parent("a")), None),
            ("<project/>".to_owned(), None),
        ] {
            assert_eq!(maven_artifact(&pom).as_deref(), artifact, "{pom}");
        }
        let root = temporary_root("nested-parents");
        write(
            &root.join("pom.xml"),
            "<project><artifactId>top</artifactId><dependencyManagement><dependencies><dependency><artifactId>junit-jupiter</artifactId><version>5.11.0</version></dependency></dependencies></dependencyManagement></project>",
        )
        .unwrap();
        write(
            &root.join("group/pom.xml"),
            &format!(
                "<project>{}<artifactId>group</artifactId></project>",
                parent("top")
            ),
        )
        .unwrap();
        let module = root.join("group/module");
        fs::create_dir_all(&module).unwrap();
        let pom = format!(
            "<project>{}<artifactId>module</artifactId></project>",
            parent("group")
        );
        assert_eq!(
            maven_launcher_version(&module, &pom).as_deref(),
            Some("1.11.0")
        );
        fs::remove_dir_all(&root).ok();
    }

    /// The declarations of a block on one line are read one by one.
    #[test]
    fn dependencies_on_one_line_are_read_one_by_one() {
        let launcher = "'org.junit.platform:junit-platform-launcher:1.10.2'";
        for (script, declared) in [
            (
                format!(
                    "dependencies {{ testImplementation 'a:b:1'; testRuntimeOnly {launcher} }}"
                ),
                false,
            ),
            (
                format!(
                    "dependencies {{ testRuntimeOnly 'a:b:1'; testImplementation {launcher} }}"
                ),
                true,
            ),
            (
                format!(
                    "dependencies {{\n    testRuntimeOnly {launcher}\n    testCompileOnly 'a:b:1'\n}}"
                ),
                false,
            ),
            (format!("dependencies {{\n    testApi {launcher}\n}}"), true),
        ] {
            assert_eq!(
                declares_launcher_for_compilation(&script),
                declared,
                "{script}"
            );
        }
    }

    #[test]
    fn a_module_whose_tests_are_a_java_module_is_left_to_run_as_it_did() {
        // gson's test-jpms declares `module com.google.gson.jpms_test`, which
        // requires com.google.gson, junit and truth and nothing else. A
        // listener written into it imports org.junit.platform -- not visible
        // -- and reads a runtime from a package the main module does not
        // export. The module stops compiling and takes the reactor with it,
        // for tests that check module boundaries rather than product logic.
        let root = std::env::temp_dir().join(format!(
            "supercov-jpms-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write(&root.join("pom.xml"), "<project>\n  <modules>\n    <module>lib</module>\n    <module>boundaries</module>\n  </modules>\n  <dependencies>\n    <dependency>\n      <groupId>org.junit.jupiter</groupId>\n      <artifactId>junit-jupiter</artifactId>\n    </dependency>\n  </dependencies>\n</project>\n").unwrap();
        for module in ["lib", "boundaries"] {
            write(&root.join(module).join("pom.xml"), "<project/>").unwrap();
            write(
                &root.join(module).join("src/main/java/app/Api.java"),
                "package app;\npublic class Api { public int one() { return 1; } }\n",
            )
            .unwrap();
            write(
                &root.join(module).join("src/test/java/app/ApiTest.java"),
                "package app;\nclass ApiTest { void t() {} }\n",
            )
            .unwrap();
        }
        write(
            &root.join("boundaries/src/test/java/module-info.java"),
            "module app.boundaries {\n  requires app.lib;\n}\n",
        )
        .unwrap();

        let evidence = root.join("evidence");
        let instrumented =
            instrument_workspace(&root, &evidence, &[], false, None, None).expect("instrument");
        assert_eq!(instrumented.modular, ["boundaries"]);

        // The listener goes into the ordinary module and not the named one.
        assert!(
            root.join("lib/src/test/java/com/supercorp/supercov/SupercovListener.java")
                .exists()
        );
        for name in ["SupercovListener.java", "SupercovConfig.java"] {
            assert!(
                !root
                    .join("boundaries/src/test/java/com/supercorp/supercov")
                    .join(name)
                    .exists(),
                "{name} must not be written into a named module"
            );
        }
        assert!(
            !root
                .join("boundaries/src/test/resources")
                .join(SERVICES_FILE)
                .exists(),
            "and nothing registers a listener that is not there"
        );
        // Its product code is still instrumented, and the runtime it stores
        // into is a package of the module's own -- which a named module may
        // hold without exporting.
        assert!(
            root.join("boundaries/src/main/java/com/supercorp/supercov/Supercov.java")
                .exists()
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_framework_declared_through_a_version_catalog_is_still_recognised() {
        // moshi is JUnit 4 and writes `testImplementation(libs.junit)`. Read
        // without the catalog the build file names no framework at all, the
        // fallback takes it for a platform project, and a listener goes in
        // that nothing will ever call: the suite passes and records nothing.
        let root = std::env::temp_dir().join(format!(
            "supercov-catalog-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write(
            &root.join("gradle/libs.versions.toml"),
            "[versions]\nkotlin = \"2.0.0\"\n\n[libraries]\njunit = \"junit:junit:4.13.2\"\nkotlin-reflect = { module = \"org.jetbrains.kotlin:kotlin-reflect\", version.ref = \"kotlin\" }\njupiter = { group = \"org.junit.jupiter\", name = \"junit-jupiter\" }\n\n[bundles]\nunit = [\"junit\", \"kotlin-reflect\"]\n",
        )
        .unwrap();
        let catalog = version_catalog(&root);

        let junit4 = frameworks(&with_catalog(
            "dependencies { testImplementation(libs.junit) }",
            &catalog,
        ))
        .unwrap();
        assert!(junit4.junit4 && !junit4.platform, "{junit4:?}");

        // An accessor is a prefix of a longer one, and must not answer for it.
        let reflect = frameworks(&with_catalog(
            "dependencies { testImplementation(libs.kotlin.reflect) }",
            &catalog,
        ));
        assert_eq!(reflect, None);

        let jupiter = frameworks(&with_catalog(
            "dependencies { testImplementation(libs.jupiter) }",
            &catalog,
        ))
        .unwrap();
        assert!(jupiter.platform && !jupiter.junit4, "{jupiter:?}");

        // A bundle stands for every library in it.
        let bundle = frameworks(&with_catalog(
            "dependencies { testImplementation(libs.bundles.unit) }",
            &catalog,
        ))
        .unwrap();
        assert!(bundle.junit4 && !bundle.platform, "{bundle:?}");

        // A build that names no accessor is unchanged by a catalog.
        let plain = "dependencies { testImplementation(\"org.testng:testng:7.10.2\") }";
        assert_eq!(with_catalog(plain, &catalog), plain);

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_launcher_joins_the_projects_dependencies_not_its_managed_versions() {
        // A pom's <dependencyManagement> holds a <dependencies> too, and so
        // does every profile and plugin. A dependency added there is a version
        // for something else to ask for rather than something the project
        // depends on: the module compiles exactly as before and the listener
        // still cannot find the API it implements.
        let pom = "<project>\n  <dependencyManagement>\n    <dependencies>\n      <dependency>\n        <groupId>org.junit</groupId>\n        <artifactId>junit-bom</artifactId>\n        <version>5.10.2</version>\n      </dependency>\n    </dependencies>\n  </dependencyManagement>\n  <dependencies>\n    <dependency>\n      <groupId>org.junit.jupiter</groupId>\n      <artifactId>junit-jupiter</artifactId>\n    </dependency>\n  </dependencies>\n  <build>\n    <plugins>\n      <plugin>\n        <dependencies>\n          <dependency><groupId>x</groupId></dependency>\n        </dependencies>\n      </plugin>\n    </plugins>\n  </build>\n</project>\n";
        let updated =
            maven_with_launcher(pom, launcher_version(pom)).expect("the launcher is missing");
        let at = updated.find(LAUNCHER_ARTIFACT).expect("added");
        let managed_end = updated
            .find("</dependencyManagement>")
            .expect("managed block");
        let build_start = updated.find("<build>").expect("build block");
        assert!(
            at > managed_end,
            "not among the managed versions:\n{updated}"
        );
        assert!(at < build_start, "nor among a plugin's own:\n{updated}");
        // The BOM manages every JUnit artifact, so naming a version would
        // override the answer the project already gave.
        assert!(!updated[at..at + 200].contains("<version>"), "{updated}");
    }

    #[test]
    fn a_projects_warning_policy_does_not_apply_to_code_it_never_wrote() {
        // A project is free to fail its build on any warning, and good ones
        // do. The copy holds code that project never wrote and never agreed a
        // style for -- and Error Prone goes further, failing at error severity
        // on rules about the shape of a method that no instrumentation can
        // satisfy.
        let pom = "<project>\n  <failOnWarning>true</failOnWarning>\n  <compilerArgs>\n    <arg>-XDcompilePolicy=simple</arg>\n    <arg>-Xplugin:ErrorProne\n      -Xep:NotJavadoc:OFF\n    </arg>\n  </compilerArgs>\n</project>\n";
        let updated = without_warnings_as_errors(pom).expect("a policy to relax");
        assert!(
            updated.contains("<failOnWarning>false</failOnWarning>"),
            "{updated}"
        );
        assert!(!updated.contains("Xplugin:ErrorProne"), "{updated}");
        // Only the escalation goes: the compiler still compiles what it would
        // have, and everything else the project configured is untouched.
        assert!(updated.contains("-XDcompilePolicy=simple"), "{updated}");

        // A project with no such policy is left exactly as it is.
        assert_eq!(without_warnings_as_errors("<project></project>"), None);

        // Failing on warnings and running a static analyser are separate
        // things, and a project may do either without the other.
        let only_warnings = "<project><failOnWarning>true</failOnWarning></project>";
        let updated = without_warnings_as_errors(only_warnings).expect("a policy to relax");
        assert!(updated.contains("<failOnWarning>false</failOnWarning>"));

        let only_analyser =
            "<project><compilerArgs><arg>-Xplugin:ErrorProne</arg></compilerArgs></project>";
        let updated = without_warnings_as_errors(only_analyser).expect("an analyser to switch off");
        assert!(!updated.contains("ErrorProne"), "{updated}");
    }

    #[test]
    fn vintage_carries_the_engine_version_not_the_platform_one() {
        // JUnit numbers the engines 5.N and the platform 1.N, so asking for
        // vintage 1.N asks for something that was never published and the
        // build stops at dependency resolution.
        assert_eq!(engine_version_of_platform("1.10.2"), "5.10.2");
        assert_eq!(engine_version_of_platform("1.13.1"), "5.13.1");

        let pom = "<project>\n  <dependencies>\n    <dependency>\n      <groupId>junit</groupId>\n      <artifactId>junit</artifactId>\n      <version>4.13.2</version>\n    </dependency>\n  </dependencies>\n</project>\n";
        let updated =
            maven_with_vintage(pom, launcher_version(pom)).expect("a JUnit 4 project needs both");
        assert!(updated.contains("<artifactId>junit-platform-launcher</artifactId>"));
        assert!(updated.contains("<artifactId>junit-vintage-engine</artifactId>"));
        assert!(
            updated.contains("<groupId>org.junit.vintage</groupId>"),
            "{updated}"
        );
        // The launcher takes the platform version and the engine the Jupiter
        // one, in the same pom.
        assert!(updated.contains(&format!("<version>{DEFAULT_LAUNCHER_VERSION}</version>")));
        assert!(
            updated.contains(&format!(
                "<version>{}</version>",
                engine_version_of_platform(DEFAULT_LAUNCHER_VERSION)
            )),
            "{updated}"
        );

        // A project that already has both is left alone.
        assert_eq!(
            maven_with_vintage(&updated, launcher_version(&updated)),
            None
        );
    }

    fn temporary_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "supercov-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    /// A module directory with one product class and, when asked, one test.
    fn java_module(root: &Path, module: &str, tests: bool) {
        write(
            &root.join(module).join("src/main/java/app/Api.java"),
            "package app;\npublic class Api { public int one(boolean b) { return b ? 1 : 2; } }\n",
        )
        .unwrap();
        if tests {
            write(
                &root.join(module).join("src/test/java/app/ApiTest.java"),
                "package app;\nclass ApiTest { void t() {} }\n",
            )
            .unwrap();
        }
    }

    fn jvm_request(root: &Path, command: &[&str]) -> DirectJvmRunRequest {
        DirectJvmRunRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
            exact_attribution: true,
        }
    }

    #[test]
    fn the_runtime_carries_the_sizes_supercov_substitutes() {
        assert!(runtime_source(7).contains("static final int PROBE_COUNT = 7;"));
        let server = server_runtime_source(7, &[2, 1]);
        assert!(server.contains("static final int PROBE_COUNT = 7;"));
        assert!(server.contains("static final int[] SERVER_WIDTHS = new int[] {2, 1};"));
    }

    #[test]
    fn rarer_build_file_shapes_are_read_as_maven_and_gradle_mean_them() {
        // A catalog with no libraries resolves nothing.
        let root = temporary_root("catalog-versions-only");
        write(
            &root.join("gradle/libs.versions.toml"),
            "[versions]\njunit = \"5.10.0\"\n",
        )
        .unwrap();
        assert!(version_catalog(&root).is_empty());
        // Entries naming no module, and catalogs empty or broken, resolve
        // nothing; a bundle that is no list is no bundle.
        for catalog in [
            "[libraries]\nversioned = { version = \"1\" }\nhalf = { group = \"g\" }\nnumber = 1\n[bundles]\nnot-a-list = \"x\"\n",
            "[libraries]\n[bundles]\n",
            "[libraries",
        ] {
            write(&root.join("gradle/libs.versions.toml"), catalog).unwrap();
            assert!(version_catalog(&root).is_empty(), "{catalog}");
        }
        fs::remove_dir_all(&root).ok();
        assert_eq!(java_literal("a\"b\\c\nd\re"), "\"a\\\"b\\\\c\\nd\\re\"");
        assert_eq!(java_literal(""), "\"\"");
        // A self-closing section holds no `<dependencies>` of its own.
        let pom = "<project><build/><dependencies></dependencies></project>";
        assert_eq!(project_dependencies_end(pom), pom.find("</dependencies>"));
        // Nothing, or a tag never closed, holds no dependencies.
        assert_eq!(project_dependencies_end(""), None);
        assert_eq!(project_dependencies_end("<project"), None);
        // An analyser argument never closed is left as written.
        let open = "<arg>-Xplugin:ErrorProne";
        assert_eq!(without_error_prone(open), open);
        // A file whose name merely ends in the class's does not declare it.
        let only = BTreeMap::from([("Baz".to_owned(), "src/MyBar.java".to_owned())]);
        assert_eq!(declaring_file(&only, "Bar"), None);
    }

    #[test]
    fn a_parent_named_by_its_directory_is_read_and_one_that_names_no_jupiter_is_not_trusted() {
        let root = temporary_root("parent-directory");
        let module = root.join("module");
        fs::create_dir_all(&module).unwrap();
        write(
            &root.join("parent/pom.xml"),
            "<project><artifactId>p</artifactId><dependencyManagement><dependencies><dependency><artifactId>junit-jupiter</artifactId><version>5.12.0</version></dependency></dependencies></dependencyManagement></project>",
        )
        .unwrap();
        let child = "<project><parent><groupId>g</groupId><artifactId>p</artifactId><version>1</version><relativePath>../parent</relativePath></parent></project>";
        assert_eq!(
            maven_launcher_version(&module, child).as_deref(),
            Some("1.12.0")
        );
        // A parent that cannot be read, for a pom naming no Jupiter: nothing
        // manages a version, so the launcher pins its own.
        fs::remove_dir_all(root.join("parent")).unwrap();
        assert_eq!(
            maven_launcher_version(&module, child).as_deref(),
            Some(DEFAULT_LAUNCHER_VERSION)
        );
        fs::remove_dir_all(&root).ok();
    }

    /// Maven's local repository: the one `settings.xml` names, else the
    /// one beside it; none without a home directory.
    #[test]
    fn the_local_repository_is_the_one_settings_name_else_beside_them() {
        let home = std::env::temp_dir().join(format!(
            "supercov-m2-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(home.join(".m2")).unwrap();
        let home = crate::test_directory::TestDirectory::adopt(home);
        assert_eq!(local_repository_of(None), None);
        assert_eq!(
            local_repository_of(Some(home.as_os_str().to_owned())),
            Some(home.join(".m2/repository"))
        );
        std::fs::write(
            home.join(".m2/settings.xml"),
            "<settings><localRepository> /srv/maven </localRepository></settings>",
        )
        .unwrap();
        assert_eq!(
            local_repository_of(Some(home.as_os_str().to_owned())),
            Some(PathBuf::from("/srv/maven"))
        );
    }

    /// A parent missing on disk is read from the local repository, its
    /// properties filling the child's; a repository that lacks it, no
    /// repository at all, or a parent naming no version, ends the chain.
    #[test]
    fn a_parent_missing_on_disk_is_read_from_the_local_repository() {
        let root = temporary_root("parent-repository");
        let repository = root.join("repository");
        write(
            &repository.join("org/example/base/1/base-1.pom"),
            "<project><artifactId>base</artifactId><version>1</version><properties><junit.version>5.11.0</junit.version><empty></empty></properties></project>",
        )
        .unwrap();
        let child = "<project><parent><groupId>org.example</groupId><artifactId>base</artifactId><version>1</version></parent><dependency>${junit.version}</dependency></project>";
        let effective = maven_effective_in(&root, child, Some(&repository));
        assert!(
            effective.contains("<dependency>5.11.0</dependency>"),
            "{effective}"
        );
        let other = child.replace("<version>1</version>", "<version>2</version>");
        // A pom whose properties block is empty names nothing to fill.
        let bare =
            "<project><properties></properties><dependency>${junit.version}</dependency></project>";
        assert!(maven_effective_in(&root, bare, None).contains("${junit.version}"));
        for read in [
            maven_effective_in(&root, &other, Some(&repository)),
            maven_effective_in(&root, child, None),
            maven_effective_in(
                &root,
                &child.replace("<version>1</version>", ""),
                Some(&repository),
            ),
        ] {
            assert!(read.contains("${junit.version}"), "{read}");
        }
        assert_eq!(xml_block("<a>open", "a"), None);
        assert!(xml_children("").is_empty());
        fs::remove_dir_all(&root).ok();
    }

    /// A tree with no test source set gets no listener anywhere, and still
    /// has its sources instrumented.
    #[test]
    fn a_tree_without_tests_gets_no_listener() {
        let root = temporary_root("no-tests");
        java_module(&root, "docs", false);
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], true, None, None)
                .expect("instrument");
        assert!(instrumented.modules.iter().all(|module| !module.has_tests));
        assert!(!root.join("docs/src/test").exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_plain_tree_s_listeners_skip_untested_junit_4_and_java_modules() {
        // No build at the root makes a plain tree, whatever a module holds.
        let root = temporary_root("plain-modules");
        java_module(&root, "app", true);
        java_module(&root, "docs", false);
        java_module(&root, "legacy", true);
        write(
            &root.join("legacy/pom.xml"),
            "<project><dependencies><dependency><groupId>junit</groupId><artifactId>junit</artifactId></dependency></dependencies></project>",
        )
        .unwrap();
        java_module(&root, "boundaries", true);
        write(
            &root.join("boundaries/src/test/java/module-info.java"),
            "module app.boundaries {}\n",
        )
        .unwrap();
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], true, None, None)
                .expect("instrument");
        assert_eq!(instrumented.build, JvmBuild::Plain);
        assert_eq!(instrumented.unmeasurable, ["legacy"]);
        assert_eq!(instrumented.modular, ["boundaries"]);
        let tested = instrumented
            .modules
            .iter()
            .map(|module| (module.directory.as_str(), module.has_tests))
            .collect::<Vec<_>>();
        assert_eq!(
            tested,
            [
                ("app", true),
                ("boundaries", true),
                ("docs", false),
                ("legacy", true)
            ]
        );
        let listener = |module: &str| {
            root.join(module)
                .join("src/test/resources")
                .join(SERVICES_FILE)
                .exists()
        };
        assert!(listener("app"));
        for module in ["boundaries", "docs", "legacy"] {
            assert!(!listener(module), "{module}");
        }
        // Run in order, a suite that never asked for parallelism is not told
        // it lost it.
        assert!(instrumented.serialised.is_empty());
        assert!(
            fs::read_to_string(root.join("app/src/test/resources/junit-platform.properties"))
                .unwrap()
                .contains("parallel.enabled=false")
        );
        // Every module's product code still stores into a runtime of its own.
        assert!(
            root.join("docs/src/main/java")
                .join(PACKAGE_DIRECTORY)
                .join("Supercov.java")
                .exists()
        );
        // A test class is known by its file's stem.
        assert_eq!(
            instrumented.declared_in.keys().collect::<Vec<_>>(),
            ["ApiTest", "module-info"]
        );
        fs::remove_dir_all(&root).ok();
    }

    /// Each file the copy gains or has changed -- a build that no longer
    /// fails on warnings, a TestNG listener and its service entry, the
    /// launcher, a module's sequential properties -- that cannot be written
    /// stops the instrumentation.
    #[test]
    fn each_file_the_instrumentation_writes_that_fails_stops_it() {
        let make = || {
            let root = temporary_root("gradle-writes");
            write(
                &root.join("build.gradle"),
                "plugins { id 'java' }\noptions.compilerArgs << '-Werror'\n",
            )
            .unwrap();
            let junit4 = "dependencies { testImplementation 'junit:junit:4.13.2' }\n";
            java_module(&root, "both", true);
            write(
                &root.join("both/build.gradle"),
                &format!(
                    "{junit4}dependencies {{ testImplementation 'org.testng:testng:7.10.2' }}\n"
                ),
            )
            .unwrap();
            java_module(&root, "plain", true);
            write(&root.join("plain/build.gradle"), junit4).unwrap();
            write(
                &root.join("plain/src/main/kotlin/app/Size.kt"),
                "fun size(a: Int): Int {\n    if (a > 1) return 1\n    return 2\n}\n",
            )
            .unwrap();
            root
        };
        let root = make();
        instrument_workspace(&root, &root.join("evidence"), &[], true, None, None)
            .expect("instrument");
        fs::remove_dir_all(&root).ok();
        for place in [
            "jvm-run.instrument-workspace.write-1",
            "jvm-run.instrument-workspace.write-2",
            "jvm-run.instrument-workspace.write-3",
            "jvm-run.instrument-workspace.write-4",
            "jvm-run.instrument-workspace.write-5",
            "jvm-run.instrument-workspace.services",
            "jvm-run.instrument-workspace.kotlin-conditions",
            "jvm-run.instrument-workspace.jvm-target",
        ] {
            let root = make();
            let fault = format!("fs.write#{place}");
            let failed = crate::fault::during(&fault, || {
                instrument_workspace(&root, &root.join("evidence"), &[], true, None, None)
            });
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(&root).ok();
        }
    }

    /// The copy of a Gradle build that runs Error Prone goes without it, and
    /// the run says so.
    #[test]
    fn a_gradle_build_with_error_prone_is_told_the_copy_goes_without() {
        let plugin = "plugins { id 'java'; id 'net.ltgt.errorprone' version '4.1.0' }\n";
        let named = "[libraries]\nerrorprone = { module = \"net.ltgt.gradle:gradle-errorprone-plugin\", version = \"4.1.0\" }\n";
        for (script, catalog, off) in [
            (plugin, "", true),
            ("plugins { id 'java' }\n", named, true),
            ("plugins { id 'java' }\n", "", false),
        ] {
            let root = temporary_root("error-prone");
            write(&root.join("build.gradle"), script).unwrap();
            write(&root.join("gradle/libs.versions.toml"), catalog).unwrap();
            java_module(&root, "app", true);
            let instrumented =
                instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                    .expect("instrument");
            assert_eq!(
                instrumented.relaxed.contains(&"switched Error Prone off"),
                off,
                "{script} {catalog}"
            );
            fs::remove_dir_all(&root).ok();
        }
    }

    /// The copy's Gradle takes up no configuration saved in the project, whose
    /// paths would lead back to it, and keeps the one it saved itself.
    #[test]
    fn a_copy_keeps_only_the_configuration_it_saved() {
        let root = temporary_root("configuration-cache");
        write(&root.join("settings.gradle"), "include 'app'\n").unwrap();
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        java_module(&root, "app", true);
        let entry = root.join(".gradle/configuration-cache/key/entry.bin");
        let other = root.join(".gradle/8.12/checksums.bin");
        write(&entry, "the project's").unwrap();
        write(&other, "kept").unwrap();
        let prepare =
            || instrument_workspace(&root, &root.join("evidence"), &[], false, None, None);
        let fault = "fs.remove_dir_all#jvm-run.keep-own-configuration.remove";
        assert!(crate::fault::during(fault, prepare).is_err());
        let fault = "fs.write#jvm-run.keep-own-configuration.write";
        assert!(crate::fault::during(fault, prepare).is_err());
        prepare().expect("instrument");
        assert!(!entry.exists() && other.exists());
        write(&entry, "the copy's").unwrap();
        prepare().expect("instrument");
        assert!(entry.exists());
        // Carried to a copy elsewhere, it is another directory's again.
        let elsewhere = temporary_root("configuration-elsewhere");
        fs::remove_dir_all(&elsewhere).ok();
        fs::rename(&root, &elsewhere).unwrap();
        keep_own_configuration(&elsewhere, ".").unwrap();
        assert!(!elsewhere.join(".gradle/configuration-cache").exists());
        fs::remove_dir_all(&elsewhere).ok();
    }

    /// An Ant build's copy: the runtime goes into the source root holding
    /// most product code, a source that cannot be read counting for none,
    /// and each file the instrumentation writes -- the runtime, the
    /// formatter, the listeners and their settings, the build file given the
    /// formatter -- that fails stops it.
    #[test]
    fn each_file_an_ant_instrumentation_writes_that_fails_stops_it() {
        let make = || {
            let root = temporary_root("ant-writes");
            write(
                &root.join("build.xml"),
                r#"<project name="app" default="test">
    <target name="test">
        <javac srcdir="a/src:b/src" destdir="out/classes"/>
        <javac srcdir="test/src" destdir="out/test-classes"/>
        <junit fork="true"><batchtest><fileset dir="test/src" includes="**/*Test.java"/></batchtest></junit>
    </target>
</project>
"#,
            )
            .unwrap();
            for (file, class) in [
                (
                    "b/src/app/Calc.java",
                    "package app;\npublic class Calc { int one() { return 1; } }\n",
                ),
                (
                    "b/src/app/More.java",
                    "package app;\npublic class More { int two() { return 2; } }\n",
                ),
                (
                    "a/src/tool/Tool.java",
                    "package tool;\npublic class Tool { int three() { return 3; } }\n",
                ),
                (
                    "test/src/app/CalcTest.java",
                    "package app;\npublic class CalcTest { void t() {} }\n",
                ),
            ] {
                write(&root.join(file), class).unwrap();
            }
            root
        };
        let runtime_in = |root: &Path, source: &str| {
            root.join(source)
                .join(PACKAGE_DIRECTORY)
                .join("Supercov.java")
                .exists()
        };
        let root = make();
        instrument_workspace(&root, &root.join("evidence"), &[], true, None, None)
            .expect("instrument");
        assert!(runtime_in(&root, "b/src") && !runtime_in(&root, "a/src"));
        fs::remove_dir_all(&root).ok();
        // A source that cannot be read counts for no root: with one of
        // b's two unread, the roots tie, and the first by name takes it.
        let root = make();
        crate::fault::during(
            "fs.read_to_string#jvm-run.instrument-ant.read-to-string-1@2",
            || instrument_workspace(&root, &root.join("evidence"), &[], true, None, None),
        )
        .expect("instrument");
        assert!(runtime_in(&root, "a/src") && !runtime_in(&root, "b/src"));
        fs::remove_dir_all(&root).ok();
        for place in [
            "jvm-run.instrument-ant.write-1",
            "jvm-run.instrument-ant.write-2",
            "jvm-run.instrument-ant.write-3",
            "jvm-run.instrument-ant.write-4",
            "jvm-run.instrument-ant.write-5",
            "jvm-run.instrument-ant.write-6",
            "jvm-run.instrument-ant.write-7",
            "jvm-run.instrument-ant.write-8",
        ] {
            let root = make();
            let fault = format!("fs.write#{place}");
            let failed = crate::fault::during(&fault, || {
                instrument_workspace(&root, &root.join("evidence"), &[], true, None, None)
            });
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(&root).ok();
        }
    }

    /// An Ant build whose harness lies beside the project, reached through
    /// the links around Supercov's copy: the harness is given the formatter
    /// in the copy's own version of it. A file beside the copy's tree with no
    /// task is left alone; an import named by an absolute path, outside the
    /// copy, is not changed at all; and each step of preparing the copy's
    /// surroundings that fails stops the instrumentation.
    #[cfg(unix)]
    #[test]
    fn an_ant_harness_beside_the_project_is_changed_in_the_copy_alone() {
        let harness = r#"<project name="harness">
    <target name="test">
        <javac srcdir="main/src" destdir="out/classes"/>
        <javac srcdir="test/src" destdir="out/test-classes"/>
        <junit fork="true"><batchtest><fileset dir="test/src" includes="**/*Test.java"/></batchtest></junit>
    </target>
</project>
"#;
        // `wrapper` adds a build file with no task beside the copy's tree;
        // `import` is how the project's build names the harness.
        let make = |wrapper: bool, import: &dyn Fn(&Path) -> String| {
            let top = temporary_root("ant-around");
            write(&top.join("real/tools/common.xml"), harness).unwrap();
            let copy = top.join("project/.supercov/workspaces/workspace");
            let workspace = copy.join("tree/plugins/app");
            std::os::unix::fs::symlink(top.join("real/tools"), copy.join("tree/tools"))
                .or_else(|_| {
                    fs::create_dir_all(copy.join("tree"))?;
                    std::os::unix::fs::symlink(top.join("real/tools"), copy.join("tree/tools"))
                })
                .unwrap();
            if wrapper {
                write(
                    &copy.join("tree/wrapper.xml"),
                    "<project name=\"wrapper\"/>\n",
                )
                .unwrap();
            }
            write(
                &workspace.join("build.xml"),
                &format!(
                    "<project name=\"app\" default=\"test\"><import file=\"{}\"/></project>\n",
                    import(&top)
                ),
            )
            .unwrap();
            write(
                &workspace.join("main/src/app/Calc.java"),
                "package app;\npublic class Calc { int one() { return 1; } }\n",
            )
            .unwrap();
            write(
                &workspace.join("test/src/app/CalcTest.java"),
                "package app;\npublic class CalcTest { void t() {} }\n",
            )
            .unwrap();
            (top, copy, workspace)
        };
        let beside = |_: &Path| "../../tools/common.xml".to_owned();
        let changed = |copy: &Path| {
            fs::read_to_string(copy.join("tree/tools/common.xml"))
                .unwrap()
                .contains(ANT_FORMATTER_CLASS)
        };
        for wrapper in [false, true] {
            let (top, copy, workspace) = make(wrapper, &beside);
            instrument_workspace(&workspace, &top.join("evidence"), &[], true, None, None)
                .expect("instrument");
            assert!(changed(&copy), "{wrapper}");
            assert!(
                !fs::read_to_string(top.join("real/tools/common.xml"))
                    .unwrap()
                    .contains(ANT_FORMATTER_CLASS),
                "the checkout's harness is untouched"
            );
            fs::remove_dir_all(top).ok();
        }
        // Named by its absolute path, the harness is outside the copy.
        let absolute = |top: &Path| top.join("real/tools/common.xml").display().to_string();
        let (top, _, workspace) = make(false, &absolute);
        let _ = instrument_workspace(&workspace, &top.join("evidence"), &[], true, None, None);
        assert!(
            !fs::read_to_string(top.join("real/tools/common.xml"))
                .unwrap()
                .contains(ANT_FORMATTER_CLASS)
        );
        fs::remove_dir_all(top).ok();
        // A harness that cannot be read is no task's file; each step that
        // fails stops it.
        let (top, copy, workspace) = make(false, &beside);
        let _ = crate::fault::during(
            "fs.read_to_string#jvm-run.instrument-ant.read-to-string-2",
            || instrument_workspace(&workspace, &top.join("evidence"), &[], true, None, None),
        );
        assert!(!changed(&copy));
        fs::remove_dir_all(top).ok();
        for fault in [
            "fs.read_dir#jvm-run.instrument-ant.read-dir",
            "fs.read_dir#workspace.copy-small-links-around.read-dir",
            "fs.symlink_metadata#workspace.unfold-links-to.symlink-metadata",
        ] {
            let (top, _, workspace) = make(false, &beside);
            let failed = crate::fault::during(fault, || {
                instrument_workspace(&workspace, &top.join("evidence"), &[], true, None, None)
            });
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(top).ok();
        }
    }

    /// A build of tests alone has no source to rewrite, and its tests are
    /// still listened to.
    #[test]
    fn a_build_of_tests_alone_rewrites_no_source() {
        let root = temporary_root("tests-only");
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        write(
            &root.join("app/src/test/java/app/ApiTest.java"),
            "package app;\nclass ApiTest { void t() {} }\n",
        )
        .unwrap();
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert!(instrumented.project.instrumented.is_empty());
        assert!(instrumented.modules.iter().any(|module| module.has_tests));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn gradle_moves_only_its_plain_junit_4_modules_onto_the_platform() {
        let root = temporary_root("gradle-junit4");
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        let junit4 = "dependencies { testImplementation 'junit:junit:4.13.2' }\n";
        // TestNG attributes a module that runs it beside JUnit 4.
        java_module(&root, "both", true);
        write(
            &root.join("both/build.gradle"),
            &format!("{junit4}dependencies {{ testImplementation 'org.testng:testng:7.10.2' }}\n"),
        )
        .unwrap();
        java_module(&root, "named", true);
        write(&root.join("named/build.gradle"), junit4).unwrap();
        write(
            &root.join("named/src/test/java/module-info.java"),
            "module app.named {}\n",
        )
        .unwrap();
        java_module(&root, "only", false);
        java_module(&root, "plain", true);
        write(&root.join("plain/build.gradle"), junit4).unwrap();
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert!(instrumented.added_vintage);
        assert_eq!(instrumented.added_launcher, ["build.gradle"]);
        let build = fs::read_to_string(root.join("build.gradle")).unwrap();
        assert!(build.contains("in [\"plain\"]"), "{build}");
        let resources = |module: &str, file: &str| {
            root.join(module)
                .join("src/test/resources")
                .join(file)
                .exists()
        };
        // A JUnit 4 module runs on Vintage now, so the platform listener
        // reports it.
        assert!(resources("plain", SERVICES_FILE));
        assert!(resources("both", SERVICES_FILE));
        assert!(resources("both", TESTNG_SERVICES_FILE));
        assert!(!resources("named", SERVICES_FILE));
        fs::remove_dir_all(&root).ok();
    }

    /// A Maven module without tests is measured, and its pom left alone.
    #[test]
    fn a_maven_module_without_tests_keeps_its_pom() {
        let root = temporary_root("maven-no-tests");
        let pom = "<project><artifactId>a</artifactId></project>";
        write(&root.join("pom.xml"), pom).unwrap();
        write(
            &root.join("src/main/java/app/A.java"),
            "package app;\n\nclass A {\n    int f(int x) {\n        return x;\n    }\n}\n",
        )
        .unwrap();
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert_eq!(instrumented.project.instrumented.len(), 1);
        assert!(instrumented.added_launcher.is_empty());
        assert_eq!(fs::read_to_string(root.join("pom.xml")).unwrap(), pom);
        fs::remove_dir_all(&root).ok();
    }

    /// A Gradle build whose root holds only its settings still gets the
    /// launcher its listeners compile against: in a root build file made in
    /// the copy, for each settings language.
    #[test]
    fn a_direct_gradle_wrapper_can_keep_the_compiled_kotlin_script() {
        let root = temporary_root("gradle-init");
        let script = root.join("build.gradle.kts");
        let original = "plugins { java }\n";
        write(&script, original).unwrap();
        java_module(&root, ".", true);
        let command = jvm_request(&root, &["./gradlew", "-q", "test"]).command;
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &command, false, None, None)
                .expect("instrument");
        assert_eq!(fs::read_to_string(&script).unwrap(), original);
        assert_eq!(instrumented.added_launcher, [GRADLE_INIT]);
        assert_eq!(instrumented.reruns_tests, [GRADLE_INIT]);
        let made = fs::read_to_string(root.join(GRADLE_INIT)).unwrap();
        assert!(made.starts_with("if (gradle.parent == null) {"));
        assert!(!made.contains(original));
        assert!(made.contains(LAUNCHER_ARTIFACT));
        assert!(made.contains(&gradle_tests_always_run(false)));
        assert_eq!(
            with_gradle_init(command.clone(), &instrumented.reruns_tests),
            ["./gradlew", "--init-script", GRADLE_INIT, "-q", "test"]
        );
        assert_eq!(with_gradle_init(command.clone(), &[]), command);
        for words in [
            &["sh", "-c", "./gradlew test"][..],
            &["./gradlew", "--project-dir=lib", "test"],
            &["./gradlew", "-papp", "test"],
            &["./gradlew", "-I", "first.gradle", "test"],
            &["./gradlew", "--settings-file", "other.gradle", "test"],
        ] {
            assert!(!accepts_gradle_init(&jvm_request(&root, words).command));
        }
        let nested = gradle_script(&root, "nested", &[], true);
        assert_eq!(nested.name, "nested/build.gradle");
        let embedded = gradle_script(&root, ".", &[], false);
        assert_eq!(embedded.name, "build.gradle.kts");
        assert!(embedded.text.starts_with(original));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_gradle_root_with_only_its_settings_gets_the_launcher_in_a_root_build_file() {
        for (settings, build) in [
            ("settings.gradle", "build.gradle"),
            ("settings.gradle.kts", "build.gradle.kts"),
        ] {
            let root = temporary_root("gradle-settings-only");
            write(&root.join(settings), "include 'app'\n").unwrap();
            write(&root.join("app/build.gradle"), "plugins { id 'java' }\n").unwrap();
            java_module(&root, "app", true);
            let instrumented =
                instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                    .expect("instrument");
            assert_eq!(instrumented.added_launcher, [build]);
            let made = fs::read_to_string(root.join(build)).unwrap();
            assert!(made.contains(LAUNCHER_ARTIFACT), "{made}");
            assert!(made.contains("allprojects"), "{made}");
            assert!(
                root.join("app/src/test/resources")
                    .join(SERVICES_FILE)
                    .exists()
            );
            fs::remove_dir_all(&root).ok();
        }
    }

    #[test]
    fn gradle_adds_no_launcher_where_no_module_needs_it_or_it_is_there() {
        let root = temporary_root("gradle-testng");
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        java_module(&root, "core", false);
        java_module(&root, "suite", true);
        write(
            &root.join("suite/build.gradle"),
            "dependencies { testImplementation 'org.testng:testng:7.10.2' }\n",
        )
        .unwrap();
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert!(instrumented.added_launcher.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("build.gradle")).unwrap(),
            format!(
                "plugins {{ id 'java' }}\n{}",
                gradle_tests_always_run(false)
            )
        );
        assert!(
            root.join("suite/src/test/resources")
                .join(TESTNG_SERVICES_FILE)
                .exists()
        );
        fs::remove_dir_all(&root).ok();

        let root = temporary_root("gradle-launcher");
        let declared = "dependencies { testImplementation 'org.junit.platform:junit-platform-launcher:1.10.2' }\n";
        write(&root.join("build.gradle"), declared).unwrap();
        java_module(&root, ".", true);
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert!(instrumented.added_launcher.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("build.gradle")).unwrap(),
            format!("{declared}{}", gradle_tests_always_run(false))
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn maven_adds_the_launcher_only_to_modules_with_tests() {
        let root = temporary_root("maven-untested");
        let pom = "<project>\n  <dependencies>\n    <dependency>\n      <artifactId>junit-jupiter</artifactId>\n      <version>5.10.2</version>\n    </dependency>\n  </dependencies>\n</project>\n";
        write(&root.join("pom.xml"), pom).unwrap();
        for module in ["core", "app"] {
            write(&root.join(module).join("pom.xml"), pom).unwrap();
        }
        java_module(&root, "core", false);
        java_module(&root, "app", true);
        // A module of the tree with no build file of its own takes the
        // root's frameworks and has nothing to add the launcher to.
        java_module(&root, "loose", true);
        let instrumented =
            instrument_workspace(&root, &root.join("evidence"), &[], false, None, None)
                .expect("instrument");
        assert!(!root.join("loose/pom.xml").exists());
        assert_eq!(instrumented.added_launcher, ["pom.xml"]);
        assert!(instrumented.reruns_tests.is_empty());
        assert!(
            fs::read_to_string(root.join("app/pom.xml"))
                .unwrap()
                .contains("junit-platform-launcher")
        );
        assert_eq!(fs::read_to_string(root.join("core/pom.xml")).unwrap(), pom);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_run_refuses_an_empty_command() {
        let root = temporary_root("jvm-empty-command");
        let error = run_direct_jvm(&jvm_request(&root, &[]), &mut Vec::new()).unwrap_err();
        assert_eq!(error, "test command must not be empty");
        assert!(!root.exists());
    }

    #[test]
    fn a_command_that_records_nothing_names_the_silent_modules_and_publishes_no_run() {
        let root = temporary_root("jvm-silent");
        java_module(&root, "app", true);
        java_module(&root, "legacy", true);
        write(
            &root.join("legacy/pom.xml"),
            "<project><dependencies><dependency><groupId>junit</groupId><artifactId>junit</artifactId></dependency></dependencies></project>",
        )
        .unwrap();
        java_module(&root, "boundaries", true);
        write(
            &root.join("boundaries/src/test/java/module-info.java"),
            "module app.boundaries {}\n",
        )
        .unwrap();
        // A run whose process died before it cleaned up.
        let abandoned = "2026-01-01T00-00-00-000Z";
        fs::create_dir_all(root.join(".supercov/work").join(abandoned)).unwrap();
        crate::lifecycle::write_run_state(
            &root,
            &crate::lifecycle::RunState {
                id: abandoned.into(),
                pid: u32::MAX,
                root: root.display().to_string(),
                workspace: root.display().to_string(),
                started_at: "start".into(),
                updated_at: "update".into(),
                status: crate::lifecycle::RunStateStatus::Testing,
                signal: None,
                error: None,
            },
        )
        .unwrap();
        let request = jvm_request(&root, &["true"]);
        let mut diagnostics = Vec::new();
        let error = run_direct_jvm(&request, &mut diagnostics).unwrap_err();
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(error.contains("wrote no coverage evidence"), "{error}");
        for said in [
            format!("recovered abandoned run(s): {abandoned}"),
            "1 module(s) declare their tests as a Java module and are not attributed: boundaries"
                .to_owned(),
            "1 module(s) run JUnit 4, which is not a JUnit Platform engine, so they are not attributed: legacy".to_owned(),
            "3 module(s) wrote no evidence and are absent from this run: app, boundaries, legacy"
                .to_owned(),
        ] {
            assert!(diagnostics.contains(&said), "{said}\n{diagnostics}");
        }
        assert!(!root.join(".supercov/runs").join(&request.run_id).exists());
        assert!(!root.join(".supercov/work").join(&request.run_id).exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_module_the_command_does_not_name_is_not_called_silent() {
        let root = temporary_root("jvm-named");
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        java_module(&root, ".", true);
        let mut diagnostics = Vec::new();
        let error = run_direct_jvm(
            &jvm_request(&root, &["true", ":other:test"]),
            &mut diagnostics,
        )
        .unwrap_err();
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(error.contains("wrote no coverage evidence"), "{error}");
        assert!(!diagnostics.contains("wrote no evidence"), "{diagnostics}");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_tree_with_no_tests_wrote_no_evidence() {
        let root = temporary_root("jvm-no-tests");
        write(&root.join("build.gradle"), "plugins { id 'java' }\n").unwrap();
        java_module(&root, ".", false);
        let mut diagnostics = Vec::new();
        let error = run_direct_jvm(&jvm_request(&root, &["true"]), &mut diagnostics).unwrap_err();
        assert!(error.contains("wrote no coverage evidence"), "{error}");
        assert!(error.contains("JUnit Platform"), "{error}");
        // A build that failed before any test reported failed in a step of
        // its own: that is what it says, not the framework.
        let error = run_direct_jvm(&jvm_request(&root, &["false"]), &mut diagnostics).unwrap_err();
        assert!(
            error.contains("exited 1 before any test reported"),
            "{error}"
        );
        assert!(!error.contains("JUnit Platform"), "{error}");
        fs::remove_dir_all(&root).ok();
    }

    /// Evidence of `probes` probes, none reached, and one passing test.
    #[cfg(unix)]
    fn evidence_of_one_test(probes: usize) -> Vec<u8> {
        let mut bytes = (probes as u64).to_le_bytes().to_vec();
        bytes.extend(std::iter::repeat_n(0_u8, probes * 8));
        bytes.extend(1_u64.to_le_bytes());
        for text in ["ApiTest#t()", "passed"] {
            bytes.extend((text.len() as u64).to_le_bytes());
            bytes.extend(text.as_bytes());
        }
        // Attributed, under the declared runner, untagged, reaching nothing.
        bytes.extend(0_u64.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        for _ in 0..4 {
            bytes.extend(0_u64.to_le_bytes());
        }
        bytes
    }

    /// A build that refuses a file with probes in it runs again with that
    /// file as written, and the run says which it left out.
    #[cfg(unix)]
    #[test]
    fn a_file_refused_with_probes_is_measured_without_them() {
        let root = temporary_root("jvm-refused");
        java_module(&root, ".", true);
        let source = crate::jvm_project::prepare_jvm_project(&root, &[], None)
            .unwrap()
            .instrumented[0]
            .0
            .clone();
        let prepared = root.with_extension("bin");
        fs::write(&prepared, evidence_of_one_test(0)).unwrap();
        let canonical = canonicalize_simplified(&root).unwrap();
        let copy = crate::workspace::copy_path(&canonical, 1).unwrap();
        let module = stable_evidence_directory(&canonical, &copy).join("_");
        let refusing = format!(
            "if grep -q upercov {source}; then echo \"[ERROR] $PWD/{source}:[2,5] no such symbol\"; exit 1; fi; "
        );
        let command = format!(
            "{refusing}mkdir -p {module} && cp {} {module}/1.bin",
            prepared.display(),
            module = module.display(),
        );
        let mut diagnostics = Vec::new();
        let result = run_direct_jvm(
            &jvm_request(&root, &["sh", "-c", &command]),
            &mut diagnostics,
        );
        let said = String::from_utf8_lossy(&diagnostics).into_owned();
        let result = result.unwrap_or_else(|error| panic!("{error}\n{said}"));
        assert_eq!((result.exit_code, result.tests), (0, 1), "{said}");
        assert_eq!(result.source_files, 0, "{said}");
        for expected in [
            format!("the build failed at {source}:2 (no such symbol)"),
            format!("{source} does not compile with Supercov's probes (line 2: no such symbol)"),
        ] {
            assert!(said.contains(&expected), "{expected}\n{said}");
        }
        assert_eq!(said.matches("detected ").count(), 1, "{said}");
        let entries =
            crate::evidence_archive::read_archive(&result.run_directory.join("evidence.raw.gz"))
                .unwrap();
        let manifest = entries
            .iter()
            .find(|entry| entry.path == "manifest.json")
            .map(|entry| String::from_utf8_lossy(&entry.contents).into_owned())
            .unwrap();
        for expected in [
            "file-does-not-compile-instrumented",
            "did not compile with Supercov's probes",
        ] {
            assert!(manifest.contains(expected), "{expected}\n{manifest}");
        }

        // An error the project has by itself is there without the probes
        // too: one build more, and the run fails as the build did.
        let command = format!("echo \"[ERROR] $PWD/{source}:[2,5] no such symbol\"; exit 1");
        let mut diagnostics = Vec::new();
        let error = run_direct_jvm(
            &jvm_request(&root, &["sh", "-c", &command]),
            &mut diagnostics,
        )
        .unwrap_err();
        let said = String::from_utf8_lossy(&diagnostics);
        assert!(error.contains("before any test reported"), "{error}");
        assert_eq!(said.matches("the build failed at").count(), 1, "{said}");
        assert!(!said.contains("does not compile with"), "{said}");

        // A compiler that names one more file each time is not asked for
        // ever.
        for number in 0..STRONG_STARTS {
            write(
                &root.join(format!("src/main/java/app/N{number}.java")),
                &format!("package app;\nclass N{number} {{ int n() {{ return 1; }} }}\n"),
            )
            .unwrap();
        }
        let command = "for f in $(find src/main/java -name '*.java' | grep -v upercov); do if grep -q upercov $f; then echo \"[ERROR] $PWD/$f:[2,5] no such symbol\"; exit 1; fi; done; exit 1";
        let mut diagnostics = Vec::new();
        run_direct_jvm(
            &jvm_request(&root, &["sh", "-c", command]),
            &mut diagnostics,
        )
        .unwrap_err();
        let said = String::from_utf8_lossy(&diagnostics);
        assert_eq!(
            said.matches("the build failed at").count(),
            STRONG_STARTS - 1,
            "{said}"
        );
        fs::remove_file(&prepared).ok();
        fs::remove_dir_all(&root).ok();
    }

    /// A file that lists mutants loses their value probes first, then every
    /// probe; an error elsewhere, or in a file as written, ends it.
    #[test]
    fn a_refused_file_loses_its_value_probes_first() {
        let root = temporary_root("jvm-refuse");
        java_module(&root, ".", true);
        let mut project = crate::jvm_project::prepare_jvm_project(&root, &[], None).unwrap();
        let file = project.instrumented[0].0.clone();
        let at = |file: &str| CompileError {
            file: file.into(),
            line: 3,
            column: 1,
            message: "no".into(),
        };
        let mut refused = Refused::new();
        assert!(refuse(&[], &project, &mut refused).is_none());
        assert!(refuse(&[at("Other.java")], &project, &mut refused).is_none());
        assert!(refused.is_empty());
        project.mutants = Some(BTreeMap::from([(file.clone(), Vec::new())]));
        // An error in a file of Supercov's own comes with no blame.
        let errors = [at("Supercov.java"), at(&file), at(&file)];
        let first = refuse(&errors, &project, &mut refused).expect("a measured file");
        assert_eq!(first.file, file);
        assert!(!refused[&file].whole);
        let mut said = Vec::new();
        say_refused(&refused, &mut said);
        assert!(String::from_utf8_lossy(&said).contains("left out its mutants' value probes"));
        assert!(refuse(&[at(&file)], &project, &mut refused).is_some());
        assert!(refused[&file].whole);
        assert!(refuse(&[at(&file)], &project, &mut refused).is_none());
        // A run that lists none, and a file of one that does without any.
        for mutants in [None, Some(BTreeMap::new())] {
            project.mutants = mutants;
            let mut refused = Refused::new();
            assert!(refuse(&[at(&file)], &project, &mut refused).is_some());
            assert!(refused[&file].whole);
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_line_that_may_be_a_compiler_s_error_is_told() {
        for (line, wanted) in [
            ("/x/A.java:12: error: no", true),
            ("e: file:///x/A.kt:1:2 no", true),
            ("[\u{1b}[1;31mERROR\u{1b}[m] /x/A.java:[1,2] no", true),
            ("\tat shop.A.f(A.java:12)", false),
            ("/x/A.java:12: warning", false),
            ("error: no file", false),
        ] {
            assert_eq!(says_an_error(line), wanted, "{line}");
        }
        let coloured = "[\u{1b}[1;31mERROR\u{1b}[m] /x/A.java:[1,2] no";
        assert_eq!(compile_errors(coloured, Path::new("/x"))[0].file, "A.java");
    }

    /// Only a Gradle project with Kotlin has the check to turn off, in its
    /// sources or its tests; its other properties stay.
    #[test]
    fn a_gradle_copy_with_kotlin_ignores_a_jvm_version_mismatch() {
        let root = temporary_root("jvm-target");
        fs::create_dir_all(&root).unwrap();
        let properties = root.join("gradle.properties");
        let files = |source: &str, test: &str| crate::jvm_project::JvmFiles {
            sources: vec![(source.into(), crate::jvm_instrumenter::JvmLanguage::Java)],
            tests: vec![(test.into(), crate::jvm_instrumenter::JvmLanguage::Java)],
            ..Default::default()
        };
        for (build, files) in [
            (JvmBuild::Maven, files("A.kt", "T.kt")),
            (JvmBuild::Gradle, files("A.java", "T.java")),
        ] {
            assert_eq!(ignores_jvm_target_mismatch(&root, build, &files), Ok(false));
            assert!(!properties.exists());
        }
        let ignored = "\nkotlin.jvm.target.validation.mode=ignore\n";
        for (existing, files) in [
            ("", files("A.kt", "T.java")),
            ("a=b", files("A.java", "T.kt")),
        ] {
            fs::write(&properties, existing).unwrap();
            assert_eq!(
                ignores_jvm_target_mismatch(&root, JvmBuild::Gradle, &files),
                Ok(true)
            );
            assert_eq!(
                fs::read_to_string(&properties).unwrap(),
                format!("{existing}{ignored}")
            );
        }
        fs::remove_file(&properties).unwrap();
        fs::create_dir(&properties).unwrap();
        assert!(
            ignores_jvm_target_mismatch(&root, JvmBuild::Gradle, &files("A.kt", "T.kt")).is_err()
        );
        fs::remove_dir_all(&root).ok();
    }

    // Driven by a shell command.
    #[cfg(unix)]
    #[test]
    fn evidence_measured_and_then_not_published_is_kept() {
        let root = temporary_root("jvm-kept");
        java_module(&root, ".", true);
        let probes = crate::jvm_project::prepare_jvm_project(&root, &[], None)
            .unwrap()
            .probes
            .len();
        let prepared = root.with_extension("bin");
        fs::write(&prepared, evidence_of_one_test(probes)).unwrap();
        let request = jvm_request(&root, &[]);
        // Beside the copy, where every run of it writes its modules' evidence.
        let canonical = canonicalize_simplified(&root).unwrap();
        let copy = crate::workspace::copy_path(&canonical, 1).unwrap();
        let module = stable_evidence_directory(&canonical, &copy).join("_");
        let runs = root.join(".supercov/runs");
        let command = format!(
            "mkdir -p {module} && cp {} {module}/1.bin && rm -rf {runs} && touch {runs}",
            prepared.display(),
            module = module.display(),
            runs = runs.display()
        );
        let request = DirectJvmRunRequest {
            command: vec!["sh".into(), "-c".into(), command],
            ..request
        };
        let error = run_direct_jvm(&request, &mut Vec::new()).unwrap_err();
        assert!(
            error.contains("the tests were measured and the run could not be published"),
            "{error}"
        );
        assert!(
            root.join(".supercov/failed-evidence")
                .join(&request.run_id)
                .join("_/1.bin")
                .exists()
        );
        fs::remove_file(&prepared).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_license_check_is_skipped_unless_the_command_already_skips_it() {
        let rat = "<project><dependencies><dependency><artifactId>junit-jupiter</artifactId><version>5.10.2</version></dependency></dependencies><build><plugins><plugin><artifactId>apache-rat-plugin</artifactId></plugin></plugins></build></project>";
        for (command, added) in [
            (&["true", "-Drat.skip=true"][..], false),
            // Not Maven itself: the property goes through MAVEN_OPTS.
            (&["true"][..], true),
        ] {
            let root = temporary_root("jvm-rat");
            write(&root.join("pom.xml"), rat).unwrap();
            java_module(&root, ".", true);
            let mut diagnostics = Vec::new();
            run_direct_jvm(&jvm_request(&root, command), &mut diagnostics).unwrap_err();
            let diagnostics = String::from_utf8(diagnostics).unwrap();
            assert_eq!(
                diagnostics.contains("added -Drat.skip=true: Apache RAT"),
                added,
                "{command:?}\n{diagnostics}"
            );
            fs::remove_dir_all(&root).ok();
        }
    }

    #[test]
    fn a_server_is_prepared_only_from_java_that_parses() {
        let root = temporary_root("jvm-server");
        let workspace = root.join("copy");
        fs::create_dir_all(&workspace).unwrap();
        let command = ["npm".to_owned(), "test".to_owned()];
        assert!(
            JvmServer::prepare(&root, &workspace, "2026-01-02T00-00-00-000Z", &command)
                .unwrap()
                .is_none()
        );
        for tree in [&root, &workspace] {
            write(&tree.join("src/main/java/Bad.java"), "class {\n").unwrap();
        }
        assert!(
            JvmServer::prepare(&root, &workspace, "2026-01-02T00-00-00-000Z", &command)
                .unwrap()
                .is_none()
        );
        fs::remove_dir_all(&root).ok();
    }

    /// A server's Kotlin gets the helper its conditions call, and one in a
    /// Multiplatform module the runtime in its JVM source set.
    #[test]
    fn a_kotlin_server_gets_the_helper_its_conditions_call() {
        for source_set in ["main", "jvmMain"] {
            let root = temporary_root("kotlin-server");
            let workspace = root.join("copy");
            let file = format!("src/{source_set}/kotlin/app/Size.kt");
            for tree in [&root, &workspace] {
                write(
                    &tree.join(&file),
                    "fun size(a: Int): Int {\n    if (a > 1) return 1\n    return 2\n}\n",
                )
                .unwrap();
            }
            let prepare = || {
                let command = ["npm".to_owned(), "test".to_owned()];
                JvmServer::prepare(&root, &workspace, "2026-01-02T00-00-00-000Z", &command)
            };
            assert!(
                crate::fault::during("fs.write#jvm-run.prepare.kotlin-conditions", prepare)
                    .is_err()
            );
            assert!(prepare().unwrap().is_some());
            let beside = workspace.join(&file).with_file_name(KOTLIN_CONDITIONS_FILE);
            assert!(beside.exists());
            let runtime = workspace.join("src").join(source_set).join("java");
            assert!(
                runtime
                    .join(PACKAGE_DIRECTORY)
                    .join("Supercov.java")
                    .exists()
            );
            fs::remove_dir_all(&root).ok();
        }
    }

    #[test]
    fn a_module_on_testng_and_the_platform_registers_both_listeners_however_it_runs() {
        // A migration in progress runs both in one JVM. Left to run as
        // written, the TestNG listener was compiled but never registered, so
        // the module's TestNG tests recorded nothing.
        for exact_attribution in [false, true] {
            let root = temporary_root("jvm-testng-platform");
            write(
                &root.join("pom.xml"),
                "<project><dependencies><dependency><artifactId>testng</artifactId></dependency><dependency><artifactId>junit-jupiter</artifactId><version>5.10.2</version></dependency></dependencies></project>",
            )
            .unwrap();
            java_module(&root, ".", true);
            instrument_workspace(
                &root,
                &root.join("evidence"),
                &[],
                exact_attribution,
                None,
                None,
            )
            .expect("instrument");
            let resources = root.join("src/test/resources");
            assert!(resources.join(SERVICES_FILE).exists());
            assert!(
                resources.join(TESTNG_SERVICES_FILE).exists(),
                "exact attribution {exact_attribution}"
            );
            fs::remove_dir_all(&root).ok();
        }
    }

    /// The user's own `MAVEN_OPTS` are kept, and one that already skips the
    /// license check needs nothing more.
    #[test]
    fn the_license_check_is_skipped_once_and_after_the_user_s_own_options() {
        let command = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let wrapper = command(&["./build.sh", "test"]);
        let rat = &["rat.skip"][..];
        assert_eq!(
            rat_skip(&command(&["mvn", "test"]), None, rat),
            Some(RatSkip::Arguments(vec!["-Drat.skip=true".into()]))
        );
        assert_eq!(
            rat_skip(&command(&["mvn", "-Drat.skip=true", "test"]), None, rat),
            None
        );
        assert_eq!(
            rat_skip(&wrapper, Some("-Drat.skip=true -Xmx1g".into()), rat),
            None
        );
        assert_eq!(
            rat_skip(&wrapper, Some("-Xmx1g".into()), rat),
            Some(RatSkip::MavenOpts("-Xmx1g -Drat.skip=true".into()))
        );
        assert_eq!(
            rat_skip(&wrapper, Some(" ".into()), rat),
            Some(RatSkip::MavenOpts("-Drat.skip=true".into()))
        );
        // Only what the command does not skip already.
        assert_eq!(
            rat_skip(
                &command(&["mvn", "-Dpmd.skip", "test"]),
                None,
                &["checkstyle.skip", "pmd.skip", "cpd.skip"]
            ),
            Some(RatSkip::Arguments(vec![
                "-Dcheckstyle.skip=true".into(),
                "-Dcpd.skip=true".into()
            ]))
        );
        assert_eq!(rat_skip(&command(&["mvn", "test"]), None, &[]), None);
        // A property with a value of its own, unless the command sets it.
        assert_eq!(
            rat_skip(
                &command(&["mvn", "-Djacoco.excludes=x", "test"]),
                None,
                IDLE_JACOCO
            ),
            Some(RatSkip::Arguments(vec!["-Djacoco.output=none".into()]))
        );
    }

    /// Only a short Java build whose tests run in JVMs of their own.
    #[test]
    fn a_short_java_build_keeps_maven_to_the_first_tier() {
        use crate::jvm_instrumenter::JvmLanguage;
        let root = temporary_root("jvm-quick-build");
        let file = |name: &str, bytes: u64| {
            let path = root.join(name);
            write(&path, "").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(bytes)
                .unwrap();
        };
        file("A.java", QUICK_BUILD_BYTES / 2);
        file("ATest.java", QUICK_BUILD_BYTES / 2 - 1);
        file("BTest.java", 1);
        let files =
            |sources: &[(&str, JvmLanguage)], tests: &[&str]| crate::jvm_project::JvmFiles {
                sources: sources
                    .iter()
                    .map(|(file, language)| ((*file).to_owned(), *language))
                    .collect(),
                tests: tests
                    .iter()
                    .map(|file| ((*file).to_owned(), JvmLanguage::Java))
                    .collect(),
                ..Default::default()
            };
        let java = [("A.java", JvmLanguage::Java)];
        let short = files(&java, &["ATest.java"]);
        let command = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let maven = command(&["mvn", "test"]);
        let options = |effective: &str, files: &_, command: &[String], opts: Option<&str>| {
            quick_build_options(effective, &root, files, command, opts)
        };
        let first_tier = "-XX:TieredStopAtLevel=1";
        assert_eq!(
            options("<project/>", &short, &maven, None).as_deref(),
            Some(first_tier)
        );
        assert_eq!(
            options("<project/>", &short, &maven, Some("-Xmx1g ")),
            Some(format!("-Xmx1g {first_tier}"))
        );
        assert_eq!(
            options("<project/>", &files(&[], &[]), &maven, None).as_deref(),
            Some(first_tier)
        );
        // Tests that may run in Maven's own JVM, by the build, the command
        // or the options.
        assert_eq!(
            options("<forkCount>0</forkCount>", &short, &maven, None),
            None
        );
        let forkless = command(&["mvn", "-DforkMode=never", "test"]);
        assert_eq!(options("<project/>", &short, &forkless, None), None);
        for own in ["-DforkCount=0", "-XX:-TieredCompilation"] {
            assert_eq!(options("<project/>", &short, &maven, Some(own)), None);
        }
        // Too long, a size that cannot be read, and Kotlin.
        let long = files(&java, &["ATest.java", "BTest.java"]);
        let unread = files(&java, &["Missing.java"]);
        let kotlin = files(&[("A.java", JvmLanguage::Kotlin)], &[]);
        for files in [long, unread, kotlin] {
            assert_eq!(options("<project/>", &files, &maven, None), None);
        }
        fs::remove_dir_all(&root).ok();
    }

    // Coverage of package C: the strong pass's copy and runs, setups,
    // value probes, and the compiler errors a build prints.

    /// A source checks list is the build's: a tree with no `pom.xml` to read
    /// runs none.
    #[test]
    fn a_tree_with_no_pom_has_no_source_checks() {
        let root = temporary_root("no-pom");
        assert!(source_checks(&root).is_empty());
    }

    /// No evidence has no setup to merge, and setups that reached nothing
    /// are still one record, failed where any failed.
    #[test]
    fn setups_that_reached_nothing_are_merged_too() {
        let mut evidence = crate::owned_evidence::OwnedEvidence::default();
        merge_setups(&mut evidence);
        assert!(evidence.tests.is_empty());
        let setup = |status: &str| crate::owned_evidence::OwnedTestEvidence {
            duration_ms: None,
            name: "A".to_owned(),
            status: status.to_owned(),
            ..Default::default()
        };
        let mut evidence = crate::owned_evidence::OwnedEvidence {
            tests: vec![setup("setup:passed"), setup("setup:failed")],
            ..Default::default()
        };
        merge_setups(&mut evidence);
        assert_eq!(evidence.tests.len(), 1);
        assert_eq!(evidence.tests[0].status, "setup:failed");
        assert!(evidence.tests[0].probes.is_empty());
    }

    /// A plan with no mutant is empty: no test is listed for none.
    #[test]
    fn a_jvm_plan_of_no_mutants_is_empty() {
        assert_eq!(strong_plan_text(&[], &[], &BTreeMap::new()), "");
    }

    /// A test's value probes become comparisons on its own snapshot: only
    /// attributed tests' bits, only at value sites, and nothing for a
    /// record no test of the evidence names or one with no snapshot.
    #[test]
    fn value_probes_are_added_to_the_snapshot_of_the_test_that_saw_them() {
        use crate::owned_evidence::{OwnedEvidence, OwnedTestEvidence};
        let test = |name: &str, unattributed: bool, probes: &[(u32, u32)]| OwnedTestEvidence {
            duration_ms: None,
            name: name.to_owned(),
            status: "passed".to_owned(),
            unattributed,
            probes: probes.iter().copied().collect(),
            ..Default::default()
        };
        let manifest = crate::coverage_report::CoverageManifest {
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
        let mut run = build_frontend_run(OwnedRunInputs {
            declaration: crate::owned_evidence::jvm_declaration(),
            manifest: &manifest,
            probes: &BTreeMap::new(),
            evidence: &OwnedEvidence {
                tests: vec![test("A#t", false, &[])],
                ..Default::default()
            },
            outcomes: &[],
            run_id: "run",
            generated_at: "now",
            test_exit_code: 0,
            coverage_model: crate::owned_evidence::jvm_coverage_model(),
        });
        let record = |name: &str, snapshots: usize| {
            let mut record: crate::coverage_report::RawTestResult =
                serde_json::from_value(serde_json::json!({ "test": name })).unwrap();
            record.runtime = vec![crate::coverage_report::RuntimeSnapshot::default(); snapshots];
            record
        };
        let records = vec![record("A#t", 1), record("E#t", 0), record("Nobody", 1)];
        run.request.raw_results = records.clone();
        let sites = BTreeMap::from([(
            5_u64,
            crate::jvm_strong::ValueSite {
                site: "s5".to_owned(),
                kind: crate::jvm_mutants::ProbeKind::Compare,
            },
        )]);
        let evidence = OwnedEvidence {
            tests: vec![
                test("A#t", false, &[(5, 1), (6, 1)]),
                test("E#t", false, &[(5, 1)]),
                test("Nobody#elsewhere", true, &[(5, 2)]),
                test("A#t", true, &[(5, 4)]),
            ],
            ..Default::default()
        };
        add_values(&mut run, &evidence, &sites);
        assert_eq!(
            run.request.raw_results[0].runtime[0].comparisons,
            [crate::coverage_report::ComparisonSnapshot {
                id: "s5".to_owned(),
                outcomes: crate::jvm_strong::value_outcomes(
                    crate::jvm_mutants::ProbeKind::Compare,
                    1
                ),
            }]
        );
        assert!(run.request.raw_results[1].runtime.is_empty());
        assert!(run.request.raw_results[2].runtime[0].comparisons.is_empty());
        // Evidence of unattributed tests alone, or a run of no records,
        // adds nothing.
        let unattributed = OwnedEvidence {
            tests: vec![test("A#t", true, &[(5, 1)])],
            ..Default::default()
        };
        run.request.raw_results = records.clone();
        add_values(&mut run, &unattributed, &sites);
        assert_eq!(run.request.raw_results, records);
        run.request.raw_results.clear();
        add_values(&mut run, &evidence, &sites);
        assert!(run.request.raw_results.is_empty());
    }

    /// A strong pass's verdicts: a mutant decided in each module's JVM is
    /// one verdict -- killed (or timed out) in any, else survived once
    /// every module that runs its candidates reported, with their tests
    /// summed. One already decided, one with no partial and one a module
    /// has yet to report are left as they are; a results file that cannot
    /// be opened takes nothing.
    #[test]
    fn partial_verdicts_are_merged_into_one_per_mutant() {
        let root = temporary_root("partials");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("results.jsonl");
        let partial = |mutant: &str, module: &str, status: &str, tests: u64| {
            serde_json::json!({
                "partial": true,
                "mutant": mutant,
                "module": module,
                "row": 0,
                "status": status,
                "tests": tests,
                "durationMs": 1,
            })
        };
        let lines = [
            serde_json::json!({"id": "done", "status": "killed"}),
            partial("done", "a", "survived", 1),
            partial("killed", "a", "survived", 1),
            partial("killed", "b", "timeout", 2),
            partial("survived", "a", "survived", 2),
            partial("survived", "b", "survived", 3),
            partial("waiting", "a", "survived", 1),
        ];
        fs::write(
            &path,
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let test = |module: &str, runnable: bool| StrongTest {
            class: "a.T".into(),
            name: format!("a.T#{module}()"),
            module: module.into(),
            limit_ms: 0,
            runnable,
        };
        let tests = [test("a", true), test("b", true), test("c", false)];
        let mutant = |id: &str| StrongMutant {
            id: id.into(),
            file: "src/A.java".into(),
            index: 0,
            candidates: vec![0, 1, 2],
        };
        let mutants = [
            mutant("done"),
            mutant("none"),
            mutant("killed"),
            mutant("survived"),
            mutant("waiting"),
        ];
        let mut results = Results::new(&path);
        results.merge_partials(&[], &tests);
        assert_eq!(results.lines().len(), lines.len());
        results.merge_partials(&mutants, &tests);
        let added = results.lines()[lines.len()..].to_vec();
        assert_eq!(
            added,
            [
                serde_json::json!({"id": "killed", "status": "timeout", "tests": 2, "durationMs": 1}),
                serde_json::json!({"id": "survived", "status": "survived", "tests": 5, "durationMs": 1}),
            ]
        );
        assert!(!results.decided("none") && !results.decided("waiting"));
        let mut nowhere = Results::new(&root.join("missing/results.jsonl"));
        nowhere.verdict("m", "error", "unwritable");
        assert!(!nowhere.decided("m"));
        assert!(nowhere.lines().is_empty());
        fs::remove_dir_all(&root).ok();
    }

    /// Lines that look like a compiler's but are not whole -- a Kotlin
    /// error with no file, a position with no comma, no closing bracket or
    /// no number -- are no error; a caret with code before it is not the
    /// column, which is then the first.
    #[test]
    fn a_compiler_s_partial_lines_are_not_errors() {
        let output = "\
e: warning: no file named
e: /w/copy/src/A.kt: (4 2): no comma
e: /w/copy/src/A.kt: (4, 2 no close
e: /w/copy/src/A.kt: (x, 2): no line
e: /w/copy/src/A.kt:4 no column
e: /w/copy/src/A.kt:4:x no column
e: /w/copy/src/A.kt:4:
[ERROR] /w/copy/src/B.java:[3,4 unclosed
[ERROR] /w/copy/src/B.java:[3] no column
/w/copy/src/C.java:x: error: no line
/w/copy/src/D.java:5: error: caret after code
        int x = y;
        x^
";
        assert_eq!(
            super::strong_tests::read_errors(output, Path::new("/w/copy")),
            ["src/D.java:5:1 caret after code"]
        );
    }

    /// A path the compiler printed through a link to the copy is read as
    /// the file of the copy it leads to; one that leads elsewhere is not
    /// the copy's.
    #[cfg(unix)]
    #[test]
    fn a_compiler_error_at_a_linked_path_is_the_copy_s_file() {
        let top = temporary_root("linked-copy");
        write(&top.join("copy/src/A.java"), "class A {}\n").unwrap();
        write(&top.join("other/B.java"), "class B {}\n").unwrap();
        let workspace = std::fs::canonicalize(top.join("copy")).unwrap();
        std::os::unix::fs::symlink(&workspace, top.join("link")).unwrap();
        let output = format!(
            "[ERROR] {link}/src/A.java:[2,3] refused\n[ERROR] {other}/B.java:[1,1] not the copy's\n",
            link = top.join("link").display(),
            other = top.join("other").display()
        );
        assert_eq!(
            super::strong_tests::read_errors(&output, &workspace),
            ["src/A.java:2:3 refused"]
        );
        fs::remove_dir_all(&top).ok();
    }

    /// A strong copy: each switched file holds its switches and every other
    /// file is as written, with no probe; each module with tests gets the
    /// pass's drivers in place of the listeners -- TestNG's where it runs
    /// TestNG -- and a module with switched Kotlin gets the helper. Each
    /// file it reads or writes that fails stops it.
    #[test]
    fn a_strong_copy_holds_switches_and_the_pass_s_drivers() {
        let original =
            "package app;\npublic class Api { public int one(boolean b) { return b ? 1 : 2; } }\n";
        let switched = "package app;\npublic class Api { /* switched */ }\n";
        let make = || {
            let root = temporary_root("strong-copy");
            write(
                &root.join("build.gradle"),
                "plugins { id 'java' }\ndependencies { testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2' }\n",
            )
            .unwrap();
            java_module(&root, "ng", true);
            write(
                &root.join("ng/build.gradle"),
                "dependencies { testImplementation 'org.testng:testng:7.10.2' }\n",
            )
            .unwrap();
            java_module(&root, "kt", true);
            for file in ["Asked", "Plain"] {
                write(
                    &root.join(format!("kt/src/main/kotlin/app/{file}.kt")),
                    "package app\nfun asked(b: Boolean) = if (b) 1 else 2\n",
                )
                .unwrap();
            }
            root
        };
        let condition = format!("{}(0, 0, b)", crate::kotlin_conditions::NEGATE);
        let strong = StrongWorkspace {
            switched: BTreeMap::from([
                (
                    "kt/src/main/java/app/Api.java".to_owned(),
                    switched.to_owned(),
                ),
                ("kt/src/main/kotlin/app/Asked.kt".to_owned(), condition),
            ]),
        };
        let root = make();
        let instrumented = instrument_workspace(
            &root,
            &root.join("evidence"),
            &[],
            true,
            None,
            Some(&strong),
        )
        .expect("instrument");
        assert!(instrumented.project.probes.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("kt/src/main/java/app/Api.java")).unwrap(),
            switched
        );
        assert_eq!(
            fs::read_to_string(root.join("ng/src/main/java/app/Api.java")).unwrap(),
            original
        );
        let test = |module: &str, name: &str| {
            root.join(module)
                .join("src/test/java")
                .join(PACKAGE_DIRECTORY)
                .join(name)
                .exists()
        };
        for module in ["ng", "kt"] {
            assert!(test(module, "SupercovStrong.java"), "{module}");
            assert!(test(module, "SupercovStrongPass.java"), "{module}");
            assert_eq!(
                fs::read_to_string(
                    root.join(module)
                        .join("src/test/resources")
                        .join(SERVICES_FILE)
                )
                .unwrap(),
                format!("{STRONG_CLASS}\n")
            );
        }
        assert!(test("ng", "SupercovStrongTestNG.java"));
        assert!(!test("kt", "SupercovStrongTestNG.java"));
        assert_eq!(
            fs::read_to_string(
                root.join("ng/src/test/resources")
                    .join(TESTNG_SERVICES_FILE)
            )
            .unwrap(),
            format!("{STRONG_TESTNG_CLASS}\n")
        );
        assert!(
            root.join("kt/src/main/kotlin/app")
                .join(KOTLIN_CONDITIONS_FILE)
                .exists()
        );
        fs::remove_dir_all(&root).ok();
        for fault in [
            "fs.read_to_string#jvm-run.instrument-workspace.read-unswitched",
            "fs.write#jvm-run.instrument-workspace.strong-driver",
            "fs.write#jvm-run.instrument-workspace.strong-pass",
            "fs.write#jvm-run.instrument-workspace.strong-testng",
            "fs.write#jvm-run.instrument-workspace.kotlin-conditions",
            "fs.write#jvm-run.instrument-workspace.strong-services",
            "fs.write#jvm-run.instrument-workspace.strong-filter",
        ] {
            let root = make();
            let failed = crate::fault::during(fault, || {
                instrument_workspace(
                    &root,
                    &root.join("evidence"),
                    &[],
                    true,
                    None,
                    Some(&strong),
                )
            });
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(&root).ok();
        }
        // A strong copy of tests alone has no file to switch.
        let root = temporary_root("strong-tests-only");
        write(
            &root.join("src/test/java/app/ApiTest.java"),
            "package app;\nclass ApiTest { void t() {} }\n",
        )
        .unwrap();
        let instrumented = instrument_workspace(
            &root,
            &root.join("evidence"),
            &[],
            true,
            None,
            Some(&StrongWorkspace::default()),
        )
        .expect("instrument");
        assert!(instrumented.project.instrumented.is_empty());
        fs::remove_dir_all(&root).ok();
    }

    /// An Ant build's strong copy: the pass's drivers under the names the
    /// patched build compiles, and the discovery filter on the drivers'
    /// class path. Each that cannot be written stops it.
    #[test]
    fn an_ant_strong_copy_has_the_pass_s_drivers() {
        let root = ant_project("ant-strong");
        let evidence = root.join("evidence");
        instrument_workspace(
            &root,
            &evidence,
            &[],
            true,
            None,
            Some(&StrongWorkspace::default()),
        )
        .expect("instrument");
        let formatter = evidence.join("ant-formatter");
        let driver = |directory: &str, name: &str| {
            fs::read_to_string(formatter.join(directory).join(PACKAGE_DIRECTORY).join(name))
                .unwrap()
        };
        assert_eq!(
            driver("src", "SupercovAntFormatter.java"),
            STRONG_ANT_SOURCE
        );
        assert_eq!(
            driver("platform-src", "SupercovListener.java"),
            STRONG_LISTENER_SOURCE
        );
        assert_eq!(
            driver("testng-src", "SupercovStrongTestNG.java"),
            STRONG_TESTNG_SOURCE
        );
        assert_eq!(
            fs::read_to_string(formatter.join("classes").join(FILTER_SERVICES_FILE)).unwrap(),
            format!("{STRONG_CLASS}\n")
        );
        fs::remove_dir_all(&root).ok();
        for fault in [
            "fs.write#jvm-run.instrument-ant.strong-driver",
            "fs.write#jvm-run.instrument-ant.strong-filter",
        ] {
            let root = ant_project("ant-strong-faults");
            let failed = crate::fault::during(fault, || {
                instrument_workspace(
                    &root,
                    &root.join("evidence"),
                    &[],
                    true,
                    None,
                    Some(&StrongWorkspace::default()),
                )
            });
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(&root).ok();
        }
    }

    /// An Ant project: one product class under `src`, one test.
    fn ant_project(name: &str) -> PathBuf {
        let root = temporary_root(name);
        write(
            &root.join("build.xml"),
            r#"<project name="app" default="test">
    <target name="test">
        <javac srcdir="src" destdir="out/classes"/>
        <javac srcdir="test" destdir="out/test-classes"/>
        <junit fork="true"><batchtest><fileset dir="test" includes="**/*Test.java"/></batchtest></junit>
    </target>
</project>
"#,
        )
        .unwrap();
        write(
            &root.join("src/app/Calc.java"),
            "package app;\npublic class Calc { int one() { return 1; } }\n",
        )
        .unwrap();
        write(
            &root.join("test/app/CalcTest.java"),
            "package app;\npublic class CalcTest { void t() {} }\n",
        )
        .unwrap();
        root
    }

    /// An Ant build that fails before any test reported is said to have
    /// stopped before its tasks, whatever it exited.
    #[test]
    fn an_ant_build_that_records_nothing_says_its_tasks_must_run() {
        let root = ant_project("ant-silent");
        let error = run_direct_jvm(&jvm_request(&root, &["false"]), &mut Vec::new()).unwrap_err();
        assert!(
            error.contains("(the command exited 1). An Ant build reports through"),
            "{error}"
        );
        fs::remove_dir_all(&root).ok();
    }

    /// The product classes a strong pass switches, and a test of them.
    #[cfg(unix)]
    const STRONG_API: &str = "package app;\npublic class Api {\n  public int add(int a, int b) { return a + b; }\n  public boolean big(int a) { return a > 3; }\n}\n";
    #[cfg(unix)]
    const STRONG_OTHER: &str =
        "package app;\npublic class Other {\n  public int sub(int a, int b) { return a - b; }\n}\n";
    #[cfg(unix)]
    const API: &str = "src/main/java/app/Api.java";
    #[cfg(unix)]
    const OTHER: &str = "src/main/java/app/Other.java";

    #[cfg(unix)]
    fn strong_project(name: &str) -> PathBuf {
        let root = temporary_root(name);
        write(&root.join(API), STRONG_API).unwrap();
        write(&root.join(OTHER), STRONG_OTHER).unwrap();
        write(
            &root.join("src/test/java/app/ApiTest.java"),
            "package app;\nclass ApiTest { void t() {} }\n",
        )
        .unwrap();
        root
    }

    /// A file's mutants, as a strong pass lists them.
    #[cfg(unix)]
    fn listed_mutants(root: &Path, file: &str) -> Vec<crate::jvm_mutants::JvmMutant> {
        let index = crate::jvm_strong::index_of(root, &[file.to_owned()]);
        let source = fs::read_to_string(root.join(file)).unwrap();
        let listed = crate::jvm_strong::file_mutants(file, &source, &index)
            .unwrap()
            .mutants;
        assert!(!listed.is_empty(), "{file}");
        listed
    }

    /// A plan of one test, `ApiTest#t()`, and `mutants` as (id, file,
    /// index), each run by that test.
    #[cfg(unix)]
    fn strong_plan(mutants: &[(String, &str, usize)]) -> serde_json::Value {
        serde_json::json!({
            "tests": [{
                "name": "app.ApiTest#t()",
                "file": "src/test/java/app/ApiTest.java",
                "runnable": true,
            }],
            "mutants": mutants
                .iter()
                .map(|(id, file, index)| serde_json::json!({
                    "id": id,
                    "file": file,
                    "index": index,
                    "candidates": [{"test": 0}],
                }))
                .collect::<Vec<_>>(),
        })
    }

    /// A request for a strong pass over `root` whose plan, results and
    /// logs are in `out`.
    #[cfg(unix)]
    fn strong_request(
        root: &Path,
        out: &Path,
        command: &[&str],
        plan: &serde_json::Value,
    ) -> StrongJvmRequest {
        fs::create_dir_all(out).unwrap();
        fs::write(out.join("plan.json"), plan.to_string()).unwrap();
        StrongJvmRequest {
            root: root.to_owned(),
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            run_id: "2026-01-02T00-00-00-000Z".into(),
            started_at: "2026-01-02T00:00:00Z".into(),
            plan: out.join("plan.json"),
            results: out.join("results.jsonl"),
        }
    }

    /// `ids` as verdict lines of `status`, written to a file a command
    /// appends to the results.
    #[cfg(unix)]
    fn verdicts_file(out: &Path, ids: &[&String], status: &str) -> PathBuf {
        let path = out.join(format!("{status}.jsonl"));
        fs::create_dir_all(out).unwrap();
        fs::write(
            &path,
            ids.iter()
                .map(|id| format!("{}\n", serde_json::json!({"id": id, "status": status})))
                .collect::<String>(),
        )
        .unwrap();
        path
    }

    /// The statuses of a pass's results, by mutant.
    #[cfg(unix)]
    fn statuses(request: &StrongJvmRequest) -> BTreeMap<String, String> {
        Results::new(&request.results)
            .lines()
            .iter()
            // The pass's summary of its builds is no verdict.
            .filter(|line| line["summary"] != true)
            .map(|line| {
                (
                    line["id"].as_str().unwrap_or_default().to_owned(),
                    line["status"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    /// A strong pass runs the plan's undecided mutants in one build and
    /// keeps the verdicts its JVM wrote. A mutant whose file cannot be
    /// listed, or whose file lists another mutant at its index, is an
    /// error; a test TestNG names by its simple name is found from its
    /// file, and one with no file is in the build's root module.
    #[cfg(unix)]
    #[test]
    fn a_strong_pass_keeps_the_verdicts_its_jvm_wrote() {
        let root = strong_project("strong-verdicts");
        let out = root.with_extension("out");
        let listed = listed_mutants(&root, API);
        let id = |index: usize| crate::jvm_strong::mutant_id(API, &listed[index]);
        let (first, second) = (id(0), id(1));
        let mut plan = strong_plan(&[
            (first.clone(), API, 0),
            (second.clone(), API, 1),
            ("stale".to_owned(), API, 0),
            ("gone".to_owned(), "src/main/java/app/Gone.java", 0),
            ("decided".to_owned(), API, 2),
        ]);
        plan["mutants"][4]["decided"] = serde_json::json!("killed");
        plan["tests"] = serde_json::json!([
            {"name": "ApiTest#t()", "file": "src/test/java/app/ApiTest.java", "durationMs": 5, "runnable": true},
            {"name": "Lone#t()", "runnable": true},
            {"name": "app.ApiTest#u()", "file": "src/test/java/app/ApiTest.java", "runnable": true},
        ]);
        plan["mutants"][0]["candidates"] = serde_json::json!([{"test": 0}, {"test": 1}]);
        plan["mutants"][1]["candidates"] = serde_json::json!([{"test": 2}]);
        let killed = verdicts_file(&out, &[&first, &second], "killed");
        let command = format!("cat {} >> \"$SUPERCOV_STRONG_RESULTS\"", killed.display());
        let request = strong_request(&root, &out, &["sh", "-c", &command], &plan);
        let mut diagnostics = Vec::new();
        assert_eq!(run_strong_jvm(&request, &mut diagnostics), Ok(0));
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(
            diagnostics.contains("could not list src/main/java/app/Gone.java's mutants"),
            "{diagnostics}"
        );
        assert!(
            diagnostics.contains(
                "strong pass: switches in 1 of 2 source file(s), 2 mutant(s) in one build"
            ),
            "{diagnostics}"
        );
        assert_eq!(
            statuses(&request),
            BTreeMap::from([
                (first, "killed".to_owned()),
                (second, "killed".to_owned()),
                ("stale".to_owned(), "error".to_owned()),
                ("gone".to_owned(), "error".to_owned()),
            ])
        );
        let jvm_plan = fs::read_to_string(out.join("plan.jvm.tsv")).unwrap();
        for test in [
            "T\t0\tapp.ApiTest\tApiTest#t()\t5\t.\n",
            "T\t1\tLone\tLone#t()\t0\t.\n",
            "T\t2\tapp.ApiTest\tapp.ApiTest#u()\t0\t.\n",
        ] {
            assert!(jvm_plan.contains(test), "{test}\n{jvm_plan}");
        }
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&out).ok();
    }

    /// A build that leaves mutants without a verdict is started again for
    /// them; one that gives no verdict at all ends the pass, which says so
    /// and returns the build's exit code.
    #[cfg(unix)]
    #[test]
    fn mutants_a_build_left_run_in_the_next_and_a_build_with_no_verdict_ends_the_pass() {
        let root = strong_project("strong-left");
        let out = root.with_extension("out");
        let listed = listed_mutants(&root, API);
        let first = crate::jvm_strong::mutant_id(API, &listed[0]);
        let second = crate::jvm_strong::mutant_id(API, &listed[1]);
        let plan = strong_plan(&[(first.clone(), API, 0), (second.clone(), API, 1)]);
        let one = verdicts_file(&out, &[&first], "killed");
        let one_left = out.join("first.jsonl");
        fs::rename(one, &one_left).unwrap();
        let other = verdicts_file(&out, &[&second], "survived");
        // The first build takes the first file's verdicts, the next the other's.
        let command = format!(
            "if [ -e {0} ]; then cat {0} >> \"$SUPERCOV_STRONG_RESULTS\"; rm {0}; else cat {1} >> \"$SUPERCOV_STRONG_RESULTS\"; fi",
            one_left.display(),
            other.display()
        );
        let request = strong_request(&root, &out, &["sh", "-c", &command], &plan);
        let mut diagnostics = Vec::new();
        assert_eq!(run_strong_jvm(&request, &mut diagnostics), Ok(0));
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(!diagnostics.contains("gave no verdict"), "{diagnostics}");
        assert_eq!(
            statuses(&request),
            BTreeMap::from([
                (first.clone(), "killed".to_owned()),
                (second, "survived".to_owned())
            ])
        );
        assert!(out.join("build-1.log").exists() && !out.join("build-2.log").exists());
        let plan = strong_plan(&[(first, API, 0)]);
        // No verdict: the pass ends after one build.
        let quiet = root.with_extension("quiet");
        let request = strong_request(&root, &quiet, &["sh", "-c", "exit 3"], &plan);
        let mut diagnostics = Vec::new();
        assert_eq!(run_strong_jvm(&request, &mut diagnostics), Ok(3));
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(
            diagnostics.contains("the build (exit 3) gave no verdict for 1 mutant(s)"),
            "{diagnostics}"
        );
        assert!(!quiet.join("build-1.log").exists());
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&out).ok();
        fs::remove_dir_all(&quiet).ok();
    }

    /// Switches the compiler refuses are unviable, each once however many
    /// errors it has, and the build runs again without them; an error at
    /// code of a switched file that holds no switch, or at a file with
    /// none, is no mutant's. A build whose errors are all such stops the
    /// pass, saying where.
    #[cfg(unix)]
    #[test]
    fn switches_the_compiler_refuses_are_unviable_and_the_build_runs_without_them() {
        use crate::jvm_instrumenter::JvmLanguage;
        let root = strong_project("strong-refused");
        let out = root.with_extension("out");
        let api = listed_mutants(&root, API);
        let other = listed_mutants(&root, OTHER);
        let all = |listed: &[crate::jvm_mutants::JvmMutant]| (0..listed.len()).collect::<Vec<_>>();
        let mut mutants = Vec::new();
        for (file, listed) in [(API, &api), (OTHER, &other)] {
            for (index, mutant) in listed.iter().enumerate() {
                mutants.push((crate::jvm_strong::mutant_id(file, mutant), file, index));
            }
        }
        let plan = strong_plan(&mutants);
        // As the pass switches them: each file in its slot, by name.
        let api_switched =
            crate::jvm_schemata::switch_source(STRONG_API, JvmLanguage::Java, 0, &api, &all(&api));
        let other_switched = crate::jvm_schemata::switch_source(
            STRONG_OTHER,
            JvmLanguage::Java,
            1,
            &other,
            &all(&other),
        );
        // An error at the start of a region, and the mutant it names.
        let at = |switched: &crate::jvm_schemata::Switched, region: usize| {
            let (line, column) =
                crate::jvm_schemata::position_of(&switched.source, switched.regions[region].1.0);
            let offset = crate::jvm_schemata::offset_of(&switched.source, line, column).unwrap();
            (
                line,
                column,
                crate::jvm_schemata::mutant_at(switched, offset).unwrap(),
            )
        };
        let first_region = |switched: &crate::jvm_schemata::Switched| {
            (0..switched.regions.len())
                .min_by_key(|region| switched.regions[*region].1.0)
                .unwrap()
        };
        let last_region = |switched: &crate::jvm_schemata::Switched| {
            (0..switched.regions.len())
                .max_by_key(|region| switched.regions[*region].1.0)
                .unwrap()
        };
        let api_first = at(&api_switched, first_region(&api_switched));
        let api_last = at(&api_switched, last_region(&api_switched));
        let other_first = at(&other_switched, first_region(&other_switched));
        assert_ne!(api_first.2, api_last.2);
        let error = |file: &str, (line, column, _): (usize, usize, usize)| {
            format!("printf '[ERROR] %s/{file}:[{line},{column}] boom\\n' \"$W\"\n")
        };
        let errors = [
            error(API, api_first),
            error(OTHER, other_first),
            error(API, api_first),
            error(API, api_last),
            error(API, (1, 1, 0)),
            error("src/main/java/app/Unswitched.java", (1, 1, 0)),
        ]
        .concat();
        let script = |out: &Path, errors: &str| {
            format!(
                "W=$(pwd -P)\nprintf '%s' \"$W\" > {out}/workspace\nif [ ! -e {out}/compiled ]; then\ntouch {out}/compiled\n{errors}exit 1\nfi\n",
                out = out.display()
            )
        };
        fs::create_dir_all(&out).unwrap();
        let command = script(&out, &errors);
        let request = strong_request(&root, &out, &["sh", "-c", &command], &plan);
        let mut diagnostics = Vec::new();
        assert_eq!(run_strong_jvm(&request, &mut diagnostics), Ok(0));
        let refused = [
            crate::jvm_strong::mutant_id(API, &api[api_first.2]),
            crate::jvm_strong::mutant_id(API, &api[api_last.2]),
            crate::jvm_strong::mutant_id(OTHER, &other[other_first.2]),
        ];
        let lines = Results::new(&request.results)
            .lines()
            .into_iter()
            .filter(|line| line["summary"] != true)
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), refused.len(), "{lines:?}");
        for line in &lines {
            assert!(
                refused.iter().any(|id| line["id"].as_str() == Some(id)),
                "{line}"
            );
            assert_eq!(line["status"], "unviable");
            assert_eq!(line["reason"], "the compiler refused it: boom");
        }
        // The copy's file holds every switch but the refused ones.
        let workspace = PathBuf::from(fs::read_to_string(out.join("workspace")).unwrap());
        let kept = all(&api)
            .into_iter()
            .filter(|index| *index != api_first.2 && *index != api_last.2)
            .collect::<Vec<_>>();
        assert_eq!(
            fs::read_to_string(workspace.join(API)).unwrap(),
            crate::jvm_schemata::switch_source(STRONG_API, JvmLanguage::Java, 0, &api, &kept)
                .source
        );
        // Every error at code that holds no switch: the pass stops there.
        let unexplained = root.with_extension("unexplained");
        fs::create_dir_all(&unexplained).unwrap();
        let command = script(
            &unexplained,
            &error("src/main/java/app/Unswitched.java", (1, 1, 0)),
        );
        let request = strong_request(&root, &unexplained, &["sh", "-c", &command], &plan);
        let mut diagnostics = Vec::new();
        assert_eq!(run_strong_jvm(&request, &mut diagnostics), Ok(1));
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        assert!(
            diagnostics.contains("the strong copy did not compile, at code that holds no switch:\n  src/main/java/app/Unswitched.java:1:1: boom"),
            "{diagnostics}"
        );
        assert!(
            Results::new(&request.results)
                .lines()
                .iter()
                .all(|line| line["summary"] == true)
        );
        // The refused switches' file cannot be written again.
        let unwritable = root.with_extension("unwritable");
        fs::create_dir_all(&unwritable).unwrap();
        let command = script(&unwritable, &errors);
        let request = strong_request(&root, &unwritable, &["sh", "-c", &command], &plan);
        let failed = crate::fault::during("fs.write#jvm-run.write-switched", || {
            run_strong_jvm(&request, &mut Vec::new())
        });
        assert!(failed.is_err(), "{failed:?}");
        for out in [root.clone(), out, unexplained, unwritable] {
            fs::remove_dir_all(out).ok();
        }
    }

    /// An error at code of a switched file that holds no switch: a switch
    /// changed what the code around it means. The switches of the innermost
    /// code around it get no verdict, with the error where it is in the file
    /// as written, and the build runs again without them; a file with such
    /// an error in a third build loses its every switch. An error in a file
    /// with no switch says so beside them.
    #[cfg(unix)]
    #[test]
    fn a_pass_goes_on_without_the_switches_beside_an_error() {
        use crate::jvm_instrumenter::JvmLanguage;
        let root = strong_project("strong-beside");
        let source = "package app;\npublic class Api {\n  int a(int x) { return x + 1; } int b(int x) { return x + 2; }\n  int c(int x) { return x + 3; }\n  int d(int x) { return x + 4; }\n}\n";
        write(&root.join(API), source).unwrap();
        let out = root.with_extension("out");
        fs::create_dir_all(&out).unwrap();
        let api = listed_mutants(&root, API);
        let other = listed_mutants(&root, OTHER);
        let id = |(file, mutant): (&str, &crate::jvm_mutants::JvmMutant)| {
            crate::jvm_strong::mutant_id(file, mutant)
        };
        let mutants = [(API, &api), (OTHER, &other)]
            .into_iter()
            .flat_map(|(file, listed)| {
                listed
                    .iter()
                    .enumerate()
                    .map(move |(index, mutant)| (id((file, mutant)), file, index))
            })
            .collect::<Vec<_>>();
        // Where the name of a method is in the copy without the switches of
        // the methods before it, and in the file as written.
        let of = |method: &str| {
            let is = |mutant: &crate::jvm_mutants::JvmMutant| mutant.method.as_str() < method;
            let kept = (0..api.len()).filter(|index| !is(&api[*index]));
            let copy = crate::jvm_schemata::switch_source(
                source,
                JvmLanguage::Java,
                0,
                &api,
                &kept.collect::<Vec<_>>(),
            );
            [&copy.source, source].map(|text| {
                let at = text.find(&format!("int {method}(")).unwrap() + 4;
                crate::jvm_schemata::position_of(text, at)
            })
        };
        // The copy of the last holds the two mutants of `a`, longer than
        // they are written.
        let [(line, column), written] = of("a");
        assert_eq!((line, column), written);
        let whole = crate::jvm_schemata::switch_source(
            source,
            JvmLanguage::Java,
            0,
            &api,
            &(0..api.len()).collect::<Vec<_>>(),
        );
        let b_beside_a = crate::jvm_schemata::position_of(
            &whole.source,
            whole.source.find("int b(").unwrap() + 4,
        );
        assert_ne!(b_beside_a, of("b")[1]);
        let error = |file: &str, (line, column): (usize, usize)| {
            format!("printf '[ERROR] %s/{file}:[{line},{column}] boom\\n' \"$W\"; ")
        };
        let command = format!(
            "W=$(pwd -P)\necho run >> {out}/builds\ncase $(wc -l < {out}/builds | tr -d ' ') in\n1) {first}exit 1;;\n2) {second}exit 1;;\n3) {third}exit 1;;\nesac\n",
            out = out.display(),
            // Twice, as Maven does.
            first = [
                error(API, b_beside_a),
                error(API, b_beside_a),
                error("src/main/java/app/Unswitched.java", (7, 1)),
            ]
            .concat(),
            second = error(API, (3, 7)),
            third = error(API, of("c")[0]),
        );
        let plan = strong_plan(&mutants);
        let request = strong_request(&root, &out, &["sh", "-c", &command], &plan);
        let mut diagnostics = Vec::new();
        assert_eq!(run_strong_jvm(&request, &mut diagnostics), Ok(0));
        let refused = |line: usize, column: usize| {
            format!("the compiler refused the copy beside it: {API}:{line}:{column}: boom")
        };
        let expected = api
            .iter()
            .map(|mutant| {
                let reason = match mutant.method.as_str() {
                    "a" => refused(3, 7),
                    "b" => refused(3, 38),
                    _ => refused(4, 7),
                };
                (id((API, mutant)), ("error".to_owned(), reason))
            })
            .collect::<BTreeMap<_, _>>();
        let verdicts = Results::new(&request.results)
            .lines()
            .into_iter()
            .filter(|line| line["summary"] != true)
            .map(|line| {
                let word = |name: &str| line[name].as_str().unwrap().to_owned();
                (word("id"), (word("status"), word("reason")))
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(verdicts, expected);
        let diagnostics = String::from_utf8(diagnostics).unwrap();
        for said in [
            format!(
                "the strong copy did not compile beside 2 mutant(s), which get no verdict; the build runs again without them:\n  {API}:3:38: boom\n  src/main/java/app/Unswitched.java:7:1: boom\n"
            ),
            format!(
                "beside 4 mutant(s), which get no verdict; the build runs again without them:\n  {API}:4:7: boom\n"
            ),
            format!("gave no verdict for {} mutant(s)", other.len()),
        ] {
            assert!(diagnostics.contains(&said), "{said}\n{diagnostics}");
        }
        assert_eq!(
            fs::read_to_string(out.join("builds")).unwrap(),
            "run\n".repeat(4)
        );
        for directory in [root, out] {
            fs::remove_dir_all(directory).ok();
        }
    }

    /// A pass that switches a Kotlin condition gives its module the helper
    /// the switch calls.
    #[cfg(unix)]
    #[test]
    fn a_strong_pass_over_kotlin_gives_its_module_the_condition_helper() {
        let root = temporary_root("strong-kotlin");
        let file = "src/main/kotlin/app/Calc.kt";
        write(
            &root.join(file),
            "package app\n\nfun over(a: Int, b: Int): Boolean = a == b\n",
        )
        .unwrap();
        write(
            &root.join("src/test/kotlin/app/CalcTest.kt"),
            "package app\n\nclass CalcTest\n",
        )
        .unwrap();
        let out = root.with_extension("out");
        let listed = listed_mutants(&root, file);
        let negated = listed
            .iter()
            .position(|mutant| mutant.mutator == crate::jvm_mutants::Mutator::NegateConditionals)
            .expect("the comparison is a condition");
        let id = crate::jvm_strong::mutant_id(file, &listed[negated]);
        let killed = verdicts_file(&out, &[&id], "killed");
        let command = format!(
            "pwd -P > {out}/workspace; cat {} >> \"$SUPERCOV_STRONG_RESULTS\"",
            killed.display(),
            out = out.display()
        );
        let request = strong_request(
            &root,
            &out,
            &["sh", "-c", &command],
            &strong_plan(&[(id.clone(), file, negated)]),
        );
        assert_eq!(run_strong_jvm(&request, &mut Vec::new()), Ok(0));
        assert_eq!(
            statuses(&request),
            BTreeMap::from([(id, "killed".to_owned())])
        );
        let workspace = PathBuf::from(
            fs::read_to_string(out.join("workspace"))
                .unwrap()
                .trim_end(),
        );
        let beside = workspace.join(file).with_file_name(KOTLIN_CONDITIONS_FILE);
        assert!(beside.exists());
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&out).ok();
    }

    /// A Maven build that runs a license check has it skipped in a strong
    /// pass too: on the command where the command starts Maven, through
    /// `MAVEN_OPTS` where it does not.
    #[cfg(unix)]
    #[test]
    fn a_strong_pass_skips_the_build_s_license_check() {
        let root = strong_project("strong-rat");
        write(
            &root.join("pom.xml"),
            "<project><dependencies><dependency><artifactId>junit-jupiter</artifactId><version>5.10.2</version></dependency></dependencies><build><plugins><plugin><artifactId>apache-rat-plugin</artifactId></plugin><plugin><artifactId>jacoco-maven-plugin</artifactId></plugin></plugins></build></project>",
        )
        .unwrap();
        let out = root.with_extension("out");
        let listed = listed_mutants(&root, API);
        let id = crate::jvm_strong::mutant_id(API, &listed[0]);
        let plan = strong_plan(&[(id.clone(), API, 0)]);
        let killed = verdicts_file(&out, &[&id], "killed");
        let report = format!(
            "printf '%s\\n' \"$@\" > {out}/arguments\nprintf '%s' \"$MAVEN_OPTS\" > {out}/opts\ncat {} >> \"$SUPERCOV_STRONG_RESULTS\"\n",
            killed.display(),
            out = out.display()
        );
        write(&root.join("mvnw"), &report).unwrap();
        let request = strong_request(&root, &out, &["sh", "mvnw"], &plan);
        assert_eq!(run_strong_jvm(&request, &mut Vec::new()), Ok(0));
        // The build's JaCoCo has nothing to do either, and a build this
        // short keeps Maven to the JIT's first tier.
        assert_eq!(
            fs::read_to_string(out.join("arguments")).unwrap(),
            "-Drat.skip=true\n-Djacoco.output=none\n-Djacoco.excludes=*\n"
        );
        assert!(
            fs::read_to_string(out.join("opts"))
                .unwrap()
                .ends_with("-XX:TieredStopAtLevel=1")
        );
        // Not Maven itself: the property goes through MAVEN_OPTS.
        let again = root.with_extension("again");
        // Tests it may run in Maven's own JVM keep that JVM's JIT.
        let request = strong_request(
            &root,
            &again,
            &["sh", "-c", &report, "sh", "-DforkCount=0"],
            &plan,
        );
        assert_eq!(run_strong_jvm(&request, &mut Vec::new()), Ok(0));
        let opts = fs::read_to_string(out.join("opts")).unwrap();
        assert!(opts.contains("-Drat.skip=true"), "{opts}");
        assert!(!opts.contains("TieredStopAtLevel"), "{opts}");
        assert!(
            !fs::read_to_string(out.join("arguments"))
                .unwrap()
                .contains("-Drat.skip=true")
        );
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&out).ok();
        fs::remove_dir_all(&again).ok();
    }

    /// A plan with no undecided mutant starts no build, and a pass whose
    /// results have no directory works in the project's own.
    #[cfg(unix)]
    #[test]
    fn a_plan_with_nothing_to_run_starts_no_build() {
        let root = strong_project("strong-nothing");
        let out = root.with_extension("out");
        let request = StrongJvmRequest {
            results: PathBuf::new(),
            ..strong_request(&root, &out, &["false"], &serde_json::json!({}))
        };
        assert_eq!(run_strong_jvm(&request, &mut Vec::new()), Ok(0));
        assert!(root.join(".supercov/strong/jvm").is_dir());
        assert!(!root.join(".supercov/strong/build-0.log").exists());
        fs::remove_dir_all(&root).ok();
        fs::remove_dir_all(&out).ok();
    }

    /// A strong pass that cannot read its project or plan, take the
    /// project's lock, prepare its copy, write what the build reads or
    /// start the build fails, saying why; one interrupted ends there.
    #[cfg(unix)]
    #[test]
    fn a_strong_pass_that_cannot_prepare_or_run_its_build_fails() {
        let root = strong_project("strong-fails");
        let out = root.with_extension("out");
        let listed = listed_mutants(&root, API);
        let id = crate::jvm_strong::mutant_id(API, &listed[0]);
        let plan = strong_plan(&[(id, API, 0)]);
        let request = strong_request(&root, &out, &["true"], &plan);
        let missing = StrongJvmRequest {
            root: root.join("missing"),
            ..request.clone()
        };
        assert!(
            run_strong_jvm(&missing, &mut Vec::new()).is_err_and(|error| error.contains("missing")),
        );
        let no_plan = StrongJvmRequest {
            plan: out.join("absent.json"),
            ..request.clone()
        };
        assert!(
            run_strong_jvm(&no_plan, &mut Vec::new())
                .is_err_and(|error| error.contains("absent.json"))
        );
        fs::write(out.join("broken.json"), "{").unwrap();
        let broken = StrongJvmRequest {
            plan: out.join("broken.json"),
            ..request.clone()
        };
        assert!(
            run_strong_jvm(&broken, &mut Vec::new())
                .is_err_and(|error| error.starts_with("the plan: "))
        );
        let unlocked = StrongJvmRequest {
            run_id: "..".into(),
            ..request.clone()
        };
        assert!(run_strong_jvm(&unlocked, &mut Vec::new()).is_err());
        for fault in [
            "fs.read_dir#jvm-project.walk",
            "fs.read_dir#workspace.recover-cached-workspace@1",
            "fs.read_dir#workspace.recover-cached-workspace@2",
            "fs.create_dir_all#jvm-run.run-strong-jvm.evidence",
            "fs.write#jvm-run.instrument-workspace.strong-pass",
            "signal-install",
            "fs.write#jvm-run.run-strong-jvm.plan",
        ] {
            let failed = crate::fault::during(fault, || run_strong_jvm(&request, &mut Vec::new()));
            assert!(failed.is_err(), "{fault}: {failed:?}");
        }
        // Each build that starts has a log of its own: a pass of its own.
        let unstarted = root.with_extension("unstarted");
        let unstartable = StrongJvmRequest {
            command: vec![out.join("no-such-program").display().to_string()],
            ..strong_request(&root, &unstarted, &[], &plan)
        };
        assert!(
            run_strong_jvm(&unstartable, &mut Vec::new())
                .is_err_and(|error| error.contains("no-such-program")),
        );
        // Supervision settings that are not a time.
        let unsupervised = root.with_extension("unsupervised");
        let request = strong_request(&root, &unsupervised, &["true"], &plan);
        let timeout =
            |name: &str| (name == "SUPERCOV_COMMAND_TIMEOUT_MS").then(|| "soon".to_owned());
        assert!(
            run_strong_jvm_with(&request, &mut Vec::new(), &timeout)
                .is_err_and(|error| error.contains("SUPERCOV_COMMAND_TIMEOUT_MS")),
        );
        let stopped = root.with_extension("stopped");
        let interrupted = strong_request(
            &root,
            &stopped,
            &[
                "sh",
                "-c",
                &format!("kill -TERM {}; sleep 10", std::process::id()),
            ],
            &plan,
        );
        assert_eq!(
            run_strong_jvm(&interrupted, &mut Vec::new()),
            Err("the strong pass was interrupted by SIGTERM".to_owned())
        );
        for directory in [root, out, unstarted, unsupervised, stopped] {
            fs::remove_dir_all(directory).ok();
        }
    }
}

// --- Strong mutation ---------------------------------------------------------------

/// A strong pass over a JVM project (`docs/design/strong-mutation.md`):
/// the plan's undecided mutants switched into one copy, which the build
/// compiles once; its test JVM runs them (`SupercovStrong.java`) and writes
/// each verdict to `results`.
#[derive(Debug, Clone)]
pub struct StrongJvmRequest {
    pub root: PathBuf,
    pub command: Vec<String>,
    pub run_id: String,
    pub started_at: String,
    /// The plan `mutants test` writes (`plan.json`).
    pub plan: PathBuf,
    /// Where verdicts go, one JSON line each.
    pub results: PathBuf,
}

/// How many times the build is started at most: each start after the first
/// either drops the switches the compiler refused or runs the mutants a
/// JVM left (one that timed out or that a mutant left broken).
const STRONG_STARTS: usize = 12;

#[derive(Debug, Clone)]
struct StrongTest {
    class: String,
    name: String,
    module: String,
    limit_ms: u64,
    runnable: bool,
}

#[derive(Debug, Clone)]
struct StrongMutant {
    id: String,
    file: String,
    index: usize,
    candidates: Vec<usize>,
}

/// Runs a strong pass; returns the last build's exit code.
pub fn run_strong_jvm(
    request: &StrongJvmRequest,
    diagnostics: &mut dyn Write,
) -> Result<i32, String> {
    run_strong_jvm_with(request, diagnostics, &|name| std::env::var(name).ok())
}

/// [`run_strong_jvm`], with the supervision settings read through
/// `variable`.
fn run_strong_jvm_with(
    request: &StrongJvmRequest,
    diagnostics: &mut dyn Write,
    variable: &dyn Fn(&str) -> Option<String>,
) -> Result<i32, String> {
    let root = canonicalize_simplified(&request.root)
        .map_err(|error| format!("{}: {error}", request.root.display()))?;
    let plan_text = fs::read_to_string(&request.plan)
        .map_err(|error| format!("{}: {error}", request.plan.display()))?;
    let plan: serde_json::Value =
        serde_json::from_str(&plan_text).map_err(|error| format!("the plan: {error}"))?;
    let tests = plan["tests"]
        .as_array()
        .map(|tests| {
            tests
                .iter()
                .map(|test| {
                    let name = test["name"].as_str().unwrap_or_default().to_owned();
                    let file = test["file"].as_str().unwrap_or_default();
                    let duration = test["durationMs"].as_u64();
                    let class = class_of(&name).unwrap_or_default();
                    StrongTest {
                        // TestNG names a class by its simple name: its file
                        // says the rest.
                        class: if class.contains('.') || file.is_empty() {
                            class.to_owned()
                        } else {
                            class_of_file(&root, file, class)
                        },
                        module: if file.is_empty() {
                            ".".to_owned()
                        } else {
                            module_of(file)
                        },
                        // What the measured run took, where it said: the
                        // driver's limit is the longer of it and the test's
                        // baseline, × 3 and 10 s.
                        limit_ms: duration.unwrap_or(0),
                        runnable: test["runnable"].as_bool().unwrap_or(false),
                        name,
                    }
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut mutants = plan["mutants"]
        .as_array()
        .map(|mutants| {
            mutants
                .iter()
                .filter(|mutant| mutant["decided"].is_null())
                .map(|mutant| StrongMutant {
                    id: mutant["id"].as_str().unwrap_or_default().to_owned(),
                    file: mutant["file"].as_str().unwrap_or_default().to_owned(),
                    index: mutant["index"].as_u64().unwrap_or(0) as usize,
                    candidates: mutant["candidates"]
                        .as_array()
                        .map(|candidates| {
                            candidates
                                .iter()
                                .filter_map(|candidate| candidate["test"].as_u64())
                                .map(|test| test as usize)
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut lock = ProjectLock::acquire(&root, &request.run_id, &request.started_at)
        .map_err(|error| error.to_string())?;
    let work = request
        .results
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join(".supercov/strong"));
    let result = (|| -> Result<i32, String> {
        let mut results = Results::new(&request.results);
        // Each file the pass switches, enumerated again: its list must be
        // the one the plan addresses by index.
        let files = crate::jvm_project::discover_jvm_files(&root, &request.command)?;
        let sources = files
            .sources
            .iter()
            .map(|(file, _)| file.clone())
            .collect::<Vec<_>>();
        let index = crate::jvm_strong::index_of(&root, &sources);
        let mut enumerated =
            BTreeMap::<String, (String, Vec<crate::jvm_mutants::JvmMutant>)>::new();
        let wanted = mutants
            .iter()
            .map(|mutant| mutant.file.clone())
            .collect::<BTreeSet<_>>();
        for file in &wanted {
            let listed = fs::read_to_string(root.join(file))
                .map_err(|error| error.to_string())
                .and_then(|source| {
                    crate::jvm_strong::file_mutants(file, &source, &index)
                        .map(|listed| (source, listed.mutants))
                });
            match listed {
                Ok(listed) => {
                    enumerated.insert(file.clone(), listed);
                }
                Err(error) => {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] could not list {file}'s mutants: {error}"
                    );
                }
            }
        }
        mutants.retain(|mutant| {
            let same = enumerated.get(&mutant.file).is_some_and(|(_, listed)| {
                listed.get(mutant.index).is_some_and(|listed| {
                    crate::jvm_strong::mutant_id(&mutant.file, listed) == mutant.id
                })
            });
            if !same {
                results.verdict(
                    &mutant.id,
                    "error",
                    "its file's mutants are not the ones the plan lists: measure the run again",
                );
            }
            same
        });
        let slots = enumerated
            .keys()
            .cloned()
            .enumerate()
            .map(|(slot, file)| (file, slot))
            .collect::<BTreeMap<_, _>>();
        // Switched so far, by file: the mutants the compiler has not refused.
        let mut placed = BTreeMap::<String, Vec<usize>>::new();
        for mutant in &mutants {
            placed
                .entry(mutant.file.clone())
                .or_default()
                .push(mutant.index);
        }

        recover_cached_workspace(&root, &lock).map_err(|error| error.to_string())?;
        let workspace =
            prepare_cached_workspace(&root, &lock, &[]).map_err(|error| error.to_string())?;
        let switch = |placed: &BTreeMap<String, Vec<usize>>| {
            placed
                .iter()
                .map(|(file, indices)| {
                    // Only a listed file's mutants are placed, and only Java
                    // and Kotlin files list.
                    let (source, listed) = &enumerated[file];
                    let language = crate::jvm_strong::language_of(file)
                        .expect("a listed file is Java or Kotlin");
                    (
                        file.clone(),
                        crate::jvm_schemata::switch_source(
                            source,
                            language,
                            slots[file],
                            listed,
                            indices,
                        ),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        let mut switched = switch(&placed);
        let strong = StrongWorkspace {
            switched: switched
                .iter()
                .map(|(file, switched)| (file.clone(), switched.source.clone()))
                .collect(),
        };
        let evidence = work.join("jvm");
        // fault-site: jvm-run.run-strong-jvm.evidence
        fs::create_dir_all(&evidence).map_err(|error| error.to_string())?;
        let instrumented = instrument_workspace(
            &workspace,
            &evidence,
            &request.command,
            true,
            None,
            Some(&strong),
        )?;
        let _ = writeln!(
            diagnostics,
            "[supercov] strong pass: switches in {} of {} source file(s), {} mutant(s) in one build",
            switched.len(),
            instrumented.project.instrumented.len(),
            mutants.len()
        );
        let mut command = request.command.clone();
        let mut maven_opts = None;
        let mut properties = instrumented
            .source_checks
            .iter()
            .flat_map(|(_, properties)| properties.iter().copied())
            .collect::<Vec<_>>();
        // The build's own file with its parents, then each module's.
        let mut effective = fs::read_to_string(root.join("pom.xml"))
            .map(|pom| maven_effective(&root, &pom))
            .unwrap_or_default();
        for pom in files
            .dependency_files
            .iter()
            .filter(|file| file.ends_with("pom.xml"))
        {
            effective.push_str(&fs::read_to_string(root.join(pom)).unwrap_or_default());
        }
        if effective.contains("jacoco-maven-plugin") {
            properties.extend(IDLE_JACOCO);
        }
        let own_opts = variable("MAVEN_OPTS");
        if let Some(skip) = rat_skip(&command, own_opts.clone(), &properties) {
            match skip {
                RatSkip::Arguments(arguments) => command.extend(arguments),
                RatSkip::MavenOpts(opts) => maven_opts = Some(opts),
            }
        }
        if !effective.is_empty()
            && let Some(opts) = quick_build_options(
                &effective,
                &root,
                &files,
                &command,
                maven_opts.as_deref().or(own_opts.as_deref()),
            )
        {
            maven_opts = Some(opts);
        }
        let jvm_plan = work.join("plan.jvm.tsv");
        let claims = work.join("claims");
        // Each test's baseline, run once for the whole pass and shared by
        // its JVMs and rounds.
        let baselines = work.join("baselines.tsv");
        let _ = fs::remove_file(&baselines);
        let supervisor = crate::process_supervision::ProcessSupervisor::new()
            .map_err(|error| error.to_string())?;
        let options =
            SupervisionOptions::from_variables(variable).map_err(|error| error.to_string())?;
        let mut exit_code = 0;
        let mut remaining = mutants.clone();
        // In how many builds each file had an error beside its switches.
        let mut unsettled = BTreeMap::new();
        // Each start of the build: how many mutants it was given and how
        // long it took, for the pass's summary.
        let mut builds = Vec::new();
        for start in 0..STRONG_STARTS {
            remaining.retain(|mutant| !results.decided(&mutant.id));
            remaining.retain(|mutant| {
                placed
                    .get(&mutant.file)
                    .is_some_and(|indices| indices.contains(&mutant.index))
            });
            if remaining.is_empty() {
                break;
            }
            // fault-site: jvm-run.run-strong-jvm.plan
            write(&jvm_plan, &strong_plan_text(&tests, &remaining, &slots))?;
            let _ = fs::remove_dir_all(&claims);
            let log = work.join(format!("build-{start}.log"));
            let mut environment = crate::rust_runtime::measured_environment(
                std::env::vars_os(),
                maven_opts.clone().map(|value| ("MAVEN_OPTS", value)),
                &request.run_id,
            );
            // JVMs that share the pass: half the machine's processors, at
            // most eight, unless asked.
            if std::env::var_os("SUPERCOV_STRONG_JVMS").is_none() {
                let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
                environment.push((
                    OsString::from("SUPERCOV_STRONG_JVMS"),
                    OsString::from((processors / 2).clamp(1, 8).to_string()),
                ));
            }
            for (name, value) in [
                ("SUPERCOV_STRONG_JVM_PLAN", jvm_plan.as_os_str()),
                ("SUPERCOV_STRONG_RESULTS", request.results.as_os_str()),
                ("SUPERCOV_STRONG_CLAIMS", claims.as_os_str()),
                ("SUPERCOV_STRONG_BASELINES", baselines.as_os_str()),
            ] {
                environment.push((OsString::from(name), value.to_owned()));
            }
            let spec = CommandSpec {
                program: command[0].clone().into(),
                arguments: command[1..].iter().map(OsString::from).collect(),
                cwd: workspace.clone(),
                environment: Some(environment),
                captured_output: Some(log.clone()),
                keep_failed_output: false,
                console: None,
            };
            let before = remaining.len();
            let build_started = std::time::Instant::now();
            let outcome = supervisor
                .supervise(&spec, options, diagnostics)
                .map_err(|error| error.to_string())?;
            builds.push(serde_json::json!({
                "mutants": remaining.len(),
                "ms": build_started.elapsed().as_millis() as u64,
            }));
            exit_code = outcome.exit_code();
            if let Some(signal) = outcome.interrupted_signal {
                return Err(format!(
                    "the strong pass was interrupted by {}",
                    signal.name()
                ));
            }
            // A build prints in the encoding of its machine.
            let output = String::from_utf8_lossy(&fs::read(&log).unwrap_or_default()).into_owned();
            // Switches the compiler refused: those mutants are unviable,
            // and the build runs again without them.
            let mut refused = Vec::new();
            let mut unexplained = Vec::new();
            for error in compile_errors(&output, &workspace) {
                let mutant = switched.get(&error.file).and_then(|switched| {
                    crate::jvm_schemata::offset_of(&switched.source, error.line, error.column)
                        .and_then(|offset| crate::jvm_schemata::mutant_at(switched, offset))
                });
                match mutant {
                    // A refused switch often has several errors: its
                    // mutant is unviable once.
                    Some(index)
                        if refused.iter().any(|(f, i, _): &(String, usize, String)| {
                            *f == error.file && *i == index
                        }) => {}
                    Some(index) => refused.push((error.file, index, error.message)),
                    None if unexplained.contains(&error) => {}
                    None => unexplained.push(error),
                }
            }
            // No switch was refused, and the copy does not compile: a switch
            // changed what the code around it means to the compiler. Those
            // beside the errors are left out, and the build runs again.
            let mut again = !refused.is_empty();
            if !again && !unexplained.is_empty() {
                let (places, beside) =
                    switches_beside_errors(&unexplained, &switched, &enumerated, &mut unsettled);
                let places = places.join("\n  ");
                // Every error at code that holds no switch: nothing to drop.
                if beside.is_empty() {
                    let _ = writeln!(
                        diagnostics,
                        "[supercov] the strong copy did not compile, at code that holds no switch:\n  {places}\n(build output: {})",
                        log.display()
                    );
                    break;
                }
                let _ = writeln!(
                    diagnostics,
                    "[supercov] the strong copy did not compile beside {} mutant(s), which get no verdict; the build runs again without them:\n  {places}",
                    beside.len()
                );
                beside.into_iter().for_each(|((file, index), reason)| {
                    let mutant = &enumerated[&file].1[index];
                    let id = crate::jvm_strong::mutant_id(&file, mutant);
                    results.verdict(&id, "error", &reason);
                    placed
                        .get_mut(&file)
                        .expect("a switched file is placed")
                        .retain(|placed| *placed != index);
                });
                again = true;
            }
            for (file, index, message) in refused {
                // A refused switch is one placed in a switched file, and
                // so one of its listed mutants.
                placed
                    .get_mut(&file)
                    .expect("a switched file is placed")
                    .retain(|placed| *placed != index);
                let mutant = &enumerated[&file].1[index];
                results.verdict(
                    &crate::jvm_strong::mutant_id(&file, mutant),
                    "unviable",
                    &format!("the compiler refused it: {}", message.trim()),
                );
            }
            if again {
                switched = switch(&placed);
                write_switched(&workspace, &switched)?;
                continue;
            }
            results.merge_partials(&remaining, &tests);
            remaining.retain(|mutant| !results.decided(&mutant.id));
            if remaining.len() == before {
                let _ = writeln!(
                    diagnostics,
                    "[supercov] the build (exit {exit_code}) gave no verdict for {} mutant(s); build output: {}",
                    remaining.len(),
                    log.display()
                );
                break;
            }
        }
        // The builds this pass started, beside the JVMs' own summaries.
        let mut summaries = fs::read_to_string(&request.results).unwrap_or_default();
        summaries.push_str(&format!(
            "{}\n",
            serde_json::json!({"summary": true, "driver": "jvm-builds", "builds": builds})
        ));
        let _ = fs::write(&request.results, summaries);
        Ok(exit_code)
    })();
    let release = lock.release().map_err(|error| error.to_string());
    match (result, release) {
        (Ok(code), Ok(())) => Ok(code),
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
    }
}

/// Writes each switched file into the copy.
fn write_switched(
    workspace: &Path,
    switched: &BTreeMap<String, crate::jvm_schemata::Switched>,
) -> Result<(), String> {
    switched.iter().try_for_each(|(file, switched)| {
        // fault-site: jvm-run.write-switched
        write(&workspace.join(file), &switched.source)
    })
}

/// After this many builds with an error beside a file's switches, every
/// switch of the file goes: the one at fault is far from where the compiler
/// noticed.
const WHOLE_FILE_AFTER: usize = 2;

/// Where each compiler error at code that holds no switch is in the file as
/// written, and the switches beside them, each with the reason it gets no
/// verdict. `unsettled` counts the builds each file had such an error in.
#[allow(clippy::type_complexity)]
fn switches_beside_errors(
    errors: &[CompileError],
    switched: &BTreeMap<String, crate::jvm_schemata::Switched>,
    enumerated: &BTreeMap<String, (String, Vec<crate::jvm_mutants::JvmMutant>)>,
    unsettled: &mut BTreeMap<String, usize>,
) -> (Vec<String>, BTreeMap<(String, usize), String>) {
    let files = errors.iter().map(|error| &error.file);
    let files = files.collect::<BTreeSet<_>>();
    files
        .into_iter()
        .for_each(|file| *unsettled.entry(file.clone()).or_default() += 1);
    let mut places = Vec::new();
    let mut beside = BTreeMap::new();
    errors.iter().for_each(|error| {
        let mut at = (error.line, error.column);
        let mut near = Vec::new();
        if let Some(switched) = switched.get(&error.file) {
            let (source, mutants) = &enumerated[&error.file];
            let offset = crate::jvm_schemata::offset_of(&switched.source, at.0, at.1)
                .map_or(0, |offset| {
                    crate::jvm_schemata::written_offset(switched, mutants, offset)
                });
            at = crate::jvm_schemata::position_of(source, offset);
            let whole = unsettled[&error.file] > WHOLE_FILE_AFTER;
            near = crate::jvm_schemata::switches_beside(
                switched,
                source,
                crate::jvm_strong::language_of(&error.file)
                    .expect("a listed file is Java or Kotlin"),
                mutants,
                (!whole).then_some(offset),
            );
        }
        let place = format!("{}:{}:{}: {}", error.file, at.0, at.1, error.message);
        for index in near {
            beside
                .entry((error.file.clone(), index))
                .or_insert_with(|| format!("the compiler refused the copy beside it: {place}"));
        }
        places.push(place);
    });
    (places, beside)
}

/// The class a test file declares, for a class a framework named by its
/// simple name: in the package its source declares. An Ant tree's tests
/// are under no `java` directory (`test/app/FooTest.java` declares
/// `app.FooTest`), so the path alone does not say. A file that cannot be
/// read is placed by its path below a source root
/// (`src/test/java/com/x/FooTest.java` declares `com.x.FooTest`).
fn class_of_file(root: &Path, file: &str, simple: &str) -> String {
    // fault-site: jvm-run.class-of-file
    let package = match fs::read_to_string(root.join(file)) {
        Ok(source) => declared_package(&source).unwrap_or_default(),
        Err(_) => {
            let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            let below = ["/java/", "/kotlin/", "/groovy/", "/scala/"]
                .iter()
                .find_map(|root| stem.split_once(root).map(|(_, rest)| rest))
                .unwrap_or(stem);
            below
                .rsplit_once('/')
                .map_or(String::new(), |(package, _)| package.replace('/', "."))
        }
    };
    if package.is_empty() {
        simple.to_owned()
    } else {
        format!("{package}.{simple}")
    }
}

/// The plan as the JVM driver reads it: a line per test (`T`) and per
/// mutant (`M`), tab-separated, with tabs, newlines and backslashes escaped.
fn strong_plan_text(
    tests: &[StrongTest],
    mutants: &[StrongMutant],
    slots: &BTreeMap<String, usize>,
) -> String {
    let escape = |text: &str| {
        text.replace('\\', "\\\\")
            .replace('\t', "\\t")
            .replace('\n', "\\n")
    };
    let mut used = BTreeSet::new();
    let mut lines = Vec::new();
    for (row, mutant) in mutants.iter().enumerate() {
        let candidates = mutant
            .candidates
            .iter()
            .copied()
            .filter(|test| tests.get(*test).is_some_and(|test| test.runnable))
            .collect::<Vec<_>>();
        used.extend(candidates.iter().copied());
        let modules = candidates
            .iter()
            .map(|test| tests[*test].module.clone())
            .collect::<BTreeSet<_>>();
        lines.push(format!(
            "M\t{row}\t{}\t{}\t{}\t{}\t{}",
            escape(&mutant.id),
            slots.get(&mutant.file).copied().unwrap_or(usize::MAX),
            mutant.index,
            modules.into_iter().collect::<Vec<_>>().join(","),
            candidates
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    let mut text = used
        .into_iter()
        .map(|index| {
            let test = &tests[index];
            format!(
                "T\t{index}\t{}\t{}\t{}\t{}\n",
                escape(&test.class),
                escape(&test.name),
                test.limit_ms,
                escape(&test.module)
            )
        })
        .collect::<String>();
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// A strong pass's verdicts so far: those in `results`, which the engine
/// and the JVM driver both append to.
struct Results {
    path: PathBuf,
}

impl Results {
    fn new(path: &Path) -> Self {
        Results {
            path: path.to_owned(),
        }
    }

    fn lines(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn decided(&self, id: &str) -> bool {
        self.lines()
            .iter()
            .any(|line| line["id"].as_str() == Some(id))
    }

    fn append(&self, value: &serde_json::Value) {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(file, "{value}");
        }
    }

    fn verdict(&mut self, id: &str, status: &str, reason: &str) {
        self.append(&serde_json::json!({
            "id": id,
            "status": status,
            "tests": 0,
            "durationMs": 0,
            "reason": reason,
        }));
    }

    /// A mutant whose candidates are in several modules has a partial
    /// verdict from each module's JVM: killed (or timed out) in any is its
    /// verdict, survived in all is survived.
    fn merge_partials(&mut self, mutants: &[StrongMutant], tests: &[StrongTest]) {
        let lines = self.lines();
        for mutant in mutants {
            if lines
                .iter()
                .any(|line| line["id"].as_str() == Some(&mutant.id))
            {
                continue;
            }
            let partials = lines
                .iter()
                .filter(|line| {
                    line["partial"] == true && line["mutant"].as_str() == Some(&mutant.id)
                })
                .collect::<Vec<_>>();
            if partials.is_empty() {
                continue;
            }
            let detected = partials
                .iter()
                .find(|line| matches!(line["status"].as_str(), Some("killed" | "timeout")));
            let modules = mutant
                .candidates
                .iter()
                .filter_map(|test| tests.get(*test))
                .filter(|test| test.runnable)
                .map(|test| test.module.clone())
                .collect::<BTreeSet<_>>();
            let reported = partials
                .iter()
                .filter_map(|line| line["module"].as_str().map(str::to_owned))
                .collect::<BTreeSet<_>>();
            let verdict = match detected {
                Some(line) => (*line).clone(),
                None if reported.is_superset(&modules) => {
                    let mut line = partials[0].clone();
                    line["tests"] = serde_json::json!(
                        partials
                            .iter()
                            .map(|line| line["tests"].as_u64().unwrap_or(0))
                            .sum::<u64>()
                    );
                    line
                }
                None => continue,
            };
            let mut verdict = verdict;
            // A partial is an object: anything else has no `partial` field.
            let object = verdict
                .as_object_mut()
                .expect("a partial verdict is an object");
            object.remove("partial");
            object.remove("row");
            object.remove("module");
            object.remove("mutant");
            object.insert("id".into(), serde_json::json!(mutant.id));
            self.append(&verdict);
        }
    }
}

/// A compiler error a build printed at a file of the copy: the file relative
/// to the copy, the line and column (1-based), and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompileError {
    file: String,
    line: usize,
    column: usize,
    message: String,
}

/// A line of a build's output that may be a compiler's error at a source.
fn says_an_error(line: &str) -> bool {
    [".java:", ".kt:"].iter().any(|name| line.contains(name))
        && ["error:", "ERROR", "e: "]
            .iter()
            .any(|word| line.contains(word))
}

/// Adds to `refused` the measured files a build's `errors` are in, and gives
/// the first error in one where it is worth building again: some file goes
/// with fewer probes now, and none was refused as written, which is an error
/// of the project's own.
/// A file that lists mutants loses their value probes first.
fn refuse<'e>(
    errors: &'e [CompileError],
    project: &PreparedJvmProject,
    refused: &mut Refused,
) -> Option<&'e CompileError> {
    let whole = |file: &String| refused.get(file).is_some_and(|refusal| refusal.whole);
    if errors.iter().any(|error| whole(&error.file)) {
        return None;
    }
    let mut found = Refused::new();
    for error in errors {
        let measured = project
            .instrumented
            .iter()
            .any(|(file, _)| *file == error.file);
        if !measured {
            continue;
        }
        let lists = project
            .mutants
            .as_ref()
            .is_some_and(|mutants| mutants.contains_key(&error.file));
        found.entry(error.file.clone()).or_insert_with(|| Refusal {
            whole: !lists || refused.contains_key(&error.file),
            said: format!("line {}: {}", error.line, error.message),
        });
    }
    let first = errors.iter().find(|error| found.contains_key(&error.file));
    refused.extend(found);
    first
}

/// Names the files a run went on without, or without their value probes.
fn say_refused(refused: &Refused, diagnostics: &mut dyn Write) {
    for (file, refusal) in refused {
        let outcome = if refusal.whole {
            "the run used it as written, and it carries no obligations"
        } else {
            "the run left out its mutants' value probes, and measured the rest"
        };
        let _ = writeln!(
            diagnostics,
            "[supercov] {file} does not compile with Supercov's probes ({}): {outcome}. That is a fault in Supercov: https://github.com/supercorp-ai/supercov/issues",
            refusal.said
        );
    }
}

/// The compiler errors a build printed, at files of the copy:
///
/// | Compiler | Run by | Prints |
/// | --- | --- | --- |
/// | javac | Maven | `[ERROR] /x/A.java:[12,34] message` |
/// | javac | Gradle | `/x/A.java:12: error: message`, a caret under the column |
/// | javac | Ant | the same, each line after `[javac] ` |
/// | kotlinc | Gradle | `e: file:///x/A.kt:12:34 message` |
/// | kotlinc | Maven | `[ERROR] file:///x/A.kt:12:34 message` |
/// | kotlinc 1.x | Gradle | `e: /x/A.kt: (12, 34): message` |
/// | kotlinc 1.x | Maven | `[ERROR] /x/A.kt: (12, 34) message` |
fn compile_errors(output: &str, workspace: &Path) -> Vec<CompileError> {
    // On a terminal, a build writes `ERROR` in colour.
    let output = crate::rust_libtest_report::plain(output);
    let slashed = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let base = slashed(workspace).trim_end_matches('/').to_owned();
    let relative = |path: &str| -> Option<String> {
        let path = path.trim();
        let path = match path.strip_prefix("file://") {
            Some(rest) => PathBuf::from(crate::support_reach::url_path(rest)),
            None => PathBuf::from(crate::support_reach::drive_path(path)),
        };
        slashed(&path)
            .strip_prefix(&base)
            .and_then(|rest| rest.strip_prefix('/'))
            .map(str::to_owned)
            // A path into the copy by another way, such as a link: the part
            // below the copy, not the path as printed.
            .or_else(|| {
                let path = canonicalize_simplified(path).ok()?;
                path.strip_prefix(workspace).ok().map(slashed)
            })
    };
    let lines = output
        .lines()
        .map(|line| line.split_once("[javac] ").map_or(line, |(_, rest)| rest))
        .collect::<Vec<_>>();
    let mut errors = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let line = line.trim();
        let printed = line
            .strip_prefix("e: ")
            .or_else(|| line.strip_prefix("[ERROR] "));
        let place = [".kt", ".java"].into_iter().find_map(|extension| {
            let (path, tail) = printed
                .unwrap_or(line)
                .split_once(&format!("{extension}:"))?;
            let (line, column, message) = match printed {
                Some(_) => error_position(tail)?,
                None => {
                    let (line, message) = tail.split_once(": error:")?;
                    (line, caret_column(&lines[at + 1..]).to_string(), message)
                }
            };
            Some(CompileError {
                file: relative(&format!("{path}{extension}"))?,
                line: line.trim().parse().ok()?,
                column: column.trim().parse().ok()?,
                message: message.trim().to_owned(),
            })
        });
        errors.extend(place);
    }
    errors
}

/// The line, column and message of `[12,34] message`, ` (12, 34): message` or
/// `12:34 message`: what a compiler prints after a file's name.
fn error_position(tail: &str) -> Option<(&str, String, &str)> {
    let tail = tail.trim_start();
    let (line, column, message) = if let Some(rest) = tail.strip_prefix('[') {
        let (position, message) = rest.split_once(']')?;
        let (line, column) = position.split_once(',')?;
        (line, column, message)
    } else if let Some(rest) = tail.strip_prefix('(') {
        let (position, message) = rest.split_once(')')?;
        let (line, column) = position.split_once(',')?;
        (line, column, message)
    } else {
        let (line, rest) = tail.split_once(':')?;
        let end = rest
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(rest.len());
        (line, &rest[..end], &rest[end..])
    };
    Some((line, column.to_owned(), message.trim_start_matches(':')))
}

/// The column (1-based) of the caret javac draws under the line it printed,
/// among the lines after its message: the first, where it drew none.
fn caret_column(after: &[&str]) -> usize {
    after
        .iter()
        .take(4)
        .find(|line| line.trim() == "^")
        .map_or(1, |line| line.trim_end().chars().count())
}
