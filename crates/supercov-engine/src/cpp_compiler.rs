//! Supercov as the compiler: what a C or C++ build in the copy runs in place
//! of `cc`, `g++`, `clang++` or `ccache`.
//!
//! A directory of links to this program, named as compilers are, is the first
//! of `PATH`, and the program tells from its own name that it is one of them.
//! It runs the compiler the build asked for. What it adds is only of use where
//! a rewritten file does not compile: it takes out what the errors point at
//! and tries again, and at worst compiles what the author wrote.
//!
//! What was compiled it writes down by object file: which of a file's `#if`s
//! are part of a program is known from the marks in it.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use object::{Object, ObjectSection, ObjectSymbol};
use serde::{Deserialize, Serialize};

use crate::cpp_msvc::{self, Cl};
use crate::cpp_project::{DROPPED, Dropped, Layout, Plan, State, is_unit, replace};
use crate::cpp_writer::{Edit, Mark};
use crate::fault_fs as fs;
use crate::fault_process::Launch;
use crate::workspace::{create_link, lexical_normalize};

/// The name CMake is told: what comes after it is the compiler and its
/// arguments.
pub(crate) const LAUNCHER: &str = "supercov-compiler";

/// What Visual Studio is told its compiler is called: the one it has besides
/// is only in the `PATH` of its own.
pub(crate) const VISUAL_STUDIO: &str = "supercov-cl";

/// Programs that run the compiler they are given.
const LAUNCHERS: [&str; 6] = [
    "buildcache",
    "ccache",
    "distcc",
    "gomacc",
    "icecc",
    "sccache",
];

/// The names of compilers, and `-` with a version may be after each.
const COMPILERS: [&str; 8] = ["c++", "c89", "c99", "cc", "clang", "clang++", "g++", "gcc"];

/// Those of Windows, where alone the first is a compiler.
const OF_WINDOWS: [&str; 2] = ["cl", "clang-cl"];

/// Set for what a compiler starts: a wrapped one that starts another.
const COMPILING: &str = "SUPERCOV_CPP_COMPILING";

/// How often a file is tried again.
const ROUNDS: usize = 40;

/// What a variable without a value holds: with a mutant on one may be read, and
/// whether a test notices is then not up to what was there before. Clang has it
/// in every version that is supported, and GCC since 12.
const FILLED: &str = "-ftrivial-auto-var-init=pattern";

/// A mutant that writes past an array of a function's own may leave no other
/// trace. Only a program with the C library can end itself for it.
const GUARDED: &str = "-fstack-protector-strong";

/// Where a copy is and what it is of.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Place {
    pub(crate) root: PathBuf,
    pub(crate) workspace: PathBuf,
    /// The directories builds are in, relative to both.
    pub(crate) builds: Vec<String>,
    /// Whether the copy has its mutants in it.
    pub(crate) mutates: bool,
}

/// What one object file was compiled from.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Compiled {
    pub(crate) object: PathBuf,
    pub(crate) source: String,
    /// Each measured file's digest and the marks in it that were compiled.
    pub(crate) files: BTreeMap<String, (String, Vec<u32>)>,
    /// The project's files in it where it only compiled as the author wrote
    /// them.
    pub(crate) plain: Vec<String>,
    /// Whether only what was compiled of a file says which mutants it has.
    #[serde(default)]
    pub(crate) by_region: bool,
}

/// The name a program was started by.
fn name_of(program: &Path) -> String {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    match name.rsplit_once('.') {
        Some((name, ending)) if ending.eq_ignore_ascii_case("exe") => name.to_owned(),
        _ => name.into_owned(),
    }
}

/// Every name in `PATH` that is a compiler's or runs one.
fn compiler_names(paths: &OsStr) -> BTreeSet<String> {
    let known = COMPILERS.iter().chain(&LAUNCHERS).chain(&OF_WINDOWS);
    let mut names = known
        .map(|name| (*name).to_owned())
        .collect::<BTreeSet<_>>();
    for directory in std::env::split_paths(paths) {
        for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
            let name = name_of(Path::new(&entry.file_name()));
            let Some((kind, version)) = name.rsplit_once('-') else {
                continue;
            };
            let numbered = version.starts_with(|first: char| first.is_ascii_digit())
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.');
            // `x86_64-linux-gnu-gcc`, and with a version `…-gcc-14`.
            let compiler =
                |name: &str| COMPILERS.contains(&name.rsplit('-').next().unwrap_or(name));
            if numbered && compiler(kind) || compiler(&name) {
                names.insert(name);
            }
        }
    }
    names
}

/// Makes the directory of tools of `state`: each a link to `program`, which
/// is this one.
pub(crate) fn make_tools(state: &State, program: &Path, paths: &OsStr) -> Result<(), String> {
    let tools = state.tools();
    let failed = |error: std::io::Error| format!("{}: {error}", tools.display());
    // fault-site: cpp-compiler.make-tools
    fs::create_dir_all(&tools).map_err(failed)?;
    let launcher = tools.join(executable(LAUNCHER));
    link(program, &launcher).map_err(failed)?;
    // Windows lets few make a link: then there is one copy, by many names.
    let first = if fs::read_link(&launcher).is_ok() {
        program
    } else {
        &launcher
    };
    if cfg!(windows) {
        link(first, &tools.join(executable(VISUAL_STUDIO))).map_err(failed)?;
    }
    let real = names_in(paths, None);
    for name in compiler_names(paths) {
        // One that is not here is not here for the project's build either.
        if real.contains(&name) {
            link(first, &tools.join(executable(&name))).map_err(failed)?;
        }
    }
    Ok(())
}

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The names of the programs in `paths`, but for those in `except`.
fn names_in(paths: &OsStr, except: Option<&Path>) -> BTreeSet<String> {
    std::env::split_paths(paths)
        .filter(|directory| Some(directory.as_path()) != except)
        .flat_map(|directory| fs::read_dir(directory).into_iter().flatten().flatten())
        .map(|entry| name_of(Path::new(&entry.file_name())))
        .collect()
}

fn link(program: &Path, at: &Path) -> std::io::Result<()> {
    if fs::read_link(at).is_ok_and(|to| to == program) {
        return Ok(());
    }
    let _ = fs::remove_file(at);
    // Windows links files for few users.
    if create_link(program, at, false).is_ok() {
        return Ok(());
    }
    fs::hard_link(program, at).or_else(|_| fs::copy(program, at).map(drop))
}

/// Runs the compiler this program was started as, if it was started as one:
/// its exit code.
pub fn called_as_a_compiler() -> Option<i32> {
    let mut arguments = std::env::args_os();
    let program = PathBuf::from(arguments.next()?);
    let name = name_of(&program);
    if name.starts_with("supercov") && name != LAUNCHER && name != VISUAL_STUDIO {
        return None;
    }
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let is_tools = |directory: &Path| {
        directory.file_name().is_some_and(|name| name == "tools")
            && directory.with_file_name("place.json").is_file()
    };
    let beside = program
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let tools = match beside {
        Some(directory) => is_tools(directory).then(|| directory.to_owned()),
        None => std::env::split_paths(&paths)
            .find(|directory| is_tools(directory) && directory.join(executable(&name)).exists()),
    }?;
    let arguments = arguments.collect::<Vec<_>>();
    Some(run(&tools, &name, &paths, arguments))
}

/// The program `name` is without the tools in front of it.
fn real_program(tools: &Path, name: &OsStr, paths: &OsStr) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1 {
        let ours = path.parent().is_some_and(|parent| parent == tools);
        if !ours {
            return Some(path.to_owned());
        }
    }
    let file = executable(&name_of(path));
    std::env::split_paths(paths)
        .filter(|directory| directory != tools)
        .map(|directory| directory.join(&file))
        .find(|path| path.is_file())
}

fn run(tools: &Path, name: &str, paths: &OsStr, mut arguments: Vec<OsString>) -> i32 {
    let launches = name == LAUNCHER || LAUNCHERS.contains(&name);
    let given = arguments
        .first()
        .filter(|first| launches && !first.to_string_lossy().starts_with('-') && !first.is_empty());
    let compiler = match given.cloned() {
        Some(compiler) => {
            arguments.remove(0);
            real_program(tools, &compiler, paths)
        }
        None if name == VISUAL_STUDIO => real_program(tools, OsStr::new("cl"), paths),
        None => real_program(tools, OsStr::new(name), paths),
    };
    let Some(compiler) = compiler else {
        eprintln!("[supercov] {name}: no such program in PATH");
        return 127;
    };
    let nested = std::env::var_os(COMPILING).is_some();
    let cl = Cl::of(&compiler);
    let asked = Asked::of(&arguments, cl);
    let state = State(tools.with_file_name("").components().collect());
    let place = state.json::<Place>("place.json");
    if nested || !asked.compiles || asked.is_a_check(&place) {
        return pass(&compiler, &arguments);
    }
    Compile {
        state,
        place,
        compiler,
        cl,
        asked,
    }
    .run()
}

/// Becomes the compiler.
fn pass(compiler: &Path, arguments: &[OsString]) -> i32 {
    let mut command = Command::new(compiler);
    command.args(arguments);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = command.exec();
        could_not_start(compiler, &error)
    }
    #[cfg(not(unix))]
    match command.launch_status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => could_not_start(compiler, &error),
    }
}

fn could_not_start(compiler: &Path, error: &std::io::Error) -> i32 {
    eprintln!("[supercov] {}: {error}", compiler.display());
    127
}

/// What a compiler was asked to do.
struct Asked {
    /// Its arguments, those of response files among them.
    arguments: Vec<OsString>,
    /// Where in those the sources are.
    sources: Vec<usize>,
    /// The file it writes, if it says.
    output: Option<PathBuf>,
    /// Whether it stops before it links.
    objects: bool,
    compiles: bool,
    /// What it asks of a compiler that has Microsoft's options.
    of_cl: Option<cpp_msvc::Asked>,
}

/// Options whose value is the next argument.
const WITH_A_VALUE: [&str; 24] = [
    "--param",
    "-D",
    "-I",
    "-L",
    "-MF",
    "-MQ",
    "-MT",
    "-T",
    "-U",
    "-Xassembler",
    "-Xclang",
    "-Xlinker",
    "-Xpreprocessor",
    "-arch",
    "-framework",
    "-idirafter",
    "-imacros",
    "-include",
    "-iquote",
    "-isysroot",
    "-isystem",
    "-o",
    "-target",
    "-x",
];

/// Those of a directory that headers are looked for in.
const DIRECTORIES: [&str; 4] = ["-I", "-idirafter", "-iquote", "-isystem"];

/// The words of a response file, as GCC reads them.
fn words(text: &str) -> Vec<OsString> {
    let mut words = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match (character, quote) {
            ('\\', _) => word.get_or_insert_default().extend(characters.next()),
            (_, Some(open)) if open == character => quote = None,
            ('"' | '\'', None) => {
                quote = Some(character);
                word.get_or_insert_default();
            }
            (_, None) if character.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(character),
        }
    }
    words.extend(word);
    words.into_iter().map(OsString::from).collect()
}

impl Asked {
    fn of(given: &[OsString], cl: Option<Cl>) -> Self {
        let mut arguments = Vec::with_capacity(given.len());
        for argument in given {
            let text = argument.to_string_lossy();
            let file = text.strip_prefix('@').and_then(|file| fs::read(file).ok());
            match file {
                Some(file) if cl.is_some() => {
                    let words = cpp_msvc::words(&cpp_msvc::decoded(&file));
                    arguments.extend(words.into_iter().map(OsString::from));
                }
                Some(file) => arguments.extend(words(&String::from_utf8_lossy(&file))),
                None => arguments.push(argument.clone()),
            }
        }
        let mut asked = Self {
            arguments: Vec::new(),
            sources: Vec::new(),
            output: None,
            objects: false,
            compiles: true,
            of_cl: None,
        };
        if let Some(cl) = cl {
            let mut of_cl = cpp_msvc::Asked::of(&arguments);
            if cl == Cl::Clang && of_cl.loses_its_objects(&arguments) {
                // Where Microsoft's leaves them.
                arguments.insert(0, "/Fo./".into());
                of_cl = cpp_msvc::Asked::of(&arguments);
            }
            asked.sources.clone_from(&of_cl.sources);
            asked.compiles = of_cl.compiles;
            asked.of_cl = Some(of_cl);
            asked.arguments = arguments;
            return asked;
        }
        let mut language = None;
        let mut value_of = None;
        for (index, argument) in arguments.iter().enumerate() {
            let text = argument.to_string_lossy();
            if let Some(option) = value_of.take() {
                match option {
                    "-o" => asked.output = Some(PathBuf::from(argument)),
                    "-x" => language = Some(text.into_owned()),
                    _ => {}
                }
                continue;
            }
            value_of = WITH_A_VALUE.into_iter().find(|option| *option == text);
            match text.as_ref() {
                "-c" => asked.objects = true,
                "-E" | "-M" | "-MM" | "-S" | "-fsyntax-only" | "-###" | "--version" => {
                    asked.compiles = false;
                }
                _ => {}
            }
            if value_of.is_some() {
            } else if let Some(option) = text.strip_prefix('-') {
                if let Some(output) = option.strip_prefix('o') {
                    asked.output = Some(PathBuf::from(output));
                } else if let Some(named) = option.strip_prefix('x') {
                    language = Some(named.to_owned());
                }
            } else if match &language {
                Some(language) => language.starts_with('c'),
                None => is_unit(&text),
            } {
                asked.sources.push(index);
            }
        }
        asked.compiles &= !asked.sources.is_empty();
        asked.arguments = arguments;
        asked
    }

    fn source(&self) -> &Path {
        Path::new(&self.arguments[self.sources[0]])
    }

    /// Whether it is no file of the project: a build system finds out what
    /// the compiler can do, or a test compiles something elsewhere.
    fn is_a_check(&self, place: &Place) -> bool {
        let source = absolute(self.source());
        let text = source.to_string_lossy().replace('\\', "/");
        [
            "/CMakeScratch/",
            "/CMakeTmp/",
            "/CompilerId",
            "/meson-private/",
        ]
        .iter()
        .any(|part| text.contains(part))
            || source.file_stem().is_some_and(|stem| stem == "conftest")
            || !source.starts_with(&place.workspace)
    }

    /// The files it writes: an object for each source, or the program.
    fn outputs(&self) -> Vec<PathBuf> {
        if let Some(of_cl) = &self.of_cl {
            let sources = self.sources.iter().map(|index| &self.arguments[*index]);
            let objects = sources.map(|source| of_cl.object(&source.to_string_lossy()));
            return objects.map(|object| absolute(&object)).collect();
        }
        if self.objects
            && let Some(output) = &self.output
        {
            return vec![absolute(output)];
        }
        if !self.objects {
            let program = self.output.as_deref().map(Path::to_owned);
            return vec![absolute(&program_of(program, cfg!(windows)))];
        }
        let objects = self.sources.iter().map(|index| {
            let source = Path::new(&self.arguments[*index]);
            let name = source.with_extension("o");
            absolute(Path::new(name.file_name().unwrap_or_default()))
        });
        objects.collect()
    }
}

/// The program a compiler writes that was told this name for it, or none.
fn program_of(name: Option<PathBuf>, on_windows: bool) -> PathBuf {
    match name {
        // MinGW's gives it an ending if it has none.
        Some(name) if on_windows && name.extension().is_none() => name.with_extension("exe"),
        Some(name) => name,
        None if on_windows => PathBuf::from("a.exe"),
        None => PathBuf::from("a.out"),
    }
}

/// `path` from the root, without links in the directory this runs in.
fn absolute(path: &Path) -> PathBuf {
    let here = std::env::current_dir()
        .and_then(crate::workspace::canonicalize_simplified)
        .unwrap_or_default();
    let whole = here.join(path);
    let real = whole.parent().and_then(|parent| {
        let parent = crate::workspace::canonicalize_simplified(parent).ok()?;
        Some(parent.join(whole.file_name()?))
    });
    real.or_else(|| lexical_normalize(&whole)).unwrap_or(whole)
}

struct Compile {
    state: State,
    place: Place,
    compiler: PathBuf,
    cl: Option<Cl>,
    asked: Asked,
}

/// The longest command Windows takes, in letters, with room for the rest.
const LONGEST: usize = 30_000;

/// Whether an argument is one that makes an error of a warning, or leaves the
/// object for the linker to compile: no mark can be read from such a one.
fn is_left_out(argument: &OsStr) -> bool {
    let text = argument.to_string_lossy();
    text == "-pedantic-errors" || text.starts_with("-Werror") || text.starts_with("-flto")
}

/// `arguments` in a file, where they are more than a command can hold.
fn in_a_file(arguments: Vec<OsString>, cl: bool, at: &Path) -> Vec<OsString> {
    let length = arguments.iter().map(|argument| argument.len() + 3);
    if !cfg!(windows) || length.sum::<usize>() < LONGEST {
        return arguments;
    }
    let text = if cl {
        cpp_msvc::response(&arguments)
    } else {
        let escaped = arguments.iter().map(|argument| {
            let argument = argument.to_string_lossy().replace('\\', "\\\\");
            format!("\"{}\"\n", argument.replace('"', "\\\""))
        });
        escaped.collect::<String>().into_bytes()
    };
    match fs::write(at, text) {
        Ok(()) => vec![format!("@{}", at.display()).into()],
        Err(_) => arguments,
    }
}

/// Whether an argument says that the program has no such guard, or no C
/// library to have one from.
fn is_bare(argument: &OsString) -> bool {
    let options = ["-ffreestanding", "-fno-stack-protector", "-nostdlib"];
    options.iter().any(|option| *option == argument)
}

impl Compile {
    fn command(&self, arguments: impl Iterator<Item = OsString>) -> Command {
        let mut command = Command::new(&self.compiler);
        let file = self
            .state
            .0
            .join("marks")
            .join(format!("{}.rsp", std::process::id()));
        command
            .args(in_a_file(arguments.collect(), self.cl.is_some(), &file))
            .env(COMPILING, "1")
            // Where Visual Studio wants errors said, past what is read here.
            .env_remove("VS_UNICODE_OUTPUT")
            .env_remove("SARIF_OUTPUT_PIPE")
            .stderr(Stdio::piped())
            .stdout(match self.cl {
                // Microsoft's compiler writes its errors there.
                Some(_) => Stdio::piped(),
                None => Stdio::inherit(),
            });
        command
    }

    fn compile(&self, more: &[&str]) -> std::io::Result<Output> {
        let kept = self.asked.arguments.iter();
        if let Some(cl) = self.cl {
            // What comes after `--` is all files, and after `/link` the linker's.
            let quiet = cl.quiet().iter().chain(more).map(OsString::from);
            let kept = kept.filter(|argument| !cpp_msvc::is_left_out(argument));
            let mut command = self.command(quiet.chain(kept.cloned()));
            if !more.is_empty() {
                // For its errors to be in a language that is known here.
                command.env("VSLANG", "1033");
            }
            return command.launch_output();
        }
        let kept = kept.filter(|argument| !is_left_out(argument)).cloned();
        // What probes make of the code is nothing to warn of, and where a
        // constant became none, a warning may be an error.
        let quiet = ["-w", "-Wno-narrowing", "-Wno-invalid-constexpr"];
        let quiet = if self.is_cpp() {
            &quiet[..]
        } else {
            &quiet[..1]
        };
        let filled = self.place.mutates && self.major().is_some_and(|major| major >= 12);
        let filled = filled.then_some(&FILLED);
        // MinGW's older ones ask for another library then.
        let guarded = self.place.mutates && !cfg!(windows);
        let guarded = guarded && !self.asked.arguments.iter().any(is_bare);
        let guarded = guarded.then_some(&GUARDED);
        let more = quiet.iter().chain(filled).chain(guarded).chain(more);
        self.command(kept.chain(more.map(OsString::from)))
            .launch_output()
    }

    fn is_cpp(&self) -> bool {
        self.asked
            .source()
            .extension()
            .is_none_or(|ending| ending != "c")
    }

    fn run(&self) -> i32 {
        let first = match self.compile(&[]) {
            Ok(first) => first,
            Err(error) => return could_not_start(&self.compiler, &error),
        };
        if first.status.success() {
            show(&first);
            self.keep_header();
            self.note(Vec::new());
            return 0;
        }
        // Visual Studio has many files compiled at once: each by itself says
        // which of them it is.
        if self.cl.is_some() && self.asked.sources.len() > 1 {
            let codes = (0..self.asked.sources.len()).map(|at| self.only(at).run());
            return codes.fold(0, |worst, code| if worst == 0 { code } else { worst });
        }
        self.repair(&first).unwrap_or_else(|error| {
            eprintln!("[supercov] {error}");
            show(&first);
            first.status.code().unwrap_or(1)
        })
    }

    /// The same for one of its sources.
    fn only(&self, source: usize) -> Self {
        let mut others = self.asked.sources.clone();
        others.remove(source);
        let arguments = self.asked.arguments.iter().enumerate();
        let arguments = arguments.filter(|(index, _)| !others.contains(index));
        let arguments = arguments.map(|(_, argument)| argument.clone());
        Self {
            state: self.state.clone(),
            place: self.place.clone(),
            compiler: self.compiler.clone(),
            cl: self.cl,
            asked: Asked::of(&arguments.collect::<Vec<_>>(), self.cl),
        }
    }

    /// Leaves something where a header would be kept compiled: a build that
    /// asked for the file looks for it, and nothing reads it.
    fn keep_header(&self) {
        let header = self
            .asked
            .of_cl
            .as_ref()
            .and_then(|of_cl| of_cl.header.as_ref());
        if let Some(header) = header.map(|header| absolute(Path::new(header))) {
            let _ = fs::write(header, b"");
        }
    }

    /// The first number of the compiler's version.
    fn major(&self) -> Option<u32> {
        let mut command = Command::new(&self.compiler);
        let said = command.arg("-dumpversion").launch_output().ok()?.stdout;
        let said = String::from_utf8_lossy(&said).into_owned();
        said.trim().split('.').next()?.parse().ok()
    }

    /// Compiles again without what the compiler refused. Repairs share the
    /// headers and the list of what is left out, so there is one at a time.
    fn repair(&self, first: &Output) -> Result<i32, String> {
        let said = |error: std::io::Error| error.to_string();
        // Windows locks no file that is only appended to.
        // fault-site: cpp-compiler.repair.lock
        let lock = fs::open_with(
            std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .append(true),
            self.state.0.join("lock"),
        )
        .map_err(said)?;
        lock.lock().map_err(said)?;
        // What is no fault of Supercov's is the project's to say.
        let plain = self.plain().map_err(said)?;
        if !plain.status.success() {
            show(&plain);
            return Ok(plain.status.code().unwrap_or(1));
        }
        self.keep_header();
        if let Some(cl) = self.cl {
            return self.rounds(first, cl.precise());
        }
        let version = Command::new(&self.compiler)
            .arg("--version")
            .launch_output();
        let version = version.map_err(said)?.stdout;
        let clang = memchr::memmem::find(&version, b"clang").is_some();
        let precise: &[&str] = if clang {
            &[
                "-ferror-limit=0",
                "-fno-caret-diagnostics",
                "-fno-color-diagnostics",
            ]
        } else {
            &[
                "-fmax-errors=0",
                "-fno-diagnostics-show-caret",
                "-fdiagnostics-column-unit=byte",
            ]
        };
        // GCC counts columns in bytes unasked until 11, which was the first
        // to have the option.
        let old = !clang && self.major() < Some(11);
        self.rounds(first, &precise[..precise.len() - usize::from(old)])
    }

    /// Takes out what is refused until nothing is, or compiles the author's.
    fn rounds(&self, first: &Output, precise: &[&str]) -> Result<i32, String> {
        let said = |error: std::io::Error| error.to_string();
        let layout = self.state.json::<Layout>("layout.json");
        let mut dropped = self.state.json::<Dropped>(DROPPED);
        let mut files = BTreeMap::new();
        let mut last = String::new();
        for _ in 0..ROUNDS {
            let output = self.compile(precise).map_err(said)?;
            if output.status.success() {
                show_what_it_read(&output);
                self.note(Vec::new());
                return Ok(0);
            }
            last = self.said(&output);
            let blamed = self.blame(&last, &layout, &dropped, &mut files);
            if blamed.is_empty() {
                break;
            }
            self.log("repaired.log", &last);
            for (file, sites) in blamed {
                let known = files.get_mut(&file).and_then(Option::as_mut);
                let known: &mut Known = known.expect("what is blamed was read");
                let entry = dropped.entry(file.clone()).or_default();
                entry.0.clone_from(&known.plan.digest);
                entry.1.extend(sites);
                known.write(&self.state, &entry.1);
                put_in_place(&self.place.workspace.join(&file), &known.text)?;
            }
            self.state.keep_json(DROPPED, &dropped)?;
        }
        let first = self.said(first);
        self.log("refused.log", if last.is_empty() { &first } else { &last });
        let plain = self.plain().map_err(said)?;
        show_what_it_read(&plain);
        self.note(self.files_of_the_plain());
        Ok(plain.status.code().unwrap_or(1))
    }

    /// The errors in what a compiler wrote, as GCC would put them.
    fn said(&self, output: &Output) -> String {
        let errors = String::from_utf8_lossy(&output.stderr);
        if self.cl.is_none() {
            return errors.into_owned();
        }
        let more = String::from_utf8_lossy(&output.stdout);
        cpp_msvc::as_gcc(&format!("{more}\n{errors}"))
    }

    /// Keeps the first error in what a compiler `said`, for whoever wants to
    /// know why a probe is missing.
    fn log(&self, name: &str, said: &str) {
        let refusal = said.lines().find(|line| line.contains("error"));
        // fault-site: cpp-compiler.repair.refused
        let _ = fs::open_with(
            std::fs::OpenOptions::new().create(true).append(true),
            self.state.0.join(name),
        )
        .and_then(|mut file| {
            let source = self.asked.source().display();
            writeln!(file, "{source}: {}", refusal.unwrap_or(said))
        });
    }

    /// The project's files that [`Self::plain`] compiles.
    fn files_of_the_plain(&self) -> Vec<String> {
        const ALONE: [&str; 4] = ["-c", "-MD", "-MMD", "-MP"];
        const WITH_A_FILE: [&str; 4] = ["-MF", "-MQ", "-MT", "-o"];
        let local = |path: &str| {
            let path = absolute(Path::new(path));
            let local = path.strip_prefix(&self.place.root).ok()?;
            Some(local.to_string_lossy().replace('\\', "/"))
        };
        if self.cl.is_some() {
            // It writes nothing then but the names of what it reads.
            let more = ["/Zs", "/showIncludes"].map(OsString::from);
            let arguments = more.into_iter().chain(self.plain_arguments());
            let told = self.command(arguments).launch_output();
            let told = told.map(|output| [output.stdout, output.stderr].concat());
            let told = String::from_utf8_lossy(&told.unwrap_or_default()).into_owned();
            let source = self.asked.source().to_string_lossy().into_owned();
            let own = local(&source).or_else(|| {
                let path = absolute(Path::new(&source));
                let path = path.strip_prefix(&self.place.workspace).ok()?;
                Some(path.to_string_lossy().replace('\\', "/"))
            });
            return own
                .into_iter()
                .chain(cpp_msvc::included(&told).filter_map(local))
                .collect();
        }
        let mut arguments = Vec::new();
        let mut given = self.plain_arguments().into_iter();
        while let Some(argument) = given.next() {
            let text = argument.to_string_lossy();
            if WITH_A_FILE.iter().any(|option| *option == text) {
                given.next();
            } else if !ALONE.iter().any(|option| *option == text) {
                arguments.push(argument);
            }
        }
        arguments.push("-MM".into());
        let mut command = self.command(arguments.into_iter());
        let rule = command.stdout(Stdio::piped()).launch_output();
        let rule = rule.map(|output| output.stdout).unwrap_or_default();
        let rule = String::from_utf8_lossy(&rule).replace("\\\n", " ");
        let read = words(&rule).into_iter();
        read.filter_map(|word| local(&word.to_string_lossy()))
            .collect()
    }

    /// Compiles what the author wrote: the project's own files, but for what
    /// a build made in the copy.
    fn plain(&self) -> std::io::Result<Output> {
        let arguments = self.plain_arguments();
        self.command(arguments.into_iter()).launch_output()
    }

    fn plain_arguments(&self) -> Vec<OsString> {
        let of_a_build = |local: &Path| {
            let builds = self.place.builds.iter();
            builds
                .filter(|build| !build.is_empty())
                .any(|build| local.starts_with(build))
        };
        let own = |path: &Path| {
            let path = absolute(path);
            let local = path.strip_prefix(&self.place.workspace).ok()?;
            let own = self.place.root.join(local);
            (!of_a_build(local) && own.exists()).then_some(own)
        };
        let directories = match self.cl {
            Some(_) => &cpp_msvc::DIRECTORIES[..],
            None => &DIRECTORIES,
        };
        let beside_it = if self.cl.is_some() { "/I" } else { "-iquote" };
        let mut arguments = Vec::new();
        let mut directory = None;
        // After `--` all is files.
        let mut files_from = None;
        for (index, argument) in self.asked.arguments.iter().enumerate() {
            if self.cl.is_some() && cpp_msvc::is_left_out(argument) {
                continue;
            }
            let text = argument.to_string_lossy();
            if let Some(option) = directory.take() {
                if let Some(own) = own(Path::new(argument)) {
                    arguments.extend([own.into_os_string(), OsString::from(option)]);
                }
                arguments.push(argument.clone());
                continue;
            }
            directory = directories.iter().find(|option| **option == text);
            if text == "--" {
                files_from = files_from.or(Some(arguments.len()));
            }
            if self.asked.sources.contains(&index) {
                let source = Path::new(argument);
                let beside = source.parent().unwrap_or(source);
                let beside = [beside_it.into(), absolute(beside).into_os_string()];
                let at = files_from.unwrap_or(arguments.len());
                files_from = files_from.map(|at| at + beside.len());
                arguments.splice(at..at, beside);
                let own = own(source).map(PathBuf::into_os_string);
                arguments.push(own.unwrap_or_else(|| argument.clone()));
                continue;
            }
            let together = directories.iter().find_map(|option| {
                let path = text.strip_prefix(option)?;
                let own = own(Path::new(path)).filter(|_| !path.is_empty())?;
                Some([OsString::from(option), own.into_os_string()])
            });
            arguments.extend(together.into_iter().flatten());
            arguments.push(argument.clone());
        }
        arguments
    }

    /// Writes down what is in the objects that were written. What cannot be
    /// read has no marks, and what is in it counts as never compiled.
    fn note(&self, plain: Vec<String>) {
        let sources = self.asked.sources.iter();
        let sources = sources.map(|index| {
            let source = absolute(Path::new(&self.asked.arguments[*index]));
            let local = source.strip_prefix(&self.place.workspace);
            local
                .unwrap_or(&source)
                .to_string_lossy()
                .replace('\\', "/")
        });
        // A program of several files is one object.
        let mut sources = sources.collect::<Vec<_>>().into_iter();
        let first = sources.next().unwrap_or_default();
        let sources = std::iter::once(first.clone()).chain(sources);
        let sources = sources.chain(std::iter::repeat(first));
        let layout = self.state.json::<Layout>("layout.json");
        let digests = self.state.json::<BTreeMap<String, String>>("digests.json");
        let firsts = layout.files.iter();
        let firsts = firsts.map(|(file, (first, kept))| (*first, *kept, file));
        let mut firsts = firsts.collect::<Vec<_>>();
        firsts.sort_unstable();
        for (object, source) in self.asked.outputs().into_iter().zip(sources) {
            // fault-site: cpp-compiler.note.read
            let mut bytes = fs::read(&object).unwrap_or_default();
            let mut compiled = Compiled {
                source,
                object,
                files: BTreeMap::new(),
                plain: plain.clone(),
                by_region: false,
            };
            let marks = marks(&mut bytes, self.cl == Some(Cl::Microsoft));
            if self.cl == Some(Cl::Microsoft) && !marks.is_empty() {
                // The linker need not read them again.
                let _ = fs::write(&compiled.object, &bytes);
            }
            for mark in marks {
                if mark == cpp_msvc::BY_REGION {
                    compiled.by_region = true;
                    continue;
                }
                let place = firsts.partition_point(|(first, ..)| *first <= mark);
                let Some((first, kept, file)) = firsts[..place].last() else {
                    continue;
                };
                if mark - first < *kept
                    && let Some(digest) = digests.get(*file)
                {
                    let entry = compiled.files.entry((*file).clone());
                    let entry = entry.or_insert_with(|| (digest.clone(), Vec::new()));
                    entry.1.push(mark - first);
                }
            }
            let name = crate::cpp_project::digest(compiled.object.as_os_str().as_encoded_bytes());
            let _ = self
                .state
                .keep_json(&format!("marks/{name}.json"), &compiled);
        }
    }

    /// The probes in what GCC says it was evaluating, by the file they are in.
    fn named(
        &self,
        text: &str,
        dropped: &Dropped,
        files: &mut BTreeMap<String, Option<Known>>,
    ) -> BTreeMap<String, BTreeSet<u32>> {
        let mut found = BTreeMap::new();
        let names = evaluated(text);
        if names.is_empty() {
            return found;
        }
        for file in self.files_of_the_plain() {
            let known = files
                .entry(file.clone())
                .or_insert_with(|| Known::read(&self.state, &file, dropped));
            let sites = known.as_ref().map(|known| known.of(&names));
            if let Some(sites) = sites.filter(|sites| !sites.is_empty()) {
                found.insert(file, sites);
            }
        }
        found
    }

    /// What the errors in `text` point at, by file.
    fn blame(
        &self,
        text: &str,
        layout: &Layout,
        dropped: &Dropped,
        files: &mut BTreeMap<String, Option<Known>>,
    ) -> BTreeMap<String, BTreeSet<u32>> {
        let mut places = Vec::new();
        for line in text.lines() {
            // `file:line:column: error: …`, and a file may be `C:\a.c`.
            let Some((place, said)) = line.split_once(": ") else {
                continue;
            };
            let mut parts = place.rsplitn(3, ':');
            let (Some(column), Some(row), Some(path)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let (Ok(column), Ok(row)) = (column.parse::<usize>(), row.parse::<usize>()) else {
                continue;
            };
            let path = absolute(Path::new(path));
            let Ok(local) = path.strip_prefix(&self.place.workspace) else {
                continue;
            };
            let local = local.to_string_lossy().replace('\\', "/");
            if !layout.files.contains_key(&local) {
                continue;
            }
            // Where a template is used says nothing of what is wrong in it.
            if said.ends_with(" requested here") || said.contains(" required from ") {
                continue;
            }
            let error = said.starts_with("error") || said.starts_with("fatal error");
            places.push((error, local, row, column));
        }
        let mut found = self.named(text, dropped, files);
        if !found.is_empty() {
            return found;
        }
        // What errors point into, then what the notes beside them do, and only
        // then what is near, and at last all of a file that has any.
        for (errors, reach) in [
            (true, Reach::Exact),
            (false, Reach::Exact),
            (true, Reach::PutIn),
            (true, Reach::Near(0)),
            (false, Reach::Near(0)),
            (true, Reach::Near(2)),
            (true, Reach::Near(8)),
            (true, Reach::Near(usize::MAX)),
        ] {
            for (_, file, row, column) in places.iter().filter(|place| place.0 == errors) {
                let known = files
                    .entry(file.clone())
                    .or_insert_with(|| Known::read(&self.state, file, dropped));
                let Some(known) = known else {
                    continue;
                };
                let sites = known.around(*row, *column, reach);
                if !sites.is_empty() {
                    found.entry(file.clone()).or_default().extend(sites);
                }
            }
            if !found.is_empty() {
                break;
            }
        }
        found
    }
}

/// The function GCC was evaluating at each probe it refused, and each
/// `constexpr` one it finds to hold too much, with whether it is one. Before
/// 14 it says no more of where the first is, and never of the second.
fn evaluated(text: &str) -> BTreeSet<(bool, String)> {
    let mut names = BTreeSet::new();
    let mut last = None;
    for line in text.lines() {
        if let Some((_, said)) = line.split_once(" expansion of ") {
            last = called(said);
        } else if line.contains("error: ") && line.contains("__scv_h") {
            names.extend(last.clone().map(|name| (false, name)));
        } else if let Some((_, said)) = line.split_once("error: body of ") {
            let said = said.split_once(" not a return-statement");
            let name = said.and_then(|(function, _)| called(function));
            names.extend(name.map(|name| (true, name)));
        }
    }
    names
}

/// The last part of the name of what is called in `‘a.A::f<int>(1)’`.
fn called(said: &str) -> Option<String> {
    let said = said.split(" [with ").next()?;
    let before = |text: &str, open: char, close: char| {
        let mut depth = 0_usize;
        text.char_indices().rev().find_map(|(at, letter)| {
            depth += usize::from(letter == close);
            let opens = depth > 0 && letter == open;
            depth -= usize::from(opens);
            (opens && depth == 0).then(|| text[..at].to_owned())
        })
    };
    let mut name = before(said, '(', ')')?;
    if name.ends_with('>') {
        name = before(&name, '<', '>')?;
    }
    let part = name.rsplit(|letter: char| !letter.is_alphanumeric() && letter != '_');
    let part = part.into_iter().next()?;
    (!part.is_empty()).then(|| part.to_owned())
}

/// A rewritten file, and where in it is what.
struct Known {
    source: Vec<u8>,
    plan: Plan,
    text: Vec<u8>,
    marks: Vec<Mark>,
    lines: Vec<Line>,
}

/// Which places an error may mean, from the surest on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// The one it gives, in what the author wrote.
    Exact,
    /// The one it gives, in a line that was put in.
    PutIn,
    /// All within so many lines, but for what says which regions are compiled.
    Near(usize),
}

/// A line of the text: the number the compiler gives it, where it begins and
/// ends, and whether it was put in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    row: usize,
    start: usize,
    end: usize,
    put_in: bool,
}

/// The lines of `text`. A `#line` numbers the next, and those
/// before it that go beyond that number were put in with it.
fn numbered(text: &[u8]) -> Vec<Line> {
    let mut lines = Vec::<Line>::new();
    let mut row = 1;
    let mut start = 0;
    while start < text.len() {
        let end = memchr::memchr(b'\n', &text[start..]);
        let end = end.map_or(text.len(), |length| start + length + 1);
        lines.push(Line {
            row,
            start,
            end,
            put_in: false,
        });
        let line = String::from_utf8_lossy(&text[start..end]);
        let next = line.strip_prefix("#line ");
        let next = next.and_then(|number| number.trim_end().parse::<usize>().ok());
        if let Some(next) = next {
            let put_in = lines.iter_mut().rev().take_while(|line| line.row > next);
            put_in.for_each(|line| line.put_in = true);
        }
        row = next.unwrap_or(row + 1);
        start = end;
    }
    lines
}

impl Known {
    fn read(state: &State, file: &str, dropped: &Dropped) -> Option<Self> {
        // fault-site: cpp-compiler.known.read
        let source = fs::read(state.original(file)).ok()?;
        let mut known = Self {
            source,
            plan: state.plan(file)?,
            text: Vec::new(),
            marks: Vec::new(),
            lines: Vec::new(),
        };
        let none = BTreeSet::new();
        let without = dropped.get(file).map_or(&none, |(_, sites)| sites);
        known.write(state, without);
        Some(known)
    }

    fn write(&mut self, state: &State, dropped: &BTreeSet<u32>) {
        let (mut written, begins) = state.text(&self.source, &self.plan, dropped);
        // The file itself begins behind the runtime.
        self.lines = numbered(&written.text[begins..]);
        for line in &mut self.lines {
            line.start += begins;
            line.end += begins;
        }
        for mark in &mut written.marks {
            mark.start += begins;
            mark.end += begins;
        }
        self.text = written.text;
        self.marks = written.marks;
    }

    /// The probes there still are in the functions of these names.
    fn of(&self, names: &BTreeSet<(bool, String)>) -> BTreeSet<u32> {
        let functions = self.plan.functions.iter();
        let functions = functions.filter(|(name, ..)| names.contains(name));
        let functions = functions.collect::<Vec<_>>();
        let there = self.marks.iter().map(|mark| mark.site);
        let there = there.collect::<BTreeSet<_>>();
        let sites = self.plan.edits.iter().map(Edit::site);
        let sites = sites.filter(|(at, site)| {
            let mut functions = functions.iter();
            functions.any(|(_, start, end)| start < at && at < end) && there.contains(site)
        });
        sites.map(|(_, site)| site).collect()
    }

    /// The smallest probe around a place, or every one near it.
    fn around(&self, row: usize, column: usize, reach: Reach) -> BTreeSet<u32> {
        let near = match reach {
            Reach::Near(near) => near,
            _ => 0,
        };
        let put_in = reach == Reach::PutIn;
        let lines = self.lines.iter();
        // One line of the author's may be several of the text's.
        let lines = lines.filter(|line| line.put_in == put_in && line.row.abs_diff(row) <= near);
        let lines = lines.collect::<Vec<_>>();
        let marks = self.marks.iter();
        if matches!(reach, Reach::Near(_)) {
            let near = marks.filter(|mark| {
                let says_what = b"__SCV_MARK(";
                let text = &self.text[mark.start..mark.end];
                let mut lines = lines.iter();
                lines.any(|line| mark.start < line.end && mark.end > line.start)
                    && memchr::memmem::find(text, says_what).is_none()
            });
            return near.map(|mark| mark.site).collect();
        }
        let around = marks.filter(|mark| {
            let mut places = lines
                .iter()
                .map(|line| (line.start + column.saturating_sub(1)).min(line.end));
            places.any(|at| mark.start <= at && at < mark.end)
        });
        let smallest = around.min_by_key(|mark| mark.end - mark.start);
        smallest.into_iter().map(|mark| mark.site).collect()
    }
}

/// Writes a file as if it had not changed: a build that goes on now compiles
/// nothing again for it.
fn put_in_place(path: &Path, text: &[u8]) -> Result<(), String> {
    let before = fs::metadata(path).and_then(|metadata| metadata.modified());
    replace(path, text)?;
    if let Ok(before) = before {
        let options = std::fs::OpenOptions::new().write(true).to_owned();
        let _ = fs::open_with(&options, path).and_then(|file| file.set_modified(before));
    }
    Ok(())
}

fn show(output: &Output) {
    let _ = std::io::stdout().write_all(&output.stdout);
    let _ = std::io::stderr().write_all(&output.stderr);
}

/// A build finds out there which headers a file is made of.
fn show_what_it_read(output: &Output) {
    let _ = std::io::stdout().write_all(&output.stdout);
}

/// The numbers a compiler left in an object file. Those `among_directives`
/// are taken out of there.
fn marks(bytes: &mut [u8], among_directives: bool) -> Vec<u32> {
    let Ok(file) = object::File::parse(&*bytes) else {
        return Vec::new();
    };
    // What an assembler for Windows, or a template, has a name for.
    let of_windows = matches!(
        file.format(),
        object::BinaryFormat::Coff | object::BinaryFormat::Pe
    );
    let symbols = file.symbols().filter(|_| of_windows);
    let named = symbols.filter_map(|symbol| cpp_msvc::site(symbol.name().ok()?.as_bytes()));
    let named = named.collect::<Vec<_>>();
    if among_directives {
        let directives = file.section_by_name(".drectve");
        let range = directives.and_then(|section| section.file_range());
        let range = range.map(|(start, size)| start as usize..(start + size) as usize);
        let Some(text) = range.and_then(|range| bytes.get_mut(range)) else {
            return Vec::new();
        };
        let found = cpp_msvc::marks(text);
        for (_, word) in &found {
            text[word.clone()].fill(b' ');
        }
        let mut marks = found.into_iter().map(|(mark, _)| mark).collect::<Vec<_>>();
        marks.extend(named);
        marks.sort_unstable();
        marks.dedup();
        return marks;
    }
    let sections = file.sections();
    let ours = sections.filter(|section| matches!(section.name(), Ok(".scv" | "__scv")));
    let mut marks = ours
        .filter_map(|section| section.data().ok())
        .flat_map(|data| data.as_chunks::<4>().0)
        .map(|number| u32::from_le_bytes(*number))
        .chain(named)
        .collect::<Vec<_>>();
    marks.sort_unstable();
    marks.dedup();
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(words: &[&str]) -> Asked {
        Asked::of(&words.iter().map(OsString::from).collect::<Vec<_>>(), None)
    }

    #[test]
    fn a_response_file_s_words_are_read_as_a_compiler_reads_them() {
        for (text, expected) in [
            ("-c a.c\n-o a.o", vec!["-c", "a.c", "-o", "a.o"]),
            (r#""a b.c" 'c "d'"#, vec!["a b.c", "c \"d"]),
            (r"a\ b\\c", vec!["a b\\c"]),
            (r#"-DX="" """#, vec!["-DX=", ""]),
            ("  ", vec![]),
        ] {
            assert_eq!(words(text), expected, "{text}");
        }
    }

    #[test]
    fn a_program_and_its_objects_are_where_the_compiler_leaves_them() {
        let program = |name: Option<&str>, on_windows| {
            let program = program_of(name.map(PathBuf::from), on_windows);
            program.to_string_lossy().into_owned()
        };
        assert_eq!(program(Some("t"), true), "t.exe");
        assert_eq!(program(Some("t.bin"), true), "t.bin");
        assert_eq!(program(Some("t"), false), "t");
        assert_eq!(program(None, true), "a.exe");
        assert_eq!(program(None, false), "a.out");
        for (words, kept) in [
            (&["a.c", "/Fe:t.exe"][..], true),
            (&["/c", "a.c"], false),
            (&["a.c", "/Foout/"], false),
            // One would take the other's place.
            (&["x/a.c", "y/a.c"], false),
        ] {
            let given = words.iter().map(OsString::from).collect::<Vec<_>>();
            let first = |cl| Asked::of(&given, Some(cl)).arguments[0].clone();
            assert_eq!(first(Cl::Clang) == "/Fo./", kept, "{words:?}");
            assert_eq!(first(Cl::Microsoft), words[0]);
        }
    }

    /// clang-cl takes all after `--` for files, a directory's option too.
    #[test]
    fn what_the_author_wrote_is_compiled_with_no_option_among_the_files() {
        let compile = |given: &[&str]| {
            let given = given.iter().map(OsString::from).collect::<Vec<_>>();
            let compile = Compile {
                state: State(PathBuf::new()),
                place: Place::default(),
                compiler: PathBuf::new(),
                cl: Some(Cl::Clang),
                asked: Asked::of(&given, Some(Cl::Clang)),
            };
            compile.plain_arguments()
        };
        let here = absolute(Path::new("a.c"));
        let here = here.parent().unwrap().as_os_str();
        let words = |words: [&str; 7]| {
            let words = words.map(|word| match word {
                "here" => here.to_owned(),
                word => word.into(),
            });
            words.to_vec()
        };
        assert_eq!(
            compile(&["-c", "--", "a.c", "b.c"]),
            [
                words(["-c", "/I", "here", "/I", "here", "--", "a.c"]),
                vec!["b.c".into()]
            ]
            .concat()
        );
        assert_eq!(
            compile(&["a.c", "b.c", "-c"]),
            words(["/I", "here", "a.c", "/I", "here", "b.c", "-c"])
        );
    }

    #[test]
    fn what_a_compiler_is_asked_is_known_by_its_arguments() {
        for (words, compiles, sources, outputs) in [
            (&["-c", "a.c", "-o", "a.o"][..], true, 1, vec!["a.o"]),
            (&["-c", "a.c", "-oa.o"], true, 1, vec!["a.o"]),
            (&["-c", "x/a.cpp", "b.cc"], true, 2, vec!["a.o", "b.o"]),
            (&["a.c", "b.o"], true, 1, vec!["a.out"]),
            (&["a.o", "b.o", "-o", "a"], false, 0, vec!["a"]),
            (&["-E", "a.c"], false, 1, vec!["a.out"]),
            (&["-MM", "a.c"], false, 1, vec!["a.out"]),
            (&["-x", "c++", "-c", "a.inc"], true, 1, vec!["a.o"]),
            (&["-xassembler", "-c", "a.c"], false, 0, vec![]),
            (&["-include", "a.c", "-c", "b.c"], true, 1, vec!["b.o"]),
            (&["--version"], false, 0, vec!["a.out"]),
            (&["-MF", "a.c", "-MD", "-c", "b.c"], true, 1, vec!["b.o"]),
        ] {
            let asked = asked(words);
            assert_eq!(asked.compiles, compiles, "{words:?}");
            assert_eq!(asked.sources.len(), sources, "{words:?}");
            let names = asked.outputs().into_iter();
            let names = names.map(|path| path.file_name().unwrap().to_owned());
            let outputs = outputs.into_iter().map(|name| match name {
                "a" => program_of(Some(name.into()), cfg!(windows)),
                "a.out" => program_of(None, cfg!(windows)),
                name => name.into(),
            });
            assert_eq!(
                names.collect::<Vec<_>>(),
                outputs.collect::<Vec<_>>(),
                "{words:?}"
            );
        }
        let place = Place {
            workspace: std::env::current_dir().unwrap(),
            ..Place::default()
        };
        for (source, check) in [
            ("a.c", false),
            ("conftest.c", true),
            ("CMakeFiles/CMakeTmp/a.c", true),
            ("../a.c", true),
        ] {
            assert_eq!(asked(&["-c", source]).is_a_check(&place), check, "{source}");
        }
    }

    #[test]
    fn a_function_s_name_is_taken_from_what_gcc_says_of_a_call() {
        for (said, name) in [
            ("‘five()’", Some("five")),
            ("'a.A::f<int>(g(1), (2))'", Some("f")),
            ("‘n::max<A<3>, T>(1) [with T = int (*)(int)]’", Some("max")),
            ("‘((const A*)this)->A::size()’", Some("size")),
            ("‘a.A::operator+(b)’", None),
            ("‘five’", None),
        ] {
            assert_eq!(called(said).as_deref(), name, "{said}");
        }
        let said = concat!(
            "a.cc:14:25:   in ‘constexpr’ expansion of ‘outer()’\n",
            "a.cc:14:25:   in ‘constexpr’ expansion of ‘five()’\n",
            "a.cc:14:30: error: modification of ‘__scv_h’ is not a constant expression\n",
            "a.cc:15:25:   in ‘constexpr’ expansion of ‘six()’\n",
            "a.cc:15:30: error: division by zero\n",
            "a.cc:19:1: error: body of ‘constexpr’ function ‘constexpr T N::seven(T) ",
            "[with T = int]’ not a return-statement\n",
        );
        let names = [(false, "five".to_owned()), (true, "seven".to_owned())];
        assert_eq!(evaluated(said), names.into());
    }

    #[test]
    fn compilers_go_by_many_names() {
        let directory = tempfile::tempdir().unwrap();
        for name in [
            "gcc-14",
            "x86_64-linux-gnu-g++",
            "arm-none-eabi-gcc-9.2",
            "clang-tidy",
            "clang-format-18",
            "gcc-ar",
            "python3-12",
        ] {
            std::fs::write(directory.path().join(name), "").unwrap();
        }
        let names = compiler_names(directory.path().as_os_str());
        let odd = names.iter().filter(|name| name.contains('-'));
        assert_eq!(
            odd.collect::<Vec<_>>(),
            [
                "arm-none-eabi-gcc-9.2",
                "clang-cl",
                "gcc-14",
                "x86_64-linux-gnu-g++"
            ]
        );
        assert!(names.contains("c++") && names.contains("ccache"));
    }

    #[test]
    fn lines_are_numbered_as_the_compiler_numbers_them() {
        let text = b"a\nb\n#if X\n#endif\n#line 2\n rest\nc";
        let lines = numbered(text);
        let lines = lines
            .into_iter()
            .map(|line| (line.row, line.put_in, &text[line.start..line.end]));
        assert_eq!(
            lines.collect::<Vec<_>>(),
            [
                (1, false, &b"a\n"[..]),
                (2, false, b"b\n"),
                (3, true, b"#if X\n"),
                (4, true, b"#endif\n"),
                (5, true, b"#line 2\n"),
                (2, false, b" rest\n"),
                (3, false, b"c")
            ]
        );
    }

    #[test]
    fn marks_among_directives_are_taken_out_of_an_object() {
        // An object for x64 of one section, as `cl` writes it.
        let object = |name: &[u8; 8], data: &[u8]| {
            let mut bytes = vec![0x64, 0x86, 1, 0];
            bytes.resize(20, 0);
            bytes.extend(name);
            bytes.extend([0; 8]);
            bytes.extend((data.len() as u32).to_le_bytes());
            bytes.extend(60_u32.to_le_bytes());
            bytes.resize(60, 0);
            bytes.extend(data);
            bytes
        };
        let theirs = r#"/DEFAULTLIB:"LIBCMT" "#;
        let ours = r#"/FAILIFMISMATCH:"scv7=1" /FAILIFMISMATCH:"scv3=1" /FAILIFMISMATCH:"scv7=1" "#;
        let mut bytes = object(b".drectve", format!("{theirs}{ours}").as_bytes());
        let length = bytes.len();
        assert_eq!(marks(&mut bytes, true), [3, 7]);
        assert_eq!(bytes.len(), length);
        let left = String::from_utf8(bytes[60..].to_vec()).unwrap();
        assert_eq!(left.trim_end(), theirs.trim_end());
        assert!(marks(&mut bytes, true).is_empty());
        // One with nothing for the linker.
        assert!(marks(&mut object(b".text\0\0\0", b"x"), true).is_empty());
    }

    #[test]
    fn nothing_that_is_no_object_has_marks() {
        assert!(marks(&mut [], false).is_empty());
        assert!(marks(&mut b"no object".to_owned(), true).is_empty());
    }
}
