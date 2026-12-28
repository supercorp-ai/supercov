//! What compiles the C# of a measured run, and how a project's build gets to
//! it.
//!
//! C# is compiled by Roslyn, and which one that is decides what the code
//! means, so Supercov's own part (`runtime/csharp/compiler`) is written
//! against the Roslyn of the SDK the project uses. It is built on the user's
//! machine the first time, and stays running for the length of a run, as the
//! SDK's own compiler server does: a compiler started for each project would
//! compile itself first, for a second or more.
//!
//! A build does not know of it. MSBuild starts this program (`supercov`)
//! where it would start the C# compiler, as `supercov.targets` tells it to,
//! and that asks the run over a socket. Where nobody answers, or the part
//! cannot do it, the SDK's own compiler has the project, which is then built
//! as ever and not measured.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::fault_fs as fs;
use crate::fault_process::Launch as _;

/// The project a build has compiled: with it in the environment, this program
/// stands in for the compiler.
pub const PROJECT_VARIABLE: &str = "SUPERCOV_CSHARP_PROJECT";
/// The hidden command a build waits with for the library that code with
/// probes calls.
pub const LIBRARY_COMMAND: &str = "__csharp-library";

pub(crate) const SERVER_VARIABLE: &str = "SUPERCOV_CSHARP_SERVER";
pub(crate) const ALONE_VARIABLE: &str = "SUPERCOV_CSHARP_ALONE";
const FRAMEWORK_VARIABLE: &str = "SUPERCOV_CSHARP_FRAMEWORK";
const TESTS_VARIABLE: &str = "SUPERCOV_CSHARP_TESTS";
const MAP_VARIABLE: &str = "SUPERCOV_CSHARP_MAP";
const ROSLYN_VARIABLE: &str = "SUPERCOV_CSHARP_ROSLYN";

/// The build file a project imports, and what is built beside it.
pub(crate) const TARGETS: &str = "supercov.targets";
pub(crate) const LIBRARY: &str = "Supercov.Runtime.dll";

/// The answer that leaves a project to the SDK's own compiler.
const NOT_MEASURED: i32 = i32::MIN;

macro_rules! sources {
    ($($path:literal),* $(,)?) => {
        [$(($path, include_str!(concat!("../runtime-assets/csharp/", $path)))),*]
    };
}

/// Supercov's part of a C# build, as it lies on the user's machine.
const SOURCES: [(&str, &str); 27] = sources![
    "supercov.targets",
    "runtime/Supercov.cs",
    "runtime/Netstandard.cs",
    "hooks/AspNet.cs",
    "hooks/MSTest.cs",
    "hooks/NUnit.cs",
    "hooks/RunMSTest.cs",
    "hooks/RunNUnit.cs",
    "hooks/RunXunit2.cs",
    "hooks/RunXunit3.cs",
    "hooks/Tests.cs",
    "hooks/Xunit2.cs",
    "hooks/Xunit3.cs",
    "compiler/Compile.cs",
    "compiler/Coverage.cs",
    "compiler/FileMap.cs",
    "compiler/Generators.cs",
    "compiler/Hooks.cs",
    "compiler/Library.cs",
    "compiler/Mutants.cs",
    "compiler/Program.cs",
    "compiler/Renderer.cs",
    "compiler/Sample.cs",
    "compiler/Server.cs",
    "compiler/Strong.cs",
    "compiler/Switches.cs",
    "worker/Worker.cs",
];

/// What two versions of that part differ by.
pub(crate) fn version() -> String {
    let mut digest = Sha256::new();
    SOURCES.iter().for_each(|(path, text)| {
        digest.update(path);
        digest.update([0]);
        digest.update(text);
        digest.update([0]);
    });
    short(digest)
}

pub(crate) fn short(digest: Sha256) -> String {
    let mut digest = format!("{:x}", digest.finalize());
    digest.truncate(16);
    digest
}

/// A name nothing else has, of this process or another.
fn unique() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{next}", std::process::id())
}

/// `place`, made by `make` in a directory beside it that is then given its
/// name: another run of the project may make it at the same time, and none
/// finds half of it.
pub(crate) fn made_whole(
    place: &Path,
    make: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if place.is_dir() {
        return Ok(());
    }
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let making = place.with_file_name(format!(".{name}-{}", unique()));
    // fault-site: csharp-tools.made-whole
    fs::create_dir_all(&making).map_err(|error| failed(&making, error))?;
    let made = make(&making).and_then(|()| {
        let named = || {
            fs::rename(&making, place)
                .or_else(|error| if place.is_dir() { Ok(()) } else { Err(error) })
        };
        crate::workspace::patiently(named).map_err(|error| failed(place, error))
    });
    if making.is_dir() {
        let _ = fs::remove_dir_all(&making);
    }
    made
}

pub(crate) fn failed(path: &Path, error: io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// `path` with its parts joined one way: Windows takes either, but a build
/// that compares it with a path of its own does not.
pub(crate) fn joined_one_way(path: &Path) -> PathBuf {
    path.components().collect()
}

/// Where Supercov keeps its part of the project's C# builds, with its sources
/// in it: another version has a place of its own.
pub(crate) fn home(root: &Path) -> Result<PathBuf, String> {
    let home = joined_one_way(&root.join(".supercov/cache/csharp").join(version()));
    made_whole(&home, |making| {
        SOURCES.iter().try_for_each(|(path, text)| {
            let file = making.join(path);
            // Each path is a name in a directory.
            fs::create_dir_all(file.parent().unwrap_or(making))
                // fault-site: csharp-tools.home
                .and_then(|()| fs::write(&file, text))
                .map_err(|error| failed(&file, error))
        })
    })?;
    Ok(home)
}

/// A directory for what the compiler part keeps while it works outside a run.
pub(crate) fn own_directory(root: &Path) -> Result<PathBuf, String> {
    let directory = home(root)?.join(format!("work-{}", unique()));
    // fault-site: csharp-tools.own-directory
    fs::create_dir_all(&directory).map_err(|error| failed(&directory, error))?;
    Ok(directory)
}

// ---- the SDK

/// A Roslyn, and the .NET it runs on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Roslyn {
    /// The directory with `csc.dll`.
    directory: PathBuf,
    /// The .NET installation: `dotnet`, and the runtimes in `shared`.
    installation: PathBuf,
}

impl Roslyn {
    /// The one a build names by MSBuild's `RoslynTargetsPath`: the SDK's, or
    /// a package's. `host` is the `dotnet` that runs the build, where it says.
    fn named(targets: &str, host: &str) -> Option<Self> {
        let directory = canonical(&Path::new(targets).join("bincore"))?;
        if !directory.join("csc.dll").is_file() {
            return None;
        }
        // <installation>/sdk/<version>/Roslyn/bincore
        let above = directory.ancestors().nth(4).map(Path::to_owned);
        let beside = canonical(Path::new(host));
        let beside = beside.and_then(|host| host.parent().map(Path::to_owned));
        let installation = [above, beside]
            .into_iter()
            .flatten()
            .find(|place| place.join(RUNTIMES).is_dir())?;
        Some(Self {
            directory,
            installation,
        })
    }

    /// That of the SDK that `dotnet` picks in `root`, which is what a build
    /// started there asks for.
    fn of_the_project(root: &Path) -> Option<Self> {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        let installed = std::env::var_os("DOTNET_ROOT").map(PathBuf::from);
        let users = home.map(|home| Path::new(&home).join(".dotnet"));
        let places = [installed, users].into_iter().flatten();
        std::iter::once(PathBuf::from("dotnet"))
            .chain(places.map(|place| place.join("dotnet")))
            .find_map(|dotnet| {
                let say = |argument: &str| {
                    let output = Command::new(&dotnet)
                        .arg(argument)
                        .current_dir(root)
                        .stdin(Stdio::null())
                        // fault-site: csharp-tools.of-the-project
                        .launch_output()
                        .ok()?;
                    let said = String::from_utf8_lossy(&output.stdout).into_owned();
                    output.status.success().then_some(said)
                };
                let (chosen, all) =
                    crate::threads::both(|| say("--version"), || say("--list-sdks"));
                let (chosen, all) = chosen.zip(all)?;
                // `10.0.116 [/usr/share/dotnet/sdk]`
                let chosen = chosen.trim();
                let line = format!("{chosen} [");
                let place = all.lines().find_map(|sdk| sdk.strip_prefix(&line));
                place.and_then(|place| {
                    let sdks = Path::new(place.trim_end().trim_end_matches(']'));
                    Self::named(&sdks.join(chosen).join("Roslyn").to_string_lossy(), "")
                })
            })
    }

    fn dotnet(&self) -> PathBuf {
        self.installation
            .join(format!("dotnet{}", std::env::consts::EXE_SUFFIX))
    }

    /// What Supercov's part is compiled against, and how it is started: as
    /// this Roslyn's own compiler is.
    fn runtime(&self) -> Result<(PathBuf, Value), String> {
        let file = self.directory.join("csc.runtimeconfig.json");
        // fault-site: csharp-tools.runtime
        let text = fs::read_to_string(&file).map_err(|error| failed(&file, error))?;
        let configuration = serde_json::from_str::<Value>(&text)
            .map_err(|error| format!("{}: {error}", file.display()))?;
        let mut options = configuration["runtimeOptions"].clone();
        let framework = match &options["framework"] {
            Value::Null => &options["frameworks"][0],
            framework => framework,
        };
        let major = numbers(framework["version"].as_str().unwrap_or_default())[0];
        let runtimes = self.installation.join(RUNTIMES);
        let mut installed = fs::read_dir(&runtimes)
            .map_err(|error| failed(&runtimes, error))?
            .flatten()
            .map(|entry| (numbers(&entry.file_name().to_string_lossy()), entry.path()))
            .filter(|(version, _)| version[0] >= major)
            .collect::<Vec<_>>();
        // The newest of the one it asks for, or else of the next there is.
        installed.sort_by_key(|(version, _)| (version[0], std::cmp::Reverse(*version)));
        let (_, runtime) = installed.into_iter().next().ok_or_else(|| {
            format!(
                "no .NET {major} runtime is installed in {}",
                runtimes.display()
            )
        })?;
        // A program that runs for one build has no use for code that is made
        // faster by watching it, nor for collecting beside the work.
        options["configProperties"]["System.GC.Concurrent"] = false.into();
        options["configProperties"]["System.Runtime.TieredPGO"] = false.into();
        Ok((runtime, json!({ "runtimeOptions": options })))
    }
}

const RUNTIMES: &str = "shared/Microsoft.NETCore.App";

fn canonical(path: &Path) -> Option<PathBuf> {
    // fault-site: csharp-tools.canonical
    crate::workspace::canonicalize_simplified(path).ok()
}

/// A version's first three numbers.
fn numbers(version: &str) -> [u32; 3] {
    let mut numbers = version
        .split(['.', '-'])
        .map(|part| part.parse().unwrap_or_default());
    std::array::from_fn(|_| numbers.next().unwrap_or_default())
}

/// The libraries of a .NET runtime that code is compiled against: the managed
/// ones that belong to .NET itself.
fn libraries(runtime: &Path) -> Result<Vec<PathBuf>, String> {
    const OWN: [&str; 6] = [
        "Microsoft.CSharp",
        "Microsoft.Win32",
        "System",
        "WindowsBase",
        "mscorlib",
        "netstandard",
    ];
    // fault-site: csharp-tools.libraries
    let mut found = fs::read_dir(runtime)
        .map_err(|error| failed(runtime, error))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.ends_with(".dll")
                && !name.contains(".Native.")
                && OWN.iter().any(|own| name.starts_with(own))
        })
        .collect::<Vec<_>>();
    found.sort();
    Ok(found)
}

/// Supercov's part as built for `roslyn`: with the SDK the project uses, the
/// first time.
fn program(home: &Path, roslyn: &Roslyn) -> Result<PathBuf, String> {
    const NAME: &str = "compiler.dll";
    let compiler = roslyn.directory.join("csc.dll");
    // fault-site: csharp-tools.program
    let size = fs::metadata(&compiler)
        .map_err(|error| failed(&compiler, error))?
        .len();
    let mut digest = Sha256::new();
    digest.update(roslyn.directory.as_os_str().as_encoded_bytes());
    digest.update(size.to_le_bytes());
    let place = home.join(format!("for-{}", short(digest)));
    made_whole(&place, |making| {
        let (runtime, configuration) = roslyn.runtime()?;
        let mut asked = [
            "/nologo",
            "/target:exe",
            "/langversion:12",
            "/nullable:enable",
            "/optimize+",
            "/debug:embedded",
            "/deterministic",
            "/nostdlib",
            "/nowarn:1701,1702",
        ]
        .map(str::to_owned)
        .to_vec();
        asked.push(format!("/out:\"{}\"", making.join(NAME).display()));
        let ours = [
            "Microsoft.CodeAnalysis.dll",
            "Microsoft.CodeAnalysis.CSharp.dll",
        ];
        let roslyns = ours.iter().map(|name| roslyn.directory.join(name));
        let references = libraries(&runtime)?.into_iter().chain(roslyns);
        asked.extend(references.map(|library| format!("/r:\"{}\"", library.display())));
        let ours = SOURCES.iter().map(|(path, _)| path);
        let ours = ours.filter(|path| path.starts_with("compiler/"));
        asked.extend(ours.map(|path| format!("\"{}\"", home.join(path).display())));
        let list = making.join("compiler.rsp");
        let output = fs::write(&list, asked.join("\n"))
            .and_then(|()| {
                Command::new(roslyn.dotnet())
                    .arg("exec")
                    .arg(&compiler)
                    .arg("/noconfig")
                    .arg(format!("@{}", list.display()))
                    .current_dir(making)
                    .stdin(Stdio::null())
                    .launch_output()
            })
            .map_err(|error| failed(&roslyn.dotnet(), error))?;
        if !output.status.success() {
            return Err(format!(
                "Supercov's part does not compile with it: {}",
                last_lines(&[output.stdout, output.stderr].concat())
            ));
        }
        let beside = making.join("compiler.runtimeconfig.json");
        fs::write(&beside, configuration.to_string()).map_err(|error| failed(&beside, error))
    })
    .map_err(|why| format!("{}: {why}", roslyn.directory.display()))?;
    Ok(place.join(NAME))
}

/// The end of what a program said, for an error of one line or a few.
pub(crate) fn last_lines(said: &[u8]) -> String {
    let said = String::from_utf8_lossy(said);
    let lines = said.lines().filter(|line| !line.trim().is_empty());
    let lines = lines.collect::<Vec<_>>();
    lines[lines.len().saturating_sub(8)..].join("\n")
}

// ---- the running program

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn number(input: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

/// Text with its length before it. Nobody is trusted with how long it is:
/// what is not there is not made room for.
fn text(input: &mut impl Read) -> io::Result<String> {
    let length = number(input)?;
    let mut bytes = Vec::new();
    input.take(length.into()).read_to_end(&mut bytes)?;
    if bytes.len() != length as usize {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A list of texts, as both a build and the program are given one.
fn list(texts: &[String]) -> Vec<u8> {
    let mut bytes = (texts.len() as u32).to_le_bytes().to_vec();
    for text in texts {
        bytes.extend((text.len() as u32).to_le_bytes());
        bytes.extend(text.as_bytes());
    }
    bytes
}

/// An exit code, and what the compiler says.
type Answer = (i32, String);

#[derive(Default)]
struct Answers {
    came: BTreeMap<u32, Answer>,
    ended: bool,
}

/// Supercov's part, running for one Roslyn.
struct Compiler {
    child: Mutex<Child>,
    input: Mutex<ChildStdin>,
    asked: AtomicU32,
    answers: Mutex<Answers>,
    changed: Condvar,
    log: PathBuf,
}

impl Compiler {
    fn start(shared: &Shared, roslyn: &Roslyn) -> Result<Arc<Self>, String> {
        let program = program(&shared.home, roslyn)?;
        let log = shared.run.join(format!("compiler-{}.log", unique()));
        // fault-site: csharp-tools.compiler.log
        let said = fs::open_with(std::fs::OpenOptions::new().create(true).write(true), &log)
            .map_err(|error| failed(&log, error))?;
        let mut child = Command::new(roslyn.dotnet())
            .arg("exec")
            .arg(program)
            .args([&roslyn.directory, &shared.home, &shared.copy, &shared.run])
            .current_dir(&shared.run)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(said)
            // fault-site: csharp-tools.compiler.start
            .launch()
            .map_err(|error| failed(&roslyn.dotnet(), error))?;
        let input = child.stdin.take().expect("piped above");
        let output = child.stdout.take().expect("piped above");
        let compiler = Arc::new(Self {
            child: Mutex::new(child),
            input: Mutex::new(input),
            asked: AtomicU32::new(0),
            answers: Mutex::default(),
            changed: Condvar::new(),
            log,
        });
        let reading = Arc::clone(&compiler);
        crate::threads::background(move || {
            let mut output = BufReader::new(output);
            while let Ok((number, answer)) = read_answer(&mut output) {
                held(&reading.answers).came.insert(number, answer);
                reading.changed.notify_all();
            }
            held(&reading.answers).ended = true;
            reading.changed.notify_all();
        });
        Ok(compiler)
    }

    /// The answer to the request `number`: none where the program ended
    /// before it gave one.
    fn answer<T>(&self, take: impl Fn(&mut BTreeMap<u32, Answer>) -> Option<T>) -> Option<T> {
        let mut answers = held(&self.answers);
        loop {
            let taken = take(&mut answers.came);
            if taken.is_some() || answers.ended {
                return taken;
            }
            answers = self
                .changed
                .wait(answers)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn compile(&self, request: &[String]) -> Option<Answer> {
        let number = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        let request = [&number.to_le_bytes()[..], &list(request)].concat();
        {
            let mut input = held(&self.input);
            input
                .write_all(&request)
                .and_then(|()| input.flush())
                .ok()?;
        }
        self.answer(|came| came.remove(&number))
    }

    /// Whether the library that code with probes calls is there: the
    /// program's first answer, which is to no request.
    fn library(&self) -> Option<Answer> {
        self.answer(|came| came.get(&0).cloned())
    }

    fn ended(&self) -> bool {
        held(&self.answers).ended
    }

    /// What it said before it ended.
    fn last_words(&self) -> String {
        last_lines(&fs::read(&self.log).unwrap_or_default())
    }

    fn stop(&self) {
        let mut child = held(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn read_answer(output: &mut impl Read) -> io::Result<(u32, Answer)> {
    let number_of = number(output)?;
    let code = number(output)?.cast_signed();
    Ok((number_of, (code, text(output)?)))
}

// ---- what a run answers

/// The program that every project of a Roslyn has in common, once started.
type Common = Arc<Mutex<Option<Arc<Compiler>>>>;

struct Shared {
    root: PathBuf,
    home: PathBuf,
    copy: PathBuf,
    run: PathBuf,
    token: String,
    over: AtomicBool,
    expected: std::sync::OnceLock<Option<Roslyn>>,
    compilers: Mutex<BTreeMap<Roslyn, Common>>,
    /// Every one that was started.
    started: Mutex<Vec<Arc<Compiler>>>,
    trouble: Mutex<BTreeMap<String, String>>,
}

impl Shared {
    fn expected(&self) -> Option<&Roslyn> {
        self.expected
            .get_or_init(|| Roslyn::of_the_project(&self.root))
            .as_ref()
    }

    fn start(&self, roslyn: &Roslyn) -> Result<Arc<Compiler>, String> {
        let compiler = Compiler::start(self, roslyn)?;
        held(&self.started).push(Arc::clone(&compiler));
        // The run may have ended meanwhile.
        if self.over.load(Ordering::SeqCst) {
            compiler.stop();
        }
        Ok(compiler)
    }

    /// The one every project with this Roslyn has in common, started where it
    /// is not running.
    fn common(&self, roslyn: &Roslyn) -> Result<Arc<Compiler>, String> {
        let place = Arc::clone(held(&self.compilers).entry(roslyn.clone()).or_default());
        let mut place = held(&place);
        match &*place {
            Some(compiler) if !compiler.ended() => Ok(Arc::clone(compiler)),
            _ => {
                let compiler = self.start(roslyn)?;
                *place = Some(Arc::clone(&compiler));
                Ok(compiler)
            }
        }
    }

    /// The Roslyn a build names. Visual Studio's own MSBuild has one that is
    /// no .NET program, and the project then gets that of its SDK.
    fn roslyn(&self, targets: &str, host: &str) -> Result<Roslyn, String> {
        Roslyn::named(targets, host)
            .or_else(|| self.expected().cloned())
            .ok_or_else(|| format!("there is no C# compiler in {targets}, and no .NET SDK"))
    }

    fn library(&self, targets: &str, host: &str) -> Answer {
        let compiler = self
            .roslyn(targets, host)
            .and_then(|roslyn| self.common(&roslyn));
        match compiler {
            Ok(compiler) => compiler
                .library()
                .unwrap_or_else(|| (1, compiler.last_words())),
            Err(why) => (1, why),
        }
    }

    /// Has a project compiled. A program that ends over one takes those it
    /// was compiling at the time with it, so each of them is tried again in
    /// one of its own.
    ///
    /// A build asks for one again where a file of it is newer, as one is that
    /// the project writes in every build. What was compiled of the same text
    /// stays.
    fn compile(&self, targets: &str, host: &str, request: &[String]) -> Answer {
        let made = || self.made(targets, host, request);
        if Asked::is_as_made(request, made) {
            return (0, String::new());
        }
        let attempt = |by: fn(&Self, &Roslyn) -> Result<Arc<Compiler>, String>| {
            let compiler = by(self, &self.roslyn(targets, host)?)?;
            compiler
                .compile(request)
                .ok_or_else(|| compiler.last_words())
        };
        let answer = attempt(Self::common).or_else(|_| attempt(Self::start));
        let why = match answer {
            Ok((NOT_MEASURED, why)) | Err(why) => why,
            Ok(answer) => {
                if answer.0 == 0 {
                    Asked::keep(targets, host, request, made());
                }
                return answer;
            }
        };
        let project = request.get(1).cloned().unwrap_or_default();
        let why = format!("it is not measured, and was compiled as it is: {why}");
        held(&self.trouble).insert(project, why);
        (NOT_MEASURED, String::new())
    }

    /// What a project was compiled of, and what it was compiled to, in a few
    /// letters: nothing where not all of it is known.
    fn made(&self, targets: &str, host: &str, request: &[String]) -> Option<Made> {
        let [directory, _, _, _, _, map, arguments @ ..] = request else {
            return None;
        };
        let directory = Path::new(directory);
        let arguments = arguments.iter().map(|argument| {
            let Some(list) = argument.strip_prefix('@') else {
                return Some(vec![argument.clone()]);
            };
            // fault-site: csharp-tools.made.response-file
            words(&fs::read_to_string(directory.join(list.trim_matches('"'))).ok()?)
        });
        let arguments = arguments.collect::<Option<Vec<_>>>()?.concat();
        let named = arguments.iter().map(|text| file_of(directory, text));
        let named = named.collect::<Option<Vec<_>>>()?;
        let mut digest = Sha256::new();
        let home = self.home.to_string_lossy();
        let asked = [&*home, targets, host].into_iter();
        let asked = asked.chain(request.iter().take(6).chain(&arguments).map(|text| &**text));
        asked.for_each(|text| {
            digest.update((text.len() as u64).to_le_bytes());
            digest.update(text);
        });
        let mut outputs = vec![directory.join(map)];
        outputs.extend(named.iter().filter_map(|named| match named {
            Named::Output(file) => Some(file.clone()),
            _ => None,
        }));
        let inputs = named.iter().filter_map(|named| match named {
            Named::Input(file) => Some(file),
            _ => None,
        });
        inputs.chain(&outputs).try_for_each(|file| {
            // What is not the project's own is never written again: its time
            // is enough.
            if file.starts_with(&self.copy) {
                // fault-site: csharp-tools.made.read
                digest.update(Sha256::digest(fs::read(file).ok()?));
            } else {
                // fault-site: csharp-tools.made.metadata
                let about = fs::metadata(file).ok()?;
                digest.update(format!("{} {:?}", about.len(), about.modified()));
            }
            Some(())
        })?;
        let digest = format!("{:x}", digest.finalize());
        Some(Made { digest, outputs })
    }

    /// Answers one build, which begins with the run's own name for itself: a
    /// port of this machine is open to anyone on it.
    fn serve(&self, mut connection: &TcpStream) -> io::Result<()> {
        let mut input = BufReader::new(connection);
        let count = number(&mut input)?;
        let mut asked = Vec::new();
        for _ in 0..count {
            asked.push(text(&mut input)?);
            if asked[0] != self.token {
                return Ok(());
            }
        }
        let (code, said) = match asked.as_slice() {
            [_, targets, host] => self.library(targets, host),
            [_, targets, host, request @ ..] => self.compile(targets, host, request),
            _ => return Ok(()),
        };
        connection.write_all(&[&code.to_le_bytes()[..], said.as_bytes()].concat())
    }

    /// [`Self::serve`], and the end of the answer, which a build reads up to.
    /// On Windows a program that starts meanwhile, such as the compiler this
    /// build asks for, holds the connection too: closed here alone it would
    /// stay open for as long as that runs.
    fn serve_whole(&self, connection: &TcpStream) {
        let _ = self.serve(connection);
        let _ = connection.shutdown(std::net::Shutdown::Write);
    }
}

/// The arguments in a file of them: apart from each other by white space that
/// is in no quotes. None where a quote stands for itself in one.
fn words(list: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let list = list.trim_start_matches('\u{feff}');
    if list.contains("\\\"") {
        return None;
    }
    for letter in list.chars().chain(['\n']) {
        match letter {
            '"' => quoted = !quoted,
            _ if letter.is_whitespace() && !quoted => {
                words.extend(Some(std::mem::take(&mut word)).filter(|word| !word.is_empty()));
            }
            _ => word.push(letter),
        }
    }
    Some(words)
}

/// The options of the C# compiler that name one file.
const FILE_OPTIONS: [&str; 25] = [
    "reference",
    "r",
    "link",
    "l",
    "addmodule",
    "analyzer",
    "a",
    "additionalfile",
    "analyzerconfig",
    "resource",
    "res",
    "linkresource",
    "linkres",
    "keyfile",
    "win32icon",
    "win32manifest",
    "win32res",
    "sourcelink",
    "ruleset",
    "appconfig",
    "embed",
    "out",
    "pdb",
    "doc",
    "refout",
];

/// What a project was compiled of and to.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Made {
    digest: String,
    outputs: Vec<PathBuf>,
}

/// The file an argument of the compiler names.
#[derive(Debug, PartialEq, Eq)]
enum Named {
    Input(PathBuf),
    Output(PathBuf),
    Nothing,
}

/// The file `argument` names, if it names one. None where it can name more
/// than can be told from it.
fn file_of(directory: &Path, argument: &str) -> Option<Named> {
    let option = argument.strip_prefix(['/', '-']).and_then(|option| {
        let (name, value) = option.split_once(':').unwrap_or((option, ""));
        // `/home/me/A.cs` is a file.
        let is_name = name
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || "+-".contains(letter));
        is_name.then(|| (name.to_ascii_lowercase(), value))
    });
    let Some((name, value)) = option else {
        let is_one = !argument.contains(['*', '?']);
        return is_one.then(|| Named::Input(directory.join(argument)));
    };
    if value.is_empty() {
        return Some(Named::Nothing);
    }
    if !FILE_OPTIONS.contains(&&*name) {
        // One that is not known here can read what it names.
        let is_known = !["recurse", "lib"].contains(&&*name) && !directory.join(value).exists();
        return is_known.then_some(Named::Nothing);
    }
    let value = match &*name {
        // `/reference:alias=path`, and `/resource:path,name,public`.
        "reference" | "r" | "link" | "l" => value.split_once('=').map_or(value, |(_, path)| path),
        "resource" | "res" | "linkresource" | "linkres" => {
            value.split_once(',').map_or(value, |(path, _)| path)
        }
        _ => value,
    };
    let file = directory.join(value);
    let is_output = ["out", "pdb", "doc", "refout"].contains(&&*name);
    Some(if is_output {
        Named::Output(file)
    } else {
        Named::Input(file)
    })
}

/// What a build asked of the compiler for one project, kept beside its map:
/// asked again, the compiler has the project as that build did, with no build.
#[derive(Debug, Serialize, Deserialize)]
struct Asked {
    targets: String,
    host: String,
    request: Vec<String>,
    /// What [`Shared::made`] says of it.
    made: Option<Made>,
}

impl Asked {
    /// Whether what `request` asks for is there already, compiled of the same:
    /// it is then as new as if it were compiled again, which a build looks at.
    fn is_as_made(request: &[String], made: impl Fn() -> Option<Made>) -> bool {
        let [directory, _, _, _, _, map, ..] = request else {
            return false;
        };
        let last = Self::of(&Path::new(directory).join(map)).and_then(|asked| asked.made);
        let now = std::time::SystemTime::now();
        last.is_some_and(|last| {
            made().is_some_and(|made| made == last)
                && last.outputs.iter().all(|output| {
                    // fault-site: csharp-tools.is-as-made
                    fs::open_with(std::fs::OpenOptions::new().append(true), output)
                        .and_then(|file| file.set_modified(now))
                        .is_ok()
                })
        })
    }

    /// Where that of the project with this map is.
    fn beside(map: &Path) -> PathBuf {
        map.with_extension("asked.json")
    }

    /// Keeps it. Best effort: without it the project's mutants cannot be
    /// listed until it is compiled again.
    fn keep(targets: &str, host: &str, request: &[String], made: Option<Made>) {
        let [directory, _, _, _, _, map, arguments @ ..] = request else {
            return;
        };
        let directory = Path::new(directory);
        let map = directory.join(map);
        // MSBuild has most of it in a file that it deletes afterwards.
        let kept = arguments.iter().enumerate().map(|(index, argument)| {
            let Some(list) = argument.strip_prefix('@') else {
                return Ok(argument.clone());
            };
            let own = map.with_extension(format!("{index}.rsp"));
            fs::copy(directory.join(list.trim_matches('"')), &own)
                .map(|_| format!("@{}", own.display()))
        });
        let kept = kept.collect::<io::Result<Vec<_>>>();
        let _ = kept.and_then(|kept| {
            let asked = Self {
                targets: targets.to_owned(),
                host: host.to_owned(),
                request: [&request[..6], &kept].concat(),
                made,
            };
            let asked = serde_json::to_vec(&asked).expect("plain data serializes");
            fs::write(Self::beside(&map), asked)
        });
    }

    fn of(map: &Path) -> Option<Self> {
        let bytes = fs::read(Self::beside(map)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// Answers the builds of one run, for as long as it lasts.
pub(crate) struct Service {
    shared: Arc<Shared>,
    address: SocketAddr,
}

impl Service {
    /// Takes builds from now on, of the project at `root` in its copy at
    /// `copy`; `run` is where the run keeps its files. What a build asks
    /// waits until there is something to answer it.
    pub(crate) fn start(root: &Path, copy: &Path, run: &Path) -> Result<Self, String> {
        let mut token = [0; 16];
        getrandom::fill(&mut token).expect("a system has random numbers");
        let (listener, address) = crate::rust_worker::local_listener().and_then(|listener| {
            let address = listener.local_addr().map_err(|error| error.to_string());
            address.map(|address| (listener, address))
        })?;
        let shared = Arc::new(Shared {
            root: root.to_owned(),
            home: home(root)?,
            copy: copy.to_owned(),
            run: run.to_owned(),
            token: token.iter().map(|byte| format!("{byte:02x}")).collect(),
            over: AtomicBool::new(false),
            expected: std::sync::OnceLock::new(),
            compilers: Mutex::default(),
            started: Mutex::default(),
            trouble: Mutex::default(),
        });
        let accepting = Arc::clone(&shared);
        crate::threads::background(move || accept(&listener, &accepting));
        Ok(Self { shared, address })
    }

    /// Starts the compiler the project's build will ask for, for it to be
    /// ready by then.
    pub(crate) fn prepare(&self) {
        let shared = Arc::clone(&self.shared);
        crate::threads::background(move || {
            if let Some(roslyn) = shared.expected() {
                // A build that asks for it is told why it is not there.
                let _ = shared.common(&roslyn.clone());
            }
        });
    }

    pub(crate) fn home(&self) -> &Path {
        &self.shared.home
    }

    /// How a build reaches it.
    pub(crate) fn name(&self) -> String {
        format!("{}:{}", self.address.port(), self.shared.token)
    }

    /// Has the compiler do `work` with the project of `map`, as its last
    /// build asked it to compile it.
    pub(crate) fn again(&self, map: &Path, work: &[String]) -> Result<(), String> {
        let asked = Asked::of(map).ok_or("what its build asked of the compiler is not kept")?;
        let request = [work, &asked.request].concat();
        let roslyn = self.shared.roslyn(&asked.targets, &asked.host);
        let compiler = roslyn.and_then(|roslyn| self.shared.common(&roslyn))?;
        match compiler.compile(&request) {
            Some((0, _)) => Ok(()),
            Some((_, why)) => Err(why),
            None => Err(compiler.last_words()),
        }
    }

    /// The `dotnet` that the build of the project with `map` ran with.
    pub(crate) fn dotnet(&self, map: &Path) -> Result<PathBuf, String> {
        let asked = Asked::of(map).ok_or("what its build asked of the compiler is not kept")?;
        let roslyn = self.shared.roslyn(&asked.targets, &asked.host)?;
        Ok(roslyn.dotnet())
    }

    /// As it is where the project has no .NET SDK.
    #[cfg(all(test, unix))]
    pub(crate) fn without_an_sdk(&self) {
        assert!(self.shared.expected.set(None).is_ok());
    }

    /// The project files that the SDK's own compiler had to compile, and why.
    pub(crate) fn trouble(&self) -> BTreeMap<String, String> {
        held(&self.shared.trouble).clone()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.shared.over.store(true, Ordering::SeqCst);
        for compiler in held(&self.shared.started).drain(..) {
            compiler.stop();
        }
        // The listener's thread sees that it is over at its next caller.
        let _ = TcpStream::connect(self.address);
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>) {
    loop {
        let came = listener.accept();
        if shared.over.load(Ordering::SeqCst) {
            return;
        }
        // A build that ended meanwhile wants no answer.
        let _ = came.map(|(connection, _)| {
            let shared = Arc::clone(shared);
            crate::threads::background(move || {
                shared.serve_whole(&connection);
            });
        });
    }
}

// ---- in the compiler's place

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Asks the run this build is of: nothing where it is over.
fn ask(request: Vec<String>) -> Option<Answer> {
    let server = variable(SERVER_VARIABLE);
    let (port, token) = server.split_once(':')?;
    let port = port.parse::<u16>().ok()?;
    let mut asked = vec![
        token.to_owned(),
        variable(ROSLYN_VARIABLE),
        variable("DOTNET_HOST_PATH"),
    ];
    asked.extend(request);
    let mut answer = Vec::new();
    TcpStream::connect(("127.0.0.1", port))
        .and_then(|mut connection| {
            connection
                .write_all(&list(&asked))
                .and_then(|()| connection.read_to_end(&mut answer))
        })
        .ok()?;
    let (code, said) = answer.split_first_chunk::<4>()?;
    let said = String::from_utf8_lossy(said).into_owned();
    Some((i32::from_le_bytes(*code), said))
}

/// Compiles a project as its build asks the C# compiler to: `arguments` are
/// that compiler's.
pub fn compile(arguments: &[OsString]) -> i32 {
    let map = variable(MAP_VARIABLE);
    let directory = std::env::current_dir().unwrap_or_default();
    // What is no Unicode cannot be asked for.
    let words = std::iter::once(directory.as_os_str()).chain(arguments.iter().map(AsRef::as_ref));
    let words = words.map(|word| word.to_str().map(str::to_owned));
    let request = words.collect::<Option<Vec<_>>>().map(|mut request| {
        let project = [
            variable(PROJECT_VARIABLE),
            variable(FRAMEWORK_VARIABLE),
            variable(TESTS_VARIABLE),
            variable(ALONE_VARIABLE),
            map.clone(),
        ];
        request.splice(1..1, project);
        request
    });
    if let Some((code, said)) = request
        .and_then(ask)
        .filter(|(code, _)| *code != NOT_MEASURED)
    {
        if !said.is_empty() {
            println!("{said}");
        }
        return code;
    }
    // What the project's code stood for the last time is not what it is now.
    let _ = fs::remove_file(&map);
    let roslyn = PathBuf::from(variable(ROSLYN_VARIABLE));
    let compiler = roslyn.join("bincore/csc.dll");
    let mut command = if compiler.is_file() {
        let host = Some(variable("DOTNET_HOST_PATH")).filter(|host| !host.is_empty());
        let mut command = Command::new(host.unwrap_or_else(|| "dotnet".to_owned()));
        command.arg("exec").arg(compiler);
        command
    } else {
        Command::new(roslyn.join("csc.exe"))
    };
    // fault-site: csharp-tools.compile
    match command.args(arguments).launch_status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            println!("supercov : error SC0002: the C# compiler could not be started: {error}");
            1
        }
    }
}

/// Waits for the library that code with probes calls.
pub fn library() -> i32 {
    let why = match ask(Vec::new()) {
        Some((0, _)) => return 0,
        Some((_, why)) => why,
        None => "the run of Supercov that this build is a part of is over".to_owned(),
    };
    let why = why.lines().collect::<Vec<_>>().join(" ");
    println!("supercov : error SC0001: C# cannot be measured here: {why}");
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    fn directory() -> TestDirectory {
        let made = tempfile::tempdir().unwrap().keep();
        TestDirectory::adopt(crate::workspace::canonicalize_simplified(&made).unwrap())
    }

    fn file(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// The Roslyn of an SDK in `at`, a directory with these runtimes and
    /// nothing that runs.
    fn installed(at: &Path, runtimes: &[&str]) -> PathBuf {
        let roslyn = at.join("sdk/10.0.100/Roslyn");
        file(&roslyn.join("bincore/csc.dll"), "");
        for version in runtimes {
            std::fs::create_dir_all(at.join(RUNTIMES).join(version)).unwrap();
        }
        roslyn
    }

    #[test]
    fn what_is_made_is_there_as_a_whole_or_not_at_all() {
        let root = directory();
        let place = root.join("place");
        let left = || std::fs::read_dir(&*root).unwrap().count();
        // It fails halfway.
        let made = made_whole(&place, |making| {
            file(&making.join("half"), "");
            Err("no more".into())
        });
        assert_eq!((made, left()), (Err("no more".into()), 0));
        // What was made is gone before it has its name.
        let made = made_whole(&place, |making| {
            std::fs::remove_dir(making).map_err(|error| error.to_string())
        });
        assert!(made.unwrap_err().starts_with(&place.display().to_string()));
        // Another run was faster, and what it made stays.
        let made = made_whole(&place, |_| {
            file(&place.join("whole"), "another's");
            Ok(())
        });
        assert_eq!((made, left()), (Ok(()), 1));
        let made = made_whole(&place, |_| Err("it is there already".into()));
        assert_eq!((made, left()), (Ok(()), 1));
        let whole = std::fs::read_to_string(place.join("whole"));
        assert_eq!(whole.unwrap(), "another's");
    }

    #[test]
    fn a_build_names_its_compiler_by_a_directory() {
        let root = directory();
        let of = |name: &str, runtimes: &[&str]| installed(&root.join(name), runtimes);
        let named = |targets: &Path, host: &str| {
            let found = Roslyn::named(&targets.to_string_lossy(), host)?;
            assert_eq!(found.directory, targets.join("bincore"));
            Some(found.installation)
        };
        let whole = of("whole", &["10.0.1"]);
        assert_eq!(named(&whole, ""), Some(root.join("whole")));
        // A package's compiler runs on the .NET that runs the build.
        let package = of("package", &[]);
        let host = root.join("whole/dotnet");
        file(&host, "");
        assert_eq!(named(&package, ""), None);
        let host = host.to_string_lossy();
        assert_eq!(named(&package, &host), Some(root.join("whole")));
        // One with no .NET program in it, and one that is not there.
        std::fs::remove_file(whole.join("bincore/csc.dll")).unwrap();
        assert_eq!(named(&whole, &host), None);
        assert_eq!(named(&root.join("missing"), &host), None);
    }

    /// The runtime that Supercov's part is compiled for, and what is said
    /// where there is none, for a compiler that asks for `asked`.
    fn runtime(root: &Path, runtimes: &[&str], asked: &str) -> Result<String, String> {
        let roslyn = installed(root, runtimes);
        file(&roslyn.join("bincore/csc.runtimeconfig.json"), asked);
        let roslyn = Roslyn::named(&roslyn.to_string_lossy(), "").unwrap();
        let (runtime, configuration) = roslyn.runtime()?;
        let options = &configuration["runtimeOptions"];
        assert_eq!(options["configProperties"]["System.GC.Concurrent"], false);
        assert_eq!(options["rollForward"], "Major");
        let name = runtime.file_name().unwrap();
        Ok(name.to_string_lossy().into_owned())
    }

    #[test]
    fn supercovs_part_runs_where_the_compiler_does() {
        const ONE: &str =
            r#"{"runtimeOptions": {"rollForward": "Major", "framework": {"version": "9.0.0"}}}"#;
        const SEVERAL: &str = r#"{"runtimeOptions": {"rollForward": "Major", "frameworks": [{"version": "9.0.0"}, {"version": "10.0.0"}]}}"#;
        for asked in [ONE, SEVERAL] {
            for (runtimes, expected) in [
                // The newest of its own version, not by its name's letters.
                (&["8.0.11", "9.0.2", "9.0.10", "10.0.1"][..], Some("9.0.10")),
                (&["8.0.11", "10.0.1", "11.0.0-rc.1"], Some("10.0.1")),
                (&["8.0.11"], None),
            ] {
                let root = directory();
                let found = runtime(&root, runtimes, asked);
                assert_eq!(found.as_deref().ok(), expected, "{runtimes:?}");
                if let Err(why) = found {
                    assert!(
                        why.starts_with("no .NET 9 runtime is installed in "),
                        "{why}"
                    );
                }
            }
        }
        let root = directory();
        let why = runtime(&root, &["9.0.2"], "{").unwrap_err();
        assert!(why.contains("csc.runtimeconfig.json: EOF"), "{why}");
    }

    #[test]
    fn a_program_is_compiled_against_dotnets_own_libraries() {
        let root = directory();
        for name in [
            "System.Runtime.dll",
            "System.IO.Compression.Native.dll",
            "Microsoft.CSharp.dll",
            "Microsoft.DiaSymReader.dll",
            "coreclr.dll",
            "System.Private.CoreLib.xml",
        ] {
            file(&root.join(name), "");
        }
        let found = libraries(&root).unwrap();
        let expected = ["Microsoft.CSharp.dll", "System.Runtime.dll"];
        assert_eq!(found, expected.map(|name| root.join(name)));
        assert!(libraries(&root.join("missing")).is_err());
    }

    #[test]
    fn the_end_of_what_a_program_said_is_kept() {
        let said = Vec::from_iter((1..=12).map(|line| format!("{line}\r\n\n"))).concat();
        assert_eq!(last_lines(said.as_bytes()), "5\n6\n7\n8\n9\n10\n11\n12");
        assert_eq!(last_lines(b" \n"), "");
    }

    #[test]
    fn an_argument_names_what_a_project_is_compiled_of() {
        assert_eq!(
            words("\u{feff}/noconfig /define:\"A;B C\"\n  \"My Code/A.cs\"\r\n").unwrap(),
            ["/noconfig", "/define:A;B C", "My Code/A.cs"]
        );
        assert_eq!(words(r#"/define:\"A\""#), None);
        let root = directory();
        file(&root.join("there"), "");
        let of = |argument: &str| file_of(&root, argument);
        let input = |name: &str| Some(Named::Input(root.join(name)));
        for (argument, name) in [
            ("Code/A.cs", "Code/A.cs"),
            ("/home/me/A.cs", "/home/me/A.cs"),
            ("/reference:a.dll", "a.dll"),
            ("-R:global=a.dll", "a.dll"),
            ("/resource:a.resx,Name,public", "a.resx"),
            ("/res:a.resx", "a.resx"),
            ("/keyfile:a.snk", "a.snk"),
        ] {
            assert_eq!(of(argument), input(name), "{argument}");
        }
        let output = Named::Output(root.join("a.dll"));
        assert_eq!(of("/out:a.dll"), Some(output));
        for argument in ["/debug+", "/embed", "/langversion:12"] {
            assert_eq!(of(argument), Some(Named::Nothing), "{argument}");
        }
        for argument in ["*.cs", "/recurse:a", "/lib:a", "/errorlog:there"] {
            assert_eq!(of(argument), None, "{argument}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_was_compiled_of_the_same_is_not_compiled_again() {
        let root = directory();
        let (copy, run) = (root.join("copy"), root.join("run"));
        std::fs::create_dir(&run).unwrap();
        let service = Service::start(&root, &copy, &run).unwrap();
        let number = |of: u8| format!(r"\{of:03o}\000\000\000");
        let answers = (1..=40).map(|of| [number(of), number(0), number(0)].concat());
        let says = [number(0).repeat(3), answers.collect()].concat();
        let says = format!("printf '{says}'; cat > /dev/null");
        let roslyn = sdk(&root.join("sdk"), "exit 0", &says);
        let targets = root.join("sdk/sdk/10.0.100/Roslyn");
        let targets = targets.to_string_lossy().into_owned();
        let (list, package) = (root.join("list.rsp"), root.join("package.dll"));
        let (source, library) = (copy.join("Price.cs"), copy.join("obj/Shop.dll"));
        let map = copy.join("obj/supercov.json");
        for (path, text) in [
            (&source, "class Price;"),
            (&library, "compiled"),
            (&package, "package"),
            (&map, "{}"),
        ] {
            file(path, text);
        }
        let given = format!(
            "/out:obj/Shop.dll /reference:{} Price.cs",
            package.display()
        );
        file(&list, &given);
        let directory = copy.display().to_string();
        let list_of = format!("@{}", list.display());
        let request = [
            &directory,
            "Shop.csproj",
            "net10.0",
            "",
            "",
            "obj/supercov.json",
            "/noconfig",
            &list_of,
        ];
        let request = request.map(str::to_owned);
        let compiler = service.shared.common(&roslyn).unwrap();
        let asks = || {
            let before = compiler.asked.load(Ordering::SeqCst);
            let answer = service.shared.compile(&targets, "", &request);
            assert_eq!(answer, (0, String::new()));
            compiler.asked.load(Ordering::SeqCst) != before
        };
        let written = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();
        assert!(asks());
        let first = written(&library);
        // The project writes the same again, and the build wants a program
        // that is newer.
        file(&source, "class Price;");
        assert!(!asks());
        assert!(written(&library) >= written(&source) && written(&library) > first);
        // Its mutants are still listed as the build asked for it.
        assert_eq!(service.again(&map, &["mutants".to_owned()]), Ok(()));
        let changed = |path: &Path, text: &str| {
            file(path, text);
            assert!(asks(), "{} is {text}", path.display());
            assert!(!asks(), "{} is {text}", path.display());
        };
        changed(&source, "class Price { }");
        changed(&library, "another");
        changed(&map, "{ }");
        changed(&package, "the next version");
        changed(&list, &format!("/optimize+ {given}"));
        // What cannot be told is compiled every time.
        for given in ["/recurse:src", "Gone.cs", "/gone.cs", r#"\""#] {
            file(&list, given);
            assert!(asks() && asks(), "{given}");
        }
        // So is what cannot be made newer.
        file(&list, &given);
        assert!(asks());
        let mut mode = std::fs::metadata(&library).unwrap().permissions();
        mode.set_readonly(true);
        std::fs::set_permissions(&library, mode).unwrap();
        assert!(asks());
    }

    #[test]
    fn a_text_that_is_cut_short_is_no_text() {
        let texts = ["one".to_owned(), String::new(), "zw\u{f6}lf".to_owned()];
        let bytes = list(&texts);
        let mut read = &bytes[..];
        assert_eq!(number(&mut read).unwrap(), 3);
        assert_eq!([(); 3].map(|()| text(&mut read).unwrap()), texts);
        assert!(text(&mut read).is_err());
        // It says that it is longer than what comes.
        let error = text(&mut &[255, 255, 255, 255, b'a'][..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        // Reading fails in the middle of it.
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionReset.into())
            }
        }
        let error = text(&mut [4, 0, 0, 0, b'a'].chain(Broken)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        // An answer is a number, a code and a text.
        let answer = [7, 0, 0, 0, 255, 255, 255, 255, 1, 0, 0, 0, b'a'];
        let read = read_answer(&mut &answer[..]).unwrap();
        assert_eq!(read, (7, (-1, "a".to_owned())));
        for length in 0..answer.len() {
            assert!(read_answer(&mut &answer[..length]).is_err(), "{length}");
        }
    }

    /// Supercov's part is in its place whole, or a run says why it is not.
    #[test]
    fn supercovs_part_that_cannot_be_written_is_an_error() {
        let root = directory();
        let error = crate::fault::during("fs.write#csharp-tools.home", || home(&root));
        assert!(error.unwrap_err().contains("supercov.targets"));
        assert!(home(&root).unwrap().join("compiler/Server.cs").is_file());
        let run = root.join("run");
        let start = || Service::start(&root, &root.join("copy"), &run);
        assert!(crate::fault::during("local-listener", start).is_err());
    }

    /// An SDK in `at` whose `dotnet` does `compile` where it is to run the
    /// compiler, and `answer` where it is to run Supercov's part.
    #[cfg(unix)]
    fn sdk(at: &Path, compile: &str, answer: &str) -> Roslyn {
        use std::os::unix::fs::PermissionsExt;

        let roslyn = installed(at, &["10.0.1"]);
        file(
            &roslyn.join("bincore/csc.runtimeconfig.json"),
            r#"{"runtimeOptions": {"framework": {"version": "10.0.0"}}}"#,
        );
        let script =
            format!("#!/bin/sh\ncase \"$2\" in\n*csc.dll) {compile} ;;\n*) {answer} ;;\nesac\n");
        file(&at.join("draft"), &script);
        // Written by another process: one that this process has open is held
        // by a child another test starts meanwhile, and cannot be run.
        let copied = Command::new("cp")
            .args([at.join("draft"), at.join("dotnet")])
            .status();
        assert!(copied.unwrap().success());
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(at.join("dotnet"), mode).unwrap();
        Roslyn::named(&roslyn.to_string_lossy(), "").unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn supercovs_part_is_compiled_once_or_says_why_not() {
        let root = directory();
        let home = home(&root).unwrap();
        let why = |roslyn: &Roslyn| program(&home, roslyn).unwrap_err();
        let at = root.join("refuses");
        let refuses = sdk(&at, "echo 'error CS1: no'; exit 1", "exit");
        let said = why(&refuses);
        assert!(
            said.ends_with("Supercov's part does not compile with it: error CS1: no"),
            "{said}"
        );
        // Nothing starts, no .NET is there, one is no directory, and the
        // compiler does not say what it runs on or is gone.
        std::fs::remove_file(at.join("dotnet")).unwrap();
        assert!(why(&refuses).contains("refuses/dotnet: "));
        let elsewhere = Roslyn {
            installation: root.join("elsewhere"),
            ..refuses.clone()
        };
        assert!(why(&elsewhere).contains("elsewhere/shared"));
        let runtime = at.join(RUNTIMES).join("10.0.1");
        std::fs::remove_dir(&runtime).unwrap();
        file(&runtime, "");
        assert!(why(&refuses).contains("10.0.1: "));
        std::fs::remove_file(refuses.directory.join("csc.runtimeconfig.json")).unwrap();
        assert!(why(&refuses).contains("csc.runtimeconfig.json: "));
        std::fs::remove_file(refuses.directory.join("csc.dll")).unwrap();
        assert!(why(&refuses).contains("csc.dll: "));
        // What was compiled is there the next time, whatever compiled it.
        let at = root.join("compiles");
        let compiles = sdk(&at, "exit 0", "exit");
        let compiled = program(&home, &compiles).unwrap();
        std::fs::remove_file(at.join("dotnet")).unwrap();
        assert_eq!(program(&home, &compiles), Ok(compiled));
    }

    /// The answers of a compiler that is there, and what becomes of a project
    /// where it ends over it or never starts.
    #[cfg(unix)]
    #[test]
    fn a_compiler_that_ends_is_started_again() {
        // Its library is there, and so are the answers to its first requests.
        let says = |code: u8| {
            let number = |of: u8| format!(r"\{of:03o}\000\000\000");
            let ready = number(0).repeat(3);
            let answers = (1..=4).map(|of| [number(of), number(code), number(2)].concat() + "ok");
            let answers = answers.collect::<String>();
            format!("printf '{ready}{answers}'; cat > /dev/null")
        };
        let root = directory();
        let run = root.join("run");
        let service = Service::start(&root, &root.join("copy"), &run).unwrap();
        let shared = &service.shared;
        let answers = sdk(&root.join("answers"), "exit 0", &says(3));
        let targets = |of: &str| root.join(of).join("sdk/10.0.100/Roslyn");
        let targets = |of: &str| targets(of).to_string_lossy().into_owned();
        let asked = ["directory".to_owned(), "Shop.csproj".to_owned()];
        // The run has no place to write what the compiler says.
        let (code, why) = shared.library(&targets("answers"), "");
        assert!(code == 1 && why.contains("run/compiler-"), "{why}");
        let answer = shared.compile(&targets("answers"), "", &asked);
        assert_eq!(answer.0, NOT_MEASURED);
        assert!(service.trouble()["Shop.csproj"].contains("run/compiler-"));
        std::fs::create_dir(&run).unwrap();
        assert_eq!(shared.library(&targets("answers"), ""), (0, String::new()));
        let compiler = shared.common(&answers).unwrap();
        assert!(Arc::ptr_eq(&compiler, &shared.common(&answers).unwrap()));
        let answer = shared.compile(&targets("answers"), "", &asked);
        assert_eq!(answer, (3, "ok".to_owned()));
        // One that ends says why where every one does.
        let ends = sdk(&root.join("ends"), "exit 0", "echo no memory >&2; exit 3");
        let ended = shared.common(&ends).unwrap();
        assert_eq!(ended.library(), None);
        assert_eq!(ended.compile(&asked), None);
        assert!(!Arc::ptr_eq(&ended, &shared.common(&ends).unwrap()));
        let library = shared.library(&targets("ends"), "");
        assert_eq!(library, (1, "no memory".to_owned()));
        let answer = shared.compile(&targets("ends"), "", &asked);
        assert_eq!(answer, (NOT_MEASURED, String::new()));
        let why = "it is not measured, and was compiled as it is: no memory";
        assert_eq!(service.trouble()["Shop.csproj"], why);
        // One that cannot be compiled is not started.
        sdk(
            &root.join("refuses"),
            "echo 'error CS1: no'; exit 1",
            "exit",
        );
        let (code, why) = shared.library(&targets("refuses"), "");
        assert!(code == 1 && why.ends_with("error CS1: no"), "{why}");
        // What a build asked is asked again, and says why where it has no
        // answer. What was asked with a file that is gone is not kept.
        sdk(&root.join("zero"), "exit 0", &says(0));
        assert_eq!(shared.compile(&targets("zero"), "", &asked).0, 0);
        let map = root.join("supercov.json");
        let work = ["mutants".to_owned()];
        let whole = |last: &str| {
            let place = root.display().to_string();
            let named = [
                &place,
                "Shop.csproj",
                "net10.0",
                "",
                "",
                "supercov.json",
                last,
            ];
            named.map(str::to_owned)
        };
        shared.compile(&targets("zero"), "", &whole("@gone.rsp"));
        let why = service.again(&map, &work).unwrap_err();
        assert_eq!(why, "what its build asked of the compiler is not kept");
        shared.compile(&targets("zero"), "", &whole("Price.cs"));
        assert_eq!(service.again(&map, &work), Ok(()));
        let asks = |of: &str| {
            let (targets, host) = (targets(of), String::new());
            let request = asked.to_vec();
            let asked = Asked {
                targets,
                host,
                request,
                made: None,
            };
            let asked = serde_json::to_string(&asked).unwrap();
            file(&Asked::beside(&map), &asked);
            service.again(&map, &work).unwrap_err()
        };
        assert_eq!(asks("answers"), "ok");
        assert_eq!(asks("ends"), "no memory");
        assert!(asks("refuses").ends_with("error CS1: no"));
        // One that starts as the run ends goes with it.
        shared.over.store(true, Ordering::SeqCst);
        let late = shared.start(&answers).unwrap();
        assert_eq!(late.answer(|_| None::<()>), None);
        std::fs::remove_file(root.join("answers/dotnet")).unwrap();
        assert!(shared.start(&answers).is_err());
    }

    /// What another program holds of a connection does not keep a build
    /// waiting for more of its answer.
    #[test]
    fn an_answer_ends_whoever_holds_the_connection() {
        let root = directory();
        let service = Service::start(&root, &root.join("copy"), &root.join("run")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut build = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (connection, _) = listener.accept().unwrap();
        let held = connection.try_clone().unwrap();
        build.write_all(&list(&["another run".to_owned()])).unwrap();
        service.shared.serve_whole(&connection);
        drop(connection);
        let limit = std::time::Duration::from_secs(20);
        build.set_read_timeout(Some(limit)).unwrap();
        assert_eq!(build.read_to_end(&mut Vec::new()).unwrap(), 0);
        drop(held);
    }

    /// A run's service with no .NET to answer with, and what one caller is
    /// told by it.
    fn told(service: &Service, asked: &[&str]) -> Option<Answer> {
        let asked = Vec::from_iter(asked.iter().map(|text| (*text).to_owned()));
        told_for(service, &list(&asked))
    }

    fn told_for(service: &Service, asked: &[u8]) -> Option<Answer> {
        let mut connection = TcpStream::connect(service.address).unwrap();
        connection.write_all(asked).unwrap();
        connection.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        connection.read_to_end(&mut answer).unwrap();
        let (code, said) = answer.split_first_chunk::<4>()?;
        let said = String::from_utf8(said.to_vec()).unwrap();
        Some((i32::from_le_bytes(*code), said))
    }

    #[test]
    fn a_run_answers_its_own_builds_and_nobody_else() {
        let root = directory();
        let service = Service::start(&root, &root.join("copy"), &root.join("run")).unwrap();
        assert!(service.shared.expected.set(None).is_ok());
        let name = service.name();
        let token = name.split_once(':').unwrap().1;
        for asked in [
            &[][..],
            &["guess", "roslyn", "host", "directory", "project"],
            &[token],
            &[token, "roslyn"],
        ] {
            assert_eq!(told(&service, asked), None, "{asked:?}");
        }
        // A caller that is cut short.
        for asked in [&[][..], &[1, 0, 0, 0], &[1, 0, 0, 0, 9, 0, 0, 0, b'a']] {
            assert_eq!(told_for(&service, asked), None, "{asked:?}");
        }
        let why = "there is no C# compiler in roslyn, and no .NET SDK";
        let library = told(&service, &[token, "roslyn", "host"]);
        assert_eq!(library, Some((1, why.to_owned())));
        assert_eq!(service.trouble(), BTreeMap::new());
        // The project is left to the compiler it would have had.
        let asked = [token, "roslyn", "host", "directory", "Shop.csproj"];
        assert_eq!(told(&service, &asked), Some((NOT_MEASURED, String::new())));
        let why = format!("it is not measured, and was compiled as it is: {why}");
        let trouble = BTreeMap::from([("Shop.csproj".to_owned(), why)]);
        assert_eq!(service.trouble(), trouble);
        // It is there for as long as the run is.
        let address = service.address;
        drop(service);
        let over = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while TcpStream::connect(address).is_ok() {
            assert!(std::time::Instant::now() < over, "it still listens");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
