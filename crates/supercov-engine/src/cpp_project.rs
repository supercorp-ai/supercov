//! C and C++ project discovery: what Supercov measures, and what it leaves out.
//!
//! No file says which sources of a C or C++ project are its own, so names do:
//! copies of other projects lie in directories every project calls much the
//! same, and tests in others. What of the rest is part of the build is not
//! known until it was built (`crate::cpp_marks`), and a file no build of the
//! run compiled is not counted.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use memchr::memmem;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cpp_instrumenter::{CppFile, instrument};
use crate::cpp_lex::{Lexed, TokenKind};
use crate::cpp_macros::Macros;
use crate::cpp_writer::{Edit, Written, write};
use crate::fault_fs as fs;
use crate::integrity::ExplicitIntegrityInputs;
use crate::source_discovery::{ExplicitSourceRoots, beside_the_product};

/// What a compiler is given to compile.
const UNITS: [&str; 7] = ["C", "c", "c++", "cc", "cp", "cpp", "cxx"];

/// What those include.
const INCLUDED: [&str; 12] = [
    "H", "h", "h++", "hh", "hpp", "hxx", "inc", "inl", "ipp", "tcc", "tpp", "txx",
];

/// Files that pin what the project is built with.
const DEPENDENCY_FILES: [&str; 6] = [
    ".gitmodules",
    "conan.lock",
    "conanfile.py",
    "conanfile.txt",
    "vcpkg-configuration.json",
    "vcpkg.json",
];

/// Files that say how it is built, with those that end in `.cmake`, `.mk`,
/// `.am` or `.in`.
const CONFIGURATION_FILES: [&str; 12] = [
    "CMakeLists.txt",
    "CMakePresets.json",
    "CMakeUserPresets.json",
    "GNUmakefile",
    "Makefile",
    "configure",
    "configure.ac",
    "makefile",
    "meson.build",
    "meson.options",
    "meson_options.txt",
    "premake5.lua",
];

/// Directories that hold copies of other projects, without `-` and `_`.
const VENDORED: [&str; 18] = [
    "3rd",
    "3rdparty",
    "bundled",
    "catch2",
    "dependencies",
    "deps",
    "extern",
    "external",
    "externals",
    "gmock",
    "googlemock",
    "googletest",
    "gtest",
    "submodules",
    "subprojects",
    "thirdparty",
    "vendor",
    "vendored",
];

/// Test frameworks that are a file or two, which projects keep copies of.
const FRAMEWORK_FILES: [&str; 14] = [
    "acutest.h",
    "catch.hpp",
    "catch_amalgamated.cpp",
    "catch_amalgamated.hpp",
    "doctest.h",
    "greatest.h",
    "gtest-all.cc",
    "minunit.h",
    "munit.c",
    "munit.h",
    "unity.c",
    "unity.h",
    "unity_internals.h",
    "utest.h",
];

/// What a file includes that is of a test: a part of the include's path.
const FRAMEWORK_HEADERS: [&str; 19] = [
    "CppUTest/",
    "QtTest",
    "QTest",
    "acutest.h",
    "boost/test/",
    "catch.hpp",
    "catch2/",
    "catch_amalgamated.hpp",
    "cmocka.h",
    "cppunit/",
    "criterion/criterion.h",
    "doctest.h",
    "gmock/",
    "greatest.h",
    "gtest/",
    "minunit.h",
    "munit.h",
    "unity.h",
    "utest.h",
];

/// Directories of tests.
const TEST_DIRECTORIES: [&str; 11] = [
    "gtests",
    "regress",
    "selftest",
    "selftests",
    "test",
    "testing",
    "tests",
    "testsuite",
    "unit-tests",
    "unittest",
    "unittests",
];

/// What starts a thread, and so makes a probe look before it writes.
const THREADS: [&str; 11] = [
    "std::thread",
    "std::jthread",
    "std::async",
    "pthread_create",
    "thrd_create",
    "CreateThread",
    "_beginthreadex",
    "boost::thread",
    "QThread",
    "tbb::",
    "omp parallel",
];

const TEST: &str = "test file";
const THIRD_PARTY: &str = "third-party code";
const NOT_CPP: &str = "Objective-C";
const MODULE: &str = "C++ module";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CppFiles {
    /// Relative, `/`-separated paths of the files measured.
    pub sources: Vec<String>,
    /// Those of the tests, and of what only tests use.
    pub tests: Vec<String>,
    pub dependency_files: Vec<PathBuf>,
    pub configuration_files: Vec<PathBuf>,
    pub excluded: Vec<(String, &'static str)>,
    /// The directories CMake or Meson set a build up in: an empty path is the
    /// project's own directory.
    pub builds: Vec<String>,
    /// Those of other build systems, and CMake's own beside the sources.
    pub products: Vec<String>,
    /// Whether anything of the project's starts a thread.
    pub threads: bool,
}

fn ending(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ending)| ending)
}

pub(crate) fn is_unit(name: &str) -> bool {
    UNITS.contains(&ending(name))
}

fn is_source(name: &str) -> bool {
    is_source_ending(ending(name))
}

pub(crate) fn is_source_ending(ending: &str) -> bool {
    UNITS.contains(&ending) || INCLUDED.contains(&ending)
}

/// Whether what `root` holds is built from C or C++: a build system that is
/// theirs, or a makefile beside their sources.
pub(crate) fn has_a_build(root: &Path) -> bool {
    let is_file = |name: &&str| root.join(name).is_file();
    if ["CMakeLists.txt", "meson.build", "configure", "configure.ac"]
        .iter()
        .any(is_file)
    {
        return true;
    }
    let holds = |directory: PathBuf| {
        // fault-site: cpp-project.has-a-build
        let entries = fs::read_dir(directory).into_iter().flatten().flatten();
        entries
            .into_iter()
            .any(|entry| is_unit(&entry.file_name().to_string_lossy()))
    };
    crate::cpp_build::MAKEFILES.iter().any(is_file)
        && ["", "src", "source", "lib", "test", "tests"]
            .iter()
            .any(|directory| holds(root.join(directory)))
}

/// Whether a directory's name is one that copies of other projects are in.
fn is_vendored(name: &str) -> bool {
    let plain = name.to_ascii_lowercase().replace(['-', '_'], "");
    VENDORED.contains(&plain.as_str())
}

fn is_test_directory(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace('_', "-");
    TEST_DIRECTORIES.contains(&name.as_str()) || name.ends_with("-test") || name.ends_with("-tests")
}

/// Whether a file's name says that it is a test: `test_a.c`, `a_unittest.cc`,
/// `ATest.cpp`.
fn is_test_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let words = stem.to_ascii_lowercase().replace('-', "_");
    let word = |word: &str| matches!(word, "test" | "tests" | "unittest" | "unittests");
    words.split('_').next().is_some_and(word)
        || words.rsplit('_').next().is_some_and(word)
        || stem.ends_with("Test")
        || stem.ends_with("Tests")
}

/// The text of each `#include` line.
pub(crate) fn includes(source: &[u8]) -> impl Iterator<Item = &[u8]> {
    source.split(|byte| *byte == b'\n').filter_map(|line| {
        let line = line.trim_ascii_start().strip_prefix(b"#")?;
        line.trim_ascii_start().strip_prefix(b"include")
    })
}

fn includes_a_framework(source: &[u8]) -> bool {
    includes(source).any(|line| {
        FRAMEWORK_HEADERS
            .iter()
            .any(|header| memmem::find(line, header.as_bytes()).is_some())
    })
}

/// Whether a header is Objective-C's.
fn is_objective_c(source: &[u8]) -> bool {
    source.split(|byte| *byte == b'\n').any(|line| {
        [&b"@interface"[..], b"@protocol", b"@class", b"@import"]
            .iter()
            .any(|word| line.starts_with(word))
    })
}

/// Whether a file is a part of a module: nothing may be put in front of what
/// it begins with.
fn is_a_module(source: &[u8]) -> bool {
    source.split(|byte| *byte == b'\n').any(|line| {
        let line = line.trim_ascii();
        let line = line.strip_prefix(b"export ").unwrap_or(line);
        line.ends_with(b";") && (line == b"module;" || line.starts_with(b"module "))
    })
}

/// Every file of a project that somebody may have written.
#[derive(Default)]
struct Tree {
    files: Vec<(String, Option<&'static str>)>,
    builds: Vec<String>,
    products: Vec<String>,
    /// Other repositories in this one, by its `.gitmodules`.
    submodules: BTreeSet<String>,
}

impl Tree {
    fn walk(
        &mut self,
        root: &Path,
        directory: &str,
        outside: Option<&'static str>,
    ) -> Result<(), String> {
        let at = root.join(directory);
        let unreadable = |error| format!("could not read {}: {error}", at.display());
        // fault-site: cpp-project.walk.read-dir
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
            // fault-site: cpp-project.walk.file-type
            let kind = fs::file_type(&entry).map_err(unreadable)?;
            if kind.is_file() {
                self.files.push((path, outside));
                continue;
            }
            if !kind.is_dir() || name == "node_modules" {
                continue;
            }
            if matches!(name.as_str(), "CMakeFiles" | "_deps" | "Testing" | ".libs") {
                self.products.push(path);
            } else if at.join(&name).join("CMakeCache.txt").is_file()
                || crate::cpp_build::is_of_meson(&at.join(&name))
            {
                self.builds.push(path);
            } else if !name.starts_with('.') {
                let vendored = is_vendored(&name) || self.submodules.contains(&path);
                let outside = outside.or(vendored.then_some(THIRD_PARTY));
                self.walk(root, &path, outside)?;
            }
        }
        Ok(())
    }
}

/// The paths of the repositories a `.gitmodules` names.
fn submodules(root: &Path) -> BTreeSet<String> {
    // fault-site: cpp-project.submodules
    let text = fs::read(root.join(".gitmodules")).unwrap_or_default();
    let text = String::from_utf8_lossy(&text).into_owned();
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("path"))
        .filter_map(|line| line.trim_start().strip_prefix('='))
        .map(|path| path.trim().trim_matches('/').to_owned())
        .collect()
}

/// The project's files. Where somebody named the source roots (`roots`),
/// every file that is not a test's is a source until they narrow it.
pub fn discover_cpp_files(root: &Path, roots: bool) -> Result<CppFiles, String> {
    let mut tree = Tree {
        submodules: submodules(root),
        ..Tree::default()
    };
    tree.walk(root, "", None)?;
    if root.join("CMakeCache.txt").is_file() {
        tree.builds.push(String::new());
    }
    tree.files.sort();
    let mut files = CppFiles {
        builds: tree.builds,
        products: tree.products,
        ..CppFiles::default()
    };
    let mut sources = Vec::new();
    for (file, outside) in tree.files {
        let name = file.rsplit('/').next().unwrap_or(&file);
        if is_source(name) {
            sources.push((file, outside));
        } else if outside.is_none() && DEPENDENCY_FILES.contains(&name) {
            files.dependency_files.push(PathBuf::from(file));
        } else if outside.is_none()
            && (CONFIGURATION_FILES.contains(&name)
                || matches!(ending(name), "cmake" | "mk" | "am" | "in"))
        {
            files.configuration_files.push(PathBuf::from(file));
        }
    }
    let judged = crate::threads::parallel_map(&sources, |(file, outside)| {
        judge(root, file, *outside, roots)
    });
    let judged = judged.into_iter().collect::<Result<Vec<_>, _>>()?;
    for ((file, _), (reason, threads)) in sources.into_iter().zip(judged) {
        files.threads |= threads;
        match reason {
            None => files.sources.push(file),
            Some(reason) => {
                files.excluded.push((file.clone(), reason));
                if reason == TEST {
                    files.tests.push(file);
                }
            }
        }
    }
    Ok(files)
}

/// Why a file is not measured, if it is not, and whether it starts threads.
fn judge(
    root: &Path,
    file: &str,
    outside: Option<&'static str>,
    roots: bool,
) -> Result<(Option<&'static str>, bool), String> {
    let (directory, name) = file.rsplit_once('/').unwrap_or(("", file));
    // A test framework's threads are the framework's.
    if let Some(reason) = outside.filter(|_| !roots) {
        return Ok((Some(reason), false));
    }
    if FRAMEWORK_FILES.contains(&name) {
        return Ok((Some(THIRD_PARTY), false));
    }
    // fault-site: cpp-project.judge
    let source = fs::read(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
    let threads = THREADS
        .iter()
        .any(|start| memmem::find(&source, start.as_bytes()).is_some());
    let test = directory.split('/').any(is_test_directory)
        || is_test_name(name)
        || includes_a_framework(&source);
    let reason = if test {
        Some(TEST)
    } else if is_objective_c(&source) {
        Some(NOT_CPP)
    } else if is_a_module(&source) {
        Some(MODULE)
    } else {
        beside_the_product(file).filter(|_| !roots)
    };
    Ok((reason, threads))
}

/// Integrity inputs: sources and tests are hashed separately, dependency and
/// configuration files identify the environment, and the test command
/// identifies execution.
pub fn cpp_integrity_inputs(files: &CppFiles, command: &[String]) -> ExplicitIntegrityInputs {
    ExplicitIntegrityInputs {
        source_files: files.sources.iter().map(PathBuf::from).collect(),
        test_files: files.tests.iter().map(PathBuf::from).collect(),
        dependency_files: files.dependency_files.clone(),
        configuration_files: files.configuration_files.clone(),
        execution_configuration: command.join("\0").into_bytes(),
    }
}

/// Whether a header has something only C++ knows, outside the parts it hides
/// from C compilers.
fn speaks_cpp(source: &[u8]) -> bool {
    let mut seen = Vec::new();
    let mut hidden = 0;
    for line in source.split_inclusive(|byte| *byte == b'\n') {
        let trimmed = line.trim_ascii_start();
        let Some(rest) = trimmed.strip_prefix(b"#").map(<[u8]>::trim_ascii_start) else {
            if hidden == 0 {
                seen.extend_from_slice(line);
            }
            continue;
        };
        if hidden > 0 {
            if rest.starts_with(b"if") {
                hidden += 1;
            } else if rest.starts_with(b"endif") || hidden == 1 && rest.starts_with(b"el") {
                hidden -= 1;
            }
        } else if rest.starts_with(b"if")
            && !rest.starts_with(b"ifndef")
            && !rest.contains(&b'!')
            && memmem::find(rest, b"__cplusplus").is_some()
        {
            hidden = 1;
        }
    }
    let lexed = Lexed::of(&seen);
    let words = lexed.tokens.iter();
    let words = words.filter(|token| !matches!(token.kind, TokenKind::Text | TokenKind::Character));
    let words = words.map(|token| &seen[token.start..token.end]);
    let words = words.collect::<Vec<_>>();
    let named = |word: &[u8]| {
        word.first()
            .is_some_and(|byte| crate::cpp_lex::starts_a_word(*byte))
    };
    words.iter().any(|word| {
        matches!(
            *word,
            b"static_cast"
                | b"reinterpret_cast"
                | b"const_cast"
                | b"virtual"
                | b"typename"
                | b"noexcept"
                | b"constexpr"
                | b"nullptr"
        )
    }) || words.windows(2).any(|words| {
        matches!(
            words,
            [b"template", b"<"]
                | [b"public" | b"private" | b"protected", b":"]
                | [b"enum", b"class"]
        )
    }) || words.windows(3).any(|words| {
        matches!(words, [b"namespace" | b"class", _, b"{" | b":"])
            // Inline assembly also has `::`, before a string or a bracket.
            || matches!(words, [b":", b":", word] if named(word))
    })
}

/// Which of `files`, each with its text, are C++. A header is what the units
/// are; where those are both, what it says itself.
fn are_cpp(files: &[(&String, &[u8])]) -> Vec<bool> {
    let of_c = |file: &str| ending(file) == "c";
    let units = files.iter().filter(|(file, _)| is_unit(file));
    let (c, cpp): (Vec<&(&String, &[u8])>, Vec<_>) = units.partition(|(file, _)| of_c(file));
    crate::threads::parallel_map(files, |(file, source)| match ending(file) {
        "c" => false,
        "h" | "inc" | "inl" => !cpp.is_empty() && c.is_empty() || speaks_cpp(source),
        _ => true,
    })
}

/// Where each file's numbers are among the run's: as they were in the last
/// one, so that a file nobody changed is written as it was, and not compiled
/// again.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Layout {
    /// The first number of each file and how many are kept for it.
    pub(crate) files: BTreeMap<String, (u32, u32)>,
    pub(crate) size: u32,
}

/// What the array grows by: a page of any system.
const STEP: u32 = 65536;

impl Layout {
    /// Gives each of `files` a place for as many numbers as it takes.
    fn place(&mut self, files: &[(&String, u32)]) {
        let named = files.iter().map(|(file, _)| file.as_str());
        let named = named.collect::<BTreeSet<_>>();
        self.files.retain(|file, _| named.contains(file.as_str()));
        let used = self.files.values().map(|(_, kept)| u64::from(*kept));
        // Mostly holes: a new start costs one build of everything.
        if used.sum::<u64>() * 4 < u64::from(self.size) && self.size > STEP {
            *self = Self::default();
        }
        let ends = self.files.values().map(|(first, kept)| first + kept);
        let mut next = ends.max().unwrap_or_default();
        for (file, taken) in files {
            if self.files.get(*file).is_some_and(|(_, kept)| kept >= taken) {
                continue;
            }
            let kept = taken + (taken / 4).max(16);
            self.files.insert((*file).clone(), (next, kept));
            next += kept;
        }
        if next > self.size {
            // Room to grow: a larger array compiles everything again.
            self.size = (next + next / 4).div_ceil(STEP) * STEP;
        }
    }
}

/// How to write one file's copy, for the compiler wrapper that has to write
/// it again without what a compiler refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Plan {
    pub(crate) digest: String,
    pub(crate) first: u32,
    pub(crate) taken: u32,
    pub(crate) edits: Vec<Edit>,
    pub(crate) functions: Vec<((bool, String), usize, usize)>,
    /// Which runtime it begins with.
    pub(crate) runtime: String,
}

/// Where that is kept. Another version of Supercov may write other probes.
pub(crate) const DROPPED: &str = concat!("dropped-", env!("CARGO_PKG_VERSION"), ".json");

/// What compilers refused of each file, for as long as it stays as it is.
pub(crate) type Dropped = BTreeMap<String, (String, BTreeSet<u32>)>;

pub(crate) fn digest(source: &[u8]) -> String {
    format!("{:x}", Sha256::digest(source))
}

/// Everything beside a copy that lasts from one of its runs to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct State(pub(crate) PathBuf);

const RUNTIME: &str = include_str!("../runtime-assets/cpp/scv_rt.h");
const HOOK: &str = include_str!("../runtime-assets/cpp/scv_hook.h");
const WINDOWS: &str = include_str!("../runtime-assets/cpp/scv_win.h");
const SWITCHES: &str = include_str!("../runtime-assets/cpp/scv_mut.h");

fn said(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", path.display())
}

/// Writes a file that does not say so already: a build compiles again what
/// reads a file that changed.
fn keep(path: &Path, text: &[u8]) -> Result<(), String> {
    if fs::read(path).is_ok_and(|before| before == text) {
        return Ok(());
    }
    // fault-site: cpp-project.keep
    fs::create_dir_all(path.parent().unwrap_or(path))
        .and_then(|()| fs::write(path, text))
        .map_err(said(path))
}

impl State {
    /// Where the runtime called `name` is. Its name says how it differs from
    /// others, so a file that begins with another one has another text, and
    /// a makefile that knows of no headers builds it again.
    pub(crate) fn runtime(&self, name: &str) -> PathBuf {
        self.0.join("include").join(name)
    }
    pub(crate) fn original(&self, file: &str) -> PathBuf {
        self.0.join("original").join(file)
    }
    fn plan_path(&self, file: &str) -> PathBuf {
        self.0.join("plan").join(format!("{file}.json"))
    }
    pub(crate) fn evidence(&self) -> PathBuf {
        self.0.join("evidence")
    }
    /// Removes what the programs of a run with mutants wrote, once it is read:
    /// it has their whole environment.
    pub(crate) fn forget_evidence(&self, root: &Path) {
        let _ = crate::lifecycle::remove_scratch_tree_deferred(root, &self.evidence());
    }
    pub(crate) fn marks(&self) -> PathBuf {
        self.0.join("marks")
    }
    pub(crate) fn tools(&self) -> PathBuf {
        self.0.join("tools")
    }

    pub(crate) fn json<T: serde::de::DeserializeOwned + Default>(&self, name: &str) -> T {
        // fault-site: cpp-project.state-json
        fs::read(self.0.join(name))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(crate) fn keep_json(&self, name: &str, value: &impl Serialize) -> Result<(), String> {
        let bytes = serde_json::to_vec(value).expect("plain data serializes");
        keep(&self.0.join(name), &bytes)
    }

    pub(crate) fn keep_text(&self, name: &str, text: &[u8]) -> Result<(), String> {
        keep(&self.0.join(name), text)
    }

    pub(crate) fn plan(&self, file: &str) -> Option<Plan> {
        // fault-site: cpp-project.state-plan
        let bytes = fs::read(self.plan_path(file)).unwrap_or_default();
        serde_json::from_slice(&bytes).ok()
    }

    /// The copy of `source` without what is `dropped`, with the runtime in
    /// front, and how many bytes that is.
    pub(crate) fn text(
        &self,
        source: &[u8],
        plan: &Plan,
        dropped: &BTreeSet<u32>,
    ) -> (Written, usize) {
        let mut written = write(source, &plan.edits, plan.first, dropped);
        // A build may cut a file at a byte (zlib's zconf.h), so one that got
        // nothing stays as it is.
        if written.text == source {
            return (written, 0);
        }
        let mark = b"\xef\xbb\xbf";
        let body = written.text.strip_prefix(mark).unwrap_or(&written.text);
        let shift = written.text.len() - body.len();
        // It says what the letters of the file are, and only does in front.
        let begins = &written.text[..shift];
        let front = [begins, self.front(&plan.runtime).as_bytes()].concat();
        let text = [front.as_slice(), body, program(source).as_bytes()].concat();
        written.marks.iter_mut().for_each(|mark| {
            mark.start = mark.start.saturating_sub(shift);
            mark.end = mark.end.saturating_sub(shift);
        });
        written.text = text;
        (written, front.len())
    }

    /// The runtime, for a file to begin with.
    fn front(&self, runtime: &str) -> String {
        let runtime = self.runtime(runtime).join("scv_rt.h");
        let runtime = runtime.to_string_lossy().replace('\\', "/");
        format!("#ifndef __SCV_RT_H\n#include \"{runtime}\"\n#endif\n#line 1\n")
    }

    /// A test's unit, with what tells the runtime of its tests.
    fn hooked(&self, source: &[u8], cpp: bool, runtime: &str) -> Vec<u8> {
        let unity = !cpp && includes(source).any(|line| memmem::find(line, b"unity.h").is_some());
        let runs = if unity {
            "#define __SCV_UNITY\n#define UnityDefaultTestRun __scv_unity\n"
        } else {
            ""
        };
        let hook = self.runtime(runtime).join("scv_hook.h");
        let hook = hook.to_string_lossy().replace('\\', "/");
        let front = self.front(runtime);
        let front = front.replacen("#line 1\n", &format!("{runs}#line 1\n"), 1);
        let body = source.strip_prefix(b"\xef\xbb\xbf").unwrap_or(source);
        let begins = &source[..source.len() - body.len()];
        let end = format!("\n#include \"{hook}\"{}", program(source));
        [begins, front.as_bytes(), body, end.as_bytes()].concat()
    }
}

/// What a file with a `main` ends with, to tell the runtime which it is. One
/// that such a file includes may have another.
fn program(source: &[u8]) -> &'static str {
    // Most have no such word, in a comment or anywhere.
    let named = memmem::find(source, b"main").is_some();
    let lexed = named.then(|| Lexed::of(source));
    let has = lexed.is_some_and(|lexed| {
        (0..lexed.tokens.len()).any(|index| {
            let close = (lexed.text(index) == b"main").then(|| lexed.arguments(index + 1));
            let after = close.flatten().map(|close| lexed.text(close + 1));
            after.is_some_and(|after| !matches!(after, b";" | b")" | b","))
        })
    });
    if has {
        "\n#ifndef __SCV_MAIN\n#define __SCV_MAIN\n__SCV_PROGRAM(__FILE__)\n#endif\n"
    } else {
        "\n"
    }
}

#[derive(Debug)]
pub(crate) struct PreparedCppProject {
    pub(crate) files: CppFiles,
    /// What there is to cover in each measured file, by its path, and its
    /// first number.
    pub(crate) planned: Vec<(String, u32, CppFile)>,
    pub(crate) digests: BTreeMap<String, String>,
    /// Every file of the copy that is not as the project has it.
    pub(crate) rewritten: Vec<String>,
}

/// What there was to cover in a file, and in which: its text, its language,
/// the project's macros, and the Supercov that read it.
#[derive(Serialize, Deserialize)]
struct Known {
    of: String,
    file: CppFile,
}

/// Tells this build of Supercov from others, which may plan otherwise.
fn this_build() -> String {
    // fault-site: cpp-project.this-build
    let program = std::env::current_exe().and_then(fs::metadata);
    let program = program.map(|program| (program.len(), program.modified().ok()));
    format!("{} {:?}", env!("CARGO_PKG_VERSION"), program.ok())
}

/// The files called `names` below `root`, each with its text and what there is
/// to cover and to mutate in it. What is `known` of one that is as it was is
/// not worked out again; the mutants never are kept.
pub(crate) fn read_and_plan(
    root: &Path,
    names: &[String],
    mutates: bool,
    known: Option<&State>,
) -> Result<Planned, String> {
    read_all(root, names).map(|sources| plan_all(names, sources, mutates, known))
}

/// Each source's text, and what there is in it.
pub(crate) type Planned = Vec<(Vec<u8>, CppFile)>;

fn read_all(root: &Path, names: &[String]) -> Result<Vec<Vec<u8>>, String> {
    let read = |file: &String| {
        // fault-site: cpp-project.prepare.read
        fs::read(root.join(file)).map_err(|error| format!("{file}: {error}"))
    };
    let sources = crate::threads::parallel_map(names, read);
    sources.into_iter().collect()
}

fn plan_all(
    names: &[String],
    sources: Vec<Vec<u8>>,
    mutates: bool,
    known: Option<&State>,
) -> Planned {
    let mut macros = Macros::default();
    sources.iter().for_each(|source| macros.collect(source));
    let known = known.filter(|_| !mutates);
    let known = known.map(|state| (state, this_build(), macros.digest()));
    let macros = std::sync::LazyLock::new(move || {
        macros.classify();
        macros
    });
    let texts = names.iter().zip(sources.iter().map(Vec::as_slice));
    let texts = texts.collect::<Vec<_>>();
    let cpp = are_cpp(&texts);
    let items = texts.iter().zip(&cpp).collect::<Vec<_>>();
    // A few files may be most of the project's.
    let planned = crate::threads::parallel_deep(&items, |((file, source), cpp)| {
        let plan = || instrument(file, source, **cpp, &macros, mutates);
        let Some((state, build, macros)) = &known else {
            return plan();
        };
        let of = format!("{build} {macros:x?} {cpp} {}", digest(source));
        state.known(file, of, plan)
    });
    sources.into_iter().zip(planned).collect()
}

/// `workspace`'s sources, those of `files`, each read and given its probes,
/// and its switches where it `mutates`; the state of the copy is in `state`.
/// `ahead` is [`read_and_plan`] of the project the copy is of, and holds
/// where the sources are the same.
pub(crate) fn prepare_cpp_project(
    workspace: &Path,
    state: &State,
    mut files: CppFiles,
    roots: Option<&ExplicitSourceRoots>,
    mutates: bool,
    ahead: Option<Planned>,
) -> Result<PreparedCppProject, String> {
    if let Some(roots) = roots {
        roots.narrow(&mut files.sources, &mut files.excluded, String::as_str);
        roots.refuse_if_empty(files.sources.len(), "C or C++")?;
    }
    if files.sources.is_empty() {
        return Err(
            "no C or C++ source files were found to measure; Supercov leaves out tests, examples, documentation, benchmarks and copies of other projects. Name the directories that hold your own code in SUPERCOV_SOURCE_ROOTS"
                .into(),
        );
    }
    let sources = read_all(workspace, &files.sources)?;
    let ahead = ahead.filter(|ahead| ahead.iter().map(|(source, _)| source).eq(&sources));
    let planned = match ahead {
        Some(planned) => planned,
        None => plan_all(&files.sources, sources, mutates, Some(state)),
    };
    let (sources, mut planned): (Vec<_>, Vec<_>) = planned.into_iter().unzip();
    let mut layout = state.json::<Layout>("layout.json");
    let taken = planned.iter().map(|file| file.taken);
    layout.place(&files.sources.iter().zip(taken).collect::<Vec<_>>());
    let (threads, kind) = match files.threads {
        true => ("#define __SCV_THREADS\n", "-threads"),
        false => ("", ""),
    };
    let (switches, mutants) = match mutates {
        true => ("#define __SCV_MUTANTS\n", "-mutants"),
        false => ("", ""),
    };
    let runtime = format!("{}{kind}{mutants}", layout.size);
    let before = state.json::<Dropped>(DROPPED);
    // The numbers of a copy that has mutants are others.
    let digests = crate::threads::parallel_map(&sources, |source| digest(source) + mutants);
    let digests = files.sources.iter().cloned().zip(digests);
    let digests = digests.collect::<BTreeMap<_, _>>();
    let dropped = before.into_iter();
    let dropped = dropped.filter(|(file, (digest, _))| digests.get(file) == Some(digest));
    let dropped = dropped.collect::<Dropped>();
    let none = BTreeSet::new();
    // Only the compiler wrapper needs the edits and function ranges after
    // rewriting. Move them into its plan before writing files in parallel.
    let items = files.sources.iter().zip(&sources).zip(&mut planned);
    let items = items.map(|((file, source), planned)| {
        let plan = Plan {
            digest: digests[file].clone(),
            first: layout.files[file].0,
            taken: planned.taken,
            edits: std::mem::take(&mut planned.edits),
            functions: std::mem::take(&mut planned.functions),
            runtime: runtime.clone(),
        };
        (file, source.as_slice(), plan)
    });
    let items = items.collect::<Vec<_>>();
    let written = crate::threads::parallel_deep(&items, |(file, source, plan)| {
        let dropped = dropped.get(*file).map_or(&none, |(_, dropped)| dropped);
        let (written, _) = state.text(source, plan, dropped);
        let kept = state.keep_plan(file, plan);
        kept.and_then(|()| keep(&state.original(file), source))?;
        if written.text == *source {
            return Ok(None);
        }
        replace(&workspace.join(file), &written.text).map(|()| Some((*file).clone()))
    });
    drop(items);
    let written = written.into_iter().collect::<Result<Vec<_>, _>>()?;
    let hooks = crate::threads::parallel_map(&files.tests, |file| {
        let name = file.rsplit('/').next().unwrap_or(file);
        if !is_unit(name) {
            return Ok(None);
        }
        // fault-site: cpp-project.prepare.read-test
        let source = fs::read(workspace.join(file)).map_err(|error| format!("{file}: {error}"))?;
        // Modules begin with what they begin with.
        if is_a_module(&source) {
            return Ok(None);
        }
        let hooked = state.hooked(&source, ending(name) != "c", &runtime);
        replace(&workspace.join(file), &hooked).map(|()| Some(file.clone()))
    });
    let hooks = hooks.into_iter().collect::<Result<Vec<_>, String>>()?;
    let rewritten = written.into_iter().chain(hooks).flatten().collect();
    let size = format!("#define __SCV_N {}\n{threads}{switches}", layout.size);
    let mut headers = [
        ("scv_size.h", size.as_str()),
        ("scv_rt.h", RUNTIME),
        ("scv_win.h", WINDOWS),
        ("scv_hook.h", HOOK),
        ("scv_mut.h", SWITCHES),
    ]
    .into_iter();
    headers
        .try_for_each(|(name, text)| keep(&state.runtime(&runtime).join(name), text.as_bytes()))
        .and_then(|()| state.keep_json("layout.json", &layout))
        .and_then(|()| state.keep_json(DROPPED, &dropped))?;
    let planned = files.sources.iter().zip(planned);
    let planned = planned.map(|(file, planned)| (file.clone(), layout.files[file].0, planned));
    Ok(PreparedCppProject {
        planned: planned.collect(),
        files,
        digests,
        rewritten,
    })
}

impl State {
    /// What there is to cover in `file`: as it was kept, if that was `of` the
    /// same, or by `plan`.
    fn known(&self, file: &str, of: String, plan: impl FnOnce() -> CppFile) -> CppFile {
        let path = self.0.join("known").join(format!("{file}.json"));
        // fault-site: cpp-project.known
        let before = fs::read(&path).ok();
        let before = before.and_then(|bytes| serde_json::from_slice::<Known>(&bytes).ok());
        if let Some(before) = before.filter(|before| before.of == of) {
            return before.file;
        }
        let known = Known { of, file: plan() };
        let bytes = serde_json::to_vec(&known).expect("plain data serializes");
        // What cannot be kept is worked out again.
        let _ = keep(&path, &bytes);
        known.file
    }

    fn keep_plan(&self, file: &str, plan: &Plan) -> Result<(), String> {
        let bytes = serde_json::to_vec(plan).expect("plain data serializes");
        keep(&self.plan_path(file), &bytes)
    }
}

/// Writes `text` where `path` is, as a file of its own: the one there may be
/// the project's, under a second name.
pub(crate) fn replace(path: &Path, text: &[u8]) -> Result<(), String> {
    let mode = fs::metadata(path).map(|metadata| metadata.permissions());
    // fault-site: cpp-project.replace
    fs::remove_file(path)
        .and_then(|()| fs::write(path, text))
        .map_err(said(path))?;
    let _ = mode.and_then(|mode| fs::set_permissions(path, mode));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_a_main_only_where_it_defines_one() {
        let has = |source: &str| program(source.as_bytes()).contains("__SCV_PROGRAM");
        assert!(has("int main() { return 0; }"));
        assert!(has("int\nmain (argc, argv)\nint argc; char **argv; {}"));
        assert!(has("auto main(int n, char **v) -> int { return n; }"));
        assert!(!has("// Takes what main() does.\nint f();"));
        assert!(!has("int main(int, char **);"));
        assert!(!has("int f() { return g(main(1, 0), 2) + main; }"));
        assert!(!has("int domain() { return 0; }"));
    }

    /// A directory of a test's own, with `files` in it.
    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let name = format!("supercov-cpp-project-{name}-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        for (file, text) in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn a_project_s_files_are_told_apart() {
        let root = project(
            "files",
            &[
                (
                    ".gitmodules",
                    "[submodule \"x\"]\n\tpath = lib/other/\n\turl = a\npaths\n",
                ),
                (".hidden/a.c", ""),
                ("CMakeCache.txt", ""),
                ("CMakeFiles/a.c", ""),
                ("CMakeLists.txt", ""),
                ("a.cmake", ""),
                ("build/CMakeCache.txt", ""),
                ("conanfile.txt", ""),
                ("deps/conanfile.txt", ""),
                ("deps/CMakeLists.txt", ""),
                ("deps/z.c", "pthread_create();"),
                ("examples/e.c", ""),
                ("lib/other/o.c", ""),
                ("node_modules/n.c", ""),
                ("notes.md", ""),
                ("src/ATest.cpp", ""),
                ("src/ATests.cpp", ""),
                ("src/a.c", "pthread_create();"),
                ("src/a_test.c", ""),
                ("src/framework.c", "#include <gtest/gtest.h>\n"),
                ("src/m.cc", "export module m;\n"),
                ("src/m2.cc", " module;\nint a;"),
                ("src/none.cc", "module_of(1);\nint module\n"),
                ("src/objective.h", "@interface A\n"),
                ("src/test-a.c", ""),
                ("src/unity.h", ""),
                ("unit-test/u.c", ""),
                ("my_tests/u.c", ""),
                ("tests/t.c", ""),
            ],
        );
        let of = |roots| {
            let files = discover_cpp_files(&root, roots).unwrap();
            let excluded = files.excluded.iter();
            let excluded = excluded.map(|(file, reason)| format!("{file}: {reason}"));
            (files.sources.join(" "), excluded.collect::<Vec<_>>(), files)
        };
        let (sources, excluded, files) = of(false);
        assert_eq!(sources, "src/a.c src/none.cc");
        assert_eq!(
            excluded,
            [
                "deps/z.c: third-party code",
                "examples/e.c: example",
                "lib/other/o.c: third-party code",
                "my_tests/u.c: test file",
                "src/ATest.cpp: test file",
                "src/ATests.cpp: test file",
                "src/a_test.c: test file",
                "src/framework.c: test file",
                "src/m.cc: C++ module",
                "src/m2.cc: C++ module",
                "src/objective.h: Objective-C",
                "src/test-a.c: test file",
                "src/unity.h: third-party code",
                "tests/t.c: test file",
                "unit-test/u.c: test file",
            ]
        );
        assert_eq!(files.builds, ["build", ""]);
        assert_eq!(files.products, ["CMakeFiles"]);
        assert_eq!(
            files.dependency_files,
            [".gitmodules", "conanfile.txt"].map(PathBuf::from)
        );
        assert_eq!(
            files.configuration_files,
            ["CMakeLists.txt", "a.cmake"].map(PathBuf::from)
        );
        assert!(files.threads);
        // Named roots leave out no more than tests and what is not C or C++.
        assert_eq!(
            of(true).0,
            "deps/z.c examples/e.c lib/other/o.c src/a.c src/none.cc"
        );
        std::fs::remove_dir_all(root).unwrap();

        for (files, builds) in [
            (&["Makefile", "src/a.c"][..], true),
            (&["Makefile", "a.py"], false),
            (&["a.c"], false),
            (&["configure"], true),
            (&[], false),
        ] {
            let files = files.iter().map(|file| (*file, "")).collect::<Vec<_>>();
            let root = project("built", &files);
            assert_eq!(has_a_build(&root), builds, "{files:?}");
            assert!(discover_cpp_files(&root, false).unwrap().tests.is_empty());
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_header_says_whether_it_is_of_cpp() {
        for (source, cpp) in [
            ("int a;\n", false),
            (
                "#ifdef __cplusplus\nextern \"C\" {\n#if X\nclass A {\n#endif\n#endif\nint a;",
                false,
            ),
            (
                "#ifdef __cplusplus\nclass A {\n#else\nint a;\n#endif",
                false,
            ),
            (
                "#ifdef __cplusplus\n#if A\n#else\n#endif\n#define A\n#endif\nclass A {};",
                true,
            ),
            (
                "#ifndef __cplusplus\nint a;\n#else\nclass A {};\n#endif",
                true,
            ),
            ("#if !defined(__cplusplus)\nclass A {};\n#endif", true),
            ("#if A\nclass A {};\n#endif", true),
            (
                "int class; // virtual\nconst char *a = \"virtual\", b = 'v';",
                false,
            ),
            ("virtual int a();", true),
            ("template <int> int a;", true),
            ("enum class A { b };", true),
            ("namespace a { }", true),
            ("std::string a;", true),
            ("asm(\"a\" ::\"b\");", false),
        ] {
            assert_eq!(speaks_cpp(source.as_bytes()), cpp, "{source}");
        }
        let of = |files: &[(&str, &str)]| {
            let named = files.iter().map(|(file, text)| ((*file).to_owned(), *text));
            let named = named.collect::<Vec<_>>();
            let files = named.iter().map(|(file, text)| (file, text.as_bytes()));
            are_cpp(&files.collect::<Vec<_>>())
        };
        assert_eq!(of(&[("a.h", ""), ("a.cc", "")]), [true, true]);
        assert_eq!(of(&[("a.h", ""), ("a.c", "")]), [false, false]);
        assert_eq!(
            of(&[("a.h", ""), ("a.c", ""), ("b.cc", "")]),
            [false, false, true]
        );
        assert_eq!(of(&[("a.h", "std::a b;"), ("b.hpp", "")]), [true, true]);
    }

    #[test]
    fn numbers_are_kept_until_most_are_nobody_s() {
        let names = ["a", "b"].map(str::to_owned);
        let mut layout = Layout::default();
        layout.place(&[]);
        assert_eq!(layout, Layout::default());
        layout.place(&[(&names[0], 100_000), (&names[1], 10)]);
        assert_eq!(layout.files["b"], (125_000, 26));
        let size = layout.size;
        layout.place(&[(&names[0], 100_000), (&names[1], 20)]);
        assert_eq!((layout.files["b"], layout.size), ((125_000, 26), size));
        layout.place(&[(&names[1], 20)]);
        assert_eq!((layout.files["b"], layout.size), ((0, 36), STEP));
        layout.place(&[(&names[1], 20)]);
        assert_eq!(layout.files["b"], (0, 36));
    }

    /// What cannot be written says which file it was.
    #[test]
    fn a_project_is_prepared_or_says_what_it_could_not_write() {
        let root = project(
            "prepared",
            &[
                ("src/a.c", "int a(int b) { return b; }\n"),
                ("src/nothing.h", "int a(int b);\n"),
                ("tests/m_test.cc", "export module m;\n"),
                (
                    "tests/t.c",
                    "#include \"unity.h\"\nint main(void) { return 0; }\n",
                ),
                ("tests/t.h", "int t;\n"),
            ],
        );
        // A file no report could name is left as it is.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"\xff.c");
            std::fs::write(root.join(name), "int b;\n").unwrap();
        }
        let prepared = |blocked: &[(&str, bool)]| {
            let copy = project("copied", &[]);
            let state = State(copy.join("state"));
            let work = copy.join("work");
            for file in [
                "src/a.c",
                "src/nothing.h",
                "tests/m_test.cc",
                "tests/t.c",
                "tests/t.h",
            ] {
                let to = work.join(file);
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                std::fs::copy(root.join(file), to).unwrap();
            }
            for (path, directory) in blocked {
                let path = copy.join(path);
                if path.is_file() {
                    std::fs::remove_file(&path).unwrap();
                }
                std::fs::create_dir_all(if *directory {
                    &path
                } else {
                    path.parent().unwrap()
                })
                .unwrap();
                if !directory {
                    std::fs::write(path, "").unwrap();
                }
            }
            let files = discover_cpp_files(&root, false).unwrap();
            let done = prepare_cpp_project(&work, &state, files, None, false, None);
            let plans = [
                state.plan("src/a.c").is_some(),
                state.plan("none").is_some(),
            ];
            let hooked = std::fs::read_to_string(work.join("tests/t.c")).unwrap_or_default();
            std::fs::remove_dir_all(copy).unwrap();
            (done.map(|done| done.rewritten.join(" ")), plans, hooked)
        };
        let (rewritten, plans, hooked) = prepared(&[]);
        assert_eq!(rewritten.as_deref(), Ok("src/a.c tests/t.c"));
        assert_eq!(plans, [true, false]);
        assert!(hooked.contains("__scv_unity") && hooked.contains("__SCV_PROGRAM"));
        for (path, directory, named) in [
            ("state/plan", false, "a.c.json"),
            ("state/original/src/a.c", true, "a.c"),
            ("state/include", false, "scv_size.h"),
            ("state/layout.json", true, "layout.json"),
            (
                concat!("state/dropped-", env!("CARGO_PKG_VERSION"), ".json"),
                true,
                "dropped-",
            ),
            ("work/src/a.c", true, "a.c"),
            ("work/tests/t.c", true, "t.c"),
        ] {
            let said = prepared(&[(path, directory)]).0.unwrap_err();
            assert!(said.contains(named), "{path}: {said}");
        }
        let at = root.join("none");
        assert!(replace(&at, b"").unwrap_err().contains("none"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn what_was_planned_of_the_project_holds_for_a_copy_with_the_same_sources() {
        let root = project("ahead", &[("a.c", "int f(int a) { return a; }\n")]);
        let names = ["a.c".to_owned()];
        let mut ahead = read_and_plan(&root, &names, false, None).unwrap();
        ahead[0].1.taken += 7;
        let taken = ahead[0].1.taken;
        let of_a_copy = |source: &str, ahead: &Planned| {
            let copy = project("ahead-copy", &[("work/a.c", source)]);
            let files = discover_cpp_files(&root, false).unwrap();
            let (work, state) = (copy.join("work"), State(copy.join("state")));
            let ahead = Some(ahead.clone());
            let prepared = prepare_cpp_project(&work, &state, files, None, false, ahead);
            std::fs::remove_dir_all(copy).unwrap();
            prepared.unwrap().planned[0].2.taken
        };
        assert_eq!(of_a_copy("int f(int a) { return a; }\n", &ahead), taken);
        assert_eq!(of_a_copy("int f(int b) { return b; }\n", &ahead), taken - 7);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// What is kept of a file is used for as long as nothing it was worked out
    /// of is another.
    #[test]
    fn a_file_is_planned_again_where_anything_of_it_is_another() {
        let root = project(
            "known",
            &[
                (
                    "a.c",
                    "int f(int a) { if (a && OK(a)) return 1; return 0; }\n",
                ),
                ("b.h", "#define OK(x) (x)\n#define NO 1\n"),
            ],
        );
        let state = State(root.join("state"));
        let names = ["a.c", "b.h"].map(str::to_owned);
        let place = root.join("state/known/a.c.json");
        let planned = |mutates| {
            let planned = read_and_plan(&root, &names, mutates, Some(&state)).unwrap();
            assert_eq!(
                planned,
                read_and_plan(&root, &names, mutates, None).unwrap()
            );
            planned
        };
        let kept = || serde_json::from_slice::<Known>(&std::fs::read(&place).unwrap()).unwrap();
        // The mutants are never kept, so nothing is where they are asked for.
        assert!(!planned(true)[0].1.mutants.is_empty());
        assert!(!place.exists());
        planned(false);
        let first = kept().of;
        // It is what is read the next time.
        let mut other = kept();
        other.file.taken += 7;
        std::fs::write(&place, serde_json::to_vec(&other).unwrap()).unwrap();
        let known = read_and_plan(&root, &names, false, Some(&state)).unwrap();
        assert_eq!(known[0].1, other.file);
        let mut seen = BTreeSet::from([first]);
        for (name, text) in [
            ("a.c", "int f(int a) { return OK(a); }\n"),
            ("b.h", "#define OK(x) if (x)\n#define NO 1\n"),
            ("b.h", "#define OK if (x)\n#define NO 1\n"),
            ("b.h", "#define OK() if (x)\n#define NO 1\n"),
        ] {
            std::fs::write(root.join(name), text).unwrap();
            planned(false);
            assert!(seen.insert(kept().of), "{name}: {text}");
        }
        // One that cannot be read is nothing that is known.
        std::fs::write(&place, "{").unwrap();
        planned(false);
        assert!(seen.contains(&kept().of));
        // Nor has it to be kept.
        std::fs::remove_file(&place).unwrap();
        std::fs::create_dir(&place).unwrap();
        planned(false);
        std::fs::remove_dir_all(root).unwrap();
    }
}
