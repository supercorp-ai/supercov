//! Go's compiler and vet, started before `go test` asks for them.
//!
//! After an edit `go test` compiles the edited package, then the same files
//! once more with its tests, one after the other wherever another tested
//! package imports it; and a package on top of it waits for a place, which a
//! test binary that is ready holds until the packages before it have started.
//! What it will ask for is known before: what an earlier run asked for, with
//! the files edited since. So the run starts those tools itself, as soon as
//! its copy is ready and in the order their imports allow, and `go test`,
//! whose tools come here first (`-toolexec`), is given what is made, or waits
//! for what is under way.
//!
//! Nothing is guessed. An output answers only the same tool, arguments,
//! environment and files, byte for byte: all that Go asks for is read again
//! when it does, and anything else runs the tool. A package that was made in
//! the same build is known by what its importers read of it, its export data:
//! where an edit leaves that as it was, what was made of it last time is still
//! right, and only the id Go gives the build is another. A tool that failed or
//! printed something is run again too, so what it says is said once, by the
//! one Go started.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::fault_fs as fs;
use crate::fault_process::Launch as _;
use crate::go_tools::{
    cached_contents, contents_of, could_not_start, passed_on, program_identity, tool_variables,
};

/// The hidden command `-toolexec` names: the run's directory and what is kept
/// for the next run, then the tool and its arguments.
pub const AHEAD_COMMAND: &str = "__go-ahead";

/// What stands in a step for what each build names anew.
const OUTPUT: &str = "\u{1}output";
const BUILD: &str = "\u{1}build";
const CONFIG: &str = "\u{1}config";
const EMBEDDED: &str = "\u{1}embedded";
const DIRECTORY: &str = "\u{1}directory";

/// The variables a compiler or vet reads and `go` may set. Their values are
/// written down; of every other of the toolchain's only a digest is, as a
/// proxy's address can hold a password.
const READ_VARIABLES: &[&str] = &[
    "GO386",
    "GOAMD64",
    "GOARCH",
    "GOARM",
    "GOARM64",
    "GODEBUG",
    "GOEXPERIMENT",
    "GOFIPS140",
    "GOMIPS",
    "GOMIPS64",
    "GOOS",
    "GOPPC64",
    "GORISCV64",
    "GOROOT",
    "GOWASM",
    "PWD",
    "TOOLEXEC_IMPORTPATH",
];

/// A file a tool reads of another package: its export data, or what vet found
/// out about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Read {
    /// In Go's build cache, whose names say a file's contents.
    Cached(String),
    /// Made in the same build, by the step of this name.
    Made(String),
}

/// A piece of the configuration Go wrote for a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Part {
    Text(String),
    Read(usize),
    Output(usize),
    /// The package itself without its tests, which Go names to one that has
    /// them and no tool opens: a package does not import itself.
    Unread,
}

/// One start of a tool, as Go asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Step {
    /// The tool and the package, a test's variant told apart:
    /// `compile app [app.test]`.
    name: String,
    tool: String,
    /// Which program that is.
    program: String,
    directory: String,
    variables: Vec<(String, String)>,
    /// The digest of all of the toolchain's variables.
    environment: String,
    arguments: Vec<String>,
    config: Vec<Part>,
    /// The configuration of a package's embedded files.
    embedded: Option<String>,
    /// What each `Part::Read` names.
    reads: Vec<Read>,
    sources: Vec<(String, String)>,
    /// The Go files beside its sources, by their names.
    beside: String,
    /// The id Go gave the build.
    build: String,
    /// Go's build cache.
    cache: Option<PathBuf>,
    /// What it was made of the last time, where its tool passed and printed
    /// nothing.
    identity: String,
}

/// What of a step decides whether it is needed, and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Asked {
    sources: Vec<(String, String)>,
    beside: String,
    makers: BTreeSet<String>,
    build: String,
}

/// A step and where Go wants its outputs.
struct Ask {
    step: Step,
    outputs: Vec<PathBuf>,
}

fn digest<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut hash = Sha256::new();
    parts.into_iter().for_each(|part| {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    });
    format!("{:x}", hash.finalize())
}

/// TRACE: for measuring, not to be merged.
fn trace(what: &str) {
    use std::io::Write as _;
    let Some(path) = std::env::var_os("SUPERCOV_GO_AHEAD_TRACE") else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(format!("{now} {what}\n").as_bytes());
    }
}

fn named(name: &str) -> String {
    digest([name.as_bytes()])
}

/// The file that says which step made `output`.
fn maker_of(directory: &Path, output: &Path) -> PathBuf {
    directory
        .join("made")
        .join(named(&output.to_string_lossy()))
}

/// The Go files of a source's directory, by their names.
fn beside(source: &Path) -> String {
    let mut names = source
        .parent()
        .into_iter()
        .filter_map(|directory| fs::read_dir(directory).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| Path::new(name).extension() == Some(OsStr::new("go")))
        .collect::<Vec<_>>();
    names.sort();
    digest(names.iter().map(|name| name.as_encoded_bytes()))
}

/// The packages of Go's build cache that were made while their importers were
/// known, by their contents: the digest of their export data.
#[derive(Default)]
struct Exports(BTreeMap<String, String>);

const EXPORTS: &str = "exports";

impl Exports {
    fn read(kept: &Path) -> Self {
        let text = fs::read_to_string(kept.join(EXPORTS)).unwrap_or_default();
        Self(
            text.lines()
                .filter_map(|line| line.split_once(' '))
                .map(|(contents, exports)| (contents.to_owned(), exports.to_owned()))
                .collect(),
        )
    }

    /// What a tool reads of the file at `path`, by a digest.
    fn digest(&self, path: &Path) -> Option<String> {
        match cached_contents(path) {
            Some(contents) => Some(
                self.0
                    .get(contents)
                    .map_or(contents, String::as_str)
                    .to_owned(),
            ),
            None => read_digest(path),
        }
    }
}

/// What a tool reads of the file at `path`: of an archive its export data and
/// which compiler wrote it, not the build id that lies between them.
fn read_digest(path: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut file = fs::open(path).ok()?;
    let mut bytes = Vec::new();
    (&mut file).take(68).read_to_end(&mut bytes).ok()?;
    if !bytes.starts_with(b"!<arch>\n__.PKGDEF ") {
        file.read_to_end(&mut bytes).ok()?;
        return Some(format!("{:x}", Sha256::digest(&bytes)));
    }
    let size = std::str::from_utf8(bytes.get(56..66)?).ok()?;
    let size = size.trim().parse::<u64>().ok()?;
    bytes.clear();
    file.take(size).read_to_end(&mut bytes).ok()?;
    let line = memchr::memchr(b'\n', &bytes)?;
    let data = memchr::memmem::find(&bytes, b"\n$$B\n")?;
    Some(digest([&bytes[..line], &bytes[data..]]))
}

impl Step {
    /// What an output of this step is made of, each of its reads with the
    /// digest of what is there now.
    fn made_of(&self, digests: &[String]) -> String {
        let variables = self
            .variables
            .iter()
            .map(|(name, value)| format!("{name}={value}"));
        // How many threads a compiler takes says nothing about its output.
        let arguments = self
            .arguments
            .iter()
            .filter(|argument| !argument.starts_with("-c="))
            .cloned();
        let config = self.config.iter().map(|part| match part {
            Part::Text(text) => format!("t{text}"),
            Part::Read(at) => format!("r{}", digests[*at]),
            Part::Output(at) => format!("o{at}"),
            Part::Unread => "u".to_owned(),
        });
        let sources = self
            .sources
            .iter()
            .map(|(path, contents)| format!("{path}={contents}"));
        let said = [
            self.name.clone(),
            self.program.clone(),
            self.directory.clone(),
            self.environment.clone(),
            format!("{:?}", self.embedded),
        ]
        .into_iter()
        .chain(variables)
        .chain(["arguments".to_owned()])
        .chain(arguments)
        .chain(["config".to_owned()])
        .chain(config)
        .chain(["sources".to_owned()])
        .chain(sources)
        .collect::<Vec<_>>();
        digest(said.iter().map(String::as_bytes))
    }

    /// The build id written where Go's is not known yet, as long as Go's.
    fn placeholder(&self) -> String {
        let letters = self.identity.chars().cycle();
        letters.take(self.build.len()).collect()
    }

    /// What `kept` has of the step of this name.
    fn last(kept: &Path, name: &str) -> Option<Self> {
        let file = kept.join(format!("{}.json", named(name)));
        serde_json::from_slice(&fs::read(file).ok()?).ok()
    }

    fn is_vet(&self) -> bool {
        self.name.starts_with("vet ")
    }

    /// Its configuration, each file it reads and writes where it is given.
    fn configured(&self, reads: &[String], outputs: &[String]) -> String {
        let written = |path: &str| {
            if self.is_vet() {
                serde_json::to_string(path).expect("plain text")
            } else {
                path.to_owned()
            }
        };
        self.config
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.clone(),
                Part::Read(at) => written(&reads[*at]),
                Part::Output(at) => written(&outputs[*at]),
                Part::Unread => written(""),
            })
            .collect()
    }

    fn asked(&self) -> Asked {
        Asked {
            sources: self.sources.clone(),
            beside: self.beside.clone(),
            makers: self
                .reads
                .iter()
                .filter_map(|read| match read {
                    Read::Made(maker) => Some(maker.clone()),
                    Read::Cached(_) => None,
                })
                .collect(),
            build: self.build.clone(),
        }
    }
}

/// A configuration being taken apart: what it reads, and where Go has it.
struct Reads<'a> {
    directory: &'a Path,
    reads: Vec<Read>,
    paths: Vec<String>,
}

impl Reads<'_> {
    /// The place of `path` among the reads. `None` where it was made in this
    /// build by a tool that is not known here.
    fn place(&mut self, path: &str) -> Option<usize> {
        if let Some(at) = self.paths.iter().position(|known| known == path) {
            return Some(at);
        }
        self.reads
            .push(if cached_contents(Path::new(path)).is_some() {
                Read::Cached(path.to_owned())
            } else {
                let maker = maker_of(self.directory, Path::new(path));
                Read::Made(fs::read_to_string(maker).ok()?)
            });
        self.paths.push(path.to_owned());
        Some(self.paths.len() - 1)
    }
}

type Found = (Vec<PathBuf>, Vec<String>);

impl Ask {
    /// `None` for a tool that is neither, and for what is not known here:
    /// assembly, C, coverage of Go's own.
    fn of(
        directory: &Path,
        exports: &Exports,
        tool: &OsStr,
        arguments: &[OsString],
        environment: &[(OsString, OsString)],
    ) -> Option<Self> {
        let kind = Path::new(tool).file_stem()?.to_str()?;
        let arguments = arguments
            .iter()
            .map(|argument| argument.to_str())
            .collect::<Option<Vec<_>>>()?;
        let variable = |name: &str| {
            environment
                .iter()
                .find(|(known, _)| known == name)
                .and_then(|(_, value)| value.to_str())
        };
        let mut step = Step {
            name: format!("{kind} {}", variable("TOOLEXEC_IMPORTPATH")?),
            tool: tool.to_str()?.to_owned(),
            program: program_identity(Path::new(tool))?,
            directory: std::env::current_dir().ok()?.to_str()?.to_owned(),
            variables: READ_VARIABLES
                .iter()
                .filter_map(|name| Some(((*name).to_owned(), variable(name)?.to_owned())))
                .collect(),
            environment: digest(
                tool_variables(environment)
                    .iter()
                    .map(|variable| variable.as_bytes()),
            ),
            arguments: Vec::new(),
            config: Vec::new(),
            embedded: None,
            reads: Vec::new(),
            sources: Vec::new(),
            beside: String::new(),
            build: String::new(),
            cache: variable("GOCACHE").map(PathBuf::from),
            identity: String::new(),
        };
        let mut reads = Reads {
            directory,
            reads: Vec::new(),
            paths: Vec::new(),
        };
        let (outputs, sources) = match kind {
            "compile" => step.compile(&arguments, &mut reads)?,
            "vet" => step.vet(&arguments, &mut reads)?,
            _ => return None,
        };
        step.reads = reads.reads;
        let digests = reads
            .paths
            .iter()
            .map(|path| exports.digest(Path::new(path)))
            .collect::<Option<Vec<_>>>()?;
        let at = Path::new(&step.directory);
        step.sources = sources
            .iter()
            .map(|path| {
                let path = at.join(path);
                Some((path.to_str()?.to_owned(), contents_of(&path)?))
            })
            .collect::<Option<_>>()?;
        step.beside = beside(Path::new(&step.sources.first()?.0));
        step.identity = step.made_of(&digests);
        Some(Self { step, outputs })
    }
}

impl Step {
    fn compile(&mut self, arguments: &[&str], reads: &mut Reads) -> Option<Found> {
        let after = |flag: &str| {
            let at = arguments.iter().position(|argument| *argument == flag)?;
            arguments.get(at + 1).copied()
        };
        let output = after("-o")?;
        let work = Path::new(output).parent()?.to_str()?;
        let package = after("-p")?;
        let mut sources = Vec::new();
        let mut words = arguments.iter();
        while let Some(word) = words.next() {
            self.arguments.push((*word).to_owned());
            let said = match *word {
                "-o" => words.next().map(|_| OUTPUT.to_owned()),
                "-buildid" => {
                    self.build = (*words.next()?).to_owned();
                    Some(BUILD.to_owned())
                }
                "-trimpath" => Some(words.next()?.replace(work, DIRECTORY)),
                "-importcfg" => {
                    self.imports(&fs::read_to_string(words.next()?).ok()?, package, reads)?;
                    Some(CONFIG.to_owned())
                }
                "-embedcfg" => {
                    let text = fs::read_to_string(words.next()?).ok()?;
                    sources.extend(embedded_files(&text)?);
                    self.embedded = Some(text);
                    Some(EMBEDDED.to_owned())
                }
                "-symabis" | "-asmhdr" => return None,
                _ if word.starts_with("-coveragecfg") || word.starts_with("-pgoprofile") => {
                    return None;
                }
                _ if word.contains(work) => return None,
                _ => {
                    if word.ends_with(".go") && !word.starts_with('-') {
                        sources.push((*word).to_owned());
                    }
                    None
                }
            };
            self.arguments.extend(said);
        }
        // The package's own file first, whose directory it is.
        sources.sort_by_key(|source| !source.ends_with(".go"));
        (!self.build.is_empty()).then(|| (vec![PathBuf::from(output)], sources))
    }

    /// An importcfg: a file for each package.
    fn imports(&mut self, text: &str, package: &str, reads: &mut Reads) -> Option<()> {
        for line in text.split_inclusive('\n') {
            let file = line
                .strip_prefix("packagefile ")
                .and_then(|named| named.split_once('='))
                .map(|(name, path)| (name, path.trim_end()));
            match file {
                Some((name, _)) if name == package => {}
                Some((_, path)) => {
                    let (before, after) = line.split_once(path)?;
                    self.config.push(Part::Text(before.to_owned()));
                    self.config.push(Part::Read(reads.place(path)?));
                    self.config.push(Part::Text(after.to_owned()));
                }
                None => self.config.push(Part::Text(line.to_owned())),
            }
        }
        Some(())
    }

    fn vet(&mut self, arguments: &[&str], reads: &mut Reads) -> Option<Found> {
        let (config, flags) = arguments.split_last()?;
        let work = Path::new(config).parent()?.to_str()?;
        let text = config
            .ends_with(".cfg")
            .then(|| fs::read_to_string(config).ok())??;
        let value = serde_json::from_str::<serde_json::Value>(&text).ok()?;
        let quoted = |path: &str| serde_json::to_string(path).expect("plain text");
        let package = value.get("ImportPath")?.as_str()?;
        let mut known = BTreeMap::new();
        for files in ["PackageFile", "PackageVetx"] {
            for (name, path) in value.get(files)?.as_object()? {
                let path = path.as_str()?;
                let part = if name == package {
                    Part::Unread
                } else {
                    Part::Read(reads.place(path)?)
                };
                known.insert(quoted(path), part);
            }
        }
        let outputs = ["VetxOutput", "Stdout"]
            .iter()
            .filter_map(|name| value.get(name)?.as_str())
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        for (at, output) in outputs.iter().enumerate() {
            known.insert(quoted(output.to_str()?), Part::Output(at));
        }
        self.config = split_at_strings(&text, &known);
        // An output that is not known here.
        let work = quoted(work);
        let work = work.trim_matches('"');
        let unknown = self
            .config
            .iter()
            .any(|part| matches!(part, Part::Text(text) if text.contains(work)));
        if unknown || outputs.is_empty() {
            return None;
        }
        let sources = ["GoFiles", "NonGoFiles", "IgnoredFiles"]
            .iter()
            .filter_map(|name| value.get(name)?.as_array())
            .flatten()
            .map(|path| path.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        self.arguments = flags
            .iter()
            .map(|flag| (*flag).to_owned())
            .chain([CONFIG.to_owned()])
            .collect();
        Some((outputs, sources))
    }
}

/// The files an `-embedcfg` names.
fn embedded_files(text: &str) -> Option<Vec<String>> {
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let files = value.get("Files")?.as_object()?.values();
    files.map(|path| path.as_str().map(str::to_owned)).collect()
}

/// The JSON `text` in pieces, each string of `known` a piece of its own.
fn split_at_strings(text: &str, known: &BTreeMap<String, Part>) -> Vec<Part> {
    let bytes = text.as_bytes();
    let (mut parts, mut from, mut at) = (Vec::new(), 0, 0);
    while let Some(open) = memchr::memchr(b'"', &bytes[at..]).map(|open| at + open) {
        let mut end = open + 1;
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        at = (end + 1).min(bytes.len());
        if let Some(part) = known.get(&text[open..at]) {
            parts.push(Part::Text(text[from..open].to_owned()));
            parts.push(part.clone());
            from = at;
        }
    }
    parts.push(Part::Text(text[from..].to_owned()));
    parts
}

/// The files of one step's output in a run's directory.
struct Place {
    /// Held by whoever makes the output while it is made.
    lock: PathBuf,
    config: PathBuf,
    embedded: PathBuf,
    outputs: [PathBuf; 2],
    said: PathBuf,
    /// Where the output is, once all of it is and nothing was printed.
    ready: PathBuf,
}

/// Who makes a step's output.
enum Claim {
    /// This process, while it holds the lock.
    Own(std::fs::File),
    /// Another one, which is done now.
    Other,
}

impl Place {
    fn of(directory: &Path, identity: &str) -> Self {
        let named = |kind: &str| directory.join(format!("{identity}.{kind}"));
        Self {
            lock: named("lock"),
            config: named("cfg"),
            embedded: named("embed"),
            outputs: [named("a"), named("out")],
            said: named("said"),
            ready: named("ready"),
        }
    }

    /// The lock, where nobody makes the output yet: locked before it has its
    /// name, so none can find it and not wait.
    fn claim(&self) -> Option<Claim> {
        let own = self
            .lock
            .with_extension(format!("lock.{}", std::process::id()));
        let lock = fs::open_with(
            std::fs::OpenOptions::new().write(true).create_new(true),
            &own,
        )
        .ok()?;
        lock.lock().ok()?;
        let named = fs::hard_link(&own, &self.lock);
        let _ = fs::remove_file(&own);
        if named.is_ok() {
            return Some(Claim::Own(lock));
        }
        fs::open(&self.lock).ok()?.lock_shared().ok()?;
        Some(Claim::Other)
    }

    /// Where the output is.
    fn made(&self) -> Option<PathBuf> {
        fs::read_to_string(&self.ready).ok().map(PathBuf::from)
    }

    /// Says that all of the output is at `made`.
    fn ready(&self, made: &Path) -> Option<()> {
        fs::write(&self.ready, made.to_str()?).ok()
    }

    /// Makes the output of `step` what `last` made of the same, if it did.
    fn fill(&self, step: &Step, last: &Step, kept: &Path) -> Option<()> {
        if last.identity != step.identity {
            return None;
        }
        if step.is_vet() {
            for (from, to) in kept_outputs(kept, &step.name).iter().zip(&self.outputs) {
                if from.exists() {
                    fs::copy(from, to).ok()?;
                }
            }
        } else {
            let archive = cached_output(last.cache.as_ref()?, &last.build)?;
            let bytes = fs::read(archive).ok()?;
            let build = build_id(&bytes)?.to_owned();
            let placeholder = step.placeholder();
            if build.len() != placeholder.len() {
                return None;
            }
            fs::write(&self.outputs[0], renamed(bytes, &build, &placeholder)).ok()?;
        }
        self.ready(&self.outputs[0])
    }
}

/// Where vet's outputs are kept.
fn kept_outputs(kept: &Path, name: &str) -> [PathBuf; 2] {
    let name = named(name);
    ["facts", "stdout"].map(|kind| kept.join(format!("{name}.{kind}")))
}

/// `archive` with the build id `from` as `to`, of the same length.
fn renamed(mut archive: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    let places = memchr::memmem::find_iter(&archive, from.as_bytes()).collect::<Vec<_>>();
    places
        .into_iter()
        .for_each(|at| archive[at..at + to.len()].copy_from_slice(to.as_bytes()));
    archive
}

/// An archive's build id: which action made it, and what is in it.
fn build_id(archive: &[u8]) -> Option<&str> {
    let head = &archive[..archive.len().min(1024)];
    let at = memchr::memmem::find(head, b"\nbuild id \"")? + 11;
    let end = at + memchr::memchr(b'"', &head[at..])?;
    std::str::from_utf8(&head[at..end]).ok()
}

/// Runs the tool `arguments` names (the run's directory, what is kept for the
/// next one, the tool, its arguments), or gives what was made ahead; the exit
/// code.
pub fn run_ahead(arguments: &[OsString]) -> i32 {
    use std::io::Write as _;
    let [directory, kept, tool, arguments @ ..] = arguments else {
        let _ = writeln!(
            std::io::stderr(),
            "{AHEAD_COMMAND}: no directories and tool"
        );
        return 2;
    };
    let (directory, kept) = (Path::new(directory), Path::new(kept));
    let environment = std::env::vars_os().collect::<Vec<_>>();
    let imported = std::env::var("TOOLEXEC_IMPORTPATH").unwrap_or_default();
    let short = Path::new(tool)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if arguments == ["-V=full"] {
        trace(&format!("version {short}"));
        return version(kept, tool, arguments, &environment);
    }
    trace(&format!("ask {short} {imported}"));
    let ask = Ask::of(
        directory,
        &Exports::read(kept),
        tool,
        arguments,
        &environment,
    );
    let Some(ask) = ask else {
        trace(&format!("unknown {short} {imported}"));
        let code = passed_on(tool, arguments);
        trace(&format!("ran {short} {imported}"));
        return code;
    };
    ask.write_down(directory);
    let place = Place::of(directory, &ask.step.identity);
    trace(&format!("known {short} {imported}"));
    let held = match place.claim() {
        // Not begun yet: made here, for Go and for what is ahead of it.
        Some(Claim::Own(held)) => {
            if let Some(last) = Step::last(kept, &ask.step.name) {
                trace(&format!("last {short} {imported}"));
                place.fill(&ask.step, &last, kept);
            }
            Some(held)
        }
        Some(Claim::Other) => None,
        None => return passed_on(tool, arguments),
    };
    trace(&format!(
        "{} {short} {imported}",
        if held.is_some() { "own" } else { "waited" }
    ));
    if ask.given(&place).is_some() {
        trace(&format!("given {short} {imported}"));
        // TRACE: does Go's own tool make the same, byte for byte?
        if std::env::var_os("SUPERCOV_GO_AHEAD_VERIFY").is_some() {
            let now = || {
                let outputs = ask.outputs.iter();
                outputs
                    .map(|path| std::fs::read(path).ok())
                    .collect::<Vec<_>>()
            };
            let given = now();
            ask.outputs.iter().for_each(|path| {
                let _ = std::fs::remove_file(path);
            });
            let code = passed_on(tool, arguments);
            let same = code == 0 && given == now();
            let said = if same { "SAME" } else { "DIFFERENT" };
            trace(&format!("{said} {short} {imported}"));
            return code;
        }
        return 0;
    }
    let ran = match Command::new(tool).args(arguments).launch_output() {
        Ok(ran) => ran,
        Err(error) => return could_not_start(tool, &error),
    };
    trace(&format!("ran {short} {imported}"));
    let _ = std::io::stdout().write_all(&ran.stdout);
    let _ = std::io::stderr().write_all(&ran.stderr);
    if held.is_some() && ran.status.success() && ran.stdout.is_empty() && ran.stderr.is_empty() {
        let _ = ask.hand_on(&place);
    }
    ran.status.code().unwrap_or(1)
}

/// What the tool says it is, which Go asks each tool on every start.
fn version(
    kept: &Path,
    tool: &OsStr,
    arguments: &[OsString],
    environment: &[(OsString, OsString)],
) -> i32 {
    use std::io::Write as _;
    let program = program_identity(Path::new(tool)).unwrap_or_default();
    let variables = tool_variables(environment);
    let name = digest(
        [program.as_bytes()]
            .into_iter()
            .chain(variables.iter().map(|variable| variable.as_bytes())),
    );
    let said = kept.join(format!("{name}.version"));
    if let Ok(known) = fs::read(&said) {
        let _ = std::io::stdout().write_all(&known);
        return 0;
    }
    let ran = match Command::new(tool).args(arguments).launch_output() {
        Ok(ran) => ran,
        Err(error) => return could_not_start(tool, &error),
    };
    let _ = std::io::stdout().write_all(&ran.stdout);
    let _ = std::io::stderr().write_all(&ran.stderr);
    if ran.status.success() && ran.stderr.is_empty() && !program.is_empty() {
        let part = said.with_extension(format!("version.{}", std::process::id()));
        let _ = fs::write(&part, &ran.stdout).and_then(|()| fs::rename(&part, &said));
    }
    ran.status.code().unwrap_or(1)
}

impl Ask {
    /// The outputs made ahead, where Go wants them.
    fn given(&self, place: &Place) -> Option<()> {
        let made = place.made()?;
        if made != place.outputs[0] {
            return None;
        }
        for (made, wanted) in place.outputs.iter().zip(&self.outputs) {
            // Vet makes no file where it has nothing to say.
            let Ok(bytes) = fs::read(made) else {
                continue;
            };
            let bytes = if self.step.is_vet() {
                bytes
            } else {
                renamed(bytes, &self.step.placeholder(), &self.step.build)
            };
            fs::write(wanted, bytes).ok()?;
        }
        Some(())
    }

    /// The outputs the tool Go started made, for the steps ahead of it: vet's
    /// are kept from here, a package from Go's cache.
    fn hand_on(&self, place: &Place) -> Option<()> {
        if self.step.is_vet() {
            for (made, to) in self.outputs.iter().zip(&place.outputs) {
                if made.exists() {
                    fs::copy(made, to).ok()?;
                }
            }
        }
        place.ready(&self.outputs[0])
    }

    /// Notes what was asked for: which step makes each output, for the steps
    /// that read them, and the step itself, for the next run.
    fn write_down(&self, directory: &Path) {
        for output in &self.outputs {
            let _ = fs::write(maker_of(directory, output), &self.step.name);
        }
        let step = serde_json::to_vec(&self.step).expect("plain data serializes");
        let _ = fs::write(directory.join("asked").join(named(&self.step.name)), step);
    }
}

/// What a project keeps of one command's steps.
#[derive(Default, Serialize, Deserialize)]
struct Index {
    steps: BTreeMap<String, Asked>,
}

const INDEX: &str = "index.json";

/// Where the steps of `command` are kept, as it runs in `environment`: other
/// flags compile other things.
pub(crate) fn kept_for(
    root: &Path,
    command: &[String],
    environment: &[(OsString, OsString)],
) -> PathBuf {
    let variables = tool_variables(environment);
    let kind = crate::go_kept::kind();
    let name = digest(
        [kind.as_str()]
            .into_iter()
            .chain(command.iter().map(String::as_str))
            .chain(["environment"])
            .chain(variables.iter().map(String::as_str))
            .map(str::as_bytes),
    );
    root.join(".supercov/cache/go-ahead").join(&name[..32])
}

impl Index {
    fn read(kept: &Path) -> Self {
        fs::read(kept.join(INDEX))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
}

/// The tools started ahead of one `go test`, and what they are kept in.
pub(crate) struct Ahead {
    directory: PathBuf,
    kept: PathBuf,
    ended: Arc<AtomicBool>,
    worker: Option<crate::threads::Thread<()>>,
}

impl Ahead {
    /// Starts what the edits since the last run made necessary. `directory`
    /// is this run's, `kept` where the last run left what Go asked for, and
    /// `environment` what the command runs in.
    pub(crate) fn start(
        directory: PathBuf,
        kept: PathBuf,
        environment: Vec<(OsString, OsString)>,
    ) -> std::io::Result<Self> {
        trace("start");
        fs::create_dir_all(directory.join("asked"))?;
        fs::create_dir_all(directory.join("made"))?;
        fs::create_dir_all(&kept)?;
        let ended = Arc::new(AtomicBool::new(false));
        let worker = {
            let (directory, kept, ended) = (directory.clone(), kept.clone(), ended.clone());
            crate::threads::spawn(move || {
                Making {
                    directory,
                    exports: Exports::read(&kept),
                    environment,
                    ended,
                    state: Mutex::new(Tasks::of(&kept)),
                    changed: Condvar::new(),
                    kept,
                }
                .all();
            })
        };
        Ok(Self {
            directory,
            kept,
            ended,
            worker: Some(worker),
        })
    }

    /// `command` with its tools started through Supercov, where it is `go
    /// test` itself.
    pub(crate) fn command(
        &self,
        command: &[String],
        ambient: Option<&str>,
        program: &Path,
    ) -> Vec<String> {
        crate::go_tools::with_tools_through(
            command,
            ambient,
            program,
            AHEAD_COMMAND,
            &[&self.directory, &self.kept],
        )
    }

    /// `go test` ended: what is still being made is for nobody. What it asked
    /// for is kept for the next run.
    pub(crate) fn end(mut self) {
        trace("go-ended");
        self.stop();
        trace("stopped");
        let mut index = Index::read(&self.kept);
        let mut exports = Exports::read(&self.kept);
        let asked = fs::read_dir(self.directory.join("asked"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| self.keep(&entry.path(), &mut exports))
            .collect::<Vec<_>>();
        if !asked.is_empty() {
            index.steps.extend(asked);
            let text = serde_json::to_vec(&index).expect("plain data serializes");
            let _ = fs::write(self.kept.join(INDEX), text);
            let lines = exports
                .0
                .iter()
                .map(|(contents, exports)| format!("{contents} {exports}\n"))
                .collect::<String>();
            let _ = fs::write(self.kept.join(EXPORTS), lines);
        }
        trace("kept");
    }

    /// Keeps the step noted at `asked`, with what it made.
    fn keep(&self, asked: &Path, exports: &mut Exports) -> Option<(String, Asked)> {
        let mut step = serde_json::from_slice::<Step>(&fs::read(asked).ok()?).ok()?;
        let place = Place::of(&self.directory, &step.identity);
        if !place.ready.exists() {
            step.identity.clear();
        } else if step.is_vet() {
            for (from, to) in place
                .outputs
                .iter()
                .zip(kept_outputs(&self.kept, &step.name))
            {
                let _ = fs::remove_file(&to);
                let _ = fs::rename(from, to);
            }
        } else if let Some(archive) = cached_output(step.cache.as_ref()?, &step.build)
            && let Some(contents) = cached_contents(&archive)
        {
            exports
                .0
                .insert(contents.to_owned(), read_digest(&archive)?);
        }
        let file = self.kept.join(format!("{}.json", named(&step.name)));
        let text = serde_json::to_vec(&step).expect("plain data serializes");
        fs::write(file, text).ok()?;
        Some((step.name.clone(), step.asked()))
    }

    fn stop(&mut self) {
        self.ended.store(true, Ordering::Release);
        self.worker
            .take()
            .into_iter()
            .for_each(|worker| drop(worker.join()));
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where Go's build cache has what the build `build` made.
fn cached_output(cache: &Path, build: &str) -> Option<PathBuf> {
    use base64::Engine as _;
    let action = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(build.split('/').next()?)
        .ok()?;
    let action = action
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let entry = fs::read_dir(cache.join(action.get(..2)?))
        .ok()?
        .flatten()
        .find(|entry| {
            let name = entry.file_name();
            name.to_str()
                .is_some_and(|name| name.starts_with(&action) && name.ends_with("-a"))
        })?;
    let text = fs::read_to_string(entry.path()).ok()?;
    let output = text.split_whitespace().nth(2)?;
    let path = cache.join(output.get(..2)?).join(format!("{output}-d"));
    path.is_file().then_some(path)
}

/// The part of an archive's build id that says what is in it, as Go wrote it
/// once the archive was made.
fn content_id(archive: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut head = Vec::new();
    fs::open(archive)
        .ok()?
        .take(1024)
        .read_to_end(&mut head)
        .ok()?;
    Some(build_id(&head)?.rsplit_once('/')?.1.to_owned())
}

/// The same, as Go will work it out: a digest of the archive with nothing
/// where its build id is.
fn future_content_id(archive: &Path, placeholder: &str) -> Option<String> {
    use base64::Engine as _;
    let mut bytes = fs::read(archive).ok()?;
    let places = memchr::memmem::find_iter(&bytes, placeholder.as_bytes()).collect::<Vec<_>>();
    places
        .into_iter()
        .for_each(|at| bytes[at..at + placeholder.len()].fill(0));
    let digest = Sha256::digest(&bytes);
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&digest[..15]))
}

/// A step to make, and what it waits for.
struct Task {
    step: Step,
    /// Where each of its `reads` is, once it is known.
    paths: Vec<Option<String>>,
    /// The tasks that make what it reads and are not done.
    waits_for: BTreeSet<usize>,
    /// Whether it was edited, or something it reads came out different.
    needed: bool,
    /// The bytes compiled from its start to the end of the last step that
    /// needs it.
    rank: u64,
    begun: bool,
    done: bool,
}

/// TRACE: which way of starting ahead is being measured.
fn mode() -> String {
    std::env::var("SUPERCOV_GO_AHEAD_MODE").unwrap_or_default()
}

#[derive(Default)]
struct Tasks {
    tasks: Vec<Task>,
    under_way: usize,
}

/// A file now: its digest and its bytes.
type Now<'a> = BTreeMap<&'a str, Option<(String, u64)>>;

impl Tasks {
    /// The steps the last run asked for that an edit since has changed, or
    /// that read what another of them makes.
    fn of(kept: &Path) -> Self {
        let index = Index::read(kept);
        let files = index
            .steps
            .values()
            .flat_map(|asked| asked.sources.iter().map(|(path, _)| path.as_str()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let now = crate::threads::parallel_map(&files, |path| {
            let bytes = fs::read(path).ok()?;
            Some((format!("{:x}", Sha256::digest(&bytes)), bytes.len() as u64))
        });
        let now = files.into_iter().zip(now).collect::<Now>();
        // A step after the ones whose output it reads.
        let (mut order, mut seen) = (Vec::new(), BTreeSet::new());
        for name in index.steps.keys() {
            in_order(&index, name, &mut seen, &mut order);
        }
        let mut places = BTreeMap::<&str, Option<usize>>::new();
        let mut making = Self::default();
        for name in order {
            let asked = &index.steps[name];
            let edited = asked.sources.iter().any(|(path, contents)| {
                now[path.as_str()]
                    .as_ref()
                    .is_none_or(|(now, _)| now != contents)
            });
            let reads_new = asked
                .makers
                .iter()
                .any(|maker| places.contains_key(maker.as_str()));
            if edited || reads_new {
                let task = making.task(kept, name, edited, &index, &places, &now);
                places.insert(name, task.is_some().then_some(making.tasks.len()));
                making.tasks.extend(task);
            }
        }
        // From the last to the first: each is worth what waits for it too.
        for at in (0..making.tasks.len()).rev() {
            let after = making
                .tasks
                .iter()
                .filter(|task| task.waits_for.contains(&at))
                .map(|task| task.rank)
                .max();
            making.tasks[at].rank += after.unwrap_or_default();
        }
        making
    }

    /// `None` where something it reads cannot be told: made by a step that is
    /// not known any more, or no longer in Go's cache; and where a file came
    /// to the package or went, which decides what Go gives the tool.
    fn task(
        &mut self,
        kept: &Path,
        name: &str,
        needed: bool,
        index: &Index,
        places: &BTreeMap<&str, Option<usize>>,
        now: &Now,
    ) -> Option<Task> {
        let mut step = Step::last(kept, name)?;
        let mut rank = 0;
        for (path, contents) in &mut step.sources {
            let (digest, bytes) = now.get(path.as_str())?.as_ref()?;
            digest.clone_into(contents);
            rank += bytes;
        }
        if step.beside != beside(Path::new(&step.sources.first()?.0)) {
            return None;
        }
        let mut waits_for = BTreeSet::new();
        let paths = step
            .reads
            .iter()
            .map(|read| match read {
                Read::Cached(path) => Some(Some(path.clone())),
                Read::Made(maker) => match places.get(maker.as_str()) {
                    Some(Some(task)) => {
                        waits_for.insert(*task);
                        Some(None)
                    }
                    Some(None) => None,
                    None => {
                        let build = &index.steps.get(maker)?.build;
                        let path = cached_output(step.cache.as_ref()?, build)?;
                        Some(Some(path.to_str()?.to_owned()))
                    }
                },
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Task {
            step,
            paths,
            waits_for,
            needed,
            rank,
            begun: false,
            done: false,
        })
    }

    /// The step to begin next: of those that wait for nothing the one with
    /// most behind it.
    fn next(&mut self) -> Option<usize> {
        // Nothing it reads came out different: Go has it from the last build.
        while let Some(at) = self
            .tasks
            .iter()
            .position(|task| task.is_ready() && !task.needed)
        {
            self.tasks[at].begun = true;
            self.tasks[at].done = true;
            let path = self.tasks[at].step.last_output();
            self.done(at, path, false);
        }
        let next = (0..self.tasks.len())
            .filter(|at| self.tasks[*at].is_ready())
            .max_by_key(|at| self.tasks[*at].rank)?;
        self.tasks[next].begun = true;
        self.under_way += 1;
        Some(next)
    }

    /// `at` is made, at `path`; the steps that read it are told.
    fn done(&mut self, at: usize, path: Option<String>, different: bool) {
        let made = Read::Made(self.tasks[at].step.name.clone());
        for task in &mut self.tasks {
            if task.waits_for.remove(&at) {
                task.needed |= different;
                for (read, known) in task.step.reads.iter().zip(&mut task.paths) {
                    if *read == made {
                        known.clone_from(&path);
                    }
                }
            }
        }
    }
}

fn in_order<'a>(
    index: &'a Index,
    name: &'a str,
    seen: &mut BTreeSet<&'a str>,
    order: &mut Vec<&'a str>,
) {
    let Some(asked) = index.steps.get(name).filter(|_| seen.insert(name)) else {
        return;
    };
    asked
        .makers
        .iter()
        .for_each(|maker| in_order(index, maker, seen, order));
    order.push(name);
}

impl Step {
    /// Where Go's cache has the package this step made the last time.
    fn last_output(&self) -> Option<String> {
        let path = cached_output(self.cache.as_ref()?, &self.build)?;
        path.to_str().map(str::to_owned)
    }
}

impl Task {
    fn is_ready(&self) -> bool {
        !self.begun && self.waits_for.is_empty()
    }
}

/// The making of a run's tasks.
struct Making {
    directory: PathBuf,
    kept: PathBuf,
    exports: Exports,
    environment: Vec<(OsString, OsString)>,
    ended: Arc<AtomicBool>,
    state: Mutex<Tasks>,
    changed: Condvar,
}

impl Making {
    fn all(&self) {
        if mode() == "wrap" {
            return;
        }
        let tasks = self.state().tasks.len();
        trace(&format!("ahead-plans {tasks}"));
        let at_once = std::thread::available_parallelism().map_or(1, usize::from);
        crate::threads::run_workers(at_once.min(tasks), || self.work());
    }

    fn state(&self) -> MutexGuard<'_, Tasks> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    fn work(&self) {
        let mut state = self.state();
        while !self.ended() {
            let Some(at) = state.next() else {
                if state.under_way == 0 {
                    break;
                }
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let step = state.tasks[at].step.clone();
            let paths = state.tasks[at].paths.clone();
            // TRACE: does everything else wait for this one?
            let most = state.tasks.iter().filter(|task| !task.done);
            let critical = most.map(|task| task.rank).max() == Some(state.tasks[at].rank);
            drop(state);
            let behind = match mode().as_str() {
                "nice" => !critical,
                "niceall" => true,
                _ => false,
            };
            trace(&format!("ahead-begins {} behind={behind}", step.name));
            let made = self.make(&step, paths, behind);
            trace(&format!(
                "ahead-ends {} {:?}",
                step.name,
                made.as_ref().map(|made| made.1)
            ));
            state = self.state();
            state.under_way -= 1;
            state.tasks[at].done = true;
            if let Some((path, different)) = made {
                state.done(at, Some(path), different);
            }
            self.changed.notify_all();
        }
        self.changed.notify_all();
    }

    /// Where the output of `last` is with the files as they are now, and
    /// whether it is another, once its tool passed and printed nothing.
    fn make(
        &self,
        last: &Step,
        paths: Vec<Option<String>>,
        behind: bool,
    ) -> Option<(String, bool)> {
        let paths = paths.into_iter().collect::<Option<Vec<_>>>()?;
        let digests = paths
            .iter()
            .map(|path| self.exports.digest(Path::new(path)))
            .collect::<Option<Vec<_>>>()?;
        let step = Step {
            identity: last.made_of(&digests),
            ..last.clone()
        };
        let place = Place::of(&self.directory, &step.identity);
        let held = place.claim()?;
        if matches!(held, Claim::Own(_)) {
            if place.fill(&step, last, &self.kept).is_some() {
                return Some((place.outputs[0].to_str()?.to_owned(), false));
            }
            self.run(&step, &place, &paths, behind)?;
            place.ready(&place.outputs[0])?;
        }
        let made = place.made()?;
        // One that Go's own tool made is as Go will find it in its cache.
        let now = if made == place.outputs[0] && !step.is_vet() {
            future_content_id(&made, &step.placeholder())
        } else {
            None
        };
        let before = last
            .last_output()
            .and_then(|last| content_id(Path::new(&last)));
        let same = now.is_some() && now == before;
        Some((made.to_str()?.to_owned(), !same))
    }

    fn run(&self, step: &Step, place: &Place, paths: &[String], behind: bool) -> Option<()> {
        let outputs = place
            .outputs
            .iter()
            .map(|path| path.to_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        fs::write(&place.config, step.configured(paths, &outputs)).ok()?;
        if let Some(embedded) = &step.embedded {
            fs::write(&place.embedded, embedded).ok()?;
        }
        let own = self.directory.join(&step.identity);
        let arguments = step
            .arguments
            .iter()
            .map(|argument| match argument.as_str() {
                OUTPUT => place.outputs[0].clone().into_os_string(),
                BUILD => step.placeholder().into(),
                CONFIG => place.config.clone().into_os_string(),
                EMBEDDED => place.embedded.clone().into_os_string(),
                _ => argument.replace(DIRECTORY, &own.to_string_lossy()).into(),
            });
        let said = fs::open_with(
            std::fs::OpenOptions::new().append(true).create_new(true),
            &place.said,
        )
        .ok()?;
        let mut tool = Command::new(&step.tool);
        #[cfg(unix)]
        if behind {
            use std::os::unix::process::CommandExt as _;
            // SAFETY: setpriority is a plain system call.
            unsafe {
                tool.pre_exec(|| {
                    libc::setpriority(libc::PRIO_PROCESS, 0, 15);
                    Ok(())
                });
            }
        }
        #[cfg(not(unix))]
        let _ = behind;
        let mut running = tool
            .args(arguments)
            .current_dir(&step.directory)
            .env_clear()
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .envs(step.variables.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(said.try_clone().ok()?)
            .stderr(said)
            .launch()
            .ok()?;
        let status = loop {
            if let Some(status) = running.try_wait().ok()? {
                break status;
            }
            if self.ended() {
                let _ = running.kill();
                let _ = running.wait();
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        let silent = fs::metadata(&place.said).is_ok_and(|said| said.len() == 0);
        (status.success() && silent).then_some(())
    }
}
