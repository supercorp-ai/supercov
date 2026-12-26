//! Go's linker and vet, run once for the same inputs.
//!
//! `go test -count=1` links every package's test binary and vets the package
//! again on each run, though nothing changed: Go computes what a link depends
//! on (the action id in the binary's `-buildid`) and keeps no binary under
//! it, and up to Go 1.25 it keeps of vet only the facts of a package's
//! dependencies. On cobra the two are 110 of `go test`'s 130 ms. A newer Go
//! keeps vet's results itself, and names an output this module does not know:
//! its vet runs as Go starts it. The run starts `go test` with
//! `-toolexec`, so each tool comes here first: an output of the same tool,
//! arguments, environment and files, byte for byte, is the one kept from
//! then; anything else runs the tool.
//!
//! Kept only where the tool passed and printed nothing (vet's findings and a
//! linker's warnings are printed each time), and never a binary that links a
//! package's own C code, whose libraries no argument names.

use std::{
    ffi::{OsStr, OsString},
    io::{Read as _, Seek as _, Write as _},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use sha2::{Digest, Sha256};

use crate::fault_fs as fs;
use crate::fault_process::Launch as _;

/// The hidden command `-toolexec` names: the store, then the tool and its
/// arguments.
pub const TOOL_COMMAND: &str = "__go-tool";

/// Whether an earlier run of this checkout made `store`; made for the next
/// one where none did. Keeping takes time that only a later run gets back, and
/// a CI job that checks the project out afresh has none.
pub(crate) fn ran_before(store: &Path) -> bool {
    let made = store.is_dir();
    if !made {
        let _ = fs::create_dir_all(store);
    }
    made
}

/// Whether nothing the build reads (`inputs`, noted beside `store`) changed
/// since the last run.
///
/// Only such a run starts Go's tools through Supercov. After an edit most
/// outputs are new: starting each tool twice, reading what it reads and
/// keeping a binary took 115 ms of cobra's 1.65 s and 180 ms of gin's 2.54 s,
/// for a repeat that may never come.
pub(crate) fn unchanged(store: &Path, inputs: &str) -> bool {
    let note = store.with_extension("inputs");
    let inputs = format!("{:x}", Sha256::digest(inputs));
    let same = fs::read_to_string(&note).is_ok_and(|last| last == inputs);
    if !same {
        // Without the note the next run starts them as this one does.
        let _ = fs::write(&note, inputs);
    }
    same
}

/// The bytes of outputs a project keeps at most.
const STORE_BYTES: u64 = 1 << 30;

/// The standard library's packages with C code, or with objects of C code:
/// what they link is the toolchain's.
const STANDARD_C: &[&str] = &[
    "crypto/internal/boring",
    "net",
    "os/user",
    "plugin",
    "runtime/asan",
    "runtime/cgo",
    "runtime/msan",
    "runtime/race",
    "runtime/race/internal/amd64v1",
    "runtime/race/internal/amd64v3",
];

/// The variables a tool may read, by how their names start.
const TOOL_VARIABLES: &[&str] = &[
    "AR",
    "CC",
    "CGO_",
    "CXX",
    "C_INCLUDE_PATH",
    "DEVELOPER_DIR",
    "DYLD_",
    "GO",
    "LD_",
    "LIBRARY_PATH",
    "MACOSX_DEPLOYMENT_TARGET",
    "PKG_CONFIG",
    "SDKROOT",
    "SOURCE_DATE_EPOCH",
];

/// `command` with its links and vets kept in `store`, where it is `go test`
/// itself: `program` is Supercov's own. As it was where the command or
/// `GOFLAGS` names a `-toolexec` already, or a path cannot be written in one.
pub(crate) fn with_kept_tools(
    command: &[String],
    ambient: Option<&str>,
    program: Option<&Path>,
    store: &Path,
) -> Vec<String> {
    match program {
        Some(program) => with_tools_through(command, ambient, program, TOOL_COMMAND, &[store]),
        None => command.to_vec(),
    }
}

/// `command` with each tool Go starts given to `program`'s `hidden` command,
/// after `paths`, where it is `go test` itself.
pub(crate) fn with_tools_through(
    command: &[String],
    ambient: Option<&str>,
    program: &Path,
    hidden: &str,
    paths: &[&Path],
) -> Vec<String> {
    let words = std::iter::once(quoted(program))
        .chain([Some(hidden.to_owned())])
        .chain(paths.iter().map(|path| quoted(path)))
        .collect::<Option<Vec<_>>>();
    match words {
        Some(words) => with_flag(
            command,
            ambient,
            &["toolexec"],
            format!("-toolexec={}", words.join(" ")),
        ),
        None => command.to_vec(),
    }
}

/// `command` with its own packages compiled without debug information, where
/// it is `go test` itself: Go leaves that out of a test binary it only runs,
/// so writing it is time for nothing. A command that keeps the binary or
/// takes a profile gets it, and one with compiler or linker flags of its own
/// stays as it was.
pub(crate) fn without_debug_information(command: &[String], ambient: Option<&str>) -> Vec<String> {
    with_flag(
        command,
        ambient,
        &[
            "blockprofile",
            "c",
            "cpuprofile",
            "gcflags",
            "ldflags",
            "memprofile",
            "mutexprofile",
            "o",
        ],
        "-gcflags=./...=-dwarf=false".to_owned(),
    )
}

/// `command` with `flag`, where it is `go test` itself and neither it nor
/// `GOFLAGS` names one of `unless`.
fn with_flag(
    command: &[String],
    ambient: Option<&str>,
    unless: &[&str],
    flag: String,
) -> Vec<String> {
    let mut flagged = command.to_vec();
    let starts_go = command
        .first()
        .and_then(|program| Path::new(program).file_stem())
        .is_some_and(|name| name == "go");
    let named = command
        .iter()
        .map(String::as_str)
        .chain(ambient.unwrap_or_default().split_whitespace())
        .filter_map(|argument| argument.strip_prefix('-'))
        .any(|argument| {
            let name = argument.strip_prefix('-').unwrap_or(argument);
            let name = name.strip_prefix("test.").unwrap_or(name);
            unless.contains(&name.split('=').next().unwrap_or(name))
        });
    if !starts_go || command.get(1).is_none_or(|verb| verb != "test") || named {
        return flagged;
    }
    // `-C <dir>` must stay the first flag.
    let at = match command.get(2).map(|flag| flag.trim_start_matches('-')) {
        Some("C") => 4,
        Some(flag) if flag.starts_with("C=") => 3,
        _ => 2,
    };
    flagged.insert(at.min(flagged.len()), flag);
    flagged
}

/// `path` as one word of a flag Go splits into words: Go reads quotes of
/// either kind and no escapes.
fn quoted(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    ['"', '\'']
        .into_iter()
        .find(|quote| !path.contains(*quote))
        .map(|quote| format!("{quote}{path}{quote}"))
}

/// Runs the tool `arguments` names (the store, the tool, its arguments), or gives the output it is kept to have; the exit
/// code.
pub fn run_tool(arguments: &[OsString]) -> i32 {
    let [store, tool, arguments @ ..] = arguments else {
        let _ = writeln!(std::io::stderr(), "{TOOL_COMMAND}: no store and tool");
        return 2;
    };
    let environment = std::env::vars_os().collect::<Vec<_>>();
    match KeptOutput::of(tool, arguments, &environment) {
        Some(kept) => kept.give(Path::new(store), tool, arguments),
        None => passed_on(tool, arguments),
    }
}

/// The variables of `environment` a tool may read, `NAME=value`, in order.
pub(crate) fn tool_variables(environment: &[(OsString, OsString)]) -> Vec<String> {
    let mut variables = environment
        .iter()
        .filter(|(name, _)| {
            name.to_str()
                .is_some_and(|name| TOOL_VARIABLES.iter().any(|read| name.starts_with(read)))
        })
        .map(|(name, value)| format!("{}={}", name.display(), value.display()))
        .collect::<Vec<_>>();
    variables.sort();
    variables
}

/// The tool, with this process's own input and output.
pub(crate) fn passed_on(tool: &OsStr, arguments: &[OsString]) -> i32 {
    match Command::new(tool).args(arguments).launch_status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => could_not_start(tool, &error),
    }
}

pub(crate) fn could_not_start(tool: &OsStr, error: &std::io::Error) -> i32 {
    let _ = writeln!(std::io::stderr(), "{}: {error}", tool.display());
    1
}

/// One output of a tool: where it goes and what it is kept as.
struct KeptOutput {
    name: String,
    output: PathBuf,
    /// The packages a link reads, by import path.
    linked: Vec<(String, PathBuf)>,
}

impl KeptOutput {
    /// `None` for a tool that is neither, and one with an input that cannot
    /// be read or an output that is not known here.
    fn of(
        tool: &OsStr,
        arguments: &[OsString],
        environment: &[(OsString, OsString)],
    ) -> Option<Self> {
        let kind = Path::new(tool).file_stem()?.to_str()?;
        let mut arguments = arguments
            .iter()
            .map(|argument| argument.to_str())
            .collect::<Option<Vec<_>>>()?;
        let mut linked = Vec::new();
        let (output, mut said) = match kind {
            "link" => {
                let at = arguments.iter().position(|argument| *argument == "-o")? + 1;
                arguments.get(at)?;
                let output = Path::new(arguments.remove(at));
                // Its name, not the directory Go made for this build.
                let mut said = vec![output.file_name()?.to_string_lossy().into_owned()];
                said.extend(link_inputs(&arguments, &mut linked)?);
                (output.to_owned(), said)
            }
            "vet" => {
                let (config, flags) = arguments.split_last()?;
                let (output, inputs) = vet_inputs(Path::new(config))?;
                let mut said = vec![inputs];
                said.extend(flags.iter().map(|flag| (*flag).to_owned()));
                (output, said)
            }
            _ => return None,
        };
        said.push(program_identity(Path::new(tool))?);
        said.extend(tool_variables(environment));
        let mut hash = Sha256::new();
        said.iter().for_each(|said| {
            hash.update((said.len() as u64).to_le_bytes());
            hash.update(said);
        });
        Some(KeptOutput {
            name: format!("{kind}-{:x}", hash.finalize()),
            output,
            linked,
        })
    }

    fn give(&self, store: &Path, tool: &OsStr, arguments: &[OsString]) -> i32 {
        let kept = store.join(&self.name);
        if fs::copy(&kept, &self.output).is_ok() {
            // When it was last of use, for what the store drops first.
            let _ = fs::open_with(std::fs::OpenOptions::new().append(true), &kept)
                .and_then(|file| file.set_modified(SystemTime::now()));
            return 0;
        }
        let ran = match Command::new(tool).args(arguments).launch_output() {
            Ok(ran) => ran,
            Err(error) => return could_not_start(tool, &error),
        };
        let _ = std::io::stdout().write_all(&ran.stdout);
        let _ = std::io::stderr().write_all(&ran.stderr);
        if ran.status.success()
            && ran.stdout.is_empty()
            && ran.stderr.is_empty()
            && !self.linked.iter().any(|(name, path)| has_c(name, path))
        {
            let _ = self.keep(store, &kept);
        }
        ran.status.code().unwrap_or(1)
    }

    /// Keeps the output, whole or not at all, where there is room for it.
    fn keep(&self, store: &Path, kept: &Path) -> std::io::Result<()> {
        fs::create_dir_all(store)?;
        let size = fs::metadata(&self.output)?.len();
        let held = entries(store).iter().map(|entry| entry.bytes).sum::<u64>();
        if held + size > STORE_BYTES {
            return Ok(());
        }
        let part = store.join(format!("{}.{}", self.name, std::process::id()));
        let written = fs::copy(&self.output, &part).and_then(|_| fs::rename(&part, kept));
        if written.is_err() {
            let _ = fs::remove_file(&part);
        }
        written
    }
}

/// What a link reads: its arguments, each file by its contents and the
/// external linker by which program it is. The packages named in its
/// `-importcfg` go to `linked`.
fn link_inputs(arguments: &[&str], linked: &mut Vec<(String, PathBuf)>) -> Option<Vec<String>> {
    let mut said = Vec::new();
    let mut before = "";
    for argument in arguments {
        if let Some(external) = argument.strip_prefix("-extld=") {
            said.push((*argument).to_owned());
            // One that is not there fails the link that needs it.
            said.extend(
                which::which(external)
                    .ok()
                    .and_then(|path| program_identity(&path)),
            );
        } else if before == "-importcfg" {
            for line in fs::read_to_string(argument).ok()?.lines() {
                match line
                    .strip_prefix("packagefile ")
                    .and_then(|line| line.split_once('='))
                {
                    Some((name, path)) => {
                        said.push(format!("{name}={}", contents_of(Path::new(path))?));
                        linked.push((name.to_owned(), PathBuf::from(path)));
                    }
                    None => said.push(line.to_owned()),
                }
            }
        } else if Path::new(argument).is_absolute() {
            said.push(contents_of(Path::new(argument))?);
        } else {
            said.push((*argument).to_owned());
        }
        before = argument;
    }
    Some(said)
}

/// What a vet reads, from the configuration Go wrote for it, and where its
/// facts go: every file the configuration names by its contents.
fn vet_inputs(config: &Path) -> Option<(PathBuf, String)> {
    if config
        .extension()
        .is_none_or(|extension| extension != "cfg")
    {
        return None;
    }
    let mut value = serde_json::from_slice::<serde_json::Value>(&fs::read(config).ok()?).ok()?;
    let output = PathBuf::from(value.as_object_mut()?.remove("VetxOutput")?.as_str()?);
    // Go's directory for this build, new each time.
    let work = config.ancestors().nth(2)?;
    by_contents(&mut value, work).then(|| (output, value.to_string()))
}

/// `value` with each file it names said by its contents. `false` where a
/// file of this build's own cannot be read: another output, or an input
/// that is gone.
fn by_contents(value: &mut serde_json::Value, work: &Path) -> bool {
    match value {
        serde_json::Value::String(text) => {
            let path = Path::new(text.as_str());
            if !path.is_absolute() || path.is_dir() {
                return true;
            }
            match contents_of(path) {
                // Where it lies is part of what a file of the project is.
                Some(contents) if !path.starts_with(work) && !in_go_s_cache(path) => {
                    *text = format!("{text}={contents}");
                }
                Some(contents) => *text = contents,
                None => return !path.starts_with(work),
            }
            true
        }
        serde_json::Value::Array(values) => values.iter_mut().all(|value| by_contents(value, work)),
        serde_json::Value::Object(values) => {
            values.values_mut().all(|value| by_contents(value, work))
        }
        _ => true,
    }
}

/// The digest Go's build cache names a file's contents by: `ab/ab12…-d`.
pub(crate) fn cached_contents(path: &Path) -> Option<&str> {
    let (directory, name) = path.to_str()?.rsplit_once(['/', '\\'])?;
    let digest = name.strip_suffix("-d")?;
    (digest.len() == 64
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        && directory.ends_with(&digest[..2]))
    .then_some(digest)
}

fn in_go_s_cache(path: &Path) -> bool {
    cached_contents(path).is_some()
}

/// A file's contents, by their digest.
pub(crate) fn contents_of(path: &Path) -> Option<String> {
    if let Some(digest) = cached_contents(path) {
        return Some(digest.to_owned());
    }
    let bytes = fs::read(path).ok()?;
    Some(format!("{:x}", Sha256::digest(&bytes)))
}

/// Which program a path is: a toolchain's is replaced, not edited.
pub(crate) fn program_identity(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    Some(format!(
        "{} {} {:?}",
        path.display(),
        metadata.len(),
        metadata.modified()
    ))
}

/// Whether a package brings C code of its own, or cannot be read to tell:
/// its archive holds the objects cgo compiled, or a `.syso`.
fn has_c(name: &str, archive: &Path) -> bool {
    !STANDARD_C.contains(&name)
        && archive_members(archive).is_none_or(|members| {
            members.iter().any(|member| {
                member.starts_with("_x0") || member.starts_with("_cgo") || member.ends_with(".syso")
            })
        })
}

/// The names of the objects an archive holds.
fn archive_members(path: &Path) -> Option<Vec<String>> {
    let mut file = fs::open(path).ok()?;
    let mut read = |at: u64, length: u64| {
        let mut bytes = Vec::new();
        file.seek(std::io::SeekFrom::Start(at))
            .and_then(|_| (&file).take(length).read_to_end(&mut bytes))
            .map(|_| bytes)
    };
    const MAGIC: &[u8] = b"!<arch>\n";
    if read(0, MAGIC.len() as u64).ok()? != MAGIC {
        return None;
    }
    let mut at = MAGIC.len() as u64;
    let mut members = Vec::new();
    loop {
        // A name of 16 bytes, then its times, owner and mode, and at 48 its
        // size in 10; members start at even bytes.
        let header = read(at, 60).unwrap_or_default();
        if header.is_empty() {
            return Some(members);
        }
        let header = String::from_utf8_lossy(&header).into_owned();
        let size = header.get(48..58)?.trim().parse::<u64>().ok()?;
        members.push(
            header
                .chars()
                .take(16)
                .collect::<String>()
                .trim()
                .to_owned(),
        );
        at += 60 + size + size % 2;
    }
}

struct Entry {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
}

fn entries(store: &Path) -> Vec<Entry> {
    fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            let metadata = entry.metadata();
            Entry {
                path: entry.path(),
                bytes: metadata.as_ref().map_or(0, std::fs::Metadata::len),
                used: metadata
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH),
            }
        })
        .collect()
}

/// Drops the outputs used longest ago until half the store's room is free,
/// keeping every one used since `since`.
pub(crate) fn drop_unused(store: &Path, since: SystemTime) {
    let mut entries = entries(store);
    entries.sort_by_key(|entry| entry.used);
    let mut held = entries.iter().map(|entry| entry.bytes).sum::<u64>();
    for entry in entries {
        if held <= STORE_BYTES / 2 || entry.used >= since {
            break;
        }
        held -= entry.bytes;
        let _ = fs::remove_file(&entry.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn temporary(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "supercov-go-tools-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn only_go_test_itself_starts_its_tools_through_supercov() {
        let program = Path::new("/a b/supercov");
        let store = Path::new("/it's/store");
        let kept = |command: &[&str], ambient: Option<&str>| {
            with_kept_tools(&words(command), ambient, Some(program), store)
        };
        let flag = "-toolexec=\"/a b/supercov\" __go-tool \"/it's/store\"";
        for (command, expected) in [
            (
                &["go", "test", "./..."][..],
                &["go", "test", flag, "./..."][..],
            ),
            (&["/usr/bin/go", "test"], &["/usr/bin/go", "test", flag]),
            (
                &["go", "test", "-C", "sub", "-v"],
                &["go", "test", "-C", "sub", flag, "-v"],
            ),
            (&["go", "test", "--C=sub"], &["go", "test", "--C=sub", flag]),
            // Nothing after `-C`: Go says so itself.
            (&["go", "test", "-C"], &["go", "test", "-C", flag]),
        ] {
            assert_eq!(kept(command, None), words(expected));
            assert_eq!(kept(command, Some("-count=1")), words(expected));
        }
        for command in [
            &[][..],
            &["go"],
            &["make", "test"],
            &["go", "vet"],
            &["go", "test", "-toolexec=time"],
            &["go", "test", "--toolexec", "time"],
        ] {
            assert_eq!(kept(command, None), words(command));
        }
        let command = words(&["go", "test"]);
        assert_eq!(kept(&["go", "test"], Some("-toolexec=time")), command);
        // A path that no quotes hold, and no program.
        let unquotable = Path::new("/it's \"it\"");
        assert_eq!(
            with_kept_tools(&command, None, Some(program), unquotable),
            command
        );
        assert_eq!(with_kept_tools(&command, None, None, store), command);
    }

    fn split(command: &str) -> Vec<String> {
        command.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn debug_information_is_left_out_where_go_drops_it() {
        let flag = "-gcflags=./...=-dwarf=false";
        for (command, ambient, expected) in [
            ("go test ./...", None, format!("go test {flag} ./...")),
            (
                "go test -C sub -count=1",
                Some("-mod=mod"),
                format!("go test -C sub {flag} -count=1"),
            ),
            // A test's own argument is not a flag of Go's.
            ("go test c o", None, format!("go test {flag} c o")),
        ] {
            assert_eq!(
                without_debug_information(&split(command), ambient),
                split(&expected)
            );
        }
        for (command, ambient) in [
            ("make test", None),
            ("go vet ./...", None),
            ("go test -c", None),
            ("go test -o a.test", None),
            ("go test --cpuprofile=cpu.out", None),
            ("go test -test.memprofile mem.out", None),
            ("go test -ldflags=-w", None),
            ("go test", Some("-gcflags=-N")),
        ] {
            let command = split(command);
            assert_eq!(without_debug_information(&command, ambient), command);
        }
    }

    #[test]
    fn a_link_may_read_nothing() {
        let root = temporary("nothing");
        let config = root.join("importcfg.link");
        fs::write(&config, "").unwrap();
        let mut linked = Vec::new();
        assert_eq!(link_inputs(&[], &mut linked), Some(Vec::new()));
        let arguments = ["-importcfg", config.to_str().unwrap()];
        assert_eq!(
            link_inputs(&arguments, &mut linked),
            Some(vec!["-importcfg".to_owned()])
        );
        assert!(linked.is_empty());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_run_is_unchanged_where_the_last_one_had_its_inputs() {
        let root = temporary("inputs");
        let store = root.join("cache/go-tools");
        assert!(!ran_before(&store));
        assert!(ran_before(&store));
        for (inputs, expected) in [("a", false), ("a", true), ("b", false), ("a", false)] {
            assert_eq!(unchanged(&store, inputs), expected, "{inputs}");
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_file_of_go_s_cache_is_known_by_its_name() {
        let digest = "ab".repeat(32);
        let named = |path: String| cached_contents(Path::new(&path)).map(str::to_owned);
        assert_eq!(named(format!("/c/ab/{digest}-d")), Some(digest.clone()));
        assert_eq!(
            named(format!("C:\\c\\ab\\{digest}-d")),
            Some(digest.clone())
        );
        for other in [
            format!("{digest}-d"),
            format!("/c/ab/{digest}-a"),
            format!("/c/cd/{digest}-d"),
            format!("/c/ab/{}-d", &digest[2..]),
            format!("/c/zz/{}-d", "z".repeat(64)),
        ] {
            assert_eq!(named(other.clone()), None, "{other}");
        }
    }

    /// An archive of `members`, each with contents of an odd length.
    fn archive(path: &Path, members: &[&str]) {
        let mut bytes = b"!<arch>\n".to_vec();
        for member in members {
            bytes.extend(format!("{member:<48}{:<10}`\nabc\n", 3).as_bytes());
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_package_with_c_code_is_told_by_its_objects() {
        let root = temporary("archive");
        let path = root.join("p.a");
        archive(&path, &["__.PKGDEF", "_go_.o", "asm.o"]);
        assert_eq!(
            archive_members(&path).unwrap(),
            ["__.PKGDEF", "_go_.o", "asm.o"]
        );
        assert!(!has_c("app", &path));
        for own in ["_x001.o", "_cgo_flags", "lib.syso"] {
            archive(&path, &["__.PKGDEF", "_go_.o", own]);
            assert!(has_c("app", &path), "{own}");
            assert!(!has_c("runtime/cgo", &path), "{own}");
        }
        // What is no archive, or one cut short, cannot be told.
        for unread in ["", "!<arch>\nshort", &format!("!<arch>\n{:60}", "a.o")] {
            fs::write(&path, unread).unwrap();
            assert!(has_c("app", &path), "{unread:?}");
        }
        assert!(has_c("app", &root));
        assert!(has_c("app", &root.join("none")));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn what_was_used_longest_ago_is_dropped_first() {
        let root = temporary("room");
        let now = SystemTime::now();
        let hour = std::time::Duration::from_secs(3600);
        let hold = |name: &str, bytes: u64, used: SystemTime| {
            let file = std::fs::File::create(root.join(name)).unwrap();
            file.set_len(bytes).unwrap();
            file.set_modified(used).unwrap();
        };
        let held = || {
            let mut names = entries(&root)
                .iter()
                .map(|entry| {
                    entry
                        .path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let quarter = STORE_BYTES / 4;
        drop_unused(&root.join("none"), now);
        hold("old", quarter, now - hour * 3);
        hold("older", quarter, now - hour * 4);
        drop_unused(&root, now);
        assert_eq!(held(), ["old", "older"]);
        hold("new", quarter, now);
        drop_unused(&root, now);
        assert_eq!(held(), ["new", "old"]);
        // All of it used by this run, however much it is.
        hold("newer", STORE_BYTES, now + hour);
        drop_unused(&root, now);
        assert_eq!(held(), ["new", "newer"]);
        fs::remove_dir_all(&root).ok();
    }

    #[cfg(unix)]
    mod with_programs {
        use super::*;
        use std::os::unix::{ffi::OsStringExt as _, fs::PermissionsExt as _};

        /// A build as Go lays one out: a cache, its own directory for the
        /// build (`work`), and a tool that says each time it runs.
        struct Build {
            root: PathBuf,
            work: usize,
        }

        impl Build {
            fn new(name: &str) -> Self {
                let build = Build {
                    root: temporary(name),
                    work: 0,
                };
                fs::create_dir_all(build.root.join("bin")).unwrap();
                archive(&build.root.join("lib.a"), &["_go_.o"]);
                build
            }

            fn tool(&self, name: &str, script: &str) -> PathBuf {
                let tool = self.root.join("bin").join(name);
                let ran = self.root.join("ran");
                let text = format!("#!/bin/sh\necho ran >> '{}'\n{script}\n", ran.display());
                // Copied by a program of its own: a file this process has
                // open to write, or a child forked meanwhile has, cannot be
                // started.
                let part = tool.with_extension("part");
                fs::write(&part, text).unwrap();
                fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755)).unwrap();
                fs::remove_file(&tool).ok();
                assert!(
                    Command::new("cp")
                        .args([&part, &tool])
                        .status()
                        .unwrap()
                        .success()
                );
                tool
            }

            fn ran(&self) -> usize {
                fs::read_to_string(self.root.join("ran"))
                    .unwrap_or_default()
                    .lines()
                    .count()
            }

            /// The next build's directory.
            fn work(&mut self) -> PathBuf {
                self.work += 1;
                let work = self.root.join(format!("work{}/b001", self.work));
                fs::create_dir_all(&work).unwrap();
                work
            }

            fn run(&self, tool: &Path, arguments: &[String]) -> i32 {
                let mut all = vec![
                    self.root.join("store").into_os_string(),
                    tool.as_os_str().to_owned(),
                ];
                all.extend(arguments.iter().map(OsString::from));
                run_tool(&all)
            }

            /// Links in a new build; what the binary says.
            fn link(&mut self, tool: &Path, flags: &[&str]) -> (i32, Option<String>) {
                let work = self.work();
                let main = work.join("_pkg_.a");
                fs::write(&main, "main").unwrap();
                let config = work.join("importcfg.link");
                fs::write(
                    &config,
                    format!(
                        "packagefile app={}\nmodinfo \"x\"\n",
                        self.root.join("lib.a").display()
                    ),
                )
                .unwrap();
                let output = work.join("app.test");
                let mut arguments = words(&["-o", output.to_str().unwrap(), "-importcfg"]);
                arguments.push(config.display().to_string());
                arguments.extend(words(flags));
                arguments.push(main.display().to_string());
                let code = self.run(tool, &arguments);
                (code, fs::read_to_string(&output).ok())
            }

            /// Vets in a new build; the facts it left.
            fn vet(&mut self, tool: &Path, source: &str, more: &str) -> (i32, Option<String>) {
                let work = self.work();
                let project = self.root.join("app.go");
                fs::write(&project, source).unwrap();
                fs::write(work.join("dep.a"), "dep").unwrap();
                let output = work.join("vet.out");
                let config = work.join("vet.cfg");
                fs::write(
                    &config,
                    format!(
                        r#"{{"ID": "app", "Dir": "{root}", "GoFiles": ["{file}"], "PackageFile": {{"dep": "{work}/dep.a"}}, "VetxOnly": false, "VetxOutput": "{output}"{more}}}"#,
                        root = self.root.display(),
                        file = project.display(),
                        work = work.display(),
                        output = output.display(),
                        more = more.replace("$WORK", &work.display().to_string()),
                    ),
                )
                .unwrap();
                let code = self.run(tool, &words(&["-atomic", config.to_str().unwrap()]));
                (code, fs::read_to_string(&output).ok())
            }
        }

        impl Drop for Build {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.root).ok();
            }
        }

        const LINKS: &str = "printf linked > \"$2\"";
        const VETS: &str = "for last; do :; done; printf facts > \"$(dirname \"$last\")/vet.out\"";

        #[test]
        fn a_binary_is_linked_again_only_when_what_it_is_made_of_changed() {
            let mut build = Build::new("link");
            let tool = build.tool("link", LINKS);
            let linked = (0, Some("linked".to_owned()));
            let flags = ["-s", "-extld=sh"];
            assert_eq!(build.link(&tool, &flags), linked);
            assert_eq!(build.ran(), 1);
            for _ in 0..2 {
                assert_eq!(build.link(&tool, &flags), linked);
            }
            assert_eq!(build.ran(), 1, "the same inputs, in builds of their own");
            // A flag, the external linker, a package, and the tool.
            assert_eq!(build.link(&tool, &["-extld=sh"]), linked);
            assert_eq!(build.ran(), 2);
            assert_eq!(build.link(&tool, &["-s", "-extld=no-such-linker"]), linked);
            assert_eq!(build.ran(), 3);
            archive(&build.root.join("lib.a"), &["_go_.o", "more.o"]);
            assert_eq!(build.link(&tool, &flags), linked);
            assert_eq!(build.ran(), 4);
            let tool = build.tool("link", "printf 'linked!' > \"$2\"");
            assert_eq!(build.link(&tool, &flags), (0, Some("linked!".to_owned())));
            assert_eq!(build.ran(), 5);
        }

        #[test]
        fn a_link_that_failed_or_said_something_or_holds_c_runs_each_time() {
            for script in ["exit 3", "echo warning", "echo warning >&2", "kill -9 $$"] {
                let mut build = Build::new("unkept");
                let tool = build.tool("link", &format!("{LINKS}\n{script}"));
                let first = build.link(&tool, &[]).0;
                assert_eq!(build.link(&tool, &[]).0, first);
                assert_eq!(build.ran(), 2, "{script}");
            }
            let mut build = Build::new("c");
            let tool = build.tool("link", LINKS);
            archive(&build.root.join("lib.a"), &["_go_.o", "_x001.o"]);
            build.link(&tool, &[]);
            build.link(&tool, &[]);
            assert_eq!(build.ran(), 2);
        }

        #[test]
        fn a_store_without_room_or_that_cannot_be_written_keeps_nothing() {
            let mut build = Build::new("store");
            let tool = build.tool("link", LINKS);
            // A file where the store goes.
            fs::write(build.root.join("store"), "").unwrap();
            assert_eq!(build.link(&tool, &[]).0, 0);
            fs::remove_file(build.root.join("store")).unwrap();
            fs::create_dir_all(build.root.join("store")).unwrap();
            let full = build.root.join("store/full");
            std::fs::File::create(&full)
                .unwrap()
                .set_len(STORE_BYTES)
                .unwrap();
            assert_eq!(build.link(&tool, &[]).0, 0);
            assert_eq!(build.link(&tool, &[]).0, 0);
            assert_eq!(build.ran(), 3);
            fs::remove_file(&full).unwrap();
            assert_eq!(build.link(&tool, &[]).0, 0);
            let kept = entries(&build.root.join("store"));
            assert_eq!(kept.len(), 1);
            // A directory where the output is kept: the part is removed.
            fs::remove_file(&kept[0].path).unwrap();
            fs::create_dir_all(kept[0].path.join("in the way")).unwrap();
            assert_eq!(build.link(&tool, &[]), (0, Some("linked".to_owned())));
            assert_eq!(entries(&build.root.join("store")).len(), 1);
            // A tool that says it passed and wrote nothing.
            let tool = build.tool("link", "");
            assert_eq!(build.link(&tool, &["-w"]), (0, None));
        }

        #[test]
        fn a_vet_runs_again_when_a_file_it_reads_changed() {
            let mut build = Build::new("vet");
            let tool = build.tool("vet", VETS);
            let facts = (0, Some("facts".to_owned()));
            assert_eq!(build.vet(&tool, "package app", ""), facts);
            assert_eq!(build.vet(&tool, "package app", ""), facts);
            assert_eq!(build.ran(), 1);
            assert_eq!(build.vet(&tool, "package app // edited", ""), facts);
            assert_eq!(build.ran(), 2);
            // A file that is gone is the tool's to report; another output of
            // this build is one Supercov does not know how to give.
            let gone = r#", "Other": "/no/such/file", "Go": 1"#;
            assert_eq!(build.vet(&tool, "package app", gone), facts);
            assert_eq!(build.vet(&tool, "package app", gone), facts);
            assert_eq!(build.ran(), 3);
            for unknown in [r#", "Stdout": "$WORK/out""#, r#", "All": ["$WORK/out"]"#] {
                let before = build.ran();
                assert_eq!(build.vet(&tool, "package app", unknown), facts);
                assert_eq!(build.vet(&tool, "package app", unknown), facts);
                assert_eq!(build.ran(), before + 2, "{unknown}");
            }
            let cached = build
                .root
                .join("cache/ab")
                .join(format!("{}-d", "ab".repeat(32)));
            fs::create_dir_all(cached.parent().unwrap()).unwrap();
            fs::write(&cached, "dep").unwrap();
            let before = build.ran();
            let from_cache = format!(r#", "Cached": "{}""#, cached.display());
            assert_eq!(build.vet(&tool, "package app", &from_cache), facts);
            assert_eq!(build.vet(&tool, "package app", &from_cache), facts);
            assert_eq!(build.ran(), before + 1);
        }

        #[test]
        fn a_variable_the_tools_read_is_an_input() {
            let build = Build::new("environment");
            let tool = build.tool("vet", VETS);
            let config = build.root.join("w/b/vet.cfg");
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::write(&config, r#"{"VetxOutput": "/w/b/vet.out"}"#).unwrap();
            let name = |environment: &[(&str, &str)]| {
                let environment = environment
                    .iter()
                    .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                    .collect::<Vec<_>>();
                KeptOutput::of(
                    tool.as_os_str(),
                    &[config.clone().into_os_string()],
                    &environment,
                )
                .unwrap()
                .name
            };
            let plain = name(&[]);
            assert_eq!(name(&[("TERM", "dumb")]), plain);
            assert_ne!(name(&[("CC", "clang")]), plain);
            assert_eq!(
                name(&[("CC", "a"), ("GOARCH", "b")]),
                name(&[("GOARCH", "b"), ("CC", "a")])
            );
        }

        #[test]
        fn what_is_not_known_here_is_the_tool_s_own_run() {
            let build = Build::new("other");
            let link = build.tool("link", "");
            let vet = build.tool("vet", "");
            let compile = build.tool("compile", "exit 4");
            let file = |name: &str, text: &str| {
                let path = build.root.join(name);
                fs::write(&path, text).unwrap();
                path.display().to_string()
            };
            let gone = build.root.join("gone").display().to_string();
            let unlisted = file("importcfg", &format!("packagefile app={gone}\n"));
            let runs: &[(&Path, &[&str])] = &[
                (&link, &["-V=full"]),
                (&link, &["-o"]),
                (&link, &["-o", "/"]),
                (&link, &["-o", "a.out", &gone]),
                (&link, &["-o", "a.out", "-importcfg", &gone]),
                (&link, &["-o", "a.out", "-importcfg", &unlisted]),
                (&vet, &[]),
                (&vet, &["-V=full"]),
                (&vet, &["none.cfg"]),
                (&vet, &[&file("text.cfg", "text")]),
                (&vet, &[&file("list.cfg", "[]")]),
                (&vet, &[&file("empty.cfg", "{}")]),
                (&vet, &[&file("number.cfg", r#"{"VetxOutput": 1}"#)]),
            ];
            for (count, (tool, arguments)) in runs.iter().enumerate() {
                assert_eq!(build.run(tool, &words(arguments)), 0, "{arguments:?}");
                assert_eq!(build.ran(), count + 1, "{arguments:?}");
            }
            assert_eq!(build.run(&compile, &[]), 4);
            assert!(!build.root.join("store").exists());
            // Programs that are not there, one of them named as a linker.
            let none = build.root.join("bin/none");
            assert_eq!(build.run(&none, &[]), 1);
            assert_eq!(
                build.run(&none.with_file_name("no/link"), &words(&["-o", "a.out"])),
                1
            );
            assert_eq!(run_tool(&[]), 2);
            // Names and arguments that are no text, and a name that is none.
            let bytes = OsString::from_vec(vec![b'/', 0xff]);
            for (tool, arguments) in [
                (OsString::from("/"), vec![]),
                (bytes.clone(), vec![]),
                (link.clone().into_os_string(), vec![bytes.clone()]),
            ] {
                assert!(KeptOutput::of(&tool, &arguments, &[]).is_none());
            }
            assert!(quoted(Path::new(&bytes)).is_none());
            assert!(cached_contents(Path::new(&bytes)).is_none());
        }

        #[test]
        fn a_tool_that_went_before_it_could_run_is_an_error() {
            let build = Build::new("unrunnable");
            // Named as a linker and no program.
            let tool = build.root.join("bin/link");
            fs::write(&tool, "").unwrap();
            assert_eq!(build.run(&tool, &words(&["-o", "a.out"])), 1);
        }

        #[test]
        fn a_configuration_in_no_build_s_directory_is_the_tool_s_own() {
            assert!(vet_inputs(Path::new("vet.txt")).is_none());
            // One in the current directory: there is nothing above it.
            let name = format!("supercov-go-tools-{}.cfg", std::process::id());
            fs::write(&name, r#"{"VetxOutput": "x"}"#).unwrap();
            assert!(vet_inputs(Path::new(&name)).is_none());
            fs::remove_file(&name).unwrap();
        }
    }
}
