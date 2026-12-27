//! The compiler `dart test` and `flutter test` use, kept running, so that
//! after an edit only what it touches is compiled again; and where the SDK a
//! project was resolved with keeps it.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::Value;

use crate::fault_fs as fs;
use crate::fault_process::Launch;

/// Where the tools of the SDK in use are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sdk {
    /// The Dart SDK's directory.
    pub dart: PathBuf,
    /// Flutter's, if this Dart is of one.
    pub flutter: Option<PathBuf>,
}

/// Where Flutter keeps the Dart it brings.
const DART_OF_FLUTTER: &str = "bin/cache/dart-sdk";

/// What Flutter calls the directories of the engines that run tests, the one
/// for this machine first.
fn engines(system: &str, machine: &str) -> [String; 2] {
    let system = match system {
        "macos" => "darwin",
        other => other,
    };
    let machine = if machine == "aarch64" { "arm64" } else { "x64" };
    [format!("{system}-{machine}"), format!("{system}-x64")]
}

/// The path a `file:` URI of a package configuration names.
pub(crate) fn path_of(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let digits = after.get(..2).filter(|_| *first == b'%');
        let digits = digits.and_then(|digits| std::str::from_utf8(digits).ok());
        match digits.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // `/C:/flutter`, where a path begins with a drive.
    let drive = path.as_bytes().get(2) == Some(&b':');
    Some(PathBuf::from(if drive { &path[1..] } else { &path }))
}

impl Sdk {
    fn of_flutter(flutter: &Path) -> Option<Self> {
        let dart = flutter.join(DART_OF_FLUTTER);
        dart.is_dir().then(|| Self {
            dart,
            flutter: Some(flutter.to_path_buf()),
        })
    }

    /// The SDK that resolved the packages in `packages`, a package
    /// configuration, or else the one on `path`.
    pub fn find(packages: &Value, path: Option<&OsStr>) -> Result<Self, String> {
        let said = packages["flutterRoot"].as_str().and_then(path_of);
        let flutter = said.or_else(|| {
            let packages = packages["packages"].as_array()?;
            let flutter = packages
                .iter()
                .find(|package| package["name"] == "flutter")?;
            let at = path_of(flutter["rootUri"].as_str()?)?;
            Some(at.parent()?.parent()?.to_path_buf())
        });
        if let Some(sdk) = flutter.and_then(|flutter| Self::of_flutter(&flutter)) {
            return Ok(sdk);
        }
        let directories = std::env::split_paths(path.unwrap_or_default());
        let found = directories.flat_map(|directory| {
            ["dart", "dart.exe", "dart.bat"].map(|name| directory.join(name))
        });
        for file in found.filter(|file| file.is_file()) {
            // Homebrew and others put links on the path. Dart 3.0 cannot
            // read a path that starts with Windows's `\\?\`.
            let Ok(file) = crate::workspace::canonicalize_simplified(&file) else {
                continue;
            };
            let Some(root) = file.parent().and_then(Path::parent) else {
                continue;
            };
            if let Some(sdk) = Self::of_flutter(root) {
                return Ok(sdk);
            }
            if root.join("lib/_internal").is_dir() {
                return Ok(Self {
                    dart: root.to_path_buf(),
                    flutter: None,
                });
            }
        }
        Err("no Dart SDK was found: neither the project's packages nor the PATH name one".into())
    }

    fn program(&self, name: &str) -> PathBuf {
        let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        self.dart.join("bin").join(name)
    }

    /// The directory of the engine that runs Flutter's tests.
    fn engine(&self) -> Option<PathBuf> {
        let kept = self.flutter.as_ref()?.join("bin/cache/artifacts/engine");
        let named = engines(std::env::consts::OS, std::env::consts::ARCH);
        let mut engines = named.into_iter().map(|name| kept.join(name));
        engines.find(|engine| engine.is_dir())
    }

    /// The compiler and the program that runs it: the Dart SDK's, also for
    /// Flutter, whose engines hold others that need not run here.
    fn compiler(&self) -> Option<(PathBuf, PathBuf)> {
        let snapshots = self.dart.join("bin/snapshots");
        [
            ("frontend_server_aot.dart.snapshot", "dartaotruntime"),
            ("frontend_server.dart.snapshot", "dart"),
        ]
        .into_iter()
        .map(|(snapshot, program)| (self.program(program), snapshots.join(snapshot)))
        .find(|(program, snapshot)| program.is_file() && snapshot.is_file())
    }

    /// The command that keeps the compiler running, for a program of Flutter's
    /// or of Dart's, that writes what it compiles to `output`.
    fn compile(&self, flutter: bool, packages: &Path, output: &Path) -> Result<Command, String> {
        let (program, snapshot) = self.compiler().ok_or_else(|| {
            format!(
                "the Dart SDK at {} has no compiler in it",
                self.dart.display()
            )
        })?;
        let mut command = Command::new(program);
        // The name of what tells where a widget was made, which decides whether
        // two `const` ones are the same.
        let place = flutter.then(|| {
            // fault-site: dart-compiler.compile
            let server = fs::read(&snapshot).unwrap_or_default();
            let named = memchr::memmem::find(&server, b"track-creation-locations").is_some();
            if named {
                "--track-creation-locations"
            } else {
                "--track-widget-creation"
            }
        });
        if snapshot.ends_with("frontend_server.dart.snapshot") {
            command.arg("--disable-dart-dev");
        }
        command.arg(&snapshot).arg("--sdk-root");
        match (&self.flutter, place) {
            (Some(root), Some(place)) => {
                let patched = "bin/cache/artifacts/engine/common/flutter_patched_sdk";
                command.arg(directory(&root.join(patched))).args([
                    "--target=flutter",
                    "-Ddart.vm.profile=false",
                    "-Ddart.vm.product=false",
                    "--enable-asserts",
                    place,
                ]);
            }
            _ => {
                command.arg(directory(&self.dart)).args([
                    "--target=vm",
                    "--platform=lib/_internal/vm_platform_strong.dill",
                ]);
            }
        }
        command
            .args(["--incremental", "--no-print-incremental-dependencies"])
            .arg(option("--packages=", packages))
            .arg("--output-dill")
            .arg(output)
            .arg("--verbosity=error");
        Ok(command)
    }

    /// The command that runs the compiled `program`.
    pub fn run(&self, flutter: bool, packages: &Path, program: &Path) -> Result<Command, String> {
        if !flutter {
            let mut command = Command::new(self.program("dart"));
            command
                .arg("--enable-asserts")
                .arg(option("--packages=", packages))
                .arg(program);
            return Ok(command);
        }
        let engine = self.engine().ok_or_else(|| {
            format!(
                "the Flutter of {} has no engine for tests",
                self.dart.display()
            )
        })?;
        let tester = format!("flutter_tester{}", std::env::consts::EXE_SUFFIX);
        let mut command = Command::new(engine.join(tester));
        command
            .arg("--disable-vm-service")
            .arg(option("--icu-data-file-path=", &engine.join("icudtl.dat")))
            .args([
                "--enable-checked-mode",
                "--verify-entry-points",
                "--enable-software-rendering",
                "--skia-deterministic-rendering",
                "--non-interactive",
                "--use-test-fonts",
                "--disable-asset-fonts",
            ])
            .arg(option("--packages=", packages))
            .env("FLUTTER_TEST", "true");
        Ok(command)
    }

    /// Where the fonts of Flutter's tests are.
    pub fn fonts(&self) -> Option<PathBuf> {
        Some(self.flutter.as_ref()?.join("bin/cache/artifacts"))
    }
}

/// `path` as the compiler takes a directory: with a separator at its end.
fn directory(path: &Path) -> OsString {
    let mut text = path.as_os_str().to_owned();
    text.push("/");
    text
}

/// An option with a path in it.
pub(crate) fn option(name: &str, path: &Path) -> OsString {
    let mut text = OsString::from(name);
    text.push(path);
    text
}

/// What the compiler says is wrong, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    /// The file as the compiler names it: by a path from where it runs, or by a
    /// URI.
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl Problem {
    /// Reads `lib/a.dart:3:7: Error: …`.
    fn read(line: &str) -> Option<Self> {
        let (place, message) = line.split_once(": Error: ")?;
        let mut parts = place.rsplitn(3, ':');
        let column = parts.next()?.parse().ok()?;
        let line = parts.next()?.parse().ok()?;
        Some(Self {
            file: parts.next()?.to_owned(),
            line,
            column,
            message: message.to_owned(),
        })
    }
}

/// What one compile came to: where the program is, and what is wrong with it.
pub(crate) struct Compiled {
    pub program: PathBuf,
    pub problems: Vec<Problem>,
}

/// A compiler that runs until this is dropped.
pub(crate) struct Compiler {
    child: Child,
    _registered: crate::child_signal_guard::RegisteredChild,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// Where it says what is wrong with itself.
    log: PathBuf,
    times: usize,
}

impl Drop for Compiler {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Compiler {
    /// Starts it in `directory`. What it says besides goes to `log`.
    pub fn start(
        sdk: &Sdk,
        flutter: bool,
        packages: &Path,
        output: &Path,
        directory: &Path,
        log: PathBuf,
    ) -> Result<Self, String> {
        let mut command = sdk.compile(flutter, packages, output)?;
        // fault-site: dart-compiler.create-log
        let said = fs::open_with(std::fs::OpenOptions::new().create(true).append(true), &log)
            .map_err(|error| format!("{}: {error}", log.display()))?;
        command
            .current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(said);
        // fault-site: dart-compiler.start
        let started = command.launch();
        let mut child = started.map_err(|error| format!("the Dart compiler: {error}"))?;
        Ok(Self {
            _registered: crate::child_signal_guard::register(&child),
            input: child.stdin.take().expect("piped"),
            output: BufReader::new(child.stdout.take().expect("piped")),
            child,
            log,
            times: 0,
        })
    }

    /// Compiles the whole program that starts at the URI `entry`. After the
    /// first time, only what the URIs in `changed` touch is compiled again.
    pub fn compile(&mut self, entry: &str, changed: &[String]) -> Result<Compiled, String> {
        self.times += 1;
        let mut asked = if self.times == 1 {
            format!("compile {entry}\n")
        } else {
            let key = format!("next{}", self.times);
            let changed = changed.iter().map(|uri| format!("{uri}\n"));
            let changed = changed.collect::<String>();
            format!("recompile {entry} {key}\n{changed}{key}\n")
        };
        let answered = self.ask(&asked);
        // Taken as it is and started over, so the next one is whole again.
        asked = "accept\nreset\n".into();
        let compiled = answered?;
        let _ = self.input.write_all(asked.as_bytes());
        Ok(compiled)
    }

    fn ask(&mut self, asked: &str) -> Result<Compiled, String> {
        let log = &self.log;
        let ended = || {
            let said = crate::dart_project::text_of(log);
            let said = said.lines().take(20).collect::<Vec<_>>().join("\n");
            format!("the Dart compiler ended before it answered: {said}")
        };
        let written = self.input.write_all(asked.as_bytes());
        written
            .and_then(|()| self.input.flush())
            .map_err(|_| ended())?;
        let mut key = None::<String>;
        let mut said = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            if self.output.read_line(&mut line).unwrap_or(0) == 0 {
                return Err(ended());
            }
            let line = line.trim_end();
            let Some(end) = &key else {
                key = line.strip_prefix("result ").map(str::to_owned);
                continue;
            };
            if line == end {
                // The end of what it says.
                continue;
            }
            let Some(result) = line.strip_prefix(&format!("{end} ")) else {
                said.push(line.to_owned());
                continue;
            };
            let (program, errors) = result.rsplit_once(' ').unwrap_or((result, "1"));
            let problems = said.iter().filter_map(|line| Problem::read(line));
            let problems = problems.collect::<Vec<_>>();
            if errors != "0" && problems.is_empty() {
                said.truncate(20);
                return Err(format!("the Dart compiler failed: {}", said.join("\n")));
            }
            return Ok(Compiled {
                program: PathBuf::from(program),
                problems,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;
    use serde_json::json;

    fn directory(files: &[&str]) -> TestDirectory {
        let root = tempfile::tempdir().unwrap().keep();
        let root = crate::workspace::canonicalize_simplified(&root).unwrap();
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        TestDirectory::adopt(root)
    }

    #[test]
    fn the_sdk_is_the_one_that_resolved_the_packages_or_the_one_on_the_path() {
        let root = directory(&[
            "flutter/bin/dart",
            "flutter/bin/cache/dart-sdk/bin/dart",
            "dart/bin/dart",
            "dart/lib/_internal/a",
            "other/dart",
        ]);
        let of_flutter = Sdk {
            dart: root.join("flutter").join(DART_OF_FLUTTER),
            flutter: Some(root.join("flutter")),
        };
        let uri = |path: &str| crate::workspace::file_url(&root.join(path));
        let package = json!([{"name": "flutter", "rootUri": uri("flutter/packages/flutter")}]);
        for packages in [
            json!({"flutterRoot": uri("flutter")}),
            json!({"packages": package}),
        ] {
            assert_eq!(Sdk::find(&packages, None), Ok(of_flutter.clone()));
        }
        // One that is gone says nothing.
        let packages = json!({"flutterRoot": uri("gone")});
        let on = |names: &[&str]| {
            let paths = names.iter().map(|name| root.join(name));
            Sdk::find(&packages, Some(&std::env::join_paths(paths).unwrap()))
        };
        assert_eq!(on(&["none", "other", "flutter/bin"]), Ok(of_flutter));
        let own = Sdk {
            dart: root.join("dart"),
            flutter: None,
        };
        assert_eq!(on(&["dart/bin", "flutter/bin"]), Ok(own));
        assert!(on(&["other"]).unwrap_err().starts_with("no Dart SDK"));
    }

    #[test]
    fn a_file_uri_names_a_path() {
        for (uri, path) in [
            ("file:///a/b%20c/", Some("/a/b c/")),
            ("file:///C:/a", Some("C:/a")),
            ("file:///a%", Some("/a%")),
            ("../a", None),
        ] {
            assert_eq!(path_of(uri), path.map(PathBuf::from), "{uri}");
        }
    }

    #[test]
    fn each_machine_has_an_engine() {
        assert_eq!(engines("macos", "aarch64"), ["darwin-arm64", "darwin-x64"]);
        assert_eq!(engines("linux", "x86_64"), ["linux-x64", "linux-x64"]);
    }

    #[test]
    fn a_line_of_the_compiler_names_a_place() {
        assert_eq!(
            Problem::read("C:/a/b.dart:3:7: Error: A: b"),
            Some(Problem {
                file: "C:/a/b.dart".into(),
                line: 3,
                column: 7,
                message: "A: b".into(),
            })
        );
        for line in ["  a = b;", "a.dart: Error: none", "a.dart:x:7: Error: b"] {
            assert_eq!(Problem::read(line), None);
        }
    }
}
