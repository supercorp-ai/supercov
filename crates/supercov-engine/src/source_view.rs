//! A view of a run's copy that has every file as its author wrote it.
//!
//! A program that reads the copy's files itself finds in them what Supercov
//! made of the project's sources. One that judges those runs in a view: a
//! directory beside the copy, of the same shape, with a hard link to each
//! file the run did not rewrite and the author's text of each one it did.
//! What is around the copy of a package, the rest of its repository, is around
//! its view too. A linter gets one (`source_tools`), and so does TypeScript's
//! compiler from 7 on (`native_typescript`).

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::process::Command;

use crate::javascript_frontend::{authored_path, changed_path};
use crate::workspace::{canonicalize_simplified, copy_directory_of};

/// Where a view is, and which copy it is one of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    /// The directory of the copy, `.supercov/workspaces/workspace`: it holds
    /// the project's copy, and around that what is around the project.
    pub(crate) copy: PathBuf,
    /// The same by the name the run has for it.
    named: PathBuf,
    /// The view's, beside it.
    pub(crate) view: PathBuf,
    /// The way from either down to the project.
    pub(crate) project: PathBuf,
}

/// What the directory of a copy has after `workspace` in its name: nothing
/// for the first, `-2` for the one that is taken while that is in use.
fn number(copy: &Path) -> Option<&str> {
    let number = copy.file_name()?.to_str()?.strip_prefix("workspace")?;
    let second = |number: &str| number.parse::<usize>().is_ok();
    (number.is_empty() || number.strip_prefix('-').is_some_and(second)).then_some(number)
}

/// `text` with every path below `from` that it mentions below `to`.
fn moved(text: &str, from: &Path, to: &Path) -> String {
    let mut moved = text.to_owned();
    // Windows takes a path with either separator.
    for separator in [MAIN_SEPARATOR_STR, "/"] {
        let below = |path: &Path| {
            let path = path.to_string_lossy();
            path.replace(MAIN_SEPARATOR_STR, separator) + separator
        };
        moved = moved.replace(&below(from), &below(to));
    }
    moved
}

impl Place {
    /// The view of the copy at `workspace` that is called `name`. A directory
    /// that is no copy has none.
    pub(crate) fn beside(workspace: &Path, name: &str) -> Option<Self> {
        let copy = copy_directory_of(workspace)?;
        let view = copy.with_file_name(format!("{name}{}", number(&copy)?));
        let project = workspace.strip_prefix(&copy).expect("it is in the copy");
        project.file_name()?;
        Some(Self {
            project: project.to_owned(),
            named: copy.clone(),
            copy,
            view,
        })
    }

    /// The view called `name` for a program that was started in `directory`,
    /// and the way to that directory in it. There is none where that is
    /// outside the copy of a run, which `variable` gives the environment of.
    pub(crate) fn of_program(
        name: &str,
        directory: io::Result<PathBuf>,
        variable: impl Fn(&str) -> Option<OsString>,
    ) -> Option<(Self, PathBuf)> {
        let named = PathBuf::from(variable("SUPERCOV_PROJECT_ROOT")?);
        // By paths a child process can be started in: Windows' own canonical
        // form is one `cmd.exe` refuses as a working directory.
        let workspace = canonicalize_simplified(&named).ok()?;
        let directory = directory.and_then(canonicalize_simplified).ok()?;
        let place = Self::beside(&workspace, name)?;
        let local = directory.strip_prefix(&place.copy).ok()?.to_owned();
        let named = copy_directory_of(&named).unwrap_or(place.copy.clone());
        Some((Self { named, ..place }, local))
    }

    /// Another view of the same copy, by its name.
    pub(crate) fn called(&self, name: &str) -> Self {
        let number = number(&self.copy).expect("a view is of a copy");
        Self {
            view: self.copy.with_file_name(format!("{name}{number}")),
            ..self.clone()
        }
    }

    /// The file whose lock whoever works in the view has.
    pub(crate) fn lock(&self) -> PathBuf {
        let mut lock = self.view.clone().into_os_string();
        lock.push(".lock");
        lock.into()
    }

    /// The project's copy.
    pub(crate) fn workspace(&self) -> PathBuf {
        self.copy.join(&self.project)
    }

    /// The project in the view.
    pub(crate) fn root(&self) -> PathBuf {
        self.view.join(&self.project)
    }

    /// `value` with every path in the copy that it mentions as it is in the
    /// view.
    pub(crate) fn in_view(&self, value: &OsStr) -> OsString {
        let (Some(text), Some(_)) = (value.to_str(), self.view.to_str()) else {
            return value.to_owned();
        };
        moved(
            &moved(text, &self.copy, &self.view),
            &self.named,
            &self.view,
        )
        .into()
    }

    /// `text`, which a program in the view said, with every path in the view
    /// that it mentions as it is in the copy.
    pub(crate) fn out_of_view(&self, text: &str) -> String {
        moved(text, &self.view, &self.copy)
    }

    /// Has `command` run in the view, in the directory `local` of it. Of the
    /// environment in `variables` it gets as the view has it what says where
    /// it is, and where a package manager says it is. PATH too: what a tool
    /// starts in turn is what the view has. Everything else that names the
    /// copy is Supercov's, the preload in NODE_OPTIONS included, and belongs to
    /// the copy still.
    pub(crate) fn enter(
        &self,
        command: &mut Command,
        local: &Path,
        variables: impl IntoIterator<Item = (OsString, OsString)>,
    ) {
        command.current_dir(self.view.join(local));
        for (name, value) in variables {
            let name_text = name.to_string_lossy();
            if ["PWD", "OLDPWD", "INIT_CWD", "PATH"]
                .iter()
                .any(|location| name_text.eq_ignore_ascii_case(location))
                || name_text.starts_with("npm_")
            {
                let translated = self.in_view(&value);
                if translated != value {
                    command.env(name, translated);
                }
            }
        }
    }
}

/// All that is beside the copy in the directory `copy` and was made for it:
/// its views, by whatever name, and their locks.
pub(crate) fn beside(copy: &Path) -> Vec<PathBuf> {
    let views = |number: &str| {
        let of_copy = |name: &str| {
            let name = name.strip_suffix(".lock").unwrap_or(name);
            let name = name.strip_suffix(number).unwrap_or("");
            // `types.2` is what a second compiler has at the same time.
            let (name, second) = name.split_once('.').unwrap_or((name, "2"));
            ["source", "types"].contains(&name) && second.parse::<usize>().is_ok()
        };
        let directory = copy.parent().expect("it has a name");
        // fault-site: source-view.beside
        fs::read_dir(directory)
            .ok()?
            .flatten()
            .filter(|entry| entry.file_name().to_str().is_some_and(of_copy))
            .map(|entry| entry.path())
            .collect::<Vec<_>>()
            .into()
    };
    number(copy).and_then(views).unwrap_or_default()
}

/// A rewritten file's text as the command has it now: what one of its tools
/// made of it, or what its author wrote.
pub(crate) fn current_source(workspace: &Path, file: &Path) -> PathBuf {
    let changed = changed_path(workspace, file);
    if changed.is_file() {
        changed
    } else {
        authored_path(workspace, file)
    }
}

/// A directory's entries in name order: what a walk does is the same on
/// every file system, whatever order it lists them in.
#[track_caller]
pub(crate) fn sorted_entries(directory: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_cached_key(fs::DirEntry::file_name);
    Ok(entries)
}

/// Makes `view` a directory that has what `place` puts there of each entry of
/// `from`, and nothing else. `place` is given the entry and its path in the
/// view, and says whether it has put it there.
pub(crate) fn mirror(
    from: &Path,
    view: &Path,
    mut place: impl FnMut(&fs::DirEntry, &Path) -> io::Result<bool>,
) -> io::Result<()> {
    // fault-site: source-view.mirror.make-directory
    let mut clean = make_directory(view)?;
    let mut present = BTreeSet::new();
    // fault-site: source-view.mirror.of
    for entry in sorted_entries(from)? {
        let name = entry.file_name();
        match place(&entry, &view.join(&name)) {
            // Something else in the command has removed it in the meantime.
            Err(error) if error.kind() == io::ErrorKind::NotFound => clean = false,
            placed => {
                if placed? {
                    present.insert(name);
                }
            }
        }
    }
    if clean {
        return Ok(());
    }
    // fault-site: source-view.mirror.beyond
    for entry in sorted_entries(view)? {
        if !present.contains(&entry.file_name()) {
            // fault-site: source-view.mirror.remove
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// Makes `path` a directory, whatever it was. Returns whether it was none.
#[track_caller]
pub(crate) fn make_directory(path: &Path) -> io::Result<bool> {
    if fs::symlink_metadata(path).is_ok_and(|current| current.file_type().is_dir()) {
        return Ok(false);
    }
    remove(path)?;
    fs::create_dir_all(path)?;
    Ok(true)
}

#[cfg(unix)]
pub(crate) fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.dev() == right.dev() && left.ino() == right.ino()
}

/// Where a file's identity is not to be had, two hard links to one file are
/// told by what they share: its length and the moment it was last written.
#[cfg(not(unix))]
pub(crate) fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    left.len() == right.len()
        && left.modified().is_ok()
        && left.modified().ok() == right.modified().ok()
}

/// A link at `link` to `target`: a symbolic link, or on Windows a junction
/// for a directory, which needs no privilege.
#[track_caller]
pub(crate) fn link_to(target: &Path, link: &Path) -> io::Result<()> {
    crate::workspace::create_link(target, link, target.is_dir())
}

#[track_caller]
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => fs::remove_dir_all(path),
        // A link to a directory is removed as a directory on Windows.
        Ok(_) => fs::remove_file(path).or_else(|_| fs::remove_dir(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Make `link` a symbolic link to `target`, whatever it was.
#[track_caller]
pub(crate) fn point(link: &Path, target: &Path) -> io::Result<()> {
    if fs::read_link(link).is_ok_and(|current| current == target) {
        return Ok(());
    }
    remove(link)?;
    link_to(target, link)
}

/// Make the file at `to` the file at `from`. A view is made for each run, so
/// as a rule nothing is there yet.
#[track_caller]
pub(crate) fn link_file(from: &Path, to: &Path) -> io::Result<()> {
    if fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    let source = fs::metadata(from)?;
    if fs::symlink_metadata(to).is_ok_and(|current| same_file(&current, &source)) {
        return Ok(());
    }
    remove(to)?;
    if fs::hard_link(from, to).is_err() {
        fs::copy(from, to)?;
    }
    Ok(())
}

/// Give the file at `to` the contents of `from`, as a file of its own.
#[track_caller]
pub(crate) fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let contents = fs::read(from)?;
    if fs::symlink_metadata(to).is_ok_and(|current| current.is_file())
        && fs::read(to).is_ok_and(|current| current == contents)
    {
        return Ok(());
    }
    remove(to)?;
    fs::write(to, contents)
}

/// Runs `command`, and gives the status it ends with.
pub(crate) fn status(command: &mut Command) -> i32 {
    match command.launch_status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!(
                "[supercov] could not start {}: {error}",
                command.get_program().to_string_lossy()
            );
            127
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    /// A copy's view is beside it under its own name, numbered as the copy
    /// is, and has the project where the copy does. A directory that is no
    /// copy has none.
    #[test]
    fn a_view_sits_beside_its_numbered_copy() {
        const COPIES: &str = "/p/.supercov/workspaces";
        for (workspace, view) in [
            ("workspace/proj", Some("source/proj")),
            ("workspace-2/proj", Some("source-2/proj")),
            ("workspace/repo/packages/a", Some("source/repo/packages/a")),
            ("workspace", None),
            ("workspace-x/proj", None),
            ("workspaces/proj", None),
            ("other/proj", None),
        ] {
            let place = Place::beside(&Path::new(COPIES).join(workspace), "source");
            let expected = view.map(|view| Path::new(COPIES).join(view));
            assert_eq!(place.as_ref().map(Place::root), expected, "{workspace}");
            if let Some(place) = place {
                assert_eq!(place.workspace(), Path::new(COPIES).join(workspace));
            }
        }
        for path in [
            Path::new("/"),
            Path::new("proj"),
            Path::new("/w/../proj"),
            Path::new("/p/.supercov/workspaces/../proj"),
            Path::new(OsStr::from_bytes(b"/p/.supercov/workspaces/\xff/proj")),
        ] {
            assert_eq!(Place::beside(path, "source"), None, "{path:?}");
        }
    }

    #[test]
    fn a_program_has_a_view_where_it_was_started_in_a_copy() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let copies = root.join(".supercov/workspaces");
        let workspace = copies.join("workspace/repo/packages/a");
        for directory in ["src", "../b"] {
            fs::create_dir_all(workspace.join(directory)).unwrap();
        }
        fs::create_dir_all(copies.join("other/a")).unwrap();
        let started = |copy: Option<&Path>, directory: io::Result<PathBuf>| {
            Place::of_program("source", directory, |name| {
                assert_eq!(name, "SUPERCOV_PROJECT_ROOT");
                copy.map(|copy| copy.as_os_str().to_owned())
            })
        };
        let (place, local) = started(Some(&workspace), Ok(workspace.join("src"))).unwrap();
        assert_eq!(place.root(), copies.join("source/repo/packages/a"));
        assert_eq!(local, Path::new("repo/packages/a/src"));
        // Beside the package, where its repository has another.
        let (_, local) = started(Some(&workspace), Ok(workspace.join("../b"))).unwrap();
        assert_eq!(local, Path::new("repo/packages/b"));
        // By another name for the copy, which an argument may have too.
        for (link, target) in [("alias", &root), ("copies", &copies)] {
            let link = root.join(link);
            std::os::unix::fs::symlink(target, &link).unwrap();
            let named = link.join(copies.strip_prefix(target).unwrap());
            let named = named.join("workspace/repo/packages/a");
            let (place, _) = started(Some(&named), Ok(named.join("src"))).unwrap();
            let argument = named.join("src/a.js").into_os_string();
            if link.ends_with("alias") {
                assert_eq!(place.in_view(&argument), place.root().join("src/a.js"));
            } else {
                // Nothing in it says that it is one.
                assert_eq!(place.in_view(&argument), argument);
            }
        }
        // No run's, no copy, no directory, and one that is elsewhere.
        assert_eq!(started(None, Ok(workspace.clone())), None);
        assert_eq!(started(Some(&root.join("gone")), Ok(root.clone())), None);
        assert_eq!(
            started(Some(&copies.join("other/a")), Ok(root.clone())),
            None
        );
        assert_eq!(
            started(Some(&workspace), Err(io::Error::other("gone"))),
            None
        );
        assert_eq!(started(Some(&workspace), Ok(root)), None);
    }

    #[test]
    fn a_path_in_the_copy_is_the_views_to_a_program_in_it() {
        let place = Place::beside(Path::new("/w/.supercov/workspaces/workspace/p"), "source");
        let place = place.unwrap();
        for (argument, given) in [
            (
                "--config=/w/.supercov/workspaces/workspace/p/biome.json",
                "--config=/w/.supercov/workspaces/source/p/biome.json",
            ),
            ("src/a.js", "src/a.js"),
            // The project's own, and another run's copy.
            ("/w/biome.json", "/w/biome.json"),
            (
                "/w/.supercov/workspaces/workspace-2/p",
                "/w/.supercov/workspaces/workspace-2/p",
            ),
        ] {
            assert_eq!(place.in_view(OsStr::new(argument)), given);
        }
        // An argument that is no text is passed on as it is, and any is where
        // the way to the copy is none.
        let unread = OsStr::from_bytes(b"/w/.supercov/workspaces/workspace/\xff");
        assert_eq!(place.in_view(unread), unread);
        let unnamed = Path::new(OsStr::from_bytes(b"/\xff/.supercov/workspaces/workspace/p"));
        let unnamed = Place::beside(unnamed, "source").unwrap();
        assert_eq!(unnamed.in_view(OsStr::new("--fix")), "--fix");

        // Of its environment, what says where it is.
        let copy = "/w/.supercov/workspaces/workspace/p";
        let mut command = Command::new("biome");
        let variables = [
            "PWD",
            "Path",
            "npm_package_json",
            "NODE_OPTIONS",
            "npm_command",
        ]
        .map(|name| {
            let value = match name {
                "npm_command" => "run".into(),
                _ => format!("{copy}/{name}"),
            };
            (OsString::from(name), value.into())
        });
        place.enter(&mut command, Path::new("p/src"), variables);
        assert_eq!(
            command.get_current_dir(),
            Some(Path::new("/w/.supercov/workspaces/source/p/src"))
        );
        let changed = command
            .get_envs()
            .map(|(name, value)| (name.to_str().unwrap(), value.unwrap().to_str().unwrap()))
            .collect::<Vec<_>>();
        let view = |name: &str| format!("/w/.supercov/workspaces/source/p/{name}");
        assert_eq!(
            changed,
            [
                ("PWD", &*view("PWD")),
                ("Path", &*view("Path")),
                ("npm_package_json", &*view("npm_package_json")),
            ]
        );
    }

    #[test]
    fn what_is_beside_a_copy_for_it_is_its_views_and_their_locks() {
        let root = tempfile::tempdir().unwrap();
        for name in [
            "workspace",
            "workspace-2",
            "source",
            "source-2",
            "types",
            "types.lock",
            "types.2",
            "types.2.lock",
            "types-2",
            "types.3-2",
            "types.3-2.lock",
            "types.x",
            "typescript",
            "source-12",
        ] {
            fs::write(root.path().join(name), "").unwrap();
        }
        let beside = |copy: &str| {
            let mut names = beside(&root.path().join(copy))
                .iter()
                .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        assert_eq!(
            beside("workspace"),
            ["source", "types", "types.2", "types.2.lock", "types.lock"]
        );
        assert_eq!(
            beside("workspace-2"),
            ["source-2", "types-2", "types.3-2", "types.3-2.lock"]
        );
        assert_eq!(beside("workspace-3"), [""; 0]);
        assert_eq!(beside("other"), [""; 0]);
        assert_eq!(super::beside(&root.path().join("gone/workspace")).len(), 0);
    }

    #[test]
    fn files_on_two_devices_are_two_files() {
        let file = fs::metadata(std::env::current_exe().unwrap()).unwrap();
        let device = fs::metadata("/dev/null").unwrap();
        assert!(!same_file(&file, &device));
        assert!(same_file(&file, &file));
    }

    #[test]
    fn a_path_below_a_file_cannot_be_removed() {
        let file = std::env::current_exe().unwrap();
        let error = remove(&file.join("child")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotADirectory);
    }

    #[test]
    fn a_view_has_what_is_put_there_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let (from, view) = (root.path().join("from"), root.path().join("view"));
        fs::create_dir(&from).unwrap();
        for name in ["a", "b"] {
            fs::write(from.join(name), name).unwrap();
        }
        // A file where the view goes, and in the view what an earlier one had.
        fs::write(&view, "").unwrap();
        for _ in 0..2 {
            mirror(&from, &view, |entry, to| {
                assert_eq!(to.parent(), Some(&*view));
                if entry.file_name() == "b" {
                    return Ok(false);
                }
                link_file(&entry.path(), to).map(|()| true)
            })
            .unwrap();
            assert!(same_file(
                &fs::metadata(from.join("a")).unwrap(),
                &fs::metadata(view.join("a")).unwrap()
            ));
            assert!(!view.join("b").exists());
            assert!(!view.join("c").exists());
            fs::create_dir_all(view.join("c/d")).unwrap();
        }
        // One that is removed while it is laid out, half of it there.
        let halfway = |entry: &fs::DirEntry, to: &Path| {
            fs::create_dir_all(to)?;
            fs::metadata(entry.path().join("gone")).map(|_| true)
        };
        fs::create_dir(from.join("d")).unwrap();
        mirror(&from.join("d"), &view.join("d"), halfway).unwrap();
        fs::create_dir(from.join("d/e")).unwrap();
        for view in [view.join("d"), view.join("f")] {
            mirror(&from.join("d"), &view, halfway).unwrap();
            assert_eq!(sorted_entries(&view).unwrap().len(), 0);
        }
        // A file system without hard links has a copy.
        crate::fault::during("fs.hard_link", || {
            link_file(&from.join("b"), &view.join("b"))
        })
        .unwrap();
        assert_eq!(fs::read_to_string(view.join("b")).unwrap(), "b");
        assert!(!same_file(
            &fs::metadata(from.join("b")).unwrap(),
            &fs::metadata(view.join("b")).unwrap()
        ));
    }
}
