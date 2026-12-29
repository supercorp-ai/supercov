//! Swift project discovery: what Supercov measures, and what it leaves out.
//!
//! Which files a package compiles its manifest says, and only Swift can read
//! that (`crate::swift_build`). Before a build, a file is what the directories
//! it is in say, as SwiftPM has them. That is enough to say what a run was of,
//! and what was there and is not in it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::fault_fs as fs;
use crate::integrity::ExplicitIntegrityInputs;

pub(crate) const MANIFEST: &str = "Package.swift";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwiftFiles {
    /// Relative, `/`-separated paths of the files measured, where the command
    /// builds the packages they are of.
    pub sources: Vec<String>,
    pub tests: Vec<String>,
    pub dependency_files: Vec<PathBuf>,
    pub configuration_files: Vec<PathBuf>,
    pub excluded: Vec<(String, &'static str)>,
    /// The directories builds write to: they are the copy's own there.
    pub outputs: BTreeSet<String>,
}

/// Whether SwiftPM builds into `directory`.
pub(crate) fn is_output(directory: &Path) -> bool {
    directory.join("workspace-state.json").is_file()
        || directory.file_name() == Some(".build".as_ref())
        // Where an `xcodebuild -derivedDataPath` has it.
        || directory.join("Build/Products").is_dir()
            && directory.join("Logs").is_dir()
}

pub(crate) fn is_manifest(name: &str) -> bool {
    name == MANIFEST || name.starts_with("Package@swift-") && name.ends_with(".swift")
}

/// What a file is by the directories it is in.
pub(crate) fn beside(file: &str) -> Option<&'static str> {
    if let Some(reason) = crate::source_discovery::beside_the_product(file) {
        return Some(reason);
    }
    let mut directories = file.split('/').rev().skip(1).collect::<Vec<_>>();
    directories.reverse();
    // What is among the sources is one, whatever it is called.
    for directory in directories {
        match directory {
            "Sources" | "Source" | "src" | "srcs" => return None,
            "Plugins" => return Some("package plugin"),
            "Snippets" => return Some("example"),
            "Carthage" | "Pods" | "SourcePackages" => return Some("dependency"),
            _ if directory == "tests"
                || ["Test", "Tests"].iter().any(|end| directory.ends_with(end)) =>
            {
                return Some(TEST);
            }
            _ => {}
        }
    }
    None
}

const TEST: &str = "test file";

/// What the names of files end in that say how a package or project is built.
const CONFIGURATION: [&str; 5] = [
    ".swift-version",
    ".xctestplan",
    ".pbxproj",
    ".xcconfig",
    ".xcscheme",
];

impl SwiftFiles {
    fn walk(&mut self, root: &Path, directory: &str) -> Result<(), String> {
        let at = root.join(directory);
        let unreadable = |error| format!("could not read {}: {error}", at.display());
        // fault-site: swift-project.walk.read-dir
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
            // Links are neither followed nor measured: what one leads to is
            // measured where it is.
            // fault-site: swift-project.walk.file-type
            let kind = fs::file_type(&entry).map_err(unreadable)?;
            if kind.is_dir() {
                if is_output(&at.join(&name)) {
                    self.outputs.insert(path);
                } else if !name.starts_with('.') && name != "node_modules" {
                    self.walk(root, &path)?;
                }
            } else if kind.is_file() {
                self.add(path, &name);
            }
        }
        Ok(())
    }

    fn add(&mut self, path: String, name: &str) {
        if is_manifest(name) || name == "Package.resolved" {
            self.dependency_files.push(path.into());
        } else if CONFIGURATION.iter().any(|end| name.ends_with(end)) {
            self.configuration_files.push(path.into());
        } else if name.ends_with(".swift") {
            match beside(&path) {
                None => self.sources.push(path),
                Some(reason) => {
                    if reason == TEST {
                        self.tests.push(path.clone());
                    }
                    self.excluded.push((path, reason));
                }
            }
        }
    }
}

/// The project's files.
pub fn discover_swift_files(root: &Path) -> Result<SwiftFiles, String> {
    let mut files = SwiftFiles::default();
    files.walk(root, "")?;
    Ok(files)
}

/// Whether a Swift package or an Xcode project is here, for a command that does not say what it
/// runs.
pub(crate) fn is_here(root: &Path) -> bool {
    #[cfg(target_os = "macos")]
    if crate::xcode_command::is_here(root) {
        return true;
    }
    root.join(MANIFEST).is_file()
}

/// Integrity inputs: sources and tests are hashed separately, dependency and
/// configuration files identify the environment, and the test command
/// identifies execution.
pub fn swift_integrity_inputs(files: &SwiftFiles, command: &[String]) -> ExplicitIntegrityInputs {
    ExplicitIntegrityInputs {
        source_files: files.sources.iter().map(PathBuf::from).collect(),
        test_files: files.tests.iter().map(PathBuf::from).collect(),
        dependency_files: files.dependency_files.clone(),
        configuration_files: files.configuration_files.clone(),
        execution_configuration: command.join("\0").into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_what_the_directories_it_is_in_say() {
        let name = format!("supercov-swift-project-{}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&root);
        for file in [
            "Package.swift",
            "Package@swift-6.3.swift",
            "Package@swift-6.3.md",
            "Package.resolved",
            ".swift-version",
            "All.xctestplan",
            "readme.md",
            "root.swift",
            "Sources/Shop/Tests/Kept.swift",
            "Other/Loose.swift",
            "Extra/tests/a.swift",
            "ShopTest/b.swift",
            "Tests/ShopTests/c.swift",
            "Snippets/d.swift",
            ".hidden/e.swift",
            "node_modules/f.swift",
            ".build/g.swift",
            "out/workspace-state.json",
            "derived/Build/Products/h.swift",
            "derived/Logs/i.txt",
            "Copied/Build/Products/j.swift",
            "Carthage/Checkouts/k.swift",
        ] {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        fs::create_dir(root.join("Empty")).unwrap();
        #[cfg(unix)]
        fs::symlink("root.swift", root.join("link.swift")).unwrap();
        // Not every system has a name that is no text.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt as _;
            fs::write(root.join(std::ffi::OsStr::from_bytes(b"\xff.swift")), "").unwrap();
        }
        let files = discover_swift_files(&root).unwrap();
        assert_eq!(
            files.sources,
            [
                "Copied/Build/Products/j.swift",
                "Other/Loose.swift",
                "Sources/Shop/Tests/Kept.swift",
                "root.swift"
            ]
        );
        assert_eq!(
            files.tests,
            [
                "Extra/tests/a.swift",
                "ShopTest/b.swift",
                "Tests/ShopTests/c.swift"
            ]
        );
        let named = |files: &[PathBuf]| {
            let names = files.iter().map(|file| file.display().to_string());
            names.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(
            named(&files.dependency_files),
            "Package.resolved Package.swift Package@swift-6.3.swift"
        );
        assert_eq!(
            named(&files.configuration_files),
            ".swift-version All.xctestplan"
        );
        assert_eq!(
            files.outputs,
            [".build", "derived", "out"].map(str::to_owned).into()
        );
        // A directory that cannot be listed, below the root.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let shut = root.join("Empty");
            let mode = |mode| std::fs::Permissions::from_mode(mode);
            fs::set_permissions(&shut, mode(0)).unwrap();
            // Whoever may read everything reads this too.
            let is_shut = fs::read_dir(&shut).is_err();
            assert_eq!(discover_swift_files(&root).is_err(), is_shut);
            fs::set_permissions(&shut, mode(0o755)).unwrap();
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
