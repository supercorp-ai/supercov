//! Isolated project snapshots and crash-recoverable stable build cache.

use crate::ant_build::normalized;
use crate::dependents::{Dependents, Packages};
use crate::fault_process::Launch;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    ops::ControlFlow,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::fault_fs::{self as fs, OpenOptions};
use crate::lifecycle::{LifecycleError, ProjectLock, remove_scratch_tree_deferred};
use crate::links::{Links, remove};
use crate::source_view::sorted_entries;

pub(crate) const WORKSPACE_MARKER: &str = ".supercov-workspace-store";
pub(crate) const WORKSPACE_MARKER_CONTENTS: &[u8] =
    b"Supercov instrumented workspace. Safe to delete.\n";
/// What the project's own directory has that no copy of it does.
const ROOT_EXCLUSIONS: &[&str] = &[".git", ".supercov", ".mcdc-pool", "node_modules"];
/// What the project's own directory has of these is what a build or a tool
/// made, but for what git has of it ([`in_outputs`]): that is source.
const ROOT_OUTPUTS: &[&str] = &[
    ".cache",
    "build",
    "dist",
    ".next",
    ".nuxt",
    ".output",
    "coverage",
    "playwright-report",
    "test-results",
    "target",
];
const NESTED_EXCLUSIONS: &[&str] = &[".supercov", ".mcdc-pool"];

/// Whether a run's copy has no file at `local`, a path in the project, for
/// its name or that of a directory it is in: build output, unless git has it,
/// or what is Supercov's own. A dependency is in the copy as a link, which leads out of
/// it.
pub(crate) fn is_left_out(local: &Path) -> bool {
    let names = || local.iter().filter_map(std::ffi::OsStr::to_str);
    names()
        .take(1)
        .any(|first| ROOT_EXCLUSIONS.contains(&first) || ROOT_OUTPUTS.contains(&first))
        || names().any(|name| name == "node_modules" || NESTED_EXCLUSIONS.contains(&name))
}

/// Whether `local`, a path in the project as [`local_name`] has it, is a
/// lock Gradle took on what it keeps in `.gradle`. The build that took it may
/// be running still, an IDE's or the one that started this run, and Windows
/// then lets nothing read the file: the copy failed on `checksums.lock`. What
/// a lock guards is no use without it, and Gradle makes it again, as in a
/// fresh checkout.
fn is_gradle_lock(local: &str) -> bool {
    local.ends_with(".lock") && local.split('/').any(|name| name == ".gradle")
}

/// Whether the copy uses a virtual environment of the project's own, linked
/// in rather than copied: what the command does to it, it does to the
/// project's. Read to the depth a project keeps one at -- `.venv`, or a
/// service's `api/.venv`.
pub fn links_a_virtual_environment(workspace: &Path) -> bool {
    fn search(directory: &Path, depth: usize) -> bool {
        // fault-site: workspace.search.read-dir
        let Ok(entries) = fs::read_dir(directory) else {
            return false;
        };
        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            let name = entry.file_name();
            // fault-site: workspace.search.symlink-metadata
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                return false;
            };
            if metadata.file_type().is_symlink() {
                return path.join("pyvenv.cfg").is_file();
            }
            depth > 0
                && metadata.is_dir()
                && name != "node_modules"
                && name != ".supercov"
                && name != ".git"
                && search(&path, depth - 1)
        })
    }
    search(workspace, 2)
}
static UNIQUE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub enum WorkspaceError {
    Io { path: PathBuf, source: io::Error },
    UnsafePath(PathBuf),
    UnsupportedEntry(PathBuf),
    MissingLock,
    Lifecycle(LifecycleError),
    UnsupportedPlatform(&'static str),
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::UnsafePath(path) => {
                write!(formatter, "unsafe workspace path: {}", path.display())
            }
            Self::UnsupportedEntry(path) => {
                write!(
                    formatter,
                    "unsupported filesystem entry in isolated project: {}",
                    path.display()
                )
            }
            Self::MissingLock => write!(
                formatter,
                "isolated workspace preparation requires the active project lock"
            ),
            Self::Lifecycle(error) => write!(formatter, "{error}"),
            Self::UnsupportedPlatform(reason) => {
                write!(formatter, "unsupported workspace platform: {reason}")
            }
        }
    }
}

impl std::error::Error for WorkspaceError {}

impl From<LifecycleError> for WorkspaceError {
    fn from(value: LifecycleError) -> Self {
        Self::Lifecycle(value)
    }
}

/// Leftover tool state -- a Chrome test profile linking into /tmp was the
/// field case -- must not abort measurement. The mirror omits the entry:
/// nothing outside the project is ever followed, and a test that truly needs
/// the link fails visibly inside the workspace with this line as the cause.
fn omit_escaping_link(path: &Path, target: &Path) {
    eprintln!(
        "[supercov] omitting symlink outside the isolated project: {} -> {}",
        path.display(),
        target.display()
    );
}

/// `fs::canonicalize` on Windows returns a verbatim path -- `\\?\C:\...` or
/// `\\?\UNC\server\share\...` -- and that prefix does not survive contact with
/// anything else: Node's pathToFileURL reads `?` as a UNC host, `Path::starts_with`
/// treats `\\?\C:\` and `C:\` as different prefixes so containment checks
/// misjudge every link, and the prefix shows up in every diagnostic. Canonical
/// paths are simplified back to the ordinary form at the one place they are
/// made, so nothing downstream ever sees the verbatim spelling.
#[track_caller]
pub(crate) fn canonicalize_simplified<P: AsRef<Path>>(path: P) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(simplified)
}

#[cfg(windows)]
pub(crate) fn simplified(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(strip_verbatim) {
        Some(plain) => PathBuf::from(plain),
        None => path,
    }
}

#[cfg(not(windows))]
pub(crate) fn simplified(path: PathBuf) -> PathBuf {
    path
}

/// The pure string half, kept host-independent so it can be tested anywhere:
/// `\\?\C:\a` -> `C:\a`, `\\?\UNC\srv\share\a` -> `\\srv\share\a`, and `None`
/// for a path that carries no verbatim prefix.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn strip_verbatim(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{unc}"));
    }
    let mut chars = rest.chars();
    let drive = chars.next()?;
    if drive.is_ascii_alphabetic() && chars.next() == Some(':') {
        return Some(rest.to_owned());
    }
    None
}

/// The `file://` URL for an absolute path, the way Node's `pathToFileURL`
/// derives it. Node takes a bare `--import=C:\...` for a URL with scheme `c:`
/// and refuses it -- ERR_UNSUPPORTED_ESM_URL_SCHEME -- while `/abs/path` has no
/// colon and passes, which is why every POSIX run worked and every Windows run
/// died in the first Node child. Windows paths reach here already simplified
/// (no `\\?\`); `\` becomes `/`, a drive path becomes `file:///C:/...`, a UNC
/// path `file://server/share/...`, and every byte outside the URL-safe set is
/// percent-encoded so a space or a `#` in a temp directory cannot break it.
pub(crate) fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    file_url_from_slash_path(&text)
}

/// The pure half: `slash_path` uses `/` separators on every host.
pub(crate) fn file_url_from_slash_path(slash_path: &str) -> String {
    let mut url = String::from("file://");
    let mut rest = slash_path;
    if let Some(unc) = rest.strip_prefix("//") {
        // `//server/share/dir` -> `file://server/share/dir`: the host is the server.
        let (host, tail) = unc.split_once('/').unwrap_or((unc, ""));
        url.push_str(host);
        rest = tail;
        url.push('/');
    } else if !rest.starts_with('/') {
        // A drive path such as `C:/dir`.
        url.push('/');
    }
    for byte in rest.bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':');
        if keep {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

pub(crate) fn io_error(path: &Path, source: io::Error) -> WorkspaceError {
    WorkspaceError::Io {
        path: path.to_owned(),
        source,
    }
}

fn unique() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

/// A project a lock is taken on is a directory with a name: the lock refuses
/// any other root.
const NAMED: &str = "a locked project has a name";

fn project_name(root: &Path) -> Result<&std::ffi::OsStr, WorkspaceError> {
    root.file_name()
        .ok_or_else(|| WorkspaceError::UnsafePath(root.into()))
}

/// The git repository a project is a directory of, when it is not the
/// repository itself: a package in a monorepo. None for a project inside one
/// of Supercov's own copies, which is never laid out again.
fn enclosing_repository(root: &Path) -> Option<(&Path, &Path)> {
    let repository = root
        .ancestors()
        .skip(1)
        .find(|directory| directory.file_name().is_some() && directory.join(".git").exists())?;
    let relative = root.strip_prefix(repository);
    let relative = relative.expect("a root is under its ancestors");
    if relative
        .components()
        .any(|component| component.as_os_str() == ".supercov")
    {
        return None;
    }
    Some((repository, relative))
}

/// Where in a copy directory the project's copy sits: under its own name, or,
/// within its repository or the tree its Ant build reaches (`enclosing_tree`),
/// so that what its suite reaches as `../` is where it is in the checkout.
fn copy_layout(root: &Path) -> Result<PathBuf, WorkspaceError> {
    match enclosing_tree(root) {
        // The tree under its own name, then the way down to the package.
        Some((tree, relative)) => Ok(Path::new(tree.file_name().expect(NAMED)).join(relative)),
        None => Ok(PathBuf::from(project_name(root)?)),
    }
}

/// Around a package's copy, the rest of its repository: each directory on
/// the way up holds links to its entries in the checkout. A Playwright
/// `webServer` running `go run ../cmd/testserver`, or a tsconfig extending
/// `../../tsconfig.base.json`, found nothing beside a copy of the package
/// alone. What lies outside the package is the checkout's, as when the suite
/// runs there, but for each package of `beside` that uses it, which is copied
/// too (see `dependents`), and `.git` is never shared. Best effort. Returns
/// the packages that were copied.
fn link_repository_around<Operations: WorkspaceOperations>(
    root: &Path,
    workspace: &Path,
    beside: &Beside,
    operations: &mut Operations,
) -> Vec<Whole> {
    let Some((tree, project)) = enclosing_tree(root).inspect(|_| relink_around(root, workspace))
    else {
        return Vec::new();
    };
    let mut around = Around {
        root,
        beside,
        tree: &tree,
        copy: tree_around(workspace, &project),
        project: &project,
        operations,
        whole: Vec::new(),
    };
    // Each directory from the package's up to the repository.
    let above = project.ancestors().skip(1);
    above.for_each(|directory| around.level(directory));
    around.whole
}

/// The copy of the tree that `workspace` is the project's in: `project` is its
/// path in the tree.
fn tree_around<'a>(workspace: &'a Path, project: &Path) -> &'a Path {
    let mut above = workspace.ancestors();
    let tree = above.nth(project.components().count());
    tree.expect("a copy is laid out as its tree is")
}

/// The packages beside the project's own files, and which of them its copy has
/// whole.
#[derive(Debug)]
struct Beside {
    packages: Packages,
    dependents: Dependents,
    /// What is around the copy, where that is laid out already.
    around: Option<LaidOut>,
}

/// What is around a run's copy before that is there. Of a run that ends first,
/// nothing is left of it.
#[derive(Debug)]
struct LaidOut {
    root: PathBuf,
    workspace: PathBuf,
    whole: Vec<Whole>,
    /// The newest time of a file that was copied.
    newest: SystemTime,
    /// Whether the copy is there.
    stays: bool,
}

impl LaidOut {
    fn new(root: &Path, workspace: PathBuf, beside: &Beside) -> Self {
        let mut operations = TimedOperations { newest: UNIX_EPOCH };
        // Where that cannot be made the copy cannot, and says so.
        let _ = std::fs::create_dir_all(workspace.parent().expect("workspace parent"));
        let whole = link_repository_around(root, &workspace, beside, &mut operations);
        Self {
            root: root.to_owned(),
            workspace,
            whole,
            newest: operations.newest,
            stays: false,
        }
    }
}

impl Drop for LaidOut {
    fn drop(&mut self) {
        if !self.stays {
            clear_around(&self.root, &self.workspace);
        }
    }
}

impl Beside {
    /// Those of the project at `root`, a path without links, that `command`
    /// tests.
    fn of(root: &Path, command: &[String]) -> Self {
        let packages = Packages::of(root);
        #[cfg(unix)]
        let dependents = Dependents::of(&packages, command);
        // Windows links each dependency to where it is installed.
        #[cfg(not(unix))]
        let (dependents, _) = (Dependents::default(), command);
        Self {
            packages,
            dependents,
            around: None,
        }
    }

    /// For a run that measures none of what they use: each is a link.
    fn linked(root: &Path) -> Self {
        let (tree, project) = (root.to_owned(), PathBuf::new());
        Self {
            packages: Packages { tree, project },
            dependents: Dependents::default(),
            around: None,
        }
    }
}

/// A package beside the project's that its copy has whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Whole {
    pub(crate) package: PathBuf,
    pub(crate) copy: PathBuf,
}

/// What is around a package's copy, as it is laid out.
struct Around<'a, Operations> {
    root: &'a Path,
    #[cfg_attr(windows, allow(dead_code))]
    beside: &'a Beside,
    tree: &'a Path,
    copy: &'a Path,
    /// The project's path in both.
    project: &'a Path,
    #[cfg_attr(windows, allow(dead_code))]
    operations: &'a mut Operations,
    whole: Vec<Whole>,
}

impl<Operations: WorkspaceOperations> Around<'_, Operations> {
    /// Lays out what `directory` of the tree has, except the project, and
    /// nothing else: a run that was killed has cleared nothing.
    fn level(&mut self, directory: &Path) {
        let mut there = self.left_in(directory);
        // fault-site: workspace.link-repository-around
        let entries = fs::read_dir(self.tree.join(directory))
            .into_iter()
            .flatten();
        for entry in entries.flatten() {
            let name = entry.file_name();
            // A lockfile is never reached as `../`, and a tool that takes the
            // topmost one as the root (Next.js) found the repository's twice,
            // beside the copy and in the checkout above `.supercov`, and warned
            // of a second lockfile the run alone had.
            let left = matches!(
                name.to_str(),
                Some(
                    ".git"
                        | ".supercov"
                        | "package-lock.json"
                        | "npm-shrinkwrap.json"
                        | "yarn.lock"
                        | "pnpm-lock.yaml"
                        | "bun.lock"
                        | "bun.lockb"
                )
            );
            let local = directory.join(&name);
            if !left && !self.project.starts_with(&local) {
                there.remove(&name);
                self.entry(&local);
            }
        }
        for name in there {
            // fault-site: workspace.around.left
            let _ = remove(self.root, &self.copy.join(directory).join(name));
        }
    }

    /// The names of what is in the copy's `directory` from the last run, but
    /// for the copy itself and what this run has beside it
    /// ([`beside_copy`], [`transaction_path`]).
    fn left_in(&self, directory: &Path) -> BTreeSet<std::ffi::OsString> {
        let name = self.project.file_name().expect(NAMED).to_string_lossy();
        let own = format!(".{name}.");
        // fault-site: workspace.around.read-dir
        fs::read_dir(self.copy.join(directory))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| {
                let is_own = self.project.parent() == Some(directory)
                    && name.to_string_lossy().starts_with(&own);
                !is_own && !self.project.starts_with(directory.join(name))
            })
            .collect()
    }

    /// Makes the copy's `local` what it is to be, whatever the last run left
    /// there.
    fn entry(&mut self, local: &Path) {
        let (from, to) = (self.tree.join(local), self.copy.join(local));
        #[cfg(unix)]
        if self.is_made(local, &from, &to) {
            return;
        }
        let _ = remove(self.root, &to);
        let directory = fs::metadata(&from).is_ok_and(|metadata| metadata.is_dir());
        // Windows: a file link needs a privilege a junction does not.
        if create_link(&from, &to, directory).is_err() && !directory {
            let _ = fs::copy(&from, &to);
        }
    }

    /// Makes `to` a directory of the copy's own, where the one at `from` is a
    /// package that uses the project, or leads to one. Returns whether it is.
    #[cfg(unix)]
    fn is_made(&mut self, local: &Path, from: &Path, to: &Path) -> bool {
        let dependents = &self.beside.dependents;
        let (whole, names) = (dependents.hold(local), dependents.are_named_in(local));
        if !(whole || names || dependents.any_in(local))
            || !fs::symlink_metadata(from).is_ok_and(|metadata| metadata.is_dir())
        {
            return false;
        }
        let made = self.written_down(to).and_then(|()| {
            if names {
                return Linking::of(self.root, self.beside, local).modules(from, to);
            }
            // fault-site: workspace.around.remove
            remove(self.root, to)?;
            if whole {
                return self.whole(local, from, to);
            }
            // fault-site: workspace.around.create-dir
            fs::create_dir(to).map_err(|error| io_error(to, error))?;
            self.level(local);
            Ok(())
        });
        made.is_ok()
    }

    /// Notes that `to` is no link, before it is there: a run that is killed
    /// leaves it, and the next one makes it again.
    #[cfg(unix)]
    fn written_down(&self, to: &Path) -> Result<(), WorkspaceError> {
        let copy = copy_directory_of(to).expect("it is around a copy");
        let local = to.strip_prefix(&copy).expect("it is in the copy");
        record_unfolded(&copy, local).map_err(|error| io_error(&copy, error))
    }

    /// Copies a package, with the build it has: that is what is imported.
    #[cfg(unix)]
    fn whole(&mut self, local: &Path, from: &Path, to: &Path) -> Result<(), WorkspaceError> {
        let mut walk = Walk {
            roots: CopyRoots {
                source: self.tree,
                destination: self.copy,
                final_destination: self.copy,
                canonical_source: self.tree,
                left: &BTreeSet::new(),
                asked: Asked::default(),
            },
            beside: Some(from),
            files: Vec::new(),
            left_out: BTreeMap::new(),
        };
        walk.directory(from, to, &local_name(local))?;
        // What is no package's own, as another checkout, has no copy.
        if !fs::symlink_metadata(to).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(WorkspaceError::UnsupportedEntry(from.to_owned()));
        }
        self.operations.copy_files(&walk.files)?;
        self.whole.push(Whole {
            package: from.to_owned(),
            copy: to.to_owned(),
        });
        Ok(())
    }
}

pub fn workspace_container(root: &Path) -> PathBuf {
    // Everything Supercov keeps in a project lives under .supercov: one
    // directory to gitignore, one directory to delete. Users interact with
    // their real files and the CLI; command outputs sync back after every
    // run, so nothing in the container is ever theirs to fetch.
    let preferred = root.join(".supercov/workspaces");
    if fs::symlink_metadata(&preferred).is_err() || owned_workspace_path(&preferred) {
        return preferred;
    }
    let digest = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
    for sequence in 0..1_024usize {
        let name = if sequence == 0 {
            format!(".supercov/workspaces-{}", &digest[..16])
        } else {
            format!(".supercov/workspaces-{}-{sequence}", &digest[..16])
        };
        let candidate = root.join(name);
        if fs::symlink_metadata(&candidate).is_err() || owned_workspace_path(&candidate) {
            return candidate;
        }
    }
    root.join(format!(".supercov/workspaces-{}-overflow", &digest[..16]))
}

/// A Cargo configuration in one of Supercov's own directories above the
/// isolated copy of `root`. Cargo reads `.cargo/config.toml` from every
/// ancestor of where it builds, so one there would change how the copy
/// builds -- `[env]`, a runner, an alias -- while the project's own `cargo
/// test` never sees it. The project's own `.cargo`, and those above the
/// project, apply to both and are not Supercov's to judge.
pub fn planted_cargo_configuration(root: &Path, workspace: &Path) -> Option<PathBuf> {
    if !workspace.starts_with(root) {
        return None;
    }
    // A repository's own, linked around a package's copy, applies to the
    // checkout too.
    let repository =
        enclosing_repository(root).and_then(|(path, _)| canonicalize_simplified(path).ok());
    workspace
        .ancestors()
        .skip(1)
        .take_while(|directory| *directory != root)
        .map(|directory| directory.join(".cargo"))
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .find(|path| {
            repository.as_ref().is_none_or(|repository| {
                !canonicalize_simplified(path).is_ok_and(|real| real.starts_with(repository))
            })
        })
}

/// The directory, in the container, that holds a copy of the project:
/// `workspace` for the first, the one a run alone takes, and `workspace-2`
/// for the one a run takes while the first is in use.
fn copy_directory_name(copy: usize) -> String {
    if copy <= 1 {
        "workspace".into()
    } else {
        format!("workspace-{copy}")
    }
}

/// Everything in the container that belongs to one copy: the copy, and what
/// is beside it for the programs that read its files themselves.
pub(crate) fn copy_directories(container: &Path, copy: usize) -> Vec<PathBuf> {
    let copy = container.join(copy_directory_name(copy));
    let views = crate::source_view::beside(&copy);
    std::iter::once(copy).chain(views).collect()
}

/// Where the copy a run holds is.
pub fn cached_workspace_path(root: &Path, lock: &ProjectLock) -> PathBuf {
    copy_path(root, lock.copy()).expect(NAMED)
}

/// Where one of the project's copies is, by its number.
pub fn copy_path(root: &Path, copy: usize) -> Result<PathBuf, WorkspaceError> {
    Ok(workspace_container(root)
        .join(copy_directory_name(copy))
        .join(copy_layout(root)?))
}

/// The project's copies that there are.
pub(crate) fn copies(root: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(workspace_container(root))
        .into_iter()
        .flatten();
    let numbers = entries.flatten().filter_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        let number = name.strip_prefix("workspace")?.strip_prefix('-');
        number.map_or(Some(1), |number| number.parse::<usize>().ok())
    });
    let numbers = numbers.collect::<BTreeSet<_>>().into_iter();
    numbers
        .filter_map(|copy| copy_path(root, copy).ok())
        .collect()
}

pub fn isolated_workspace_path(root: &Path, run_id: &str) -> Result<PathBuf, WorkspaceError> {
    if run_id.is_empty()
        || run_id == "."
        || run_id == ".."
        || run_id
            .chars()
            .any(|character| matches!(character, '/' | '\\' | '\0') || character.is_control())
    {
        return Err(WorkspaceError::UnsafePath(PathBuf::from(run_id)));
    }
    Ok(workspace_container(root)
        .join("work")
        .join(run_id)
        .join(copy_layout(root)?))
}

/// Whether a directory is a linked worktree: its `.git` is a file naming a
/// directory under the repository's `.git/worktrees`. A submodule's names one
/// under `.git/modules`, and is part of the project.
fn linked_worktree(path: &Path) -> bool {
    fs::read_to_string(path.join(".git")).is_ok_and(|text| {
        text.strip_prefix("gitdir:").is_some_and(|gitdir| {
            Path::new(gitdir.trim())
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|parent| parent == "worktrees")
        })
    })
}

pub(crate) fn owned_workspace_path(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
        && fs::symlink_metadata(path.join(WORKSPACE_MARKER))
            .is_ok_and(|metadata| metadata.file_type().is_file())
        && fs::read(path.join(WORKSPACE_MARKER))
            .is_ok_and(|contents| contents == WORKSPACE_MARKER_CONTENTS)
}

pub(crate) fn ensure_container(root: &Path) -> Result<PathBuf, WorkspaceError> {
    let container = workspace_container(root);
    let mut created = false;
    match fs::symlink_metadata(&container) {
        Ok(metadata) if !metadata.file_type().is_dir() => {
            return Err(WorkspaceError::UnsafePath(container));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let store = container.parent().expect("container parent");
            // fault-site: workspace.ensure-container
            fs::create_dir_all(store).map_err(|source| io_error(store, source))?;
            // One directory covers everything Supercov writes; make Git
            // ignore it without the user touching their own .gitignore.
            let store_ignore = root.join(".supercov/.gitignore");
            if fs::symlink_metadata(&store_ignore).is_err() {
                let _ = fs::write(&store_ignore, b"*\n");
            }
            // Made complete and then named, in one step. A run starting at
            // the same moment took a container that existed and did not yet
            // hold its marker for someone else's directory, kept its copy in
            // another, and then could not find it.
            let made = store.join(format!(".workspaces-{}", unique()));
            fs::create_dir(&made).map_err(|source| io_error(&made, source))?;
            // fault-site: workspace.ensure-container.write-marker
            fs::write(made.join(WORKSPACE_MARKER), WORKSPACE_MARKER_CONTENTS)
                .map_err(|source| io_error(&made, source))?;
            // fault-site: workspace.ensure-container.name
            match fs::rename(&made, &container) {
                Ok(()) => created = true,
                // Another run named its own first.
                Err(_) => {
                    let _ = fs::remove_dir_all(&made);
                }
            }
        }
        Err(source) => return Err(io_error(&container, source)),
    }
    let result = (|| {
        if !created && !owned_workspace_path(&container) {
            return Err(WorkspaceError::UnsafePath(container.clone()));
        }
        for (name, contents) in [
            (".gitignore", b"*\n".as_slice()),
            (WORKSPACE_MARKER, WORKSPACE_MARKER_CONTENTS),
        ] {
            let path = container.join(name);
            match crate::fault::io("workspace-file", io::ErrorKind::PermissionDenied, || {
                fs::open_with(OpenOptions::new().write(true).create_new(true), &path)
            }) {
                Ok(mut file) => fs::write_all(&mut file, contents)
                    .and_then(|_| fs::sync_all(&file))
                    .map_err(|source| io_error(&path, source))?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    // The marker's contents were checked as the container
                    // was found, or written as it was made.
                    if !fs::symlink_metadata(&path)
                        .is_ok_and(|metadata| metadata.file_type().is_file())
                    {
                        return Err(WorkspaceError::UnsafePath(path));
                    }
                }
                Err(source) => return Err(io_error(&path, source)),
            }
        }
        Ok(container.clone())
    })();
    if result.is_err() && created {
        let _ = fs::remove_dir_all(&container);
    }
    result
}

pub(crate) fn lexical_normalize(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(value) => normalized.push(value),
        }
    }
    Some(normalized)
}

fn inside(root: &Path, path: &Path) -> bool {
    // What is left of a path past its root is empty only when it is the
    // root, answered first.
    path == root
        || path.strip_prefix(root).is_ok_and(|local| {
            local
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        })
}

trait WorkspaceOperations: Send {
    /// Copies each file to the path given with it.
    fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError>;
    fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError>;
}

struct SystemWorkspaceOperations;

impl WorkspaceOperations for SystemWorkspaceOperations {
    fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError> {
        for_each_file(files, copy_file).map(drop)
    }

    fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError> {
        // Not synced, as no file of the copy is: a copy a power cut left torn
        // is torn with its directory synced too, and the next run makes it
        // again. On a busy disk the sync held a run up for half a second.
        // fault-site: workspace.rename
        fs::rename(source, destination).map_err(|error| io_error(destination, error))
    }
}

/// What `copy` gives for each file, made on several cores; where it fails
/// for some, the first of those in the files' order.
fn for_each_file<T: Send>(
    files: &[(PathBuf, PathBuf)],
    copy: impl Fn(&Path, &Path) -> Result<T, WorkspaceError> + Sync,
) -> Result<Vec<T>, WorkspaceError> {
    crate::threads::parallel_map_up_to(files, files.len().div_ceil(16), |(source, destination)| {
        copy(source, destination)
    })
    .into_iter()
    .collect()
}

/// Copies a file of the project, and says what it is like there: nothing
/// where it has gone since it was listed, as an editor's or a watcher's own
/// files do.
fn copy_file(source: &Path, destination: &Path) -> Result<Option<fs::Metadata>, WorkspaceError> {
    // Per-file APFS clonefile calls can cost tens of milliseconds for tiny
    // files—far more than copying their bytes. Preserve CoW for genuinely
    // large artifacts, while ordinary source/config files take the fast
    // portable path.
    const REFLINK_MINIMUM_BYTES: u64 = 1024 * 1024;
    let metadata = match fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(source, error)),
    };
    if metadata.len() < REFLINK_MINIMUM_BYTES {
        // fault-site: workspace.copy-file
        fs::copy(source, destination).map(drop)
    } else {
        reflink_copy::reflink_or_copy(source, destination).map(drop)
    }
    .map_err(|error| io_error(destination, error))?;
    Ok(Some(metadata))
}

#[cfg(unix)]
#[track_caller]
pub(crate) fn create_link(target: &Path, destination: &Path, _directory: bool) -> io::Result<()> {
    fs::symlink(target, destination)
}

#[cfg(windows)]
#[track_caller]
pub(crate) fn create_link(target: &Path, destination: &Path, directory: bool) -> io::Result<()> {
    if directory {
        // Junctions work on ordinary NTFS installations without requiring
        // Developer Mode or SeCreateSymbolicLinkPrivilege. This is the common
        // path for dependency mounts and internal directory links. A project
        // may still live on a non-NTFS/network filesystem where junctions are
        // unavailable but unprivileged symlinks are enabled, so preserve that
        // valid fallback instead of assuming one Windows filesystem.
        match junction::create(target, destination) {
            Ok(()) => Ok(()),
            Err(junction_error) => {
                let _ = fs::remove_dir(destination);
                fs::symlink_dir(target, destination).map_err(
                    |symlink_error| {
                        io::Error::new(
                            symlink_error.kind(),
                            format!(
                                "junction creation failed ({junction_error}); directory symlink fallback failed ({symlink_error})"
                            ),
                        )
                    },
                )
            }
        }
    } else {
        // A project that already contains a file symlink necessarily runs in
        // an environment capable of creating one. Do not silently copy it:
        // that can change Node realpath/module-identity semantics.
        fs::symlink_file(target, destination)
    }
}

/// Clone a directory copy-on-write. `false` means the platform or filesystem
/// cannot (Linux has no directory reflink; APFS refuses across volumes and for
/// trees holding entries a clone cannot carry), and the caller falls back to
/// entry links. Any partial destination is removed first so the fallback
/// starts from a clean slate.
#[cfg(target_os = "macos")]
fn clone_directory(source: &Path, destination: &Path) -> bool {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let (Ok(source_c), Ok(destination_c)) = (
        CString::new(source.as_os_str().as_bytes()),
        CString::new(destination.as_os_str().as_bytes()),
    ) else {
        return false;
    };
    // SAFETY: both arguments are valid NUL-terminated paths that outlive the
    // call, and clonefile touches nothing else.
    let status = crate::fault::libc("directory-clone", libc::EXDEV, || unsafe {
        libc::clonefile(source_c.as_ptr(), destination_c.as_ptr(), 0)
    });
    if status == 0 {
        return true;
    }
    let _ = fs::remove_dir_all(destination);
    false
}

/// `source` at `destination` without copying bytes: cloned where the file
/// system clones directories, hard-linked where it cannot.
#[cfg(target_os = "macos")]
pub(crate) fn linked_directory(source: &Path, destination: &Path) -> bool {
    clone_directory(source, destination) || hard_link_tree(source, destination)
}

/// Elsewhere no file system in common use clones a directory, so a tree is
/// only ever hard-linked.
#[cfg(not(target_os = "macos"))]
pub(crate) fn linked_directory(source: &Path, destination: &Path) -> bool {
    hard_link_tree(source, destination)
}

/// Makes at `to` the link there is at `from`, in another tree.
#[cfg(unix)]
fn same_link(from: &Path, to: &Path) -> io::Result<()> {
    fs::symlink(fs::read_link(from)?, to)
}

/// Windows names a directory's place in a link to it, and it is in another
/// place in another tree.
#[cfg(windows)]
fn same_link(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Materialise `source` at `destination` without copying bytes: real
/// directories, one hard link per file, symlinks recreated verbatim. This is
/// the mount-safe form where a directory cannot be cloned (Linux has no
/// directory reflink): a container or VM that mounts the workspace sees real
/// dependency files where entry links would dangle. Hard links share inodes
/// with the originals, so an in-place write still reaches the user's tree --
/// the caveat entry links already carry -- but replacing an entry, which is
/// what npm does, only unlinks the workspace's name. `false` means the tree
/// could not be linked (another volume, protected files, an entry that is
/// neither file, directory nor symlink) and the caller falls back to entry
/// links after the partial destination is removed.
fn hard_link_tree(source: &Path, destination: &Path) -> bool {
    /// A directory and what is in it, but for its directories: those are what
    /// it gives.
    fn link((source, destination): &(PathBuf, PathBuf)) -> io::Result<Vec<(PathBuf, PathBuf)>> {
        let mut within = Vec::new();
        // fault-site: workspace.link.create-dir
        fs::create_dir(destination)?;
        // fault-site: workspace.link.read-dir
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let from = entry.path();
            let to = destination.join(entry.file_name());
            let file_type = fs::file_type(&entry)?;
            if file_type.is_dir() {
                within.push((from, to));
            } else if file_type.is_symlink() {
                same_link(&from, &to)?;
            } else if file_type.is_file() {
                fs::hard_link(&from, &to)?;
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "entry is neither a file, a directory nor a symlink",
                ));
            }
        }
        Ok(within)
    }
    // Side by side, those of one depth after those above them: installed
    // packages are thousands of directories.
    let linked = || {
        let mut directories = vec![(source.to_owned(), destination.to_owned())];
        loop {
            let limit = directories.len().div_ceil(8);
            directories = crate::threads::parallel_map_up_to(&directories, limit, link)
                .into_iter()
                .collect::<io::Result<Vec<_>>>()?
                .concat();
            if directories.is_empty() {
                return io::Result::Ok(());
            }
        }
    };
    if linked().is_ok() {
        return true;
    }
    let _ = fs::remove_dir_all(destination);
    false
}

#[derive(Clone, Copy)]
struct CopyRoots<'a> {
    source: &'a Path,
    destination: &'a Path,
    /// Read only for a Windows junction, which names its target absolutely.
    #[cfg_attr(not(windows), allow(dead_code))]
    final_destination: &'a Path,
    canonical_source: &'a Path,
    /// What the caller places in the copy itself, by its path in the project
    /// ([`local_name`]): a file it writes, or what it takes from the last
    /// copy. Copied here, that would only be removed again.
    left: &'a BTreeSet<String>,
    asked: Asked<'a>,
}

/// What a language's copy has otherwise than another's.
#[derive(Clone, Copy, Default)]
pub(crate) struct Asked<'a> {
    /// Directories of dependencies, by their paths in the project: linked
    /// where the file system can, and copied like the rest where it cannot.
    pub(crate) linked: &'a [String],
    /// Of [`ROOT_OUTPUTS`], the directories the copy has all the same.
    pub(crate) kept: &'a [&'a str],
}

/// A path within the project as [`CopyRoots::left`] has it, its parts joined
/// by `/`.
fn local_name(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The paths in the project at `root` that its copy has although they are in
/// one of its folders of build output, `outputs`: what git tracks there, and
/// what is new beside that and not ignored. A folder of which git has nothing
/// is output as a whole, and so is each where there is no git to ask.
fn in_outputs(root: &Path, outputs: &[&str]) -> Vec<String> {
    if outputs.is_empty() {
        return Vec::new();
    }
    let asked = ["ls-files", "-t", "-z", "--cached", "--others"];
    let asked = asked.iter().chain(&["--exclude-standard", "--"]);
    let asked = asked.chain(outputs).copied().collect::<Vec<_>>();

    let answer = git_answer(root, &asked).unwrap_or_default();
    let answer = String::from_utf8_lossy(&answer);
    // Each after a letter that says what git has of it, `?` where nothing.
    let listed = answer.split('\0').filter_map(|entry| entry.split_once(' '));
    let folder = |path: &str| path.split('/').next().map(str::to_owned);
    let tracked = listed.clone().filter(|(state, _)| *state != "?");
    let tracked = tracked.map(|(_, path)| folder(path));
    let tracked = tracked.collect::<BTreeSet<_>>();
    let listed = listed.filter(|(_, path)| tracked.contains(&folder(path)));
    // One in conflict is listed once for each side.
    let listed = listed.map(|(_, path)| path.trim_end_matches('/').to_owned());
    listed.collect::<BTreeSet<_>>().into_iter().collect()
}

/// Copies the project: its directories and links, then its files, on several
/// cores, with the links to its dependencies, unless `dependencies` has them,
/// made beside them. Of the files it leaves to the caller it returns what
/// each is like in the project, and with that what the copy is to have around
/// it.
fn copy_project<Operations: WorkspaceOperations>(
    roots: CopyRoots<'_>,
    dependencies: Option<Dependencies>,
    operations: &mut Operations,
) -> Result<(BTreeMap<String, fs::Metadata>, Beside), WorkspaceError> {
    let mut walk = Walk {
        roots,
        #[cfg(unix)]
        beside: None,
        files: Vec::new(),
        left_out: BTreeMap::new(),
        #[cfg(not(unix))]
        launchers: Vec::new(),
    };
    let outputs = ROOT_OUTPUTS.iter().copied();
    let outputs = outputs.filter(|name| !roots.asked.kept.contains(name));
    let outputs = outputs.filter(|name| roots.source.join(name).symlink_metadata().is_ok());
    let outputs = outputs.collect::<Vec<_>>();
    let (walked, source) = crate::threads::both(
        || walk.directory(roots.source, roots.destination, ""),
        || in_outputs(roots.source, &outputs),
    );
    walked?;
    for path in source {
        walk.of_an_output(&path)?;
    }
    let (copied, linked) = crate::threads::both(
        || operations.copy_files(&walk.files),
        || {
            let to = roots.destination.join("node_modules");
            let (own, beside) = match dependencies {
                Some(dependencies) => dependencies.place(&to)?,
                None => {
                    let beside = Beside::linked(roots.canonical_source);
                    let own = link_dependencies(roots.source, &beside, None, &to)?;
                    (own.unwrap_or_default(), beside)
                }
            };
            link_own_packages(roots.destination, &own, |copy| walk.has_yet_to_come(copy))
                .map(|()| beside)
        },
    );
    copied?;
    let beside = linked?;
    walk.files.clear();
    for folder in beside.dependents.built() {
        let (from, to) = (roots.source.join(folder), roots.destination.join(folder));
        walk.directory(&from, &to, &local_name(folder))?;
    }
    operations.copy_files(&walk.files)?;
    // Written over what was copied.
    #[cfg(not(unix))]
    for (tools, to) in &walk.launchers {
        crate::source_tools::place_launchers(tools, to).map_err(|error| io_error(to, error))?;
    }
    Ok((walk.left_out, beside))
}

/// What a package that is copied for what it uses has that nobody imports, and
/// that may be large.
#[cfg(unix)]
const NEVER_IMPORTED: [&str; 8] = [
    ".cache",
    ".next",
    ".nuxt",
    ".output",
    "coverage",
    "playwright-report",
    "test-results",
    "target",
];

/// The walk that makes a copy's directories and links, and lists its files.
struct Walk<'a> {
    roots: CopyRoots<'a>,
    /// The package it copies, where that is one beside the project.
    #[cfg(unix)]
    beside: Option<&'a Path>,
    /// Each file to copy, and where to.
    files: Vec<(PathBuf, PathBuf)>,
    left_out: BTreeMap<String, fs::Metadata>,
    /// Where a nested `node_modules` keeps its tools, and where its copy does.
    #[cfg(not(unix))]
    launchers: Vec<(PathBuf, PathBuf)>,
}

impl Walk<'_> {
    /// Whether a file will be at `copy`, which is not there yet.
    fn has_yet_to_come(&self, copy: &Path) -> bool {
        self.files.iter().any(|(_, to)| to == copy)
            || copy
                .strip_prefix(self.roots.destination)
                .is_ok_and(|local| self.left_out.contains_key(&local_name(local)))
    }

    /// Copies the directory `source` to `destination`, except its files.
    /// `local` is its path in the project, empty for the project itself.
    fn directory(
        &mut self,
        source: &Path,
        destination: &Path,
        local: &str,
    ) -> Result<(), WorkspaceError> {
        // fault-site: workspace.walk.read-dir
        let entries = sorted_entries(source).map_err(|error| io_error(source, error))?;
        let root_level = local.is_empty();
        if !root_level {
            let holds = |name: &str| entries.iter().any(|entry| entry.file_name() == name);
            if holds(WORKSPACE_MARKER) && owned_workspace_path(source) {
                return Ok(());
            }
            // Another checkout of the repository (`git worktree add`, as an
            // agent's worktrees under `.claude/worktrees`) is not the
            // project: copied, twenty of them made the copy 96 GB and twenty
            // minutes, their build outputs and all.
            if holds(".git") && linked_worktree(source) {
                return Ok(());
            }
            // A Python virtual environment is never instrumented, and copied
            // it loses its interpreter: `bin/python` links outside the
            // project, and such links are left out, so a server started as
            // `.venv/bin/python` did not start at all. The copy uses the
            // environment itself.
            if holds("pyvenv.cfg") && source.join("pyvenv.cfg").is_file() {
                // fault-site: workspace.walk.link-environment
                return create_link(source, destination, true)
                    .map_err(|error| io_error(destination, error));
            }
            // Never the root's: that one is excluded below.
            #[cfg(unix)]
            if source.ends_with("node_modules") {
                return link_nested_node_modules(source, destination, &entries);
            }
        }
        // fault-site: workspace.walk.create-dir-all
        fs::create_dir_all(destination).map_err(|error| io_error(destination, error))?;
        for entry in entries {
            let from = entry.path();
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| WorkspaceError::UnsafePath(from.clone()))?;
            let left_out = root_level
                && (ROOT_EXCLUSIONS.contains(&name)
                    || ROOT_OUTPUTS.contains(&name) && !self.roots.asked.kept.contains(&name));
            if left_out || NESTED_EXCLUSIONS.contains(&name) {
                continue;
            }
            let to = destination.join(name);
            #[cfg(unix)]
            if self.beside == Some(source) && (name == ".git" || NEVER_IMPORTED.contains(&name)) {
                if name != ".git" {
                    // fault-site: workspace.walk.link-output
                    create_link(&from, &to, false).map_err(|error| io_error(&to, error))?;
                }
                continue;
            }
            let path = if root_level {
                name.to_owned()
            } else {
                format!("{local}/{name}")
            };
            if self.roots.asked.linked.contains(&path) {
                // One that is a link itself is a directory in the copy.
                if !linked_directory(&from, &to) {
                    self.directory(&from, &to, &path)?;
                }
                continue;
            }
            let kind = fs::file_type(&entry).map_err(|error| io_error(&from, error))?;
            self.entry(from, to, path, kind)?;
        }
        Ok(())
    }

    /// Copies what is at `from`, of the kind `kind`, to `to`. `path` is its
    /// path in the project.
    fn entry(
        &mut self,
        from: PathBuf,
        to: PathBuf,
        path: String,
        kind: fs::FileType,
    ) -> Result<(), WorkspaceError> {
        if kind.is_symlink() {
            return self.link(&from, &to);
        }
        if self.roots.left.contains(&path) {
            // One that has gone since it was listed is not there.
            let metadata = fs::symlink_metadata(&from).ok();
            self.left_out.extend(
                metadata
                    .filter(fs::Metadata::is_file)
                    .map(|file| (path, file)),
            );
        } else if kind.is_dir() {
            self.directory(&from, &to, &path)?;
            // On Unix a nested node_modules is linked.
            #[cfg(not(unix))]
            if from.ends_with("node_modules") {
                self.launchers.push((from.join(".bin"), to.join(".bin")));
            }
        } else if kind.is_file() && !is_gradle_lock(&path) {
            self.files.push((from, to));
        }
        // A socket or FIFO -- a dev server's `tmp/puma.sock`, a database
        // socket kept under the project -- cannot be copied and holds no
        // source. Refusing it stopped the run over a file no test reads by
        // copy.
        Ok(())
    }

    /// Copies what is at `path` in a folder of build output, which git has.
    fn of_an_output(&mut self, path: &str) -> Result<(), WorkspaceError> {
        let from = self.roots.source.join(path);
        let to = self.roots.destination.join(path);
        // One git has and the project has not any more is not in the copy.
        let Ok(metadata) = fs::symlink_metadata(&from) else {
            return Ok(());
        };
        let parent = to.parent().expect("a path in the copy has a parent");
        // fault-site: workspace.of-an-output.create-dir-all
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        self.entry(from, to, path.to_owned(), metadata.file_type())
    }

    /// Makes the link the project has at `from` in the copy, at `to`.
    fn link(&self, from: &Path, to: &Path) -> Result<(), WorkspaceError> {
        let roots = self.roots;
        let link = fs::read_link(from).map_err(|error| io_error(from, error))?;
        let unresolved_target = if link.is_absolute() {
            link.clone()
        } else {
            from.parent().expect("entry parent").join(&link)
        };
        let Some(lexical_target) = lexical_normalize(&unresolved_target) else {
            return self.leads_out(from, &link, None, to);
        };
        // A dangling symlink is a fact of the user's tree that their own
        // tooling tolerates: npm and pnpm workspaces routinely leave links
        // to packages that are not installed, and plain `npm test` never
        // resolves them. Refusing to mirror the project over one broke a
        // real monorepo on first touch. It resolves to nothing, so it can
        // leak nothing; the LEXICAL containment check still applies, and
        // the link is preserved as-is so the workspace matches the source.
        // A link in a loop of links, or whose path runs through a file,
        // resolves to nothing too.
        let canonical_target = match canonicalize_simplified(from) {
            Ok(target) => Some(target),
            Err(error) if resolves_to_nothing(&error) => None,
            Err(error) => return Err(io_error(from, error)),
        };
        let escapes = !inside(roots.source, &lexical_target)
            || canonical_target
                .as_deref()
                .is_some_and(|target| !inside(roots.canonical_source, target));
        if escapes {
            #[cfg(unix)]
            let around = self.around(&lexical_target, canonical_target.as_deref());
            #[cfg(not(unix))]
            let around = None;
            return self.leads_out(from, &link, around, to);
        }
        let local_target = lexical_target.strip_prefix(roots.source);
        let local_target = local_target.expect("a link that stays is inside the project");
        let relocated = roots.destination.join(local_target);
        let Some(canonical_target) = canonical_target else {
            // Windows link creation needs the target's type, which a
            // dangling link cannot provide; the entry resolves to
            // nothing either way.
            #[cfg(windows)]
            return Ok(());
            #[cfg(not(windows))]
            {
                let isolated_link = if link.is_absolute() {
                    pathdiff(to, &relocated)
                } else {
                    link
                };
                // fault-site: workspace.walk.create-dangling-link
                return create_link(&isolated_link, to, false).map_err(|error| io_error(to, error));
            }
        };
        let target_metadata =
            fs::metadata(&canonical_target).map_err(|error| io_error(&canonical_target, error))?;
        // A Windows directory junction names its target absolutely.
        #[cfg(windows)]
        let isolated_link = if target_metadata.is_dir() {
            roots.final_destination.join(local_target)
        } else if link.is_absolute() {
            pathdiff(to, &relocated)
        } else {
            link
        };
        #[cfg(not(windows))]
        let isolated_link = if link.is_absolute() {
            pathdiff(to, &relocated)
        } else {
            link
        };
        // fault-site: workspace.walk.create-link
        create_link(&isolated_link, to, target_metadata.is_dir())
            .map_err(|error| io_error(to, error))
    }

    /// Where in the copy `target` is, what a link of the project leads to:
    /// `resolved`, if that is there. Only what its repository has is around
    /// the copy as it is around the project.
    #[cfg(unix)]
    fn around(&self, target: &Path, resolved: Option<&Path>) -> Option<PathBuf> {
        let roots = self.roots;
        let (tree, project) = enclosing_tree(roots.source)?;
        let canonical = tree_around(roots.canonical_source, &project);
        if resolved.is_some_and(|resolved| !inside(canonical, resolved)) {
            return None;
        }
        let local = target.strip_prefix(&tree).ok()?;
        Some(tree_around(roots.final_destination, &project).join(local))
    }

    /// Makes the link at `from`, which says `link` and leads out of the
    /// project, in the copy, at `to`, where the copy has what it leads to
    /// `around` it. Otherwise it is left out. One of another package leads
    /// where it did.
    fn leads_out(
        &self,
        from: &Path,
        link: &Path,
        #[cfg_attr(windows, allow(unused_variables))] around: Option<PathBuf>,
        #[cfg_attr(windows, allow(unused_variables))] to: &Path,
    ) -> Result<(), WorkspaceError> {
        #[cfg(unix)]
        if self.beside.is_some() {
            // fault-site: workspace.walk.link-out
            return create_link(from, to, false).map_err(|error| io_error(to, error));
        }
        #[cfg(unix)]
        if let Some(around) = around {
            let link = if link.is_absolute() {
                pathdiff(to, &around)
            } else {
                link.to_owned()
            };
            // fault-site: workspace.walk.link-around
            return create_link(&link, to, false).map_err(|error| io_error(to, error));
        }
        omit_escaping_link(from, link);
        Ok(())
    }
}

/// A workspace package's own `node_modules`. Nested ones are never
/// instrumented, so they are not mirrored file by file: on a real monorepo
/// (many packages and examples, each with node_modules) the deep copy was
/// 43-52 seconds of every run's startup.
///
/// Preferred: a copy-on-write clone of the whole directory. It is one call on
/// APFS (85k files in ~1.2s, no bytes duplicated until written) and leaves
/// the workspace self-contained -- a suite that mounts the workspace into a
/// VM or container sees real dependency trees, and writes stay in the
/// workspace instead of passing through to the user's tree.
///
/// Next best, where directories cannot be cloned (Linux): the same tree as
/// hard links -- real directories inside a mount, no bytes copied, one link
/// call per file.
///
/// Last resort: one symlink per package pointing at the original tree, the
/// same semantics the root has. The directory itself is real, so tools
/// creating NEW entries (vite's .cache) still write into the workspace, but
/// the links dangle wherever the original path is not visible (a mounted
/// VM), and npm then treats them as broken installs and fails to re-link
/// them across the mount.
#[cfg(unix)]
fn link_nested_node_modules(
    source: &Path,
    destination: &Path,
    entries: &[fs::DirEntry],
) -> Result<(), WorkspaceError> {
    if linked_directory(source, destination) {
        // A workspace package's own tools are started from its own `.bin`,
        // which comes before the root's on PATH.
        return crate::source_tools::place_launchers(
            &source.join(".bin"),
            &destination.join(".bin"),
        )
        .map_err(|error| io_error(destination, error));
    }
    // fault-site: workspace.link-nested-node-modules.create-dir-all
    fs::create_dir_all(destination).map_err(|error| io_error(destination, error))?;
    for package in entries {
        let link = destination.join(package.file_name());
        if package.file_name() == ".bin" && package.path().is_dir() {
            // fault-site: workspace.link-nested-node-modules.tools
            link_tools(&package.path(), Links::at(source, link)?, |_| None)?;
            continue;
        }
        // fault-site: workspace.link-nested-node-modules.create-link
        create_link(&package.path(), &link, false).map_err(|error| io_error(&link, error))?;
    }
    Ok(())
}

/// Whether a link could not be resolved because it leads nowhere: to
/// nothing, through a file, or round a loop of links.
pub(crate) fn resolves_to_nothing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || link_loop(error)
}

#[cfg(unix)]
fn link_loop(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ELOOP)
}

#[cfg(not(unix))]
fn link_loop(_error: &io::Error) -> bool {
    false
}

/// `to` as a link at `from` names it: relative to the link's directory, or
/// `to` itself where the two have nothing in common.
pub(crate) fn pathdiff(from: &Path, to: &Path) -> PathBuf {
    let from_components = from
        .parent()
        .map_or_else(Vec::new, |directory| directory.components().collect());
    let to_components = to.components().collect::<Vec<_>>();
    let common = from_components
        .iter()
        .zip(&to_components)
        .take_while(|(left, right)| left == right)
        .count();
    if common == 0 {
        return to.to_owned();
    }
    let up = std::iter::repeat_n(Component::ParentDir, from_components.len() - common);
    up.chain(to_components[common..].iter().copied()).collect()
}

/// A package of the project's own workspaces among its dependencies --
/// `node_modules/money` linked to `../packages/money` by npm, pnpm or Yarn.
/// It links to its copy in the workspace, which is the instrumented one:
/// linked to the project's entry it resolved to the original, so another
/// package's tests ran its code unmeasured and a change to it never named
/// them. So it is linked once the copy is there.
#[cfg_attr(windows, allow(dead_code))]
struct OwnPackage {
    /// The link, by its path in the copy's `node_modules`.
    link: PathBuf,
    /// The package, by its path in the project.
    local: PathBuf,
    /// The project's entry for it.
    entry: PathBuf,
}

/// Links each of the project's own packages to its copy in `workspace`, or to
/// the project's entry where the copy has none. `has_yet_to_come` says
/// whether a file of the project's own that is not in the copy will be.
/// Links to a copy are relative, so they hold when the staged workspace is
/// moved into place.
fn link_own_packages(
    workspace: &Path,
    packages: &[OwnPackage],
    has_yet_to_come: impl Fn(&Path) -> bool,
) -> Result<(), WorkspaceError> {
    packages.iter().try_for_each(|package| {
        let to = workspace.join("node_modules").join(&package.link);
        let copy = workspace.join(&package.local);
        // Its directories and links are there. A file is copied beside this.
        let there = fs::symlink_metadata(&copy).is_ok_and(|copy| !copy.is_file());
        if there || has_yet_to_come(&copy) {
            // fault-site: workspace.link-own-packages.create-link
            create_link(&pathdiff(&to, &copy), &to, true)
        } else {
            create_link(&package.entry, &to, false)
        }
        .map_err(|error| io_error(&to, error))
    })
}

/// A `node_modules` as it is made for a copy.
#[cfg_attr(windows, allow(dead_code))]
struct Linking<'a> {
    /// The project in whose store the copy is.
    root: &'a Path,
    packages: &'a Packages,
    dependents: &'a Dependents,
    /// Which one it is, by its path in the tree.
    modules: &'a Path,
    /// The entries that lead to a package in the copy.
    here: BTreeSet<PathBuf>,
    /// The project's own, to be linked later.
    own: Vec<OwnPackage>,
}

impl<'a> Linking<'a> {
    fn of(root: &'a Path, beside: &'a Beside, modules: &'a Path) -> Self {
        Self {
            root,
            packages: &beside.packages,
            dependents: &beside.dependents,
            modules,
            here: BTreeSet::new(),
            own: Vec::new(),
        }
    }

    /// Makes `made` what the copy has for the `node_modules` at `source`. One
    /// that the last run left there is corrected. Where that fails, as for
    /// what a command let nobody remove, it is made anew.
    fn modules(&mut self, source: &Path, made: &Path) -> Result<(), WorkspaceError> {
        let is_there = fs::symlink_metadata(made).is_ok();
        let linked = self.link_modules(source, made);
        if linked.is_ok() || !is_there {
            return linked;
        }
        // fault-site: workspace.link-modules.anew
        remove(self.root, made)?;
        self.here.clear();
        self.own.clear();
        self.link_modules(source, made)
    }

    fn link_modules(&mut self, source: &Path, made: &Path) -> Result<(), WorkspaceError> {
        // fault-site: workspace.link-modules.directory
        let mut links = Links::at(self.root, made.to_owned())?;
        let mut tools = None;
        // fault-site: workspace.link-modules.read-dir
        for entry in sorted_entries(source).map_err(|error| io_error(source, error))? {
            let (target, name) = (entry.path(), &entry.file_name());
            if name == ".bin" && fs::metadata(&target).is_ok_and(|metadata| metadata.is_dir()) {
                tools = Some(target);
            } else if !(is_generated(name)
                // fault-site: workspace.link-modules.free-generated
                && linked_directory(&target, &links.free(name)?))
            {
                self.entry(&entry, &mut links)?;
            }
        }
        if let Some(tools) = tools {
            // fault-site: workspace.link-modules.tools
            let to = links.directory(".bin".as_ref())?;
            link_tools(&tools, to, |tool| self.tool_here(tool))?;
        }
        // fault-site: workspace.link-modules.done
        links.done()
    }

    /// What `tool`, a link in the project's `.bin`, says, where that leads to
    /// a package in the copy.
    fn tool_here(&self, tool: &Path) -> Option<PathBuf> {
        if self.here.is_empty() {
            return None;
        }
        let modules = Path::new("node_modules");
        fs::read_link(tool).ok().filter(|text| {
            let to = normalized(&modules.join(".bin").join(text));
            to.strip_prefix(modules)
                .is_ok_and(|to| to.ancestors().any(|package| self.here.contains(package)))
        })
    }
}

#[cfg(unix)]
impl Linking<'_> {
    /// Whether it is the project's, whose copy is not in its place yet.
    fn is_the_projects(&self) -> bool {
        self.modules.parent() == Some(&self.packages.project)
    }

    fn entry(&mut self, entry: &fs::DirEntry, links: &mut Links<'_>) -> Result<(), WorkspaceError> {
        let name = PathBuf::from(entry.file_name());
        if self.dependents.any_in(&self.modules.join(&name)) {
            self.store(entry, links)
        } else {
            self.package(entry, &name, links)
        }
    }

    /// Links one entry to the project's, in `links`. Its path in the
    /// `node_modules` is `link`. A scope directory (`@acme/`) is mirrored and
    /// its packages linked the same way.
    fn package(
        &mut self,
        entry: &fs::DirEntry,
        link: &Path,
        links: &mut Links<'_>,
    ) -> Result<(), WorkspaceError> {
        let (target, at) = (entry.path(), self.modules.join(link));
        let name = &entry.file_name();
        let kind = fs::file_type(entry).map_err(|error| io_error(&target, error))?;
        if is_scope(name) && kind.is_dir() {
            // fault-site: workspace.link-package.scope
            let mut links = links.directory(name)?;
            // fault-site: workspace.link-package.read-dir
            for package in sorted_entries(&target).map_err(|error| io_error(&target, error))? {
                self.package(&package, &link.join(package.file_name()), &mut links)?;
            }
            // fault-site: workspace.link-package.scope-done
            return links.done();
        }
        if kind.is_symlink() {
            // fault-site: workspace.link-package.read-link
            let text = fs::read_link(&target).map_err(|error| io_error(&target, error))?;
            let package = self.packages.package(&at, &text);
            if self.dependents.hold(&package)
                || !self.is_the_projects() && self.dependents.have(&package)
            {
                self.here.insert(link.into());
                // What it leads to is where it is in the checkout.
                let text = if text.is_absolute() {
                    pathdiff(&self.packages.tree.join(&at), &text)
                } else {
                    text
                };
                // fault-site: workspace.link-package.create-link-in-copy
                return links.link(name, &text);
            }
            if self.is_the_projects()
                && let Ok(resolved) = canonicalize_simplified(&target)
                && let Ok(local) = resolved.strip_prefix(self.packages.root())
                && (local != Path::new("") || self.dependents.have(&self.packages.project))
                && !local.components().any(|part| {
                    matches!(
                        part.as_os_str().to_str(),
                        Some("node_modules" | ".supercov")
                    )
                })
            {
                self.here.insert(link.into());
                self.own.push(OwnPackage {
                    link: link.to_owned(),
                    local: local.to_owned(),
                    entry: target,
                });
                // fault-site: workspace.link-package.free-own
                return links.free(name).map(drop);
            }
        } else if self.dependents.hold(&at) {
            // fault-site: workspace.link-package.free-whole
            if linked_directory(&target, &links.free(name)?) {
                self.here.insert(link.into());
                return Ok(());
            }
        }
        // fault-site: workspace.link-package.create-link
        links.link(name, &target)
    }

    /// The store at `entry`, of which the copy has one package or more whole:
    /// a link to each of the others.
    fn store(&mut self, entry: &fs::DirEntry, links: &mut Links<'_>) -> Result<(), WorkspaceError> {
        let (store, name) = (entry.path(), PathBuf::from(entry.file_name()));
        // fault-site: workspace.link-store.directory
        let mut links = links.directory(name.as_os_str())?;
        // fault-site: workspace.link-store.read-dir
        let packages = sorted_entries(&store).map_err(|error| io_error(&store, error))?;
        packages.into_iter().try_for_each(|package| {
            let (target, own_name) = (package.path(), &package.file_name());
            let local = name.join(own_name);
            // What every package finds is links to the others.
            if own_name == "node_modules" {
                return self.shared(&target, &local, &mut links);
            }
            if self.dependents.hold(&self.modules.join(&local)) {
                // fault-site: workspace.link-store.free
                let to = links.free(own_name)?;
                if linked_directory(&target, &to) {
                    return self
                        .own_in_store(&to.join("node_modules"), &local.join("node_modules"));
                }
            }
            // fault-site: workspace.link-store.create-link
            links.link(own_name, &target)
        })?;
        // fault-site: workspace.link-store.done
        links.done()
    }

    /// Makes in `links` what `source` is, a directory of links in a store,
    /// with each link as it is there. `within` is its path in the
    /// `node_modules`.
    fn shared(
        &mut self,
        source: &Path,
        within: &Path,
        links: &mut Links<'_>,
    ) -> Result<(), WorkspaceError> {
        let name = within.file_name().expect("a directory has a name");
        // fault-site: workspace.link-shared.directory
        let mut links = links.directory(name)?;
        // fault-site: workspace.link-shared.open
        let there = fs::OpenDirectory::at(source).map_err(|error| io_error(source, error))?;
        // fault-site: workspace.link-shared.read-dir
        for entry in sorted_entries(source).map_err(|error| io_error(source, error))? {
            let (target, name) = (entry.path(), &entry.file_name());
            let link = within.join(name);
            // fault-site: workspace.link-shared.read-link
            let Ok(text) = there.read_link(name) else {
                if is_scope(name) {
                    self.shared(&target, &link, &mut links)?;
                } else if name == ".bin" {
                    // fault-site: workspace.link-shared.tools
                    link_tools(&target, links.directory(name)?, |_| None)?;
                } else {
                    // fault-site: workspace.link-shared.create-link
                    links.link(name, &target)?;
                }
                continue;
            };
            if self.is_the_projects()
                && let Some(local) = self.packages.own(&self.modules.join(&link), &text)
            {
                // fault-site: workspace.link-shared.free-own
                links.free(name)?;
                self.own.push(OwnPackage {
                    link,
                    local,
                    entry: target,
                });
            } else {
                // fault-site: workspace.link-shared.create-link-in-copy
                links.link(name, &text)?;
            }
        }
        // fault-site: workspace.link-shared.done
        links.done()
    }

    /// Takes the links to the project's own packages out of `there`, a
    /// directory of links the copy has whole: they are linked later. `within`
    /// is its path in the `node_modules`.
    fn own_in_store(&mut self, there: &Path, within: &Path) -> Result<(), WorkspaceError> {
        if !self.is_the_projects() {
            return Ok(());
        }
        for (link, local) in self.packages.own_links(there, &self.modules.join(within)) {
            let made = there.join(&link);
            // fault-site: workspace.link-store.remove-link
            fs::remove_file(&made).map_err(|error| io_error(&made, error))?;
            let link = within.join(link);
            let entry = self.packages.tree.join(self.modules).join(&link);
            self.own.push(OwnPackage { link, local, entry });
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Linking<'_> {
    fn entry(&mut self, entry: &fs::DirEntry, links: &mut Links<'_>) -> Result<(), WorkspaceError> {
        let (target, to) = (entry.path(), links.free(&entry.file_name())?);
        let file_type = fs::file_type(entry).map_err(|error| io_error(&target, error))?;
        let resolved = if file_type.is_symlink() {
            canonicalize_simplified(&target).map_err(|error| io_error(&target, error))?
        } else {
            target.clone()
        };
        let metadata = fs::metadata(&resolved).map_err(|error| io_error(&resolved, error))?;
        if metadata.is_dir() {
            create_link(&resolved, &to, true).map_err(|error| io_error(&to, error))
        } else if metadata.is_file() {
            // Top-level node_modules metadata files are cheap to copy and a
            // link would unnecessarily require Windows symlink privileges.
            copy_file(&resolved, &to).map(drop)
        } else {
            Err(WorkspaceError::UnsupportedEntry(target))
        }
    }
}

/// Whether `name`, in a `node_modules`, is of what a tool makes there of the
/// project: no package's name begins so. SvelteKit 3 keeps a tsconfig in
/// `$app` whose paths lead back to the project's files from where it lies.
pub(crate) fn is_generated(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"$")
}

/// Whether `name`, in a `node_modules`, is a scope's: `@acme`.
#[cfg(unix)]
fn is_scope(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"@")
}

/// The workspace's own `node_modules/.bin`: every tool of the project's, and
/// in place of each that judges source as text a launcher that runs it on
/// the source as it was written (see `source_tools`). Package managers put
/// this directory first on a script's PATH, so nothing else decides what
/// `biome` in a test script is.
///
/// `here` gives the text of a link that holds in the copy as it is.
fn link_tools(
    tools: &Path,
    mut to: Links<'_>,
    #[cfg_attr(windows, allow(unused_variables))] here: impl Fn(&Path) -> Option<PathBuf>,
) -> Result<(), WorkspaceError> {
    let judges = crate::source_tools::source_tools();
    let binary = crate::source_tools::launching_binary();
    // fault-site: workspace.link-tools.read-dir
    for entry in sorted_entries(tools).map_err(|error| io_error(tools, error))? {
        let (tool, name) = (entry.path(), &entry.file_name());
        let launcher = binary
            .as_deref()
            .and_then(|binary| crate::source_tools::launcher_for(&judges, binary, tools, name));
        if let Some(launcher) = launcher {
            // fault-site: workspace.link-tools.free
            let to = to.free(name)?;
            // fault-site: workspace.link-tools.write-launcher
            crate::source_tools::write_launcher(&to, &launcher)
                .map_err(|error| io_error(&to, error))?;
            continue;
        }
        // A link, where one needs no privilege. On Windows the shims are
        // small files that find their package from where they are, which
        // the workspace's `node_modules` has a link for.
        #[cfg(unix)]
        // fault-site: workspace.link-tools.create-link
        to.link(name, &here(&tool).unwrap_or(tool))?;
        #[cfg(windows)]
        if fs::metadata(&tool).is_ok_and(|metadata| metadata.is_file()) {
            copy_file(&tool, &to.free(name)?)?;
        }
    }
    // fault-site: workspace.link-tools.done
    to.done()
}

/// Makes `destination` the `node_modules` of the copy of the project at
/// `root`, a link to each of its dependencies, and returns those the caller
/// has to link itself ([`link_own_packages`]). Nothing, where the project has
/// no dependencies. It takes that of `last`, the copy that this one replaces,
/// if it has one: hardly anything in it changes.
fn link_dependencies(
    root: &Path,
    beside: &Beside,
    #[cfg_attr(windows, allow(unused_variables))] last: Option<&Path>,
    destination: &Path,
) -> Result<Option<Vec<OwnPackage>>, WorkspaceError> {
    let source = root.join("node_modules");
    let source_metadata = match fs::symlink_metadata(&source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(&source, error)),
    };
    // pnpm setups routinely make the root node_modules itself a symlink into a
    // store elsewhere. The mirror links each entry to its absolute target
    // anyway, so following the root link loses no isolation -- refusing it
    // forced one user to materialise a 3.7 GB tree by hand.
    let elsewhere = source_metadata.file_type().is_symlink();
    let source = if elsewhere {
        let resolved =
            canonicalize_simplified(&source).map_err(|error| io_error(&source, error))?;
        if !fs::symlink_metadata(&resolved)
            .map_err(|error| io_error(&resolved, error))?
            .file_type()
            .is_dir()
        {
            return Err(WorkspaceError::UnsafePath(source));
        }
        resolved
    } else if source_metadata.file_type().is_dir() {
        source
    } else {
        return Err(WorkspaceError::UnsafePath(source));
    };
    // Windows has junctions and copies of files in it, which say less of what
    // they were made from.
    #[cfg(unix)]
    if let Some(last) = last {
        // fault-site: workspace.link-dependencies.take-the-last
        let _ = fs::rename(last.join("node_modules"), destination);
    }
    let modules = beside.packages.project.join("node_modules");
    let mut linking = Linking::of(root, beside, &modules);
    let none = Dependents::default();
    if elsewhere {
        linking.dependents = &none;
    }
    linking.modules(&source, destination)?;
    Ok(Some(linking.own))
}

/// Where the parts of the copy `lock` holds that are made from the run's
/// start wait for it ([`Ahead`]), by what each is: beside it, and so on its
/// disk.
pub(crate) fn beside_copy(
    root: &Path,
    lock: &ProjectLock,
) -> Result<impl Fn(&str) -> PathBuf + use<>, WorkspaceError> {
    let workspace = require_lock(root, lock)?;
    ensure_container(root)?;
    let name = root.file_name().expect(NAMED).display().to_string();
    Ok(move |part: &str| workspace.with_file_name(format!(".{name}.{part}")))
}

/// A part of a run's copy that does not depend on the project's sources: made
/// from the run's start on a thread of its own, beside the copy, and moved
/// into it in one step once the copy is there.
pub(crate) struct Ahead<T: Send + 'static> {
    /// The run's own to write, as the copy is.
    at: PathBuf,
    making: Option<crate::threads::Thread<T>>,
}

impl<T: Send + 'static> Ahead<T> {
    /// Starts `make`, which makes the part where it is told to: `at`.
    pub(crate) fn start(at: PathBuf, make: impl FnOnce(&Path) -> T + Send + 'static) -> Self {
        let making = {
            let at = at.clone();
            crate::threads::spawn(move || {
                // What a run that was killed as it made one left.
                let _ = std::fs::remove_dir_all(&at);
                make(&at)
            })
        };
        Self {
            at,
            making: Some(making),
        }
    }

    /// Waits for it: what making it gave, and where it is.
    pub(crate) fn made(&mut self) -> (T, &Path) {
        let making = self.making.take().expect("a part is waited for once");
        (
            making.join().unwrap_or_else(crate::threads::rethrow),
            &self.at,
        )
    }
}

impl<T: Send + 'static> Drop for Ahead<T> {
    /// Nothing is left beside the copy, of a run that stopped before it had
    /// a copy either: what makes the part has ended first.
    fn drop(&mut self) {
        let _ = self.making.take().map(crate::threads::Thread::join);
        let _ = std::fs::remove_dir_all(&self.at);
    }
}

/// `step`, which moves a directory made just now. On Windows no directory
/// moves while a scanner reads a new file in it: it is given a second there.
#[cfg(not(windows))]
pub(crate) fn patiently(step: impl Fn() -> io::Result<()>) -> io::Result<()> {
    step()
}

#[cfg(windows)]
pub(crate) fn patiently(step: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let mut delay = std::time::Duration::from_millis(5);
    loop {
        match step() {
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    && delay < std::time::Duration::from_secs(1) =>
            {
                std::thread::sleep(delay);
                delay *= 2;
            }
            moved => return moved,
        }
    }
}

/// The links to the project's dependencies, made from the run's start, and
/// what is around its copy.
pub(crate) struct Dependencies(Ahead<Result<Linked, WorkspaceError>>);

struct Linked {
    beside: Beside,
    /// Those still to be linked. Nothing, where the project has none at all.
    own: Option<Vec<OwnPackage>>,
}

impl Dependencies {
    /// Starts linking those of the project at `root`, a path without links,
    /// for a run of `command`, whose copy will be `workspace`: the last one is
    /// there still.
    pub(crate) fn start(root: &Path, command: &[String], at: PathBuf, workspace: PathBuf) -> Self {
        let (root, command) = (root.to_owned(), command.to_owned());
        Self(Ahead::start(at, move |at| {
            crate::fault::aside(|| {
                let mut beside = Beside::of(&root, &command);
                let own = link_dependencies(&root, &beside, Some(&workspace), at)?;
                beside.around = Some(LaidOut::new(&root, workspace, &beside));
                Ok(Linked { beside, own })
            })
        }))
    }

    /// Waits for them and puts them at `node_modules`. Returns those still to
    /// be linked, and what the project has beside it.
    fn place(mut self, node_modules: &Path) -> Result<(Vec<OwnPackage>, Beside), WorkspaceError> {
        let (made, at) = self.0.made();
        let Linked { beside, own } = made?;
        let Some(own) = own else {
            return Ok((Vec::new(), beside));
        };
        patiently(|| {
            // fault-site: workspace.dependencies.place
            fs::rename(at, node_modules)
        })
        .map_err(|error| io_error(node_modules, error))?;
        Ok((own, beside))
    }
}

/// The copy the lock holds, when it is the project's.
fn require_lock(root: &Path, lock: &ProjectLock) -> Result<PathBuf, WorkspaceError> {
    if lock.protects(root) {
        Ok(cached_workspace_path(root, lock))
    } else {
        Err(WorkspaceError::MissingLock)
    }
}

pub fn prepare_isolated_workspace(
    root: &Path,
    run_id: &str,
    lock: &ProjectLock,
) -> Result<PathBuf, WorkspaceError> {
    require_lock(root, lock)?;
    ensure_container(root)?;
    let workspace = isolated_workspace_path(root, run_id)?;
    remove_scratch_tree_deferred(root, &workspace)?;
    let canonical_root = canonicalize_simplified(root).map_err(|error| io_error(root, error))?;
    let mut operations = SystemWorkspaceOperations;
    let (_, beside) = copy_project(
        CopyRoots {
            source: root,
            destination: &workspace,
            final_destination: &workspace,
            canonical_source: &canonical_root,
            left: &BTreeSet::new(),
            asked: Asked::default(),
        },
        None,
        &mut operations,
    )?;
    link_repository_around(root, &workspace, &beside, &mut operations);
    let_copy_be_scanned(&workspace);
    Ok(workspace)
}

fn transaction_prefix(root: &Path, kind: &str) -> String {
    let name = root.file_name().expect(NAMED);
    format!(".{}.{}-", name.to_string_lossy(), kind)
}

fn transaction_path(root: &Path, workspace: &Path, kind: &str) -> PathBuf {
    workspace.parent().expect("workspace parent").join(format!(
        "{}{}",
        transaction_prefix(root, kind),
        unique()
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheRecoveryResult {
    pub restored_previous: bool,
    pub removed_staging: usize,
    pub removed_previous: usize,
}

pub fn recover_cached_workspace(
    root: &Path,
    lock: &ProjectLock,
) -> Result<CacheRecoveryResult, WorkspaceError> {
    let workspace = require_lock(root, lock)?;
    let parent = workspace.parent().expect("workspace parent");
    // fault-site: workspace.recover-cached-workspace
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(CacheRecoveryResult {
                restored_previous: false,
                removed_staging: 0,
                removed_previous: 0,
            });
        }
        Err(error) => return Err(io_error(parent, error)),
    };
    let staging_prefix = transaction_prefix(root, "staging");
    let previous_prefix = transaction_prefix(root, "previous");
    let mut staging = Vec::new();
    let mut previous = Vec::new();
    let mut invalid_previous = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| io_error(parent, error))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&staging_prefix) {
            staging.push(entry.path());
        } else if name.starts_with(&previous_prefix) {
            let metadata = fs::file_type(&entry).map_err(|error| io_error(&entry.path(), error))?;
            if metadata.is_dir() {
                let modified = entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .unwrap_or(UNIX_EPOCH);
                previous.push((modified, entry.path()));
            } else {
                invalid_previous.push(entry.path());
            }
        }
    }
    previous.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    let mut restored = false;
    if fs::symlink_metadata(&workspace).is_err()
        && let Some((_, newest)) = previous.first()
    {
        fs::rename(newest, &workspace).map_err(|error| io_error(&workspace, error))?;
        previous.remove(0);
        restored = true;
    }
    let removed_staging = staging.len();
    let removed_previous = previous.len() + invalid_previous.len();
    for path in staging
        .into_iter()
        .chain(previous.into_iter().map(|(_, path)| path))
        .chain(invalid_previous)
    {
        remove_scratch_tree_deferred(root, &path)?;
    }
    Ok(CacheRecoveryResult {
        restored_previous: restored,
        removed_staging,
        removed_previous,
    })
}

fn checked_reuse_path(workspace: &Path, requested: &Path) -> Result<PathBuf, WorkspaceError> {
    if requested.is_absolute()
        || requested
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(WorkspaceError::UnsafePath(requested.into()));
    }
    let path = workspace.join(requested);
    if path == workspace || fs::symlink_metadata(&path).is_err() {
        return Err(WorkspaceError::UnsafePath(requested.into()));
    }
    Ok(path)
}

/// Copies as [`SystemWorkspaceOperations`] does, and gives each copy the time
/// its file has in the project. ts-jest keys a compiled test by the times of
/// the files it imports, so a copy stamped with the time of the run compiled
/// it again each run.
struct TimedOperations {
    newest: SystemTime,
}

/// A project's copy with the times its files have in the project.
pub(crate) struct TimedCopy {
    pub(crate) workspace: PathBuf,
    /// The newest of those times.
    pub(crate) newest: SystemTime,
    /// The files left to the caller that the project has, by their paths in
    /// it, each with what it is like there.
    pub(crate) left_out: BTreeMap<String, fs::Metadata>,
    /// The packages of its repository that it has too, as they use the
    /// project.
    pub(crate) beside: Vec<Whole>,
}

impl WorkspaceOperations for TimedOperations {
    fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError> {
        let times = for_each_file(files, |source, destination| {
            // One that takes no time has the time of the run, and nothing
            // placed beside it is older than it.
            copy_file(source, destination).map(|copied| {
                copied.map(|file| {
                    file.modified()
                        .and_then(|time| give_time(destination, time).map(|()| time))
                        .unwrap_or_else(|_| SystemTime::now())
                })
            })
        })?;
        self.newest = times
            .into_iter()
            .flatten()
            .fold(self.newest, SystemTime::max);
        Ok(())
    }

    fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError> {
        SystemWorkspaceOperations.rename(source, destination)
    }
}

/// [`prepare_cached_workspace`] with the project's file times, and its
/// `dependencies` linked already. The files `placed` names, by their paths in
/// the project with `/` between the parts, are the caller's to place.
pub(crate) fn prepare_timed_workspace(
    root: &Path,
    lock: &ProjectLock,
    placed: &BTreeSet<String>,
    dependencies: Dependencies,
) -> Result<TimedCopy, WorkspaceError> {
    let mut operations = TimedOperations { newest: UNIX_EPOCH };
    let asked = Asked::default();
    let dependencies = Some(dependencies);
    let mut swapped = swap_in_copy(
        root,
        lock,
        &[],
        placed,
        asked,
        dependencies,
        &mut operations,
    )?;
    let beside = std::mem::take(&mut swapped.beside);
    let newest = operations.newest.max(swapped.newest);
    let (workspace, left_out) = swapped.without_the_last(root)?;
    let_copy_be_scanned(&workspace);
    Ok(TimedCopy {
        workspace,
        newest,
        left_out,
        beside,
    })
}

/// [`prepare_timed_workspace`] that goes on from the last copy: what `kept`
/// names of it is moved into this one. The caller, who reads what is left of
/// the last copy, removes it.
pub(crate) fn continue_timed_workspace(
    root: &Path,
    lock: &ProjectLock,
    kept: &[PathBuf],
    placed: &BTreeSet<String>,
    dependencies: Dependencies,
) -> Result<(TimedCopy, Option<PathBuf>), WorkspaceError> {
    let mut operations = TimedOperations { newest: UNIX_EPOCH };
    let mut left = placed.clone();
    left.extend(kept.iter().map(|path| local_name(path)));
    let swapped = swap_in_copy(
        root,
        lock,
        kept,
        &left,
        Asked::default(),
        Some(dependencies),
        &mut operations,
    )?;
    let_copy_be_scanned(&swapped.workspace);
    let copy = TimedCopy {
        workspace: swapped.workspace,
        newest: operations.newest.max(swapped.newest),
        left_out: swapped.left_out,
        beside: swapped.beside,
    };
    Ok((copy, swapped.replaced))
}

pub fn prepare_cached_workspace(
    root: &Path,
    lock: &ProjectLock,
    reuse_paths: &[PathBuf],
) -> Result<PathBuf, WorkspaceError> {
    let mut operations = SystemWorkspaceOperations;
    prepare_cached_workspace_with_operations(root, lock, reuse_paths, &mut operations)
        .inspect(|workspace| let_copy_be_scanned(workspace))
}

fn prepare_cached_workspace_with_operations<Operations: WorkspaceOperations>(
    root: &Path,
    lock: &ProjectLock,
    reuse_paths: &[PathBuf],
    operations: &mut Operations,
) -> Result<PathBuf, WorkspaceError> {
    let left = reuse_paths.iter().map(|path| local_name(path)).collect();
    let asked = Asked::default();
    swap_in_copy(root, lock, reuse_paths, &left, asked, None, operations)?
        .without_the_last(root)
        .map(|(workspace, _)| workspace)
}

/// [`prepare_cached_workspace`] with what a language's copy has otherwise.
pub(crate) fn prepare_workspace_as_asked(
    root: &Path,
    lock: &ProjectLock,
    asked: Asked<'_>,
) -> Result<PathBuf, WorkspaceError> {
    let mut operations = SystemWorkspaceOperations;
    let left = BTreeSet::new();
    swap_in_copy(root, lock, &[], &left, asked, None, &mut operations)?
        .without_the_last(root)
        .map(|(workspace, _)| workspace)
        .inspect(|workspace| let_copy_be_scanned(workspace))
}

/// A copy of the project in a directory of the caller's, laid out as one of
/// the store's is. No lock is needed: nobody else has that directory.
pub(crate) fn copy_into(
    root: &Path,
    directory: &Path,
    asked: Asked<'_>,
) -> Result<PathBuf, WorkspaceError> {
    let workspace = directory.join(copy_layout(root)?);
    // fault-site: workspace.copy-into.create-dir-all
    fs::create_dir_all(&workspace).map_err(|error| io_error(&workspace, error))?;
    let mut operations = SystemWorkspaceOperations;
    let (_, beside) = copy_project(
        CopyRoots {
            source: root,
            destination: &workspace,
            final_destination: &workspace,
            canonical_source: root,
            left: &BTreeSet::new(),
            asked,
        },
        None,
        &mut operations,
    )?;
    link_repository_around(root, &workspace, &beside, &mut operations);
    let_be_scanned(directory);
    Ok(workspace)
}

/// [`prepare_cached_workspace`], leaving the copy it replaces to the caller,
/// who reads it and removes it.
pub(crate) fn replace_cached_workspace(
    root: &Path,
    lock: &ProjectLock,
) -> Result<(PathBuf, Option<PathBuf>), WorkspaceError> {
    replace_workspace_as_asked(root, lock, &[], &BTreeSet::new(), Asked::default())
}

/// [`replace_cached_workspace`] for a build that goes on from the last one's
/// files: `reuse_paths` are moved out of the last copy, and `left` is not
/// copied from the project, by its paths with `/` between the parts.
pub(crate) fn replace_workspace_as_asked(
    root: &Path,
    lock: &ProjectLock,
    reuse_paths: &[PathBuf],
    left: &BTreeSet<String>,
    asked: Asked<'_>,
) -> Result<(PathBuf, Option<PathBuf>), WorkspaceError> {
    let mut operations = SystemWorkspaceOperations;
    replace_workspace_by(root, lock, reuse_paths, left, asked, &mut operations)
}

/// [`replace_workspace_as_asked`], each file with the time it has in the
/// project: `make` would run `configure`, and what makes it, again in a copy
/// where they are of one time.
pub(crate) fn replace_workspace_with_times(
    root: &Path,
    lock: &ProjectLock,
    reuse_paths: &[PathBuf],
    left: &BTreeSet<String>,
    asked: Asked<'_>,
) -> Result<(PathBuf, Option<PathBuf>), WorkspaceError> {
    let mut operations = TimedOperations { newest: UNIX_EPOCH };
    replace_workspace_by(root, lock, reuse_paths, left, asked, &mut operations)
}

fn replace_workspace_by<Operations: WorkspaceOperations>(
    root: &Path,
    lock: &ProjectLock,
    reuse_paths: &[PathBuf],
    left: &BTreeSet<String>,
    asked: Asked<'_>,
    operations: &mut Operations,
) -> Result<(PathBuf, Option<PathBuf>), WorkspaceError> {
    swap_in_copy(root, lock, reuse_paths, left, asked, None, operations)
        .inspect(|copy| let_copy_be_scanned(&copy.workspace))
        .map(|copy| (copy.workspace, copy.replaced))
}

/// Gives what a copy holds unchanged from the one it replaced the time it had
/// there, as an edit in place would have left it: each file with the same
/// bytes, and each directory with the same entries. A file that cannot be
/// read or given a time keeps its own, and a build does its work again.
pub(crate) fn keep_times(replaced: &Path, workspace: &Path) {
    let mut files = Vec::new();
    keep_times_of_directories(replaced, workspace, &mut files);
    crate::threads::parallel_map(&files, |(before, now)| {
        if same_bytes(before, now) {
            let _ = keep_time(before, now);
        } else if before.exists() {
            // The copies of macOS and Windows have the project's times, and
            // an edit made while the last run was building is older there
            // than what that run built without it. What a build is to go on
            // from was moved here, and is no longer there.
            let _ = give_time(now, SystemTime::now());
        }
    });
}

/// The directories' part of [`keep_times`], which adds what files there are.
fn keep_times_of_directories(
    replaced: &Path,
    workspace: &Path,
    files: &mut Vec<(PathBuf, PathBuf)>,
) {
    let names = |directory: &Path| {
        // fault-site: workspace.keep-times
        fs::read_dir(directory)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| (entry.file_name(), entry.file_type().ok()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let previous = names(replaced);
    // A build directory carried over by rename has all its times already.
    // Nothing below a missing directory can have an old time to recover.
    // An unreadable listing alone does not establish that it is gone.
    if previous.is_empty() && matches!(replaced.try_exists(), Ok(false)) {
        return;
    }
    let entries = names(workspace);
    for (name, kind) in &entries {
        // Dependencies are linked to the project's own files, and Supercov's
        // and Git's are no source a build reads.
        let ours = ["node_modules", ".supercov", ".git"]
            .iter()
            .any(|excluded| name == excluded);
        let (before, now) = (replaced.join(name), workspace.join(name));
        match kind {
            Some(kind) if kind.is_dir() && !ours => {
                keep_times_of_directories(&before, &now, files);
            }
            Some(kind) if kind.is_file() => files.push((before, now)),
            _ => {}
        }
    }
    if entries == previous {
        let _ = keep_time(replaced, workspace);
    }
}

fn same_bytes(before: &Path, now: &Path) -> bool {
    fs::read(before).is_ok_and(|before| fs::read(now).is_ok_and(|now| before == now))
}

/// Gives one file the time another has, and says which.
#[track_caller]
pub(crate) fn keep_time(before: &Path, now: &Path) -> io::Result<SystemTime> {
    let time = fs::symlink_metadata(before).and_then(|metadata| metadata.modified())?;
    give_time(now, time).map(|()| time)
}

#[track_caller]
pub(crate) fn give_time(path: &Path, time: SystemTime) -> io::Result<()> {
    // Windows sets the time of a file open for writing; elsewhere a file the
    // project keeps read-only, or a directory, is opened to be read.
    fs::open_with(OpenOptions::new().read(true).write(cfg!(windows)), path)
        .and_then(|file| file.set_modified(time))
}

/// A new copy in its place.
struct Swapped {
    workspace: PathBuf,
    /// The copy it replaced.
    replaced: Option<PathBuf>,
    /// See [`TimedCopy::left_out`].
    left_out: BTreeMap<String, fs::Metadata>,
    /// See [`TimedCopy::beside`].
    beside: Vec<Whole>,
    /// The newest time of a file in them, where they were copied first.
    newest: SystemTime,
}

impl Swapped {
    /// The copy and what it left out, the one it replaced removed.
    fn without_the_last(
        self,
        root: &Path,
    ) -> Result<(PathBuf, BTreeMap<String, fs::Metadata>), WorkspaceError> {
        if let Some(replaced) = self.replaced {
            // fault-site: workspace.prepare-cached-workspace-with-operations.remove-stored-tree-deferred-1
            remove_scratch_tree_deferred(root, &replaced)?;
        }
        Ok((self.workspace, self.left_out))
    }
}

/// Whether a move was made. One that is refused is no failure: Windows moves
/// no directory a process has open, or has a file open in, and a daemon of
/// Gradle 9.3 to 9.7 keeps a test's output open after its build.
fn was_moved(step: Result<(), WorkspaceError>) -> Result<bool, WorkspaceError> {
    // Windows's answer where the directory itself is open, as the one a shell
    // is in.
    const ERROR_SHARING_VIOLATION: i32 = 32;
    match step {
        Ok(()) => Ok(true),
        Err(WorkspaceError::Io { source, .. })
            if source.kind() == io::ErrorKind::PermissionDenied
                || source.raw_os_error() == Some(ERROR_SHARING_VIOLATION) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Makes room in a copy that cannot be moved: what `directory` holds goes to
/// `aside`, but for what `kept` names. A directory in it that does not move
/// is emptied the same way. A file is removed instead, as it may be the open
/// one, and would then hold the directory it went to as well; one that cannot
/// be removed stays.
fn make_room<Operations: WorkspaceOperations>(
    directory: &Path,
    aside: &Path,
    kept: &[PathBuf],
    operations: &mut Operations,
) -> Result<(), WorkspaceError> {
    // fault-site: workspace.make-room.create-dir-all
    fs::create_dir_all(aside).map_err(|error| io_error(aside, error))?;
    // fault-site: workspace.make-room.read-dir
    for entry in sorted_entries(directory).map_err(|error| io_error(directory, error))? {
        let (path, to) = (entry.path(), aside.join(entry.file_name()));
        if kept.contains(&path) {
            continue;
        }
        // fault-site: workspace.make-room.file-type
        let kind = fs::file_type(&entry).map_err(|error| io_error(&path, error))?;
        if kind.is_file() {
            // fault-site: workspace.make-room.remove-file
            let _ = fs::remove_file(&path);
            continue;
        }
        let whole = !kept.iter().any(|kept| kept.starts_with(&path));
        if whole && was_moved(operations.rename(&path, &to))? {
            continue;
        }
        // What a link leads to is not the copy's to empty.
        if kind.is_dir() {
            make_room(&path, &to, kept, operations)?;
            let _ = fs::remove_dir(&path);
        }
    }
    Ok(())
}

/// Moves what `from` holds to `to`, around what [`make_room`] left there.
fn fill(from: &Path, to: &Path) -> Result<(), WorkspaceError> {
    let is_directory = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
    };
    // fault-site: workspace.fill.read-dir
    for entry in sorted_entries(from).map_err(|error| io_error(from, error))? {
        let (path, place) = (entry.path(), to.join(entry.file_name()));
        if is_directory(&path) && is_directory(&place) {
            fill(&path, &place)?;
        } else {
            patiently(|| {
                // fault-site: workspace.fill.rename
                fs::rename(&path, &place)
            })
            .map_err(|error| io_error(&place, error))?;
        }
    }
    Ok(())
}

fn swap_in_copy<Operations: WorkspaceOperations>(
    root: &Path,
    lock: &ProjectLock,
    reuse_paths: &[PathBuf],
    left: &BTreeSet<String>,
    asked: Asked<'_>,
    dependencies: Option<Dependencies>,
    operations: &mut Operations,
) -> Result<Swapped, WorkspaceError> {
    let workspace = require_lock(root, lock)?;
    ensure_container(root)?;
    recover_cached_workspace(root, lock)?;
    let staging = transaction_path(root, &workspace, "staging");
    let previous = transaction_path(root, &workspace, "previous");
    // What was moved out of the last copy, and whether this one replaced it:
    // a preparation that fails before then gives the last copy its
    // artifacts back.
    let mut moved = Vec::new();
    let mut swapped = false;
    let result = (|| {
        let canonical_root =
            canonicalize_simplified(root).map_err(|error| io_error(root, error))?;
        // Each artifact taken from the last copy is found before the copy, so
        // the copy leaves its path out: gson's `gson/target` was 1,265 files
        // cloned from the project only to be removed again.
        let reused = reuse_paths
            .iter()
            .map(|requested| {
                checked_reuse_path(&workspace, requested).map(|from| (requested, from))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (left_out, beside) = copy_project(
            CopyRoots {
                source: root,
                destination: &staging,
                final_destination: &workspace,
                canonical_source: &canonical_root,
                left,
                asked,
            },
            dependencies,
            operations,
        )?;
        // Those of the artifacts that cannot be moved.
        let mut stay = Vec::new();
        for (requested, from) in reused {
            let to = staging.join(requested);
            // Output directories are excluded from the mirror only at the
            // root, so the staging tree may already hold a stale source copy
            // of a nested artifact. The cached artifact is the exact
            // post-build state and replaces it wholesale.
            match fs::symlink_metadata(&to) {
                Ok(existing) if existing.file_type().is_dir() => {
                    fs::remove_dir_all(&to).map_err(|error| io_error(&to, error))?;
                }
                Ok(_) => {
                    fs::remove_file(&to).map_err(|error| io_error(&to, error))?;
                }
                Err(_) => {}
            }
            // fault-site: workspace.prepare-cached-workspace-with-operations.symlink-metadata
            let metadata = fs::symlink_metadata(&from).map_err(|error| io_error(&from, error))?;
            if !metadata.file_type().is_dir() && !metadata.file_type().is_file() {
                return Err(WorkspaceError::UnsupportedEntry(from));
            }
            // The copy it comes from is discarded once this one is in place,
            // so the artifact is moved rather than copied: one rename keeps
            // every file's bytes and its time, as the build left them. A copy
            // stamped with the time of copying made a generated source
            // (gson's `target/generated-sources`) newer than its class, and
            // Maven compiled every module again.
            // fault-site: workspace.prepare-cached-workspace-with-operations.create-dir-all
            fs::create_dir_all(to.parent().expect("reuse parent"))
                .map_err(|error| io_error(&to, error))?;
            if was_moved(operations.rename(&from, &to))? {
                moved.push((from, to));
            } else {
                stay.push(from);
            }
        }
        let last = fs::symlink_metadata(&workspace).is_ok();
        let aside = last && stay.is_empty() && was_moved(operations.rename(&workspace, &previous))?;
        if last && !aside {
            // The last copy cannot be moved: this one is moved into it.
            make_room(&workspace, &previous, &stay, operations)?;
            fill(&staging, &workspace)?;
        } else if let Err(error) = operations.rename(&staging, &workspace) {
            if aside && fs::symlink_metadata(&workspace).is_err() {
                let _ = operations.rename(&previous, &workspace);
            }
            return Err(error);
        }
        swapped = true;
        let dependents = &beside.dependents;
        dependents
            .leave_in(&workspace)
            .map_err(|error| io_error(&workspace, error))?;
        let (beside, newest) = match beside.around {
            Some(mut around) => {
                around.stays = true;
                (std::mem::take(&mut around.whole), around.newest)
            }
            None => (
                link_repository_around(root, &workspace, &beside, operations),
                UNIX_EPOCH,
            ),
        };
        Ok(Swapped {
            workspace: workspace.clone(),
            replaced: last.then(|| previous.clone()),
            left_out,
            beside,
            newest,
        })
    })();
    if !swapped {
        // Best effort: an artifact that cannot go back is built again.
        moved.iter().rev().for_each(|(from, to)| {
            let _ = fs::rename(to, from);
        });
    }
    if fs::symlink_metadata(&staging).is_ok() {
        // fault-site: workspace.prepare-cached-workspace-with-operations.remove-stored-tree-deferred-2
        remove_scratch_tree_deferred(root, &staging)?;
    }
    result
}

/// The state of every regular file in the mirror the moment before the
/// wrapped command starts: relative path to (length, modified time). Cheap to
/// take (stat only) and precise enough to attribute changes to the command.
pub struct WorkspaceOutputBaseline {
    entries: BTreeMap<PathBuf, (u64, SystemTime)>,
    /// The same of each package the copy has beside the project's.
    beside: Vec<(Whole, WorkspaceOutputBaseline)>,
}

impl WorkspaceOutputBaseline {
    /// Walk both inventories in path order. Most files are unchanged, so
    /// looking each one up in the other inventory twice costs the most
    /// when the command has written the least.
    fn changes<'a>(&'a self, current: &'a Self) -> (Vec<&'a PathBuf>, Vec<&'a PathBuf>) {
        use std::cmp::Ordering::{Equal, Greater, Less};

        let mut before = self.entries.iter();
        let mut after = current.entries.iter();
        let mut old = before.next();
        let mut new = after.next();
        let mut changed = Vec::new();
        let mut deleted = Vec::new();
        while let (Some((a, earlier)), Some((b, later))) = (old, new) {
            match a.cmp(b) {
                Less => {
                    deleted.push(a);
                    old = before.next();
                }
                Equal => {
                    if earlier != later {
                        changed.push(b);
                    }
                    old = before.next();
                    new = after.next();
                }
                Greater => {
                    changed.push(b);
                    new = after.next();
                }
            }
        }
        changed.extend(new.into_iter().chain(after).map(|(path, _)| path));
        deleted.extend(old.into_iter().chain(before).map(|(path, _)| path));
        (changed, deleted)
    }
}

/// What flowed back to the real project after the wrapped command finished.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CommandOutputSync {
    pub synced: usize,
    /// Where the synced files went, for the line that reports them.
    pub synced_paths: Vec<PathBuf>,
    /// Source files the command modified inside the workspace. Their mirror
    /// copies are instrumented, so copying them back would inject probes into
    /// the user's repository; they are reported instead.
    pub skipped_instrumented: Vec<PathBuf>,
    /// Files the command deleted inside the workspace. Deletions are reported
    /// rather than propagated: a defect here would destroy user data.
    pub deleted_in_workspace: Vec<PathBuf>,
}

fn walk_output_files(
    workspace: &Path,
    directory: &Path,
    entries: &mut Vec<(PathBuf, (u64, SystemTime))>,
) -> Result<(), WorkspaceError> {
    // Take each name once. Sorting DirEntry values by file_name would
    // allocate another copy of both names for every comparison.
    // fault-site: workspace.walk-output-files.read-dir
    let mut listed = fs::read_dir(directory)
        .map_err(|error| io_error(directory, error))?
        .map(|entry| entry.map(|file| file.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| io_error(directory, error))?;
    // What Composer installs is a dependency as much as what npm does.
    let loads = listed.iter().any(|name| name == "autoload.php");
    if loads && crate::php_project::installed_by_composer(directory) {
        return Ok(());
    }
    // By name, so a walk meets what it cannot read in the same order on
    // every platform.
    listed.sort_unstable();
    for name in listed {
        // Supercov's generated state never flows back, `.git` is not a
        // command output, and symlinks (the node_modules link above all) point
        // at the real project already.
        if directory == workspace && matches!(name.to_str(), Some(".supercov") | Some(".git")) {
            continue;
        }
        let path = directory.join(&name);
        // fault-site: workspace.walk-output-files.symlink-metadata
        let metadata = fs::symlink_metadata(&path).map_err(|error| io_error(&path, error))?;
        // Dependencies are never command outputs. Nested node_modules may be
        // materialised clones (see copy_tree), and a tool's cache inside any
        // node_modules must not flow back into the project's dependency tree.
        if metadata.is_symlink() || metadata.is_dir() && name.to_str() == Some("node_modules") {
            continue;
        }
        if metadata.is_dir() {
            walk_output_files(workspace, &path, entries)?;
        } else if metadata.is_file() {
            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            let relative = path
                .strip_prefix(workspace)
                .expect("a walked path is in the workspace")
                .to_owned();
            entries.push((relative, (metadata.len(), modified)));
        }
    }
    Ok(())
}

pub fn workspace_output_baseline(
    workspace: &Path,
) -> Result<WorkspaceOutputBaseline, WorkspaceError> {
    // Build the map in bulk from the ordered walk.
    let mut entries = Vec::new();
    walk_output_files(workspace, workspace, &mut entries)?;
    Ok(WorkspaceOutputBaseline {
        entries: entries.into_iter().collect(),
        beside: Vec::new(),
    })
}

/// [`workspace_output_baseline`] of a copy that has the packages `beside` too.
pub(crate) fn output_baseline_of(
    workspace: &Path,
    beside: Vec<Whole>,
) -> Result<WorkspaceOutputBaseline, WorkspaceError> {
    let mut baseline = workspace_output_baseline(workspace)?;
    for whole in beside {
        let of_package = workspace_output_baseline(&whole.copy)?;
        baseline.beside.push((whole, of_package));
    }
    Ok(baseline)
}

/// Refuse to copy through any pre-existing symlink component under the
/// project root, so a command output can never be redirected outside it.
fn validate_writeback_destination(root: &Path, relative: &Path) -> Result<(), WorkspaceError> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(WorkspaceError::UnsafePath(relative.into()));
    }
    let mut current = root.to_owned();
    let checked = relative.components().try_for_each(|component| {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                ControlFlow::Break(Err(WorkspaceError::UnsafePath(current.clone())))
            }
            Ok(_) => ControlFlow::Continue(()),
            // Nothing below a path that is not there can be a link.
            Err(error) if error.kind() == io::ErrorKind::NotFound => ControlFlow::Break(Ok(())),
            Err(error) => ControlFlow::Break(Err(io_error(&current, error))),
        }
    });
    match checked {
        ControlFlow::Break(result) => result,
        ControlFlow::Continue(()) => Ok(()),
    }
}

/// Paths by the place a reader would look for them: each top-level directory,
/// or one beside the project (`../helper/`), with how many of the files it
/// holds, the largest first, and files at the root by name. "synced 2553
/// file(s)" named none of them, and 2,547 were a build nobody expected in the
/// checkout.
pub fn summarize_paths(paths: &[PathBuf]) -> String {
    const SHOWN: usize = 4;
    let mut places = BTreeMap::<String, usize>::new();
    for path in paths {
        let up = path
            .components()
            .take_while(|part| *part == Component::ParentDir);
        let mut components = path.components();
        let first = components.by_ref().take(up.count() + 1);
        let first = local_name(&first.collect::<PathBuf>());
        let place = if components.next().is_some() {
            format!("{first}/")
        } else {
            first
        };
        *places.entry(place).or_default() += 1;
    }
    let mut places = places.into_iter().collect::<Vec<_>>();
    places.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let mut shown = places
        .iter()
        .take(SHOWN)
        .map(|(place, count)| {
            if place.ends_with('/') {
                format!("{place} {count}")
            } else {
                place.clone()
            }
        })
        .collect::<Vec<_>>();
    if places.len() > SHOWN {
        let rest = places[SHOWN..]
            .iter()
            .map(|(_, count)| count)
            .sum::<usize>();
        shown.push(format!("{rest} elsewhere"));
    }
    shown.join(", ")
}

/// The build output directories of files built from instrumented source.
///
/// Such a directory is the outermost one holding the file that the project
/// either ignores in git or does not have: `.next`, `dist`, `build`. A
/// directory the project tracks is not one, so a generated file next to
/// updated snapshots withholds only itself.
struct BuiltDirectories<'a> {
    root: &'a Path,
    judged: BTreeMap<PathBuf, bool>,
    directories: BTreeSet<PathBuf>,
}

impl<'a> BuiltDirectories<'a> {
    fn new(root: &'a Path) -> Self {
        Self {
            root,
            judged: BTreeMap::new(),
            directories: BTreeSet::new(),
        }
    }

    fn add(&mut self, relative: &Path) {
        let mut directory = PathBuf::new();
        let Some(parent) = relative.parent() else {
            return;
        };
        for component in parent.components() {
            directory.push(component);
            let root = self.root;
            let output = *self
                .judged
                .entry(directory.clone())
                .or_insert_with(|| is_build_output(root, &directory));
            if output {
                self.directories.insert(directory);
                return;
            }
        }
    }

    fn holds(&self, relative: &Path) -> bool {
        relative
            .ancestors()
            .skip(1)
            .any(|directory| self.directories.contains(directory))
    }
}

/// Cargo's target directories inside a copy, judged once each. Anything
/// Cargo built in a copy was compiled from its instrumented sources: a test
/// command that ran `cargo build` there synced thousands of files back over
/// the project's `target/`, and the project's next build linked crates with
/// probes in them. A target directory is told by what Cargo keeps in it:
/// `.rustc_info.json` at its root, `.cargo-lock` in each profile directory,
/// and a `CACHEDIR.TAG` naming Cargo -- which Cargo writes only when it made
/// the directory itself, and a test had already made `target/` there.
struct CargoTargets<'a> {
    workspace: &'a Path,
    judged: BTreeMap<PathBuf, bool>,
}

impl<'a> CargoTargets<'a> {
    fn new(workspace: &'a Path) -> Self {
        Self {
            workspace,
            judged: BTreeMap::new(),
        }
    }

    fn hold(&mut self, relative: &Path) -> bool {
        let mut directory = PathBuf::new();
        let parent = relative.parent().expect("a file's path has a parent");
        for component in parent.components() {
            directory.push(component);
            let workspace = self.workspace;
            let target = *self.judged.entry(directory.clone()).or_insert_with(|| {
                let path = workspace.join(&directory);
                path.join(".rustc_info.json").is_file()
                    || path.join(".cargo-lock").is_file()
                    || fs::read(path.join("CACHEDIR.TAG"))
                        .is_ok_and(|tag| tag.windows(5).any(|window| window == b"cargo"))
            });
            if target {
                return true;
            }
        }
        false
    }
}

/// A bundle, a module or the source map of one.
fn compiled_javascript(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension, "js" | "mjs" | "cjs" | "map"))
}

/// A wasm module with Supercov's region export in it: built from a crate
/// the run instrumented.
fn instrumented_wasm(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "wasm")
        && fs::read(path)
            .is_ok_and(|bytes| memchr::memmem::find(&bytes, b"__supercov_region_").is_some())
}

fn is_build_output(root: &Path, directory: &Path) -> bool {
    if fs::symlink_metadata(root.join(directory)).is_err() {
        return true;
    }
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "-q", "--"])
        .arg(directory)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .launch_status()
        .is_ok_and(|status| status.code() == Some(0))
}

/// A text file larger than this is copied as it is.
const NAMED_FILE_LIMIT: u64 = 16 << 20;

/// The spellings of the copy's directory a file can hold, each with the
/// project's directory spelled the same way: as the path is, as JSON writes
/// a Windows path (`C:\\project`), as a URL writes one (`C:/project`), and
/// as PHP writes any path in JSON (`\/home\/project`).
fn copy_and_project(root: &Path, workspace: &Path) -> Vec<(String, String)> {
    let mut places = Vec::new();
    let mut add = |copy: &Path, project: &Path| {
        let (copy, project) = (copy.to_string_lossy(), project.to_string_lossy());
        for (from, to) in [("\\", "\\"), ("\\", "\\\\"), ("\\", "/"), ("/", "\\/")] {
            let pair = (copy.replace(from, to), project.replace(from, to));
            if !pair.0.is_empty() && pair.0 != pair.1 && !places.contains(&pair) {
                places.push(pair);
            }
        }
    };
    add(workspace, root);
    if let (Ok(copy), Ok(project)) = (
        canonicalize_simplified(workspace),
        canonicalize_simplified(root),
    ) {
        add(&copy, &project);
        // What is around the project is around its copy.
        if let Some((tree, project)) = enclosing_tree(&project) {
            add(tree_around(&copy, &project), &tree);
        }
    }
    // A name made of a path can leave out what it begins with: PHP-Parser
    // calls its data sets `home/me/project/test/…`.
    let bare = |path: &str| path.strip_prefix('/').map(str::to_owned);
    let without = places
        .iter()
        .filter_map(|(copy, project)| bare(copy).zip(bare(project)))
        .collect::<Vec<_>>();
    places.extend(without);
    // The longest first, so one spelling inside another is not cut short.
    places.sort_by_key(|(copy, _)| std::cmp::Reverse(copy.len()));
    places
}

/// The same places in small letters too: a test report of .NET's names what
/// was tested so (the `storage` of a `.trx` file's tests).
fn with_small_letters(mut places: Vec<(String, String)>) -> Vec<(String, String)> {
    let small = places
        .iter()
        .map(|(copy, project)| (copy.to_lowercase(), project.to_lowercase()))
        .collect::<Vec<_>>();
    places.extend(small);
    places.sort_by_key(|(copy, _)| std::cmp::Reverse(copy.len()));
    places
}

/// The text of a file the command wrote, with the copy's directory replaced
/// by the project's, when the file is text that names the copy.
///
/// The command ran in the copy, so anything that wrote where it was wrote
/// the copy's path: a coverage report's `coverage-final.json` keyed every
/// file by it, `clover.xml` and a Cobertura report's `<source>` named it, and
/// a snapshot of a working directory holds it. Run without Supercov the same
/// files name the project, and a file that flows back to the project is to
/// be the file the command alone would have left there.
fn naming_the_project(
    file: &Path,
    places: &[(String, String)],
) -> Result<Option<String>, WorkspaceError> {
    // fault-site: workspace.naming-the-project.metadata
    let metadata = fs::metadata(file).map_err(|error| io_error(file, error))?;
    if !metadata.is_file() || metadata.len() > NAMED_FILE_LIMIT {
        return Ok(None);
    }
    // fault-site: workspace.naming-the-project.read
    let bytes = fs::read(file).map_err(|error| io_error(file, error))?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    Ok(project_named(&text, places))
}

/// What a Go or JVM command prints, passed on with the copy named as the
/// project. Maven ends a failed run with "Please refer to
/// <copy>/target/surefire-reports", Gradle with a `file://` address of its
/// report in the copy, and Go names a file in a compile error from where it
/// runs: `../../../../crypto.go:9:2` for `./crypto.go:9:2`.
pub fn console_names(root: &Path, workspace: &Path) -> crate::process_supervision::ConsoleNames {
    let up = workspace
        .strip_prefix(root)
        .ok()
        .map(|inside| inside.components().count())
        .filter(|levels| *levels > 0)
        .map(|levels| "../".repeat(levels));
    crate::process_supervision::ConsoleNames {
        places: copy_and_project(root, workspace),
        up_to_the_project: up,
        heard: None,
    }
}

/// `text` with each spelling of the copy's directory replaced by the
/// project's, when it holds one.
pub(crate) fn project_named(text: &str, places: &[(String, String)]) -> Option<String> {
    let next = |copy: &str, from: usize| Some(from + text[from..].find(copy)?);
    // Where each spelling comes next. It is looked for again only when the
    // text was read past that: a report names a file for each of thousands of
    // tests, and a spelling it never uses is a search through all of it.
    let mut found = places
        .iter()
        .map(|(copy, _)| next(copy, 0))
        .collect::<Vec<_>>();
    let mut out = String::with_capacity(text.len());
    let mut read = 0;
    // The next place the copy is named, the longest spelling where two start
    // together (`places` is sorted so).
    while let Some((at, place)) = found
        .iter()
        .enumerate()
        .filter_map(|(place, at)| Some(((*at)?, place)))
        .min()
    {
        let (copy, project) = &places[place];
        out.push_str(&text[read..at]);
        // The directory itself, not a neighbour whose name begins with it
        // (`app` beside `app-old`).
        read = at + copy.len();
        let continues = text[read..]
            .chars()
            .next()
            .is_some_and(|next| next.is_alphanumeric() || matches!(next, '-' | '_'));
        if continues {
            let first = text[at..].chars().next().expect("a match is not empty");
            out.push(first);
            read = at + first.len_utf8();
        } else {
            out.push_str(project);
        }
        let passed = found.iter_mut().zip(places);
        passed
            .filter(|(at, _)| at.is_some_and(|at| at < read))
            .for_each(|(at, (copy, _))| *at = next(copy, read));
    }
    out.push_str(&text[read..]);
    (out != text).then_some(out)
}

/// Copy files the wrapped command created or changed in the mirror back to
/// the real project, so `supercov -- <command>` leaves the working tree in
/// the same state `<command>` alone would have: updated snapshots, generated
/// fixtures, and reports land in the repository, not in a cache directory.
/// `protected` names relative paths whose mirror copies are instrumented and
/// must never flow back. What it wrote in a package the copy has beside the
/// project's goes to that package, and is named from the project.
pub fn sync_command_outputs(
    root: &Path,
    workspace: &Path,
    baseline: &WorkspaceOutputBaseline,
    protected: &BTreeSet<PathBuf>,
) -> Result<CommandOutputSync, WorkspaceError> {
    let kind = CommandOutputs::JavaScript;
    let mut all = sync_outputs_of(kind, root, workspace, baseline, protected)?;
    for (Whole { package, copy }, baseline) in &baseline.beside {
        let records = records_outside(workspace, copy);
        let of_package = sync_outputs(kind, package, copy, &records, baseline, &BTreeSet::new())?;
        let named = |paths: Vec<PathBuf>| {
            let from = root.join("package.json");
            let named = paths
                .into_iter()
                .map(|path| pathdiff(&from, &package.join(path)));
            named.collect::<Vec<_>>()
        };
        all.synced += of_package.synced;
        all.synced_paths.extend(named(of_package.synced_paths));
        let kept_back = named(of_package.skipped_instrumented);
        all.skipped_instrumented.extend(kept_back);
        let deleted = named(of_package.deleted_in_workspace);
        all.deleted_in_workspace.extend(deleted);
    }
    Ok(all)
}

/// Whose command ran in the copy, for what of its output is the copy's own.
///
/// A JavaScript build carries the instrumentation in what it compiles, and
/// is recognised by the runtime it imports. Go builds nothing into the tree
/// unless asked, and what it is asked to build holds the runtime's package.
/// Maven and Gradle compile into the tree, `target/` and `build/`, and what
/// they compile there is the copy's: only the reports they write beside it
/// are the command's own. Cargo builds outside the copy. PHP compiles
/// nothing into the tree, but a tool may pack the sources there are. .NET
/// builds into the tree too, and what it builds holds the runtime's library.
/// Dart and Flutter keep what they compile and resolve in directories of their
/// own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutputs {
    CSharp,
    Cpp,
    Swift,
    JavaScript,
    Dart,
    Go,
    Jvm,
    Php,
    Rust,
}

/// What Flutter builds in a package's `build`, each in a directory of its own.
const FLUTTER_BUILDS: &[&str] = &[
    "aar",
    "app",
    "flutter_assets",
    "hooks_runner",
    "host",
    "ios",
    "linux",
    "macos",
    "native_assets",
    "native_hooks",
    "test_cache",
    "unit_test_assets",
    "web",
    "windows",
];

/// Whether a file a Dart command wrote is what its tools keep for themselves:
/// what they compiled, or resolved for the package, which they do again in
/// the project. A report somebody has written to `build` is not.
fn kept_by_dart_s_tools(workspace: &Path, relative: &Path) -> bool {
    let names = relative.iter().collect::<Vec<_>>();
    let last = Path::new(names[names.len() - 1]);
    if [
        ".flutter-plugins",
        ".flutter-plugins-dependencies",
        "pubspec.lock",
    ]
    .iter()
    .any(|name| last == Path::new(name))
    {
        return true;
    }
    let built = (0..names.len() - 1).any(|at| {
        let first = names[at + 1].to_string_lossy();
        let ours = FLUTTER_BUILDS.contains(&first.as_ref())
            || first.starts_with('.')
            || last.extension().is_some_and(|kind| kind == "dill");
        let package = workspace.join(names[..at].iter().collect::<PathBuf>());
        names[at] == "build" && ours && package.join("pubspec.yaml").is_file()
    });
    built || names.iter().any(|name| *name == ".dart_tool")
}

/// Whether the project has a file as the command left it: `text`, or what is
/// at `from`.
fn already_so(to: &Path, from: &Path, text: Option<&[u8]>) -> bool {
    // fault-site: workspace.already-so.read
    let Ok(before) = fs::read(to) else {
        return false;
    };
    match text {
        Some(text) => before == text,
        // fault-site: workspace.already-so.read-copy
        None => fs::read(from).is_ok_and(|now| now == before),
    }
}

/// Whether a file a PHP command wrote is of the copy: made from sources with
/// probes in them, or naming the copy where the project's name cannot stand
/// instead. That is code a framework compiled for the place it is in, a
/// template or a container, and what `serialize()` wrote, which has the
/// length of a string before it.
fn of_the_php_copy(path: &Path, places: &[(String, String)]) -> Result<bool, WorkspaceError> {
    // fault-site: workspace.of-the-php-copy
    let bytes = fs::read(path).map_err(|error| io_error(path, error))?;
    let holds = |text: &str| memchr::memmem::find(&bytes, text.as_bytes()).is_some();
    let code = path.extension().is_some_and(|extension| extension == "php");
    let named = places.iter().any(|(copy, _)| holds(copy));
    Ok(holds("PHPUnit_Supercov") || named && (code || serialized(&bytes)))
}

/// Whether a string of `serialize()`'s is in `bytes`: `s:3:"php";`.
fn serialized(bytes: &[u8]) -> bool {
    memchr::memmem::find_iter(bytes, "s:").any(|at| {
        let length = &bytes[at + 2..];
        let digits = length.iter().take_while(|byte| byte.is_ascii_digit());
        let digits = digits.count();
        digits > 0 && length[digits..].starts_with(b":\"")
    })
}

/// A Go binary built in the copy: it links the runtime, whose package path
/// is in it.
fn links_the_go_runtime(path: &Path) -> Result<bool, WorkspaceError> {
    const MARKER: &[u8] = b"_supercov_runtime";
    // fault-site: workspace.links-the-go-runtime
    let bytes = fs::read(path).map_err(|error| io_error(path, error))?;
    Ok(bytes.contains(&0) && memchr::memmem::find(&bytes, MARKER).is_some())
}

/// The directories a JVM build writes its reports to, inside its output.
const JVM_REPORTS: &[&str] = &[
    "surefire-reports",
    "failsafe-reports",
    "test-results",
    "reports",
    "site",
];

/// Whether a file a JVM build wrote is the build's own state or what it
/// compiled, rather than a report: anything in Gradle's own directory (each
/// build of the project has one, `buildSrc` too), and anything in a module's
/// output directory outside the report directories. An output directory is
/// `target` beside a `pom.xml` and `build` in a project of a Gradle build,
/// so a package named `build` is not one. `projects` says of each directory
/// already asked about whether it is such a project.
fn jvm_build_state(
    workspace: &Path,
    relative: &Path,
    projects: &mut BTreeMap<PathBuf, bool>,
) -> bool {
    let parts = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if parts.iter().any(|part| part == ".gradle") {
        return true;
    }
    // The copy's build files carry what Supercov added to them.
    if parts.last().is_some_and(|name| {
        matches!(
            name.as_str(),
            "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "settings.gradle"
                | "settings.gradle.kts"
        )
    }) {
        return true;
    }
    if relative
        .extension()
        .is_some_and(|extension| extension == "class" || extension == "jar")
    {
        return true;
    }
    let mut module = PathBuf::new();
    // A file's path has a part at least.
    parts
        .iter()
        .enumerate()
        .find_map(|(index, part)| {
            let output = match part.as_str() {
                "target" => workspace.join(&module).join("pom.xml").is_file(),
                "build" => match projects.get(&module) {
                    Some(project) => *project,
                    None => {
                        let project = crate::jvm_project::is_gradle_project(workspace, &module);
                        projects.insert(module.clone(), project);
                        project
                    }
                },
                _ => false,
            };
            if output {
                return Some(
                    !parts[index + 1..]
                        .iter()
                        .any(|inside| JVM_REPORTS.contains(&inside.as_str())),
                );
            }
            module.push(part);
            None
        })
        .unwrap_or(false)
}

/// What a run leaves in the copy that is no output of the command's own:
/// wrangler's local state (`.wrangler/`, its dev server's cache and
/// storage), and the wrapped configurations Supercov hands `wrangler dev`.
/// Returned, they put a Worker's dev state and Supercov's files in the
/// project.
fn run_state(relative: &Path) -> bool {
    relative.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        name == ".wrangler" || name.starts_with(crate::rust_worker::WRAPPED_PREFIX)
    })
}

/// Where the copy `workspace` has the records of TypeScript's notes on a build
/// in it (`.tsbuildinfo`), which its runtime keeps (typeChecks.cjs,
/// `native_typescript`), each by the path of the notes. By them the notes stay
/// in the copy: they say what that build put out, and the project has none of
/// it.
pub(crate) fn records_of_builds(workspace: &Path) -> PathBuf {
    workspace.join(".supercov/typescript")
}

/// The same for what is at `path`, around the project's copy.
pub(crate) fn records_outside(workspace: &Path, path: &Path) -> PathBuf {
    let copy = copy_directory_of(workspace);
    let local = copy.and_then(|copy| path.strip_prefix(copy).ok());
    records_of_builds(workspace)
        .join("outside")
        .join(local.unwrap_or(Path::new("")))
}

/// `sync_command_outputs` for a command of any of the languages that run in
/// a copy.
pub fn sync_outputs_of(
    kind: CommandOutputs,
    root: &Path,
    workspace: &Path,
    baseline: &WorkspaceOutputBaseline,
    protected: &BTreeSet<PathBuf>,
) -> Result<CommandOutputSync, WorkspaceError> {
    let records = records_of_builds(workspace);
    sync_outputs(kind, root, workspace, &records, baseline, protected)
}

/// [`sync_outputs_of`] where the copy's builds have their `records`.
fn sync_outputs(
    kind: CommandOutputs,
    root: &Path,
    workspace: &Path,
    records: &Path,
    baseline: &WorkspaceOutputBaseline,
    protected: &BTreeSet<PathBuf>,
) -> Result<CommandOutputSync, WorkspaceError> {
    let build_notes = |relative: &Path| records.join(relative).is_file();
    let current = workspace_output_baseline(workspace)?;
    let (written, deleted) = baseline.changes(&current);
    let mut sync = CommandOutputSync::default();
    // A file the command built FROM an instrumented source carries the
    // instrumentation with it. Copying that into the project would leave
    // probes and a workspace-only runtime import in the application's own
    // build output, which is the one thing isolation promises never
    // happens. The generated runtime lives only inside a workspace, so a
    // reference to it is proof the file is not the command's own output.
    //
    // Nor is the rest of the build it belongs to. `next build` wrote 2,547
    // files of which a handful imported the runtime; the others (chunks with
    // probes, manifests naming workspace paths) were copied, and a later
    // `next start` in the project would have served an instrumented build.
    let mut places = copy_and_project(root, workspace);
    if kind == CommandOutputs::CSharp {
        places = with_small_letters(places);
    }
    let mut changed = Vec::new();
    let mut built = BTreeSet::new();
    let mut built_directories = BuiltDirectories::new(root);
    let mut cargo_targets = CargoTargets::new(workspace);
    let mut gradle_projects = BTreeMap::new();
    let swift_builds = crate::swift_build::Outputs::of(workspace);
    let mut dotnet_builds = crate::csharp_project::Builds::of(workspace);
    for relative in written {
        if run_state(relative) || build_notes(relative) {
            continue;
        }
        if !protected.contains(relative) {
            match kind {
                CommandOutputs::JavaScript => {
                    // Compiled code marks a build. A report that quotes a
                    // stack frame of the runtime does not: the screenshots
                    // and traces beside a failed Playwright test's
                    // `error-context.md` are the command's own output.
                    let compiled = compiled_javascript(relative);
                    if built_from_instrumented_source(&workspace.join(relative), compiled)? {
                        built.insert(relative.clone());
                        if compiled {
                            built_directories.add(relative);
                        }
                    } else if cargo_targets.hold(relative)
                        || relative
                            .file_name()
                            .is_some_and(|name| name == "Cargo.lock")
                    {
                        // A Rust crate the run instrumented, which the suite
                        // built in the copy (a Worker, a wasm library): what
                        // Cargo built carries the probes.
                        built.insert(relative.clone());
                    } else if instrumented_wasm(&workspace.join(relative)) {
                        // And so does the wasm generated from it, with the
                        // glue beside it: `pkg/` would hand the project a
                        // module that records coverage.
                        built.insert(relative.clone());
                        built_directories.add(relative);
                    }
                }
                CommandOutputs::Cpp => {
                    if crate::cpp_build::is_of_the_copy(workspace, relative) {
                        built.insert(relative.clone());
                    }
                }
                CommandOutputs::CSharp => {
                    if dotnet_builds.made(relative) {
                        built.insert(relative.clone());
                    }
                }
                CommandOutputs::Dart => {
                    if kept_by_dart_s_tools(workspace, relative) {
                        continue;
                    }
                }
                CommandOutputs::Swift => {
                    if swift_builds.hold(relative) {
                        built.insert(relative.clone());
                    }
                }
                CommandOutputs::Go => {
                    if links_the_go_runtime(&workspace.join(relative))? {
                        built.insert(relative.clone());
                    }
                }
                CommandOutputs::Jvm => {
                    if jvm_build_state(workspace, relative, &mut gradle_projects) {
                        built.insert(relative.clone());
                    }
                }
                CommandOutputs::Php => {
                    if of_the_php_copy(&workspace.join(relative), &places)? {
                        built.insert(relative.clone());
                    }
                }
                // Any Rust file in the copy may have been rewritten, the
                // tests among them for their assertions. And the lockfile
                // Cargo writes when a project has none is what the run's
                // dependencies are read from: returned, it made the run
                // that wrote it stale the moment it ended, and every test
                // affected by a change to one line. What Cargo built in the
                // copy was built from those rewritten files.
                CommandOutputs::Rust => {
                    if relative
                        .extension()
                        .is_some_and(|extension| extension == "rs")
                        || relative
                            .file_name()
                            .is_some_and(|name| name == "Cargo.lock")
                        || cargo_targets.hold(relative)
                    {
                        built.insert(relative.clone());
                    } else if instrumented_wasm(&workspace.join(relative)) {
                        // A Worker a test started had `wrangler dev` build
                        // it from the rewritten crate: returned, its `build/`
                        // put a module that records coverage in the project,
                        // where a build that embeds it would ship it.
                        built.insert(relative.clone());
                        built_directories.add(relative);
                    }
                }
            }
        }
        changed.push(relative);
    }
    for relative in changed {
        if protected.contains(relative)
            || built.contains(relative)
            || built_directories.holds(relative)
        {
            sync.skipped_instrumented.push(relative.clone());
            continue;
        }
        let from = workspace.join(relative);
        if unaccompanied_install_manifest(root, workspace, relative) {
            continue;
        }
        validate_writeback_destination(root, relative)?;
        let to = root.join(relative);
        let named = naming_the_project(&from, &places)?;
        // Dart's tools write again what is there: generated code, and what
        // Flutter tells the platforms' own builds.
        if kind == CommandOutputs::Dart
            && already_so(&to, &from, named.as_deref().map(str::as_bytes))
        {
            continue;
        }
        // A name in the project, never the project itself: validated above.
        let parent = to.parent().expect("a destination in the project");
        // fault-site: workspace.bring-back.create-dir-all
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        match named {
            Some(text) => {
                // fault-site: workspace.bring-back.write
                once_unshared(|| fs::write(&to, &text)).map_err(|error| io_error(&to, error))?;
                if let Ok(metadata) =
                    crate::fault::io("writeback-mode", io::ErrorKind::NotFound, || {
                        fs::metadata(&from)
                    })
                {
                    let _ = fs::set_permissions(&to, metadata.permissions());
                }
            }
            None => {
                // fault-site: workspace.bring-back.copy
                once_unshared(|| fs::copy(&from, &to)).map_err(|error| io_error(&to, error))?;
            }
        }
        sync.synced += 1;
        sync.synced_paths.push(relative.clone());
    }
    for relative in deleted {
        // Only what the project still has is worth a line: a rebuilt `.next`
        // that never left the workspace "deleted" files nobody can find.
        if fs::symlink_metadata(root.join(relative)).is_ok() && !build_notes(relative) {
            sync.deleted_in_workspace.push(relative.clone());
        }
    }
    Ok(sync)
}

/// How long a write back waits on a file another process holds open.
#[cfg(windows)]
const SHARED_FILE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// `write`, tried again while Windows says another process has the file
/// open (a sharing or lock violation): runs side by side in one project
/// write the same report back (Surefire's), and one of three such runs
/// failed on JDK 21, Windows ARM (2026-12-03). Elsewhere a file another
/// process has open is written as it is.
fn once_unshared<T>(mut write: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    #[cfg(windows)]
    {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        const ERROR_LOCK_VIOLATION: i32 = 33;
        let deadline = std::time::Instant::now() + SHARED_FILE_WAIT;
        loop {
            match write() {
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
                    ) && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                done => return done,
            }
        }
    }
    #[cfg(not(windows))]
    write()
}

/// What flowed back and what stayed, as the lines a run prints about it.
pub fn describe_command_outputs(outputs: &CommandOutputSync) -> Vec<String> {
    let mut lines = Vec::new();
    if outputs.synced > 0 {
        lines.push(format!(
            "[supercov] synced {} file(s) the command created or changed back to the project: {}",
            outputs.synced,
            summarize_paths(&outputs.synced_paths)
        ));
    }
    if !outputs.skipped_instrumented.is_empty() {
        lines.push(format!(
            "[supercov] {} file(s) stayed in the isolated workspace: they are instrumented copies, or were built from them, and must not overwrite your project: {}",
            outputs.skipped_instrumented.len(),
            summarize_paths(&outputs.skipped_instrumented)
        ));
    }
    if !outputs.deleted_in_workspace.is_empty() {
        lines.push(format!(
            "[supercov] the command deleted {} file(s) in the isolated workspace; deletions are not propagated to the project: {}",
            outputs.deleted_in_workspace.len(),
            summarize_paths(&outputs.deleted_in_workspace)
        ));
    }
    lines
}

/// The variables that name a repository, its index and its objects, which
/// `git rev-parse --local-env-vars` lists beside those that hold settings.
const REPOSITORY_VARIABLES: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
];

/// Git in the repository of `directory`, whatever repository Supercov was
/// started for. A commit hands its hooks the index it is made of, as a path
/// of its own for `git commit -a`: the copy's repository was made in it, so
/// a commit whose hook ran Supercov held none of its changes, and git hid
/// later edits of the measured files.
fn git_at(directory: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("git");
    command
        .arg("-C")
        .arg(directory)
        .env("GIT_TERMINAL_PROMPT", "0");
    REPOSITORY_VARIABLES.iter().for_each(|name| {
        command.env_remove(name);
    });
    command
}

/// Git's answer to `arguments` in `directory`, as it wrote it.
fn git_answer(directory: &Path, arguments: &[&str]) -> Result<Vec<u8>, String> {
    let output = crate::fault::io("git", io::ErrorKind::NotFound, || {
        git_at(directory)
            .args(arguments)
            // The repository's references are written as git's files are.
            .env("GIT_DEFAULT_REF_FORMAT", "files")
            .stdin(std::process::Stdio::null())
            .launch_output()
    })
    .map_err(|error| format!("git {}: {error}", arguments.join(" ")))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "git {}: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// The workspace's own git repository, made on a thread of its own while the
/// rest of the run starts.
///
/// Tools in a test command read git: npm's template-oss-check derives the
/// repository and release branches it expects from it, and semver's posttest
/// failed without one ("\"repository\" ... expected to be removed"). The
/// project's own .git is never shared -- a test's `git add` or `commit`
/// would then change the user's index and refs -- so this is a repository
/// that borrows the project's objects and has its own refs, index and config:
/// the project's HEAD, branches, tags, remotes and remote branches, and an
/// index read from HEAD. Best effort: without git, or on any failure, the
/// workspace has no .git.
pub(crate) struct WorkspaceRepository(Option<Ahead<Result<(), String>>>);

impl WorkspaceRepository {
    /// Starts making the repository of the copy of `root`, where the project
    /// has one.
    pub(crate) fn start(root: &Path, at: PathBuf) -> Self {
        Self(root.join(".git").exists().then(|| {
            let root = root.to_owned();
            Ahead::start(at, move |at| make_repository(&root, at))
        }))
    }

    /// Waits for it and puts it in `workspace`.
    pub(crate) fn place(self, workspace: &Path) -> Result<(), String> {
        let Some(mut repository) = self.0 else {
            return Ok(());
        };
        let (made, at) = repository.made();
        made?;
        let (from, to) = (at.join(".git"), workspace.join(".git"));
        repository_step(|| patiently(|| std::fs::rename(&from, &to)))
    }
}

/// A step of making the repository in the file system: a site of its own, as
/// these run beside the run's other steps, whose calls tests count.
fn repository_step<T>(step: impl FnOnce() -> io::Result<T>) -> Result<T, String> {
    crate::fault::io("repository", io::ErrorKind::PermissionDenied, step)
        .map_err(|error| error.to_string())
}

/// Makes a repository at `at` that reads as the one at `root` does.
fn make_repository(root: &Path, at: &Path) -> Result<(), String> {
    // Git's own start is most of each answer, and none of these needs
    // another's.
    let made_at = at.to_string_lossy();
    let ((made, head), (listed, remotes)) = crate::threads::both(
        || {
            crate::threads::both(
                || git_answer(root, &["init", "--quiet", &made_at]),
                || {
                    let asked = ["--git-common-dir", "HEAD", "--symbolic-full-name", "HEAD"];
                    git_answer(root, &[&["rev-parse"], &asked[..]].concat())
                },
            )
        },
        || {
            crate::threads::both(
                || {
                    let shown = "--format=%(objectname) %(refname) %(symref)";
                    let named = ["refs/heads", "refs/tags", "refs/remotes"];
                    git_answer(root, &[&["for-each-ref", shown], &named[..]].concat())
                },
                || {
                    let addresses = r"^remote\..*\.url$";
                    git_answer(root, &["config", "-z", "--get-regexp", addresses])
                },
            )
        },
    );
    made?;
    let own = at.join(".git");
    let write = |file: &str, contents: &[u8]| {
        let path = own.join(file);
        repository_step(|| {
            std::fs::create_dir_all(path.parent().expect("a file of the repository"))
                .and_then(|()| std::fs::write(&path, contents))
        })
    };
    let head = head?;
    let head = String::from_utf8_lossy(&head);
    let mut head = head.lines();
    let mut answer = || head.next().unwrap_or_default();
    let (common, commit, branch) = (root.join(answer()), answer(), answer());
    // The project's objects are borrowed, and none copied: from a shallow
    // project -- a CI checkout -- a clone borrows nothing and packed every
    // object again, 34 MB and 0.3 s of git each run in Excalidraw's. Its
    // shallow boundary is kept.
    write(
        "objects/info/alternates",
        format!("{}\n", common.join("objects").display()).as_bytes(),
    )?;
    if let Ok(shallow) = std::fs::read(common.join("shallow")) {
        write("shallow", &shallow)?;
    }
    // The branches and tags as git packs them, each on its line. One that
    // names another (`refs/remotes/origin/HEAD`) is a file that says so.
    let listed = listed?;
    let mut packed = b"# pack-refs with: sorted \n".to_vec();
    for line in listed.split(|byte| *byte == b'\n') {
        match line.split_last() {
            Some((b' ', reference)) => {
                packed.extend_from_slice(reference);
                packed.push(b'\n');
            }
            Some(_) => {
                let named = String::from_utf8_lossy(line);
                let mut words = named.split(' ').skip(1);
                let mut word = || words.next().unwrap_or_default();
                let (name, target) = (word(), word());
                write(name, format!("ref: {target}\n").as_bytes())?;
            }
            None => {}
        }
    }
    write("packed-refs", &packed)?;
    write(
        "HEAD",
        // A detached HEAD's full name is its own.
        if branch == "HEAD" {
            format!("{commit}\n")
        } else {
            format!("ref: {branch}\n")
        }
        .as_bytes(),
    )?;
    // As configured: `git remote get-url` applies the user's insteadOf
    // rewrites, which git's own reads apply again. Git finds none where the
    // project has no remote, and says so by failing.
    let mut config = repository_step(|| std::fs::read_to_string(own.join("config")))?;
    let remotes = remotes.unwrap_or_default();
    let remotes = String::from_utf8_lossy(&remotes);
    let mut addresses = BTreeMap::<_, Vec<_>>::new();
    for (key, address) in remotes
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'))
    {
        let name = &key["remote.".len()..key.len() - ".url".len()];
        addresses.entry(name).or_default().push(address);
    }
    for (name, addresses) in addresses {
        config.push_str(&format!("[remote {}]\n", configured(name)));
        config.extend(
            addresses
                .into_iter()
                .map(|address| format!("\turl = {}\n", configured(address))),
        );
        let fetched = format!("+refs/heads/*:refs/remotes/{name}/*");
        config.push_str(&format!("\tfetch = {}\n", configured(&fetched)));
    }
    write("config", config.as_bytes())?;
    git_answer(at, &["read-tree", "HEAD"])?;
    // Supercov's own directories are not the command's untracked files.
    let mut excluded = std::fs::read(own.join("info/exclude")).unwrap_or_default();
    excluded.extend_from_slice(b"\n.supercov/\n");
    write("info/exclude", &excluded)
}

/// `value` in quotes, as git's configuration is read.
fn configured(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

/// Both Git commands speak NUL-separated paths. Index only the rewritten
/// names and keep the tracked ones in Git's order, without decoding them.
fn rewritten_in_index(listed: &[u8], files: &[String]) -> Vec<u8> {
    let rewritten = files
        .iter()
        .map(String::as_bytes)
        .collect::<std::collections::HashSet<_>>();
    let mut hidden = Vec::new();
    for path in listed.split(|&byte| byte == 0) {
        if !path.is_empty() && rewritten.contains(path) {
            hidden.extend_from_slice(path);
            hidden.push(0);
        }
    }
    hidden
}

/// Keep the files Supercov rewrote out of the workspace repository's status:
/// natively they are unmodified, and a test that checks for a clean tree must
/// find one. Best effort, as the repository is.
pub fn hide_rewritten_files(workspace: &Path, files: &[String]) {
    if files.is_empty() || !workspace.join(".git").is_dir() {
        return;
    }
    let run = |arguments: &[&str], input: &[u8]| {
        let output = crate::fault::io("git", io::ErrorKind::NotFound, || {
            git_at(workspace)
                .args(arguments)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .launch()
                .and_then(|mut child| {
                    // Written and closed before the wait; a git that stopped
                    // reading is still waited for.
                    let stdin = child.stdin.take().expect("stdin is piped");
                    let written = { stdin }.write_all(input);
                    written.and(child.wait_with_output())
                })
        })
        .ok()?;
        output.status.success().then_some(output.stdout)
    };
    // Only tracked files carry the bit; git refuses the rest.
    let Some(listed) = run(&["ls-files", "-z"], b"") else {
        return;
    };
    let hidden = rewritten_in_index(&listed, files);
    if !hidden.is_empty() {
        let _ = run(
            &["update-index", "--skip-worktree", "-z", "--stdin"],
            &hidden,
        );
    }
}

/// Whether `relative` is the manifest or lockfile of an install the command
/// made in the workspace alone. node_modules never flows back, so copying
/// these would leave the project claiming an install it does not have: tap
/// installs its plugins into .tap/plugins, found package.json and a lockfile
/// there on the next run without Supercov, and failed to import them. Left
/// out, the tool installs them again as it would the first time.
fn unaccompanied_install_manifest(root: &Path, workspace: &Path, relative: &Path) -> bool {
    let manifest = relative
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            matches!(
                name,
                "package.json"
                    | "package-lock.json"
                    | "npm-shrinkwrap.json"
                    | "yarn.lock"
                    | "pnpm-lock.yaml"
                    | "bun.lock"
                    | "bun.lockb"
            )
        });
    let directory = relative.parent().expect("a file's path has a parent");
    manifest
        && workspace.join(directory).join("node_modules").is_dir()
        && !root.join(directory).join("node_modules").exists()
}

/// Whether `path` mentions the generated runtime module, which exists only
/// inside an instrumented workspace. Read as bytes: build output can be
/// minified, source-mapped or not valid UTF-8, and the marker is ASCII.
/// Whether a file the command wrote came out of instrumented source: it
/// names the generated runtime, which lives only inside a workspace, or it is
/// compiled code that calls the probes. A bundler that inlines the runtime
/// leaves no path to it in a chunk (Turbopack's name it only in their source
/// maps), but the probe calls are still there. A minifier renames the
/// probes' local names and cannot rename the global they are read from: a
/// Vite production build of the instrumented copy held none of the first
/// two, and was synced over the project's `dist/`.
fn built_from_instrumented_source(path: &Path, compiled: bool) -> Result<bool, WorkspaceError> {
    const RUNTIME: &[u8] = b".supercov/node_modules/";
    const PROBE: &[u8] = b"__supercov";
    const GLOBAL: &[u8] = b"__SUPERCOV_DIRECT_RUNTIME__";
    // fault-site: workspace.built-from-instrumented-source
    let contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(path, error)),
    };
    // Every file a build left in the copy is read, thousands of a Next build:
    // a window compared at every byte was most of the time after the tests.
    let holds = |marker: &[u8]| memchr::memmem::find(&contents, marker).is_some();
    Ok(holds(RUNTIME) || (compiled && (holds(PROBE) || holds(GLOBAL))))
}

/// Takes the sources out of a finished run's copy, `workspace`, and the
/// scripts the run wrote there: the run still holds the copy's lock.
pub fn prune_cached_workspace_sources(
    root: &Path,
    workspace: &Path,
) -> Result<Vec<String>, WorkspaceError> {
    if fs::symlink_metadata(workspace).is_err() {
        return Ok(Vec::new());
    }
    let keep = BTreeSet::from(["node_modules".to_owned(), ".supercov".to_owned()]);
    let mut removed = Vec::new();
    // fault-site: workspace.prune-cached-workspace-sources.read-dir
    for entry in fs::read_dir(workspace).map_err(|error| io_error(workspace, error))? {
        let entry = entry.map_err(|error| io_error(workspace, error))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| WorkspaceError::UnsafePath(entry.path()))?;
        if keep.contains(&name) {
            continue;
        }
        // fault-site: workspace.prune-cached-workspace-sources.remove-scratch-tree-deferred
        remove_scratch_tree_deferred(root, &entry.path())?;
        removed.push(name);
    }
    // The configurations and helpers each run writes into the copy's
    // `.supercov/` (playwright.config.mjs, vitest.config.mjs ...) are
    // written again by the next run. Left behind, they are scripts inside the
    // project that a linter run over `.` reads: ESLint's flat config ignores
    // only node_modules and .git, so `eslint .` failed after a measured run.
    let generated = workspace.join(".supercov");
    if let Ok(entries) = fs::read_dir(&generated) {
        for entry in entries.flatten() {
            let path = entry.path();
            let script = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                matches!(
                    e,
                    "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" | "jsx" | "tsx"
                )
            });
            if script && fs::file_type(&entry).is_ok_and(|kind| kind.is_file()) {
                fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
                removed.push(format!(".supercov/{}", entry.file_name().to_string_lossy()));
            }
        }
    }
    clear_around(root, workspace);
    removed.sort();
    Ok(removed)
}

/// Removes what lies around a package's copy -- the rest of its repository,
/// linked or copied beside it on the way up -- and the views beside the copy,
/// which the next run makes again. Left in the project's `.supercov`, the
/// first was the repository's other packages to a test runner started in the
/// project, and a view the project itself once more: Vitest's includes
/// followed the links and ran a monorepo's other apps' tests too, and after a
/// run that had linted the project, Vitest and Jest ran each of its tests
/// twice. No runner looks for tests in a `node_modules`, and the next run
/// corrects the one that is there. Best effort, as making them is.
fn clear_around(root: &Path, workspace: &Path) {
    let copy = copy_directory_of(workspace).expect("a workspace lies in its copy");
    for view in crate::source_view::beside(&copy) {
        // fault-site: workspace.clear-around.view
        let _ = remove_scratch_tree_deferred(root, &view);
    }
    // The package's copy and each directory above it, short of the copy's.
    let path_down = workspace
        .ancestors()
        .take_while(|directory| *directory != copy)
        .collect::<Vec<_>>();
    for level in path_down.iter().skip(1) {
        // fault-site: workspace.clear-around.read-dir
        for entry in fs::read_dir(level).into_iter().flatten().flatten() {
            let path = entry.path();
            // fault-site: workspace.clear-around.file-type
            let directory = fs::file_type(&entry).is_ok_and(|kind| kind.is_dir());
            let kept = directory && path.ends_with("node_modules");
            if !kept && !path_down.contains(&path.as_path()) {
                // fault-site: workspace.clear-around.remove
                let _ = remove(root, &path);
            }
        }
    }
}

/// The directory an Ant build reaches out to: the closest one holding the
/// project and every file its build imports. Ametys keeps a thin `build.xml`
/// in each component that imports a shared harness from
/// `../../../tools/master`, beside the component's own repository rather
/// than in it, so the repository alone does not hold what the build reads.
fn ant_anchor(root: &Path) -> Option<(PathBuf, PathBuf)> {
    if crate::jvm_project::detect_build(root, &[]) != crate::jvm_project::JvmBuild::Ant {
        return None;
    }
    let build = crate::ant_build::read_ant_build(root, &std::collections::BTreeMap::new());
    let anchor = crate::ant_build::outside_anchor(root, &build)?;
    let relative = crate::ant_build::normalized(root)
        .strip_prefix(&anchor)
        .expect("the anchor is a directory the project is in")
        .to_path_buf();
    if anchor.file_name().is_none()
        || relative
            .components()
            .any(|component| component.as_os_str() == ".supercov")
    {
        return None;
    }
    Some((anchor, relative))
}

/// What a project's copy is laid out within: its repository, or the
/// directory its Ant build reaches out to, whichever lies higher.
pub(crate) fn enclosing_tree(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let repository = enclosing_repository(root)
        .map(|(repository, relative)| (repository.to_path_buf(), relative.to_path_buf()));
    match (repository, ant_anchor(root)) {
        (Some(repository), Some(anchor)) => Some(
            if anchor.1.components().count() > repository.1.components().count() {
                anchor
            } else {
                repository
            },
        ),
        (repository, anchor) => repository.or(anchor),
    }
}

/// Makes `file`, which a copy reaches through the links around it, a file of
/// the copy's own: every linked directory on the way from `tree` down to it
/// becomes a real one, holding links to what the linked one held, and a link
/// at `file` itself is removed. What is written there afterwards changes the
/// copy and nothing it links to. A build that runs a task from a file outside
/// the project -- Ant's `<junit>` in a shared harness -- is changed this way
/// without copying the rest of that harness.
pub fn unfold_links_to(tree: &Path, file: &Path) -> io::Result<()> {
    // Only ever inside one of Supercov's own copies: what is unfolded here is
    // replaced, and nothing of the checkout may be.
    if !tree
        .components()
        .any(|component| component.as_os_str() == ".supercov")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not inside a Supercov copy", tree.display()),
        ));
    }
    let Ok(relative) = file.strip_prefix(tree) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not under {}", file.display(), tree.display()),
        ));
    };
    let mut directory = tree.to_path_buf();
    let components = relative.components().collect::<Vec<_>>();
    for component in &components[..components.len().saturating_sub(1)] {
        directory.push(component);
        // fault-site: workspace.unfold-links-to.symlink-metadata
        let metadata = fs::symlink_metadata(&directory)?;
        if !metadata.file_type().is_symlink() {
            continue;
        }
        // fault-site: workspace.unfold-links-to.canonicalize
        let target = fs::canonicalize(&directory)?;
        // fault-site: workspace.unfold-links-to.remove-file-1
        fs::remove_file(&directory).or_else(|_| fs::remove_dir(&directory))?;
        // fault-site: workspace.unfold-links-to.create-dir
        fs::create_dir(&directory)?;
        // Written down as soon as it is real, so a failure part way still
        // leaves it to be made a link again (`relink_unfolded`).
        record_unfolded(tree, directory.strip_prefix(tree).unwrap_or(&directory))?;
        // fault-site: workspace.unfold-links-to.read-dir
        for entry in fs::read_dir(&target)? {
            let entry = entry?;
            let name = entry.file_name();
            // As `link_repository_around`: never a repository's own.
            if matches!(name.to_str(), Some(".git" | ".supercov")) {
                continue;
            }
            let linked = entry.path();
            let is_directory = fs::metadata(&linked).is_ok_and(|metadata| metadata.is_dir());
            let destination = directory.join(&name);
            if create_link(&linked, &destination, is_directory).is_err() && !is_directory {
                // fault-site: workspace.unfold-links-to.copy
                fs::copy(&linked, &destination)?;
            }
        }
    }
    if fs::symlink_metadata(file).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        // fault-site: workspace.unfold-links-to.remove-file-2
        fs::remove_file(file)?;
    }
    record_unfolded(tree, relative)
}

fn record_unfolded(tree: &Path, relative: &Path) -> io::Result<()> {
    let record = tree.join(UNFOLDED_RECORD);
    let mut listed = fs::read_to_string(&record).unwrap_or_default();
    listed.push_str(&relative.to_string_lossy());
    listed.push('\n');
    // fault-site: workspace.record-unfolded
    fs::write(record, listed)
}

/// The directory of a copy directly under `.supercov`'s own container
/// (`.supercov/workspaces/workspace`, `.supercov/work/<run>`): everything a
/// run may unfold and patch lies under it.
pub fn copy_directory_of(workspace: &Path) -> Option<PathBuf> {
    workspace
        .ancestors()
        .find(|directory| {
            directory
                .parent()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .is_some_and(|name| name == ".supercov")
        })
        .map(Path::to_path_buf)
}

/// What `unfold_links_to` made of the copy's own, in the tree around it.
const UNFOLDED_RECORD: &str = ".supercov-unfolded";

/// Removes what an earlier run unfolded, outermost first, so the links around
/// a fresh copy are made again: a run changes the original of a file it
/// reaches through them, not what the run before it left there.
fn relink_unfolded(tree: &Path, workspace: &Path) {
    let record = tree.join(UNFOLDED_RECORD);
    let Ok(listed) = fs::read_to_string(&record) else {
        return;
    };
    let mut paths = listed
        .lines()
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|path| {
            path.components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        })
        .collect::<Vec<_>>();
    paths.sort_by_key(|path| path.components().count());
    for path in paths {
        let path = tree.join(path);
        // Never the directories the copy itself is in. What is a directory of
        // links is corrected where it is (`Around`).
        if workspace.starts_with(&path) || path.ends_with("node_modules") {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {
                let _ = fs::remove_dir_all(&path);
            }
            Ok(_) => {
                let _ = fs::remove_file(&path);
            }
            Err(_) => {}
        }
    }
    let _ = fs::remove_file(record);
}

/// Small entries a copy reaches through links above its repository, copied
/// in. A script there that writes beside itself -- Ametys's
/// `run-single-test.sh` writes the build file it runs into `.single-test/`
/// -- otherwise writes through the link into the checkout. What is larger
/// than `limit` bytes (a shared harness of hundreds of megabytes) stays a
/// link: it is read, and copying it would cost every run. Recorded like an
/// unfolded file, so the next copy starts from the checkout again.
pub fn copy_small_links_around(copy: &Path, workspace: &Path, limit: u64) -> io::Result<()> {
    let Ok(below) = workspace.strip_prefix(copy) else {
        return Ok(());
    };
    // From the workspace up to the copy: the levels between them hold what
    // the copy links to, the workspace and the copy themselves do not.
    let path_down = below
        .ancestors()
        .map(|ancestor| copy.join(ancestor))
        .collect::<Vec<_>>();
    let between = path_down.len().saturating_sub(2);
    for level in path_down.iter().skip(1).take(between) {
        // Never empty: each level holds the next one down.
        // fault-site: workspace.copy-small-links-around.read-dir
        fs::read_dir(level)?.try_for_each(|entry| {
            let path = entry?.path();
            // fault-site: workspace.copy-small-links-around.symlink-metadata
            if path_down.contains(&path) || !fs::symlink_metadata(&path)?.file_type().is_symlink() {
                return Ok(());
            }
            // fault-site: workspace.copy-small-links-around.canonicalize
            let target = fs::canonicalize(&path)?;
            if !fits_within(&target, limit) {
                return Ok(());
            }
            // fault-site: workspace.copy-small-links-around.remove-file
            fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))?;
            record_unfolded(copy, path.strip_prefix(copy).unwrap_or(&path))?;
            copy_plain_tree(&target, &path)
        })?;
    }
    Ok(())
}

/// Whether a file or directory holds no more than `limit` bytes, counting
/// files reached through no link; stops counting once past it.
fn fits_within(path: &Path, limit: u64) -> bool {
    fn within(path: &Path, limit: u64, total: &mut u64) -> bool {
        // fault-site: workspace.within.symlink-metadata
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return false;
        };
        if metadata.file_type().is_symlink() {
            return true;
        }
        if metadata.is_dir() {
            // fault-site: workspace.within.read-dir
            let Ok(entries) = fs::read_dir(path) else {
                return false;
            };
            return entries
                .filter_map(Result::ok)
                .all(|entry| within(&entry.path(), limit, total));
        }
        *total += metadata.len();
        *total <= limit
    }
    within(path, limit, &mut 0)
}

/// A directory or file copied as it is, links inside it kept as links.
fn copy_plain_tree(from: &Path, to: &Path) -> io::Result<()> {
    // fault-site: workspace.copy-plain-tree.symlink-metadata
    let metadata = fs::symlink_metadata(from)?;
    if metadata.file_type().is_symlink() {
        // fault-site: workspace.copy-plain-tree.read-link
        let target = fs::read_link(from)?;
        let directory = fs::metadata(from).is_ok_and(|metadata| metadata.is_dir());
        return create_link(&target, to, directory);
    }
    if !metadata.is_dir() {
        // fault-site: workspace.copy-plain-tree.copy
        fs::copy(from, to)?;
        return Ok(());
    }
    // fault-site: workspace.copy-plain-tree.create-dir
    fs::create_dir(to)?;
    // fault-site: workspace.copy-plain-tree.read-dir
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        copy_plain_tree(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Before linking around a fresh copy, what an earlier run unfolded is made
/// links again (`relink_unfolded`).
/// Every level from the copy's own directory down to the project is read for
/// a record: one written at another level (by an earlier version, or for a
/// copy laid out in another tree) is honoured too.
fn relink_around(_root: &Path, workspace: &Path) {
    let Some(copy) = copy_directory_of(workspace) else {
        return;
    };
    // Up to the copy's own directory.
    let _ = workspace.ancestors().skip(1).try_for_each(|level| {
        relink_unfolded(level, workspace);
        (level != copy).then_some(())
    });
}

/// Supercov's store tells Git to ignore all of it (`*`), and a tool that
/// finds a project's sources the way Git lists them walks up from the copy
/// and meets that file: Tailwind's automatic source detection found no file
/// at all, and a Next.js app's measured build had none of the utility classes only
/// its own components use. Beside the copy, above the copied project, the
/// copy's directory lets everything back in, for a scan that starts inside.
/// Git never reads it: the directories above it are ignored already. Best
/// effort, and outside the counted filesystem calls: nothing depends on it.
fn let_copy_be_scanned(workspace: &Path) {
    // A workspace is its project's layout below one of the store's copies.
    let copy =
        copy_directory_of(workspace).expect("a workspace lies below a copy directory in the store");
    let_be_scanned(&copy);
}

/// The same for the copy in `copy`.
fn let_be_scanned(copy: &Path) {
    let ignore = copy.join(".gitignore");
    if std::fs::symlink_metadata(&ignore).is_err() {
        let _ = std::fs::write(&ignore, "!*\n");
    }
}

/// The copy's own `.supercov` (its runtime, manifest and cached artifacts)
/// is not the project's: the checkout has none there. Beside the copy the
/// directory lets everything back in for tools that find sources the way Git
/// lists them (`let_copy_be_scanned`), and Tailwind's automatic source
/// detection read all of it: on Rallly 1,864 more files, 17,137 more
/// candidates, and four utilities the plain build never had (`blur` and
/// `isolate` from Supercov's cached runtime among them). It is ignored the
/// way the project's store is. Best effort, and outside the counted
/// filesystem calls: nothing depends on it.
pub fn keep_supercov_out_of_scans(workspace: &Path) {
    let ignore = workspace.join(".supercov/.gitignore");
    if workspace.join(".supercov").is_dir() && std::fs::symlink_metadata(&ignore).is_err() {
        let _ = std::fs::write(&ignore, "*\n");
    }
}

#[cfg(test)]
mod tests {

    /// On Windows a write back to a file another process holds open waits
    /// for it to be let go, rather than failing the run.
    #[cfg(windows)]
    #[test]
    fn a_write_back_waits_for_a_file_another_process_holds_open() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!(
            "supercov-unshared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let to = root.join("report.txt");
        fs::write(&to, "before").unwrap();
        // Open with no sharing: every other open fails until it is closed.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&to)
            .unwrap();
        assert!(
            fs::write(&to, "x").is_err(),
            "a held file must refuse a write"
        );
        let release = crate::threads::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        once_unshared(|| fs::write(&to, "after")).unwrap();
        release.join().unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "after");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copys_own_supercov_is_ignored_by_scans_once_it_exists() {
        let workspace = std::env::temp_dir().join(format!(
            "supercov-scans-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&workspace).unwrap();
        // No .supercov yet: nothing is made.
        keep_supercov_out_of_scans(&workspace);
        assert!(!workspace.join(".supercov").exists());
        // The run's own directory: ignored whole, as the project's store is.
        fs::create_dir(workspace.join(".supercov")).unwrap();
        keep_supercov_out_of_scans(&workspace);
        assert_eq!(
            fs::read(workspace.join(".supercov/.gitignore")).unwrap(),
            b"*\n"
        );
        // One already there is left as it is.
        fs::write(workspace.join(".supercov/.gitignore"), b"kept\n").unwrap();
        keep_supercov_out_of_scans(&workspace);
        assert_eq!(
            fs::read(workspace.join(".supercov/.gitignore")).unwrap(),
            b"kept\n"
        );
        let _ = fs::remove_dir_all(&workspace);
    }

    #[cfg(unix)]
    #[test]
    fn small_entries_above_a_repository_are_copied_and_large_ones_stay_linked() {
        let top = std::env::temp_dir().join(format!(
            "supercov-small-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real = top.join("real");
        fs::create_dir_all(real.join("scratch")).unwrap();
        fs::write(real.join("run.sh"), "echo").unwrap();
        fs::write(real.join("scratch/forms.xml"), "original").unwrap();
        // A link inside is neither counted nor followed: it is copied as one.
        std::os::unix::fs::symlink("../harness", real.join("scratch/harness")).unwrap();
        fs::create_dir_all(real.join("harness")).unwrap();
        fs::write(real.join("harness/big.jar"), vec![0u8; 2048]).unwrap();
        let copy = top.join("project/.supercov/workspaces/workspace");
        let workspace = copy.join("tree/plugins/forms");
        fs::create_dir_all(&workspace).unwrap();
        for name in ["run.sh", "scratch", "harness"] {
            let directory = real.join(name).is_dir();
            create_link(&real.join(name), &copy.join("tree").join(name), directory).unwrap();
        }
        // What is the copy's own already stays as it is.
        fs::write(copy.join("tree/plugins/notes.txt"), "own").unwrap();
        copy_small_links_around(&copy, &workspace, 1024).unwrap();
        assert_eq!(
            fs::read_to_string(copy.join("tree/plugins/notes.txt")).unwrap(),
            "own"
        );
        assert!(
            fs::symlink_metadata(copy.join("tree/scratch/harness"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        // A workspace that is the copy has nothing between them.
        copy_small_links_around(&copy, &copy, 1024).unwrap();
        let tree = copy.join("tree");
        assert!(
            !fs::symlink_metadata(tree.join("scratch"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            !fs::symlink_metadata(tree.join("run.sh"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            fs::symlink_metadata(tree.join("harness"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "past the limit"
        );
        // A script writing beside itself now writes into the copy.
        fs::write(tree.join("scratch/forms.xml"), "patched").unwrap();
        assert_eq!(
            fs::read_to_string(real.join("scratch/forms.xml")).unwrap(),
            "original"
        );
        // The next copy starts from the checkout again.
        relink_around(&top, &workspace);
        assert!(fs::symlink_metadata(tree.join("scratch")).is_err());
        assert!(workspace.is_dir());
        fs::remove_dir_all(top).unwrap();
    }

    /// Each step of copying the small entries around a copy that fails
    /// stops it, and so does each step of making a linked file the copy's
    /// own; an entry whose size cannot be read, or whose directory cannot
    /// be listed, is left linked. A file directly in the tree, or under a
    /// linked directory that holds nothing, has nothing above it to unfold.
    #[cfg(unix)]
    #[test]
    fn each_step_of_laying_out_around_a_copy_that_fails_stops_it() {
        let link = |target: &Path, at: &Path| std::os::unix::fs::symlink(target, at).unwrap();
        let symlink = |path: &Path| fs::symlink_metadata(path).unwrap().file_type().is_symlink();
        let fresh = |name: &str| {
            let top = std::env::temp_dir().join(format!(
                "supercov-around-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let real = top.join("real");
            fs::create_dir_all(real.join("scratch/empty")).unwrap();
            fs::create_dir_all(real.join("tools/build")).unwrap();
            fs::create_dir_all(real.join("nothing")).unwrap();
            fs::write(real.join("scratch/forms.xml"), "original").unwrap();
            link(Path::new("forms.xml"), &real.join("scratch/alias.xml"));
            fs::write(real.join("tools/build/common.xml"), "original").unwrap();
            fs::write(real.join("tools/build/other.xml"), "kept").unwrap();
            // A file beside the directory unfolded first: copied when no link
            // can be made.
            fs::write(real.join("tools/top.xml"), "top").unwrap();
            let copy = top.join("project/.supercov/workspaces/workspace");
            let workspace = copy.join("tree/plugins/forms");
            fs::create_dir_all(&workspace).unwrap();
            link(&real.join("scratch"), &copy.join("tree/scratch"));
            link(&real.join("tools"), &copy.join("tools"));
            link(&real.join("nothing"), &copy.join("nothing"));
            (top, copy, workspace)
        };
        // Copying the small entries in.
        let (top, copy, workspace) = fresh("small");
        copy_small_links_around(&copy, &workspace, 1024).unwrap();
        assert!(!symlink(&copy.join("tree/scratch")));
        assert!(symlink(&copy.join("tree/scratch/alias.xml")));
        assert!(copy.join("tree/scratch/empty").is_dir());
        // A workspace outside the copy has nothing around it to copy.
        copy_small_links_around(&copy, &top.join("elsewhere"), 1024).unwrap();
        // A record naming nothing below the tree removes nothing, and goes.
        fs::write(copy.join(UNFOLDED_RECORD), "../outside\n\n").unwrap();
        relink_unfolded(&copy, &workspace);
        assert!(!copy.join(UNFOLDED_RECORD).exists());
        assert!(!symlink(&copy.join("tree/scratch")));
        fs::remove_dir_all(top).unwrap();
        for fault in [
            "fs.read_dir#workspace.copy-small-links-around.read-dir",
            "fs.read_dir entry#workspace.copy-small-links-around.read-dir",
            "fs.symlink_metadata#workspace.copy-small-links-around.symlink-metadata",
            "fs.canonicalize#workspace.copy-small-links-around.canonicalize",
            "fs.remove_file#workspace.copy-small-links-around.remove-file,fs.remove_dir#workspace.copy-small-links-around.remove-file",
            "fs.write#workspace.record-unfolded",
            "fs.symlink_metadata#workspace.copy-plain-tree.symlink-metadata",
            "fs.read_link#workspace.copy-plain-tree.read-link",
            "fs.copy#workspace.copy-plain-tree.copy",
            "fs.create_dir#workspace.copy-plain-tree.create-dir",
            "fs.read_dir#workspace.copy-plain-tree.read-dir",
            "fs.read_dir entry#workspace.copy-plain-tree.read-dir",
        ] {
            let (top, copy, workspace) = fresh("small-fault");
            let failed =
                crate::fault::during(fault, || copy_small_links_around(&copy, &workspace, 1024));
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(top).unwrap();
        }
        for fault in [
            "fs.symlink_metadata#workspace.within.symlink-metadata",
            "fs.read_dir#workspace.within.read-dir",
        ] {
            let (top, copy, workspace) = fresh("unsized");
            crate::fault::during(fault, || copy_small_links_around(&copy, &workspace, 1024))
                .unwrap();
            assert!(symlink(&copy.join("tree/scratch")), "{fault}");
            fs::remove_dir_all(top).unwrap();
        }
        // Making a linked file the copy's own.
        let (top, copy, _) = fresh("unfold");
        let file = copy.join("tools/build/common.xml");
        unfold_links_to(&copy, &copy.join("top.xml")).unwrap();
        unfold_links_to(&copy, &copy.join("nothing/added.xml")).unwrap();
        assert!(!symlink(&copy.join("nothing")));
        unfold_links_to(&copy, &file).unwrap();
        assert!(!symlink(&copy.join("tools/build")) && !file.exists());
        fs::remove_dir_all(top).unwrap();
        for fault in [
            "fs.symlink_metadata#workspace.unfold-links-to.symlink-metadata",
            "fs.canonicalize#workspace.unfold-links-to.canonicalize",
            "fs.remove_file#workspace.unfold-links-to.remove-file-1,fs.remove_dir#workspace.unfold-links-to.remove-file-1",
            "fs.create_dir#workspace.unfold-links-to.create-dir",
            "fs.write#workspace.record-unfolded",
            "fs.read_dir#workspace.unfold-links-to.read-dir",
            "fs.read_dir entry#workspace.unfold-links-to.read-dir",
            "fs.symlink=9,fs.copy#workspace.unfold-links-to.copy",
            "fs.remove_file#workspace.unfold-links-to.remove-file-2",
        ] {
            let (top, copy, _) = fresh("unfold-fault");
            let failed = crate::fault::during(fault, || {
                unfold_links_to(&copy, &copy.join("tools/build/common.xml"))
            });
            assert!(failed.is_err(), "{fault}");
            fs::remove_dir_all(top).unwrap();
        }
    }

    /// A copy is laid out within the higher of the project's repository and
    /// the directory its Ant build reaches out to; never the filesystem's
    /// root, and never a tree a Supercov copy lies inside.
    #[cfg(unix)]
    #[test]
    fn an_ant_build_lays_its_copy_out_within_what_it_reaches() {
        let top = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "supercov-anchor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let write = |relative: &str, text: &str| {
            let path = top.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let harness = r#"<project><target name="t"><junit><batchtest><fileset dir="test"/></batchtest></junit></target></project>"#;
        write("a/tools/common.xml", harness);
        write(
            "a/module/main/build.xml",
            r#"<project><import file="../../tools/common.xml"/></project>"#,
        );
        // A repository below what the build reaches: the reach wins.
        fs::create_dir_all(top.join("a/module/.git")).unwrap();
        assert_eq!(
            enclosing_tree(&top.join("a/module/main")),
            Some((top.join("a"), PathBuf::from("module/main")))
        );
        // A repository above it: the repository.
        write("b/x/tools/common.xml", harness);
        write(
            "b/x/main/build.xml",
            r#"<project><import file="../tools/common.xml"/></project>"#,
        );
        fs::create_dir_all(top.join("b/.git")).unwrap();
        assert_eq!(
            enclosing_tree(&top.join("b/x/main")),
            Some((top.join("b"), PathBuf::from("x/main")))
        );
        // A build reaching the filesystem's root is laid out within nothing.
        write(
            "c/build.xml",
            r#"<project><import file="/etc/hosts"/></project>"#,
        );
        assert_eq!(ant_anchor(&top.join("c")), None);
        // Nor is a copy's own build, reaching past the `.supercov` it is in.
        write("d/tools/common.xml", harness);
        write(
            "d/.supercov/w/main/build.xml",
            r#"<project><import file="../../../tools/common.xml"/></project>"#,
        );
        assert_eq!(ant_anchor(&top.join("d/.supercov/w/main")), None);
        fs::remove_dir_all(top).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_reached_through_links_is_made_the_copy_own() {
        let top = std::env::temp_dir().join(format!(
            "supercov-unfold-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real = top.join("real/tools/build");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("common.xml"), "original").unwrap();
        fs::write(real.join("other.xml"), "kept").unwrap();
        fs::create_dir_all(top.join("real/tools/.git")).unwrap();
        fs::write(top.join("real/tools/top.xml"), "top").unwrap();
        let tree = top.join("project/.supercov/workspaces/workspace");
        fs::create_dir_all(&tree).unwrap();
        // Never outside one of Supercov's copies.
        assert!(
            unfold_links_to(&top.join("real"), &top.join("real/tools/build/common.xml")).is_err()
        );
        assert_eq!(
            copy_directory_of(&tree.join("tree/project")),
            Some(tree.clone())
        );
        std::os::unix::fs::symlink(top.join("real/tools"), tree.join("tools")).unwrap();
        let file = tree.join("tools/build/common.xml");
        unfold_links_to(&tree, &file).unwrap();
        fs::write(&file, "changed").unwrap();
        assert_eq!(
            fs::read_to_string(real.join("common.xml")).unwrap(),
            "original",
            "the checkout is untouched"
        );
        assert_eq!(
            fs::read_to_string(tree.join("tools/build/other.xml")).unwrap(),
            "kept",
            "the rest is still reached"
        );
        assert!(fs::symlink_metadata(tree.join("tools")).unwrap().is_dir());
        assert!(
            !tree.join("tools/.git").exists(),
            "never a repository's own"
        );
        assert!(
            fs::symlink_metadata(tree.join("tools/build/other.xml"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        // Again, on the copy as it now is.
        unfold_links_to(&tree, &file).unwrap();
        assert!(unfold_links_to(&tree, &top.join("elsewhere.xml")).is_err());
        // Where a link cannot be made, a file is copied in and a directory
        // left out: what the build reads there is still the checkout's.
        std::os::unix::fs::symlink(top.join("real/tools"), tree.join("unlinked")).unwrap();
        crate::fault::during("fs.symlink", || {
            unfold_links_to(&tree, &tree.join("unlinked/top.xml"))
        })
        .unwrap();
        let copied = fs::symlink_metadata(tree.join("unlinked/top.xml")).unwrap();
        assert!(copied.is_file(), "copied rather than linked");
        assert!(!tree.join("unlinked/build").exists());
        // Only plain names below the tree are removed, and never the
        // directories the copy itself is in.
        fs::create_dir_all(tree.join("../outside")).unwrap();
        fs::create_dir_all(tree.join("project")).unwrap();
        let mut record = fs::read_to_string(tree.join(UNFOLDED_RECORD)).unwrap();
        record.push_str("../outside\nproject\n");
        fs::write(tree.join(UNFOLDED_RECORD), record).unwrap();
        // Before the next run, what was unfolded is removed, for the links to
        // be made again from the checkout.
        relink_unfolded(&tree, &tree.join("project"));
        assert!(tree.join("../outside").exists());
        assert!(tree.join("project").exists());
        assert!(
            fs::symlink_metadata(tree.join("tools")).is_err(),
            "removed to be linked again"
        );
        assert!(!tree.join(UNFOLDED_RECORD).exists());
        // A record a level below the copy's own directory is read as well.
        let below = tree.join("tree");
        fs::create_dir_all(below.join("project")).unwrap();
        fs::write(below.join("stale.xml"), "patched").unwrap();
        fs::write(below.join(UNFOLDED_RECORD), "stale.xml\n").unwrap();
        relink_around(&top, &below.join("project"));
        assert!(
            !below.join("stale.xml").exists(),
            "removed to be linked again"
        );
        assert!(
            below.join("project").is_dir(),
            "never the copy's own directories"
        );
        fs::remove_dir_all(top).unwrap();
    }

    /// A file at the project's root is in no directory that could be built
    /// output, and neither is no file at all.
    #[test]
    fn a_file_at_the_root_is_in_no_built_directory() {
        let mut built = BuiltDirectories::new(Path::new("/nowhere"));
        built.add(Path::new("file.txt"));
        built.add(Path::new(""));
        assert!(built.directories.is_empty() && built.judged.is_empty());
        assert!(!built.holds(Path::new("file.txt")));
    }

    #[test]
    fn file_urls_match_what_node_derives_for_every_path_shape() {
        use super::file_url_from_slash_path;
        assert_eq!(
            file_url_from_slash_path("C:/Users/runner/AppData/Local/Temp/x/register.mjs"),
            "file:///C:/Users/runner/AppData/Local/Temp/x/register.mjs"
        );
        assert_eq!(
            file_url_from_slash_path("C:/Users/a b/#1/register.mjs"),
            "file:///C:/Users/a%20b/%231/register.mjs"
        );
        assert_eq!(
            file_url_from_slash_path("//server/share/dir/register.mjs"),
            "file://server/share/dir/register.mjs"
        );
        assert_eq!(
            file_url_from_slash_path("/w/p/register.mjs"),
            "file:///w/p/register.mjs"
        );
        assert_eq!(
            file_url_from_slash_path("/w/p x?q/ü.mjs"),
            "file:///w/p%20x%3Fq/%C3%BC.mjs"
        );
        // A server named alone is its root.
        assert_eq!(file_url_from_slash_path("//server"), "file://server/");
    }

    #[test]
    fn verbatim_prefixes_are_stripped_and_plain_paths_left_alone() {
        use super::strip_verbatim;
        assert_eq!(strip_verbatim(r"\\?\C:\a\b").as_deref(), Some(r"C:\a\b"));
        assert_eq!(strip_verbatim(r"\\?\d:\x").as_deref(), Some(r"d:\x"));
        assert_eq!(
            strip_verbatim(r"\\?\UNC\server\share\dir").as_deref(),
            Some(r"\\server\share\dir")
        );
        assert_eq!(strip_verbatim(r"C:\a\b"), None);
        assert_eq!(strip_verbatim("/w/project"), None);
        assert_eq!(strip_verbatim(r"\\server\share"), None);
        assert_eq!(strip_verbatim(r"\\?\"), None);
    }

    #[test]
    fn a_drive_needs_a_letter_and_a_colon() {
        use super::strip_verbatim;
        assert_eq!(strip_verbatim(r"\\?\1:\a"), None);
        assert_eq!(strip_verbatim(r"\\?\C\a"), None);
    }

    /// A linked virtual environment is found up to two directories down, and
    /// never inside what a project does not own: dependencies, Supercov's own
    /// store, the repository.
    #[cfg(unix)]
    #[test]
    fn a_linked_virtual_environment_is_found_only_where_the_project_keeps_it() {
        let base = std::env::temp_dir().join(format!(
            "supercov-venv-search-{}-{}",
            std::process::id(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        ));
        let venv = base.join("venv");
        fs::create_dir_all(&venv).unwrap();
        fs::write(venv.join("pyvenv.cfg"), "home = /usr\n").unwrap();
        let workspace = base.join("workspace");
        for skipped in ["node_modules/pkg", ".supercov/x", ".git/y"] {
            fs::create_dir_all(workspace.join(skipped)).unwrap();
            std::os::unix::fs::symlink(&venv, workspace.join(skipped).join(".venv")).unwrap();
        }
        fs::create_dir_all(workspace.join("a/b/c")).unwrap();
        std::os::unix::fs::symlink(&venv, workspace.join("a/b/c/.venv")).unwrap();
        fs::write(workspace.join("a/file"), "").unwrap();
        // Three levels down is past the search; the skipped trees hide theirs.
        assert!(!links_a_virtual_environment(&workspace));
        std::os::unix::fs::symlink(&venv, workspace.join("a/b/.venv")).unwrap();
        assert!(links_a_virtual_environment(&workspace));
        // A link to anything else is no environment.
        let other = base.join("other");
        fs::create_dir_all(workspace.join("api")).unwrap();
        std::os::unix::fs::symlink(&other, workspace.join("api/.venv")).unwrap();
        fs::remove_file(workspace.join("a/b/.venv")).unwrap();
        assert!(!links_a_virtual_environment(&workspace));
        fs::remove_dir_all(&base).unwrap();
    }

    use super::*;

    #[test]
    fn a_moved_build_has_no_times_to_compare() {
        let base = std::env::temp_dir().join(format!("supercov-moved-build-{}", unique()));
        let (replaced, workspace) = (base.join("replaced"), base.join("workspace"));
        fs::create_dir_all(replaced.join("build/sub")).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        fs::write(replaced.join("build/sub/program"), "built").unwrap();
        fs::rename(replaced.join("build"), workspace.join("build")).unwrap();
        let mut files = Vec::new();
        keep_times_of_directories(&replaced, &workspace, &mut files);
        assert!(files.is_empty());
        fs::create_dir_all(replaced.join("build/sub")).unwrap();
        fs::write(replaced.join("build/sub/program"), "older").unwrap();
        keep_times_of_directories(&replaced, &workspace, &mut files);
        let expected = [(
            replaced.join("build/sub/program"),
            workspace.join("build/sub/program"),
        )];
        assert_eq!(files, expected);

        // A failed listing can look empty even though its files exist.
        // They still need a byte comparison before setting their times.
        files.clear();
        crate::fault::during("fs.read_dir@1", || {
            keep_times_of_directories(&replaced, &workspace, &mut files);
        });
        assert_eq!(files, expected);
        fs::remove_dir_all(base).unwrap();
    }

    /// A new copy's files are all newer than the last build, or as old as the
    /// project's. What did not change takes its old time back, and what did
    /// has the time of now; what is new, or no source of a build, keeps its
    /// own.
    #[test]
    fn only_what_a_new_copy_holds_unchanged_keeps_its_time() {
        let base = std::env::temp_dir().join(format!("supercov-keep-times-{}", unique()));
        let (replaced, workspace) = (base.join("replaced"), base.join("workspace"));
        for (tree, edited) in [(&replaced, "one"), (&workspace, "two")] {
            for directory in ["same", "grown", "node_modules"] {
                fs::create_dir_all(tree.join(directory)).unwrap();
            }
            for file in ["same/a.rs", "grown/a.rs", "node_modules/a.js"] {
                fs::write(tree.join(file), "alike").unwrap();
            }
            fs::write(tree.join("grown/b.rs"), edited).unwrap();
        }
        fs::write(workspace.join("grown/c.rs"), "new").unwrap();
        let old = UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        for file in ["same/a.rs", "grown/a.rs", "grown/b.rs", "node_modules/a.js"] {
            fs::open_with(OpenOptions::new().write(true), replaced.join(file))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        // Edited while the last run was building, in a copy that has the
        // project's times.
        give_time(&workspace.join("grown/b.rs"), old).unwrap();
        #[cfg(unix)]
        for directory in ["same", "grown"] {
            fs::open_with(OpenOptions::new().read(true), replaced.join(directory))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        keep_times(&replaced, &workspace);
        let kept = |path: &str| {
            fs::symlink_metadata(workspace.join(path))
                .unwrap()
                .modified()
                .unwrap()
                == old
        };
        assert!(kept("same/a.rs") && kept("grown/a.rs"));
        for path in ["grown", "grown/b.rs", "grown/c.rs", "node_modules/a.js"] {
            assert!(!kept(path), "{path}");
        }
        #[cfg(unix)]
        assert!(kept("same"));
        assert!(keep_time(&replaced.join("absent"), &workspace).is_err());
        assert!(keep_time(&replaced, &workspace.join("absent")).is_err());
        fs::remove_dir_all(base).unwrap();
    }

    /// A tree that cannot be linked -- its directory, its listing, an
    /// entry's type, a link or a hard link failing -- is not linked, and
    /// what was made of it is gone.
    #[cfg(unix)]
    #[test]
    fn a_tree_that_cannot_be_linked_is_left_unmade() {
        let source = std::env::temp_dir().join(format!("supercov-link-source-{}", unique()));
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested/file"), "x").unwrap();
        std::os::unix::fs::symlink("nested/file", source.join("link")).unwrap();
        for operation in [
            "create_dir",
            "read_dir",
            "file_type",
            "read_link",
            "symlink",
            "hard_link",
        ] {
            let destination = source.with_extension(operation);
            let linked = crate::fault::during(&format!("fs.{operation}"), || {
                hard_link_tree(&source, &destination)
            });
            assert!(!linked, "{operation}");
            assert!(!destination.exists(), "{operation}");
        }
        let whole = source.with_extension("whole");
        assert!(hard_link_tree(&source, &whole));
        assert_eq!(fs::read_to_string(whole.join("link")).unwrap(), "x");
        fs::remove_dir_all(whole).unwrap();
        fs::remove_dir_all(source).unwrap();
    }

    /// Linking a project's dependencies refuses what it cannot make, at each
    /// step: its own listing and directory, the tools of `.bin` (listed
    /// first), and a scope's packages. A store linked in place of
    /// `node_modules` that cannot be resolved or read is refused too.
    #[cfg(unix)]
    #[test]
    fn linking_dependencies_refuses_each_step_that_fails() {
        let root = project();
        fs::create_dir_all(root.join("node_modules/@acme/pkg")).unwrap();
        fs::create_dir_all(root.join("node_modules/plain")).unwrap();
        fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
        fs::write(root.join("node_modules/.bin/tool"), "").unwrap();
        // In sorted order: `.bin` (link_tools), `@acme` (a scope), `plain`.
        for fault in [
            "fs.symlink_metadata",
            "fs.create_dir_all",
            "fs.read_dir",
            "fs.create_dir_all@2",
            "fs.read_dir@2",
            "fs.symlink",
            "fs.file_type",
            "fs.create_dir_all@3",
            "fs.read_dir@3",
            "fs.file_type@2",
            "fs.symlink@2",
        ] {
            let workspace = root.with_extension(format!("copy-{}", unique()));
            let linked = crate::fault::during(fault, || {
                link_dependencies(
                    &root,
                    &Beside::linked(&root),
                    None,
                    &workspace.join("node_modules"),
                )
            });
            assert!(linked.is_err(), "{fault}");
            let _ = fs::remove_dir_all(workspace);
        }
        let store = root.with_extension("store");
        fs::create_dir_all(store.join("left-pad")).unwrap();
        let linked_root = project();
        std::os::unix::fs::symlink(&store, linked_root.join("node_modules")).unwrap();
        for fault in ["fs.canonicalize", "fs.symlink_metadata@2", "fs.file_type"] {
            let workspace = linked_root.with_extension(format!("copy-{}", unique()));
            let linked = crate::fault::during(fault, || {
                link_dependencies(
                    &linked_root,
                    &Beside::linked(&linked_root),
                    None,
                    &workspace.join("node_modules"),
                )
            });
            assert!(linked.is_err(), "{fault}");
            let _ = fs::remove_dir_all(workspace);
        }
        for directory in [root, store, linked_root] {
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// Copying a tree refuses each step that fails: its directory and its
    /// listing, an entry's type, a link's target read, resolved or its type,
    /// a link remade (resolved, dangling, or a virtual environment's), and a
    /// nested `node_modules` that could not be linked whole, linked entry by
    /// entry.
    #[cfg(unix)]
    #[test]
    fn copying_a_tree_refuses_each_step_that_fails() {
        let copied = |entries: &dyn Fn(&Path), fault: &str| {
            let source = std::env::temp_dir().join(format!("supercov-copy-source-{}", unique()));
            fs::create_dir_all(&source).unwrap();
            entries(&source);
            let destination = source.with_extension("copy");
            let canonical = canonicalize_simplified(&source).unwrap();
            let result = crate::fault::during(fault, || {
                copy_project(
                    whole(&source, &canonical, &destination),
                    None,
                    &mut SystemWorkspaceOperations,
                )
            });
            let _ = fs::remove_dir_all(&destination);
            fs::remove_dir_all(&source).unwrap();
            result
        };
        let plain = |root: &Path| fs::write(root.join("file"), "x").unwrap();
        let linked = |root: &Path| {
            fs::write(root.join("file"), "x").unwrap();
            std::os::unix::fs::symlink("file", root.join("link")).unwrap();
        };
        let dangling =
            |root: &Path| std::os::unix::fs::symlink("missing", root.join("link")).unwrap();
        let environment = |root: &Path| {
            fs::create_dir_all(root.join("venv")).unwrap();
            fs::write(root.join("venv/pyvenv.cfg"), "").unwrap();
        };
        // One entry a level, so the order a listing gives them in is one.
        let tools = |root: &Path| {
            fs::create_dir_all(root.join("pkg/node_modules/.bin")).unwrap();
            fs::write(root.join("pkg/node_modules/.bin/tool"), "").unwrap();
        };
        let package = |root: &Path| {
            fs::create_dir_all(root.join("pkg/node_modules/dep")).unwrap();
            fs::write(root.join("pkg/node_modules/dep/index.js"), "").unwrap();
        };
        // A nested `node_modules` that can be neither cloned nor hard-linked.
        let unlinkable = "directory-clone,fs.hard_link";
        for (entries, fault) in [
            (&plain as &dyn Fn(&Path), "fs.create_dir_all".to_owned()),
            (&plain, "fs.read_dir".to_owned()),
            (&plain, "fs.file_type".to_owned()),
            (&plain, "fs.symlink_metadata".to_owned()),
            (&linked, "fs.read_link".to_owned()),
            (&linked, "fs.canonicalize".to_owned()),
            (&linked, "fs.metadata".to_owned()),
            (&linked, "fs.symlink".to_owned()),
            (&dangling, "fs.symlink".to_owned()),
            (&environment, "fs.symlink".to_owned()),
            // The root, `pkg` and `node_modules` are listed first, and the
            // hard links tried list `node_modules` and its `.bin`.
            (&tools, format!("{unlinkable},fs.read_dir@3")),
            (&tools, format!("{unlinkable},fs.create_dir_all@3")),
            (&tools, format!("{unlinkable},fs.create_dir_all@4")),
            (&tools, format!("{unlinkable},fs.read_dir@6")),
            (&package, format!("{unlinkable},fs.symlink")),
        ] {
            assert!(copied(entries, &fault).is_err(), "{fault}");
        }
        assert!(copied(&tools, unlinkable).is_ok());
        assert!(copied(&package, unlinkable).is_ok());
    }

    /// Making a project's container refuses each step that fails: the store,
    /// the directory made, its marker, and the files written in it. Copying
    /// a file refuses one it cannot read the size of, and one it cannot copy,
    /// small or large.
    #[test]
    fn making_a_container_and_copying_a_file_refuse_each_step_that_fails() {
        for fault in [
            "fs.create_dir_all",
            "fs.create_dir",
            "fs.write@2",
            "fs.write_all",
        ] {
            let root = std::env::temp_dir().join(format!("supercov-container-{}", unique()));
            fs::create_dir_all(&root).unwrap();
            let made = crate::fault::during(fault, || ensure_container(&root));
            assert!(made.is_err(), "{fault}: {made:?}");
            fs::remove_dir_all(root).unwrap();
        }
        let root = std::env::temp_dir().join(format!("supercov-copy-file-{}", unique()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("small"), "x").unwrap();
        fs::write(root.join("large"), vec![0u8; 2 * 1024 * 1024]).unwrap();
        for fault in ["fs.symlink_metadata", "fs.copy"] {
            let copied =
                crate::fault::during(fault, || copy_file(&root.join("small"), &root.join("copy")));
            assert!(copied.is_err(), "{fault}");
        }
        // Into a directory that is not there, a large file is refused too.
        assert!(copy_file(&root.join("large"), &root.join("missing/large")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    /// Of many files copied on several cores, the first that cannot be is
    /// the one named, whichever failed first.
    #[test]
    fn of_many_files_the_first_that_cannot_be_copied_is_named() {
        let root = project();
        let missing = root.join("missing");
        let files = (0..64)
            .map(|number| {
                let to = if number < 40 { &root } else { &missing };
                (root.join("package.json"), to.join(format!("{number}")))
            })
            .collect::<Vec<_>>();
        let error = SystemWorkspaceOperations.copy_files(&files).unwrap_err();
        assert!(
            matches!(&error, WorkspaceError::Io { path, .. } if path.ends_with("missing/40")),
            "{error}"
        );
        assert!((0..40).all(|number| root.join(number.to_string()).is_file()));
        fs::remove_dir_all(root).unwrap();
    }

    /// What is left to the caller is not in the copy: a file is given back
    /// with what it is like in the project, a directory is left out whole,
    /// and one that is not there, or goes while the project is read, is
    /// not. A link is no file: it is made as any other.
    #[test]
    fn what_is_left_to_the_caller_is_given_back_and_not_copied() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        fs::create_dir_all(root.join("src/deep/er")).unwrap();
        fs::write(root.join("src/deep/er/one.js"), "one").unwrap();
        fs::write(root.join("src/deep/er/two.js"), "two").unwrap();
        fs::create_dir_all(root.join("src/dir.js")).unwrap();
        fs::write(root.join("src/dir.js/inside"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("index.js", root.join("src/link.js")).unwrap();
        let left = [
            "src/index.js",
            "src/deep/er/one.js",
            "src/dir.js",
            "src/absent.js",
            "src/link.js",
        ]
        .map(str::to_owned)
        .into();
        let copy = timed(&root, &lock, &left).unwrap();
        assert_eq!(
            copy.left_out.keys().collect::<Vec<_>>(),
            ["src/deep/er/one.js", "src/index.js"]
        );
        assert_eq!(
            copy.left_out["src/index.js"].modified().unwrap(),
            fs::metadata(root.join("src/index.js"))
                .unwrap()
                .modified()
                .unwrap()
        );
        let there = |path: &str| fs::symlink_metadata(copy.workspace.join(path)).is_ok();
        assert!(there("src/deep/er/two.js") && there("package.json"));
        assert!(!there("src/index.js") && !there("src/deep/er/one.js") && !there("src/dir.js"));
        assert_eq!(there("src/link.js"), cfg!(unix));
        // The first file looked at is one left out, the fourth one copied.
        for (gone, left_out, copied) in [(1, 1, true), (4, 2, false)] {
            let fault = format!("fs.symlink_metadata:2@{gone}");
            let again = crate::fault::during(&fault, || {
                let mut operations = TimedOperations { newest: UNIX_EPOCH };
                let destination = root.with_extension(format!("copy-{gone}"));
                let canonical = canonicalize_simplified(&root).unwrap();
                let mut roots = whole(&root, &canonical, &destination);
                roots.left = &left;
                let (left_out, _) = copy_project(roots, None, &mut operations).unwrap();
                let copied = destination.join("package.json").is_file();
                fs::remove_dir_all(destination).unwrap();
                (left_out.len(), copied)
            });
            assert_eq!(again, (left_out, copied), "{fault}");
        }
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// The copy has no file where the project keeps what a build made, nor
    /// where a package keeps its dependencies or Supercov its own.
    #[test]
    fn what_a_copy_has_no_file_of_is_told_by_its_path() {
        for (local, left_out) in [
            ("dist/index.js", true),
            ("node_modules/left-pad/index.js", true),
            ("packages/app/node_modules/left-pad/index.js", true),
            ("packages/app/.supercov/index.js", true),
            ("packages/app/dist/index.js", false),
            ("src/index.js", false),
        ] {
            assert_eq!(is_left_out(Path::new(local)), left_out, "{local}");
        }
    }

    /// A dependency that is a file of the project's own links to its copy,
    /// though that is made later: beside the links, or by the caller.
    #[cfg(unix)]
    #[test]
    fn a_dependency_that_is_a_file_of_the_project_links_to_its_copy() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        for (name, target) in [
            ("copied.js", "../package.json"),
            ("placed.js", "../src/index.js"),
            ("neither.js", "../src/tool.sock"),
        ] {
            std::os::unix::fs::symlink(target, root.join("node_modules").join(name)).unwrap();
        }
        fifo(&root.join("src/tool.sock"));
        let left = ["src/index.js".to_owned()].into();
        let copy = timed(&root, &lock, &left).unwrap();
        let link = |name: &str| fs::read_link(copy.workspace.join("node_modules").join(name));
        assert_eq!(link("copied.js").unwrap(), Path::new("../package.json"));
        assert_eq!(link("placed.js").unwrap(), Path::new("../src/index.js"));
        // What is not in the copy stays the project's.
        assert_eq!(
            link("neither.js").unwrap(),
            canonicalize_simplified(&root)
                .unwrap()
                .join("node_modules/neither.js")
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Dependencies linked from the run's start are moved into the copy
    /// whole, without what a run that was killed left there. Links that
    /// cannot be made or moved stop the copy, and none are left beside it.
    #[test]
    fn dependencies_linked_ahead_are_the_copy_s() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let copy = timed(&root, &lock, &NOTHING).unwrap();
        assert!(!copy.workspace.join("node_modules").exists());
        fs::create_dir_all(root.join("node_modules/left-pad")).unwrap();
        let beside = beside_copy(&root, &lock).unwrap()("dependencies");
        fs::create_dir_all(beside.join("left/by/a/killed/run")).unwrap();
        let copy = timed(&root, &lock, &NOTHING).unwrap();
        let linked = fs::read_dir(copy.workspace.join("node_modules")).unwrap();
        let linked = linked
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(linked, ["left-pad"]);
        let unmoved = crate::fault::during("fs.rename#workspace.dependencies.place", || {
            timed(&root, &lock, &NOTHING).map(drop)
        });
        assert!(
            matches!(&unmoved, Err(WorkspaceError::Io { path, .. }) if path.ends_with("node_modules")),
            "{unmoved:?}"
        );
        fs::remove_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules"), "").unwrap();
        let unlinked = timed(&root, &lock, &NOTHING).map(drop);
        assert!(
            matches!(&unlinked, Err(WorkspaceError::UnsafePath(path)) if path.ends_with("node_modules")),
            "{unlinked:?}"
        );
        assert_eq!(transaction_debris(&root), Vec::<String>::new());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Preparing a copy refuses each step that fails: the container, the old
    /// copy cleared, the root resolved, recovery, linking dependencies, a
    /// reused path that leaves the project, and a reused artifact that cannot
    /// replace the stale one or be read.
    #[cfg(unix)]
    #[test]
    fn preparing_a_copy_refuses_each_step_that_fails() {
        let attempt = |setup: &dyn Fn(&Path), fault: &str, reuse: &[PathBuf], isolated: bool| {
            let root = project();
            setup(&root);
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let prepared = crate::fault::during(fault, || {
                if isolated {
                    prepare_isolated_workspace(&root, "run", &lock)
                } else {
                    prepare_cached_workspace(&root, &lock, reuse)
                }
            });
            lock.release().unwrap();
            let _ = crate::lifecycle::sweep_trash(&root);
            fs::remove_dir_all(root).unwrap();
            prepared
        };
        let nothing = |_: &Path| {};
        // A copy prepared once, so the next finds the container and a copy.
        let prepared_once = |root: &Path| {
            fs::create_dir_all(root.join("packages/app/dist")).unwrap();
            fs::write(root.join("packages/app/dist/stale.js"), "stale").unwrap();
            // A path the copy leaves out is still in a nested node_modules,
            // which is cloned whole: a reused one there replaces that copy.
            fs::create_dir_all(root.join("packages/app/node_modules/.cache")).unwrap();
            fs::write(root.join("packages/app/node_modules/.cache/a"), "a").unwrap();
            fs::write(root.join("packages/app/node_modules/pkg.txt"), "p").unwrap();
            let mut lock = ProjectLock::acquire(root, "once", "now").unwrap();
            prepare_cached_workspace(root, &lock, &[]).unwrap();
            prepare_isolated_workspace(root, "run", &lock).unwrap();
            lock.release().unwrap();
        };
        let dependencies_a_file = |root: &Path| fs::write(root.join("node_modules"), "").unwrap();
        let build = [PathBuf::from("packages/app/dist")];
        let cache = [PathBuf::from("packages/app/node_modules/.cache")];
        let cached = [PathBuf::from("packages/app/node_modules/pkg.txt")];
        for (setup, fault, reuse, isolated) in [
            (
                &nothing as &dyn Fn(&Path),
                "fs.create_dir_all",
                &[][..],
                false,
            ),
            (&prepared_once, "fs.read_dir", &[][..], false),
            (&prepared_once, "fs.canonicalize", &[][..], false),
            (&dependencies_a_file, "", &[][..], false),
            (
                &prepared_once,
                "",
                &[PathBuf::from("../outside")][..],
                false,
            ),
            (&prepared_once, "fs.remove_dir_all", &cache[..], false),
            (&prepared_once, "fs.remove_file", &cached[..], false),
            // The reused artifact looked at, the directory it goes to made,
            // and it moved out of the last copy.
            (
                &prepared_once,
                "fs.symlink_metadata#workspace.prepare-cached-workspace-with-operations.symlink-metadata",
                &build[..],
                false,
            ),
            (
                &prepared_once,
                "fs.create_dir_all#workspace.prepare-cached-workspace-with-operations.create-dir-all",
                &build[..],
                false,
            ),
            (&prepared_once, "fs.rename", &build[..], false),
            (&nothing, "fs.create_dir_all", &[][..], true),
            (&prepared_once, "fs.rename", &[][..], true),
            (&prepared_once, "fs.canonicalize", &[][..], true),
        ] {
            let prepared = attempt(setup, fault, reuse, isolated);
            assert!(
                prepared.is_err(),
                "{fault} {reuse:?} isolated {isolated}: {prepared:?}"
            );
        }
    }

    /// Recovering the cached copy refuses each step that fails: an entry's
    /// type read, the newest previous copy put back, a leftover removed.
    #[test]
    fn recovering_the_cached_copy_refuses_each_step_that_fails() {
        for (fault, keep_copy) in [
            ("fs.file_type", true),
            ("fs.rename", false),
            ("fs.rename", true),
        ] {
            let root = project();
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
            let previous = transaction_path(&root, &workspace, "previous");
            fs::create_dir_all(&previous).unwrap();
            if !keep_copy {
                fs::remove_dir_all(&workspace).unwrap();
            }
            let recovered = crate::fault::during(fault, || recover_cached_workspace(&root, &lock));
            assert!(recovered.is_err(), "{fault} {keep_copy}: {recovered:?}");
            lock.release().unwrap();
            crate::lifecycle::sweep_trash(&root).unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// The fault switch the tests here use: a fault named by the place
    /// that calls its site never fails a call that names no place, and one
    /// naming an errno fails its place's call with that errno.
    #[test]
    fn a_fault_by_place_or_errno_fails_as_it_names() {
        let unplaced = crate::fault::during("named#1", || {
            crate::fault::io("named", io::ErrorKind::Other, || Ok(()))
        });
        assert!(unplaced.is_ok());
        let errno = crate::fault::during("errno:2", || {
            crate::fault::io_at(
                "errno",
                io::ErrorKind::Other,
                (std::panic::Location::caller(), "test"),
                || Ok(()),
            )
        });
        assert_eq!(errno.unwrap_err().raw_os_error(), Some(2));
        // A fault for another process's role is none of this one's.
        let elsewhere = crate::fault::during("__no-such-command/named", || {
            crate::fault::io("named", io::ErrorKind::Other, || Ok(()))
        });
        assert!(elsewhere.is_ok());
        let unset = crate::fault::during("env:SUPERCOV_NO_SUCH_VARIABLE/named", || {
            crate::fault::io("named", io::ErrorKind::Other, || Ok(()))
        });
        assert!(unset.is_ok());
        let set = crate::fault::during("env:PATH/named", || {
            crate::fault::io("named", io::ErrorKind::Other, || Ok(()))
        });
        assert!(set.is_err());
        // Two entries for one site fail each of their calls.
        let failed = crate::fault::during("named@1,named@3", || {
            (0..4)
                .map(|_| crate::fault::io("named", io::ErrorKind::Other, || Ok(())).is_err())
                .collect::<Vec<_>>()
        });
        assert_eq!(failed, [true, false, true, false]);
    }

    fn writeback_fixture(name: &str) -> (PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("supercov-writeback-{}-{name}", std::process::id()));
        if base.exists() {
            fs::remove_dir_all(&base).unwrap();
        }
        let root = base.join("project");
        let workspace = base.join("workspace");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::create_dir_all(workspace.join(".supercov")).unwrap();
        fs::write(root.join("src/app.ts"), "original\n").unwrap();
        fs::write(workspace.join("src/app.ts"), "instrumented\n").unwrap();
        fs::write(workspace.join(".supercov/state.json"), "{}").unwrap();
        (root, workspace)
    }

    fn git(directory: &Path, arguments: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(arguments)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// The fixture's project with one commit, on `branch`.
    fn committed(root: &Path, branch: &str) {
        git(
            root,
            &["init", "--quiet", &format!("--initial-branch={branch}")],
        );
        git(root, &["config", "user.email", "test@example.com"]);
        git(root, &["config", "user.name", "Test"]);
        git(root, &["add", "src/app.ts"]);
        git(root, &["commit", "--quiet", "-m", "first"]);
    }

    /// The repository a run makes for its copy, put in the fixture's.
    fn mirrored(root: &Path, workspace: &Path) -> Result<(), String> {
        let beside = workspace.with_file_name("repository");
        let placed = WorkspaceRepository::start(root, beside.clone()).place(workspace);
        assert!(!beside.exists(), "nothing is left beside the copy");
        placed
    }

    #[test]
    fn the_workspace_has_a_repository_of_its_own_that_reads_like_the_project() {
        let (root, workspace) = writeback_fixture("git-mirror");
        committed(&root, "release/v2");
        git(
            &root,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/app.git",
            ],
        );
        let head = git(&root, &["rev-parse", "HEAD"]);

        mirrored(&root, &workspace).unwrap();
        assert_eq!(git(&workspace, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            git(&workspace, &["symbolic-ref", "HEAD"]),
            "refs/heads/release/v2"
        );
        assert_eq!(
            git(&workspace, &["config", "--get", "remote.origin.url"]),
            "https://github.com/example/app.git"
        );
        // The workspace copy is instrumented and .supercov is Supercov's.
        hide_rewritten_files(&workspace, &["src/app.ts".to_owned()]);
        assert_eq!(git(&workspace, &["status", "--porcelain"]), "");

        // A commit a test makes stays in the workspace's own repository.
        fs::write(workspace.join("new.txt"), "new\n").unwrap();
        git(&workspace, &["add", "new.txt"]);
        git(
            &workspace,
            &[
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=T",
                "commit",
                "--quiet",
                "-m",
                "second",
            ],
        );
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&root, &["status", "--porcelain"]), "");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_install_the_command_made_does_not_flow_back_without_its_dependencies() {
        let (root, workspace) = writeback_fixture("tool-install");
        fs::write(workspace.join("package.json"), "{}").unwrap();
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::create_dir_all(workspace.join("node_modules")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        let baseline = workspace_output_baseline(&workspace).unwrap();
        // tap installs the plugins its config names into .tap/plugins.
        fs::create_dir_all(workspace.join(".tap/plugins/node_modules/@tapjs/clock")).unwrap();
        fs::write(workspace.join(".tap/plugins/package.json"), "{}").unwrap();
        fs::write(workspace.join(".tap/plugins/package-lock.json"), "{}").unwrap();
        fs::create_dir_all(workspace.join(".tap/test-results")).unwrap();
        fs::write(workspace.join(".tap/test-results/basic.tap"), "ok").unwrap();
        // The project's own manifest still flows back beside its own install.
        fs::write(workspace.join("package.json"), "{\"version\":\"2\"}").unwrap();
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert!(!root.join(".tap/plugins/package.json").exists());
        assert!(!root.join(".tap/plugins/package-lock.json").exists());
        assert!(root.join(".tap/test-results/basic.tap").is_file());
        assert_eq!(
            fs::read_to_string(root.join("package.json")).unwrap(),
            "{\"version\":\"2\"}"
        );
        assert_eq!(sync.synced, 2);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_file_that_flows_back_names_the_project_and_not_the_copy() {
        // Vitest's coverage report, written by a command that ran in the copy:
        // `coverage-final.json` keyed every file by the copy's path, where the
        // same command without Supercov keys it by the project's.
        let (root, workspace) = writeback_fixture("names");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        let (copy, project) = (workspace.display().to_string(), root.display().to_string());
        fs::create_dir_all(workspace.join("coverage")).unwrap();
        fs::write(
            workspace.join("coverage/coverage-final.json"),
            format!("{{\"{copy}/src/fee.js\": {{\"path\": \"{copy}/src/fee.js\"}}}}"),
        )
        .unwrap();
        fs::write(
            workspace.join("coverage/cobertura.xml"),
            format!("<sources><source>{copy}</source></sources>"),
        )
        .unwrap();
        // A neighbour whose name only begins with the copy's is not the copy.
        fs::write(
            workspace.join("coverage/neighbour.txt"),
            format!("{copy}-old/file and {copy}"),
        )
        .unwrap();
        // Bytes that are not text are copied as they are.
        let mut binary = copy.clone().into_bytes();
        binary.push(0);
        fs::write(workspace.join("coverage/cache.bin"), &binary).unwrap();
        fs::write(workspace.join("coverage/plain.txt"), "nothing to name").unwrap();
        // The copy's mode is kept where it can be read, and the file written
        // where it cannot.
        let sync = crate::fault::during("writeback-mode=1", || {
            sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new())
        })
        .unwrap();
        assert_eq!(sync.synced, 5);
        assert_eq!(
            fs::read_to_string(root.join("coverage/coverage-final.json")).unwrap(),
            format!("{{\"{project}/src/fee.js\": {{\"path\": \"{project}/src/fee.js\"}}}}")
        );
        assert_eq!(
            fs::read_to_string(root.join("coverage/cobertura.xml")).unwrap(),
            format!("<sources><source>{project}</source></sources>")
        );
        assert_eq!(
            fs::read_to_string(root.join("coverage/neighbour.txt")).unwrap(),
            format!("{copy}-old/file and {project}")
        );
        assert_eq!(fs::read(root.join("coverage/cache.bin")).unwrap(), binary);
        assert_eq!(
            fs::read_to_string(root.join("coverage/plain.txt")).unwrap(),
            "nothing to name"
        );
        // The copy keeps what the command wrote.
        assert!(
            fs::read_to_string(workspace.join("coverage/cobertura.xml"))
                .unwrap()
                .contains(&copy)
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// A copy with no file in it returns nothing.
    #[test]
    fn an_empty_copy_returns_nothing() {
        let (root, workspace) = writeback_fixture("empty-copy");
        fs::remove_dir_all(&workspace).unwrap();
        fs::create_dir(&workspace).unwrap();
        let baseline = workspace_output_baseline(&workspace).unwrap();
        let sync = sync_outputs_of(
            CommandOutputs::Go,
            &root,
            &workspace,
            &baseline,
            &BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(sync, CommandOutputSync::default());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_a_go_jvm_or_rust_command_writes_flows_back_and_what_it_builds_stays() {
        // Only JavaScript's command had its files returned. `go test
        // -coverprofile=cover.out` left no `cover.out` in the project, `mvn
        // test` no `target/surefire-reports`, and a snapshot a Rust test
        // accepted stayed in the copy.
        let write = |workspace: &Path, file: &str, contents: &[u8]| {
            let path = workspace.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        };
        let flows = |kind: CommandOutputs, name: &str, files: &[(&str, &[u8])]| {
            let (root, workspace) = writeback_fixture(name);
            // The build files are the copy's before the command runs.
            write(&workspace, "pom.xml", b"<project/>");
            write(&workspace, "app/build.gradle.kts", b"plugins {}");
            write(&workspace, "core/spring-core.gradle", b"plugins {}");
            write(&workspace, "client/src/main/java/D.java", b"class D {}");
            let baseline = workspace_output_baseline(&workspace).unwrap();
            for (file, contents) in files {
                write(&workspace, file, contents);
            }
            let sync =
                sync_outputs_of(kind, &root, &workspace, &baseline, &BTreeSet::new()).unwrap();
            let synced = files
                .iter()
                .filter(|(file, _)| root.join(file).is_file())
                .map(|(file, _)| (*file).to_owned())
                .collect::<Vec<_>>();
            assert_eq!(sync.synced, synced.len(), "{sync:?}");
            fs::remove_dir_all(root.parent().unwrap()).unwrap();
            synced
        };
        let mut binary = b"\x7fELF\0\0example.com/shop/_supercov_runtime\0".to_vec();
        binary.extend([0u8; 16]);
        assert_eq!(
            flows(
                CommandOutputs::Go,
                "go",
                &[
                    ("cover.out", b"mode: set\n"),
                    ("testdata/golden.png", b"\x89PNG\0\0"),
                    ("shop.test", &binary),
                ]
            ),
            ["cover.out", "testdata/golden.png"]
        );
        assert_eq!(
            flows(
                CommandOutputs::Jvm,
                "jvm",
                &[
                    (
                        "target/surefire-reports/TEST-shop.CryptoTest.xml",
                        b"<testsuite/>"
                    ),
                    ("target/site/jacoco/index.html", b"<html/>"),
                    ("app/build/test-results/test/TEST-a.xml", b"<testsuite/>"),
                    ("app/build/reports/tests/test/index.html", b"<html/>"),
                    ("src/test/resources/approved/output.txt", b"approved"),
                    // What the build compiled, and its own state.
                    ("target/classes/shop/Crypto.class", b"\xca\xfe\xba\xbe"),
                    (
                        "target/maven-status/compile/createdFiles.lst",
                        b"shop/Crypto.class"
                    ),
                    ("app/build/classes/kotlin/main/A.class", b"\xca\xfe\xba\xbe"),
                    ("app/build/tmp/compileKotlin/cache.txt", b"state"),
                    ("core/build/tmp/compileJava/previous.bin", b"state"),
                    ("client/build/tmp/compileJava/previous.bin", b"state"),
                    (".gradle/8.10/fileHashes/fileHashes.lock", b"lock"),
                    ("buildSrc/.gradle/8.10/fileHashes/fileHashes.lock", b"lock"),
                    ("pom.xml", b"<project><!-- changed --></project>"),
                    // A package named `build` is not a build's output.
                    ("src/build/notes.txt", b"kept"),
                ]
            ),
            [
                "target/surefire-reports/TEST-shop.CryptoTest.xml",
                "target/site/jacoco/index.html",
                "app/build/test-results/test/TEST-a.xml",
                "app/build/reports/tests/test/index.html",
                "src/test/resources/approved/output.txt",
                "src/build/notes.txt",
            ]
        );
        assert_eq!(
            flows(
                CommandOutputs::Rust,
                "rust",
                &[
                    ("src/snapshots/sealed.snap", b"SNAP"),
                    ("report.json", b"{}"),
                    ("Cargo.lock", b"# lock"),
                    ("src/generated.rs", b"pub fn made() {}"),
                ]
            ),
            ["src/snapshots/sealed.snap", "report.json"]
        );
    }

    /// What a PHP command wrote flows back, but for what is of the copy: a
    /// package of its sources, and what names it where the project's name
    /// cannot stand instead.
    #[test]
    fn what_a_php_command_writes_flows_back_and_what_is_of_the_copy_stays() {
        let (root, workspace) = writeback_fixture("php");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        let copy = workspace.display().to_string();
        let json = |path: &str| path.replace('\\', "\\\\").replace('/', "\\/");
        let written = [
            (
                "app.phar",
                "<?php \\PHPUnit_Supercov::$h[1]=1;".to_owned(),
                false,
            ),
            (
                "cache/container.php",
                format!("<?php return '{copy}/src';"),
                false,
            ),
            ("cache/state.php", "<?php return 1;".to_owned(), true),
            (
                "cache/data.ser",
                format!("a:1:{{i:0;s:{}:\"{copy}\";}}", copy.len()),
                false,
            ),
            ("cache/plain.ser", "a:1:{i:0;s:1:\"a\";}".to_owned(), true),
            (
                "junit.xml",
                format!("<file name=\"{copy}/tests/A.php\"/>"),
                true,
            ),
            ("log.txt", format!("args: {copy} s:x s:3 s:4;"), true),
            ("result.json", format!("[\"{}\"]", json(&copy)), true),
            ("lib/autoload.php", "<?php".to_owned(), true),
            // Composer's packages are installed for the copy.
            ("vendor/autoload.php", "<?php".to_owned(), false),
            (
                "vendor/composer/autoload_real.php",
                "<?php".to_owned(),
                false,
            ),
            ("vendor/a/A.php", "<?php".to_owned(), false),
        ];
        for (file, text, _) in &written {
            let path = workspace.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let sync = sync_outputs_of(
            CommandOutputs::Php,
            &root,
            &workspace,
            &baseline,
            &BTreeSet::new(),
        )
        .unwrap();
        for (file, _, flows) in &written {
            assert_eq!(root.join(file).is_file(), *flows, "{file}");
        }
        assert_eq!(
            sync.skipped_instrumented,
            ["app.phar", "cache/container.php", "cache/data.ser"].map(PathBuf::from)
        );
        let text = |file: &str| fs::read_to_string(root.join(file)).unwrap();
        let project = root.display().to_string();
        assert_eq!(
            text("junit.xml"),
            format!("<file name=\"{project}/tests/A.php\"/>")
        );
        assert_eq!(text("log.txt"), format!("args: {project} s:x s:3 s:4;"));
        assert_eq!(text("result.json"), format!("[\"{}\"]", json(&project)));
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// What git has in a folder named as build output is source, and so is what
    /// is new beside it and not ignored. The rest of such a folder is output,
    /// as is all of one that git has nothing of.
    #[test]
    fn a_copy_has_what_git_has_of_its_output_folders() {
        let files = [
            ("build/make.js", true),
            ("build/new.js", true),
            ("build/made.js", false),
            ("build/deep/er/kept.js", true),
            ("build/gone.js", false),
            ("coverage", true),
            ("dist/own.js", false),
            ("target/debug/app", false),
        ];
        for fault in ["", "git@1", "no repository"] {
            let root = project();
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/app.ts"), "export {};").unwrap();
            for (file, _) in files {
                let path = root.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "written").unwrap();
            }
            create_link(Path::new("make.js"), &root.join("build/link.js"), false).unwrap();
            fs::write(root.join(".gitignore"), "/build/made.js\n/target\n").unwrap();
            if fault != "no repository" {
                committed(&root, "main");
                git(&root, &["add", "coverage", "build/make.js", "build/deep"]);
                git(&root, &["add", "build/gone.js", "build/link.js"]);
                git(&root, &["commit", "--quiet", "-m", "tools"]);
            }
            fs::remove_file(root.join("build/gone.js")).unwrap();
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let copy = crate::fault::during(fault.trim_start_matches("no repository"), || {
                prepare_cached_workspace(&root, &lock, &[]).unwrap()
            });
            for (file, is_source) in files {
                let is_there = is_source && fault.is_empty();
                assert_eq!(copy.join(file).is_file(), is_there, "{fault} {file}");
            }
            assert_eq!(copy.join("build/link.js").is_file(), fault.is_empty());
            lock.release().unwrap();
            fs::remove_dir_all(root).unwrap();
        }
        // One that cannot be made is refused, as any other of the copy's.
        let root = project();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.ts"), "export {};").unwrap();
        fs::create_dir(root.join("build")).unwrap();
        fs::write(root.join("build/make.js"), "written").unwrap();
        committed(&root, "main");
        git(&root, &["add", "build"]);
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        crate::fault::during(
            "fs.create_dir_all#workspace.of-an-output.create-dir-all",
            || {
                let refused = prepare_cached_workspace(&root, &lock, &[]).unwrap_err();
                assert!(refused.to_string().contains("build"), "{refused}");
            },
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A language's copy has its installed packages by links, a real
    /// directory of them even where the project has a link to one, and those
    /// directories of another language's output that it asks for. Where a
    /// tree cannot be linked it is copied.
    #[test]
    fn a_copy_has_what_its_language_asks_for() {
        for fault in [
            "",
            "directory-clone,fs.create_dir#workspace.link.create-dir",
        ] {
            let root = project();
            let store = root.with_extension("store");
            for (directory, file) in [
                (&store, "b/B.php"),
                (&root, "vendor/a/A.php"),
                (&root, "nested/vendor/c/C.php"),
                (&root, "build/tool.php"),
                (&root, "dist/made.js"),
                (&root, "nested/.supercov/of/an/earlier.run"),
            ] {
                let path = directory.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "written").unwrap();
            }
            create_link(&store, &root.join("packages"), true).unwrap();
            let linked = ["nested/vendor", "packages", "vendor"].map(str::to_owned);
            let asked = Asked {
                linked: &linked,
                kept: &["build"],
            };
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let copy = crate::fault::during(fault, || {
                prepare_workspace_as_asked(&root, &lock, asked).unwrap()
            });
            assert!(!copy.join("dist").exists());
            assert!(!copy.join("nested/.supercov").exists());
            assert!(copy.join("build/tool.php").is_file());
            for (file, own) in [
                ("vendor/a/A.php", root.join("vendor/a/A.php")),
                ("nested/vendor/c/C.php", root.join("nested/vendor/c/C.php")),
                ("packages/b/B.php", store.join("b/B.php")),
            ] {
                assert_eq!(fs::read_to_string(copy.join(file)).unwrap(), "written");
                // The copy's may be put aside for another, and the project's
                // stays.
                fs::rename(copy.join(file), copy.join("aside")).unwrap();
                fs::write(copy.join(file), "replaced").unwrap();
                assert_eq!(
                    fs::read_to_string(own).unwrap(),
                    "written",
                    "{fault} {file}"
                );
            }
            let packages = fs::symlink_metadata(copy.join("packages")).unwrap();
            assert!(packages.is_dir());
            // The fourth directory made is in `nested/vendor`, where that is
            // copied.
            let unmade = format!("{fault},fs.create_dir_all#workspace.walk.create-dir-all@4");
            let failed = crate::fault::during(unmade.trim_start_matches(','), || {
                prepare_workspace_as_asked(&root, &lock, asked)
            });
            assert!(failed.is_err(), "{fault}");
            lock.release().unwrap();
            fs::remove_dir_all(root).unwrap();
            fs::remove_dir_all(store).unwrap();
        }
    }

    #[test]
    fn dependency_trees_never_flow_back() {
        // Nested node_modules may be materialised clones, and any node_modules
        // can hold a tool's cache: neither is a command output.
        let (root, workspace) = writeback_fixture("dependencies");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join("node_modules/.vite")).unwrap();
        fs::write(workspace.join("node_modules/.vite/deps.json"), "{}").unwrap();
        fs::create_dir_all(workspace.join("packages/app/node_modules/dep")).unwrap();
        fs::write(
            workspace.join("packages/app/node_modules/dep/index.js"),
            "dep",
        )
        .unwrap();
        // Only a directory of that name is a dependency tree.
        fs::create_dir_all(workspace.join("notes")).unwrap();
        fs::write(workspace.join("notes/node_modules"), "a file").unwrap();
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert_eq!(sync.synced, 1);
        assert!(sync.deleted_in_workspace.is_empty());
        assert!(!root.join("node_modules").exists());
        assert!(!root.join("packages").exists());
        assert!(root.join("notes/node_modules").is_file());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn output_built_from_instrumented_sources_never_flows_back() {
        // A build the command runs inside the workspace compiles the
        // instrumented copies, so its output carries probes and an import of a
        // runtime that exists only in the workspace. Writing that into the
        // project would leave the application's own build output instrumented
        // after the run, which isolation promises never happens.
        let (root, workspace) = writeback_fixture("built-output");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join("dist")).unwrap();
        fs::write(
            workspace.join("dist/app.js"),
            "import { coverageHit } from \"./.supercov/node_modules/runtime.mjs\";\ncoverageHit(0);\n",
        )
        .unwrap();
        fs::write(
            workspace.join("dist/app.d.ts"),
            "export declare const a: number;\n",
        )
        .unwrap();

        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();

        // The declarations beside it were inferred from the instrumented
        // copies too, so the whole build stays behind, not a part of it.
        assert_eq!(
            sync.skipped_instrumented,
            vec![PathBuf::from("dist/app.d.ts"), PathBuf::from("dist/app.js")],
            "the instrumented build is reported, not copied"
        );
        assert_eq!(sync.synced, 0);
        assert!(!root.join("dist").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_cargo_built_in_the_copy_stays_there() {
        // A test command that runs `cargo build` in the copy compiles its
        // instrumented crates. Synced back, the project's next build linked
        // them: Supercov's own end-to-end gates did this to its `target/`.
        let (root, workspace) = writeback_fixture("cargo-target");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        for target in ["target", "tests/fixture/target"] {
            fs::create_dir_all(workspace.join(target).join("debug/deps")).unwrap();
            fs::write(
                workspace.join(target).join("debug/deps/libapp.rlib"),
                b"\0rlib",
            )
            .unwrap();
        }
        // Cargo made this one, and tagged it.
        fs::write(
            workspace.join("tests/fixture/target/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
        )
        .unwrap();
        // A test made this one before Cargo built into it: no tag, only what
        // Cargo keeps there. Supercov's own suite does this.
        fs::write(workspace.join("target/.rustc_info.json"), "{}").unwrap();
        fs::write(workspace.join("target/debug/.cargo-lock"), "").unwrap();
        // A directory named `target` that Cargo did not make is the
        // command's own.
        fs::create_dir_all(workspace.join("reports/target")).unwrap();
        fs::write(workspace.join("reports/target/summary.txt"), "ok\n").unwrap();

        let sync = sync_outputs_of(
            CommandOutputs::Rust,
            &root,
            &workspace,
            &baseline,
            &BTreeSet::new(),
        )
        .unwrap();

        assert_eq!(
            sync.skipped_instrumented,
            vec![
                PathBuf::from("target/.rustc_info.json"),
                PathBuf::from("target/debug/.cargo-lock"),
                PathBuf::from("target/debug/deps/libapp.rlib"),
                PathBuf::from("tests/fixture/target/CACHEDIR.TAG"),
                PathBuf::from("tests/fixture/target/debug/deps/libapp.rlib"),
            ]
        );
        assert_eq!(sync.synced, 1);
        assert!(!root.join("target").exists());
        assert_eq!(
            fs::read_to_string(root.join("reports/target/summary.txt")).unwrap(),
            "ok\n"
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_built_file_in_a_directory_the_project_keeps_withholds_only_itself() {
        // `src` is the project's own directory, not a build's: the snapshot a
        // test updated next to a generated bundle still belongs to the project.
        let (root, workspace) = writeback_fixture("built-beside-outputs");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::write(
            workspace.join("src/bundle.js"),
            "import \"../.supercov/node_modules/runtime.mjs\";\n",
        )
        .unwrap();
        fs::write(workspace.join("src/app.snap"), "updated\n").unwrap();

        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();

        assert_eq!(
            sync.skipped_instrumented,
            vec![PathBuf::from("src/bundle.js")]
        );
        assert_eq!(sync.synced, 1);
        assert_eq!(
            fs::read_to_string(root.join("src/app.snap")).unwrap(),
            "updated\n"
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn paths_are_summarized_by_where_they_are() {
        let paths = [
            ".next/BUILD_ID",
            ".next/server/app.js",
            ".next/server/chunks/a.js",
            "tests/e2e/runs/1/report.json",
            "coverage/report.json",
            "playwright-report/index.html",
            "notes.txt",
            "out/a.txt",
        ]
        .map(PathBuf::from);
        assert_eq!(
            summarize_paths(&paths),
            ".next/ 3, coverage/ 1, notes.txt, out/ 1, 2 elsewhere"
        );
        assert_eq!(summarize_paths(&paths[..1]), ".next/ 1");
        assert_eq!(summarize_paths(&[]), "");
        let beside = [
            "../helper/dist/index.js",
            "../../tool.js",
            "../helper/notes.txt",
        ];
        assert_eq!(
            summarize_paths(&beside.map(PathBuf::from)),
            "../helper/ 2, ../../tool.js"
        );
    }

    #[test]
    fn a_report_that_quotes_the_runtime_does_not_make_its_directory_a_build() {
        // A failed Playwright test writes its stack, runtime frames included,
        // next to the screenshot and trace a developer opens to debug it.
        let (root, workspace) = writeback_fixture("report-quotes-runtime");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join("test-results/adds-an-item")).unwrap();
        fs::write(
            workspace.join("test-results/adds-an-item/error-context.md"),
            "at launch (/w/.supercov/node_modules/playwright.mjs:907:44)\n",
        )
        .unwrap();
        fs::write(
            workspace.join("test-results/adds-an-item/trace.zip"),
            "trace",
        )
        .unwrap();

        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();

        assert_eq!(
            sync.skipped_instrumented,
            vec![PathBuf::from("test-results/adds-an-item/error-context.md")]
        );
        assert_eq!(sync.synced, 1);
        assert!(root.join("test-results/adds-an-item/trace.zip").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_build_directory_git_ignores_stays_behind_even_when_the_project_has_one() {
        let (root, workspace) = writeback_fixture("built-ignored");
        let git = |arguments: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(arguments)
                .output()
                .unwrap()
        };
        if !git(&["init", "-q"]).status.success() {
            fs::remove_dir_all(root.parent().unwrap()).unwrap();
            return;
        }
        fs::write(root.join(".gitignore"), ".next\n").unwrap();
        fs::create_dir_all(root.join(".next")).unwrap();
        fs::write(root.join(".next/BUILD_ID"), "mine\n").unwrap();
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join(".next/server")).unwrap();
        fs::write(
            workspace.join(".next/server/chunk.js"),
            // Turbopack inlines the runtime: a chunk holds probe calls and
            // no path to it.
            "__supercovCoverageHitV3(__supercovProbeFileV2, 0);\n",
        )
        .unwrap();
        fs::write(workspace.join(".next/BUILD_ID"), "instrumented\n").unwrap();

        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();

        assert_eq!(sync.synced, 0);
        assert_eq!(sync.skipped_instrumented.len(), 2);
        assert_eq!(
            fs::read_to_string(root.join(".next/BUILD_ID")).unwrap(),
            "mine\n"
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_minified_build_of_the_instrumented_copy_stays_in_the_workspace() {
        let (root, workspace) = writeback_fixture("built-minified");
        let initialized = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["init", "-q"])
            .output()
            .unwrap();
        if !initialized.status.success() {
            fs::remove_dir_all(root.parent().unwrap()).unwrap();
            return;
        }
        fs::write(root.join(".gitignore"), "dist\n").unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::write(root.join("dist/index.html"), "mine\n").unwrap();
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join("dist/assets")).unwrap();
        fs::write(
            workspace.join("dist/assets/index-DzZxFCVp.js"),
            // A minifier renames each probe's local name. The global they
            // are read from is a property name, which it leaves.
            "const e=globalThis.__SUPERCOV_DIRECT_RUNTIME__.coverageHitV2;e(t,0);\n",
        )
        .unwrap();
        fs::write(workspace.join("dist/index.html"), "instrumented\n").unwrap();

        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();

        assert_eq!(sync.synced, 0);
        assert_eq!(sync.skipped_instrumented.len(), 2);
        assert_eq!(
            fs::read_to_string(root.join("dist/index.html")).unwrap(),
            "mine\n"
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_output_baseline_only_skips_project_state_at_the_root() {
        let (root, workspace) = writeback_fixture("output-names");
        let included = [
            "src/app.ts",
            "src/.git/config",
            "src/.supercov/result",
            "src/node_modules",
            "unrelated/autoload.php",
        ];
        for name in included.iter().chain(&[
            ".git/config",
            ".supercov/state.json",
            "client/node_modules/tool/log",
            "deps/autoload.php",
            "deps/composer/autoload_real.php",
        ]) {
            let path = workspace.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name).unwrap();
        }
        let baseline = workspace_output_baseline(&workspace).unwrap();
        assert_eq!(baseline.entries.len(), included.len());
        for name in included {
            let modified = fs::metadata(workspace.join(name))
                .unwrap()
                .modified()
                .unwrap();
            assert_eq!(
                baseline.entries[Path::new(name)],
                (name.len() as u64, modified)
            );
        }
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn output_changes_match_individual_lookups_in_both_directions() {
        // Each path can be missing, unchanged, longer or newer.
        let paths = ["z", "src/a", "src.js", "a"];
        let inventories = (0..256)
            .map(|mut n| {
                let mut entries = BTreeMap::new();
                for path in paths {
                    let state = n % 4;
                    n /= 4;
                    if state > 0 {
                        let time =
                            UNIX_EPOCH + std::time::Duration::from_secs(u64::from(state == 3));
                        entries.insert(PathBuf::from(path), (u64::from(state == 2), time));
                    }
                }
                WorkspaceOutputBaseline {
                    entries,
                    beside: Vec::new(),
                }
            })
            .collect::<Vec<_>>();
        for before in &inventories {
            for after in &inventories {
                let written = after
                    .entries
                    .iter()
                    .filter(|(path, state)| before.entries.get(*path) != Some(*state))
                    .map(|(path, _)| path)
                    .collect::<Vec<_>>();
                let deleted = before
                    .entries
                    .keys()
                    .filter(|path| !after.entries.contains_key(*path))
                    .collect::<Vec<_>>();
                assert_eq!(before.changes(after), (written, deleted));
            }
        }
    }

    #[test]
    fn command_outputs_flow_back_to_the_project() {
        let (root, workspace) = writeback_fixture("outputs");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join("src/__snapshots__")).unwrap();
        fs::write(
            workspace.join("src/__snapshots__/app.snap"),
            "updated snapshot\n",
        )
        .unwrap();
        fs::write(workspace.join(".supercov/state.json"), "{\"changed\":1}").unwrap();
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert_eq!(sync.synced, 1);
        assert_eq!(
            fs::read_to_string(root.join("src/__snapshots__/app.snap")).unwrap(),
            "updated snapshot\n"
        );
        assert!(!root.join(".supercov/state.json").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn instrumented_sources_never_flow_back() {
        let (root, workspace) = writeback_fixture("protected");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        // A formatter run by the command rewrites the instrumented copy; the
        // real source must keep its original bytes.
        fs::write(workspace.join("src/app.ts"), "instrumented, reformatted\n").unwrap();
        let protected = BTreeSet::from([PathBuf::from("src/app.ts")]);
        let sync = sync_command_outputs(&root, &workspace, &baseline, &protected).unwrap();
        assert_eq!(sync.synced, 0);
        assert_eq!(sync.skipped_instrumented, [PathBuf::from("src/app.ts")]);
        assert_eq!(
            fs::read_to_string(root.join("src/app.ts")).unwrap(),
            "original\n"
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn workspace_deletions_are_reported_but_never_propagated() {
        let (root, workspace) = writeback_fixture("deletions");
        fs::write(workspace.join("stale.txt"), "old\n").unwrap();
        fs::write(root.join("stale.txt"), "old\n").unwrap();
        // Gone from the workspace only: the project never had it.
        fs::write(workspace.join("built.txt"), "old\n").unwrap();
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::remove_file(workspace.join("stale.txt")).unwrap();
        fs::remove_file(workspace.join("built.txt")).unwrap();
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert_eq!(sync.deleted_in_workspace, [PathBuf::from("stale.txt")]);
        assert!(root.join("stale.txt").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn typescripts_notes_on_a_build_in_the_copy_stay_there() {
        let (root, workspace) = writeback_fixture("build-notes");
        // What a build of the project's said, which the copy's removes and
        // writes anew, or does not come to write.
        for file in ["tsconfig.tsbuildinfo", "tsconfig.failed.tsbuildinfo"] {
            fs::write(root.join(file), "the project's").unwrap();
            fs::write(workspace.join(file), "the project's").unwrap();
        }
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::remove_file(workspace.join("tsconfig.failed.tsbuildinfo")).unwrap();
        fs::create_dir_all(workspace.join("lib")).unwrap();
        fs::create_dir_all(workspace.join(".supercov/typescript/lib")).unwrap();
        for file in [
            "tsconfig.tsbuildinfo",
            "tsconfig.failed.tsbuildinfo",
            "lib/own.tsbuildinfo",
        ] {
            fs::write(workspace.join(".supercov/typescript").join(file), "").unwrap();
        }
        fs::write(workspace.join("tsconfig.tsbuildinfo"), "of the copy").unwrap();
        fs::write(workspace.join("lib/own.tsbuildinfo"), "of the copy").unwrap();
        fs::write(workspace.join("lib/other.tsbuildinfo"), "another tool's").unwrap();
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert_eq!(sync.synced_paths, [PathBuf::from("lib/other.tsbuildinfo")]);
        assert!(sync.deleted_in_workspace.is_empty());
        assert!(sync.skipped_instrumented.is_empty());
        assert_eq!(
            fs::read_to_string(root.join("tsconfig.tsbuildinfo")).unwrap(),
            "the project's"
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// Names that arrive from outside -- a run id, a path to reuse, a path to
    /// write back -- are refused when they could leave the place they name.
    #[test]
    fn names_that_could_leave_their_directory_are_refused() {
        let (root, workspace) = writeback_fixture("names");
        let unsafe_path = |result: Result<PathBuf, WorkspaceError>| {
            matches!(result, Err(WorkspaceError::UnsafePath(_)))
        };
        for run_id in ["", ".", "..", "a/b", "a\\b", "a\0b", "a\nb"] {
            assert!(
                unsafe_path(isolated_workspace_path(&root, run_id)),
                "{run_id:?}"
            );
        }
        let isolated = isolated_workspace_path(&root, "run_1").unwrap();
        assert!(isolated.starts_with(workspace_container(&root).join("work").join("run_1")));

        fs::write(workspace.join("kept.txt"), "kept\n").unwrap();
        for requested in [
            workspace.join("kept.txt"),
            PathBuf::from("../kept.txt"),
            PathBuf::from("./kept.txt"),
            PathBuf::new(),
            PathBuf::from("missing.txt"),
        ] {
            assert!(
                unsafe_path(checked_reuse_path(&workspace, &requested)),
                "{requested:?}"
            );
        }
        assert_eq!(
            checked_reuse_path(&workspace, Path::new("kept.txt")).unwrap(),
            workspace.join("kept.txt")
        );

        for relative in ["", "../escape.txt", "/etc/passwd", "a/../../b"] {
            assert!(
                matches!(
                    validate_writeback_destination(&root, Path::new(relative)),
                    Err(WorkspaceError::UnsafePath(_))
                ),
                "{relative:?}"
            );
        }
        // A destination that does not exist yet is fine.
        validate_writeback_destination(&root, Path::new("reports/new/result.txt")).unwrap();
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn writeback_refuses_a_symlinked_destination() {
        let (root, workspace) = writeback_fixture("symlink");
        let outside = root.parent().unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("reports")).unwrap();
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::create_dir_all(workspace.join("reports")).unwrap();
        fs::write(workspace.join("reports/result.txt"), "output\n").unwrap();
        let error =
            sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap_err();
        assert!(matches!(error, WorkspaceError::UnsafePath(_)));
        assert!(!outside.join("result.txt").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    struct OrdinaryCopyOperations;

    impl WorkspaceOperations for OrdinaryCopyOperations {
        fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError> {
            for_each_file(files, |source, destination| {
                fs::copy(source, destination).map_err(|error| io_error(destination, error))
            })
            .map(drop)
        }

        fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError> {
            fs::rename(source, destination).map_err(|error| io_error(destination, error))
        }
    }

    struct FaultOperations {
        copy_count: usize,
        fail_copy_at: Option<usize>,
        rename_count: usize,
        fail_rename_at: Option<usize>,
    }

    impl WorkspaceOperations for FaultOperations {
        fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError> {
            files.iter().try_for_each(|(source, destination)| {
                self.copy_count += 1;
                if self.fail_copy_at == Some(self.copy_count) {
                    return Err(io_error(
                        destination,
                        io::Error::new(io::ErrorKind::StorageFull, "injected disk full"),
                    ));
                }
                copy_file(source, destination).map(drop)
            })
        }

        fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError> {
            self.rename_count += 1;
            if self.fail_rename_at == Some(self.rename_count) {
                return Err(io_error(
                    destination,
                    io::Error::other("injected publication rename failure"),
                ));
            }
            SystemWorkspaceOperations.rename(source, destination)
        }
    }

    static NOTHING: BTreeSet<String> = BTreeSet::new();

    /// A copy of the whole project at `source`, which is `canonical_source`,
    /// at `destination`.
    fn whole<'a>(
        source: &'a Path,
        canonical_source: &'a Path,
        destination: &'a Path,
    ) -> CopyRoots<'a> {
        CopyRoots {
            source,
            destination,
            final_destination: destination,
            canonical_source,
            left: &NOTHING,
            asked: Asked::default(),
        }
    }

    fn transaction_debris(root: &Path) -> Vec<String> {
        let workspace = copy_path(root, 1).unwrap();
        let prefix = format!(".{}.", project_name(root).unwrap().to_string_lossy());
        fs::read_dir(workspace.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&prefix))
            .collect()
    }

    fn project() -> PathBuf {
        let root = std::env::temp_dir().join(format!("supercov-workspace-rust-{}", unique()));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/index.js"), "one").unwrap();
        fs::write(root.join("package.json"), "{}").unwrap();
        root
    }

    /// The copy a JavaScript run makes, its dependencies linked ahead of it.
    fn timed(
        root: &Path,
        lock: &ProjectLock,
        left: &BTreeSet<String>,
    ) -> Result<TimedCopy, WorkspaceError> {
        let at = beside_copy(root, lock).unwrap()("dependencies");
        let canonical = canonicalize_simplified(root).unwrap();
        let last = cached_workspace_path(root, lock);
        let dependencies = Dependencies::start(&canonical, &[], at.clone(), last);
        let copy = prepare_timed_workspace(root, lock, left, dependencies);
        assert!(!at.exists(), "nothing is left beside the copy");
        copy
    }

    #[test]
    #[cfg(unix)]
    fn root_node_modules_symlink_is_followed() {
        // pnpm layouts often make the project's node_modules a symlink into an
        // external store. Refusing it forced a 3.7 GB manual materialisation;
        // entries are linked to absolute targets regardless, so following the
        // root link is isolation-neutral.
        let root = project();
        let store = std::env::temp_dir().join(format!("supercov-store-{}", unique()));
        fs::create_dir_all(store.join("left-pad")).unwrap();
        fs::write(store.join("left-pad/package.json"), "{}").unwrap();
        std::os::unix::fs::symlink(&store, root.join("node_modules")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        assert!(
            fs::symlink_metadata(workspace.join("node_modules/left-pad"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(store).unwrap();
    }

    #[test]
    fn a_package_copy_sits_where_the_package_is_in_its_repository() {
        // skyhook-io/radar's Playwright config in web/ starts its server with
        // `go run ../cmd/testserver`, which a copy of web/ alone did not have.
        let repository = project();
        fs::create_dir_all(repository.join(".git")).unwrap();
        fs::create_dir_all(repository.join("cmd/testserver")).unwrap();
        fs::write(repository.join("cmd/testserver/main.go"), "package main\n").unwrap();
        fs::write(repository.join("tsconfig.base.json"), "{}").unwrap();
        fs::write(repository.join("package-lock.json"), "{}").unwrap();
        let root = repository.join("packages/web");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/app.js"), "export {};\n").unwrap();
        fs::create_dir_all(repository.join("packages/ui")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let name = repository.file_name().unwrap();
        assert!(workspace.ends_with(Path::new(name).join("packages/web")));
        assert!(workspace.join("src/app.js").is_file());
        assert_eq!(
            fs::read_to_string(workspace.join("../../cmd/testserver/main.go")).unwrap(),
            "package main\n"
        );
        assert!(workspace.join("../../tsconfig.base.json").is_file());
        assert!(workspace.join("../ui").is_dir());
        // The repository's .git is never shared with a test, and its
        // lockfile is not there to be found twice.
        assert!(fs::symlink_metadata(workspace.join("../../.git")).is_err());
        assert!(fs::symlink_metadata(workspace.join("../../package-lock.json")).is_err());
        lock.release().unwrap();
        fs::remove_dir_all(repository).unwrap();
    }

    /// What the copy leaves out or links instead of copying: a directory
    /// that is a Supercov workspace of its own, a virtual environment, an
    /// absolute link to a file of the project (made relative to the copy),
    /// and a FIFO, which holds no source. A directory that only has what the
    /// first two are named by is copied.
    #[test]
    #[cfg(unix)]
    fn the_copy_skips_workspaces_links_environments_and_relocates_absolute_links() {
        let root = project();
        let owned = root.join("old-copy");
        fs::create_dir_all(&owned).unwrap();
        fs::write(owned.join(WORKSPACE_MARKER), WORKSPACE_MARKER_CONTENTS).unwrap();
        fs::write(owned.join("stale.js"), "x").unwrap();
        fs::create_dir_all(root.join(".venv/bin")).unwrap();
        fs::write(root.join(".venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        fs::create_dir_all(root.join("src/alike/pyvenv.cfg")).unwrap();
        fs::write(root.join("src/alike").join(WORKSPACE_MARKER), "another's").unwrap();
        fs::write(root.join("src/real.js"), "export {};\n").unwrap();
        std::os::unix::fs::symlink(root.join("src/real.js"), root.join("src/alias.js")).unwrap();
        let fifo =
            std::ffi::CString::new(root.join("src/pipe").as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a FIFO at a path this test owns.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        assert!(fs::symlink_metadata(workspace.join("old-copy")).is_err());
        assert!(workspace.join("src/alike/pyvenv.cfg").is_dir());
        assert!(workspace.join("src/alike").join(WORKSPACE_MARKER).is_file());
        assert!(
            fs::symlink_metadata(workspace.join(".venv"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let alias = fs::read_link(workspace.join("src/alias.js")).unwrap();
        assert!(alias.is_relative(), "{}", alias.display());
        assert_eq!(
            fs::read_to_string(workspace.join("src/alias.js")).unwrap(),
            "export {};\n"
        );
        assert!(fs::symlink_metadata(workspace.join("src/pipe")).is_err());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn dangling_symlinks_are_preserved_and_escaping_ones_still_refused() {
        // npm and pnpm workspaces routinely leave symlinks to packages that
        // are not installed. superinterface's examples/*/node_modules carried
        // one, plain `npm test` never resolves it, and the mirror died on
        // `canonicalize` with ENOENT before any test ran. A dangling link
        // resolves to nothing, so it can leak nothing: it is preserved as-is,
        // while the lexical containment check still applies.
        let root = project();
        let nested = root.join("examples/app/node_modules/@scope");
        fs::create_dir_all(&nested).unwrap();
        std::os::unix::fs::symlink(
            "../../../../packages/react/node_modules/@scope/pkg",
            nested.join("pkg"),
        )
        .unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let mirrored = workspace.join("examples/app/node_modules/@scope/pkg");
        let metadata = fs::symlink_metadata(&mirrored).unwrap();
        assert!(metadata.file_type().is_symlink());
        assert_eq!(
            fs::read_link(&mirrored).unwrap(),
            PathBuf::from("../../../../packages/react/node_modules/@scope/pkg")
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A link that resolves to nothing for another reason than a missing
    /// target -- a loop of links, or a path through a file -- is a dangling
    /// link like any other: preserved as it is, and the run goes on.
    #[test]
    #[cfg(unix)]
    fn a_link_in_a_loop_or_through_a_file_is_preserved_as_dangling() {
        let root = project();
        let lib = root.join("lib");
        fs::create_dir_all(&lib).unwrap();
        std::os::unix::fs::symlink("cycle", lib.join("cycle")).unwrap();
        std::os::unix::fs::symlink("../package.json/inside", lib.join("through")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        for (name, target) in [("cycle", "cycle"), ("through", "../package.json/inside")] {
            assert_eq!(
                fs::read_link(workspace.join("lib").join(name)).unwrap(),
                PathBuf::from(target)
            );
        }
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn nested_node_modules_are_cloned_not_linked() {
        // A suite that mounts the workspace into a VM sees no host paths, so
        // entry links into the original tree dangle there and npm fails to
        // re-link them across the mount. APFS clones the directory instead:
        // real files, relative links inside kept verbatim, and writes staying
        // in the workspace.
        let root = project();
        let nested = root.join("packages/app/node_modules");
        fs::create_dir_all(nested.join("dep")).unwrap();
        fs::create_dir_all(nested.join(".bin")).unwrap();
        fs::write(nested.join("dep/index.js"), "dep").unwrap();
        std::os::unix::fs::symlink("../dep/index.js", nested.join(".bin/dep")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let mirrored = workspace.join("packages/app/node_modules");
        assert!(
            fs::symlink_metadata(mirrored.join("dep"))
                .unwrap()
                .file_type()
                .is_dir()
        );
        assert_eq!(
            fs::read_to_string(mirrored.join("dep/index.js")).unwrap(),
            "dep"
        );
        assert_eq!(
            fs::read_link(mirrored.join(".bin/dep")).unwrap(),
            PathBuf::from("../dep/index.js")
        );
        fs::write(mirrored.join("dep/index.js"), "changed in the workspace").unwrap();
        assert_eq!(
            fs::read_to_string(nested.join("dep/index.js")).unwrap(),
            "dep"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn hard_linked_dependency_tree_is_real_and_replaceable() {
        // The Linux materialisation: files share inodes with the originals,
        // symlinks are carried verbatim, and replacing an entry in the
        // workspace (npm's reify) leaves the user's tree untouched.
        use std::os::unix::fs::MetadataExt;
        let base = std::env::temp_dir().join(format!("supercov-hardlink-{}", unique()));
        let source = base.join("node_modules");
        fs::create_dir_all(source.join("dep")).unwrap();
        fs::create_dir_all(source.join(".bin")).unwrap();
        fs::write(source.join("dep/index.js"), "dep").unwrap();
        std::os::unix::fs::symlink("../dep/index.js", source.join(".bin/dep")).unwrap();
        let destination = base.join("workspace/node_modules");
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        assert!(hard_link_tree(&source, &destination));
        assert_eq!(
            fs::metadata(destination.join("dep/index.js"))
                .unwrap()
                .ino(),
            fs::metadata(source.join("dep/index.js")).unwrap().ino()
        );
        assert_eq!(
            fs::read_link(destination.join(".bin/dep")).unwrap(),
            PathBuf::from("../dep/index.js")
        );
        fs::remove_dir_all(destination.join("dep")).unwrap();
        fs::create_dir_all(destination.join("dep")).unwrap();
        fs::write(destination.join("dep/index.js"), "replaced").unwrap();
        assert_eq!(
            fs::read_to_string(source.join("dep/index.js")).unwrap(),
            "dep"
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn symlink_escaping_the_project_is_omitted_from_the_mirror() {
        // The escape check guards the MIRRORED source tree. node_modules (root
        // and nested) are linked or cloned from the user's originals instead,
        // so the escaping fixture lives outside node_modules here.
        // Leftover tool state (a Chrome test profile linking into /tmp) must
        // not abort measurement: the entry is omitted and the run proceeds.
        let root = project();
        let nested = root.join("examples/app/lib");
        fs::create_dir_all(&nested).unwrap();
        std::os::unix::fs::symlink("../../../../../outside-the-project/pkg", nested.join("pkg"))
            .unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        assert!(fs::symlink_metadata(workspace.join("examples/app/lib/pkg")).is_err());
        assert!(workspace.join("src/index.js").exists());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A Gradle task that ran Supercov on its own build failed on Windows:
    /// that build holds its locks, and there nothing else may read the file.
    #[test]
    fn a_lock_gradle_holds_is_not_copied() {
        let root = project();
        let state = root.join(".gradle/8.1.1/checksums");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("md5-checksums.bin"), "sums").unwrap();
        fs::write(state.join("checksums.lock"), "held").unwrap();
        fs::write(root.join("yarn.lock"), "versions").unwrap();
        let held = std::fs::File::options()
            .write(true)
            .open(state.join("checksums.lock"))
            .unwrap();
        held.lock().unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let copied = workspace.join(".gradle/8.1.1/checksums");
        assert!(copied.join("md5-checksums.bin").is_file());
        assert!(!copied.join("checksums.lock").exists());
        assert!(workspace.join("yarn.lock").is_file());
        lock.release().unwrap();
        drop(held);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn isolated_copy_never_changes_source_and_requires_the_lock() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        fs::write(workspace.join("src/index.js"), "instrumented").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("src/index.js")).unwrap(),
            "one"
        );
        lock.release().unwrap();
        assert!(matches!(
            prepare_isolated_workspace(&root, "other", &lock),
            Err(WorkspaceError::MissingLock)
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_lock_on_another_project_or_a_root_without_a_name_holds_no_copy() {
        let (root, other) = (project(), project());
        let mut lock = ProjectLock::acquire(&other, "run", "now").unwrap();
        for result in [
            prepare_isolated_workspace(&root, "run", &lock),
            prepare_cached_workspace(&root, &lock, &[]),
            recover_cached_workspace(&root, &lock).map(|_| PathBuf::new()),
        ] {
            assert!(
                matches!(result, Err(WorkspaceError::MissingLock)),
                "{result:?}"
            );
        }
        lock.release().unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        assert!(matches!(
            prepare_isolated_workspace(&root, "..", &lock),
            Err(WorkspaceError::UnsafePath(_))
        ));
        lock.release().unwrap();
        let nameless = Path::new("/");
        assert!(matches!(
            copy_path(nameless, 1),
            Err(WorkspaceError::UnsafePath(_))
        ));
        assert!(matches!(
            isolated_workspace_path(nameless, "run"),
            Err(WorkspaceError::UnsafePath(_))
        ));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn everything_supercov_writes_lives_under_the_store() {
        let root = project();
        assert_eq!(
            workspace_container(&root),
            root.join(".supercov/workspaces")
        );
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        assert!(workspace.starts_with(root.join(".supercov")));
        assert_eq!(
            fs::read_to_string(root.join(".supercov/.gitignore")).unwrap(),
            "*\n"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unowned_container_gets_a_deterministic_fallback() {
        let root = project();
        fs::create_dir_all(root.join(".supercov/workspaces")).unwrap();
        fs::write(root.join(".supercov/workspaces/user-file"), "mine\n").unwrap();
        let container = workspace_container(&root);
        assert_ne!(container, root.join(".supercov/workspaces"));
        let name = container
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("workspaces-"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn user_supercov_directory_is_copied_and_never_adopted() {
        let root = project();
        fs::create_dir(root.join("supercov")).unwrap();
        fs::write(root.join("supercov/user-module.js"), "export default 1;\n").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        assert_ne!(workspace_container(&root), root.join("supercov"));
        assert_eq!(
            fs::read_to_string(workspace.join("supercov/user-module.js")).unwrap(),
            "export default 1;\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("supercov/user-module.js")).unwrap(),
            "export default 1;\n"
        );
        assert!(!root.join("supercov").join(WORKSPACE_MARKER).exists());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stable_cache_refreshes_atomically_and_reuses_only_explicit_artifacts() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let first = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        fs::create_dir_all(first.join("build")).unwrap();
        fs::write(first.join("build/output.js"), "instrumented").unwrap();
        fs::write(first.join("stale.txt"), "stale").unwrap();
        fs::write(root.join("src/index.js"), "two").unwrap();
        let second = prepare_cached_workspace(&root, &lock, &[PathBuf::from("build")]).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            fs::read_to_string(second.join("src/index.js")).unwrap(),
            "two"
        );
        assert_eq!(
            fs::read_to_string(second.join("build/output.js")).unwrap(),
            "instrumented"
        );
        assert!(!second.join("stale.txt").exists());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A reused path the copy cannot leave out -- inside a nested
    /// node_modules, which is cloned whole -- still replaces what the clone
    /// brought in, a directory or a file.
    #[cfg(unix)]
    #[test]
    fn a_reused_path_inside_a_cloned_directory_replaces_the_clone() {
        let root = project();
        let modules = root.join("packages/app/node_modules");
        fs::create_dir_all(modules.join(".cache")).unwrap();
        fs::write(modules.join(".cache/a"), "project").unwrap();
        fs::write(modules.join("pkg.txt"), "project").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let first = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let copied = first.join("packages/app/node_modules");
        fs::remove_file(copied.join(".cache/a")).unwrap();
        fs::write(copied.join(".cache/b"), "reused").unwrap();
        fs::remove_file(copied.join("pkg.txt")).unwrap();
        fs::write(copied.join("pkg.txt"), "reused").unwrap();
        let reused = [
            PathBuf::from("packages/app/node_modules/.cache"),
            PathBuf::from("packages/app/node_modules/pkg.txt"),
        ];
        let second = prepare_cached_workspace(&root, &lock, &reused).unwrap();
        let modules = second.join("packages/app/node_modules");
        assert_eq!(
            fs::read_to_string(modules.join(".cache/b")).unwrap(),
            "reused"
        );
        assert!(!modules.join(".cache/a").exists());
        assert_eq!(
            fs::read_to_string(modules.join("pkg.txt")).unwrap(),
            "reused"
        );
        assert_eq!(
            fs::read_to_string(root.join("packages/app/node_modules/pkg.txt")).unwrap(),
            "project"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reused_artifact_replaces_the_mirrored_stale_copy_wholesale() {
        let root = project();
        fs::create_dir_all(root.join("packages/app/dist")).unwrap();
        fs::write(root.join("packages/app/dist/stale.js"), "uninstrumented").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let first = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        fs::remove_file(first.join("packages/app/dist/stale.js")).unwrap();
        fs::write(first.join("packages/app/dist/built.js"), "instrumented").unwrap();
        let second =
            prepare_cached_workspace(&root, &lock, &[PathBuf::from("packages/app/dist")]).unwrap();
        assert_eq!(
            fs::read_to_string(second.join("packages/app/dist/built.js")).unwrap(),
            "instrumented"
        );
        assert!(!second.join("packages/app/dist/stale.js").exists());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A reused artifact is moved out of the last copy, so a preparation
    /// that fails before its copy replaces that one gives the artifact back:
    /// the next run still has it to reuse.
    #[test]
    fn a_preparation_that_fails_gives_the_last_copy_its_artifacts_back() {
        // Renames: the artifact's move, the last copy aside, this one in.
        for fail_rename_at in [2, 3] {
            let root = project();
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let first = prepare_cached_workspace(&root, &lock, &[]).unwrap();
            fs::create_dir_all(first.join("build")).unwrap();
            fs::write(first.join("build/output.js"), "instrumented").unwrap();
            let mut failing = FaultOperations {
                copy_count: 0,
                fail_copy_at: None,
                rename_count: 0,
                fail_rename_at: Some(fail_rename_at),
            };
            assert!(
                prepare_cached_workspace_with_operations(
                    &root,
                    &lock,
                    &[PathBuf::from("build")],
                    &mut failing
                )
                .is_err()
            );
            assert_eq!(
                fs::read_to_string(first.join("build/output.js")).unwrap(),
                "instrumented",
                "rename {fail_rename_at}"
            );
            let next = prepare_cached_workspace(&root, &lock, &[PathBuf::from("build")]).unwrap();
            assert_eq!(
                fs::read_to_string(next.join("build/output.js")).unwrap(),
                "instrumented"
            );
            lock.release().unwrap();
            crate::lifecycle::sweep_trash(&root).unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Moves as Windows does: no directory that is open, or has a file open
    /// in it.
    #[cfg(not(windows))]
    struct Open(PathBuf);

    #[cfg(not(windows))]
    impl WorkspaceOperations for Open {
        fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError> {
            SystemWorkspaceOperations.copy_files(files)
        }

        fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError> {
            let refused = if source == self.0 {
                io::Error::from_raw_os_error(32)
            } else if self.0.starts_with(source) {
                io::ErrorKind::PermissionDenied.into()
            } else {
                return SystemWorkspaceOperations.rename(source, destination);
            };
            Err(io_error(destination, refused))
        }
    }

    /// The next copy, prepared while `open`, a path in the last one, is open:
    /// on Windows it is, a file as Java opens one it reads and a directory as
    /// a shell that is in it has it. Elsewhere [`Open`] says so.
    fn prepared_while_open(
        root: &Path,
        lock: &ProjectLock,
        reuse: &[PathBuf],
        open: PathBuf,
    ) -> Result<PathBuf, WorkspaceError> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            const READ_AND_WRITE: u32 = 3;
            const DELETE: u32 = 4;
            let _open = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(READ_AND_WRITE | if open.is_file() { DELETE } else { 0 })
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(open)
                .unwrap();
            prepare_cached_workspace(root, lock, reuse)
        }
        #[cfg(not(windows))]
        prepare_cached_workspace_with_operations(root, lock, reuse, &mut Open(open))
    }

    /// A project with three modules, a dependency and its lock, and the copy
    /// of it a run left, with each module built. The project has changed since:
    /// one module is gone.
    fn a_built_copy() -> (PathBuf, ProjectLock, PathBuf) {
        let root = project();
        let write = |at: &Path, name: &str, contents: &str| {
            fs::create_dir_all(at.join(name).parent().unwrap()).unwrap();
            fs::write(at.join(name), contents).unwrap();
        };
        for file in ["app/src/A.java", "app/build.gradle", "lib/src/B.java"] {
            write(&root, file, "one");
        }
        write(&root, "gone/C.java", "one");
        fs::create_dir_all(root.join("app/empty")).unwrap();
        write(&root, "node_modules/example/index.js", "dependency");
        let lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let copy = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        write(&copy, "app/build/results/output.bin", "built");
        write(&copy, "app/build/A.class", "built");
        write(&copy, "gone/build/C.class", "built");
        write(&copy, "lib/build/B.class", "built");
        write(&copy, "node_modules/.cache/output.bin", "built");
        write(&copy, "stale.txt", "stale");
        write(&root, "app/src/A.java", "two");
        write(&root, "app/src/New.java", "new");
        fs::remove_dir_all(root.join("gone")).unwrap();
        (root, lock, copy)
    }

    /// A process can have a file of the last copy open, or a directory: the
    /// copy itself, or an empty one. Windows then moves nothing it is in, and
    /// the run ended with "Access is denied". The copy is as one that was moved
    /// aside and made again, and has what it carries over.
    #[test]
    fn a_copy_that_cannot_be_moved_is_renewed_where_it_is() {
        let built = ["app/build", "gone/build", "lib/build"].map(PathBuf::from);
        let output = "app/build/results/output.bin";
        for (open, carried) in [
            (output, &built[..]),
            (output, &[]),
            ("gone/build/C.class", &built[..]),
            ("node_modules/.cache/output.bin", &built[..]),
            ("app/empty", &built[..]),
            ("", &built[..]),
        ] {
            let (root, mut lock, copy) = a_built_copy();
            let renewed = prepared_while_open(&root, &lock, carried, copy.join(open)).unwrap();
            assert_eq!(renewed, copy);
            let read = |file: &str| fs::read_to_string(copy.join(file)).ok();
            let of = |contents: &str| Some(contents.to_owned());
            for (file, contents) in [
                ("app/src/A.java", of("two")),
                ("app/src/New.java", of("new")),
                ("app/build.gradle", of("one")),
                ("lib/src/B.java", of("one")),
                ("src/index.js", of("one")),
                ("node_modules/example/index.js", of("dependency")),
                ("node_modules/.cache/output.bin", None),
                ("gone/C.java", None),
                ("stale.txt", None),
            ] {
                assert_eq!(read(file), contents, "{file}, with {open:?} open");
            }
            for file in [
                output,
                "app/build/A.class",
                "gone/build/C.class",
                "lib/build/B.class",
            ] {
                let there = (!carried.is_empty()).then(|| "built".to_owned());
                assert_eq!(read(file), there, "{file}, with {open:?} open");
            }
            assert!(copy.join("app/empty").is_dir());
            assert_eq!(copy.join("gone").exists(), !carried.is_empty());
            assert_eq!(transaction_debris(&root), Vec::<String>::new(), "{open:?}");
            assert_eq!(
                fs::read_to_string(root.join("node_modules/example/index.js")).unwrap(),
                "dependency"
            );
            lock.release().unwrap();
            let _ = crate::lifecycle::sweep_trash(&root);
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// What a link in the copy leads to is never emptied, nor is a file that
    /// cannot be removed a failure.
    #[cfg(unix)]
    #[test]
    fn making_room_in_a_copy_leaves_what_is_not_its_own() {
        let (root, mut lock, copy) = a_built_copy();
        let cache = copy.join("node_modules/.cache/output.bin");
        let dependency = copy.join("node_modules/example");
        assert!(
            fs::symlink_metadata(&dependency)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let aside = copy.with_file_name("aside");
        // The link does not move, and the first file stays.
        crate::fault::during("fs.remove_file#workspace.make-room.remove-file", || {
            make_room(
                &copy.join("node_modules"),
                &aside,
                &[],
                &mut Open(dependency.clone()),
            )
        })
        .unwrap();
        assert!(cache.parent().unwrap().symlink_metadata().is_err());
        assert_eq!(
            fs::read_to_string(dependency.join("index.js")).unwrap(),
            "dependency"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Renewing a copy where it is stops at each step that fails, in the
    /// copy's own directory and below it, and the next run's copy is whole.
    #[test]
    fn a_copy_that_cannot_be_renewed_where_it_is_stops_the_run() {
        let carried = ["app/build", "lib/build"].map(PathBuf::from);
        for fault in [
            "fs.create_dir_all#workspace.make-room.create-dir-all",
            "fs.create_dir_all#workspace.make-room.create-dir-all@2",
            "fs.read_dir#workspace.make-room.read-dir",
            "fs.file_type#workspace.make-room.file-type",
            // A directory of the copy that fails to move for another reason.
            "fs.rename#workspace.rename@3",
            "fs.read_dir#workspace.fill.read-dir",
            "fs.read_dir#workspace.fill.read-dir@2",
            "fs.rename#workspace.fill.rename",
        ] {
            let (root, mut lock, copy) = a_built_copy();
            let open = copy.join("app/build/results/output.bin");
            let stopped =
                crate::fault::during(fault, || prepared_while_open(&root, &lock, &carried, open));
            assert!(
                matches!(stopped, Err(WorkspaceError::Io { .. })),
                "{fault}: {stopped:?}"
            );
            prepare_cached_workspace(&root, &lock, &[]).unwrap();
            assert_eq!(
                fs::read_to_string(copy.join("app/src/A.java")).unwrap(),
                "two",
                "{fault}"
            );
            assert!(!copy.join("stale.txt").exists(), "{fault}");
            assert_eq!(transaction_debris(&root), Vec::<String>::new(), "{fault}");
            lock.release().unwrap();
            let _ = crate::lifecycle::sweep_trash(&root);
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A copied file has the time it has in the project, and the newest of
    /// them is known.
    #[test]
    fn a_timed_copy_keeps_the_projects_times() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let edited = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(root.join("src/index.js"))
            .unwrap()
            .set_modified(edited)
            .unwrap();
        let copy = timed(&root, &lock, &NOTHING).unwrap();
        let modified = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
        assert_eq!(modified(&copy.workspace.join("src/index.js")), edited);
        assert!(copy.newest >= edited);
        let mut operations = TimedOperations { newest: UNIX_EPOCH };
        let edited_copy = [(root.join("src/index.js"), root.join("copy.js"))];
        operations.copy_files(&edited_copy).unwrap();
        assert_eq!(operations.newest, edited);
        // One that takes no time has the time of the run.
        crate::fault::during("fs.open_with", || operations.copy_files(&edited_copy)).unwrap();
        assert!(operations.newest > edited);
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A reused artifact keeps each file's time, as the build left it: a
    /// copy stamped now made a generated source newer than its class.
    #[test]
    fn a_reused_artifact_keeps_its_files_times() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let first = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let built = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let stamp = |path: &Path| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "built").unwrap();
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(built)
                .unwrap();
        };
        stamp(&first.join("target/generated-sources/Config.java"));
        stamp(&first.join("target/classes/Config.class"));
        stamp(&first.join("tool.jar"));
        let second = prepare_cached_workspace(
            &root,
            &lock,
            &[PathBuf::from("target"), PathBuf::from("tool.jar")],
        )
        .unwrap();
        let modified = |relative: &str| {
            fs::metadata(second.join(relative))
                .unwrap()
                .modified()
                .unwrap()
        };
        assert_eq!(modified("target/generated-sources/Config.java"), built);
        assert_eq!(modified("target/classes/Config.class"), built);
        assert_eq!(modified("tool.jar"), built);
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A copy whose run is over has nothing a runner or a linter started over
    /// `.` would take for the project's: none of its files, and no script.
    #[test]
    fn a_finished_copy_has_no_sources_and_no_scripts() {
        let root = project();
        fs::create_dir_all(root.join("tests/e2e")).unwrap();
        fs::write(root.join("tests/e2e/app.spec.js"), "test source").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let generated = workspace.join(".supercov");
        fs::create_dir_all(generated.join("node_modules")).unwrap();
        fs::write(generated.join("vitest.config.mjs"), "export default {}").unwrap();
        fs::write(generated.join("run.json"), "{}").unwrap();
        prune_cached_workspace_sources(&root, &workspace).unwrap();
        assert!(!workspace.join("tests").exists());
        assert!(!generated.join("vitest.config.mjs").exists());
        assert!(generated.join("run.json").exists());
        assert!(generated.join("node_modules").exists());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ordinary_copy_fallback_preserves_workspace_semantics() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let mut operations = OrdinaryCopyOperations;
        let workspace =
            prepare_cached_workspace_with_operations(&root, &lock, &[], &mut operations).unwrap();
        assert_eq!(
            fs::read_to_string(workspace.join("src/index.js")).unwrap(),
            "one"
        );
        assert_eq!(
            fs::read_to_string(root.join("src/index.js")).unwrap(),
            "one"
        );
        assert!(transaction_debris(&root).is_empty());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn enospc_during_copy_preserves_the_complete_generation() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        fs::write(workspace.join("generation"), "complete").unwrap();
        fs::write(root.join("src/index.js"), "new source").unwrap();
        let mut operations = FaultOperations {
            copy_count: 0,
            fail_copy_at: Some(1),
            rename_count: 0,
            fail_rename_at: None,
        };
        let error = prepare_cached_workspace_with_operations(&root, &lock, &[], &mut operations)
            .unwrap_err();
        assert!(matches!(
            error,
            WorkspaceError::Io { ref source, .. }
                if source.kind() == io::ErrorKind::StorageFull
        ));
        assert_eq!(
            fs::read_to_string(workspace.join("generation")).unwrap(),
            "complete"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("src/index.js")).unwrap(),
            "one"
        );
        assert!(transaction_debris(&root).is_empty());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_publication_rename_restores_the_complete_generation() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        fs::write(workspace.join("generation"), "complete").unwrap();
        fs::write(root.join("src/index.js"), "new source").unwrap();
        let mut operations = FaultOperations {
            copy_count: 0,
            fail_copy_at: None,
            rename_count: 0,
            fail_rename_at: Some(2),
        };
        let error = prepare_cached_workspace_with_operations(&root, &lock, &[], &mut operations)
            .unwrap_err();
        assert!(matches!(
            error,
            WorkspaceError::Io { ref source, .. }
                if source.kind() == io::ErrorKind::Other
        ));
        assert_eq!(
            operations.rename_count, 3,
            "prior generation was not restored"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("generation")).unwrap(),
            "complete"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("src/index.js")).unwrap(),
            "one"
        );
        assert!(transaction_debris(&root).is_empty());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn relocates_internal_links_and_rejects_external_links() {
        use std::os::unix::fs::symlink;

        let root = project();
        fs::create_dir_all(root.join("shared")).unwrap();
        fs::write(root.join("shared/value"), "inside").unwrap();
        symlink("../shared/value", root.join("src/value-link")).unwrap();
        let external = project();
        fs::write(external.join("outside"), "outside").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        assert_eq!(
            fs::read_to_string(workspace.join("src/value-link")).unwrap(),
            "inside"
        );
        symlink(external.join("outside"), root.join("src/external-link")).unwrap();
        let refreshed = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        assert!(fs::symlink_metadata(refreshed.join("src/external-link")).is_err());
        assert_eq!(
            fs::read_to_string(workspace.join("src/index.js")).unwrap(),
            "one"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(external).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn relocates_internal_junctions_without_symlink_privileges() {
        let root = project();
        fs::create_dir_all(root.join("shared")).unwrap();
        fs::write(root.join("shared/value"), "inside").unwrap();
        junction::create(root.join("shared"), root.join("linked-shared")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let isolated_link = workspace.join("linked-shared");
        assert!(junction::exists(&isolated_link).unwrap());
        assert_eq!(
            canonicalize_simplified(junction::get_target(&isolated_link).unwrap()).unwrap(),
            canonicalize_simplified(workspace.join("shared")).unwrap()
        );
        assert_eq!(
            fs::read_to_string(isolated_link.join("value")).unwrap(),
            "inside"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn mounts_node_modules_with_junctions_and_copies_metadata_files() {
        let root = project();
        fs::create_dir_all(root.join("node_modules/example")).unwrap();
        fs::write(root.join("node_modules/example/index.js"), "module").unwrap();
        fs::write(root.join("node_modules/.package-lock.json"), "lock").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let package = workspace.join("node_modules/example");
        assert!(junction::exists(&package).unwrap());
        assert_eq!(
            canonicalize_simplified(junction::get_target(&package).unwrap()).unwrap(),
            canonicalize_simplified(root.join("node_modules/example")).unwrap()
        );
        let metadata = workspace.join("node_modules/.package-lock.json");
        assert!(fs::symlink_metadata(&metadata).unwrap().is_file());
        assert_eq!(fs::read_to_string(metadata).unwrap(), "lock");
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_restores_the_newest_previous_generation_and_discards_staging() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        ensure_container(&root).unwrap();
        let workspace = cached_workspace_path(&root, &lock);
        let parent = workspace.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        let previous = parent.join(format!("{}old", transaction_prefix(&root, "previous")));
        let staging = parent.join(format!("{}new", transaction_prefix(&root, "staging")));
        fs::create_dir_all(&previous).unwrap();
        fs::write(previous.join("complete"), "yes").unwrap();
        fs::create_dir_all(&staging).unwrap();
        let result = recover_cached_workspace(&root, &lock).unwrap();
        assert!(result.restored_previous);
        assert_eq!(result.removed_staging, 1);
        assert_eq!(
            fs::read_to_string(workspace.join("complete")).unwrap(),
            "yes"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Paths are normalized, compared and related by their components alone.
    #[cfg(unix)]
    #[test]
    fn paths_are_normalized_and_related_by_their_components() {
        let path = |text: &str| PathBuf::from(text);
        assert_eq!(lexical_normalize(&path("/a/./b/../c")), Some(path("/a/c")));
        assert_eq!(lexical_normalize(&path("a/../..")), None);
        assert_eq!(lexical_normalize(&path("")), Some(path("")));
        assert_eq!(lexical_normalize(&path("./a")), Some(path("a")));
        assert!(inside(&path("/r"), &path("/r")));
        assert!(inside(&path("/r"), &path("/r/a/b")));
        assert!(!inside(&path("/r"), &path("/r/../x")));
        assert!(!inside(&path("/r"), &path("/rx")));
        assert_eq!(
            pathdiff(&path("/r/a/link"), &path("/r/b/target")),
            path("../b/target")
        );
        assert_eq!(
            pathdiff(&path("/r/link"), &path("/r/target")),
            path("target")
        );
        assert_eq!(
            pathdiff(&path("a/link"), &path("b/target")),
            path("b/target")
        );
        assert_eq!(pathdiff(&path("/"), &path("/x")), path("/x"));
    }

    /// The workspace container is Supercov's only where it holds the marker
    /// with its contents and its own ignore file: made fresh, found again,
    /// and refused when anything else is there.
    #[test]
    fn the_workspace_container_is_made_once_and_refused_when_not_ours() {
        static SEQUENCE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let fresh_root = || {
            let root = std::env::temp_dir().join(format!(
                "supercov-container-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            crate::test_directory::TestDirectory::adopt(root)
        };
        let root = fresh_root();
        fs::create_dir_all(root.join(".supercov")).unwrap();
        fs::write(root.join(".supercov/.gitignore"), b"kept\n").unwrap();
        let container = ensure_container(&root).unwrap();
        assert!(owned_workspace_path(&container));
        assert_eq!(fs::read(container.join(".gitignore")).unwrap(), b"*\n");
        assert_eq!(
            fs::read(root.join(".supercov/.gitignore")).unwrap(),
            b"kept\n"
        );
        assert_eq!(ensure_container(&root).unwrap(), container);
        // A container it made and could not finish is taken away again.
        let unfinished = fresh_root();
        assert!(crate::fault::during("workspace-file", || ensure_container(&unfinished)).is_err());
        assert!(!workspace_container(&unfinished).exists());
        // Something else at the usual place is left alone: the container
        // goes beside it.
        for foreign in [true, false] {
            let root = fresh_root();
            let usual = root.join(".supercov/workspaces");
            fs::create_dir_all(root.join(".supercov")).unwrap();
            if foreign {
                fs::write(&usual, b"a file").unwrap();
            } else {
                fs::create_dir(&usual).unwrap();
            }
            let container = ensure_container(&root).unwrap();
            assert_ne!(container, usual);
            assert!(owned_workspace_path(&container));
            assert_eq!(usual.is_file(), foreign);
        }
        // Ours by its marker, with something that is not a file where its
        // ignore file goes: refused.
        let root = fresh_root();
        let container = workspace_container(&root);
        fs::create_dir_all(&container).unwrap();
        fs::write(container.join(WORKSPACE_MARKER), WORKSPACE_MARKER_CONTENTS).unwrap();
        fs::create_dir(container.join(".gitignore")).unwrap();
        // Windows answers creating a file over a directory as access denied,
        // not as there being one: refused all the same, as an I/O error.
        let refused = ensure_container(&root);
        if cfg!(unix) {
            assert!(matches!(refused, Err(WorkspaceError::UnsafePath(_))));
        } else {
            assert!(
                matches!(refused, Err(WorkspaceError::Io { .. })),
                "{refused:?}"
            );
        }
    }

    #[cfg(unix)]
    fn fifo(path: &Path) {
        let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a FIFO at a path this test owns.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }

    /// A run that was killed left what its command wrote beside the copy.
    #[test]
    fn what_was_left_beside_a_package_copy_is_made_anew() {
        let repository = project();
        fs::create_dir_all(repository.join(".git")).unwrap();
        fs::write(repository.join("tsconfig.base.json"), "{}").unwrap();
        let root = repository.join("packages/web");
        fs::create_dir_all(root.join("src")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let beside = workspace.join("../../tsconfig.base.json");
        fs::remove_file(&beside).unwrap();
        fs::write(&beside, "a test's").unwrap();
        link_repository_around(
            &root,
            &workspace,
            &Beside::linked(&root),
            &mut SystemWorkspaceOperations,
        );
        assert_eq!(fs::read_to_string(&beside).unwrap(), "{}");
        lock.release().unwrap();
        fs::remove_dir_all(repository).unwrap();
    }

    /// Neither a directory whose marker says something else nor one without
    /// a marker is taken: the container goes to the next free name.
    #[test]
    fn a_container_name_taken_twice_goes_to_the_next() {
        let root = project();
        let usual = root.join(".supercov/workspaces");
        fs::create_dir_all(&usual).unwrap();
        fs::write(usual.join(WORKSPACE_MARKER), "someone else's\n").unwrap();
        assert!(!owned_workspace_path(&usual));
        let first = workspace_container(&root);
        fs::create_dir_all(&first).unwrap();
        let second = workspace_container(&root);
        assert_eq!(
            second.file_name().unwrap().to_string_lossy(),
            format!("{}-1", first.file_name().unwrap().to_string_lossy())
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Past every fallback name, the last is used only if it is Supercov's.
    #[test]
    fn a_container_past_every_fallback_is_refused_unless_it_is_ours() {
        for directory in [false, true] {
            let root = project();
            let store = root.join(".supercov");
            fs::create_dir_all(&store).unwrap();
            fs::write(store.join("workspaces"), "").unwrap();
            let digest = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
            let digest = &digest[..16];
            fs::write(store.join(format!("workspaces-{digest}")), "").unwrap();
            for sequence in 1..1_024 {
                fs::write(store.join(format!("workspaces-{digest}-{sequence}")), "").unwrap();
            }
            let overflow = store.join(format!("workspaces-{digest}-overflow"));
            if directory {
                fs::create_dir(&overflow).unwrap();
            } else {
                fs::write(&overflow, "").unwrap();
            }
            assert_eq!(workspace_container(&root), overflow);
            assert!(matches!(
                ensure_container(&root),
                Err(WorkspaceError::UnsafePath(path)) if path == overflow
            ));
            assert!(!overflow.join(WORKSPACE_MARKER).exists());
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_store_that_is_a_file_holds_no_container() {
        let root = project();
        fs::write(root.join(".supercov"), "").unwrap();
        assert!(matches!(
            ensure_container(&root),
            Err(WorkspaceError::Io { .. })
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_copy_outside_the_project_has_no_planted_configuration() {
        let root = project();
        fs::create_dir_all(root.join("elsewhere/.cargo")).unwrap();
        assert_eq!(
            planted_cargo_configuration(&root.join("project"), &root.join("elsewhere/copy")),
            None
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// A nested node_modules holding what cannot be hard linked, a FIFO, is
    /// linked package by package instead: its own tools in a directory of
    /// the copy's, and a `.bin` that is a file linked like a package. Where
    /// the file system clones directories (APFS) it is cloned first; a clone
    /// that fails, as one across volumes does, falls back the same way.
    #[cfg(unix)]
    #[test]
    fn a_nested_dependency_tree_that_cannot_be_hard_linked_is_linked_by_package() {
        crate::fault::during("directory-clone", linked_by_package);
        #[cfg(target_os = "macos")]
        {
            let root = project();
            let first = root.join("packages/a/node_modules");
            fs::create_dir_all(first.join("left-pad")).unwrap();
            fifo(&first.join("pipe"));
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
            let cloned = workspace.join("packages/a/node_modules/left-pad");
            assert!(fs::symlink_metadata(&cloned).unwrap().file_type().is_dir());
            lock.release().unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    fn linked_by_package() {
        let root = project();
        let first = root.join("packages/a/node_modules");
        fs::create_dir_all(first.join("left-pad")).unwrap();
        fs::create_dir_all(first.join(".bin")).unwrap();
        fs::write(first.join(".bin/tool"), "#!/bin/sh\n").unwrap();
        fifo(&first.join("pipe"));
        let second = root.join("packages/b/node_modules");
        fs::create_dir_all(&second).unwrap();
        fs::write(second.join(".bin"), "not a directory").unwrap();
        fifo(&second.join("pipe"));
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let copied = workspace.join("packages/a/node_modules");
        assert_eq!(
            fs::read_link(copied.join("left-pad")).unwrap(),
            first.join("left-pad")
        );
        assert!(
            fs::symlink_metadata(copied.join(".bin"))
                .unwrap()
                .file_type()
                .is_dir()
        );
        assert!(fs::symlink_metadata(copied.join(".bin/tool")).is_ok());
        assert_eq!(
            fs::read_link(workspace.join("packages/b/node_modules/.bin")).unwrap(),
            second.join(".bin")
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A name that is not UTF-8 is refused: the copy could not be judged by
    /// it. Linux allows one; macOS's file systems do not.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_stops_the_copy() {
        use std::os::unix::ffi::OsStrExt;
        let root = project();
        fs::write(root.join(std::ffi::OsStr::from_bytes(b"src/\xff.js")), "x").unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        assert!(matches!(
            prepare_isolated_workspace(&root, "run", &lock),
            Err(WorkspaceError::UnsafePath(path)) if path.ends_with(std::ffi::OsStr::from_bytes(b"\xff.js"))
        ));
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A link that stays in the project by its path but leaves it through
    /// another link on the way is left out.
    #[cfg(unix)]
    #[test]
    fn a_link_that_leaves_the_project_through_another_is_omitted() {
        let root = project();
        let outside = std::env::temp_dir().join(format!("supercov-outside-{}", unique()));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), "theirs").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("inner")).unwrap();
        fs::create_dir_all(root.join("lib")).unwrap();
        std::os::unix::fs::symlink("../inner/secret", root.join("lib/secret")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        assert!(fs::symlink_metadata(workspace.join("lib/secret")).is_err());
        assert!(workspace.join("src/index.js").exists());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    /// The root node_modules: a scope that is a link is one package, linked
    /// to its copy; a package that is the project, lies in a dependency
    /// tree or was left out of the copy links to the project's; and a
    /// `.bin` that is a file is linked like a package.
    #[cfg(unix)]
    #[test]
    fn root_dependencies_link_to_their_copy_only_where_one_was_made() {
        let root = project();
        fs::create_dir_all(root.join("vendor/scope")).unwrap();
        fs::create_dir_all(root.join("packages/a/node_modules/left-pad")).unwrap();
        fs::create_dir_all(root.join("build/pkg")).unwrap();
        let modules = root.join("node_modules");
        fs::create_dir_all(&modules).unwrap();
        fs::write(modules.join(".bin"), "not a directory").unwrap();
        for (name, target) in [
            ("@scope", "../vendor/scope"),
            ("self", ".."),
            ("nested", "../packages/a/node_modules/left-pad"),
            ("built", "../build/pkg"),
        ] {
            std::os::unix::fs::symlink(target, modules.join(name)).unwrap();
        }
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        let linked = |name: &str| fs::read_link(workspace.join("node_modules").join(name)).unwrap();
        assert_eq!(linked("@scope"), PathBuf::from("../vendor/scope"));
        for name in ["self", "nested", "built", ".bin"] {
            assert_eq!(linked(name), modules.join(name), "{name}");
        }
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_root_node_modules_that_is_no_directory_is_refused() {
        for linked in [true, false] {
            let root = project();
            if linked {
                std::os::unix::fs::symlink("package.json", root.join("node_modules")).unwrap();
            } else {
                fs::write(root.join("node_modules"), "").unwrap();
            }
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            assert!(matches!(
                prepare_isolated_workspace(&root, "run", &lock),
                Err(WorkspaceError::UnsafePath(path)) if path == root.join("node_modules")
            ));
            lock.release().unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Recovery reads where the copy goes, and clears a previous generation
    /// that is not a directory without restoring it.
    #[test]
    fn recovery_clears_a_previous_generation_that_is_no_directory() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        ensure_container(&root).unwrap();
        let workspace = cached_workspace_path(&root, &lock);
        let parent = workspace.parent().unwrap().to_owned();
        fs::write(&parent, "").unwrap();
        assert!(matches!(
            recover_cached_workspace(&root, &lock),
            Err(WorkspaceError::Io { .. })
        ));
        fs::remove_file(&parent).unwrap();
        fs::create_dir_all(&parent).unwrap();
        // Where no copy was ever made there is nothing to recover.
        assert_eq!(
            recover_cached_workspace(&root, &lock).unwrap(),
            CacheRecoveryResult {
                restored_previous: false,
                removed_staging: 0,
                removed_previous: 0,
            }
        );
        let previous = parent.join(format!("{}old", transaction_prefix(&root, "previous")));
        fs::write(&previous, "not a generation").unwrap();
        let result = recover_cached_workspace(&root, &lock).unwrap();
        assert!(!result.restored_previous);
        assert_eq!(result.removed_previous, 1);
        assert!(fs::symlink_metadata(&workspace).is_err());
        assert!(fs::symlink_metadata(&previous).is_err());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Only a directory or a file of the copy is reused: a link is refused,
    /// and the copy stays as it was.
    #[cfg(unix)]
    #[test]
    fn a_link_is_not_reused_from_the_copy() {
        let root = project();
        std::os::unix::fs::symlink("src/index.js", root.join("alias.js")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        assert!(matches!(
            prepare_cached_workspace(&root, &lock, &[PathBuf::from("alias.js")]),
            Err(WorkspaceError::UnsupportedEntry(path)) if path == workspace.join("alias.js")
        ));
        assert_eq!(
            fs::read_to_string(workspace.join("alias.js")).unwrap(),
            "one"
        );
        assert!(transaction_debris(&root).is_empty());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_first_publication_that_fails_leaves_no_copy_and_no_debris() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let mut operations = FaultOperations {
            copy_count: 0,
            fail_copy_at: None,
            rename_count: 0,
            fail_rename_at: Some(1),
        };
        assert!(
            prepare_cached_workspace_with_operations(&root, &lock, &[], &mut operations).is_err()
        );
        assert_eq!(operations.rename_count, 1);
        assert!(fs::symlink_metadata(copy_path(&root, 1).unwrap()).is_err());
        assert!(transaction_debris(&root).is_empty());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A rename that lands and then fails, as one whose directory cannot be
    /// synced does.
    struct LandedRenameFailure {
        renames: usize,
        fail_at: usize,
    }

    impl WorkspaceOperations for LandedRenameFailure {
        fn copy_files(&mut self, files: &[(PathBuf, PathBuf)]) -> Result<(), WorkspaceError> {
            SystemWorkspaceOperations.copy_files(files)
        }

        fn rename(&mut self, source: &Path, destination: &Path) -> Result<(), WorkspaceError> {
            SystemWorkspaceOperations.rename(source, destination)?;
            self.renames += 1;
            if self.renames == self.fail_at {
                return Err(io_error(
                    destination,
                    io::Error::other("injected directory sync failure"),
                ));
            }
            Ok(())
        }
    }

    /// The new generation, once in place, is not replaced by the previous
    /// one when its rename reports a failure; the next preparation clears
    /// what is left over.
    #[test]
    fn a_publication_that_landed_is_kept_though_it_reported_a_failure() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        fs::write(root.join("src/index.js"), "new source").unwrap();
        let mut operations = LandedRenameFailure {
            renames: 0,
            fail_at: 2,
        };
        assert!(
            prepare_cached_workspace_with_operations(&root, &lock, &[], &mut operations).is_err()
        );
        assert_eq!(operations.renames, 2);
        assert_eq!(
            fs::read_to_string(workspace.join("src/index.js")).unwrap(),
            "new source"
        );
        prepare_cached_workspace(&root, &lock, &[]).unwrap();
        assert!(transaction_debris(&root).is_empty());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_the_command_made_is_no_output_and_no_path_runs_through_a_file() {
        let (root, workspace) = writeback_fixture("fifo");
        fifo(&workspace.join("src/pipe"));
        let baseline = workspace_output_baseline(&workspace).unwrap();
        assert!(baseline.entries.contains_key(Path::new("src/app.ts")));
        assert!(!baseline.entries.contains_key(Path::new("src/pipe")));
        assert!(matches!(
            validate_writeback_destination(&root, Path::new("src/app.ts/inside")),
            Err(WorkspaceError::Io { .. })
        ));
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_profile_directory_wasm_and_names_are_told_by_what_they_hold() {
        let (root, workspace) = writeback_fixture("told");
        fs::create_dir_all(workspace.join("target/debug")).unwrap();
        fs::write(workspace.join("target/debug/.cargo-lock"), "").unwrap();
        assert!(CargoTargets::new(&workspace).hold(Path::new("target/debug/app")));
        fs::write(workspace.join("plain.wasm"), b"\0asm").unwrap();
        assert!(!instrumented_wasm(&workspace.join("plain.wasm")));
        assert_eq!(
            naming_the_project(&workspace.join("src"), &[]).unwrap(),
            None
        );
        let places = vec![("/w/app".to_owned(), "/p".to_owned())];
        assert_eq!(
            project_named("see /w/app and /w/apps", &places).as_deref(),
            Some("see /p and /w/apps")
        );
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// A copy that is the project, or has no name, names nothing; one that
    /// does not exist is named as it is spelled.
    #[test]
    fn only_a_copy_apart_from_the_project_is_renamed() {
        let root = project();
        assert!(console_names(&root, &root).places.is_empty());
        assert!(copy_and_project(Path::new(""), Path::new("")).is_empty());
        let missing = root.join("missing");
        let pairs = copy_and_project(&root.join("other"), &missing);
        let native = (
            missing.display().to_string(),
            root.join("other").display().to_string(),
        );
        assert!(pairs.contains(&native), "{pairs:?}");
        // Windows names the same paths in JSON's and in forward slashes too,
        // and elsewhere PHP's JSON has `\/` and a name no `/` before it.
        assert_eq!(pairs.len(), 3, "{pairs:?}");
        let slashed = |path: &Path| path.to_string_lossy().replace('/', "\\/");
        if !cfg!(windows) {
            assert!(pairs.contains(&(slashed(&missing), slashed(&root.join("other")))));
            let bare = |path: &str| path.strip_prefix('/').unwrap().to_owned();
            assert!(
                pairs.contains(&(bare(&native.0), bare(&native.1))),
                "{pairs:?}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// wrangler's local state and the configurations Supercov wraps for
    /// `wrangler dev` stay in the copy; the command's own outputs beside
    /// them still flow back.
    #[test]
    fn wrangler_state_and_wrapped_configurations_stay_in_the_copy() {
        let (root, workspace) = writeback_fixture("wrangler-state");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        for (file, text) in [
            (".wrangler/state/v3/d1.sqlite", "state"),
            ("worker/.wrangler/tmp/bundle.js", "bundle"),
            ("worker/.supercov-wrangler-1-0.toml", "main = \"x\"\n"),
            (
                "worker/.supercov-wrangler-1-0/supercov-worker-entry.mjs",
                "entry",
            ),
            ("worker/report.txt", "the command's own"),
        ] {
            fs::create_dir_all(workspace.join(file).parent().unwrap()).unwrap();
            fs::write(workspace.join(file), text).unwrap();
        }
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert_eq!(sync.synced_paths, [PathBuf::from("worker/report.txt")]);
        assert!(!root.join(".wrangler").exists());
        assert!(!root.join("worker/.wrangler").exists());
        assert!(!root.join("worker/.supercov-wrangler-1-0.toml").exists());
    }

    /// A lockfile Cargo wrote stays in the copy, and a manifest the command
    /// changed where it installed nothing flows back.
    #[test]
    fn a_cargo_lockfile_stays_and_a_manifest_without_an_install_flows_back() {
        let (root, workspace) = writeback_fixture("manifests");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::write(workspace.join("Cargo.lock"), "version = 4\n").unwrap();
        fs::create_dir_all(workspace.join("tools")).unwrap();
        fs::write(workspace.join("tools/package.json"), "{}\n").unwrap();
        let sync = sync_command_outputs(&root, &workspace, &baseline, &BTreeSet::new()).unwrap();
        assert_eq!(sync.skipped_instrumented, [PathBuf::from("Cargo.lock")]);
        assert_eq!(sync.synced_paths, [PathBuf::from("tools/package.json")]);
        assert!(!root.join("Cargo.lock").exists());
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// A shallow project, as a CI checkout is, has its repository mirrored as
    /// a full one's is: its objects borrowed, none copied, and its shallow
    /// boundary kept. A mirror that cannot write either leaves none.
    #[test]
    fn a_shallow_project_s_objects_are_borrowed_and_its_boundary_kept() {
        let (root, workspace) = writeback_fixture("git-shallow");
        let full = root.parent().unwrap().join("full");
        fs::create_dir_all(full.join("src")).unwrap();
        git(&full, &["init", "--quiet"]);
        git(&full, &["config", "user.email", "test@example.com"]);
        git(&full, &["config", "user.name", "Test"]);
        for text in ["first\n", "second\n"] {
            fs::write(full.join("src/app.ts"), text).unwrap();
            git(&full, &["add", "src/app.ts"]);
            git(&full, &["commit", "--quiet", "-m", text.trim()]);
        }
        git(&full, &["tag", "v1"]);
        fs::remove_dir_all(&root).unwrap();
        let url = format!("file://{}", full.display());
        git(
            full.parent().unwrap(),
            &["clone", "--quiet", "--depth", "1", &url, "project"],
        );

        mirrored(&root, &workspace).unwrap();
        let repository = workspace.join(".git");
        assert_eq!(
            git(&workspace, &["rev-parse", "HEAD"]),
            git(&root, &["rev-parse", "HEAD"])
        );
        assert_eq!(git(&workspace, &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(git(&workspace, &["show", "HEAD:src/app.ts"]), "second");
        assert_eq!(
            fs::read(repository.join("shallow")).unwrap(),
            fs::read(root.join(".git/shallow")).unwrap()
        );
        assert_eq!(
            fs::read_dir(repository.join("objects/pack"))
                .unwrap()
                .count(),
            0
        );
        assert_eq!(
            fs::read_to_string(repository.join("objects/info/alternates")).unwrap(),
            format!("{}\n", root.join(".git").join("objects").display())
        );

        // What a killed run left is cleared away.
        let at = workspace.with_file_name("repository");
        fs::create_dir_all(at.join(".git/left/by/a/killed/run")).unwrap();
        fs::remove_dir_all(&repository).unwrap();
        mirrored(&root, &workspace).unwrap();
        assert!(!repository.join("left").exists());
        // Each step of making it that fails is an error: the objects
        // borrowed, the shallow boundary, the remote's own HEAD, the packed
        // references, HEAD, the configuration read and written, the paths
        // excluded.
        let steps = (1..)
            .take_while(|step| {
                crate::fault::during(&format!("repository@{step}"), || {
                    make_repository(&root, &at)
                })
                .is_err()
            })
            .count();
        assert_eq!(steps, 8);
        // So is each of git's answers, but which remotes there are.
        let answered = (1..=5)
            .map(|asked| {
                crate::fault::during(&format!("git@{asked}"), || make_repository(&root, &at))
                    .is_ok()
            })
            .collect::<Vec<_>>();
        assert_eq!(answered, [false, false, false, true, false]);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// The project's branches, tags, remotes and their branches are the
    /// copy's, each as the project has it: an annotated tag, a remote's own
    /// HEAD, an address or a name git keeps in quotes, two addresses of one
    /// remote.
    #[test]
    fn the_workspace_s_references_and_remotes_are_the_project_s() {
        let (root, workspace) = writeback_fixture("git-references");
        committed(&root, "main");
        git(&root, &["branch", "feature/one"]);
        git(&root, &["tag", "v1"]);
        git(&root, &["tag", "-a", "v2", "-m", "annotated"]);
        git(
            &root,
            &["update-ref", "refs/remotes/origin/main", "refs/heads/main"],
        );
        git(
            &root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        for (name, address) in [
            ("origin", "https://github.com/example/app.git"),
            ("up.stream", "C:\\work\\\"quoted\" app ; # not a comment"),
        ] {
            git(&root, &["remote", "add", name, address]);
        }
        git(
            &root,
            &["remote", "set-url", "--add", "origin", "ssh://second/app"],
        );
        mirrored(&root, &workspace).unwrap();
        for asked in [
            &["for-each-ref"][..],
            &[
                "for-each-ref",
                "--format=%(refname) %(symref) %(*objectname)",
            ],
            &["remote", "--verbose"],
            &["config", "--get-all", "remote.origin.url"],
            &["config", "--get-all", "remote.up.stream.url"],
            &["config", "--get-regexp", r"^remote\..*\.fetch$"],
            &["ls-files", "--stage"],
            &["describe", "--tags"],
            &["log", "--format=%H %D", "--decorate=full"],
        ] {
            assert_eq!(git(&workspace, asked), git(&root, asked), "{asked:?}");
        }
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// A project at a commit of no branch, and one that is a linked checkout
    /// of another repository, have it in the copy too; one with no commit
    /// has nothing to read, and a directory that is no repository gets none.
    #[test]
    fn the_workspace_is_at_the_commit_the_project_is_at() {
        let (root, workspace) = writeback_fixture("git-head");
        mirrored(&root, &workspace).unwrap();
        assert!(!workspace.join(".git").exists());
        git(&root, &["init", "--quiet"]);
        let unborn = mirrored(&root, &workspace).unwrap_err();
        assert!(unborn.starts_with("git rev-parse"), "{unborn}");
        assert!(!workspace.join(".git").exists());

        committed(&root, "main");
        let linked = root.with_file_name("linked");
        let named = linked.to_string_lossy();
        git(
            &root,
            &["worktree", "add", "--quiet", "-b", "beside", &named],
        );
        git(&root, &["checkout", "--quiet", "--detach"]);
        for project in [&root, &linked] {
            let copy = project.with_extension("copy");
            fs::create_dir_all(copy.join("src")).unwrap();
            fs::copy(project.join("src/app.ts"), copy.join("src/app.ts")).unwrap();
            mirrored(project, &copy).unwrap();
            for asked in [
                &["rev-parse", "HEAD"][..],
                &["rev-parse", "--symbolic-full-name", "HEAD"],
                &["for-each-ref"],
                &["status", "--porcelain"],
            ] {
                assert_eq!(git(&copy, asked), git(project, asked), "{asked:?}");
            }
        }
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// A run that ends before its copy is there, or whose repository cannot
    /// be put in it, leaves no repository beside it, where one is only for a
    /// copy the run holds.
    #[test]
    fn a_repository_that_is_not_placed_is_cleared_away() {
        let (root, workspace) = writeback_fixture("git-unplaced");
        committed(&root, "main");
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let beside = beside_copy(&root, &lock).unwrap()("repository");
        assert_eq!(
            beside.parent(),
            cached_workspace_path(&root, &lock).parent()
        );
        drop(WorkspaceRepository::start(&root, beside.clone()));
        assert!(!beside.exists());
        let repository = WorkspaceRepository::start(&root, beside.clone());
        let unplaced = crate::fault::during("repository", || repository.place(&workspace));
        assert!(unplaced.is_err());
        assert!(!beside.exists() && !workspace.join(".git").exists());
        assert!(matches!(
            beside_copy(&workspace, &lock).map(drop),
            Err(WorkspaceError::MissingLock)
        ));
        fs::remove_dir_all(workspace_container(&root)).unwrap();
        let homeless =
            crate::fault::during("fs.create_dir_all", || beside_copy(&root, &lock).map(drop));
        assert!(matches!(homeless, Err(WorkspaceError::Io { .. })));
        lock.release().unwrap();
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// Nothing is hidden that is not asked for or not tracked.
    #[test]
    fn the_workspace_repository_hides_only_tracked_files() {
        let (root, workspace) = writeback_fixture("git-hides");
        committed(&root, "main");
        mirrored(&root, &workspace).unwrap();
        hide_rewritten_files(&workspace, &[]);
        hide_rewritten_files(&workspace, &["src/untracked.ts".to_owned()]);
        assert_eq!(git(&workspace, &["ls-files", "-v"]), "H src/app.ts");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rewritten_paths_are_literal_even_with_quotes_and_newlines() {
        let (root, workspace) = writeback_fixture("git-literal-names");
        committed(&root, "main");
        mirrored(&root, &workspace).unwrap();
        let names = [
            "\"other.ts\"",
            "other.ts",
            "part.ts",
            "part.ts\ntail.ts",
            "tail.ts",
        ];
        for name in names {
            fs::write(workspace.join(name), "original\n").unwrap();
            git(&workspace, &["add", "--", name]);
        }
        hide_rewritten_files(
            &workspace,
            &[names[3].into(), "untracked.ts".into(), names[0].into()],
        );
        let flags = git(&workspace, &["ls-files", "-v", "-z"]);
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
        assert_eq!(
            flags,
            "S \"other.ts\"\0H other.ts\0H part.ts\0S part.ts\ntail.ts\0H src/app.ts\0H tail.ts\0"
        );
    }

    /// Pruning a copy that is not there removes nothing; one without
    /// generated files keeps its own; and of the generated files only
    /// scripts go, not a directory named like one.
    #[test]
    fn pruning_removes_only_what_is_there_and_only_generated_scripts() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = cached_workspace_path(&root, &lock);
        let pruned = || prune_cached_workspace_sources(&root, &workspace).unwrap();
        assert!(pruned().is_empty());
        assert_eq!(
            prepare_cached_workspace(&root, &lock, &[]).unwrap(),
            workspace
        );
        assert_eq!(pruned(), ["package.json", "src"]);
        fs::create_dir_all(workspace.join(".supercov/helpers.js")).unwrap();
        fs::write(workspace.join(".supercov/vitest.config.mjs"), "").unwrap();
        assert_eq!(pruned(), [".supercov/vitest.config.mjs"]);
        assert!(workspace.join(".supercov/helpers.js").is_dir());
        // An empty copy, and one whose generated directory is empty.
        fs::remove_dir_all(workspace.join(".supercov")).unwrap();
        assert!(pruned().is_empty());
        fs::create_dir(workspace.join(".supercov")).unwrap();
        assert!(pruned().is_empty());
        lock.release().unwrap();
        crate::lifecycle::sweep_trash(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Pruning refuses each step that fails: listing the copy, moving an
    /// entry to the trash, removing a generated script; and an entry whose
    /// name is not UTF-8. No command sees the refusal -- a run prunes its
    /// copy on the way out and ends as it would have -- so it is checked here.
    #[test]
    fn pruning_refuses_each_step_that_fails() {
        for fault in ["fs.read_dir@1", "fs.create_dir_all@1", "fs.remove_file@1"] {
            let root = project();
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
            fs::create_dir_all(workspace.join(".supercov")).unwrap();
            fs::write(workspace.join(".supercov/vitest.config.mjs"), "").unwrap();
            assert!(
                crate::fault::during(fault, || prune_cached_workspace_sources(&root, &workspace))
                    .is_err(),
                "{fault}"
            );
            lock.release().unwrap();
            crate::lifecycle::sweep_trash(&root).unwrap();
            fs::remove_dir_all(root).unwrap();
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let root = project();
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
            fs::write(workspace.join(std::ffi::OsStr::from_bytes(b"bad-\xff")), "").unwrap();
            assert!(matches!(
                prune_cached_workspace_sources(&root, &workspace),
                Err(WorkspaceError::UnsafePath(_))
            ));
            lock.release().unwrap();
            crate::lifecycle::sweep_trash(&root).unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Linking the repository around a copy is best effort: where the
    /// copy's parents are not there, nothing is linked, copied or refused.
    #[cfg(unix)]
    #[test]
    fn the_repository_is_not_linked_around_a_copy_with_nowhere_to_go() {
        let repository = project();
        fs::create_dir_all(repository.join(".git")).unwrap();
        fs::write(repository.join("tsconfig.base.json"), "{}").unwrap();
        fs::create_dir_all(repository.join("cmd/server")).unwrap();
        let root = repository.join("packages/web");
        fs::create_dir_all(&root).unwrap();
        let elsewhere = project();
        let workspace = elsewhere.join("missing/repository/packages/web");
        link_repository_around(
            &root,
            &workspace,
            &Beside::linked(&root),
            &mut SystemWorkspaceOperations,
        );
        assert!(!elsewhere.join("missing").exists());
        fs::remove_dir_all(repository).unwrap();
        fs::remove_dir_all(elsewhere).unwrap();
    }

    /// A link that cannot be resolved for a reason other than leading
    /// nowhere -- here a name longer than any file system allows -- stops
    /// the copy rather than being mirrored or dropped unseen.
    #[cfg(unix)]
    #[test]
    fn a_link_that_cannot_be_resolved_stops_the_copy() {
        let source = project();
        std::os::unix::fs::symlink("x".repeat(300), source.join("src/long")).unwrap();
        let destination = source.with_extension("copy");
        let canonical = fs::canonicalize(&source).unwrap();
        let error = copy_project(
            whole(&source, &canonical, &destination),
            None,
            &mut OrdinaryCopyOperations,
        )
        .unwrap_err();
        assert!(
            matches!(&error, WorkspaceError::Io { path, .. } if path.ends_with("src/long")),
            "{error}"
        );
        fs::remove_dir_all(source).unwrap();
        fs::remove_dir_all(destination).unwrap();
    }

    #[test]
    fn a_built_file_that_is_gone_is_not_instrumented_and_one_unreadable_is_an_error() {
        let root = project();
        assert!(!built_from_instrumented_source(&root.join("dist/gone.js"), true).unwrap());
        assert!(matches!(
            built_from_instrumented_source(&root.join("src"), true),
            Err(WorkspaceError::Io { .. })
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn node_modules_that_cannot_be_looked_at_is_an_error() {
        // A project root that is a file: its node_modules is a path below a
        // file, which is neither there nor missing. Windows answers such a
        // path as not found: there the project has no node_modules.
        let root = project();
        let file = root.join("package.json");
        let linked =
            link_dependencies(&file, &Beside::linked(&file), None, &root.join("workspace"))
                .map(drop);
        assert_eq!(
            matches!(linked, Err(WorkspaceError::Io { .. })),
            cfg!(unix),
            "{linked:?}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn each_workspace_error_says_what_failed() {
        let path = PathBuf::from("project/src");
        let messages = [
            WorkspaceError::Io {
                path: path.clone(),
                source: io::Error::other("disk full"),
            },
            WorkspaceError::UnsafePath(path.clone()),
            WorkspaceError::UnsupportedEntry(path.clone()),
            WorkspaceError::MissingLock,
            WorkspaceError::from(LifecycleError::LockUnavailable),
            WorkspaceError::UnsupportedPlatform("no links"),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "project/src: disk full",
                "unsafe workspace path: project/src",
                "unsupported filesystem entry in isolated project: project/src",
                "isolated workspace preparation requires the active project lock",
                "could not acquire the Supercov project lock",
                "unsupported workspace platform: no links",
            ]
        );
    }

    /// A venv search that cannot list a directory, or look at an entry,
    /// finds no environment there.
    #[cfg(unix)]
    #[test]
    fn a_virtual_environment_search_that_cannot_look_finds_none() {
        let base = project();
        let venv = base.join("venv");
        fs::create_dir_all(&venv).unwrap();
        fs::write(venv.join("pyvenv.cfg"), "home = /usr\n").unwrap();
        let workspace = base.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        std::os::unix::fs::symlink(&venv, workspace.join(".venv")).unwrap();
        assert!(links_a_virtual_environment(&workspace));
        for fault in [
            "fs.read_dir#workspace.search.read-dir",
            "fs.symlink_metadata#workspace.search.symlink-metadata",
        ] {
            assert!(
                !crate::fault::during(fault, || links_a_virtual_environment(&workspace)),
                "{fault}"
            );
        }
        fs::remove_dir_all(base).unwrap();
    }

    /// A level of the repository that cannot be listed gets nothing linked
    /// beside its copy.
    #[cfg(unix)]
    #[test]
    fn a_repository_level_that_cannot_be_listed_is_not_linked_around() {
        let repository = project();
        fs::create_dir_all(repository.join(".git")).unwrap();
        fs::write(repository.join("tsconfig.base.json"), "{}").unwrap();
        let root = repository.join("packages/web");
        fs::create_dir_all(&root).unwrap();
        let elsewhere = project();
        let workspace = elsewhere.join("repository/packages/web");
        fs::create_dir_all(&workspace).unwrap();
        crate::fault::during(
            "fs.read_dir#workspace.link-repository-around@1,fs.read_dir#workspace.link-repository-around@2",
            || {
                link_repository_around(
                    &root,
                    &workspace,
                    &Beside::linked(&root),
                    &mut SystemWorkspaceOperations,
                );
            },
        );
        assert!(!elsewhere.join("repository/tsconfig.base.json").exists());
        fs::remove_dir_all(repository).unwrap();
        fs::remove_dir_all(elsewhere).unwrap();
    }

    /// In a package of a repository, a `.cargo` above the copy is Supercov's
    /// only when it leads out of the repository: one of the repository's
    /// own applies to the checkout too.
    #[cfg(unix)]
    #[test]
    fn a_planted_configuration_in_a_repository_is_one_that_leads_out_of_it() {
        let repository = project();
        fs::create_dir_all(repository.join(".git")).unwrap();
        let root = repository.join("packages/crate");
        let copies = root.join(".supercov/workspaces");
        let workspace = copies.join("x/repository/packages/crate");
        fs::create_dir_all(&workspace).unwrap();
        fs::create_dir_all(copies.join(".cargo")).unwrap();
        assert_eq!(planted_cargo_configuration(&root, &workspace), None);
        let outside = project();
        std::os::unix::fs::symlink(&outside, copies.join("x/.cargo")).unwrap();
        assert_eq!(
            planted_cargo_configuration(&root, &workspace),
            Some(copies.join("x/.cargo"))
        );
        fs::remove_dir_all(repository).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    /// A nested node_modules whose listing fails part way through its hard
    /// links, or that cannot be made at all, is linked package by package
    /// -- an empty one as an empty directory; one whose own tools cannot
    /// get their launchers stops the copy.
    #[cfg(unix)]
    #[test]
    fn a_nested_dependency_tree_falls_back_or_stops_by_what_failed() {
        let prepare = |fault: &str, tools: bool| {
            let root = project();
            let nested = root.join("packages/a/node_modules");
            fs::create_dir_all(&nested).unwrap();
            if tools {
                fs::create_dir_all(nested.join("left-pad")).unwrap();
                fs::create_dir_all(nested.join(".bin")).unwrap();
                fs::write(nested.join(".bin/biome"), "#!/bin/sh\n").unwrap();
            }
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let faults = format!("directory-clone,{fault}");
            let prepared =
                crate::fault::during(&faults, || prepare_isolated_workspace(&root, "run", &lock));
            lock.release().unwrap();
            (root, prepared)
        };
        let (root, prepared) = prepare("fs.read_dir entry#workspace.link.read-dir", true);
        let copied = prepared.unwrap().join("packages/a/node_modules");
        assert_eq!(
            fs::read_link(copied.join("left-pad")).unwrap(),
            root.join("packages/a/node_modules/left-pad")
        );
        fs::remove_dir_all(root).unwrap();

        let (root, prepared) = prepare("fs.create_dir#workspace.link.create-dir", false);
        let copied = prepared.unwrap().join("packages/a/node_modules");
        assert_eq!(fs::read_dir(copied).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();

        for fault in [
            "fs.read_dir entry#source-tools.place-launchers",
            "fs.create_dir#workspace.link.create-dir,fs.write#workspace.link-tools.write-launcher",
        ] {
            let (root, prepared) = prepare(fault, true);
            assert!(
                matches!(&prepared, Err(WorkspaceError::Io { path, .. }) if path.starts_with(&root)),
                "{fault}: {prepared:?}"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A link that climbs above the file system's root leads nowhere a path
    /// can name, and is left out of the copy.
    #[cfg(unix)]
    #[test]
    fn a_link_above_the_file_system_root_is_omitted() {
        let root = project();
        std::os::unix::fs::symlink("../".repeat(64), root.join("src/up")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        assert!(fs::symlink_metadata(workspace.join("src/up")).is_err());
        assert!(workspace.join("src/index.js").is_file());
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// The root's dependencies linked package by package: an empty scope is
    /// an empty directory, and a workspace package whose link to its copy
    /// cannot be made stops the copy.
    #[cfg(unix)]
    #[test]
    fn root_dependencies_link_an_empty_scope_and_stop_on_a_failed_link() {
        let root = project();
        fs::create_dir_all(root.join("node_modules/@empty")).unwrap();
        fs::create_dir_all(root.join("packages/app/src")).unwrap();
        fs::write(root.join("packages/app/src/index.js"), "").unwrap();
        std::os::unix::fs::symlink("../packages/app", root.join("node_modules/app")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_isolated_workspace(&root, "run", &lock).unwrap();
        assert_eq!(
            fs::read_dir(workspace.join("node_modules/@empty"))
                .unwrap()
                .count(),
            0
        );
        assert!(
            fs::read_link(workspace.join("node_modules/app"))
                .unwrap()
                .is_relative()
        );
        let failed =
            crate::fault::during("fs.symlink#workspace.link-own-packages.create-link", || {
                prepare_isolated_workspace(&root, "run", &lock)
            });
        assert!(
            matches!(&failed, Err(WorkspaceError::Io { path, .. }) if path.ends_with("node_modules/app")),
            "{failed:?}"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A recovery whose listing of the copies fails part way stops.
    #[test]
    fn a_recovery_that_cannot_list_the_copies_stops() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let recovered = crate::fault::during(
            "fs.read_dir entry#workspace.recover-cached-workspace",
            || recover_cached_workspace(&root, &lock),
        );
        assert!(
            matches!(recovered, Err(WorkspaceError::Io { .. })),
            "{recovered:?}"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A reused artifact that cannot be copied into the new copy, a file or
    /// a directory of them, stops the preparation; and a staging copy that
    /// cannot be cleared away after that stops it with that error.
    #[test]
    fn a_reused_artifact_that_cannot_be_copied_stops_the_preparation() {
        for (reused, clear) in [
            ("out.js", ""),
            ("build", ""),
            (
                "out.js",
                "fs.create_dir_all#workspace.prepare-cached-workspace-with-operations.remove-stored-tree-deferred-2",
            ),
        ] {
            let root = project();
            let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
            let first = prepare_cached_workspace(&root, &lock, &[]).unwrap();
            fs::create_dir_all(first.join("build")).unwrap();
            fs::write(first.join("build/output.js"), "instrumented").unwrap();
            fs::write(first.join("out.js"), "instrumented").unwrap();
            let reuse = [PathBuf::from(reused)];
            let mut counting = FaultOperations {
                copy_count: 0,
                fail_copy_at: None,
                rename_count: 0,
                fail_rename_at: None,
            };
            prepare_cached_workspace_with_operations(&root, &lock, &reuse, &mut counting).unwrap();
            let mut failing = FaultOperations {
                copy_count: 0,
                fail_copy_at: Some(counting.copy_count),
                rename_count: 0,
                fail_rename_at: None,
            };
            let failed = crate::fault::during(clear, || {
                prepare_cached_workspace_with_operations(&root, &lock, &reuse, &mut failing)
            });
            match failed {
                Err(WorkspaceError::Io { source, .. }) if clear.is_empty() => {
                    assert_eq!(source.kind(), io::ErrorKind::StorageFull, "{reused}");
                }
                Err(WorkspaceError::Lifecycle(_)) if !clear.is_empty() => {}
                other => panic!("{reused} {clear}: {other:?}"),
            }
            lock.release().unwrap();
            crate::lifecycle::sweep_trash(&root).unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Writing back stops at a file it cannot look at or read, whichever
    /// language's command wrote it; a file that is no UTF-8 text is copied
    /// as it is.
    #[test]
    fn writeback_stops_at_a_file_it_cannot_read() {
        for (kind, fault) in [
            (
                CommandOutputs::Go,
                "fs.symlink_metadata#workspace.walk-output-files.symlink-metadata",
            ),
            (
                CommandOutputs::Go,
                "fs.metadata#workspace.naming-the-project.metadata",
            ),
            (
                CommandOutputs::Go,
                "fs.read#workspace.naming-the-project.read",
            ),
            (CommandOutputs::Go, "fs.read#workspace.links-the-go-runtime"),
            (CommandOutputs::Php, "fs.read#workspace.of-the-php-copy"),
            (
                CommandOutputs::JavaScript,
                "fs.read#workspace.built-from-instrumented-source",
            ),
        ] {
            let (root, workspace) = writeback_fixture("unreadable");
            let baseline = workspace_output_baseline(&workspace).unwrap();
            fs::write(workspace.join("report.txt"), "written").unwrap();
            let synced = crate::fault::during(fault, || {
                sync_outputs_of(kind, &root, &workspace, &baseline, &BTreeSet::new())
            });
            assert!(
                matches!(&synced, Err(WorkspaceError::Io { path, .. }) if path.ends_with("report.txt")),
                "{fault}: {synced:?}"
            );
            fs::remove_dir_all(root.parent().unwrap()).unwrap();
        }
        let (root, workspace) = writeback_fixture("not-utf8");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::write(workspace.join("latin1.txt"), b"caf\xe9").unwrap();
        sync_outputs_of(
            CommandOutputs::Go,
            &root,
            &workspace,
            &baseline,
            &BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(fs::read(root.join("latin1.txt")).unwrap(), b"caf\xe9");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// What Dart's and Flutter's tools keep for themselves stays in the copy,
    /// and so does what is in the project already. A report somebody writes to
    /// `build` does not, nor what is in the `build` of something else.
    #[test]
    fn what_dart_s_tools_keep_stays_in_the_copy() {
        let (root, workspace) = writeback_fixture("dart");
        let baseline = workspace_output_baseline(&workspace).unwrap();
        fs::write(root.join("same.g.dart"), "1").unwrap();
        fs::write(root.join("same.bin"), b"\xff").unwrap();
        // One that says where it is.
        let place = |at: &Path| format!("sdk={}\n", at.join("sdk").display());
        fs::write(root.join("same.properties"), place(&root)).unwrap();
        fs::write(workspace.join("same.properties"), place(&workspace)).unwrap();
        for (file, text) in [
            ("a/pubspec.yaml", b"name: a".as_slice()),
            ("a/pubspec.lock", b"1"),
            ("a/.dart_tool/kept", b"1"),
            ("a/build/app/kept", b"1"),
            ("a/build/.last_build_id", b"1"),
            ("a/build/some/a.dill", b"1"),
            ("a/build/report/kept.html", b"1"),
            ("b/build/app/other", b"1"),
            ("same.g.dart", b"1"),
            ("same.bin", b"\xff"),
        ] {
            let path = workspace.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let none = BTreeSet::new();
        let kind = CommandOutputs::Dart;
        let sync = sync_outputs_of(kind, &root, &workspace, &baseline, &none).unwrap();
        let synced = [
            "a/build/report/kept.html",
            "a/pubspec.yaml",
            "b/build/app/other",
        ];
        assert_eq!(sync.synced_paths, synced.map(PathBuf::from));
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// Text that names no copy is not renamed.
    #[test]
    fn text_naming_no_copy_is_not_renamed() {
        let places = [("/tmp/copy".to_owned(), "/home/project".to_owned())];
        assert_eq!(project_named("nothing here", &places), None);
        assert_eq!(project_named("/tmp/copy-old", &places), None);
    }

    /// Each spelling is renamed wherever it comes, and the longest one where
    /// one is part of another.
    #[test]
    fn every_spelling_of_the_copy_is_renamed_wherever_it_is() {
        let places = [
            ("\\/tmp\\/copy", "\\/home\\/me"),
            ("/tmp/copy", "/home/me"),
            ("tmp/copy", "home/me"),
        ]
        .map(|(copy, project)| (copy.to_owned(), project.to_owned()));
        assert_eq!(
            project_named(
                "/tmp/copy/a tmp/copy-b \\/tmp\\/copy /tmp/copy_c /tmp/copy tmp/copy:3",
                &places,
            )
            .as_deref(),
            Some("/home/me/a tmp/copy-b \\/home\\/me /tmp/copy_c /home/me home/me:3")
        );
    }

    /// The workspace repository is best effort: a git that cannot start
    /// hides nothing.
    #[test]
    fn a_workspace_repository_git_cannot_reach_is_left_as_it_is() {
        let (root, workspace) = writeback_fixture("git-unreachable");
        committed(&root, "main");
        mirrored(&root, &workspace).unwrap();
        crate::fault::during("git", || {
            hide_rewritten_files(&workspace, &["src/app.ts".to_owned()]);
        });
        assert_eq!(git(&workspace, &["ls-files", "-v"]), "H src/app.ts");
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// A copy in a directory of the caller's: of nothing there is none.
    #[test]
    fn a_copy_into_a_directory_says_what_it_could_not_read() {
        let project = project();
        let to = project.join("to");
        let asked = Asked::default();
        assert!(copy_into(Path::new("/"), &to, asked).is_err());
        assert!(copy_into(&project.join("gone"), &to, asked).is_err());
        fs::remove_dir_all(&project).unwrap();
    }

    /// A scan that finds sources the way Git lists them, as Tailwind's does,
    /// starting inside the copy, finds the copied sources: the store's own
    /// `*` hid every one. Git, from the project, still sees none of the store.
    #[test]
    fn a_scan_from_inside_the_copy_finds_its_sources() {
        let root = project();
        fs::create_dir_all(root.join(".git")).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let scanned = ignore::WalkBuilder::new(&workspace)
            .build()
            .flatten()
            .map(|entry| entry.into_path())
            .collect::<Vec<_>>();
        assert!(
            scanned.contains(&workspace.join("src/index.js")),
            "{scanned:?}"
        );
        let listed = ignore::WalkBuilder::new(&root)
            .hidden(false)
            .build()
            .flatten()
            .map(|entry| entry.into_path())
            .filter(|path| path.starts_with(root.join(".supercov")))
            .collect::<Vec<_>>();
        assert_eq!(listed, [root.join(".supercov")], "{listed:?}");
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// Pruning stops at an entry of the copy it cannot read.
    #[test]
    fn pruning_stops_at_an_entry_it_cannot_read() {
        let root = project();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let workspace = prepare_cached_workspace(&root, &lock, &[]).unwrap();
        let pruned = crate::fault::during(
            "fs.read_dir entry#workspace.prune-cached-workspace-sources.read-dir",
            || prune_cached_workspace_sources(&root, &workspace),
        );
        assert!(
            matches!(pruned, Err(WorkspaceError::Io { .. })),
            "{pruned:?}"
        );
        lock.release().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    /// A repository installed by pnpm whose package `own` is tested with two
    /// that use it: `helper`, beside it, and `third`, from npm. `fifth` and
    /// `other` are the ones that do not.
    #[cfg(unix)]
    fn repository() -> crate::test_directory::TestDirectory {
        let tree = std::env::temp_dir().join(format!("supercov-repository-{}", unique()));
        fs::create_dir(&tree).unwrap();
        let tree = crate::test_directory::TestDirectory::adopt(fs::canonicalize(tree).unwrap());
        for file in [
            ".git/HEAD",
            "tsconfig.base.json",
            "node_modules/.pnpm/third@1/node_modules/third/index.js",
            "node_modules/.pnpm/third@1/node_modules/third/bin.js",
            "node_modules/.pnpm/fifth@1/node_modules/fifth/index.js",
            "node_modules/.pnpm/node.txt",
            "packages/own/src/index.js",
            "packages/own/dist/index.js",
            "packages/helper/index.js",
            "packages/helper/dist/index.js",
            "packages/helper/coverage/large.json",
            "packages/helper/.git/HEAD",
            "packages/other/index.js",
        ] {
            fs::create_dir_all(tree.join(file).parent().unwrap()).unwrap();
            fs::write(tree.join(file), "as it was").unwrap();
        }
        for (package, manifest) in [
            ("own", r#"{"main": "src/index.js"}"#),
            ("helper", "{}"),
            ("other", "{}"),
        ] {
            let manifest_path = tree.join("packages").join(package).join("package.json");
            fs::write(manifest_path, manifest).unwrap();
        }
        let store = "../../../node_modules/.pnpm";
        for (link, to) in [
            ("node_modules/own", "../packages/own".into()),
            (
                "node_modules/third",
                ".pnpm/third@1/node_modules/third".into(),
            ),
            (
                "node_modules/fifth",
                ".pnpm/fifth@1/node_modules/fifth".into(),
            ),
            (
                "node_modules/.pnpm/third@1/node_modules/own",
                "../../../../packages/own".into(),
            ),
            (
                "node_modules/.pnpm/node_modules/own",
                "../../../packages/own".into(),
            ),
            (
                "node_modules/.pnpm/node_modules/fifth",
                "../fifth@1/node_modules/fifth".into(),
            ),
            ("node_modules/.bin/third", "../third/bin.js".into()),
            ("node_modules/.bin/fifth", "../fifth/index.js".into()),
            (
                "packages/own/node_modules/third",
                format!("{store}/third@1/node_modules/third"),
            ),
            (
                "packages/own/node_modules/fifth",
                format!("{store}/fifth@1/node_modules/fifth"),
            ),
            ("packages/own/node_modules/helper", "../../helper".into()),
            (
                "packages/own/node_modules/.bin/third",
                "../third/bin.js".into(),
            ),
            (
                "packages/own/node_modules/.bin/fifth",
                "../fifth/index.js".into(),
            ),
            ("packages/helper/node_modules/own", "../../own".into()),
            ("packages/helper/beside", "../other".into()),
            ("packages/helper/outside", "../../../outside".into()),
        ] {
            let link = tree.join(link);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink::<String, _>(to, link).unwrap();
        }
        tree
    }

    #[cfg(unix)]
    fn text_of(link: &Path) -> String {
        let text = std::fs::read_link(link);
        text.map_or_else(|_| "no link".into(), |text| text.display().to_string())
    }

    #[cfg(unix)]
    fn link_in(tree: &Path, at: &str, to: &str) {
        let at = tree.join(at);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, at).unwrap();
    }

    #[cfg(unix)]
    fn file_in(tree: &Path, at: &str) {
        let at = tree.join(at);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, "as it was").unwrap();
    }

    /// Everything in `directory`, by its path: what a link says, what a file
    /// holds.
    #[cfg(unix)]
    fn laid_out(directory: &Path) -> BTreeMap<PathBuf, String> {
        let mut found = BTreeMap::new();
        let mut directories = vec![directory.to_owned()];
        while let Some(at) = directories.pop() {
            for entry in fs::read_dir(&at).unwrap() {
                let path = entry.unwrap().path();
                let what = if let Ok(text) = fs::read_link(&path) {
                    format!("-> {}", text.display())
                } else if path.is_dir() {
                    directories.push(path.clone());
                    "a directory".into()
                } else {
                    fs::read_to_string(&path).unwrap()
                };
                found.insert(path.strip_prefix(directory).unwrap().to_owned(), what);
            }
        }
        found
    }

    /// Which file is at `path`, and when it was made: one that was made anew is
    /// another.
    #[cfg(unix)]
    fn made(path: &Path) -> (u64, i64, i64) {
        use std::os::unix::fs::MetadataExt;
        let there = fs::symlink_metadata(path).unwrap();
        (there.ino(), there.ctime(), there.ctime_nsec())
    }

    /// [`repository`] with every kind of entry a `node_modules` and a store
    /// have, and what lays out copy `number` of its package `own` in it: the
    /// tree around the copy.
    #[cfg(unix)]
    fn repository_of_each_kind() -> (
        crate::test_directory::TestDirectory,
        impl Fn(usize, &str) -> PathBuf,
    ) {
        let tree = repository();
        for file in [
            "node_modules/.modules.yaml",
            "node_modules/@s/real/index.js",
            "node_modules/.pnpm/node_modules/real/index.js",
            "node_modules/.pnpm/node_modules/.bin/tool",
            "node_modules/.bin/biome",
        ] {
            file_in(&tree, file);
        }
        link_in(
            &tree,
            "node_modules/@s/third",
            "../.pnpm/third@1/node_modules/third",
        );
        link_in(
            &tree,
            "node_modules/.pnpm/node_modules/@s/fifth",
            "../../fifth@1/node_modules/fifth",
        );
        let root = tree.join("packages/own");
        let copy = move |number: usize, fault: &str| {
            let command = ["npx", "vitest"].map(String::from);
            // Two changes within one tick of the clock look like one.
            let _ = fs::remove_file(root.join(".supercov/cache/own-dependents.json"));
            let beside = Beside::of(&root, &command);
            let container = root.join(".supercov/workspaces");
            let around = container.join(copy_directory_name(number)).join("tree");
            let workspace = around.join("packages/own");
            fs::create_dir_all(&workspace).unwrap();
            crate::fault::during(fault, || {
                link_repository_around(&root, &workspace, &beside, &mut OrdinaryCopyOperations)
            });
            around
        };
        (tree, copy)
    }

    /// Around a package's copy the links of the last run are corrected, also
    /// where it was killed and has cleared nothing: they end as those around a
    /// copy that is the first one.
    #[cfg(unix)]
    #[test]
    fn what_the_last_run_left_around_a_copy_is_corrected() {
        type Change = (&'static str, fn(&Path, &Path));
        let changes: [Change; 9] = [
            ("nothing", |_, _| {}),
            ("a package was installed", |tree, _| {
                file_in(
                    tree,
                    "node_modules/.pnpm/sixth@1/node_modules/sixth/index.js",
                );
                link_in(
                    tree,
                    "node_modules/.pnpm/node_modules/sixth",
                    "../sixth@1/node_modules/sixth",
                );
                link_in(
                    tree,
                    "node_modules/sixth",
                    ".pnpm/sixth@1/node_modules/sixth",
                );
            }),
            ("a package was removed", |tree, _| {
                fs::remove_dir_all(tree.join("node_modules/.pnpm/fifth@1")).unwrap();
                for link in [
                    "node_modules/fifth",
                    "node_modules/.bin/fifth",
                    "node_modules/.pnpm/node_modules/fifth",
                    "node_modules/.pnpm/node_modules/@s/fifth",
                    "packages/own/node_modules/fifth",
                ] {
                    fs::remove_file(tree.join(link)).unwrap();
                }
            }),
            ("a package has another version", |tree, _| {
                let store = tree.join("node_modules/.pnpm");
                fs::rename(store.join("third@1"), store.join("third@2")).unwrap();
                for link in [
                    "node_modules/third",
                    "node_modules/@s/third",
                    "packages/own/node_modules/third",
                ] {
                    let link = tree.join(link);
                    let text = text_of(&link).replace("third@1", "third@2");
                    fs::remove_file(&link).unwrap();
                    std::os::unix::fs::symlink(text, link).unwrap();
                }
            }),
            (
                "a package that uses it through another was installed",
                |tree, _| {
                    let store = "node_modules/.pnpm/seventh@1/node_modules";
                    file_in(tree, &format!("{store}/seventh/index.js"));
                    link_in(
                        tree,
                        &format!("{store}/third"),
                        "../../third@2/node_modules/third",
                    );
                    link_in(
                        tree,
                        "packages/own/node_modules/seventh",
                        "../../../node_modules/.pnpm/seventh@1/node_modules/seventh",
                    );
                },
            ),
            ("a test wrote in them", |_, around| {
                for file in [
                    "left.js",
                    ".own.left/index.js",
                    "node_modules/.vite/deps.js",
                    "node_modules/@s/left.js",
                    "node_modules/.pnpm/left/index.js",
                    "node_modules/.pnpm/node_modules/left.js",
                    "node_modules/.pnpm/third@2/node_modules/third/left.js",
                    "packages/left/index.js",
                ] {
                    file_in(around, file);
                }
                fs::remove_file(around.join("node_modules/sixth")).unwrap();
                file_in(around, "node_modules/sixth/index.js");
                fs::remove_file(around.join("packages/other")).unwrap();
                link_in(around, "packages/other", "own");
            }),
            ("only a package beside it uses it", |tree, _| {
                fs::remove_file(tree.join("packages/own/node_modules/third")).unwrap();
                fs::remove_file(tree.join("packages/own/node_modules/seventh")).unwrap();
            }),
            ("nothing uses it", |tree, _| {
                fs::remove_file(tree.join("packages/own/node_modules/helper")).unwrap();
            }),
            ("nothing is installed", |tree, _| {
                fs::remove_dir_all(tree.join("node_modules")).unwrap();
            }),
        ];
        for killed in [false, true] {
            let (tree, copy) = repository_of_each_kind();
            let around = copy(1, "");
            for (change, make) in changes {
                let links = ["node_modules/.pnpm/node.txt", "node_modules/.modules.yaml"];
                let before = links.map(|link| made(&around.join(link)));
                make(&tree, &around);
                if !killed {
                    let root = tree.join("packages/own");
                    clear_around(&root, &around.join("packages/own"));
                    let left = laid_out(&around);
                    let elsewhere = |path: &&PathBuf| {
                        !path.starts_with("node_modules") && !path.starts_with("packages/own")
                    };
                    let left = left.keys().filter(elsewhere).collect::<Vec<_>>();
                    assert_eq!(left, [Path::new("packages")], "{change}");
                }
                copy(1, "");
                let kept = laid_out(&around);
                let whole = kept.contains_key(Path::new("node_modules/.pnpm/node.txt"));
                assert_eq!(
                    whole,
                    !change.starts_with("nothing ") && !change.starts_with("only")
                );
                if whole {
                    assert_eq!(
                        links.map(|link| made(&around.join(link))),
                        before,
                        "{change}"
                    );
                }
                assert_eq!(kept, laid_out(&copy(2, "")), "{change}, killed: {killed}");
                let _ =
                    fs::remove_dir_all(tree.join("packages/own/.supercov/workspaces/workspace-2"));
            }
        }
    }

    /// One that cannot be corrected, as it holds what nobody may remove, is
    /// moved away as a whole and made anew.
    #[cfg(unix)]
    #[test]
    fn a_directory_of_links_that_cannot_be_corrected_is_made_anew() {
        let (tree, copy) = repository_of_each_kind();
        let around = copy(1, "");
        let right = laid_out(&around);
        for (site, spoiled) in [
            ("link-modules.tools", ".bin"),
            ("link-modules.done", "left"),
            ("link-tools.free", ".bin/biome"),
            ("link-tools.create-link", ".bin/fifth"),
            ("link-tools.done", ".bin/left"),
            ("link-package.scope", "@s"),
            ("link-package.scope-done", "@s/left"),
            ("link-package.create-link", "fifth"),
            ("link-package.create-link-in-copy", "third"),
            ("link-store.directory", ".pnpm"),
            ("link-store.free", ".pnpm/third@1"),
            ("link-store.create-link", ".pnpm/fifth@1"),
            ("link-store.done", ".pnpm/left"),
            ("link-shared.directory", ".pnpm/node_modules"),
            ("link-shared.tools", ".pnpm/node_modules/.bin"),
            ("link-shared.create-link", ".pnpm/node_modules/real"),
            (
                "link-shared.create-link-in-copy",
                ".pnpm/node_modules/fifth",
            ),
            ("link-shared.done", ".pnpm/node_modules/left"),
        ] {
            copy(1, "");
            let modules = around.join("node_modules");
            let spoiled = modules.join(spoiled);
            let _ = fs::remove_file(&spoiled).or_else(|_| fs::remove_dir_all(&spoiled));
            fs::write(&spoiled, "").unwrap();
            let before = made(&modules);
            let fault = format!("fs.remove_file#workspace.{site},fs.remove_dir#workspace.{site}");
            copy(1, &fault);
            assert_ne!(made(&modules).0, before.0, "{site}");
            assert_eq!(laid_out(&around), right, "{site}");
        }
        // So is one that lies in what cannot be read, and each with a scope or
        // tools that cannot.
        for fault in [
            "fs.open#workspace.link-shared.open",
            "fs.open#workspace.link-shared.open@2",
            "fs.read_dir#workspace.link-tools.read-dir",
        ] {
            copy(1, "");
            let before = made(&around.join("node_modules"));
            copy(1, fault);
            assert_ne!(made(&around.join("node_modules")).0, before.0, "{fault}");
            assert_eq!(laid_out(&around), right, "{fault}");
        }
        // Where that is not possible either, and for a package in place of
        // which something is that stays, it is the checkout's.
        for (fault, spoiled, linked) in [
            (
                "fs.remove_file#workspace.link-modules.done,\
                 fs.remove_dir#workspace.link-modules.done,\
                 fs.rename#workspace.link-modules.anew",
                "node_modules/left",
                "node_modules",
            ),
            (
                "fs.remove_file#workspace.around.remove,\
                 fs.remove_dir#workspace.around.remove",
                "packages/helper",
                "packages/helper",
            ),
        ] {
            copy(1, "");
            let spoiled = around.join(spoiled);
            let _ = fs::remove_dir_all(&spoiled);
            fs::write(&spoiled, "").unwrap();
            // Written down, it goes before anything is laid out.
            fs::remove_file(around.with_file_name(UNFOLDED_RECORD)).unwrap();
            copy(1, fault);
            assert_eq!(
                text_of(&around.join(linked)),
                tree.join(linked).display().to_string()
            );
            copy(1, "");
            assert_eq!(laid_out(&around), right);
        }
        // What this run has beside the copy, and what cannot be listed or
        // removed there, stays.
        let ahead = around.join("packages/.own.runtime");
        fs::write(&ahead, "").unwrap();
        copy(1, "");
        fs::remove_file(ahead).unwrap();
        for site in [
            "read_dir#workspace.around.read-dir",
            "remove_file#workspace.around.left",
        ] {
            fs::write(around.join("packages/left"), "").unwrap();
            copy(1, &format!("fs.{site},fs.remove_dir#workspace.around.left"));
            assert!(around.join("packages/left").exists(), "{site}");
        }
        copy(1, "");
        assert_eq!(laid_out(&around), right);
    }

    /// The `node_modules` of the copy that a run replaces becomes the new
    /// copy's, corrected.
    #[cfg(unix)]
    #[test]
    fn the_last_copys_dependencies_are_the_next_ones() {
        let (tree, _) = repository_of_each_kind();
        // One from npm that is not in the store and uses `own` as well.
        file_in(&tree, "node_modules/seventh/index.js");
        let manifest = r#"{"peerDependencies": {"own": "1"}}"#;
        fs::write(tree.join("node_modules/seventh/package.json"), manifest).unwrap();
        // One in the store that uses `own` only through another.
        let eighth = "node_modules/.pnpm/eighth@1/node_modules";
        file_in(&tree, &format!("{eighth}/eighth/index.js"));
        link_in(
            &tree,
            &format!("{eighth}/third"),
            "../../third@1/node_modules/third",
        );
        // What SvelteKit makes there, one that is gone, and a tool that is a
        // script or leads out of it.
        file_in(&tree, "node_modules/$app/tsconfig.json");
        file_in(&tree, "node_modules/.bin/script");
        link_in(&tree, "node_modules/gone", "../packages/gone");
        link_in(
            &tree,
            "node_modules/.bin/out",
            "../../packages/other/index.js",
        );
        let container = tree.join(".supercov/workspaces");
        let at = container.join(".tree.dependencies");
        let next = |last: &str, fault: &str| {
            let last = container.join(last).join("tree");
            fs::create_dir_all(&last).unwrap();
            let _ = fs::remove_file(tree.join(".supercov/cache/own-dependents.json"));
            let beside = Beside::of(&tree, &[]);
            let own = crate::fault::during(fault, || {
                link_dependencies(&tree, &beside, Some(&last), &at)
            })?
            .unwrap();
            let modules = last.join("node_modules");
            let taken = !modules.exists();
            let _ = fs::remove_dir_all(&modules);
            fs::rename(&at, &modules).unwrap();
            link_own_packages(&last, &own, |_| true)?;
            Ok::<_, WorkspaceError>((modules, taken))
        };
        let (right, _) = next("fresh", "").unwrap();
        let right = laid_out(&right);
        assert_eq!(right[Path::new("own")], "-> ../packages/own");
        assert_eq!(right[Path::new("seventh")], "a directory");
        assert_eq!(right[Path::new("$app")], "a directory");
        assert_eq!(right[Path::new(".pnpm/eighth@1")], "a directory");
        // Where neither can be linked whole, each is where it is installed.
        let (entries, _) = next("entries", "directory-clone,fs.hard_link=99").unwrap();
        for name in ["seventh", "$app"] {
            let installed = tree.join("node_modules").join(name);
            assert_eq!(text_of(&entries.join(name)), installed.to_str().unwrap());
        }
        let (modules, _) = next("workspace", "").unwrap();
        let link = modules.join(".modules.yaml");
        let before = (made(&modules).0, made(&link));
        let (_, taken) = next("workspace", "").unwrap();
        assert!(taken);
        assert_eq!((made(&modules).0, made(&link)), before);
        assert_eq!(laid_out(&modules), right);
        for (site, spoiled) in [
            ("link-package.free-own", "own"),
            ("link-package.free-whole", "seventh"),
            ("link-modules.free-generated", "$app"),
            ("link-shared.free-own", ".pnpm/node_modules/own"),
        ] {
            let spoiled = modules.join(spoiled);
            let _ = fs::remove_file(&spoiled).or_else(|_| fs::remove_dir_all(&spoiled));
            fs::write(&spoiled, "").unwrap();
            let before = made(&modules);
            let fault = format!("fs.remove_file#workspace.{site},fs.remove_dir#workspace.{site}");
            next("workspace", &fault).unwrap();
            assert_ne!(made(&modules).0, before.0, "{site}");
            assert_eq!(laid_out(&modules), right, "{site}");
        }
        // One that cannot be taken stays where it is, and goes with its copy.
        let stays = "fs.rename#workspace.link-dependencies.take-the-last";
        let (_, taken) = next("workspace", stays).unwrap();
        assert!(!taken);
        assert_eq!(laid_out(&modules), right);
        // One that can be neither corrected nor moved away stops the copy.
        fs::write(modules.join("left"), "").unwrap();
        let fault = [
            "fs.remove_file#workspace.link-modules.done",
            "fs.remove_dir#workspace.link-modules.done",
            "fs.rename#workspace.link-modules.anew",
        ];
        assert!(next("workspace", &fault.join(",")).is_err());
    }

    /// A package that a project's tests load, and that uses the project, finds
    /// the project's copy: it has a copy too, where it would be in the
    /// repository.
    #[cfg(unix)]
    #[test]
    fn a_package_that_uses_the_project_is_copied_with_it() {
        let tree = repository();
        let root = tree.join("packages/own");
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        for again in [false, true] {
            let copy = timed(&root, &lock, &NOTHING).unwrap();
            let workspace = &copy.workspace;
            let around = workspace.join("../..");
            assert_eq!(
                copy.beside,
                [Whole {
                    package: tree.join("packages/helper"),
                    copy: workspace.parent().unwrap().join("helper"),
                }],
                "{again}"
            );
            // Each that uses it leads to the copy, each other to the checkout.
            let own = fs::canonicalize(workspace).unwrap();
            for link in [
                "node_modules/own",
                "node_modules/.pnpm/third@1/node_modules/own",
                "packages/helper/node_modules/own",
            ] {
                assert_eq!(fs::canonicalize(around.join(link)).unwrap(), own, "{link}");
            }
            for (from, link) in [
                (workspace.as_path(), "node_modules/fifth"),
                (workspace.as_path(), "node_modules/.bin/fifth"),
                (around.as_path(), "node_modules/fifth"),
                (around.as_path(), "node_modules/.bin/fifth"),
                (around.as_path(), "node_modules/.pnpm/fifth@1"),
                (around.as_path(), "node_modules/.pnpm/node.txt"),
                (around.as_path(), "packages/other"),
                (around.as_path(), "packages/helper/coverage"),
                (around.as_path(), "packages/helper/outside"),
                (around.as_path(), "tsconfig.base.json"),
            ] {
                let there = if from == workspace { &root } else { &*tree };
                assert_eq!(
                    text_of(&from.join(link)),
                    there.join(link).to_str().unwrap()
                );
            }
            for (link, text) in [
                (
                    "third",
                    "../../../node_modules/.pnpm/third@1/node_modules/third",
                ),
                ("helper", "../../helper"),
                // A tool of one of them starts what is in the copy.
                (".bin/third", "../third/bin.js"),
            ] {
                assert_eq!(text_of(&workspace.join("node_modules").join(link)), text);
            }
            assert_eq!(
                text_of(&around.join("node_modules/.bin/third")),
                "../third/bin.js"
            );
            let helper = around.join("packages/helper");
            assert_eq!(text_of(&helper.join("beside")), "../other");
            assert!(helper.join("dist/index.js").is_file());
            assert!(!helper.join(".git").exists());
            // What a test writes in either stays in the copy.
            fs::write(helper.join("index.js"), "changed").unwrap();
            let original = fs::read_to_string(tree.join("packages/helper/index.js"));
            assert_eq!(original.unwrap(), "as it was");
        }
        lock.release().unwrap();
    }

    /// A package that others enter by what it builds as well as by its source,
    /// where the command builds nothing: the copy has the checkout's build. One
    /// that cannot be read or copied stops it.
    #[cfg(unix)]
    #[test]
    fn a_build_that_is_imported_beside_the_source_is_in_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let tree = repository();
        let root = tree.join("packages/own");
        let manifest = r#"{"exports": {".": "./src/index.js", "./built": "./dist/index.js"}}"#;
        fs::write(root.join("package.json"), manifest).unwrap();
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let copy = timed(&root, &lock, &NOTHING).unwrap();
        let built = copy.workspace.join("dist/index.js");
        assert!(fs::symlink_metadata(built).unwrap().is_file());
        for closed in ["dist", "dist/index.js"] {
            let mode = |mode: u32| {
                fs::set_permissions(root.join(closed), fs::Permissions::from_mode(mode)).unwrap();
            };
            mode(0o000);
            let copy = timed(&root, &lock, &NOTHING);
            mode(0o755);
            assert!(matches!(copy, Err(WorkspaceError::Io { .. })), "{closed}");
        }
        // A package whose copy is gone can neither be looked at nor synced.
        let copy = timed(&root, &lock, &NOTHING).unwrap();
        let baseline = output_baseline_of(&copy.workspace, copy.beside.clone()).unwrap();
        fs::remove_dir_all(&copy.beside[0].copy).unwrap();
        let nothing = BTreeSet::new();
        assert!(sync_command_outputs(&root, &copy.workspace, &baseline, &nothing).is_err());
        assert!(output_baseline_of(&copy.workspace, copy.beside).is_err());
        lock.release().unwrap();
    }

    /// A link of a package that leads to something else in its repository leads
    /// there from the copy too: a configuration that the packages share.
    #[cfg(unix)]
    #[test]
    fn a_link_that_stays_in_the_repository_is_in_the_copy_of_a_package() {
        let tree = repository();
        let elsewhere = repository();
        let root = tree.join("packages/own");
        let link = |link: &str, to: &str| {
            std::os::unix::fs::symlink(to, tree.join("packages").join(link)).unwrap();
        };
        link("far", elsewhere.to_str().unwrap());
        let shared = "../../tsconfig.base.json";
        let absolute = tree.join("tsconfig.base.json").display().to_string();
        let links = [
            ("base.json", shared, shared),
            ("absolute.json", &absolute, shared),
            ("beside", "../other", "../other"),
            ("gone.json", "../../gone.json", "../../gone.json"),
            // It leads out of the repository, by itself or through another.
            ("far.json", "../far/tsconfig.base.json", "no link"),
            ("outside", "../../../outside", "no link"),
        ];
        for (name, to, _) in links {
            link(&format!("own/{name}"), to);
        }
        let mut lock = ProjectLock::acquire(&root, "run", "now").unwrap();
        let copy = timed(&root, &lock, &NOTHING).unwrap().workspace;
        for (name, _, text) in links {
            assert_eq!(text_of(&copy.join(name)), text, "{name}");
        }
        let read = fs::read_to_string(copy.join("absolute.json"));
        assert_eq!(read.unwrap(), "as it was");
        let fault = "fs.symlink#workspace.walk.link-around";
        let copy = crate::fault::during(fault, || timed(&root, &lock, &NOTHING));
        assert!(matches!(copy, Err(WorkspaceError::Io { .. })));
        lock.release().unwrap();
    }

    /// What is around a copy is a help: a step of it that fails leaves a link
    /// to the checkout, as each package has that does not use the project.
    #[cfg(unix)]
    #[test]
    fn a_package_that_cannot_be_copied_is_the_checkouts() {
        let tree = repository();
        let root = tree.join("packages/own");
        // One that is in a directory of its own.
        for (link, to) in [
            ("packages/own/node_modules/kit", "../../../tools/kit"),
            ("tools/kit/node_modules/own", "../../../packages/own"),
        ] {
            fs::create_dir_all(tree.join(link).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, tree.join(link)).unwrap();
        }
        fs::write(tree.join("tools/kit/package.json"), "{}").unwrap();
        let command = ["npx", "vitest"].map(String::from);
        let beside = Beside::of(&root, &command);
        let copy = |fault: &str| {
            // As a run's copy lies: `.supercov/workspaces/<copy>/<tree>/<project>`.
            let made = root.join(".supercov/workspaces/workspace");
            let _ = fs::remove_dir_all(&made);
            let workspace = made.join("tree/packages/own");
            fs::create_dir_all(&workspace).unwrap();
            let whole = crate::fault::during(fault, || {
                link_repository_around(&root, &workspace, &beside, &mut OrdinaryCopyOperations)
            });
            (made.join("tree"), whole.len())
        };
        let (around, whole) = copy("");
        assert_eq!(whole, 2);
        assert_eq!(text_of(&around.join("node_modules")), "no link");
        assert_eq!(text_of(&around.join("tools")), "no link");
        for (fault, left) in [
            ("fs.write#workspace.record-unfolded", "packages/helper"),
            ("fs.create_dir#workspace.around.create-dir", "tools"),
            (
                "fs.create_dir_all#workspace.link-modules.directory",
                "node_modules",
            ),
            (
                "fs.read_dir#workspace.link-modules.read-dir",
                "node_modules",
            ),
            (
                "fs.create_dir_all#workspace.link-modules.tools",
                "node_modules",
            ),
            (
                "fs.create_dir_all#workspace.link-store.directory",
                "node_modules",
            ),
            ("fs.read_dir#workspace.link-store.read-dir", "node_modules"),
            (
                "fs.create_dir_all#workspace.link-shared.directory",
                "node_modules",
            ),
            ("fs.read_dir#workspace.link-shared.read-dir", "node_modules"),
            (
                "fs.symlink#workspace.link-shared.create-link-in-copy",
                "node_modules",
            ),
            (
                "fs.symlink#workspace.link-store.create-link",
                "node_modules",
            ),
            (
                "fs.read_link#workspace.link-package.read-link",
                "node_modules",
            ),
            (
                "fs.symlink#workspace.link-package.create-link",
                "node_modules",
            ),
            (
                "fs.symlink#workspace.link-package.create-link-in-copy",
                "node_modules",
            ),
            (
                "fs.create_dir_all#workspace.walk.create-dir-all",
                "packages/helper",
            ),
            ("fs.symlink#workspace.walk.link-output", "packages/helper"),
            ("fs.symlink#workspace.walk.link-out", "packages/helper"),
            ("fs.copy@1", "packages/helper"),
        ] {
            let (around, whole) = copy(fault);
            assert_eq!(
                text_of(&around.join(left)),
                tree.join(left).to_str().unwrap(),
                "{fault}"
            );
            let copied = if left == "node_modules" { 2 } else { 1 };
            assert_eq!(whole, copied, "{fault}");
        }
        // One that was a directory when it was found, and is a link by now.
        fs::rename(tree.join("tools"), tree.join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", tree.join("tools")).unwrap();
        let (around, whole) = copy("");
        assert_eq!(whole, 1);
        assert_eq!(
            text_of(&around.join("tools")),
            tree.join("tools").to_str().unwrap()
        );
        fs::remove_file(tree.join("tools")).unwrap();
        fs::rename(tree.join("moved"), tree.join("tools")).unwrap();
        // Another checkout has no copy, whatever it uses.
        fs::remove_dir_all(tree.join("packages/helper/.git")).unwrap();
        let text = "gitdir: /repository/.git/worktrees/helper\n";
        fs::write(tree.join("packages/helper/.git"), text).unwrap();
        let (around, whole) = copy("");
        assert_eq!(whole, 1);
        assert_eq!(
            text_of(&around.join("packages/helper")),
            tree.join("packages/helper").to_str().unwrap()
        );
    }

    /// The `node_modules` of a run at the repository's root, with the npm
    /// package that uses one of its packages: `own` is linked last, to its
    /// copy.
    #[cfg(unix)]
    #[test]
    fn a_store_leads_to_the_copy_of_each_of_the_repositorys_packages() {
        let tree = repository();
        fs::create_dir_all(tree.join("node_modules/@s")).unwrap();
        fs::create_dir_all(tree.join("node_modules/@s/fourth")).unwrap();
        let third = tree.join("node_modules/.pnpm/third@1/node_modules/third");
        std::os::unix::fs::symlink(third, tree.join("node_modules/@s/third")).unwrap();
        let beside = Beside::of(&tree, &[]);
        let elsewhere = repository();
        let made = elsewhere.join("made");
        let link = |fault: &str| {
            let _ = fs::remove_dir_all(&made);
            crate::fault::during(fault, || link_dependencies(&tree, &beside, None, &made))
        };
        let mut own = link("").unwrap().unwrap();
        own.sort_by(|left, right| left.link.cmp(&right.link));
        let own = own
            .iter()
            .map(|own| {
                assert_eq!(own.entry, tree.join("node_modules").join(&own.link));
                (own.link.to_str().unwrap(), own.local.to_str().unwrap())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            own,
            [
                (".pnpm/node_modules/own", "packages/own"),
                (".pnpm/third@1/node_modules/own", "packages/own"),
                ("own", "packages/own"),
            ]
        );
        assert_eq!(
            text_of(&made.join("@s/third")),
            "../.pnpm/third@1/node_modules/third"
        );
        assert_eq!(text_of(&made.join(".bin/third")), "../third/bin.js");
        assert!(!made.join(".pnpm/third@1/node_modules/own").exists());
        // The files of what it has whole are the checkout's own, by link or
        // clone, and one that can be neither is linked as it is.
        let kept = link("directory-clone,fs.create_dir#workspace.link.create-dir").unwrap();
        assert_eq!(kept.map(|own| own.len()), Some(2));
        for fault in [
            "fs.create_dir_all#workspace.link-package.scope",
            "fs.read_dir#workspace.link-package.read-dir",
            "fs.remove_file#workspace.link-store.remove-link",
        ] {
            assert!(
                matches!(link(fault), Err(WorkspaceError::Io { .. })),
                "{fault}"
            );
        }
    }
}
