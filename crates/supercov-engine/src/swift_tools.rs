//! Supercov's own part of a Swift build, and how a build gets to it.
//!
//! Swift is rewritten by a program in Swift, for only the compiler's own
//! parser knows every Swift there is: it is built on the user's machine the
//! first time, against the SwiftSyntax that the toolchain itself has. The
//! command is run as it is, with a `swift` before the toolchain's on the
//! path: this program, which readies the package that is about to be built or
//! tested and then has Swift do what it was asked (`crate::swift_build`).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::csharp_tools::{failed, last_lines, made_whole, short};
use crate::fault_fs as fs;
use crate::fault_process::Launch as _;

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

impl Toolchain {
    pub(crate) fn of(environment: Vec<(OsString, OsString)>) -> Result<Self, String> {
        let output = run(&environment, "swiftc", &["-print-target-info"], None)?;
        let info = serde_json::from_slice::<Value>(&output.stdout)
            .map_err(|error| format!("swiftc -print-target-info: {error}"))?;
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

    /// The rewriter, built the first time with this toolchain.
    pub(crate) fn rewriter(&self, home: &Path) -> Result<PathBuf, String> {
        let mut digest = Sha256::new();
        digest.update(&self.identity);
        let place = home.join(format!("for-{}", short(digest)));
        made_whole(&place, |making| {
            let sources = SOURCES
                .iter()
                .filter(|(path, _)| path.starts_with("rewriter/"))
                .map(|(path, _)| home.join(path).display().to_string());
            let host = self.host.display().to_string();
            let program = making.join("rewriter").display().to_string();
            // Optimized it takes six times as long to compile, which it never
            // makes up for: what parses for it is the toolchain's own.
            let mut arguments = [
                "-Onone",
                "-wmo",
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
            ]
            .map(str::to_owned)
            .to_vec();
            arguments.extend(sources);
            let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
            let mut command = command(&self.environment, "swiftc", &arguments, Some(making));
            // fault-site: swift-tools.rewriter
            ended("swiftc", &arguments, command.launch_output()).map(drop)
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
        let why = Toolchain::of(vec![("PATH".into(), root.clone().into())]).unwrap_err();
        assert!(why.starts_with("swiftc -print-target-info: "), "{why}");
        fs::remove_dir_all(&root).unwrap();
    }
}
