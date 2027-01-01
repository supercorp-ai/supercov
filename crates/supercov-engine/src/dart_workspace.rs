//! What a Dart run changes in its copy of the project: the sources it measures
//! and the test files that say which test runs are written with their probes,
//! and the runtime both call is put beside them.
//!
//! What `pub get` resolved is needed in the copy, and with the times it has:
//! pub works it out again when the manifest is the newer one. What a build
//! left is not, and can be a hundred times the project.
//!
//! What the tools compile in the copy they go on from in the next one, as they
//! do in a checkout: they compare every file they read with what it was.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use crate::dart_project::{PreparedDartProject, RUNTIME, dart_string};
use crate::fault_fs as fs;
use crate::workspace::{TimedCopy, create_link, keep_time};

const RUNTIME_FILES: [(&str, &str); 5] = [
    (
        "attach.dart",
        include_str!("../runtime-assets/dart/attach.dart"),
    ),
    (
        "record.dart",
        include_str!("../runtime-assets/dart/record.dart"),
    ),
    (
        "record_none.dart",
        include_str!("../runtime-assets/dart/record_none.dart"),
    ),
    (
        "supercov.dart",
        include_str!("../runtime-assets/dart/supercov.dart"),
    ),
    (
        "titles.dart",
        include_str!("../runtime-assets/dart/titles.dart"),
    ),
];

/// Where Dart's tools keep what they work out about a package.
const TOOLS: &str = ".dart_tool";

/// What of it is about its dependencies, and so holds for the copy as well.
const RESOLVED: [&str; 6] = [
    "dartdev",
    "package_config.json",
    "package_config_subset",
    "package_graph.json",
    "pub",
    "version",
];

/// Where Dart keeps the programs it compiled of a package's dependencies, the
/// tests' runner among them. Another may be made of the project's own code,
/// which has probes in the copy.
const RUNNER: [(&str, &str); 2] = [("dartdev", "bin"), ("dartdev/bin", "test")];

/// Where earlier versions of Dart keep them. None is of the project's code.
const PROGRAMS: &str = ".dart_tool/pub/bin";

/// What a build leaves in a package, or makes links in to where its
/// dependencies are.
const BUILT: [&str; 10] = [
    "android/.gradle",
    "build",
    "ios/.symlinks",
    "ios/Flutter/ephemeral",
    "ios/Pods",
    "linux/flutter/ephemeral",
    "macos/Flutter/ephemeral",
    "macos/Pods",
    "web/build",
    "windows/flutter/ephemeral",
];

/// Where FVM links to the Flutter a project asks for.
const FVM: &str = ".fvm";

/// Says which file an operation failed at.
fn at<T>(path: &Path, done: io::Result<T>) -> Result<T, String> {
    done.map_err(|error| format!("{}: {error}", path.display()))
}

/// `name` in the package at `package`, by its path in the project.
fn inside(package: &str, name: &str) -> String {
    if package.is_empty() {
        name.to_owned()
    } else {
        format!("{package}/{name}")
    }
}

/// The names in a directory, none where there is no such directory.
fn names(directory: &Path) -> impl Iterator<Item = String> + use<> {
    // fault-site: dart-workspace.names
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    entries.filter_map(|entry| entry.file_name().into_string().ok())
}

/// The files and directories of the project at `root` that the copy is not
/// given as they are: what is written there otherwise, and what a build left.
pub(crate) fn not_copied(root: &Path, project: &PreparedDartProject) -> BTreeSet<String> {
    let packages = &project.files.packages;
    let written = project.written.iter().map(|(file, _)| file.clone());
    let mut left = written.collect::<BTreeSet<_>>();
    left.insert(FVM.to_owned());
    packages.keys().for_each(|package| {
        let built = BUILT.iter().map(|name| inside(package, name));
        // One can be a package itself, as `build` is.
        left.extend(built.filter(|path| !packages.contains_key(path)));
        let tools = root.join(package).join(TOOLS);
        let ours = names(&tools).filter(|name| !RESOLVED.contains(&name.as_str()));
        left.extend(ours.map(|name| inside(package, &format!("{TOOLS}/{name}"))));
        for (directory, runner) in RUNNER {
            let others = names(&tools.join(directory)).filter(|name| name != runner);
            left.extend(others.map(|name| inside(package, &format!("{TOOLS}/{directory}/{name}"))));
        }
    });
    left
}

/// What the tools compiled in the last copy of the project at `root`, which is
/// at `workspace`, and go on from: their paths in it.
pub(crate) fn kept(root: &Path, workspace: &Path, project: &PreparedDartProject) -> Vec<PathBuf> {
    let packages = &project.files.packages;
    let mut kept = Vec::new();
    packages.keys().for_each(|package| {
        let last = workspace.join(package);
        let build = inside(package, "build");
        if last.join("build").is_dir() && !packages.contains_key(&build) {
            kept.push(build);
        }
        let tools = names(&last.join(TOOLS));
        let compiled = tools.filter(|name| name == "dartdev" || !RESOLVED.contains(&name.as_str()));
        kept.extend(compiled.map(|name| inside(package, &format!("{TOOLS}/{name}"))));
        for program in names(&last.join(PROGRAMS)) {
            let compiled = names(&last.join(PROGRAMS).join(&program));
            let compiled = compiled.map(|name| format!("{PROGRAMS}/{program}/{name}"));
            let missing = compiled.filter(|path| !root.join(package).join(path).exists());
            kept.extend(missing.map(|path| inside(package, &path)));
        }
    });
    kept.into_iter().map(PathBuf::from).collect()
}

/// Gives the copy of the project at `root`, of which `project` was prepared,
/// what the run needs. `last` is what is left of the copy before it. Returns
/// whether what the project depends on was resolved before the run, by `pub
/// get`.
pub(crate) fn furnish(
    root: &Path,
    copy: &TimedCopy,
    last: Option<&Path>,
    project: &PreparedDartProject,
    command: &[String],
) -> Result<bool, String> {
    let workspace = &copy.workspace;
    let runtime = workspace.join(RUNTIME);
    let evidence = runtime.join("evidence");
    // fault-site: dart-workspace.furnish.create-dir-all
    at(&evidence, fs::create_dir_all(&evidence))?;
    let selectors = crate::dart_command::selectors(command)
        .into_iter()
        .map(|(kind, value)| {
            let text = dart_string(value).replace('\n', "\\n").replace('\r', "\\r");
            format!("['{kind}', {text}]")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let settings = format!(
        "/// Where to write, which tests to include and how many numbers there are.\nlibrary supercov.settings;\n\nconst String evidence = {};\nconst selectors = <List<String>>[{selectors}];\nconst int numbers = {};\n",
        dart_string(&evidence.to_string_lossy()),
        project.numbers.count(),
    );
    let runtime = RUNTIME_FILES.iter().copied();
    let runtime = runtime.chain([("settings.dart", settings.as_str())]);
    let runtime = runtime.map(|(name, text)| (format!("{RUNTIME}/{name}"), text));
    let sources = project.written.iter();
    let sources = sources.map(|(file, text)| (file.clone(), text.as_str()));
    let files = runtime.chain(sources).collect::<Vec<_>>();
    crate::threads::parallel_map(&files, |(file, text)| {
        let place = workspace.join(file);
        // fault-site: dart-workspace.furnish.write
        at(&place, fs::write(&place, text))?;
        if let Some(metadata) = copy.left_out.get(file) {
            // fault-site: dart-workspace.furnish.set-permissions
            at(&place, fs::set_permissions(&place, metadata.permissions()))?;
        }
        // One that is as it was is as old as it was, so a program made of it
        // is not made again.
        if let Some(before) = last.map(|last| last.join(file)) {
            // fault-site: dart-workspace.furnish.read-last
            if fs::read(&before).is_ok_and(|before| before == text.as_bytes()) {
                let _ = keep_time(&before, &place);
            }
        }
        Ok(())
    })
    .into_iter()
    .collect::<Result<(), String>>()?;
    let fvm = root.join(FVM);
    if fvm.is_dir() {
        let link = workspace.join(FVM);
        // fault-site: dart-workspace.furnish.create-link
        at(&link, create_link(&fvm, &link, true))?;
    }
    bring_resolution(root, workspace)?;
    let packages = project.files.packages.keys();
    let mut resolved = packages.map(|package| root.join(package));
    let resolved = resolved.any(|package| {
        let mut directories = package.ancestors();
        directories.any(|directory| directory.join(TOOLS).join("package_config.json").is_file())
    });
    Ok(resolved)
}

/// A package of a workspace is resolved with the others, in a directory above
/// it. Around the copy that is a link to the checkout's, which pub would write
/// through, so the copy is given one of its own, and there it is resolved as
/// the checkout is now.
fn bring_resolution(root: &Path, workspace: &Path) -> Result<(), String> {
    let levels = root.ancestors().zip(workspace.ancestors());
    let resolved = levels
        .take_while(|(directory, copy)| directory.file_name() == copy.file_name())
        .map(|(directory, copy)| (directory.join(TOOLS), copy.join(TOOLS)))
        .find(|(tools, _)| tools.join("package_config.json").is_file());
    let Some((tools, copy)) = resolved.filter(|(_, copy)| *copy != workspace.join(TOOLS)) else {
        return Ok(());
    };
    if copy.is_symlink() {
        // Windows removes a link to a directory as a directory.
        // fault-site: dart-workspace.bring-resolution.remove-file
        let removed = fs::remove_file(&copy).or_else(|_| fs::remove_dir(&copy));
        at(&copy, removed)?;
    }
    let runner = "dartdev/bin/test";
    let compiled = (!copy.join("dartdev").exists()).then_some(runner);
    let resolved = RESOLVED.iter().filter(|name| **name != "dartdev");
    let mut names = resolved.copied().chain(compiled);
    at(
        &copy,
        names.try_for_each(|name| copy_with_time(&tools.join(name), &copy.join(name))),
    )
}

/// Copies a file, or a directory and all in it, each with the time it has.
fn copy_with_time(from: &Path, to: &Path) -> io::Result<()> {
    let Ok(metadata) = from.metadata() else {
        return Ok(());
    };
    if metadata.is_dir() {
        // fault-site: dart-workspace.copy-with-time.create-dir-all
        fs::create_dir_all(to)?;
        // fault-site: dart-workspace.copy-with-time.read-dir
        let mut entries = fs::read_dir(from)?;
        return entries.try_for_each(|entry| {
            let name = entry?.file_name();
            copy_with_time(&from.join(&name), &to.join(&name))
        });
    }
    let directory = to.parent().expect("it is in a directory");
    // fault-site: dart-workspace.copy-with-time.create-parent
    fs::create_dir_all(directory)?;
    // fault-site: dart-workspace.copy-with-time.copy
    fs::copy(from, to)?;
    // fault-site: dart-workspace.copy-with-time.open
    let copied = fs::open_with(std::fs::OpenOptions::new().write(true), to)?;
    let time = metadata.modified();
    time.and_then(|time| copied.set_modified(time))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;
    use std::collections::BTreeMap;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (file, text) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    fn directory(files: &[(&str, &str)]) -> TestDirectory {
        let root = tempfile::tempdir().unwrap().keep();
        write(&root, files);
        TestDirectory::adopt(root)
    }

    fn prepared(root: &Path) -> PreparedDartProject {
        let files = crate::dart_project::discover_dart_files(root, false).unwrap();
        crate::dart_project::prepare_dart_project(root, Path::new("/copy"), files, None).unwrap()
    }

    fn copy(workspace: &Path) -> TimedCopy {
        TimedCopy {
            beside: Vec::new(),
            workspace: workspace.to_path_buf(),
            newest: UNIX_EPOCH,
            left_out: BTreeMap::new(),
        }
    }

    fn time_of(path: &Path) -> SystemTime {
        path.metadata().unwrap().modified().unwrap()
    }

    /// Makes a file as old as it would be after `minutes`.
    fn age(path: &Path, minutes: u64) {
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + 60 * minutes);
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    fn text(paths: &[PathBuf]) -> Vec<String> {
        let paths = paths.iter();
        let paths = paths.map(|path| path.to_str().unwrap().replace('\\', "/"));
        paths.collect()
    }

    const SOURCE: (&str, &str) = ("lib/a.dart", "int a() => 1;\n");
    const PACKAGE: (&str, &str) = ("pubspec.yaml", "name: a\nenvironment:\n  sdk: ^3.5.0\n");

    #[test]
    fn what_tools_made_of_a_package_is_not_copied() {
        let root = directory(&[
            ("pubspec.yaml", "name: a\nworkspace:\n  - build\n"),
            SOURCE,
            (".dart_tool/package_config.json", "{}"),
            (".dart_tool/pub/bin/test/test.dart-3.9.0.snapshot", ""),
            (".dart_tool/build/generated/a", ""),
            (".dart_tool/dartdev/tmp/a", ""),
            (".dart_tool/dartdev/bin/build_runner/a.snapshot", ""),
            (".dart_tool/dartdev/bin/test/bin/test.dart.snapshot", ""),
            ("build/pubspec.yaml", "name: build\n"),
            ("build/lib/b.dart", "int b() => 1;\n"),
            ("packages/c/pubspec.yaml", "name: c\n"),
            ("packages/c/.dart_tool/test/a", ""),
        ]);
        let left = not_copied(&root, &prepared(&root));
        let left = left.iter().filter(|path| {
            let mut built = BUILT.iter().filter(|name| **name != "build");
            !built.any(|name| path.ends_with(name))
        });
        assert_eq!(
            left.collect::<Vec<_>>(),
            [
                ".dart_tool/build",
                ".dart_tool/dartdev/bin/build_runner",
                ".dart_tool/dartdev/tmp",
                ".fvm",
                // `build` itself is a package.
                "build/build",
                "build/lib/b.dart",
                "lib/a.dart",
                "packages/c/.dart_tool/test",
                "packages/c/build",
            ]
        );
    }

    #[test]
    fn what_tools_compiled_in_the_last_copy_is_kept() {
        let root = directory(&[
            PACKAGE,
            SOURCE,
            (".dart_tool/pub/bin/test/test.dart-3.9.0.snapshot", ""),
            ("build/pubspec.yaml", "name: build\n"),
            ("packages/c/pubspec.yaml", "name: c\n"),
        ]);
        let last = directory(&[
            (".dart_tool/package_config.json", "{}"),
            (".dart_tool/dartdev/bin/test/bin/test.dart.snapshot", ""),
            (".dart_tool/pub/bin/test/test.dart-3.9.0.snapshot", ""),
            (".dart_tool/pub/bin/test/test.dart-3.10.0.snapshot", ""),
            (".dart_tool/test/incremental_kernel.a", ""),
            ("build/pubspec.yaml", "name: build\n"),
            ("packages/c/build/test_cache/a", ""),
            ("packages/gone/build/test_cache/a", ""),
        ]);
        let mut kept = text(&kept(&root, &last, &prepared(&root)));
        kept.sort();
        assert_eq!(
            kept,
            [
                ".dart_tool/dartdev",
                ".dart_tool/pub/bin/test/test.dart-3.10.0.snapshot",
                ".dart_tool/test",
                "packages/c/build",
            ]
        );
        assert!(super::kept(&root, &root.join("none"), &prepared(&root)).is_empty());
    }

    #[test]
    fn a_file_that_is_as_it_was_is_as_old_as_it_was() {
        let root = directory(&[PACKAGE, SOURCE, ("lib/b.dart", "int b() => 1;\n")]);
        let (one, two) = (directory(&[]), directory(&[]));
        for place in [&one, &two] {
            fs::create_dir_all(place.join("lib")).unwrap();
        }
        assert_eq!(
            furnish(&root, &copy(&one), None, &prepared(&root), &[]),
            Ok(false)
        );
        for file in ["lib/a.dart", "lib/b.dart", ".supercov/dart/supercov.dart"] {
            age(&one.join(file), 1);
        }
        write(&root, &[("lib/b.dart", "int b() => 2 + 3;\n")]);
        let command = ["dart", "test", "--name", "a\n'b\\c$\r"].map(String::from);
        furnish(&root, &copy(&two), Some(&one), &prepared(&root), &command).unwrap();
        for (file, same) in [
            ("lib/a.dart", true),
            ("lib/b.dart", false),
            (".supercov/dart/supercov.dart", true),
        ] {
            let times = (time_of(&one.join(file)), time_of(&two.join(file)));
            assert_eq!(times.0 == times.1, same, "{file}");
        }
        let settings = fs::read_to_string(two.join(".supercov/dart/settings.dart")).unwrap();
        assert!(
            settings.contains(r"['name', 'a\n\'b\\c\$\r']"),
            "{settings}"
        );
        assert!(settings.ends_with("const int numbers = 2;\n"), "{settings}");
        assert!(two.join(".supercov/dart/evidence").is_dir());
    }

    #[test]
    fn the_flutter_a_project_asks_for_is_the_copy_s_too() {
        let root = directory(&[
            PACKAGE,
            SOURCE,
            (".fvm/flutter_sdk/bin/flutter", "a"),
            (".dart_tool/package_config.json", "{}"),
        ]);
        let workspace = directory(&[]);
        fs::create_dir_all(workspace.join("lib")).unwrap();
        assert_eq!(
            furnish(&root, &copy(&workspace), None, &prepared(&root), &[]),
            Ok(true)
        );
        let flutter = workspace.join(".fvm/flutter_sdk/bin/flutter");
        assert_eq!(fs::read_to_string(flutter).unwrap(), "a");
    }

    #[test]
    fn a_package_of_a_workspace_is_resolved_as_the_checkout_is() {
        let outer = directory(&[
            ("tree/.dart_tool/package_config.json", "1"),
            ("tree/.dart_tool/pub/bin/a", "a"),
            ("tree/.dart_tool/dartdev/bin/test/a", "a"),
            ("tree/.dart_tool/dartdev/bin/other/a", "a"),
            ("tree/packages/a/pubspec.yaml", PACKAGE.1),
            ("copy/tree/packages/a/pubspec.yaml", PACKAGE.1),
        ]);
        let (tools, ours) = (
            outer.join("tree/.dart_tool"),
            outer.join("copy/tree/.dart_tool"),
        );
        create_link(&tools, &ours, true).unwrap();
        age(&tools.join("package_config.json"), 1);
        let (root, workspace) = (
            outer.join("tree/packages/a"),
            outer.join("copy/tree/packages/a"),
        );
        bring_resolution(&root, &workspace).unwrap();
        assert!(!ours.is_symlink());
        for (file, there) in [
            ("package_config.json", true),
            ("pub/bin/a", true),
            ("dartdev/bin/test/a", true),
            ("dartdev/bin/other/a", false),
        ] {
            assert_eq!(ours.join(file).exists(), there, "{file}");
        }
        let resolved = "package_config.json";
        assert_eq!(
            time_of(&ours.join(resolved)),
            time_of(&tools.join(resolved))
        );

        // The next run: resolved again since, and with what the last one
        // compiled.
        fs::write(tools.join(resolved), "2").unwrap();
        fs::write(ours.join("dartdev/bin/test/a"), "b").unwrap();
        bring_resolution(&root, &workspace).unwrap();
        let read = |file: &str| fs::read_to_string(ours.join(file)).unwrap();
        assert_eq!(
            (read(resolved), read("dartdev/bin/test/a")),
            ("2".into(), "b".into())
        );
        assert_eq!(
            fs::read_to_string(tools.join("dartdev/bin/test/a")).unwrap(),
            "a"
        );

        // One that is resolved by itself has it from its own copy.
        write(&root, &[(".dart_tool/package_config.json", "3")]);
        fs::write(tools.join(resolved), "4").unwrap();
        bring_resolution(&root, &workspace).unwrap();
        assert_eq!(read(resolved), "2");
    }

    /// Every step that fails says which file it was at.
    #[test]
    fn a_step_that_fails_names_the_file() {
        for (fault, file) in [
            (
                "fs.create_dir_all#dart-workspace.furnish.create-dir-all",
                "tree/a/.supercov/dart/evidence",
            ),
            ("fs.write#dart-workspace.furnish.write", ""),
            (
                "fs.set_permissions#dart-workspace.furnish.set-permissions",
                "tree/a/lib/a.dart",
            ),
            (
                "fs.symlink#dart-workspace.furnish.create-link",
                "tree/a/.fvm",
            ),
            (
                "fs.remove_file#dart-workspace.bring-resolution.remove-file",
                "tree/.dart_tool",
            ),
            (
                "fs.create_dir_all#dart-workspace.copy-with-time.create-parent",
                "tree/.dart_tool",
            ),
            (
                "fs.copy#dart-workspace.copy-with-time.copy",
                "tree/.dart_tool",
            ),
            (
                "fs.open_with#dart-workspace.copy-with-time.open",
                "tree/.dart_tool",
            ),
            (
                "fs.create_dir_all#dart-workspace.copy-with-time.create-dir-all",
                "tree/.dart_tool",
            ),
            (
                "fs.read_dir#dart-workspace.copy-with-time.read-dir",
                "tree/.dart_tool",
            ),
            (
                "fs.read_dir entry#dart-workspace.copy-with-time.read-dir",
                "tree/.dart_tool",
            ),
        ] {
            // Another call makes links there, and one that is not removed as a
            // file is removed as a directory.
            let of_a_link = fault.contains("symlink") || fault.contains("remove-file");
            if cfg!(windows) && of_a_link {
                continue;
            }
            let outer = directory(&[
                ("tree/.dart_tool/package_config.json", "1"),
                ("tree/.dart_tool/pub/bin/a", "a"),
                ("tree/a/pubspec.yaml", PACKAGE.1),
                ("tree/a/lib/a.dart", SOURCE.1),
                ("tree/a/.fvm/flutter_sdk/bin/flutter", ""),
                ("copy/tree/a/lib/b.dart", ""),
            ]);
            let (tools, ours) = (".dart_tool", "copy/tree/.dart_tool");
            create_link(&outer.join("tree").join(tools), &outer.join(ours), true).unwrap();
            let (root, workspace) = (outer.join("tree/a"), outer.join("copy/tree/a"));
            let source = root.join("lib/a.dart").metadata().unwrap();
            let mut copy = copy(&workspace);
            copy.left_out.insert("lib/a.dart".to_owned(), source);
            let project = prepared(&root);
            let failed = crate::fault::during(fault, || furnish(&root, &copy, None, &project, &[]));
            let Err(error) = failed else {
                panic!("{fault}");
            };
            let named = outer.join("copy").join(file).display().to_string();
            let as_one = |path: &str| path.replace('\\', "/");
            assert!(as_one(&error).contains(&as_one(&named)), "{fault}: {error}");
        }
    }
}
