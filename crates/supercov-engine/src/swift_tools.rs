//! Supercov's own part of a Swift build, and how a build gets to it.
//!
//! Swift is rewritten by a program in Swift, for only the compiler's own
//! parser knows every Swift there is: it is built on the user's machine the
//! first time, against the SwiftSyntax that the toolchain itself has. The
//! command is run as it is, with a `swift` before the toolchain's on the
//! path: this program, which readies the package that is about to be built or
//! tested and then has Swift do what it was asked (`crate::swift_build`).

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::csharp_tools::{failed, last_lines, made_whole, short};
use crate::fault_fs as fs;
use crate::fault_process::Launch as _;
use crate::swift_again::as_it_is;

/// The hidden command that stands in for `swift`.
pub const SWIFT_COMMAND: &str = "__swift";

/// The variables a stand-in finds its run by: this program, the copy, the
/// directory of [`home`], and one for a run that measures no branches.
pub(crate) const CLIENT_VARIABLE: &str = "SUPERCOV_SWIFT_CLIENT";
pub(crate) const COPY_VARIABLE: &str = "SUPERCOV_SWIFT_COPY";
pub(crate) const HOME_VARIABLE: &str = "SUPERCOV_SWIFT_HOME";
pub(crate) const LINES_VARIABLE: &str = "SUPERCOV_SWIFT_LINES_ONLY";
/// Set in a mutation pass: where its verdicts go, with its plan beside them.
pub(crate) const PASS_VARIABLE: &str = "SUPERCOV_SWIFT_PASS";
/// The number of the mutant that is on, as the runtime reads it.
pub(crate) const MUTANT_VARIABLE: &str = "SUPERCOV_SWIFT_MUTANT";

macro_rules! sources {
    ($($path:literal),* $(,)?) => {
        [$(($path, include_str!(concat!("../runtime-assets/swift/", $path)))),*]
    };
}

/// Supercov's part, as it lies on the user's machine.
const SOURCES: [(&str, &str); 13] = sources![
    "package/SupercovProbes.swift",
    "package/SupercovTests.swift",
    "package/sc.c",
    "package/sc.h",
    "xcode/SupercovHost.swift",
    "xcode/host.c",
    "xcode/start.c",
    "xcode/turn.c",
    "rewriter/Coverage.swift",
    "rewriter/Edits.swift",
    "rewriter/Mutants.swift",
    "rewriter/Project.swift",
    "rewriter/main.swift",
];

const STAND_IN: &str = "#!/bin/sh\nexec \"$SUPERCOV_SWIFT_CLIENT\" __swift swift \"$@\"\n";

/// That for `xcodebuild`, which readies an Xcode project the same way.
#[cfg(target_os = "macos")]
const XCODEBUILD: &str = "#!/bin/sh\nexec \"$SUPERCOV_SWIFT_CLIENT\" __swift xcodebuild \"$@\"\n";

/// On a Mac many start them by `xcrun swift`, which looks at no path.
#[cfg(target_os = "macos")]
const XCRUN: &str = "#!/bin/sh\ncase \"$1\" in swift|xcodebuild) exec \"$SUPERCOV_SWIFT_CLIENT\" __swift \"$@\";; esac\nexec /usr/bin/xcrun \"$@\"\n";

#[cfg(target_os = "macos")]
const STAND_INS: &[(&str, &str)] = &[
    ("bin/swift", STAND_IN),
    ("bin/xcodebuild", XCODEBUILD),
    ("bin/xcrun", XCRUN),
];
#[cfg(not(target_os = "macos"))]
const STAND_INS: &[(&str, &str)] = &[("bin/swift", STAND_IN)];

/// What two versions of that part differ by.
pub(crate) fn version() -> String {
    let mut digest = Sha256::new();
    SOURCES.iter().chain(STAND_INS).for_each(|(path, text)| {
        digest.update(path);
        digest.update([0]);
        digest.update(text);
        digest.update([0]);
    });
    short(digest)
}

/// Where Supercov keeps its part, with its sources in it: another version has
/// a place of its own.
pub(crate) fn home(root: &Path) -> Result<PathBuf, String> {
    let home = root.join(CACHE).join(version());
    made_whole(&home, |making| {
        SOURCES
            .iter()
            .chain(STAND_INS)
            .try_for_each(|(path, text)| {
                let file = making.join(path);
                // Each path is a name in a directory.
                fs::create_dir_all(file.parent().unwrap_or(making))
                    // fault-site: swift-tools.home
                    .and_then(|()| fs::write(&file, text))
                    .and_then(|()| runnable(&file))
                    .map_err(|error| failed(&file, error))
            })
    })?;
    Ok(home)
}

#[cfg(unix)]
fn runnable(file: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(file, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn runnable(_file: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The text of one of Supercov's files.
pub(crate) fn text_of(name: &str) -> &'static str {
    let mut sources = SOURCES.iter();
    let found = sources.find(|(path, _)| path.rsplit('/').next() == Some(name));
    found.expect("a file of Supercov's own").1
}

/// Where a project has what [`home`] makes of each version.
const CACHE: &str = ".supercov/cache/swift";

/// `path` without the stand-ins' directories: this run's, and one's that this
/// run is a command of.
pub(crate) fn path_without(path: &OsStr) -> OsString {
    let is_ours = |directory: &PathBuf| {
        let cache = directory.parent().and_then(Path::parent);
        directory.ends_with("bin") && cache.is_some_and(|cache| cache.ends_with(CACHE))
    };
    let rest = std::env::split_paths(path).filter(|directory| !is_ours(directory));
    std::env::join_paths(rest).unwrap_or_default()
}

/// The environment that Swift gets: none of a run's own variables, for SwiftPM
/// reads every manifest again where one is not as it was.
pub(crate) fn environment_of(
    inherited: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    inherited
        .filter(|(name, _)| {
            let name = name.to_string_lossy();
            !name.starts_with("SUPERCOV_SWIFT_") && name != crate::rust_runtime::RUN_ID_ENV
        })
        .map(|(name, value)| match name == "PATH" {
            true => (name, path_without(&value)),
            false => (name, value),
        })
        .collect()
}

/// A Swift, and what Supercov's part needs to know of it.
#[derive(Debug, Clone)]
pub(crate) struct Toolchain {
    pub(crate) environment: Vec<(OsString, OsString)>,
    /// What tells it from another: its version, and where it is.
    pub(crate) identity: String,
    pub(crate) version: (u32, u32),
    /// Where the compiler finds the modules of Swift itself.
    pub(crate) modules: Vec<PathBuf>,
    pub(crate) host: PathBuf,
}

/// What a compiler said of itself, and what that holds for.
#[derive(serde::Deserialize, serde::Serialize)]
struct Told {
    key: String,
    info: Value,
}

/// The compiler that `file` is, where it is one: with Swift's own libraries
/// beside it. One that picks another, as `swiftly` does, has none.
fn compiler_at(file: &Path) -> Option<PathBuf> {
    let file = std::fs::canonicalize(file).ok()?;
    let toolchain = file.parent().and_then(Path::parent);
    toolchain
        .is_some_and(|toolchain| toolchain.join("lib/swift").is_dir())
        .then_some(file)
}

/// The compiler that is started as `file`. On a Mac `/usr/bin/swiftc` starts
/// that of the Xcode which was chosen, unless a variable names another.
#[cfg(target_os = "macos")]
fn compiler_behind(file: &Path, environment: &[(OsString, OsString)]) -> Option<PathBuf> {
    if file != Path::new("/usr/bin/swiftc") {
        return compiler_at(file);
    }
    let choosing = ["DEVELOPER_DIR", "SDKROOT", "TOOLCHAINS"];
    let mut names = environment.iter().map(|(name, _)| name);
    if names.any(|name| choosing.iter().any(|choosing| name == choosing)) {
        return None;
    }
    let chosen = std::fs::read_link("/var/db/xcode_select_link");
    let chosen = chosen.unwrap_or_else(|_| "/Applications/Xcode.app/Contents/Developer".into());
    compiler_at(&chosen.join("Toolchains/XcodeDefault.xctoolchain/usr/bin/swiftc"))
        .or_else(|| compiler_at(&chosen.join("usr/bin/swiftc")))
}

#[cfg(not(target_os = "macos"))]
fn compiler_behind(file: &Path, _: &[(OsString, OsString)]) -> Option<PathBuf> {
    compiler_at(file)
}

/// What the compiler's answer about itself is of, where that can be said: its
/// programs, by when they were written, and every variable.
fn told_for(environment: &[(OsString, OsString)]) -> Option<String> {
    let compiler = compiler_behind(&found(environment, "swiftc"), environment)?;
    let mut key = Sha256::new();
    for name in ["swift-driver", "swift-frontend", "swiftc"] {
        key.update(as_it_is(&compiler.with_file_name(name)));
    }
    let mut environment = environment.to_vec();
    environment.sort();
    key.update(format!("{compiler:?} {environment:?}"));
    Some(short(key))
}

/// What the compiler says of itself. Starting it takes as long as all else
/// that comes before an unchanged package's tests, so its answer is kept in
/// `home`.
fn told(environment: &[(OsString, OsString)], home: &Path) -> Result<Value, String> {
    let kept = home.join("toolchain.json");
    let key = told_for(environment);
    // fault-site: swift-tools.told
    let known = fs::read(&kept).unwrap_or_default();
    let known = serde_json::from_slice::<Told>(&known).ok();
    let known = known.filter(|known| key.as_ref() == Some(&known.key));
    if let Some(known) = known {
        return Ok(known.info);
    }
    let output = run(environment, "swiftc", &["-print-target-info"], None)?;
    let info = serde_json::from_slice::<Value>(&output.stdout)
        .map_err(|error| format!("swiftc -print-target-info: {error}"))?;
    let told = key.map(|key| Told {
        key,
        info: info.clone(),
    });
    if let Some(told) = told {
        let told = serde_json::to_vec(&told).expect("plain data serializes");
        // The next run asks again.
        // fault-site: swift-tools.keep
        let _ = fs::write(&kept, told);
    }
    Ok(info)
}

impl Toolchain {
    /// The Swift on the path of `environment`. What it says of itself is kept
    /// in `home`.
    pub(crate) fn of(environment: Vec<(OsString, OsString)>, home: &Path) -> Result<Self, String> {
        let info = told(&environment, home)?;
        let said = info["compilerVersion"].as_str().unwrap_or_default();
        let resources = info["paths"]["runtimeResourcePath"]
            .as_str()
            .unwrap_or_default();
        let modules = ["runtimeLibraryImportPaths", "runtimeLibraryPaths"]
            .iter()
            .filter_map(|paths| info["paths"][*paths].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .map(PathBuf::from);
        Ok(Self {
            identity: format!("{said} {resources}"),
            version: version_in(said),
            modules: modules.collect(),
            host: Path::new(resources).join("host"),
            environment,
        })
    }

    /// Runs one of its programs: what it wrote, where it ended well.
    pub(crate) fn run(
        &self,
        program: &str,
        arguments: &[&str],
        directory: Option<&Path>,
    ) -> Result<Output, String> {
        run(&self.environment, program, arguments, directory)
    }

    /// The interfaces of the toolchain's parser, made [`lighter`]. The first
    /// program on a machine that is built with that parser has the compiler
    /// read all of them, 1 MB and more, which takes longer than the rewriter
    /// itself. The compiler keeps what it read for the user, by where the
    /// interface is: so these are the user's as well, and not the project's.
    fn interfaces(&self) -> Option<PathBuf> {
        let mut digest = Sha256::new();
        digest.update(&self.identity);
        digest.update(LIGHTER);
        let place = cache_of(&self.environment)?.join(format!("supercov/swift/{}", short(digest)));
        let made = made_whole(&place, |making| {
            let mut interfaces = interfaces_in(&self.host).into_iter();
            let made = interfaces.try_for_each(|(module, name)| {
                let to = making.join(&module);
                fs::read_to_string(self.host.join(&module).join(&name)).and_then(|text| {
                    fs::create_dir_all(&to).and_then(|()| fs::write(to.join(&name), lighter(&text)))
                })
            });
            made.map_err(|error| failed(&self.host, error))
        });
        made.ok().map(|()| place)
    }

    pub(crate) fn rewriter_directory(&self, home: &Path) -> PathBuf {
        let mut digest = Sha256::new();
        digest.update(&self.identity);
        home.join(format!("for-{}", short(digest)))
    }

    /// The rewriter, built the first time with this toolchain.
    pub(crate) fn rewriter(&self, home: &Path) -> Result<PathBuf, String> {
        let place = self.rewriter_directory(home);
        made_whole(&place, |making| {
            let sources = SOURCES
                .iter()
                .filter(|(path, _)| path.starts_with("rewriter/"))
                .map(|(path, _)| home.join(path).display().to_string())
                .collect::<Vec<_>>();
            let host = self.host.display().to_string();
            let program = making.join("rewriter").display().to_string();
            let build = |lighter: Option<&str>| {
                let mut arguments = Vec::new();
                arguments.extend(lighter.into_iter().flat_map(|lighter| ["-I", lighter]));
                // Optimized it takes six times as long to compile, which it
                // never makes up for: what parses for it is the toolchain's.
                arguments.extend([
                    "-Onone",
                    "-wmo",
                    "-num-threads",
                    "2",
                    "-suppress-warnings",
                    "-module-name",
                    "SupercovRewriter",
                    "-I",
                    &host,
                    "-L",
                    &host,
                    "-Xlinker",
                    "-rpath",
                    "-Xlinker",
                    &host,
                    "-o",
                    &program,
                ]);
                arguments.extend(sources.iter().map(String::as_str));
                let mut command = command(&self.environment, "swiftc", &arguments, Some(making));
                // fault-site: swift-tools.rewriter
                let output = command.launch_output();
                let refused = output.as_ref().is_ok_and(|output| !output.status.success());
                (refused, ended("swiftc", &arguments, output).map(drop))
            };
            let lighter = self.interfaces();
            let lighter = lighter.map(|place| place.display().to_string());
            let (refused, built) = build(lighter.as_deref());
            // A Swift that refuses them gets its own.
            if refused && lighter.is_some() {
                return build(None).1;
            }
            built
        })
        .map_err(|why| {
            format!(
                "Supercov's part cannot be built with this Swift ({}): {why}",
                self.identity
            )
        })?;
        Ok(place.join("rewriter"))
    }
}

/// Another number for each way [`lighter`] makes them.
const LIGHTER: &str = "2";

#[cfg(target_os = "macos")]
const OWN_CACHE: &str = "Library/Caches";
#[cfg(not(target_os = "macos"))]
const OWN_CACHE: &str = ".cache";

/// Where programs keep what they can make again for the user.
fn cache_of(environment: &[(OsString, OsString)]) -> Option<PathBuf> {
    let of = |name: &str| {
        let mut variables = environment.iter().rev();
        let found = variables.find(|(variable, value)| variable == name && !value.is_empty());
        found.map(|(_, value)| PathBuf::from(value))
    };
    let cache = of("XDG_CACHE_HOME").or_else(|| of("HOME").map(|home| home.join(OWN_CACHE)));
    cache.filter(|cache| cache.is_absolute())
}

/// The interfaces of the modules in `host` that are for everyone, by the
/// directory each is in.
fn interfaces_in(host: &Path) -> Vec<(OsString, OsString)> {
    let names = |directory: &Path| {
        let entries = fs::read_dir(directory).into_iter().flatten().flatten();
        entries.map(|entry| entry.file_name()).collect::<Vec<_>>()
    };
    let modules = names(host).into_iter();
    let modules =
        modules.filter(|module| Path::new(module).extension() == Some(OsStr::new("swiftmodule")));
    let interfaces = modules.flat_map(|module| {
        let files = names(&host.join(&module)).into_iter();
        files.map(move |name| (module.clone(), name))
    });
    let interfaces = interfaces.filter(|(_, name)| {
        let name = name.to_string_lossy();
        name.ends_with(".swiftinterface") && !name.ends_with(".private.swiftinterface")
    });
    interfaces.collect()
}

/// The rewriter reads syntax trees. It never constructs nodes from their
/// individual tokens. Omit those generated initializers and their default
/// arguments only when they follow the cast from a syntax node. This leaves
/// annotated overloads, and anything with an unfamiliar layout, intact.
/// Ask the compiler to check the interface lazily and without optimization.
fn lighter(interface: &str) -> String {
    let mut after_cast = false;
    let lines = interface.split_inclusive('\n').filter(|line| {
        let unused = after_cast && line.starts_with("  public init(leadingTrivia:");
        after_cast = line.starts_with("  public init?(_ node: __shared some SyntaxProtocol)");
        !unused
    });
    let lines = lines.map(|line| match line.starts_with("// swift-module-flags:") {
        true => Cow::Owned(line.replace(" -O ", " -Onone -experimental-lazy-typecheck ")),
        false => Cow::Borrowed(line),
    });
    lines.collect()
}

/// The first two numbers of `Apple Swift version 6.4.4 (…)`.
fn version_in(said: &str) -> (u32, u32) {
    let version = said.split("version ").nth(1).unwrap_or_default();
    let mut numbers = version
        .split(|letter: char| !letter.is_ascii_digit())
        .map(|number| number.parse().unwrap_or_default());
    (
        numbers.next().unwrap_or_default(),
        numbers.next().unwrap_or_default(),
    )
}

fn command(
    environment: &[(OsString, OsString)],
    program: &str,
    arguments: &[&str],
    directory: Option<&Path>,
) -> Command {
    let mut command = Command::new(found(environment, program));
    command
        .args(arguments)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    command
}

pub(crate) fn run(
    environment: &[(OsString, OsString)],
    program: &str,
    arguments: &[&str],
    directory: Option<&Path>,
) -> Result<Output, String> {
    let mut command = command(environment, program, arguments, directory);
    // fault-site: swift-tools.run
    ended(program, arguments, command.launch_output())
}

/// What a program wrote, where it ended well.
fn ended(
    program: &str,
    arguments: &[&str],
    output: std::io::Result<Output>,
) -> Result<Output, String> {
    let output = output.map_err(|error| format!("{program}: {error}"))?;
    if output.status.success() {
        return Ok(output);
    }
    let said = [output.stdout, output.stderr].concat();
    Err(format!(
        "{program} {}: {}",
        arguments.first().unwrap_or(&""),
        last_lines(&said)
    ))
}

/// The program of this name on the environment's path.
pub(crate) fn found(environment: &[(OsString, OsString)], program: &str) -> PathBuf {
    let path = environment.iter().find(|(name, _)| name == "PATH");
    path.and_then(|(_, path)| which::which_in(program, Some(path), ".").ok())
        .unwrap_or_else(|| program.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_its_first_two_numbers() {
        for (said, version) in [
            ("Apple Swift version 6.4.4 (swiftlang-6.4)", (6, 4)),
            ("Swift version 6.2 (swift-6.2-RELEASE)", (6, 2)),
            ("Swift version 7-dev", (7, 0)),
            ("something else", (0, 0)),
        ] {
            assert_eq!(version_in(said), version, "{said}");
        }
    }

    #[test]
    fn a_toolchain_s_environment_has_nothing_of_the_run_in_it() {
        let ours = "/project/.supercov/cache/swift/0123/bin";
        let path = std::env::join_paths([ours, "/usr/bin", "/project/bin"]).unwrap();
        let given = [
            ("PATH", path),
            ("SUPERCOV_SWIFT_COPY", "/copy".into()),
            (crate::rust_runtime::RUN_ID_ENV, "run".into()),
            ("HOME", "/home".into()),
        ];
        let given = given.map(|(name, value)| (OsString::from(name), value));
        let left = std::env::join_paths(["/usr/bin", "/project/bin"]).unwrap();
        assert_eq!(
            environment_of(given.into_iter()),
            [
                (OsString::from("PATH"), left),
                ("HOME".into(), "/home".into())
            ]
        );
    }

    #[test]
    fn a_program_that_is_not_on_the_path_is_named_as_it_is() {
        assert_eq!(found(&[], "swift"), Path::new("swift"));
        let path = [("PATH".into(), "/nowhere".into())];
        assert_eq!(found(&path, "swift"), Path::new("swift"));
    }

    #[test]
    fn an_interface_is_made_lighter() {
        let interface = "// a -O b\n// swift-module-flags: -target x -O -module-name A\npublic struct Call {\n}\n";
        assert_eq!(
            lighter(interface),
            "// a -O b\n// swift-module-flags: -target x -Onone -experimental-lazy-typecheck -module-name A\npublic struct Call {\n}\n"
        );
    }

    #[test]
    fn only_a_node_constructor_immediately_after_a_cast_is_omitted() {
        let cast = "  public init?(_ node: __shared some SyntaxProtocol)\n";
        let constructor = "  public init(leadingTrivia: Trivia? = nil, token: TokenSyntax)\n";
        let annotation = "  @available(*, deprecated)\n";
        let annotated = format!("{cast}{annotation}{constructor}");
        let interface = format!("{constructor}{cast}{constructor}{annotated}");
        assert_eq!(
            lighter(&interface),
            format!("{constructor}{cast}{annotated}")
        );
    }

    #[test]
    fn what_can_be_made_again_is_in_the_user_s_cache() {
        let home = std::env::temp_dir();
        let of = |given: &[(&str, &Path)]| {
            let given = given.iter();
            let given = given.map(|(name, value)| (OsString::from(name), OsString::from(value)));
            cache_of(&given.collect::<Vec<_>>())
        };
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[("HOME", Path::new("here"))]), None);
        let there = home.join("there");
        assert_eq!(
            of(&[("HOME", &home), ("XDG_CACHE_HOME", &there)]),
            Some(there)
        );
        let own = of(&[("XDG_CACHE_HOME", Path::new("")), ("HOME", &home)]).unwrap();
        assert!(own.starts_with(&home) && own != home);
    }

    /// The rewriter is built with the lighter interfaces, and with the
    /// toolchain's own where the compiler refuses those.
    #[cfg(unix)]
    #[test]
    fn a_compiler_may_refuse_the_lighter_interfaces() {
        use std::os::unix::fs::PermissionsExt as _;
        let name = format!("supercov-swift-lighter-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let module = root.join("host/SwiftSyntax.swiftmodule");
        fs::create_dir_all(&module).unwrap();
        fs::create_dir_all(root.join("host/compiler")).unwrap();
        for name in ["x.swiftinterface", "x.private.swiftinterface", "x.swiftdoc"] {
            fs::write(module.join(name), "public struct A {\n}\n").unwrap();
        }
        let compiler = root.join("swiftc");
        fs::write(&compiler, "#!/bin/sh\necho \"$1 $2\" >> \"$HERE/asked\"\n[ ! -e \"$HERE/fails\" ] || exit 1\n[ \"$1\" != -I ] || [ ! -e \"$HERE/refuses\" ] || exit 1\nwhile [ \"$1\" != -o ]; do shift; done\necho > \"$2\"\n").unwrap();
        fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
        let variables = [
            ("PATH", root.clone()),
            ("HERE", root.clone()),
            ("XDG_CACHE_HOME", root.join("cache")),
        ];
        let toolchain = Toolchain {
            environment: variables
                .map(|(name, value)| (name.into(), value.into()))
                .into(),
            identity: "6".into(),
            version: (6, 4),
            modules: Vec::new(),
            host: root.join("host"),
        };
        let asked = || {
            let asked = fs::read_to_string(root.join("asked")).unwrap();
            fs::remove_file(root.join("asked")).unwrap();
            asked.lines().map(str::to_owned).collect::<Vec<_>>()
        };
        toolchain.rewriter(&root.join("one")).unwrap();
        let place = toolchain.interfaces().unwrap();
        assert_eq!(asked(), [format!("-I {}", place.display())]);
        let made = interfaces_in(&place);
        assert_eq!(
            made,
            [("SwiftSyntax.swiftmodule".into(), "x.swiftinterface".into())]
        );
        fs::write(root.join("refuses"), "").unwrap();
        toolchain.rewriter(&root.join("two")).unwrap();
        assert_eq!(
            asked(),
            [format!("-I {}", place.display()), "-Onone -wmo".into()]
        );
        // One that cannot be read leaves the compiler its own, and one that
        // was given its own is not asked again.
        fs::create_dir(module.join("y.swiftinterface")).unwrap();
        fs::write(root.join("fails"), "").unwrap();
        let another = Toolchain {
            identity: "7".into(),
            ..toolchain
        };
        assert_eq!(another.interfaces(), None);
        another.rewriter(&root.join("three")).unwrap_err();
        assert_eq!(asked(), ["-Onone -wmo"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_compiler_that_does_not_say_what_it_is_is_an_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let name = format!("supercov-swift-compiler-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir_all(&root).unwrap();
        let compiler = root.join("swiftc");
        fs::write(&compiler, "#!/bin/sh\necho hello\n").unwrap();
        fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = vec![("PATH".into(), root.clone().into())];
        let why = Toolchain::of(path, &root).unwrap_err();
        assert!(why.starts_with("swiftc -print-target-info: "), "{why}");
        fs::remove_dir_all(&root).unwrap();
    }

    /// A compiler is asked what it is once, until it or a variable is another.
    #[cfg(unix)]
    #[test]
    fn a_compiler_is_asked_what_it_is_once() {
        use std::os::unix::fs::PermissionsExt as _;
        let name = format!("supercov-swift-asked-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let compiler = root.join("usr/bin/swiftc");
        let is = |version: &str| {
            let text = format!(
                "#!/bin/sh\necho >> \"$HERE/asked\"\necho '{{\"compilerVersion\": \"Swift version {version}\"}}'\n"
            );
            fs::create_dir_all(compiler.parent().unwrap()).unwrap();
            fs::write(&compiler, text).unwrap();
            fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        is("6.4");
        let asks = |more: &str| {
            let given = [
                ("PATH", OsString::from(compiler.parent().unwrap())),
                ("HERE", root.clone().into()),
                ("MORE", more.into()),
            ];
            let given = given.map(|(name, value)| (name.into(), value)).into();
            let version = Toolchain::of(given, &root).unwrap().version;
            let asked = fs::remove_file(root.join("asked")).is_ok();
            (version, asked)
        };
        // Without Swift's libraries beside it, it may be one that picks one.
        assert_eq!(asks(""), ((6, 4), true));
        assert_eq!(asks(""), ((6, 4), true));
        fs::create_dir_all(root.join("usr/lib/swift")).unwrap();
        assert_eq!(asks(""), ((6, 4), true));
        assert_eq!(asks(""), ((6, 4), false));
        assert_eq!(asks("1"), ((6, 4), true));
        assert_eq!(asks("1"), ((6, 4), false));
        is("6.10");
        assert_eq!(asks("1"), ((6, 10), true));
        assert_eq!(asks("1"), ((6, 10), false));
        // An answer that cannot be kept is asked for again.
        fs::remove_file(root.join("toolchain.json")).unwrap();
        fs::create_dir(root.join("toolchain.json")).unwrap();
        assert_eq!(asks("1"), ((6, 10), true));
        assert_eq!(asks("1"), ((6, 10), true));
        assert_eq!(compiler_at(&root.join("nothing")), None);
        fs::remove_dir_all(&root).unwrap();
    }
}
