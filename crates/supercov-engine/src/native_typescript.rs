//! TypeScript's compiler from version 7 on, which is a native program.
//!
//! The one before it runs in Node, where the preload has it check each file
//! as its author wrote it and print the code of the copy (typeChecks.cjs). A
//! native program can be handed neither. It read the instrumented files, which
//! say `@ts-nocheck`: a type error in one went unseen, and `tsc && node --test
//! dist` passed where the command alone fails.
//!
//! So its launcher starts this binary instead (runnerEntry.cjs), and the
//! compiler runs in a view of the copy that has every file as its author wrote
//! it (`source_view`). What it says there, its exit status and its
//! declarations are the command's. The code of a measured file is the copy's:
//! each project it put out code of is compiled once more, in the copy, for its
//! code alone and with nothing checked.

use crate::ant_build::normalized;
use crate::dependents::{Dependents, is_store};
use crate::fault_fs as fs;
use crate::fault_process::{Launch, Reap};
use crate::javascript_frontend::{authored_path, rewritten_files};
use crate::lifecycle::{Held, take_lock};
use crate::source_view::{
    Place, copy_file, current_source, link_file, mirror, point, remove, status,
};
use crate::threads::both;
use crate::typescript_imports::json;
use crate::workspace::{
    canonicalize_simplified, give_time, is_generated, keep_time, pathdiff, records_of_builds,
    records_outside, resolves_to_nothing, unfold_links_to,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// The hidden command the launcher starts instead of the compiler:
/// `supercov __typescript <compiler> <arguments>`.
pub const NATIVE_TYPESCRIPT_COMMAND: &str = "__typescript";

/// Runs `compiler`, a native `tsc`, with `arguments` as the command would
/// have it run, and returns its exit status. Outside the copy of a run it
/// runs where it was started.
pub fn run_native_typescript(compiler: &Path, arguments: &[OsString]) -> i32 {
    run(
        compiler,
        arguments,
        std::env::current_dir(),
        &std::env::vars_os().collect::<Vec<_>>(),
        io::stdout().is_terminal(),
        &mut io::stdout(),
    )
}

/// What the arguments ask of the compiler, where it decides how it is run.
#[derive(Debug, Default, PartialEq)]
struct Asked {
    /// `-b`: the projects named, and those they refer to.
    builds: bool,
    /// Something else than to compile or check once.
    other: bool,
    /// `--ignoreConfig`: only files.
    alone: bool,
    /// What `-p` or, for a build, anything that is no option names. Of the
    /// values of other options among them none leads to a configuration.
    named: Vec<PathBuf>,
    /// The options given that `options` reads, over a configuration's.
    given: Map<String, Value>,
    /// Those of a build that change its code, as they are given.
    code: Vec<OsString>,
}

impl Asked {
    /// `directory` is where the compiler is started.
    fn by(arguments: &[OsString], directory: &Path) -> Self {
        // In any case, and after one dash or two.
        let option = |argument: &OsString| {
            let option = argument.to_str()?.strip_prefix('-')?;
            let option = option.strip_prefix('-').unwrap_or(option);
            Some(option.to_ascii_lowercase())
        };
        let first = arguments.first().and_then(option);
        let mut asked = Self {
            builds: matches!(first.as_deref(), Some("b" | "build")),
            ..Self::default()
        };
        let mut rest = arguments.iter().peekable();
        while let Some(argument) = rest.next() {
            let Some(option) = option(argument) else {
                // `@file` has more of them.
                asked.other |= argument.to_string_lossy().starts_with('@');
                if asked.builds {
                    asked.named.push(argument.into());
                }
                continue;
            };
            // `--watch false`.
            let on = rest.peek().is_none_or(|value| *value != "false");
            let named = |options: &[&'static str]| {
                let mut options = options.iter();
                options
                    .find(|name| name.eq_ignore_ascii_case(&option))
                    .copied()
            };
            if let Some(name) = named(&SWITCHES) {
                asked.given.insert(name.into(), on.into());
            } else if let Some(name) = named(&PATHS) {
                let path = rest.next().map(|path| normalized(&directory.join(path)));
                let path = path.map(|path| path.to_string_lossy().into());
                asked.given.insert(name.into(), path.unwrap_or_default());
            } else {
                match (&*option, asked.builds) {
                    ("p" | "project", false) => asked.named.extend(rest.next().map(PathBuf::from)),
                    ("ignoreconfig", _) => asked.alone = on,
                    ("jsx", false) => {
                        asked.given.insert("jsx".into(), Value::Null);
                    }
                    ("sourcemap" | "inlinesourcemap", true) => {
                        let value = if on { "true" } else { "false" };
                        asked.code.extend([argument.clone(), value.into()]);
                    }
                    (
                        "watch" | "w" | "lsp" | "api" | "all" | "help" | "h" | "?" | "init"
                        | "showconfig" | "listfilesonly" | "clean",
                        _,
                    )
                    | ("dry" | "d", true)
                    | ("version" | "v", false) => asked.other |= on,
                    _ => {}
                }
            }
        }
        asked
    }
}

/// The options that are paths, and say where the compiler has its notes.
const PATHS: [&str; 3] = ["outDir", "rootDir", "tsBuildInfoFile"];

/// Those that are on or off, of the ones read here.
const SWITCHES: [&str; 6] = [
    "noEmit",
    "listEmittedFiles",
    "pretty",
    "isolatedModules",
    "verbatimModuleSyntax",
    "emitDecoratorMetadata",
];

/// A project the compiler goes by, in the copy.
#[derive(Debug, PartialEq)]
struct Project {
    /// Its configuration, by the path in the copy's directory. None is for
    /// files that the arguments name.
    file: Option<PathBuf>,
    options: Map<String, Value>,
    /// Where it has notes for the next time (`.tsbuildinfo`), if it has any,
    /// and that is in the copy's directory.
    notes: Option<PathBuf>,
}

impl Project {
    fn on(&self, option: &str) -> Option<bool> {
        self.options.get(option)?.as_bool()
    }

    /// Whether it puts out nothing but notes.
    fn checks(&self) -> bool {
        self.on("noEmit") == Some(true)
    }

    /// Whether the code of each file is the same without what the file
    /// imports. It is where its imports stay as they are written, and where
    /// it is for a compiler that sees one file at a time, but that an import
    /// of React is left out if JSX finds a runtime of its own. What decorators
    /// are told of a type depends on what the type is.
    fn stands_alone(&self) -> bool {
        let on = |option| self.on(option) == Some(true);
        let isolated = on("isolatedModules") && !self.options.contains_key("jsx");
        (on("verbatimModuleSyntax") || isolated) && !on("emitDecoratorMetadata")
    }
}

/// The configuration that is, or is in, what is at `path`, by the real path
/// of its directory.
fn configuration(path: &Path) -> Option<PathBuf> {
    let file = if path.is_dir() {
        path.join("tsconfig.json")
    } else {
        path.to_owned()
    };
    let directory = canonicalize_simplified(file.parent()?).ok()?;
    file.is_file()
        .then(|| directory.join(file.file_name().expect("it is a file")))
}

/// What `value` says, one text or a list of them.
fn texts(value: Option<&Value>) -> Vec<&str> {
    let one = std::slice::from_ref;
    let values = value.map(|value| value.as_array().map_or(one(value), Vec::as_slice));
    let texts = values.unwrap_or_default().iter();
    texts.filter_map(Value::as_str).collect()
}

/// The configuration that one in `directory` extends by `name`: a file, or
/// one of a package's.
fn extended(directory: &Path, name: &str) -> Option<PathBuf> {
    let file = |path: PathBuf| {
        let path = normalized(&path);
        let mut named = path.clone().into_os_string();
        named.push(".json");
        let inside = path.join("tsconfig.json");
        [path, named.into(), inside]
            .into_iter()
            .find(|path| path.is_file())
    };
    if name.starts_with('.') || Path::new(name).is_absolute() {
        return file(directory.join(name));
    }
    directory
        .ancestors()
        .find_map(|directory| file(directory.join("node_modules").join(name)))
}

/// The compiler options of `config`, the last of `chain`, with those it
/// extends. A path among them is given from the root; `${configDir}` in one is
/// the directory of the first of the chain, which all of them are for.
fn options(config: &Value, chain: &mut Vec<PathBuf>) -> Map<String, Value> {
    let directory = |file: &Path| file.parent().expect("a file is in a directory").to_owned();
    let own = directory(&chain[0]);
    let directory = directory(chain.last().expect("it is of one"));
    let mut options = Map::new();
    for parent in texts(config.get("extends")) {
        let parent = extended(&directory, parent).filter(|parent| !chain.contains(parent));
        if let Some(config) = parent.as_deref().and_then(json) {
            chain.extend(parent);
            options.extend(self::options(&config, chain));
            chain.pop();
        }
    }
    let said = config.get("compilerOptions").and_then(Value::as_object);
    for (name, value) in said.into_iter().flatten() {
        let path = value.as_str().filter(|_| PATHS.contains(&&**name));
        let path = path.map(|path| path.replace("${configDir}", &own.to_string_lossy()));
        let path = path.map(|path| normalized(&directory.join(path)).to_string_lossy().into());
        options.insert(name.clone(), path.unwrap_or_else(|| value.clone()));
    }
    options
}

/// Where the compiler keeps the notes of the project `file` configures, by
/// its `options`: as TypeScript's `getTsBuildInfoEmitOutputFilePath`.
fn notes_of(file: Option<&Path>, options: &Map<String, Value>) -> Option<PathBuf> {
    let path = |name: &str| options.get(name).and_then(Value::as_str).map(Path::new);
    if let Some(notes) = path("tsBuildInfoFile") {
        return Some(notes.to_owned());
    }
    let file = file?;
    let configuration = file.extension().is_some_and(|kind| kind == "json");
    let name = if configuration {
        file.with_extension("")
    } else {
        file.to_owned()
    };
    let name = match (path("outDir"), path("rootDir")) {
        (None, _) => name,
        (Some(out), None) => out.join(name.file_name().expect("a configuration has a name")),
        (Some(out), Some(root)) => normalized(&out.join(pathdiff(&root.join("file"), &name))),
    };
    let mut name = name.into_os_string();
    name.push(".tsbuildinfo");
    Some(name.into())
}

/// The projects in the copy's directory `copy` that the compiler goes by when
/// it is started in `directory`, there or below.
fn projects(asked: &Asked, copy: &Path, directory: &Path) -> Vec<Project> {
    let named = asked.named.iter().map(|path| directory.join(path));
    let mut named = named
        .filter_map(|path| configuration(&path))
        .collect::<Vec<_>>();
    if asked.named.is_empty() && !asked.alone {
        named.extend(directory.ancestors().find_map(configuration));
    } else if asked.builds && named.is_empty() {
        named.extend(configuration(directory));
    }
    let project = |file: Option<&Path>, mut options: Map<String, Value>| {
        options.extend(asked.given.clone());
        let notes = notes_of(file, &options);
        let notes = notes.and_then(|notes| Some(notes.strip_prefix(copy).ok()?.to_owned()));
        let below = |file: &Path| file.strip_prefix(copy).expect("it is below").to_owned();
        Project {
            file: file.map(below),
            options,
            notes,
        }
    };
    let mut seen = BTreeSet::new();
    let mut projects = Vec::new();
    if named.is_empty() {
        projects.push(project(None, Map::new()));
    }
    while let Some(file) = named.pop() {
        // One that a link leads to is the checkout's, and none of it is
        // measured: it is compiled where it is.
        if !file.starts_with(copy) || !seen.insert(file.clone()) {
            continue;
        }
        let config = json(&file).unwrap_or_default();
        let options = options(&config, &mut vec![file.clone()]);
        projects.push(project(Some(&file), options));
        if asked.builds {
            let references = config.get("references").and_then(Value::as_array);
            let paths = references.into_iter().flatten();
            let paths = paths.filter_map(|reference| reference.get("path")?.as_str());
            named.extend(paths.filter_map(|path| configuration(&file.with_file_name(path))));
        }
    }
    projects
}

/// The first view no other compiler works in, and what holds it for this one.
/// A command may check several projects at once.
fn free_view(first: &Place) -> (Place, Option<Held>) {
    let view = |number: u32| match number {
        1 => first.clone(),
        number => first.called(&format!("types.{number}")),
    };
    (1..=8)
        .find_map(|number| {
            let place = view(number);
            let held = take_lock(&place.lock(), false, || true).ok()??;
            Some((place, Some(held)))
        })
        // One of this process alone, where there are no locks.
        .unwrap_or_else(|| (view(std::process::id()), None))
}

/// Whether `file` is in `tree`, and neither a link nor behind one that leads
/// out of it.
fn lies_in(tree: &Path, file: &Path) -> bool {
    let real = |directory| canonicalize_simplified(directory).ok();
    let nearest = file.ancestors().skip(1).find_map(real);
    nearest.is_some_and(|directory| directory.starts_with(tree)) && fs::read_link(file).is_err()
}

/// Whether the compiler's output `file` is code.
fn is_code(file: &Path) -> bool {
    let name = file.to_string_lossy();
    let name = name.strip_suffix(".map").unwrap_or(&name);
    [".js", ".jsx", ".mjs", ".cjs"]
        .iter()
        .any(|code| name.ends_with(code))
}

/// Makes `to` all that the package at `from` is, so that it finds what it uses
/// from there.
fn whole(from: &Path, to: &Path) -> io::Result<()> {
    mirror(from, to, |entry, to| {
        let from = entry.path();
        // fault-site: native-typescript.whole.file-type
        let kind = fs::file_type(entry)?;
        if kind.is_symlink() {
            // fault-site: native-typescript.whole.link
            point(to, &fs::read_link(&from)?)?;
        } else if kind.is_dir() {
            whole(&from, to)?;
        } else {
            // fault-site: native-typescript.whole.file
            link_file(&from, to)?;
        }
        Ok(true)
    })
}

fn move_to(from: &Path, to: &Path) -> io::Result<()> {
    // fault-site: native-typescript.move-to.create-dir-all
    fs::create_dir_all(to.parent().expect("a file is in a directory"))?;
    // fault-site: native-typescript.move-to.rename
    fs::rename(from, to)
}

/// What tells the notes at `file` from others, and from the same written
/// again.
fn identity(file: &Path) -> Option<String> {
    let metadata = fs::metadata(file).ok()?;
    let written = metadata.modified().ok();
    Some(format!("{} {written:?}", metadata.len()))
}

/// The files that `said`, what the compiler writes on its output, names as
/// written. Each line goes to `pass` as it comes, with whether it names one.
fn written(said: impl Read, mut pass: impl FnMut(&str, bool)) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut said = BufReader::new(said);
    let mut line = Vec::new();
    while said.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
        let text = String::from_utf8_lossy(&line);
        let file = text.strip_prefix("TSFILE: ").map(str::trim_end);
        pass(&text, file.is_some());
        files.extend(file.map(PathBuf::from));
        line.clear();
    }
    files
}

/// One run of the compiler, and the view it works in.
struct Compile<'a> {
    compiler: &'a Path,
    arguments: &'a [OsString],
    asked: Asked,
    place: Place,
    /// The way from the view to the directory it was started in.
    local: PathBuf,
    projects: Vec<Project>,
    /// The project itself, or its copy where that is all there is.
    source: PathBuf,
    /// Where the notes of checks are kept for the next run, and when this one
    /// started, before any file was read for its copy.
    kept: Option<(PathBuf, SystemTime)>,
    /// Notes in the view that a build in this copy wrote.
    recorded: BTreeSet<PathBuf>,
}

/// A view as it is laid out.
struct Layout<'a> {
    compile: &'a Compile<'a>,
    workspace: PathBuf,
    /// The files that are as Supercov wrote them, by their path in the project.
    rewritten: BTreeSet<PathBuf>,
    /// The packages that the copy has whole, and the view too: any other is
    /// left where it is.
    dependents: Dependents,
    /// Where the compiler has notes, by the path in the copy's directory.
    notes: BTreeSet<&'a Path>,
    recorded: BTreeSet<PathBuf>,
}

impl Layout<'_> {
    /// The directory `local`, one of packages (`node_modules`, or a scope in
    /// it) or of the project's.
    fn directory(&mut self, local: &Path, packages: bool) -> io::Result<()> {
        let Place { copy, view, .. } = &self.compile.place;
        let (from, to) = (copy.join(local), view.join(local));
        mirror(&from, &to, |entry, to| {
            self.entry(entry, to, local, packages)
        })
    }

    /// Lays `entry` of the directory `local` out as `to`, and returns whether
    /// the view has it.
    fn entry(
        &mut self,
        entry: &fs::DirEntry,
        to: &Path,
        local: &Path,
        packages: bool,
    ) -> io::Result<bool> {
        let (from, path) = (entry.path(), local.join(entry.file_name()));
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // No compiler reads any of them.
        if name.starts_with(".supercov") || name == ".git" || name == ".bin" {
            return Ok(false);
        }
        // fault-site: native-typescript.layout.file-type
        let kind = fs::file_type(entry)?;
        if kind.is_symlink() {
            // fault-site: native-typescript.layout.read-link
            let target = fs::read_link(&from)?;
            let target = self.compile.place.in_view(target.as_os_str());
            // fault-site: native-typescript.layout.link
            point(to, Path::new(&target))?;
        } else if kind.is_dir()
            && packages
            && !(name.starts_with('@')
                || name == "node_modules"
                || is_generated(OsStr::new(&*name))
                || is_store(OsStr::new(&*name)))
        {
            // The first name is that of the tree the copy is laid out in.
            let local = path.components().skip(1).collect::<PathBuf>();
            if self.dependents.hold(&local) {
                whole(&from, to)?;
            } else {
                // fault-site: native-typescript.layout.package
                point(to, &from)?;
            }
        } else if kind.is_dir() {
            let packages = packages && !is_generated(OsStr::new(&*name));
            self.directory(&path, packages || name == "node_modules")?;
        } else if self.notes.contains(&*path) || name.contains("tsbuildinfo") {
            if !self.compile.wrote(&path) {
                return Ok(false);
            }
            // The compiler writes over them where they are.
            // fault-site: native-typescript.layout.notes
            copy_file(&from, to)?;
            // fault-site: native-typescript.layout.time
            keep_time(&from, to)?;
            self.recorded.insert(path);
        } else if kind.is_file() {
            // fault-site: native-typescript.layout.file
            link_file(self.authored(&path).as_deref().unwrap_or(&from), to)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// What the author wrote of the file at `path`, if Supercov changed it.
    fn authored(&self, path: &Path) -> Option<PathBuf> {
        let source = path.strip_prefix(&self.compile.place.project).ok()?;
        if !self.rewritten.contains(source) {
            return None;
        }
        let authored = current_source(&self.workspace, source);
        if !authored.is_file() {
            return None;
        }
        // `-b` goes by times first. By this one the notes of a check in the
        // last run are as old beside it as beside the author's own file.
        if authored == authored_path(&self.workspace, source) {
            let _ = keep_time(&self.compile.source.join(source), &authored);
        }
        Some(authored)
    }
}

fn run(
    compiler: &Path,
    arguments: &[OsString],
    directory: io::Result<PathBuf>,
    variables: &[(OsString, OsString)],
    terminal: bool,
    out: &mut impl Write,
) -> i32 {
    let variable = |name: &str| {
        let mut variables = variables.iter();
        let (_, value) = variables.find(|(variable, _)| variable == name)?;
        Some(value.clone())
    };
    let as_it_is = |command: &mut Command| status(command.args(arguments));
    let mut unchanged = Command::new(compiler);
    let Some((place, local)) = Place::of_program("types", directory, variable) else {
        return as_it_is(&mut unchanged);
    };
    let directory = place.copy.join(&local);
    unchanged.current_dir(&directory);
    let asked = Asked::by(arguments, &directory);
    if asked.other {
        return as_it_is(&mut unchanged);
    }
    let mut compile = Compile {
        compiler,
        arguments,
        projects: projects(&asked, &place.copy, &directory),
        asked,
        source: variable("SUPERCOV_SOURCE_PROJECT_ROOT")
            .map_or_else(|| place.workspace(), PathBuf::from),
        kept: kept(&place, variable),
        place,
        local,
        recorded: BTreeSet::new(),
    };
    // The build with every mutant behind a switch only has to put out what the
    // tests run, and is told to check nothing (runnerEntry.cjs).
    if variable("SUPERCOV_STRONG").is_some_and(|strong| strong == "1") {
        return compile.switched(|| as_it_is(&mut unchanged));
    }
    let started = Instant::now();
    let (place, _held) = free_view(&compile.place);
    compile.place = place;
    if let Err(error) = compile.lay_out() {
        eprintln!(
            "[supercov] {} checks the instrumented files: the project's source could not be laid out for it at {} ({error})",
            compiler.display(),
            compile.place.root().display()
        );
        return as_it_is(&mut unchanged);
    }
    let pretty = terminal && variable("NO_COLOR").is_none_or(|value| value.is_empty());
    let mut command = compile.in_view(pretty);
    compile
        .place
        .enter(&mut command, &compile.local, variables.iter().cloned());
    let laid_out = started.elapsed();
    let lists = compile.on("listEmittedFiles");
    let mut check = || {
        let mut child = command.stdout(Stdio::piped()).launch().ok()?;
        let said = child.stdout.take().expect("it is piped");
        let files = written(said, |line, file| {
            if !file || lists == Some(true) {
                let line = compile.place.out_of_view(line);
                // Nobody may be reading any more.
                let _ = out.write_all(line.as_bytes()).and_then(|()| out.flush());
            }
        });
        let code = child.reap().ok().and_then(|status| status.code());
        Some((files, code))
    };
    let new = compile.new_output();
    let (printed, checked) = match &new {
        // Each has all it reads, and sees nothing of what the other writes.
        Some(made) => {
            let (printed, checked) = both(|| compile.print(false, |_| true), check);
            (Some((printed, &**made)), checked)
        }
        None => (None, check()),
    };
    let Some((files, code)) = checked else {
        // It says why.
        return as_it_is(&mut unchanged);
    };
    let compiled = started.elapsed();
    match compile.settle(&files, printed) {
        Ok(0) => {}
        Ok(unmeasured) => eprintln!(
            "[supercov] {unmeasured} of the files {} wrote run unmeasured: it did not compile the instrumented source of them",
            compiler.display()
        ),
        Err(error) => eprintln!(
            "[supercov] what {} wrote could not be brought into the workspace: {error}",
            compiler.display()
        ),
    }
    if variable("SUPERCOV_PHASE_TIMING").is_some_and(|asked| asked == "1") {
        eprintln!(
            "[supercov] tsc timings view={:.1?} compiler={:.1?} code={:.1?}",
            laid_out,
            compiled - laid_out,
            started.elapsed() - compiled
        );
    }
    code.unwrap_or(1)
}

/// Where the notes of checks are kept for the project's next run, which has
/// its copy where this one has: none are where there is no such place, as in a
/// container that has the copy alone.
fn kept(
    place: &Place,
    variable: impl Fn(&str) -> Option<OsString>,
) -> Option<(PathBuf, SystemTime)> {
    let started = variable("SUPERCOV_STARTED_AT")?;
    let started = started.to_string_lossy().parse().ok()?;
    let store = PathBuf::from(variable("SUPERCOV_SOURCE_PROJECT_ROOT")?).join(".supercov");
    let name = place.view.file_name().expect("a view has a name");
    store.is_dir().then(|| {
        (
            store.join("cache/typescript").join(name),
            SystemTime::UNIX_EPOCH + Duration::from_millis(started),
        )
    })
}

impl Compile<'_> {
    fn on(&self, option: &str) -> Option<bool> {
        self.projects.iter().find_map(|project| project.on(option))
    }

    /// Where the projects have notes, by the path in the copy's directory.
    fn notes(&self) -> BTreeSet<&Path> {
        let notes = self.projects.iter().map(|project| project.notes.as_deref());
        notes.flatten().collect()
    }

    /// What the compiler is started with in the view.
    fn in_view(&self, terminal: bool) -> Command {
        let mut command = Command::new(self.compiler);
        let arguments = self.arguments.iter();
        command
            .args(arguments.map(|argument| self.place.in_view(argument)))
            .arg("--listEmittedFiles");
        // What it says goes through here, and it says it in colour to a
        // terminal alone.
        if terminal && self.on("pretty").is_none() {
            command.arg("--pretty");
        }
        command
    }

    /// Where the copy has what tells that a build in it wrote `notes`. By this
    /// they stay there when the command's files are brought to the project.
    fn record(&self, notes: &Path) -> PathBuf {
        let workspace = self.place.workspace();
        match notes.strip_prefix(&self.place.project) {
            Ok(local) => records_of_builds(&workspace).join(local),
            Err(_) => records_outside(&workspace, &self.place.copy.join(notes)),
        }
    }

    /// Whether a build in this copy wrote the notes it has at `local`. By any
    /// other, which are the project's, it would miss an output.
    fn wrote(&self, local: &Path) -> bool {
        let record = fs::read_to_string(self.record(local)).ok();
        record.is_some() && record == identity(&self.place.copy.join(local))
    }

    /// Records the notes a build has written in the copy at `local`.
    fn note(&self, local: &Path) -> io::Result<()> {
        let Some(identity) = identity(&self.place.copy.join(local)) else {
            return Ok(());
        };
        let record = self.record(local);
        // fault-site: native-typescript.note.create-dir-all
        fs::create_dir_all(record.parent().expect("a file is in a directory"))?;
        // fault-site: native-typescript.note.write
        fs::write(record, identity)
    }

    /// Has `compile` compile the copy as it is, by no notes but those of a
    /// build in it.
    fn switched(&self, compile: impl FnOnce() -> i32) -> i32 {
        let copy = &self.place.copy;
        for notes in self.notes() {
            let there = copy.join(notes);
            // Where a link leads out of the copy, they are not its own to write.
            let _ = unfold_links_to(copy, &there);
            if !self.wrote(notes) {
                let _ = fs::remove_file(there);
            }
        }
        let code = compile();
        for notes in self.notes() {
            let _ = self.note(notes);
        }
        code
    }

    /// Lays the view out: every file of the copy that is there as its author
    /// wrote it, and the notes the compiler may go by.
    fn lay_out(&mut self) -> io::Result<()> {
        let workspace = self.place.workspace();
        let mut layout = Layout {
            rewritten: rewritten_files(&workspace)
                .into_iter()
                .map(PathBuf::from)
                .collect(),
            dependents: Dependents::in_copy(&workspace),
            notes: self.notes(),
            recorded: BTreeSet::new(),
            workspace,
            compile: self,
        };
        layout.directory(Path::new(""), false)?;
        let recorded = layout.recorded;
        for project in &self.projects {
            let Some(notes) = &project.notes else {
                continue;
            };
            // In the view alone: a tool's cache in `node_modules` is the
            // project's own.
            let there = self.place.view.join(notes);
            match unfold_links_to(&self.place.view, &there) {
                Err(error) if !resolves_to_nothing(&error) => return Err(error),
                _ => {}
            }
            if let Some((kept, _)) = &self.kept
                && project.checks()
                && !recorded.contains(notes)
            {
                let _ = move_to(&kept.join(notes), &there);
            }
        }
        self.recorded = recorded;
        Ok(())
    }

    /// The directory that is made for the code of a single project, where the
    /// copy has none for it yet. That code can be printed before it is known
    /// whether the compiler puts out any: it writes over nothing.
    fn new_output(&self) -> Option<PathBuf> {
        let [project] = &*self.projects else {
            return None;
        };
        let only_declares = project.on("emitDeclarationOnly") == Some(true);
        if project.checks() || only_declares || project.options.contains_key("outFile") {
            return None;
        }
        let output = Path::new(project.options.get("outDir")?.as_str()?);
        let missing = |path: &&Path| fs::symlink_metadata(path).is_err();
        let made = output.ancestors().take_while(missing).last()?;
        lies_in(&self.place.copy, made).then(|| made.to_owned())
    }

    /// Removes `printed`, and the directories that were made for it down from
    /// `made`.
    fn take_back(&self, printed: &BTreeSet<PathBuf>, made: &Path) -> io::Result<()> {
        for file in printed.iter().map(|local| self.place.copy.join(local)) {
            // fault-site: native-typescript.take-back
            remove(&file)?;
            let directories = file.ancestors().skip(1);
            let mut directories = directories.take_while(|directory| directory.starts_with(made));
            // Each that has nothing else in it.
            while directories
                .next()
                .is_some_and(|it| fs::remove_dir(it).is_ok())
            {}
        }
        Ok(())
    }

    /// Brings what the compiler wrote in the view, `written`, to the copy, with
    /// the code of the copy in place of its own: `printed`, if that has been
    /// made. Returns how many files of code it has as the author wrote them.
    fn settle(
        &self,
        written: &[PathBuf],
        printed: Option<(BTreeSet<PathBuf>, &Path)>,
    ) -> io::Result<usize> {
        let (view, copy) = (&self.place.view, &self.place.copy);
        let code = written.iter().any(|file| is_code(file));
        let printed = match printed {
            Some((printed, made)) if !code => {
                self.take_back(&printed, made)?;
                None
            }
            printed => printed.map(|(printed, _)| printed),
        };
        let mut notes = BTreeMap::new();
        for project in &self.projects {
            notes.extend(project.notes.clone().map(|notes| (notes, project.checks())));
        }
        let mut inside = BTreeSet::new();
        for file in written.iter().filter(|file| lies_in(view, file)) {
            let local = file.strip_prefix(view).expect("it lies in it");
            if local.to_string_lossy().ends_with(".tsbuildinfo") {
                notes.entry(local.to_owned()).or_insert(false);
            } else if !notes.contains_key(local) {
                inside.insert(local.to_owned());
            }
        }
        // First, as the code of one project goes by the declarations of
        // another.
        for local in inside.iter().filter(|local| !is_code(local)) {
            move_to(&view.join(local), &copy.join(local))?;
        }
        // It lists the notes of each project it built, with its code.
        let built = |project: &Project| {
            let notes = project.notes.as_ref();
            notes.is_none_or(|notes| written.contains(&view.join(notes)))
        };
        let mut printed = printed.unwrap_or_else(|| {
            if code {
                self.print(false, built)
            } else {
                BTreeSet::new()
            }
        });
        // One that is in a project for being imported is missing where nothing
        // was looked up.
        let misses = |local: &PathBuf| is_code(local) && !printed.contains(local);
        if self.projects.iter().any(Project::stands_alone) && inside.iter().any(misses) {
            printed.extend(self.print(true, built));
        }
        for local in printed.difference(&inside) {
            // The compiler wrote what had changed, and what else there was
            // is there still. The rest it would not have written.
            if fs::symlink_metadata(view.join(local)).is_err() {
                // fault-site: native-typescript.settle.unasked
                remove(&copy.join(local))?;
            }
        }
        let mut unmeasured = 0;
        for local in inside.iter().filter(|local| is_code(local)) {
            if !printed.contains(local) {
                move_to(&view.join(local), &copy.join(local))?;
                unmeasured += 1;
            }
        }
        for (local, checks) in notes {
            self.keep(&local, checks)?;
        }
        Ok(unmeasured)
    }

    /// Keeps the notes the compiler has in the view at `local`: those of a
    /// check for the next run, those of a build in the copy.
    fn keep(&self, local: &Path, checks: bool) -> io::Result<()> {
        let there = self.place.view.join(local);
        let here = self.place.copy.join(local);
        if !there.is_file() {
            return Ok(());
        }
        if checks && !self.recorded.contains(local) {
            if let Some((kept, started)) = &self.kept {
                // `-b` looks again at what is newer than they are, and a file
                // someone writes while a run goes is not in its copy.
                // fault-site: native-typescript.keep.time
                give_time(&there, *started)?;
                move_to(&there, &kept.join(local))?;
            }
        } else if lies_in(&self.place.copy, &here) {
            move_to(&there, &here)?;
            self.note(local)?;
        }
        Ok(())
    }

    /// Compiles each project that is `built` once more, in the copy, for its
    /// code. What its files import is looked up where their code can depend on
    /// it, or where `all` of it is to be. Returns the files that makes, by
    /// their path in the copy's directory.
    fn print(&self, all: bool, built: impl Fn(&Project) -> bool) -> BTreeSet<PathBuf> {
        // As many projects as the compiler builds at once.
        const AT_ONCE: usize = 4;
        // Nothing is checked, and nothing written that is the author's: no
        // declarations, and no notes.
        const CODE_ALONE: [&str; 13] = [
            "--noCheck",
            "--noEmitOnError",
            "false",
            "--declaration",
            "false",
            "--declarationMap",
            "false",
            "--composite",
            "false",
            "--incremental",
            "false",
            "--listEmittedFiles",
            "true",
        ];
        const NOTHING_IMPORTED: [&str; 6] =
            ["--noResolve", "true", "--noLib", "true", "--types", ""];
        let copy = &self.place.copy;
        let imported = |project: &Project| -> &[&str] {
            if all || !project.stands_alone() {
                &[]
            } else {
                &NOTHING_IMPORTED
            }
        };
        let compiles = if self.asked.builds {
            let builds = |it: &&Project| !it.checks() && built(it);
            let built = self.projects.iter().filter(builds);
            let project = |project: &Project| {
                let file = copy.join(project.file.as_ref()?).into_os_string();
                let arguments = [&["-p".into(), file], &*self.asked.code].concat();
                Some((arguments, imported(project)))
            };
            built.filter_map(project).collect()
        } else {
            let imported = self.projects.first().map(imported);
            vec![(self.arguments.to_vec(), imported.unwrap_or_default())]
        };
        let directory = copy.join(&self.local);
        let print = |(arguments, imported): &(Vec<OsString>, &[&str])| {
            let mut command = Command::new(self.compiler);
            command
                .args(arguments)
                .args(CODE_ALONE)
                .args(*imported)
                .current_dir(&directory)
                .env("PWD", &directory);
            let said = command.launch_output();
            said.map_or(Vec::new(), |said| self::written(&*said.stdout, |_, _| ()))
        };
        let printed = crate::threads::parallel_map_up_to(&compiles, AT_ONCE, print);
        let printed = printed.iter().flatten();
        printed
            .filter_map(|file| Some(file.strip_prefix(copy).ok()?.to_owned()))
            .collect()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::fault::during;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn write(file: &Path, text: &str) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn given(arguments: &[&str]) -> Vec<OsString> {
        arguments.iter().map(OsString::from).collect()
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn what_the_arguments_ask_decides_how_the_compiler_is_run() {
        type Change = fn(&mut Asked);
        let cases: [(&[&str], Change); 25] = [
            (&[], |_| {}),
            (&["-p", "a", "--strict"], |it| {
                it.named = vec!["a".into()];
            }),
            (&["--Project", "a"], |it| it.named = vec!["a".into()]),
            (&["-p"], |_| {}),
            (&["a.ts", "--ignoreConfig"], |it| it.alone = true),
            (&["a.ts", "--ignoreConfig", "false"], |_| {}),
            (
                &["--noEmit", "-pretty", "false", "--LISTEMITTEDFILES"],
                |it| {
                    it.given = object(serde_json::json!({
                        "noEmit": true, "pretty": false, "listEmittedFiles": true,
                    }));
                },
            ),
            (
                &[
                    "--outdir",
                    "out",
                    "--tsBuildInfoFile",
                    "../notes",
                    "--rootDir",
                ],
                |it| {
                    it.given = object(serde_json::json!({
                        "outDir": "/w/out", "tsBuildInfoFile": "/notes", "rootDir": null,
                    }));
                },
            ),
            (&["-b"], |it| it.builds = true),
            (
                &["--build", "a", "b/tsconfig.json", "--locale", "fr"],
                |it| {
                    it.builds = true;
                    it.named = vec!["a".into(), "b/tsconfig.json".into(), "fr".into()];
                },
            ),
            // First of all, or it is no build.
            (&["a.ts", "-b"], |_| {}),
            (&["-b", "--sourceMap", "false", "-inlineSourceMap"], |it| {
                it.builds = true;
                it.named = vec!["false".into()];
                it.code = given(&["--sourceMap", "false", "-inlineSourceMap", "true"]);
            }),
            (&["--sourceMap", "--inlineSourceMap"], |_| {}),
            // To a build, one is to say more, and the other to do nothing.
            (&["-v"], |it| it.other = true),
            (&["-b", "-v"], |it| it.builds = true),
            (&["-b", "--version"], |it| it.builds = true),
            (&["-d"], |_| {}),
            (&["--dry"], |_| {}),
            (&["-b", "-d"], |it| (it.builds, it.other) = (true, true)),
            (&["-b", "--dry"], |it| (it.builds, it.other) = (true, true)),
            (&["-b", "-p"], |it| it.builds = true),
            (&["--watch", "false"], |_| {}),
            (&["@options"], |it| it.other = true),
            (&["-b", "@options"], |it| {
                (it.builds, it.other) = (true, true);
                it.named = vec!["@options".into()];
            }),
            (&["-"], |_| {}),
        ];
        for (arguments, change) in cases {
            let mut asked = Asked::default();
            change(&mut asked);
            let arguments = given(arguments);
            assert_eq!(
                Asked::by(&arguments, Path::new("/w")),
                asked,
                "{arguments:?}"
            );
        }
        for option in [
            "--watch",
            "-w",
            "--lsp",
            "--api",
            "--all",
            "--help",
            "-h",
            "-?",
            "--init",
            "--showConfig",
            "--listFilesOnly",
            "--clean",
            "--version",
        ] {
            assert!(
                Asked::by(&given(&[option]), Path::new("/w")).other,
                "{option}"
            );
        }
        // One that is no text is a name.
        let unread = OsString::from_vec(vec![b'-', 0xff]);
        let asked = Asked::by(&["-b".into(), unread.clone()], Path::new("/w"));
        assert_eq!(asked.named, [PathBuf::from(unread)]);
    }

    /// The projects a compiler goes by that is started with `arguments` in
    /// `directory` of the copy.
    fn projects_of(copy: &Path, directory: &str, arguments: &[&str]) -> Vec<Project> {
        let directory = copy.join(directory);
        let asked = Asked::by(&given(arguments), &directory);
        projects(&asked, copy, &directory)
    }

    #[test]
    fn a_project_has_its_notes_where_its_options_and_those_it_extends_say() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonicalize_simplified(directory.path()).unwrap();
        for (file, text) in [
            (
                "shared/base.json",
                r#"{ "extends": "./loop.json", "compilerOptions": { "outDir": "built" } }"#,
            ),
            (
                "shared/loop.json",
                r#"{ "extends": ["./base", "."], "compilerOptions": { "outDir": "no", "noEmit": true } }"#,
            ),
            (
                "shared/tsconfig.json",
                r#"{ "compilerOptions": { "strict": true } }"#,
            ),
            (
                "node_modules/@acme/base/tsconfig.json",
                r#"{ "compilerOptions": { "tsBuildInfoFile": "${configDir}/notes" } }"#,
            ),
            (
                "node_modules/@acme/base/built.json",
                r#"{ "compilerOptions": { "outDir": "${configDir}/out/", "rootDir": "${configDir}/src" } }"#,
            ),
        ] {
            write(&root.join(file), text);
        }
        let absolute = format!(r#"{{ "extends": "{}/shared/base" }}"#, root.display());
        for (config, notes, checks) in [
            ("{}", "p/tsconfig.tsbuildinfo", false),
            ("no JSON", "p/tsconfig.tsbuildinfo", false),
            (
                r#"{ "compilerOptions": [], "extends": 1 }"#,
                "p/tsconfig.tsbuildinfo",
                false,
            ),
            (
                r#"{ "compilerOptions": { "outDir": "./dist", }, /* one */ }"#,
                "p/dist/tsconfig.tsbuildinfo",
                false,
            ),
            (
                r#"{ "compilerOptions": { "outDir": "dist/code", "rootDir": "src", "noEmit": false } }"#,
                "p/dist/tsconfig.tsbuildinfo",
                false,
            ),
            (
                r#"{ "compilerOptions": { "tsBuildInfoFile": "../node_modules/.tmp/p", "noEmit": true } }"#,
                "node_modules/.tmp/p",
                true,
            ),
            (
                r#"{ "extends": "../shared/base" }"#,
                "shared/built/tsconfig.tsbuildinfo",
                true,
            ),
            (&absolute, "shared/built/tsconfig.tsbuildinfo", true),
            (
                r#"{ "extends": ["../shared/base.json", "@acme/base"], "compilerOptions": { "outDir": null } }"#,
                "p/notes",
                true,
            ),
            (
                r#"{ "extends": "@acme/base/built", "compilerOptions": { "noEmit": "yes" } }"#,
                "p/tsconfig.tsbuildinfo",
                false,
            ),
            (
                r#"{ "extends": ["./gone", "@acme/gone"] }"#,
                "p/tsconfig.tsbuildinfo",
                false,
            ),
        ] {
            write(&root.join("p/tsconfig.json"), config);
            let projects = projects_of(&root, "p", &[]);
            let [project] = &*projects else {
                panic!("{projects:?}");
            };
            assert_eq!(project.file.as_deref(), Some(Path::new("p/tsconfig.json")));
            assert_eq!(project.notes.as_deref(), Some(Path::new(notes)), "{config}");
            assert_eq!(project.checks(), checks, "{config}");
        }
        // The arguments have the last word.
        let notes = |arguments: &[&str]| {
            let projects = projects_of(&root, "p", arguments);
            projects.into_iter().map(|it| it.notes).collect::<Vec<_>>()
        };
        write(&root.join("p/tsconfig.build.json"), "{}");
        write(&root.join("p/options"), "{}");
        for (arguments, expected) in [
            (&["--outDir", "x"][..], "p/x/tsconfig.tsbuildinfo"),
            (
                &["-p", "tsconfig.build.json"],
                "p/tsconfig.build.tsbuildinfo",
            ),
            (&["-p", "options"], "p/options.tsbuildinfo"),
            (&["--ignoreConfig", "a.ts", "--tsBuildInfoFile", "x"], "p/x"),
        ] {
            assert_eq!(notes(arguments), [Some(expected.into())], "{arguments:?}");
        }
        for arguments in [
            // Nothing says where, and one that is elsewhere is not the copy's.
            &["--ignoreConfig", "a.ts"][..],
            &["-p", "gone"],
            &["-p", "gone/tsconfig.json"],
            &["--tsBuildInfoFile", "/elsewhere"],
        ] {
            assert_eq!(notes(arguments), [None], "{arguments:?}");
        }
        assert_eq!(configuration(Path::new("")), None);
    }

    #[test]
    fn a_build_goes_by_the_projects_that_others_refer_to() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonicalize_simplified(directory.path()).unwrap();
        let copy = root.join("copy");
        for (file, references) in [
            (
                "copy/tsconfig.json",
                r#"{ "path": "a" }, { "path": "b/tsconfig.json" }"#,
            ),
            (
                "copy/a/tsconfig.json",
                r#"{ "path": "../b" }, { "path": "../linked" }, { "path": "../gone" }, {}, { "path": 1 }"#,
            ),
            ("copy/b/tsconfig.json", r#"{ "path": "../a" }"#),
            ("elsewhere/tsconfig.json", r#"{ "path": "../copy/c" }"#),
            ("copy/c/tsconfig.json", ""),
        ] {
            write(
                &root.join(file),
                &format!(r#"{{ "references": [{references}] }}"#),
            );
        }
        symlink("../elsewhere", copy.join("linked")).unwrap();
        fs::create_dir(copy.join("a/src")).unwrap();
        let files = |directory: &str, arguments: &[&str]| {
            let projects = projects_of(&copy, directory, arguments);
            let files = projects.into_iter().map(|it| it.file.unwrap());
            let mut files = files
                .map(|file| file.to_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            files.sort();
            files
        };
        let (a, b, c) = ("a/tsconfig.json", "b/tsconfig.json", "c/tsconfig.json");
        assert_eq!(files("", &["-b"]), [a, b, "tsconfig.json"]);
        assert_eq!(files("", &["-b", "b", "c"]), [a, b, c]);
        // What `--locale` is given is no project.
        assert_eq!(files("b", &["-b", "--locale", "fr"]), [a, b]);
        // One that is not a build is of one project, found above it too.
        assert_eq!(files("", &["-p", "a"]), [a]);
        assert_eq!(files("a/src", &[]), [a]);
        assert_eq!(files("", &["-p", "linked"]), [""; 0]);
    }

    #[test]
    fn each_compiler_at_work_has_a_view_of_its_own() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join(".supercov/workspaces/workspace-2/p");
        fs::create_dir_all(&workspace).unwrap();
        let first = Place::beside(&workspace, "types").unwrap();
        let name = |place: &Place| place.view.file_name().unwrap().to_str().unwrap().to_owned();
        let own = format!("types.{}-2", std::process::id());
        let mut held = Vec::new();
        for number in 1..=8 {
            let (place, lock) = free_view(&first);
            let expected = match number {
                1 => "types-2".to_owned(),
                number => format!("types.{number}-2"),
            };
            assert_eq!(name(&place), expected);
            held.push(lock.unwrap());
        }
        let (place, lock) = free_view(&first);
        assert_eq!((name(&place), lock.is_none()), (own.clone(), true));
        held.remove(2);
        assert_eq!(name(&free_view(&first).0), "types.3-2");
        drop(held);
        // Where nothing is locked, or can be.
        let (place, _) = during("lock-unsupported", || free_view(&first));
        assert_eq!(name(&place), own);
        let gone = Place::beside(&root.path().join(".supercov/gone/workspace/p"), "types");
        assert!(free_view(&gone.unwrap()).1.is_none());
    }

    #[test]
    fn what_the_compiler_wrote_is_told_from_what_it_says() {
        let said =
            b"src/a.ts(1,1): error TS1: \xff\nTSFILE: /w/dist/a.js\r\nTSFILE: /w/b.d.ts\n\nend";
        let mut lines = Vec::new();
        let files = written(&said[..], |line, file| lines.push((line.to_owned(), file)));
        assert_eq!(files, [Path::new("/w/dist/a.js"), Path::new("/w/b.d.ts")]);
        let others = lines.iter().filter(|(_, file)| !file);
        let others = others.map(|(line, _)| &**line).collect::<Vec<_>>();
        assert_eq!(
            others,
            ["src/a.ts(1,1): error TS1: \u{fffd}\n", "\n", "end"]
        );
        assert_eq!(lines.len(), 5);
        for (file, code) in [
            ("a.js", true),
            ("a.jsx", true),
            ("a.mjs.map", true),
            ("a.cjs", true),
            ("a.d.ts", false),
            ("a.d.ts.map", false),
            ("a.json", false),
        ] {
            assert_eq!(is_code(Path::new(file)), code, "{file}");
        }
    }

    /// The project `p`, a run's copy of it, and a script for the compiler.
    struct Fixture {
        root: PathBuf,
        _directory: tempfile::TempDir,
    }

    /// What a compiler did.
    #[derive(Debug, PartialEq)]
    struct Ran {
        code: i32,
        said: String,
        /// Each time it was started: the directory, by the way to it from
        /// beside the copy, and the arguments.
        started: Vec<String>,
    }

    impl Fixture {
        /// With `files`, by their path in the project. One that says `probes `
        /// first is measured, and its author wrote what is after that.
        fn new(files: &[(&str, &str)]) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let root = canonicalize_simplified(directory.path()).unwrap();
            let fixture = Self {
                root: root.join("p"),
                _directory: directory,
            };
            let mut measured = Vec::new();
            for (file, text) in files {
                let authored = text.strip_prefix("probes ");
                write(&fixture.root.join(file), authored.unwrap_or(text));
                write(&fixture.copy(file), text);
                if let Some(authored) = authored {
                    let place = authored_path(&fixture.copy(""), Path::new(file));
                    write(&place, authored);
                    measured.push(file);
                }
            }
            write(
                &fixture.copy(".supercov/node_modules/authored-sources.json"),
                &serde_json::to_string(&measured).unwrap(),
            );
            fixture
        }

        fn copy(&self, path: &str) -> PathBuf {
            self.root
                .join(".supercov/workspaces/workspace/p")
                .join(path)
        }

        fn view(&self, path: &str) -> PathBuf {
            self.root.join(".supercov/workspaces/types/p").join(path)
        }

        fn kept(&self, path: &str) -> PathBuf {
            self.root
                .join(".supercov/cache/typescript/types/p")
                .join(path)
        }

        /// What the file at `path` has in the copy.
        fn read(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.copy(path)).ok()
        }

        /// Has a compiler that does what `script` says run in the copy. In it
        /// `put` writes a file with what it sees in `src/a.ts`, and `$code` is
        /// set when it is to print code alone.
        fn compiler(&self, script: &str) -> PathBuf {
            let compiler = self.root.with_file_name("tsc");
            let draft = compiler.with_extension("draft");
            let started = self.root.with_file_name("started");
            let text = format!(
                "#!/bin/sh\n\
                 echo \"$PWD $*\" >> '{}'\n\
                 put() {{ mkdir -p \"$(dirname \"$1\")\"; cat src/a.ts > \"$1\"; echo \"TSFILE: $PWD/$1\"; }}\n\
                 case \"$*\" in *--noCheck*) code=1;; esac\n\
                 {script}\n",
                started.display()
            );
            write(&draft, &text);
            // By a process of its own: see `write_script` in the tests of
            // rust_cargo_configuration.
            let copied = std::process::Command::new("cp")
                .args([&draft, &compiler])
                .status();
            assert!(copied.unwrap().success());
            fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).unwrap();
            compiler
        }

        fn run(&self, script: &str, arguments: &[&str]) -> Ran {
            self.run_with(script, arguments, &[], false)
        }

        /// With `variables` beside those of a run, or without one that is
        /// given none.
        fn run_with(
            &self,
            script: &str,
            arguments: &[&str],
            variables: &[(&str, Option<&str>)],
            terminal: bool,
        ) -> Ran {
            let compiler = self.compiler(script);
            self.start(&compiler, arguments, variables, terminal)
        }

        fn start(
            &self,
            compiler: &Path,
            arguments: &[&str],
            variables: &[(&str, Option<&str>)],
            terminal: bool,
        ) -> Ran {
            let text = |path: &Path| path.to_str().unwrap().to_owned();
            let mut environment = BTreeMap::from([
                ("SUPERCOV_PROJECT_ROOT", Some(text(&self.copy("")))),
                ("SUPERCOV_SOURCE_PROJECT_ROOT", Some(text(&self.root))),
                ("SUPERCOV_STARTED_AT", Some("5000".to_owned())),
            ]);
            let variables = variables.iter();
            environment.extend(variables.map(|(name, value)| (*name, value.map(str::to_owned))));
            let environment = environment
                .into_iter()
                .filter_map(|(name, value)| Some((name.into(), value?.into())))
                .collect::<Vec<_>>();
            let mut out = Vec::new();
            let directory = self.copy("");
            let code = run(
                compiler,
                &given(arguments),
                Ok(directory.clone()),
                &environment,
                terminal,
                &mut out,
            );
            let log = self.root.with_file_name("started");
            let started = fs::read_to_string(&log).unwrap_or_default();
            let _ = fs::remove_file(&log);
            let beside = text(&self.root.join(".supercov/workspaces")) + "/";
            let code_alone = "--noCheck --noEmitOnError false --declaration false \
                 --declarationMap false --composite false --incremental false \
                 --listEmittedFiles true";
            let started = started.lines().map(|line| {
                let line = line.replace(&beside, "");
                line.replace(code_alone, "CODE ALONE")
            });
            Ran {
                code,
                said: String::from_utf8(out).unwrap(),
                started: started.collect(),
            }
        }
    }

    const BUILD: &str = r#"
        echo "notes: $(cat dist/tsconfig.tsbuildinfo 2>/dev/null)"
        put dist/a.js; put dist/a.js.map
        [ $code ] || { put dist/a.d.ts; put dist/data.json; put dist/tsconfig.tsbuildinfo; }
        echo "$PWD/src/a.ts(1,1): error TS2322: no"
        exit 2"#;

    fn build() -> Fixture {
        Fixture::new(&[
            (
                "tsconfig.json",
                r#"{ "compilerOptions": { "outDir": "dist", "incremental": true } }"#,
            ),
            ("src/a.ts", "probes author"),
            ("src/plain.ts", "plain"),
        ])
    }

    #[test]
    fn a_build_has_the_code_of_the_copy_and_all_else_of_the_author() {
        let fixture = build();
        let said = |notes: &str| {
            let file = fixture.copy("src/a.ts");
            format!(
                "notes: {notes}\n{}(1,1): error TS2322: no\n",
                file.display()
            )
        };
        let twice = [
            "types/p -p . --listEmittedFiles",
            "workspace/p -p . CODE ALONE",
        ];
        let mut ran = fixture.run(BUILD, &["-p", "."]);
        assert_eq!((ran.code, &*ran.said), (2, &*said("")));
        // At once, as the copy has no `dist` yet.
        ran.started.sort();
        assert_eq!(ran.started, twice);
        for (file, text) in [
            ("dist/a.js", "probes author"),
            ("dist/a.js.map", "probes author"),
            ("dist/a.d.ts", "author"),
            ("dist/data.json", "author"),
            ("dist/tsconfig.tsbuildinfo", "author"),
        ] {
            assert_eq!(fixture.read(file).as_deref(), Some(text), "{file}");
        }
        // The next build goes by the notes of this one, and by no others: they
        // say that all it would write is there.
        assert_eq!(fixture.run(BUILD, &["-p", "."]).said, said("author"));
        write(&fixture.copy("dist/tsconfig.tsbuildinfo"), "the project's");
        assert_eq!(fixture.run(BUILD, &["-p", "."]).said, said(""));
        // Where notes cannot be recorded, or brought back, there are none.
        for step in [
            "fs.create_dir_all#native-typescript.note.create-dir-all",
            "fs.write#native-typescript.note.write",
            "fs.create_dir_all#native-typescript.move-to.create-dir-all",
            "fs.rename#native-typescript.move-to.rename",
            // The third file, after two of declarations.
            "fs.rename#native-typescript.move-to.rename@3",
        ] {
            write(&fixture.copy("dist/tsconfig.tsbuildinfo"), step);
            let ran = during(step, || fixture.run(BUILD, &["-p", "."]));
            assert_eq!((ran.code, &*ran.said), (2, &*said("")), "{step}");
            assert_eq!(fixture.run(BUILD, &["-p", "."]).said, said(""), "{step}");
        }
        // The files it wrote are named to who asked for them.
        let ran = fixture.run(BUILD, &["-p", ".", "--listEmittedFiles"]);
        let named = ran.said.lines().filter(|line| line.starts_with("TSFILE: "));
        let copy = format!("TSFILE: {}", fixture.copy("dist").display());
        assert!(named.clone().all(|line| line.starts_with(&copy)), "{ran:?}");
        assert_eq!(named.count(), 5);
        let ran = fixture.run(BUILD, &["-p", ".", "--listEmittedFiles", "false"]);
        assert!(!ran.said.contains("TSFILE"), "{ran:?}");
    }

    #[test]
    fn code_the_copys_compiler_does_not_print_is_the_authors_and_none_is_made_up() {
        let fixture = build();
        // In the copy it prints `b.js`, which it would not have written, and
        // `old.js`, which it had no need to write again.
        write(&fixture.copy("dist/old.js"), "old");
        let script = r#"
            [ $code ] && { put dist/b.js; put dist/old.js; }
            [ $code ] || put dist/a.js
            echo "TSFILE: /elsewhere/c.js""#;
        let ran = fixture.run(script, &["-p", "."]);
        assert_eq!((ran.code, &*ran.said, ran.started.len()), (0, "", 2));
        assert_eq!(fixture.read("dist/a.js").unwrap(), "author");
        assert_eq!(fixture.read("dist/b.js"), None);
        assert_eq!(fixture.read("dist/old.js").unwrap(), "probes author");
        // A step that fails there leaves the rest as it is.
        for step in [
            "fs.remove_file#native-typescript.settle.unasked,fs.remove_dir#native-typescript.settle.unasked",
            "fs.rename#native-typescript.move-to.rename",
        ] {
            let ran = during(step, || fixture.run(script, &["-p", "."]));
            assert_eq!((ran.code, ran.started.len()), (0, 2), "{step}");
        }
        // Nor is any where it is not started a second time.
        let ran = during("spawn@2", || fixture.run(script, &["-p", "."]));
        assert_eq!((ran.code, ran.started.len()), (0, 1));
        assert_eq!(fixture.read("dist/a.js").unwrap(), "author");
    }

    #[test]
    fn a_project_that_is_no_part_of_the_copy_is_compiled_where_it_is() {
        let fixture = build();
        let elsewhere = tempfile::tempdir().unwrap();
        write(&elsewhere.path().join("tsconfig.json"), "{}");
        symlink(elsewhere.path(), fixture.copy("away")).unwrap();
        let script =
            r#"[ $code ] || put away/a.d.ts; put away/a.js; put away/tsconfig.tsbuildinfo"#;
        for (strong, started) in [(None, 2), (Some("1"), 1)] {
            let strong = [("SUPERCOV_STRONG", strong)];
            let ran = fixture.run_with(script, &["-p", "away"], &strong, false);
            assert_eq!((ran.code, ran.started.len()), (0, started), "{ran:?}");
            for file in ["a.js", "tsconfig.tsbuildinfo"] {
                assert!(elsewhere.path().join(file).is_file(), "{file}");
            }
        }
        // Nothing of it is Supercov's.
        assert!(!fixture.copy(".supercov/typescript").exists());
        assert!(!fixture.kept("").exists());
    }

    #[test]
    fn code_is_printed_beside_the_check_where_all_of_it_can_be_taken_back() {
        let fixture = build();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), fixture.copy("away")).unwrap();
        fs::create_dir(fixture.copy("there")).unwrap();
        let puts =
            |out: &str| format!("[ $code ] && {{ put {out}/a.js; put {out}/lib/b.js; }}; exit 1");
        let alone = &*puts("out/js");
        let cases: [(&str, &[&str], bool); 12] = [
            (r#"{ "outDir": "out/js" }"#, &["-p", "."], true),
            (r#"{ "outDir": "out/js" }"#, &["-b"], true),
            (r#"{}"#, &["--outDir", "out/js"], true),
            (r#"{ "outDir": "there/js" }"#, &[], true),
            // It could have written over something, or puts out no code.
            (r#"{}"#, &[], false),
            (r#"{ "outDir": "there" }"#, &[], false),
            (r#"{ "outDir": "out", "outFile": "a.js" }"#, &[], false),
            (r#"{ "outDir": "out", "noEmit": true }"#, &[], false),
            (
                r#"{ "outDir": "out", "emitDeclarationOnly": true }"#,
                &[],
                false,
            ),
            // Not the copy's to take back.
            (r#"{ "outDir": "away/js" }"#, &[], false),
            (r#"{ "outDir": "/no/such/place" }"#, &[], false),
            (r#"{ "outDir": 7 }"#, &[], false),
        ];
        for (options, arguments, at_once) in cases {
            write(
                &fixture.copy("tsconfig.json"),
                &format!(r#"{{ "compilerOptions": {options} }}"#),
            );
            let there = options.contains("there");
            let script = puts(if there { "there/js" } else { "out/js" });
            let ran = fixture.run(&script, arguments);
            let started = if at_once { 2 } else { 1 };
            assert_eq!((ran.code, ran.started.len()), (1, started), "{options}");
            // The compiler put out no code, so there is none.
            assert!(!fixture.copy("out").exists(), "{options}");
            let there = fs::read_dir(fixture.copy("there")).unwrap();
            assert_eq!(there.count(), 0, "{options}");
        }
        // What something else in the command puts there meanwhile stays.
        write(
            &fixture.copy("tsconfig.json"),
            r#"{ "compilerOptions": { "outDir": "out/js" } }"#,
        );
        let other = format!("{alone}\n").replace(
            "exit 1",
            &format!("echo x > '{}'; exit 1", fixture.copy("out/x").display()),
        );
        let other = format!("mkdir -p '{}'\n{other}", fixture.copy("out").display());
        fixture.run(&other, &[]);
        assert_eq!(fixture.read("out/x").as_deref(), Some("x\n"));
        assert!(!fixture.copy("out/js").exists());
        fs::remove_dir_all(fixture.copy("out")).unwrap();
        // One that cannot be taken back is left, and said to be.
        let ran = during("fs.remove_file#native-typescript.take-back", || {
            fixture.run(alone, &[])
        });
        assert_eq!(ran.code, 1);
        // The other of two projects goes by what the first one declares.
        write(
            &fixture.copy("tsconfig.json"),
            r#"{ "references": [{ "path": "lib" }], "compilerOptions": { "outDir": "out/js" } }"#,
        );
        write(&fixture.copy("lib/tsconfig.json"), "{}");
        assert_eq!(fixture.run(alone, &["-b"]).started.len(), 1);
        // How long each part took is told to who asks.
        for asked in ["0", "1"] {
            let timing = [("SUPERCOV_PHASE_TIMING", Some(asked))];
            assert_eq!(fixture.run_with("", &[], &timing, false).code, 0);
        }
    }

    #[test]
    fn code_that_stands_alone_is_printed_without_what_it_imports() {
        let fixture = build();
        let whole = "workspace/p -p . CODE ALONE";
        let alone = "workspace/p -p . CODE ALONE --noResolve true --noLib true --types ";
        // `b.ts` is there for being imported by a file of the project.
        let one = "put dist/a.js; [ $code ] || put dist/a.d.ts";
        let two = r#"
            put dist/a.js
            case "$*" in *--noResolve*) ;; *) put dist/b.js;; esac"#;
        let cases: [(&str, &str, &[&str], &[&str]); 10] = [
            (one, r#""isolatedModules": true"#, &[], &[alone]),
            (one, r#""verbatimModuleSyntax": true"#, &[], &[alone]),
            (
                one,
                r#""verbatimModuleSyntax": true, "jsx": "react-jsx""#,
                &[],
                &[alone],
            ),
            (
                one,
                r#""isolatedModules": true, "jsx": "react-jsx""#,
                &[],
                &[whole],
            ),
            (
                one,
                r#""isolatedModules": true"#,
                &["--jsx", "react-jsx"],
                &["workspace/p -p . --jsx react-jsx CODE ALONE"],
            ),
            (one, r#""isolatedModules": false"#, &[], &[whole]),
            (
                one,
                r#""isolatedModules": true, "emitDecoratorMetadata": true"#,
                &[],
                &[whole],
            ),
            (
                one,
                r#""isolatedModules": true"#,
                &["--isolatedModules", "false"],
                &["workspace/p -p . --isolatedModules false CODE ALONE"],
            ),
            (two, r#""isolatedModules": true"#, &[], &[whole, alone]),
            (two, r#""strict": true"#, &[], &[whole]),
        ];
        for (script, options, arguments, printed) in cases {
            write(
                &fixture.copy("tsconfig.json"),
                &format!(r#"{{ "compilerOptions": {{ "outDir": "dist", {options} }} }}"#),
            );
            let ran = fixture.run(script, &[&["-p", "."], arguments].concat());
            let mut started = ran.started;
            started.retain(|line| line.starts_with("workspace"));
            started.sort();
            assert_eq!(started, printed, "{options}");
            let b = (script == two).then_some("probes author");
            assert_eq!(fixture.read("dist/a.js").as_deref(), Some("probes author"));
            assert_eq!(fixture.read("dist/b.js").as_deref(), b, "{options}");
            fs::remove_dir_all(fixture.copy("dist")).unwrap();
        }
        // Each project of a build by its own options.
        for (project, options) in [("lib", r#""isolatedModules": true"#), ("app", "")] {
            write(
                &fixture.copy(&format!("{project}/tsconfig.json")),
                &format!(r#"{{ "compilerOptions": {{ {options} }} }}"#),
            );
        }
        let script = "put app/a.js; put app/tsconfig.tsbuildinfo; put lib/tsconfig.tsbuildinfo";
        let mut started = fixture.run(script, &["-b", "app", "lib"]).started;
        started.sort();
        assert_eq!(
            started[1..],
            [
                "workspace/p -p workspace/p/app/tsconfig.json CODE ALONE",
                "workspace/p -p workspace/p/lib/tsconfig.json CODE ALONE --noResolve true --noLib true --types ",
            ]
        );
    }

    #[test]
    fn each_project_of_a_build_that_was_compiled_is_printed() {
        let config = |options: &str| {
            format!(
                r#"{{ "compilerOptions": {{ {options} }}, "references": [{{ "path": "../b" }}, {{ "path": "../c" }}, {{ "path": "../d" }}] }}"#
            )
        };
        let fixture = Fixture::new(&[
            ("a/tsconfig.json", &config(r#""outDir": "dist""#)),
            ("b/tsconfig.json", "{}"),
            (
                "c/tsconfig.json",
                r#"{ "compilerOptions": { "noEmit": true } }"#,
            ),
            ("d/tsconfig.json", "{}"),
            ("src/a.ts", "probes author"),
        ]);
        // `d` was up to date.
        let script = r#"
            [ $code ] || { put a/dist/tsconfig.tsbuildinfo; put b/tsconfig.tsbuildinfo; put c/tsconfig.tsbuildinfo; }
            put a/dist/a.js"#;
        let printed = |started: Vec<String>| {
            let mut printed = started
                .into_iter()
                .skip(1)
                .map(|line| line.replace("CODE ALONE", "").trim_end().to_owned())
                .collect::<Vec<_>>();
            printed.sort();
            printed
        };
        let ran = fixture.run(script, &["-b", "a", "--sourceMap"]);
        assert_eq!(
            ran.started[0],
            "types/p -b a --sourceMap --listEmittedFiles"
        );
        assert_eq!(
            printed(ran.started),
            [
                "workspace/p -p workspace/p/a/tsconfig.json --sourceMap true",
                "workspace/p -p workspace/p/b/tsconfig.json --sourceMap true",
            ]
        );
        assert_eq!(fixture.read("a/dist/a.js").unwrap(), "probes author");
        // What a build puts out of no project that is there is as it is.
        let ran = fixture.run("put x.js", &["-b", "gone"]);
        assert_eq!(ran.started, ["types/p -b gone --listEmittedFiles"]);
        assert_eq!(fixture.read("x.js").unwrap(), "author");
        // One whose notes are elsewhere may have been.
        let ran = fixture.run(script, &["-b", "d", "--tsBuildInfoFile", "/elsewhere"]);
        assert_eq!(
            printed(ran.started),
            ["workspace/p -p workspace/p/d/tsconfig.json"]
        );
        // None is where no code was written.
        let ran = fixture.run("put b/b.d.ts", &["-b", "b"]);
        assert_eq!(ran.started.len(), 1);
        assert_eq!(fixture.read("b/b.d.ts").unwrap(), "author");
    }

    const CHECK: &str = r#"
        echo "notes: $(cat node_modules/.tmp/app 2>/dev/null)"
        mkdir -p node_modules/.tmp; echo "$PWD" | wc -l | tr -d ' ' > node_modules/.tmp/app
        echo "TSFILE: $PWD/node_modules/.tmp/app""#;

    fn check() -> Fixture {
        let fixture = Fixture::new(&[
            (
                "tsconfig.json",
                r#"{ "compilerOptions": { "noEmit": true, "tsBuildInfoFile": "node_modules/.tmp/app" } }"#,
            ),
            ("src/a.ts", "probes author"),
        ]);
        // A tool's cache, which the copy has by a link to the project's own.
        write(&fixture.root.join("node_modules/.tmp/app"), "the project's");
        fs::create_dir_all(fixture.copy("node_modules")).unwrap();
        symlink(
            fixture.root.join("node_modules/.tmp"),
            fixture.copy("node_modules/.tmp"),
        )
        .unwrap();
        fixture
    }

    #[test]
    fn a_checks_notes_are_kept_for_the_next_run() {
        let fixture = check();
        let own = fixture.root.join("node_modules/.tmp/app");
        let unchanged = || assert_eq!(fs::read_to_string(&own).unwrap(), "the project's");
        let notes = |ran: Ran| {
            assert_eq!((ran.code, ran.started.len()), (0, 1), "{ran:?}");
            unchanged();
            ran.said.trim().to_owned()
        };
        assert_eq!(notes(fixture.run(CHECK, &[])), "notes:");
        let kept = fixture.kept("node_modules/.tmp/app");
        // By the time the run started, which is before anyone wrote a file it
        // did not see.
        let time = fs::metadata(&kept).unwrap().mtime();
        assert_eq!(time, 5);
        assert_eq!(notes(fixture.run(CHECK, &["--strict"])), "notes: 1");
        for step in [
            "fs.open_with#native-typescript.keep.time",
            "fs.rename#native-typescript.move-to.rename@2",
        ] {
            let ran = during(step, || fixture.run(CHECK, &[]));
            assert_eq!(notes(ran), "notes: 1", "{step}");
            assert_eq!(notes(fixture.run(CHECK, &[])), "notes:", "{step}");
        }
        // Where there is no run to come they go with the view.
        for variables in [
            [("SUPERCOV_STARTED_AT", None)],
            [("SUPERCOV_STARTED_AT", Some("soon"))],
            [("SUPERCOV_SOURCE_PROJECT_ROOT", None)],
            [("SUPERCOV_SOURCE_PROJECT_ROOT", Some("/gone"))],
        ] {
            let ran = fixture.run_with(CHECK, &[], &variables, false);
            assert_eq!(notes(ran), "notes:", "{variables:?}");
            assert!(kept.is_file());
        }
        // One that finds nothing to do leaves them as they are, and one that
        // builds has none of a check.
        assert_eq!(notes(fixture.run("", &[])), "");
        assert_eq!(notes(fixture.run(CHECK, &["--noEmit", "false"])), "notes:");
        assert_eq!(notes(fixture.run(CHECK, &[])), "notes: 1");
        // A build's notes serve a check of the same files, and stay its own.
        let built = "dist/tsconfig.tsbuildinfo";
        let ran = fixture.run(BUILD, &["--tsBuildInfoFile", built, "--noEmit", "false"]);
        assert!(ran.said.starts_with("notes: \n"), "{ran:?}");
        let ran = fixture.run(BUILD, &["--tsBuildInfoFile", built]);
        assert!(ran.said.starts_with("notes: author\n"), "{ran:?}");
        assert!(!fixture.kept(built).exists());
        assert_eq!(fixture.read(built).unwrap(), "author");
    }

    #[test]
    fn the_view_has_each_file_as_its_author_has_it_now() {
        let fixture = build();
        for (file, text) in [
            (".git/config", ""),
            (".supercov-unfolded", ""),
            ("node_modules/.bin/tsc", ""),
            ("node_modules/dep/index.d.ts", "dep"),
            ("node_modules/@acme/b/index.d.ts", "b"),
            ("node_modules/.cache.json", "cache"),
            ("packages/b/node_modules/c/index.d.ts", "c"),
            ("other.tsbuildinfo", "the project's"),
            ("src/changed.ts", "probes changed"),
            ("src/gone.ts", "probes gone"),
        ] {
            write(&fixture.copy(file), text);
        }
        let measured = r#"["src/a.ts", "src/changed.ts", "src/gone.ts"]"#;
        write(
            &fixture.copy(".supercov/node_modules/authored-sources.json"),
            measured,
        );
        write(
            &fixture.copy(".supercov/node_modules/.changed/src/changed.ts"),
            "a formatter's",
        );
        symlink("src", fixture.copy("near")).unwrap();
        symlink(fixture.copy("src"), fixture.copy("far")).unwrap();
        symlink("gone", fixture.copy("nowhere")).unwrap();
        write(
            &fixture.root.join(".supercov/workspaces/workspace/README"),
            "around",
        );
        let pipe = std::process::Command::new("mkfifo")
            .arg(fixture.copy("pipe"))
            .status();
        assert!(pipe.unwrap().success());
        for _ in 0..2 {
            let started = fixture.run("", &["--noEmit"]).started;
            assert_eq!(started, ["types/p --noEmit --listEmittedFiles"]);
            for (file, text) in [
                ("src/a.ts", Some("author")),
                ("src/changed.ts", Some("a formatter's")),
                ("src/gone.ts", Some("probes gone")),
                ("src/plain.ts", Some("plain")),
                ("near/a.ts", Some("author")),
                ("far/a.ts", Some("author")),
                ("../README", Some("around")),
                ("node_modules/dep/index.d.ts", Some("dep")),
                ("node_modules/@acme/b/index.d.ts", Some("b")),
                ("node_modules/.cache.json", Some("cache")),
                ("packages/b/node_modules/c/index.d.ts", Some("c")),
                ("node_modules/.bin/tsc", None),
                (".git/config", None),
                (".supercov-unfolded", None),
                (".supercov/node_modules/authored-sources.json", None),
                ("other.tsbuildinfo", None),
                ("left", None),
            ] {
                let there = fs::read_to_string(fixture.view(file)).ok();
                assert_eq!(there.as_deref(), text, "{file}");
            }
            for package in ["node_modules/dep", "node_modules/@acme/b", "nowhere"] {
                assert!(fixture.view(package).is_symlink(), "{package}");
            }
            assert!(fs::symlink_metadata(fixture.view("pipe")).is_err());
            write(&fixture.view("left"), "");
        }
        // The author's text is as old as the author's file.
        let time = |file: &Path| fs::metadata(file).unwrap().modified().unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(7);
        give_time(&fixture.root.join("src/a.ts"), old).unwrap();
        fixture.run("", &[]);
        assert_eq!(time(&fixture.view("src/a.ts")), old);
        assert_ne!(time(&fixture.view("src/plain.ts")), old);
    }

    /// What was found for the copy: it has `packages` whole.
    fn found(fixture: &Fixture, packages: &[&str]) {
        let found = serde_json::json!({
            "packages": packages, "around": [], "project": null, "built": [],
        });
        let at = fixture.copy(".supercov/own-dependents.json");
        write(&at, &found.to_string());
    }

    /// A package that uses the project finds the one in the view, where it is
    /// there itself. Any other is left where it is.
    #[test]
    fn a_package_that_the_copy_has_whole_is_whole_in_the_view() {
        let fixture = build();
        let whole = ["node_modules/.pnpm/third@1", "node_modules/@acme/whole"];
        let stored = "node_modules/.pnpm/third@1/node_modules";
        for (file, text) in [
            (&*format!("{stored}/third/lib/index.d.ts"), "third"),
            ("node_modules/.pnpm/other@1/index.d.ts", "other"),
            ("node_modules/.pnpm/node_modules/hoisted/a.d.ts", "hoisted"),
            ("node_modules/@acme/whole/index.d.ts", "whole"),
            ("node_modules/@acme/dep/index.d.ts", "dep"),
        ] {
            write(&fixture.copy(file), text);
        }
        let own = Path::new("../../../../src");
        symlink(own, fixture.copy(&format!("{stored}/own"))).unwrap();
        found(&fixture, &whole);
        for _ in 0..2 {
            fixture.run("", &["--noEmit"]);
            for (path, is_link) in [
                (whole[0], false),
                (whole[1], false),
                (&*format!("{stored}/third"), false),
                (&*format!("{stored}/own"), true),
                ("node_modules/.pnpm/other@1", true),
                ("node_modules/.pnpm/node_modules/hoisted", true),
                ("node_modules/@acme/dep", true),
            ] {
                assert_eq!(fixture.view(path).is_symlink(), is_link, "{path}");
            }
            // `third` finds the text of the author by it.
            for (file, text) in [("third/lib/index.d.ts", "third"), ("own/a.ts", "author")] {
                let file = fixture.view(&format!("{stored}/{file}"));
                assert_eq!(fs::read_to_string(file).unwrap(), text);
            }
        }
        // Not found, each is a link.
        found(&fixture, &[]);
        fixture.run("", &["--noEmit"]);
        assert!(whole.iter().all(|at| fixture.view(at).is_symlink()));
    }

    #[test]
    fn without_a_view_the_compiler_runs_as_it_was_started() {
        let fixture = build();
        let as_it_is = |ran: Ran, arguments: &str| {
            let started = format!("workspace/p {arguments}");
            assert_eq!(ran.started, [started.trim_end()], "{ran:?}");
            assert_eq!((ran.code, &*ran.said), (3, ""));
        };
        // Asked for something else, or outside a run.
        as_it_is(fixture.run("exit 3", &["--watch"]), "--watch");
        let outside = [("SUPERCOV_PROJECT_ROOT", None)];
        let ran = fixture.run_with("exit 3", &["-b"], &outside, false);
        assert_eq!((ran.code, ran.started.len()), (3, 1));
        assert!(ran.started[0].ends_with(" -b"), "{ran:?}");
        // Each step of laying it out, over one that has notes of a build,
        // packages and links.
        fixture.run(BUILD, &[]);
        write(&fixture.copy("node_modules/dep/index.d.ts"), "dep");
        symlink("src", fixture.copy("near")).unwrap();
        let whole = "node_modules/whole";
        write(&fixture.copy(&format!("{whole}/index.d.ts")), "whole");
        write(&fixture.copy(&format!("{whole}/lib/a.d.ts")), "whole");
        symlink("a.d.ts", fixture.copy(&format!("{whole}/lib/link"))).unwrap();
        found(&fixture, &[whole]);
        for step in [
            "fs.file_type#native-typescript.layout.file-type",
            "fs.read_link#native-typescript.layout.read-link",
            "fs.symlink#native-typescript.layout.link",
            "fs.symlink#native-typescript.layout.package",
            "fs.read#native-typescript.layout.notes",
            "fs.open_with#native-typescript.layout.time",
            "fs.hard_link#native-typescript.layout.file,fs.metadata#native-typescript.layout.file",
            "fs.write#workspace.record-unfolded",
            "fs.file_type#native-typescript.whole.file-type",
            "fs.read_link#native-typescript.whole.link",
            "fs.symlink#native-typescript.whole.link",
            "fs.hard_link#native-typescript.whole.file,fs.metadata#native-typescript.whole.file",
        ] {
            let ran = during(step, || fixture.run("exit 3", &["-p", "."]));
            as_it_is(ran, "-p .");
            // Whatever that left is laid out again.
            let ran = fixture.run("exit 4", &["-p", "."]);
            assert_eq!(ran.started, ["types/p -p . --listEmittedFiles"], "{step}");
            for made in ["near", "node_modules/dep"] {
                fs::remove_file(fixture.view(made)).unwrap();
            }
            fs::remove_dir_all(fixture.view(whole)).unwrap();
        }
        // One that cannot be started says so.
        let gone = fixture.root.join("gone");
        assert_eq!(fixture.start(&gone, &[], &[], false).code, 127);
        // One that is stopped has failed, and so has one nobody can wait for.
        assert_eq!(fixture.run("kill -9 $$", &[]).code, 1);
        let ran = during("wait", || fixture.run("exit 0", &[]));
        assert_eq!(ran.code, 1);
    }

    #[test]
    fn it_is_asked_for_colour_where_it_would_have_used_it() {
        let fixture = build();
        for (arguments, variables, terminal, asked) in [
            (&[][..], &[][..], true, true),
            (&[], &[("NO_COLOR", Some(""))], true, true),
            (&[], &[("NO_COLOR", Some("1"))], true, false),
            (&[], &[], false, false),
            (&["--pretty", "false"], &[], true, false),
        ] {
            let ran = fixture.run_with("", arguments, variables, terminal);
            let mut started = ran.started.iter();
            let pretty = started.any(|line| line.ends_with("--listEmittedFiles --pretty"));
            assert_eq!(pretty, asked, "{ran:?}");
        }
    }

    #[test]
    fn a_build_with_every_mutant_in_it_is_of_the_copy_and_by_its_own_notes() {
        let fixture = check();
        let strong = |arguments: &[&str]| {
            let variables = [("SUPERCOV_STRONG", Some("1"))];
            let ran = fixture.run_with(CHECK, arguments, &variables, false);
            assert_eq!(
                ran.started,
                [format!("workspace/p {}", arguments.join(" "))]
            );
            ran.code
        };
        let notes = || fixture.read("node_modules/.tmp/app").unwrap();
        assert_eq!(strong(&["--noCheck"]), 0);
        assert_eq!(notes(), "1\n");
        let own = fixture.root.join("node_modules/.tmp/app");
        assert_eq!(fs::read_to_string(own).unwrap(), "the project's");
        // Its own it finds again.
        let record = fixture.read(".supercov/typescript/node_modules/.tmp/app");
        assert!(record.is_some());
        assert_eq!(strong(&["--noCheck"]), 0);
        // One that writes none has none, and what is around the project is
        // recorded apart.
        assert_eq!(strong(&["--noCheck", "--tsBuildInfoFile", "../x"]), 0);
        let around = fixture.root.join(".supercov/workspaces/workspace/x");
        write(&around, "around");
        assert_eq!(strong(&["--noCheck", "--tsBuildInfoFile", "../x"]), 0);
        assert!(!around.exists());
        // Another pass is none.
        let variables = [("SUPERCOV_STRONG", Some("0"))];
        let ran = fixture.run_with(CHECK, &["-p", "."], &variables, false);
        assert_eq!(ran.started, ["types/p -p . --listEmittedFiles"]);
    }

    #[test]
    fn what_a_link_leads_out_of_the_view_to_is_not_in_it() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonicalize_simplified(directory.path()).unwrap();
        for file in ["tree/a", "out/a"] {
            write(&root.join(file), "");
        }
        symlink("../out", root.join("tree/linked")).unwrap();
        symlink("a", root.join("tree/b")).unwrap();
        for (file, inside) in [
            ("tree/a", true),
            ("tree/new/deep/a", true),
            ("tree/linked/a", false),
            ("tree/linked/new/a", false),
            ("tree/b", false),
            ("out/a", false),
        ] {
            assert_eq!(
                lies_in(&root.join("tree"), &root.join(file)),
                inside,
                "{file}"
            );
        }
    }
}
