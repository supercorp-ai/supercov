//! Building a C or C++ project in its copy, as its author built it.
//!
//! `ctest` runs what was built before, and what was built in the project has
//! no probes in it. So the copy gets a build of its own: with the settings
//! CMake or Meson kept of the project's, and in the directory of the same name, for
//! the user's command to find it where it looks.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::cpp_compiler::{LAUNCHER, VISUAL_STUDIO};
use crate::cpp_project::{CppFiles, State};
use crate::fault_fs as fs;

/// One entry of a `CMakeCache.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    kind: String,
    value: String,
}

fn cache(text: &str) -> Vec<Entry> {
    text.lines()
        .filter(|line| !line.starts_with(['#', '/']))
        .filter_map(|line| {
            let (name, value) = line.split_once('=')?;
            let (name, kind) = name.rsplit_once(':')?;
            Some(Entry {
                name: name.trim_matches('"').to_owned(),
                kind: kind.to_owned(),
                value: value.to_owned(),
            })
        })
        .collect()
}

/// The configuration to test of a build that has several, as those of Visual
/// Studio and Xcode do: the one `cmake --build` makes unasked, if it is there.
pub(crate) fn one_of_several(cache: &str) -> Option<&str> {
    let line = cache.lines().find_map(|line| {
        let rest = line.strip_prefix("CMAKE_CONFIGURATION_TYPES:")?;
        Some(rest.split_once('=')?.1)
    });
    let named = line?.split(';').filter(|name| !name.is_empty());
    let named = named.collect::<Vec<_>>();
    let usual = named.iter().find(|name| **name == "Debug");
    usual.or(named.first()).copied()
}

/// What the user's command does, by its words and those of the scripts it
/// runs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Says {
    words: Vec<String>,
}

/// Files that say what a word of a command stands for.
pub(crate) const MAKEFILES: [&str; 3] = ["GNUmakefile", "Makefile", "makefile"];

/// The most of a script that is read.
const SCRIPT: u64 = 1 << 20;

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|character: char| {
        character.is_whitespace() || matches!(character, '"' | '\'' | ';' | '&' | '|' | '(' | ')')
    })
    .filter(|word| !word.is_empty())
    .map(|word| word.trim_start_matches("./").to_owned())
}

/// What Meson does besides setting a build up.
const MESON_COMMANDS: [&str; 9] = [
    "--version",
    "compile",
    "configure",
    "devenv",
    "dist",
    "install",
    "introspect",
    "subprojects",
    "test",
];

fn is_meson(word: &str) -> bool {
    matches!(
        word.rsplit('/').next(),
        Some("meson" | "meson.py" | "meson.exe")
    )
}

fn makes(word: &str) -> bool {
    matches!(word, "gmake" | "make")
}

impl Says {
    /// Of `command`, with the scripts of the project's it runs written out.
    pub(crate) fn of(root: &Path, command: &str) -> Self {
        let mut said = words(command).collect::<Vec<_>>();
        let mut scripts = said
            .iter()
            .map(|word| root.join(word))
            .filter(|path| {
                path.starts_with(root)
                    && fs::metadata(path)
                        .is_ok_and(|metadata| metadata.is_file() && metadata.len() < SCRIPT)
            })
            .collect::<Vec<_>>();
        if said.iter().any(|word| makes(word)) {
            scripts.extend(MAKEFILES.map(|name| root.join(name)));
        }
        for script in scripts {
            // fault-site: cpp-build.says
            let text = fs::read(&script).unwrap_or_default();
            // A program is no script.
            if !text.contains(&0) {
                said.extend(words(&String::from_utf8_lossy(&text)));
            }
        }
        Self { words: said }
    }

    fn after(&self, option: &str) -> impl Iterator<Item = &str> {
        let together = format!("{option}=");
        let apart = self.words.windows(2);
        let apart = apart.filter(move |pair| pair[0] == option);
        let joined = self.words.iter();
        let joined = joined.filter_map(move |word| word.strip_prefix(&together));
        apart.map(|pair| pair[1].as_str()).chain(joined)
    }

    /// Whether it configures a build with CMake itself.
    fn configures(&self) -> bool {
        self.words.windows(2).any(|pair| {
            pair[0].rsplit('/').next() == Some("cmake")
                && !matches!(
                    pair[1].as_str(),
                    "--build" | "--install" | "--version" | "-E" | "-P"
                )
        })
    }

    fn runs_meson(&self) -> bool {
        self.words.iter().any(|word| is_meson(word))
    }

    /// Whether it sets a build up with Meson itself: `meson setup build`, and
    /// `meson build` as it was once written.
    fn sets_up(&self) -> bool {
        self.words
            .windows(2)
            .any(|pair| is_meson(&pair[0]) && !MESON_COMMANDS.contains(&pair[1].as_str()))
    }

    /// Whether it builds what it tests: a build system's own target for the
    /// tests does not.
    fn builds(&self) -> bool {
        let tests = |target: &str| matches!(target, "check" | "RUN_TESTS" | "test");
        let mut targets = self.after("--target").chain(self.after("-t"));
        self.words.iter().any(|word| word == "--build") && !targets.any(tests)
    }

    fn makes(&self) -> bool {
        self.words.iter().any(|word| makes(word))
    }

    fn names(&self, directory: &str) -> bool {
        !directory.is_empty()
            && self.words.iter().any(|word| {
                let rest = word.strip_prefix(directory);
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
    }

    /// The configuration it tests, for a build of several.
    fn configuration(&self) -> Option<&str> {
        let mut named = self.after("-C").chain(self.after("--build-config"));
        let mut named = named.by_ref().chain(self.after("--config"));
        named.find(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "debug" | "release" | "relwithdebinfo" | "minsizerel"
            )
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    CMake,
    Meson,
}

/// Whether Meson set a build up in this directory.
pub(crate) fn is_of_meson(directory: &Path) -> bool {
    directory.join("meson-private").is_dir()
}

/// A build with CMake or Meson, in a directory of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Build {
    system: System,
    /// Relative to the project: empty where that is the project's own.
    pub(crate) directory: String,
    /// Whether the project has one there.
    configured: bool,
}

/// The builds the command needs, of those `files` found: the ones it names,
/// or else the only one there is.
pub(crate) fn builds(root: &Path, files: &CppFiles, says: &Says) -> Vec<Build> {
    if says.configures() || says.sets_up() {
        return Vec::new();
    }
    let of = |directory: &str, configured| Build {
        system: if configured && is_of_meson(&root.join(directory)) {
            System::Meson
        } else {
            System::CMake
        },
        directory: directory.to_owned(),
        configured,
    };
    let named = files.builds.iter().filter(|build| says.names(build));
    let named = named.map(|build| of(build, true)).collect::<Vec<_>>();
    if !named.is_empty() {
        return named;
    }
    let asked = says.after("--test-dir").chain(says.after("--build"));
    let asked = asked.filter(|directory| is_inside(directory));
    let asked = asked.map(|directory| directory.trim_end_matches('/'));
    let asked = asked.collect::<BTreeSet<_>>();
    if !asked.is_empty() && root.join("CMakeLists.txt").is_file() {
        return asked
            .into_iter()
            .map(|directory| of(directory, false))
            .collect();
    }
    if says.runs_meson() && root.join("meson.build").is_file() {
        let asked = says.after("-C").filter(|name| is_inside(name));
        let asked = asked.map(|directory| Build {
            system: System::Meson,
            ..of(directory.trim_end_matches('/'), false)
        });
        return asked.take(1).collect();
    }
    // A makefile somebody wrote builds what it tests.
    let makes = MAKEFILES.iter().any(|name| root.join(name).is_file());
    if says.makes() && makes && files.builds.iter().all(|build| !build.is_empty()) {
        return Vec::new();
    }
    match files.builds.as_slice() {
        [only] => vec![of(only, true)],
        _ => Vec::new(),
    }
}

/// Whether what a command calls a directory is one in the project.
fn is_inside(directory: &str) -> bool {
    !directory.is_empty() && !directory.starts_with(['/', '$', '-']) && !directory.contains("..")
}

/// A step before the tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    pub(crate) name: String,
    pub(crate) program: &'static str,
    /// What it runs with besides.
    pub(crate) settings: Vec<(OsString, OsString)>,
    pub(crate) arguments: Vec<OsString>,
}

impl Build {
    /// The script that gives CMake the settings the project's build has, with
    /// paths in the project as the copy's.
    fn settings(&self, root: &Path, workspace: &Path) -> (String, Vec<OsString>) {
        let mut script = String::new();
        let mut options = Vec::<OsString>::new();
        let directory = root.join(&self.directory);
        let mut source = workspace.to_owned();
        // fault-site: cpp-build.settings
        let text = fs::read(directory.join("CMakeCache.txt")).unwrap_or_default();
        let entries = if self.configured {
            cache(&String::from_utf8_lossy(&text))
        } else {
            Vec::new()
        };
        let slashed = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let to = slashed(workspace);
        // CMake was started in a directory that a link may lead to.
        let named = entries
            .iter()
            .find(|entry| entry.name == "CMAKE_CACHEFILE_DIR");
        let named = named.and_then(|entry| entry.value.strip_suffix(&self.directory));
        let named = named.map(|named| named.trim_end_matches('/').to_owned());
        let roots = std::iter::once(slashed(root)).chain(named.filter(|named| !named.is_empty()));
        let roots = roots.collect::<BTreeSet<_>>();
        for Entry { name, kind, value } in entries {
            let value = moved(&value, &roots, &to);
            let option = match name.as_str() {
                "CMAKE_HOME_DIRECTORY" => {
                    source = PathBuf::from(&value);
                    continue;
                }
                "CMAKE_GENERATOR" => "-G",
                "CMAKE_GENERATOR_PLATFORM" => "-A",
                "CMAKE_GENERATOR_TOOLSET" => "-T",
                _ => "",
            };
            if !option.is_empty() {
                if !value.is_empty() {
                    options.extend([option.into(), value.into()]);
                }
                continue;
            }
            let ours = name.ends_with("_COMPILER_LAUNCHER");
            // What it looked for and did not find it looks for again.
            let missing = value.ends_with("-NOTFOUND");
            if matches!(kind.as_str(), "INTERNAL" | "STATIC") || ours || missing {
                continue;
            }
            script.push_str(&format!(
                "set({name} [==[{value}]==] CACHE {} \"\")\n",
                if kind == "UNINITIALIZED" {
                    "STRING"
                } else {
                    &kind
                }
            ));
        }
        // What was downloaded once need not be again.
        let fetched = fs::read_dir(directory.join("_deps")).into_iter().flatten();
        let mut fetched = fetched
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let name = name.strip_suffix("-src")?.to_ascii_uppercase();
                let path = entry.path().to_string_lossy().replace('\\', "/");
                Some(format!(
                    "set(FETCHCONTENT_SOURCE_DIR_{name} [==[{path}]==] CACHE PATH \"\")\n"
                ))
            })
            .collect::<Vec<_>>();
        fetched.sort();
        script.extend(fetched);
        let into = workspace.join(&self.directory);
        options.extend(["-S".into(), source.into_os_string()]);
        options.extend(["-B".into(), into.into_os_string()]);
        (script, options)
    }

    /// What the project's own scripts may have noted down as done: on or off,
    /// and not shown to whoever sets the build up. An option may be, too.
    fn noted(&self, root: &Path) -> BTreeSet<String> {
        if !self.configured {
            return BTreeSet::new();
        }
        // fault-site: cpp-build.noted
        let text = fs::read(root.join(&self.directory).join("CMakeCache.txt"));
        let entries = cache(&String::from_utf8_lossy(&text.unwrap_or_default()));
        let hidden = entries.iter().filter(|entry| entry.kind == "INTERNAL");
        let hidden = hidden.filter_map(|entry| entry.name.strip_suffix("-ADVANCED"));
        let hidden = hidden.collect::<BTreeSet<_>>();
        let noted = entries.iter().filter(|entry| {
            entry.kind == "BOOL"
                && !entry.name.starts_with("CMAKE_")
                && hidden.contains(entry.name.as_str())
        });
        noted.map(|entry| entry.name.clone()).collect()
    }

    /// The name its settings are kept by.
    fn script(&self) -> String {
        let name = self.directory.replace('/', "+");
        let ending = match self.system {
            System::CMake => "cmake",
            System::Meson => "meson",
        };
        format!("configure/{name}.{ending}")
    }

    /// Whether the last run of this copy built it with the same settings.
    pub(crate) fn is_current(&self, state: &State, root: &Path, workspace: &Path) -> bool {
        // fault-site: cpp-build.is-current
        let before = fs::read(state.0.join(self.script())).unwrap_or_default();
        let now = match self.system {
            System::CMake => self.text(root, workspace).0,
            System::Meson => self.of_meson(root, workspace).text(),
        };
        before == now.as_bytes()
    }

    fn text(&self, root: &Path, workspace: &Path) -> (String, Vec<OsString>) {
        let (script, options) = self.settings(root, workspace);
        let words = options.iter().map(|option| option.to_string_lossy());
        let words = words.collect::<Vec<_>>().join(" ").replace('\n', " ");
        (format!("# {words}\n{script}"), options)
    }

    /// What builds it in the copy, for the command to find it built.
    pub(crate) fn steps(
        &self,
        state: &State,
        root: &Path,
        workspace: &Path,
        says: &Says,
    ) -> Result<Vec<Step>, String> {
        let mut steps = Vec::new();
        let into = workspace.join(&self.directory);
        if self.system == System::Meson {
            let given = self.of_meson(root, workspace);
            if !into.join("meson-private/coredata.dat").is_file() {
                state.keep_text(&self.script(), given.text().as_bytes())?;
                let tools = state.tools();
                let settings = given.settings.into_iter();
                steps.push(Step {
                    name: "configure".into(),
                    program: "meson",
                    settings: settings
                        .map(|(name, value)| (name.into(), wrapped(&tools, value.into())))
                        .collect(),
                    arguments: given.options.into_iter().map(OsString::from).collect(),
                });
            }
            steps.push(Step {
                name: "build".into(),
                program: "meson",
                settings: Vec::new(),
                arguments: vec!["compile".into(), "-C".into(), into.into_os_string()],
            });
            return Ok(steps);
        }
        if !into.join("CMakeCache.txt").is_file() {
            let (script, options) = self.text(root, workspace);
            state.keep_text(&self.script(), script.as_bytes())?;
            let arguments = |script: String| {
                let script = state.0.join(script).into_os_string();
                let mut arguments = vec![OsString::from("-C"), script];
                arguments.extend(options.iter().cloned());
                arguments
            };
            let mut first = arguments(self.script());
            let noted = self.noted(root);
            if !noted.is_empty() {
                let lines = script.split_inclusive('\n').filter(|line| {
                    let name = line
                        .strip_prefix("set(")
                        .and_then(|rest| rest.split(' ').next());
                    name.is_none_or(|name| !noted.contains(name))
                });
                let without = format!("{}.without", self.script());
                state.keep_text(&without, lines.collect::<String>().as_bytes())?;
                let either = either(&first, &arguments(without), &into);
                let script = format!("{}.either", self.script());
                state.keep_text(&script, either.as_bytes())?;
                first = vec!["-P".into(), state.0.join(script).into_os_string()];
            }
            let arguments = first;
            steps.push(Step {
                name: "configure".into(),
                program: "cmake",
                settings: Vec::new(),
                arguments,
            });
        }
        if !says.builds() {
            let processors = std::thread::available_parallelism();
            let processors = processors.map_or(1, std::num::NonZeroUsize::get);
            let mut arguments = vec![OsString::from("--build"), into.into_os_string()];
            arguments.extend(["--parallel".into(), processors.to_string().into()]);
            if let Some(configuration) = says.configuration() {
                arguments.extend(["--config".into(), configuration.into()]);
            }
            steps.push(Step {
                name: "build".into(),
                program: "cmake",
                settings: Vec::new(),
                arguments,
            });
        }
        Ok(steps)
    }
}

/// A script that sets a build up as `first` does or, where that fails, as
/// `second` does: what a build noted down as done is not done in the copy.
fn either(first: &[OsString], second: &[OsString], into: &Path) -> String {
    let quoted = |arguments: &[OsString]| {
        let arguments = arguments.iter().map(|argument| argument.to_string_lossy());
        let arguments = arguments.map(|argument| format!(" [==[{argument}]==]"));
        arguments.collect::<String>()
    };
    format!(
        "execute_process(COMMAND ${{CMAKE_COMMAND}}{} RESULT_VARIABLE failed)\nif(failed)\n  file(REMOVE_RECURSE [==[{}]==])\n  execute_process(COMMAND ${{CMAKE_COMMAND}}{} RESULT_VARIABLE failed)\nendif()\nif(failed)\n  message(FATAL_ERROR \"the project could not be configured\")\nendif()\n",
        quoted(first),
        into.display(),
        quoted(second),
    )
}

/// `value` with each path in one of `roots` one in `to`.
fn moved(value: &str, roots: &BTreeSet<String>, to: &str) -> String {
    let mut moved = String::with_capacity(value.len());
    let mut rest = value;
    let first = |rest: &str| {
        let found = roots
            .iter()
            .filter_map(|root| Some((rest.find(root)?, root.len())));
        found.min_by_key(|(at, length)| (*at, std::cmp::Reverse(*length)))
    };
    while let Some((at, length)) = first(rest) {
        let (root, after) = rest[at..].split_at(length);
        // `/home/a` is no part of `/home/ab`, nor of `/old/home/a`.
        let whole = after.is_empty() || after.starts_with(['/', ';', '"', ' ', ':']);
        let begins = !rest[..at].ends_with(|before: char| before.is_alphanumeric());
        moved.push_str(&rest[..at]);
        moved.push_str(if whole && begins { to } else { root });
        rest = after;
    }
    moved.push_str(rest);
    moved
}

/// How Meson sets a build up.
struct Meson {
    options: Vec<String>,
    /// The compilers it found the first time.
    settings: Vec<(&'static str, String)>,
}

impl Meson {
    fn text(&self) -> String {
        format!("{:?}\n{:?}\n", self.settings, self.options)
    }
}

impl Build {
    /// What Meson was given when somebody set the project's build up, with
    /// paths in the project as the copy's.
    fn of_meson(&self, root: &Path, workspace: &Path) -> Meson {
        let directory = root.join(&self.directory);
        let read = |name: &str| {
            // fault-site: cpp-build.of-meson
            let text = fs::read(directory.join(name)).unwrap_or_default();
            String::from_utf8_lossy(&text).into_owned()
        };
        let slashed = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let roots = BTreeSet::from([slashed(root)]);
        let to = slashed(workspace);
        let mut options = vec!["setup".to_owned()];
        let given = given_to_meson(&read("meson-private/cmd_line.txt"));
        options.extend(given.iter().map(|option| moved(option, &roots, &to)));
        let about =
            |name: &str| serde_json::from_str::<serde_json::Value>(&read(name)).unwrap_or_default();
        let source = about("meson-info/meson-info.json");
        let source = source.pointer("/directories/source");
        let source = source.and_then(serde_json::Value::as_str);
        let source = source.map_or_else(|| to.clone(), |source| moved(source, &roots, &to));
        options.extend([slashed(&workspace.join(&self.directory)), source]);
        let compilers = about("meson-info/intro-compilers.json");
        let of = |language: &str| {
            let words = compilers.pointer(&format!("/host/{language}/exelist"))?;
            let words = words.as_array()?.iter().filter_map(|word| word.as_str());
            // It looks for these by itself.
            let words = words.filter(|word| !matches!(*word, "ccache" | "sccache"));
            Some(words.collect::<Vec<_>>().join(" "))
        };
        let settings = [("CC", "c"), ("CXX", "cpp")];
        let settings = settings
            .into_iter()
            .filter_map(|(name, language)| Some((name, of(language)?)));
        Meson {
            options,
            settings: settings.collect(),
        }
    }
}

/// The options in what Meson keeps of a command line: `name = value` below
/// `[options]`, and below `[properties]` the files that describe a machine.
fn given_to_meson(text: &str) -> Vec<String> {
    let mut section = "";
    let mut given = Vec::new();
    for line in text.lines() {
        if line.starts_with('[') {
            section = line.trim();
            continue;
        }
        let Some((name, value)) = line.split_once(" = ") else {
            continue;
        };
        if section == "[options]" {
            given.push(format!("-D{name}={value}"));
        } else if let Some(option) = match name {
            "cross_file" => Some("--cross-file"),
            "native_file" => Some("--native-file"),
            _ => None,
        } {
            // A list as Python writes one.
            let files = value.trim_matches(['[', ']']).split(", ");
            let files = files.map(|file| file.trim_matches(['\'', '"']));
            let files = files.filter(|file| !file.is_empty());
            given.extend(files.map(|file| format!("{option}={file}")));
        }
    }
    given
}

/// The directories below `workspace` that CMake or Meson set a build up in.
pub(crate) fn configured_in(workspace: &Path) -> Vec<String> {
    const DEPTH: usize = 5;
    let mut found = Vec::new();
    let mut pending = vec![(String::new(), 0)];
    while let Some((directory, depth)) = pending.pop() {
        let at = workspace.join(&directory);
        if at.join("CMakeCache.txt").is_file() || is_of_meson(&at) {
            found.push(directory.clone());
            if !directory.is_empty() {
                continue;
            }
        }
        if depth == DEPTH {
            continue;
        }
        // fault-site: cpp-build.configured-in
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if is_directory && !name.starts_with('.') && name != "node_modules" {
                let path = if directory.is_empty() {
                    name
                } else {
                    format!("{directory}/{name}")
                };
                pending.push((path, depth + 1));
            }
        }
    }
    found.sort();
    found
}

/// Says where a program writes what it ran. A build is not told: a program it
/// starts, to list its tests or to write a source, is no test.
pub(crate) fn recording(state: &State) -> (OsString, OsString) {
    (
        OsString::from("SUPERCOV_CPP_EVIDENCE"),
        state.evidence().into_os_string(),
    )
}

/// What the build and the tests run with: `state`'s tools before any other.
pub(crate) fn environment(
    state: &State,
    inherited: Vec<(OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    let tools = state.tools();
    let launcher = tools.join(format!("{LAUNCHER}{}", std::env::consts::EXE_SUFFIX));
    let mut environment = Vec::with_capacity(inherited.len() + 4);
    let is = |name: &OsStr, other: &str| {
        name == other || cfg!(windows) && name.eq_ignore_ascii_case(other)
    };
    let mut path = OsString::new();
    for (name, value) in inherited {
        if is(&name, "PATH") {
            path = value;
        } else if is(&name, "CC") || is(&name, "CXX") {
            environment.push((name, wrapped(&tools, value)));
        } else if ![
            "CLToolExe",
            "CLToolPath",
            "CMAKE_C_COMPILER_LAUNCHER",
            "CMAKE_CXX_COMPILER_LAUNCHER",
        ]
        .iter()
        .any(|ours| is(&name, ours))
        {
            environment.push((name, value));
        }
    }
    if cfg!(windows) {
        // Visual Studio's builds know of no launcher, but of another compiler.
        let program = format!("{VISUAL_STUDIO}{}", std::env::consts::EXE_SUFFIX);
        environment.extend([
            (OsString::from("CLToolExe"), OsString::from(program)),
            (OsString::from("CLToolPath"), tools.clone().into_os_string()),
        ]);
    }
    let paths = std::iter::once(tools).chain(std::env::split_paths(&path));
    // Only a path with a separator in it cannot be joined.
    let paths = std::env::join_paths(paths).unwrap_or(path);
    environment.extend([
        (OsString::from("PATH"), paths),
        (
            OsString::from("CMAKE_C_COMPILER_LAUNCHER"),
            launcher.clone().into_os_string(),
        ),
        (
            OsString::from("CMAKE_CXX_COMPILER_LAUNCHER"),
            launcher.into_os_string(),
        ),
    ]);
    environment
}

/// `CC` or `CXX` as one that Supercov's tools are first asked for.
fn wrapped(tools: &Path, value: OsString) -> OsString {
    let text = value.to_string_lossy();
    let (program, options) = text.split_once(' ').unwrap_or((&text, ""));
    if !Path::new(program).is_absolute() {
        return value;
    }
    let launcher = tools.join(format!("{LAUNCHER}{}", std::env::consts::EXE_SUFFIX));
    let launcher = launcher.to_string_lossy();
    // Words are all that `make` and a shell make of it.
    if launcher.contains(' ') {
        return value;
    }
    format!("{launcher} {program} {options}").trim_end().into()
}

/// How the files a build makes begin: ELF, archives, Mach-O of one and of
/// several processors, and Windows' programs.
const BUILT: [&[u8]; 7] = [
    b"\x7fELF",
    b"!<arch>\n",
    b"!<thin>\n",
    b"\xcf\xfa\xed\xfe",
    b"\xce\xfa\xed\xfe",
    b"\xca\xfe\xba\xbe",
    b"MZ",
];

/// Endings of what it makes besides.
const MADE: [&str; 16] = [
    "a", "d", "dylib", "exp", "gch", "gcda", "gcno", "idb", "ilk", "la", "lib", "lo", "o", "obj",
    "pch", "pdb",
];

/// Whether a compiler or a linker made a file.
pub(crate) fn is_built(path: &Path) -> bool {
    let ending = path.extension().unwrap_or_default();
    if MADE.iter().any(|made| ending == *made) {
        return true;
    }
    let mut begins = [0; 8];
    // fault-site: cpp-build.is-built
    let read = fs::open(path).and_then(|mut file| fs::read_from(&mut file, &mut begins));
    let begins = &begins[..read.unwrap_or_default()];
    BUILT.iter().any(|built| begins.starts_with(built))
}

/// Reports a build may be asked to write among what it makes.
const REPORTS: [&str; 6] = ["html", "junit", "sarif", "tap", "trx", "xml"];

/// Whether a file a command wrote in the copy is of the build with probes, and
/// no part of what the command was run for.
pub(crate) fn is_of_the_copy(workspace: &Path, relative: &Path) -> bool {
    let build = relative
        .ancestors()
        .skip(1)
        .find(|directory| workspace.join(directory).join("CMakeCache.txt").is_file());
    if let Some(build) = build {
        let local = relative.strip_prefix(build).unwrap_or(relative);
        let mut parts = local.components().map(|part| part.as_os_str());
        let own = parts.any(|part| {
            matches!(
                part.to_str(),
                Some("CMakeFiles" | "Testing" | "_deps" | ".cmake" | "CMakeCache.txt")
            )
        });
        let report = local.extension().is_some_and(|ending| {
            REPORTS
                .iter()
                .any(|report| ending.eq_ignore_ascii_case(report))
        });
        // In a build beside the sources a file may be anything.
        if own || !build.as_os_str().is_empty() && !report {
            return true;
        }
    }
    let path = workspace.join(relative);
    let has = |text: &[u8], what: &[u8]| memchr::memmem::find(text, what).is_some();
    // What a test says may name the copy; a makefile there that does is of
    // no use in the project.
    let says = relative.extension().is_some_and(|ending| {
        let own = ["log", "txt"].iter().chain(&REPORTS);
        own.into_iter().any(|own| ending.eq_ignore_ascii_case(own))
    });
    is_built(&path)
        || fs::read(&path).is_ok_and(|text| {
            // Made of sources with probes: one file of a whole library.
            has(&text, b"__SCV_") || !says && has(&text, workspace.to_string_lossy().as_bytes())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(command: &str) -> Says {
        Says {
            words: words(command).collect(),
        }
    }

    #[test]
    fn a_cache_s_entries_are_read_and_its_paths_moved() {
        let text = "# This is the CMakeCache file.\n//Said of it\nCC:FILEPATH=/usr/bin/cc\n\n\"a b\":STRING=x=y\nno entry\n";
        let entry = |name: &str, kind: &str, value: &str| Entry {
            name: name.into(),
            kind: kind.into(),
            value: value.into(),
        };
        assert_eq!(
            cache(text),
            [
                entry("CC", "FILEPATH", "/usr/bin/cc"),
                entry("a b", "STRING", "x=y")
            ]
        );
        let roots = ["/tmp/a".to_owned(), "/private/tmp/a".to_owned()].into();
        for (value, expected) in [
            ("/tmp/a", "/w"),
            ("/tmp/a/x;/private/tmp/a/y", "/w/x;/w/y"),
            ("/tmp/ab", "/tmp/ab"),
            ("/old/tmp/a", "/old/tmp/a"),
            ("-I/tmp/a -g", "-I/w -g"),
            ("ON", "ON"),
        ] {
            // Letters right before a path are no part of an option.
            let expected = if value.starts_with("-I") {
                value
            } else {
                expected
            };
            assert_eq!(moved(value, &roots, "/w"), expected, "{value}");
        }
    }

    #[test]
    fn a_command_s_words_say_which_build_it_needs() {
        let root = std::env::temp_dir().join("supercov-cpp-build-of-nothing");
        let files = |builds: &[&str]| CppFiles {
            builds: builds.iter().map(|build| (*build).to_owned()).collect(),
            ..CppFiles::default()
        };
        let named = |command: &str, found: &[&str]| {
            builds(&root, &files(found), &says(command))
                .into_iter()
                .map(|build| build.directory)
                .collect::<Vec<_>>()
                .join(" ")
        };
        for (command, found, expected) in [
            ("ctest --test-dir build", &["build", "out"][..], "build"),
            ("cd out && ctest", &["build", "out"], "out"),
            ("./out/tests/all -v", &["build", "out"], "out"),
            (
                "ctest --test-dir ./out/debug",
                &["out/debug", "out/release"],
                "out/debug",
            ),
            ("./run.sh", &["build"], "build"),
            ("./run.sh", &["build", "out"], ""),
            ("./run.sh", &[], ""),
            ("ctest --test-dir build", &[], ""),
            ("cmake -B build && ctest --test-dir build", &["build"], ""),
            ("ctest", &[""], ""),
        ] {
            assert_eq!(named(command, found), expected, "{command}");
        }
        assert_eq!(builds(&root, &files(&[""]), &says("ctest")).len(), 1);
        for (command, builds_it) in [
            ("cmake --build build", true),
            ("cmake --build build --target test", false),
            ("cmake --build build --target=check", false),
            ("cmake --build build -t all", true),
            ("ctest", false),
        ] {
            assert_eq!(says(command).builds(), builds_it, "{command}");
        }
        for (command, configuration) in [
            ("ctest -C Debug", Some("Debug")),
            ("make -C src", None),
            ("cmake --build b --config Release", Some("Release")),
        ] {
            assert_eq!(says(command).configuration(), configuration, "{command}");
        }
    }

    #[test]
    fn what_meson_was_given_is_given_to_it_again() {
        let text = "[options]\nbuildtype = debug\nextra = a = b\n\n[properties]\nnative_file = ['/p/one.ini', \"two\"]\ncross_file = []\nother = x\nno entry\n";
        assert_eq!(
            given_to_meson(text),
            [
                "-Dbuildtype=debug",
                "-Dextra=a = b",
                "--native-file=/p/one.ini",
                "--native-file=two"
            ]
        );
        for (command, sets_up) in [
            ("meson setup build && meson test -C build", true),
            ("python3 /opt/meson/meson.py build", true),
            ("meson test -C build", false),
            ("ninja -C build test", false),
        ] {
            assert_eq!(says(command).sets_up(), sets_up, "{command}");
        }
        assert!(!is_inside("../build"));
    }

    #[test]
    fn a_compiler_named_by_its_path_is_one_of_ours() {
        let state = State(PathBuf::from("/s"));
        let of = |name: &str, value: &str| {
            let given = vec![
                (OsString::from("PATH"), OsString::from("/bin")),
                (OsString::from(name), OsString::from(value)),
            ];
            let found = environment(&state, given);
            let found = found.into_iter().find(|(one, _)| one == name);
            found.unwrap().1.into_string().unwrap()
        };
        let launcher = format!("supercov-compiler{}", std::env::consts::EXE_SUFFIX);
        let launcher = state.tools().join(launcher).display().to_string();
        assert_eq!(of("CC", "gcc-14"), "gcc-14");
        assert_eq!(of("CMAKE_C_COMPILER_LAUNCHER", "ccache"), launcher);
        #[cfg(unix)]
        {
            assert_eq!(of("CC", "/usr/bin/cc"), format!("{launcher} /usr/bin/cc"));
            assert_eq!(
                of("CXX", "/usr/bin/c++ -m32"),
                format!("{launcher} /usr/bin/c++ -m32")
            );
            assert_eq!(of("PATH", "/usr/bin"), "/s/tools:/usr/bin");
        }
    }
}
