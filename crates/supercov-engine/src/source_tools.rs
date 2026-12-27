//! Tools that judge the project's source as text.
//!
//! A linter, a formatter or a spell checker that a test script runs reads the
//! files of the instrumented workspace, and fails on code nobody wrote:
//! Biome on probe calls it would format otherwise, cspell on Supercov's own
//! names, knip on the runtime the files now import. ESLint and Prettier are
//! Node programs, and the preload hands them the authored text of each file
//! they read. A native program cannot be handed anything.
//!
//! Such a tool is started through a launcher in the workspace's own
//! `node_modules/.bin`, which calls back into this binary. It then runs in a
//! view of the workspace that holds every file as its author wrote it
//! (`source_view`). What the tool writes there is the workspace's too, as if
//! it had run in it.
//!
//! A tool that changes a source file, a formatter with `--write` or a linter
//! with `--fix`, changes the authored text. The workspace holds what was
//! instrumented from the text before, and written over that file the change
//! would leave it unmeasured: Prettier did exactly that through the preload,
//! and a file whose tests passed read 0% covered. The new text is kept
//! beside the instrumented copy instead. Tools that run later in the command
//! read it, the tests run the copy that is measured, and when the command
//! ends the change is the project's, as the command meant it to be.

use crate::fault_fs as fs;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::javascript_frontend::{authored_path, changed_directory, changed_path, rewritten_files};
use crate::source_view::{
    Place, copy_file, current_source, link_file, link_to, make_directory, mirror, point, remove,
    sorted_entries, status,
};

/// The hidden command a launcher runs: `supercov __source-tool <tool> <args>`.
pub const SOURCE_TOOL_COMMAND: &str = "__source-tool";

/// Names added to [`SOURCE_TOOLS`], separated by commas.
pub const SOURCE_TOOLS_VARIABLE: &str = "SUPERCOV_SOURCE_TOOLS";

/// The tools measured to fail on an instrumented workspace and to pass in its
/// source view. Anything else that reads source as text can be named in
/// `SUPERCOV_SOURCE_TOOLS`.
pub const SOURCE_TOOLS: &[&str] = &["biome", "cspell", "dprint", "knip", "oxlint"];

/// The names a launcher is written for.
pub fn source_tools() -> BTreeSet<String> {
    tools_and_those_named(SOURCE_TOOLS)
}

/// `tools`, and those that somebody named beside them.
pub(crate) fn tools_and_those_named(tools: &[&str]) -> BTreeSet<String> {
    source_tools_naming(tools, std::env::var_os(SOURCE_TOOLS_VARIABLE))
}

/// `tools` and the names in `named`, the value of [`SOURCE_TOOLS_VARIABLE`].
/// A name with a path in it names no tool.
fn source_tools_naming(tools: &[&str], named: Option<OsString>) -> BTreeSet<String> {
    let mut tools = tools
        .iter()
        .map(|tool| (*tool).to_owned())
        .collect::<BTreeSet<_>>();
    if let Some(named) = named {
        tools.extend(
            named
                .to_string_lossy()
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
                .map(str::to_owned),
        );
    }
    tools
}

/// The launcher that stands in for `tool` where a shell starts it.
pub fn launcher(binary: &Path, tool: &Path) -> String {
    let quoted = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    format!(
        "#!/bin/sh\n# Runs {name} on the project's source as it was written; see `supercov --help`.\nexec {binary} {SOURCE_TOOL_COMMAND} {tool} \"$@\"\n",
        name = tool
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .replace('\n', " "),
        binary = quoted(binary),
        tool = quoted(tool),
    )
}

/// The same for `cmd.exe`, which is what npm runs a script with on Windows.
fn command_launcher(binary: &Path, tool: &Path) -> String {
    format!(
        "@ECHO off\r\n\"{}\" {SOURCE_TOOL_COMMAND} \"{}\" %*\r\n",
        binary.display(),
        tool.display()
    )
}

/// The same for PowerShell.
fn powershell_launcher(binary: &Path, tool: &Path) -> String {
    let quoted = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "''"));
    format!(
        "& {} {SOURCE_TOOL_COMMAND} {} @args\r\nexit $LASTEXITCODE\r\n",
        quoted(binary),
        quoted(tool)
    )
}

/// What stands in a workspace's `.bin` for the file `name` of the project's
/// `.bin` at `tools`, when that file starts a tool that judges source.
///
/// On Windows a tool is three files: the shim `cmd.exe` runs, one for
/// PowerShell and one for a POSIX shell. Each gets a launcher in its own
/// language, and all three run the `.cmd`.
pub fn launcher_for(
    judges: &BTreeSet<String>,
    binary: &Path,
    tools: &Path,
    name: &OsStr,
) -> Option<String> {
    launcher_on(cfg!(windows), judges, binary, tools, name)
}

fn launcher_on(
    windows: bool,
    judges: &BTreeSet<String>,
    binary: &Path,
    tools: &Path,
    name: &OsStr,
) -> Option<String> {
    let name = name.to_str()?;
    if windows {
        let (tool, kind) = match name.rsplit_once('.') {
            Some((tool, extension)) if extension.eq_ignore_ascii_case("cmd") => (tool, 1),
            Some((tool, extension)) if extension.eq_ignore_ascii_case("ps1") => (tool, 2),
            _ => (name, 0),
        };
        if !judges.contains(tool) {
            return None;
        }
        let shim = tools.join(format!("{tool}.cmd"));
        return shim.is_file().then(|| match kind {
            1 => command_launcher(binary, &shim),
            2 => powershell_launcher(binary, &shim),
            _ => launcher(binary, &shim),
        });
    }
    judges
        .contains(name)
        .then(|| launcher(binary, &tools.join(name)))
}

/// This binary, by a path a shell and `cmd.exe` can both be given.
pub fn launching_binary() -> Option<PathBuf> {
    crate::fault::or("current-exe", || None, || std::env::current_exe().ok())
        .map(crate::workspace::simplified)
}

/// Write a launcher where `path` is, replacing what is there. Never through
/// it: in a workspace whose dependencies are hard links, the file there is
/// the project's own.
#[track_caller]
pub fn write_launcher(path: &Path, text: &str) -> io::Result<()> {
    remove(path)?;
    fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Put launchers in a `.bin` the workspace already has as a directory of its
/// own, which is how a workspace package's dependencies are laid out: for
/// each source tool the project's `.bin` at `tools` has, in place of the
/// entry the copy at `to` has for it.
pub fn place_launchers(tools: &Path, to: &Path) -> io::Result<()> {
    let judges = source_tools();
    // fault-site: source-tools.place-launchers
    let (Some(binary), Ok(entries)) = (launching_binary(), fs::read_dir(tools)) else {
        return Ok(());
    };
    if !fs::symlink_metadata(to).is_ok_and(|metadata| metadata.file_type().is_dir()) {
        return Ok(());
    }
    for entry in entries {
        let name = entry?.file_name();
        if let Some(text) = launcher_for(&judges, &binary, tools, &name) {
            write_launcher(&to.join(&name), &text)?;
        }
    }
    Ok(())
}

/// PATH for the test command with launchers first for the source tools it
/// has: a package manager's script finds a project's own tool in the
/// workspace's `.bin`, but `supercov -- biome check`, and a tool installed
/// for the whole machine, are found here. A name that is not on PATH gets no
/// launcher, so a script that asks whether a tool is installed hears what it
/// heard.
pub fn path_with_launchers(workspace: &Path) -> Option<OsString> {
    let path = std::env::var_os("PATH")?;
    let binary = launching_binary()?;
    let directory = workspace.join(".supercov/node_modules/.tools");
    // fault-site: source-tools.path-with-launchers.remove
    remove(&directory).ok()?;
    // The forms a tool is installed in, in the order the system tries them,
    // and the launcher that answers to the name.
    #[cfg(windows)]
    let forms: &[&str] = &[".exe", ".cmd", ".bat"];
    #[cfg(not(windows))]
    let forms: &[&str] = &[""];
    let mut found = false;
    // Never empty: `SOURCE_TOOLS` names five.
    source_tools().into_iter().try_for_each(|name| {
        let Some(tool) = std::env::split_paths(&path)
            .flat_map(|directory| {
                forms
                    .iter()
                    .map(|form| directory.join(format!("{name}{form}")))
                    .collect::<Vec<_>>()
            })
            .find(|candidate| executable(candidate))
        else {
            return Some(());
        };
        // fault-site: source-tools.path-with-launchers.create-dir-all
        fs::create_dir_all(&directory).ok()?;
        #[cfg(windows)]
        write_launcher(
            &directory.join(format!("{name}.cmd")),
            &command_launcher(&binary, &tool),
        )
        .ok()?;
        #[cfg(not(windows))]
        // fault-site: source-tools.path-with-launchers.write-launcher
        write_launcher(&directory.join(&name), &launcher(&binary, &tool)).ok()?;
        found = true;
        Some(())
    })?;
    if !found {
        return None;
    }
    std::env::join_paths(std::iter::once(directory).chain(std::env::split_paths(&path))).ok()
}

#[cfg(unix)]
#[track_caller]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
#[track_caller]
fn executable(path: &Path) -> bool {
    path.is_file()
}

/// A view is kept under the project's `.supercov`, which the project's
/// `.gitignore` names, and a tool that honours ignore files, oxlint or
/// dprint, then finds no file in it. Such a tool stops reading the ignore
/// files of parent directories at the first directory that has a `.git`. A
/// copy has none, so where the project's repository begins its view gets an
/// empty one. To git itself an empty `.git` is no repository, and it looks
/// further up, as it did.
const BOUNDARY: &str = ".git";

/// What the view of a copy's directory at `place` has as [`BOUNDARY`], by its
/// path there: the repository of the project at `root` begins at the project,
/// or at the directory above it that has a `.git`. One with none begins
/// where the copy does.
fn boundary(place: &Place, root: Option<&Path>) -> PathBuf {
    let levels = place
        .project
        .ancestors()
        .filter(|level| level.file_name().is_some());
    let checkout = root.into_iter().flat_map(Path::ancestors);
    let begins = levels
        .clone()
        .zip(checkout)
        .find(|(_, real)| real.join(BOUNDARY).exists())
        .map(|(level, _)| level);
    begins
        .or(levels.last())
        .expect("a project has a name")
        .join(BOUNDARY)
}

/// What a file of the view is, to tell afterwards what the tool did to it.
#[derive(Default)]
struct View {
    /// Files linked from the copy's directory, by their path in it.
    linked: BTreeSet<PathBuf>,
    /// Files that hold authored text.
    authored: BTreeSet<PathBuf>,
    /// The empty `.git` that is the view's alone.
    boundary: Option<PathBuf>,
}

/// Bring the view at `place` up to date: every file and directory of the copy,
/// a rewritten file as its author wrote it, and nothing else. The
/// dependencies of the project, at `root`, are its own, so a tool the judged
/// one starts in turn is the real one.
fn refresh(place: &Place, root: Option<&Path>) -> io::Result<View> {
    let workspace = place.workspace();
    let sources = rewritten_files(&workspace)
        .into_iter()
        .map(PathBuf::from)
        .collect::<BTreeSet<_>>();
    let dependencies = root
        .map(|root| root.join("node_modules"))
        .filter(|dependencies| dependencies.is_dir());
    let mut state = View::default();
    refresh_directory(
        place,
        dependencies.as_deref(),
        Path::new(""),
        &|path| {
            let source = path.strip_prefix(&place.project).ok()?;
            let authored = current_source(&workspace, source);
            (sources.contains(source) && authored.is_file()).then_some(authored)
        },
        &mut state,
    )?;
    let boundary = boundary(place, root);
    if fs::symlink_metadata(place.view.join(&boundary)).is_err() {
        // fault-site: source-tools.refresh.boundary
        fs::create_dir(place.view.join(&boundary))?;
        state.boundary = Some(boundary);
    }
    Ok(state)
}

fn refresh_directory(
    place: &Place,
    dependencies: Option<&Path>,
    local: &Path,
    authored: &dyn Fn(&Path) -> Option<PathBuf>,
    state: &mut View,
) -> io::Result<()> {
    mirror(
        &place.copy.join(local),
        &place.view.join(local),
        |entry, to| {
            let (from, path) = (entry.path(), local.join(entry.file_name()));
            // fault-site: source-tools.refresh-directory.file-type
            let file_type = fs::file_type(entry)?;
            if entry.file_name() == ".supercov" {
                return Ok(false);
            }
            if let Some(dependencies) = dependencies
                && path == place.project.join("node_modules")
            {
                // fault-site: source-tools.refresh-directory.dependencies
                point(to, dependencies)?;
            } else if file_type.is_symlink() {
                // fault-site: source-tools.refresh-directory.link
                point(to, &fs::read_link(&from)?)?;
            } else if entry.file_name() == "node_modules" {
                // fault-site: source-tools.refresh-directory.nested
                point(to, &from)?;
            } else if file_type.is_dir() {
                refresh_directory(place, dependencies, &path, authored, state)?;
            } else if let Some(authored) = authored(&path) {
                // fault-site: source-tools.refresh-directory.authored
                copy_file(&authored, to)?;
                state.authored.insert(path);
            } else if file_type.is_file() {
                // fault-site: source-tools.refresh-directory.file
                link_file(&from, to)?;
                state.linked.insert(path);
            } else {
                return Ok(false);
            }
            Ok(true)
        },
    )
}

/// Give the copy what the tool wrote in its view: new files, files it
/// replaced, and the removal of files it deleted. A file it changed in place
/// is the copy's own file already.
///
/// The text of a rewritten file is the exception: the copy holds what was
/// instrumented from it. A change to it is kept beside that file, for the
/// tools that run next and for the project when the command ends. Returns
/// how many files the tool changed that way.
fn reconcile(place: &Place, state: &View) -> io::Result<usize> {
    let workspace = place.workspace();
    let mut changed = 0;
    for path in &state.linked {
        if fs::symlink_metadata(place.view.join(path)).is_err() {
            // fault-site: source-tools.reconcile.removed
            remove(&place.copy.join(path))?;
        }
    }
    for path in &state.authored {
        let Ok(text) = fs::read(place.view.join(path)) else {
            continue;
        };
        let source = path
            .strip_prefix(&place.project)
            .expect("what is rewritten is the project's");
        if fs::read(current_source(&workspace, source)).is_ok_and(|current| current == text) {
            continue;
        }
        let kept = changed_path(&workspace, source);
        // fault-site: source-tools.reconcile.changed-directory
        fs::create_dir_all(
            kept.parent()
                .expect("a path under the workspace has a parent"),
        )?;
        // fault-site: source-tools.reconcile.changed
        fs::write(&kept, text)?;
        changed += 1;
    }
    reconcile_directory(place, Path::new(""), state)?;
    Ok(changed)
}

fn reconcile_directory(place: &Place, local: &Path, state: &View) -> io::Result<()> {
    // fault-site: source-tools.reconcile-directory
    for entry in sorted_entries(&place.view.join(local))? {
        let path = local.join(entry.file_name());
        let (from, to) = (entry.path(), place.copy.join(&path));
        // fault-site: source-tools.reconcile-directory.file-type
        let file_type = fs::file_type(&entry)?;
        if state.boundary.as_ref() == Some(&path) {
            continue;
        }
        if file_type.is_dir() {
            // A directory the tool made where the copy has a file replaces
            // it, as it did in the view.
            // fault-site: source-tools.reconcile-directory.directory
            make_directory(&to)?;
            reconcile_directory(place, &path, state)?;
        } else if file_type.is_file() && !state.authored.contains(&path) {
            // fault-site: source-tools.reconcile-directory.file
            link_file(&from, &to)?;
        } else if file_type.is_symlink()
            && fs::symlink_metadata(&to).is_err()
            && let Ok(target) = crate::fault::io("view-link", io::ErrorKind::NotFound, || {
                fs::read_link(&from)
            })
        {
            // fault-site: source-tools.reconcile-directory.link
            link_to(&target, &to)?;
        }
    }
    Ok(())
}

/// Run `tool` with `arguments` in the source view of the workspace this
/// process was started in, and return its exit status. Outside a workspace
/// of a run, the tool runs where it was started.
pub fn run_source_tool(tool: &Path, arguments: &[OsString]) -> i32 {
    run_source_tool_in(
        tool,
        arguments,
        std::env::current_dir(),
        |name| std::env::var_os(name),
        std::env::vars_os(),
    )
}

/// `run_source_tool` from `directory`, with the environment passed in: one
/// variable by name, and all of them.
fn run_source_tool_in(
    tool: &Path,
    arguments: &[OsString],
    directory: io::Result<PathBuf>,
    variable: impl Fn(&str) -> Option<OsString>,
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> i32 {
    let run_as_is = || status(Command::new(tool).args(arguments));
    let Some((place, local)) = Place::of_program("source", directory, &variable) else {
        return run_as_is();
    };
    let root = variable("SUPERCOV_SOURCE_PROJECT_ROOT").map(PathBuf::from);
    let state = match refresh(&place, root.as_deref()) {
        Ok(state) => state,
        Err(error) => {
            eprintln!(
                "[supercov] {} reads the instrumented files: the project's source could not be laid out for it at {} ({error})",
                tool.display(),
                place.root().display()
            );
            return run_as_is();
        }
    };
    let mut command = Command::new(tool);
    command.args(arguments.iter().map(|argument| place.in_view(argument)));
    place.enter(&mut command, &local, variables);
    let code = status(&mut command);
    if let Err(error) = reconcile(&place, &state) {
        eprintln!(
            "[supercov] what {} wrote could not be brought into the workspace: {error}",
            tool.display()
        );
    }
    code
}

/// The source files the command's tools changed, by what became of each.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SourceChanges {
    /// Changed in the project, as the command meant.
    pub applied: Vec<PathBuf>,
    /// Left alone: the project's file is no longer the one the run started
    /// from, and the change was made to that one.
    pub kept_back: Vec<PathBuf>,
}

/// Forget the changes a command before this one left behind.
pub fn clear_source_changes(workspace: &Path) -> io::Result<()> {
    remove(&changed_directory(workspace))
}

/// Give the project the changes the command's tools made to its source
/// files. Each was made to the text the run started from, so it is applied
/// only where the project still has that text.
pub fn apply_source_changes(root: &Path, workspace: &Path) -> io::Result<SourceChanges> {
    let mut changes = SourceChanges::default();
    let directory = changed_directory(workspace);
    if directory.is_dir() {
        apply_directory(root, workspace, &directory, Path::new(""), &mut changes)?;
        remove(&directory)?;
    }
    changes.applied.sort();
    changes.kept_back.sort();
    Ok(changes)
}

fn apply_directory(
    root: &Path,
    workspace: &Path,
    directory: &Path,
    local: &Path,
    changes: &mut SourceChanges,
) -> io::Result<()> {
    // The tree holds the files the tools wrote, so each of its directories
    // holds one at least.
    // fault-site: source-tools.apply-directory.sorted-entries
    sorted_entries(&directory.join(local))?
        .into_iter()
        .try_for_each(|entry| {
            let path = local.join(entry.file_name());
            if fs::file_type(&entry)?.is_dir() {
                return apply_directory(root, workspace, directory, &path, changes);
            }
            // fault-site: source-tools.apply-directory.read
            let text = fs::read(entry.path())?;
            let started_from = fs::read(authored_path(workspace, &path)).ok();
            // A tool that writes every file it formats, changed or not.
            if started_from.as_ref() == Some(&text) {
                return Ok(());
            }
            let project = root.join(&path);
            if started_from.is_some() && fs::read(&project).ok() == started_from {
                // Written in place, as a formatter writes it: the file keeps
                // its mode and whatever links to it.
                fs::write(&project, text)?;
                changes.applied.push(path);
            } else {
                changes.kept_back.push(path);
            }
            Ok(())
        })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A view laid out, laid out again, its launchers placed, and the changes
    /// a tool made applied back: each refuses the step that fails, at each
    /// place it makes one. The fault names the call: the operation, and
    /// which of its calls in the scenario it is.
    #[test]
    fn a_view_and_its_launchers_refuse_each_step_that_fails() {
        let applied_changes = |root: &Path, workspace: &Path| {
            for (file, project, written) in [
                ("src/a.js", "const a = 1;\n", "const a = 1\n"),
                ("lib/nested/b.js", "const b = 2;\n", "const b = 2\n"),
            ] {
                std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
                std::fs::write(root.join(file), project).unwrap();
                let changed = changed_path(workspace, Path::new(file));
                std::fs::create_dir_all(changed.parent().unwrap()).unwrap();
                std::fs::write(changed, written).unwrap();
            }
        };
        let cases = [
            // Laid out.
            (
                "view",
                "fs.symlink_metadata#source-view.mirror.make-directory@2",
            ),
            (
                "view",
                "fs.create_dir_all#source-view.mirror.make-directory",
            ),
            ("view", "fs.read_dir#source-view.mirror.of"),
            ("view", "fs.read_dir#source-view.mirror.of@2"),
            (
                "view",
                "fs.file_type#source-tools.refresh-directory.file-type",
            ),
            (
                "view",
                "fs.symlink#source-tools.refresh-directory.dependencies",
            ),
            ("view", "fs.read_link#source-tools.refresh-directory.link"),
            (
                "view",
                "fs.symlink_metadata#source-tools.refresh-directory.link",
            ),
            ("view", "fs.symlink#source-tools.refresh-directory.link"),
            ("view", "fs.symlink#source-tools.refresh-directory.nested"),
            ("view", "fs.read#source-tools.refresh-directory.authored"),
            (
                "view",
                "fs.symlink_metadata#source-tools.refresh-directory.authored@2",
            ),
            ("view", "fs.write#source-tools.refresh-directory.authored"),
            (
                "view",
                "fs.hard_link#source-tools.refresh-directory.file,fs.metadata#source-tools.refresh-directory.file",
            ),
            (
                "view",
                "fs.hard_link#source-tools.refresh-directory.file,fs.symlink_metadata#source-tools.refresh-directory.file@2",
            ),
            (
                "view",
                "fs.hard_link#source-tools.refresh-directory.file,fs.hard_link#source-tools.refresh-directory.file@2,fs.copy#source-tools.refresh-directory.file",
            ),
            ("view", "fs.create_dir#source-tools.refresh.boundary"),
            // Laid out over one an earlier tool left.
            ("again", "fs.read_dir#source-view.mirror.beyond"),
            ("again", "fs.remove_file#source-view.mirror.remove"),
            // What a tool did in it, brought back.
            ("reconcile", "fs.remove_file#source-tools.reconcile.removed"),
            (
                "reconcile",
                "fs.create_dir_all#source-tools.reconcile.changed-directory",
            ),
            ("reconcile", "fs.write#source-tools.reconcile.changed"),
            ("reconcile", "fs.read_dir#source-tools.reconcile-directory"),
            (
                "reconcile",
                "fs.read_dir#source-tools.reconcile-directory@2",
            ),
            (
                "reconcile",
                "fs.file_type#source-tools.reconcile-directory.file-type",
            ),
            (
                "reconcile",
                "fs.create_dir_all#source-tools.reconcile-directory.directory",
            ),
            (
                "reconcile",
                "fs.hard_link#source-tools.reconcile-directory.file,fs.metadata#source-tools.reconcile-directory.file",
            ),
            (
                "reconcile",
                "fs.symlink#source-tools.reconcile-directory.link",
            ),
            // Launchers for the tools that judge source.
            ("launchers", "fs.symlink_metadata@2"),
            ("launchers", "fs.write@1"),
            ("launchers", "fs.set_permissions@1"),
            // Changes a tool made, applied to the project.
            ("applied", "fs.symlink_metadata@1"),
            ("applied", "fs.remove_dir_all@1"),
            ("applied", "fs.read_dir@1"),
            ("applied", "fs.file_type@1"),
            ("applied", "fs.read@1"),
            ("applied", "fs.write@1"),
        ];
        for (scenario, fault) in cases {
            let (place, root) = deeper_workspace();
            let (workspace, view) = (place.workspace(), place.root());
            match scenario {
                "again" => {
                    refresh(&place, Some(&root)).unwrap();
                    std::fs::write(view.join("left-behind.txt"), "x").unwrap();
                }
                "launchers" => {
                    std::fs::create_dir_all(workspace.join("tools/.bin")).unwrap();
                    for tool in ["biome", "cspell", "knip"] {
                        let path = workspace.join("node_modules/.bin").join(tool);
                        std::fs::write(&path, "#!/bin/sh\n").unwrap();
                        std::fs::set_permissions(
                            &path,
                            std::os::unix::fs::PermissionsExt::from_mode(0o755),
                        )
                        .unwrap();
                    }
                }
                "applied" => applied_changes(&root, &workspace),
                _ => {}
            }
            let laid_out = (scenario == "reconcile").then(|| {
                let state = refresh(&place, Some(&root)).unwrap();
                std::fs::write(view.join("src/a.js"), "const a = 9\n").unwrap();
                std::fs::create_dir_all(view.join("reports/deep")).unwrap();
                std::fs::write(view.join("reports/deep/out.json"), "[]").unwrap();
                std::fs::remove_file(view.join("README.md")).unwrap();
                std::fs::write(view.join("new.txt"), "new").unwrap();
                std::os::unix::fs::symlink("new.txt", view.join("new.link")).unwrap();
                state
            });
            let result = crate::fault::during(fault, || -> std::io::Result<()> {
                match scenario {
                    "reconcile" => reconcile(&place, laid_out.as_ref().unwrap()).map(drop),
                    "view" | "again" => refresh(&place, Some(&root)).map(drop),
                    "launchers" => place_launchers(
                        &workspace.join("node_modules/.bin"),
                        &workspace.join("tools/.bin"),
                    ),
                    _ => apply_source_changes(&root, &workspace)
                        .map(drop)
                        .map_err(std::io::Error::other),
                }
            });
            assert!(result.is_err(), "{scenario} {fault}");
            gone(&root);
        }
    }

    /// The workspace laid out deeper: a nested authored source, and links to
    /// a directory and to a file.
    fn deeper_workspace() -> (Place, PathBuf) {
        let (place, root) = workspace();
        let workspace = place.workspace();
        std::fs::create_dir_all(workspace.join("lib/nested")).unwrap();
        std::fs::write(workspace.join("lib/nested/b.js"), "probe(); const b = 2;\n").unwrap();
        std::fs::create_dir_all(workspace.join(".supercov/node_modules/.authored/lib/nested"))
            .unwrap();
        std::fs::write(
            workspace.join(".supercov/node_modules/.authored/lib/nested/b.js"),
            "const b = 2;\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join(".supercov/node_modules/authored-sources.json"),
            "[\"src/a.js\",\"lib/nested/b.js\"]",
        )
        .unwrap();
        std::os::unix::fs::symlink("src", workspace.join("source")).unwrap();
        std::os::unix::fs::symlink("README.md", workspace.join("READ.md")).unwrap();
        std::fs::create_dir_all(workspace.join("lib/node_modules")).unwrap();
        (place, root)
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    #[cfg(unix)]
    #[test]
    fn only_an_executable_file_is_executable() {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::env::temp_dir().join(format!(
            "supercov-executable-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&directory).unwrap();
        let directory = crate::test_directory::TestDirectory::adopt(directory);
        let plain = directory.join("plain");
        let tool = directory.join("tool");
        fs::write(&plain, "").unwrap();
        fs::write(&tool, "").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!executable(&plain));
        assert!(executable(&tool));
        assert!(!executable(&directory));
        assert!(!executable(&directory.join("absent")));
    }

    static UNIQUE: AtomicU64 = AtomicU64::new(0);

    /// Where the view of a workspace is with one rewritten file, one plain
    /// file, a dependency and Supercov's own directory, and the project.
    fn workspace() -> (Place, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "supercov-source-view-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            UNIQUE.fetch_add(1, Ordering::Relaxed)
        ));
        let workspace = root.join("project/.supercov/workspaces/workspace/project");
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::create_dir_all(workspace.join("node_modules/.bin")).unwrap();
        fs::create_dir_all(workspace.join(".supercov/node_modules/.authored/src")).unwrap();
        fs::write(workspace.join("src/a.js"), "probe(); const a = 1;\n").unwrap();
        fs::write(
            workspace.join(".supercov/node_modules/.authored/src/a.js"),
            "const a = 1;\n",
        )
        .unwrap();
        fs::write(
            workspace.join(".supercov/node_modules/authored-sources.json"),
            "[\"src/a.js\"]",
        )
        .unwrap();
        fs::write(workspace.join("README.md"), "read me\n").unwrap();
        let root = root.join("project");
        fs::create_dir_all(root.join("node_modules")).unwrap();
        (Place::beside(&workspace, "source").unwrap(), root)
    }

    /// The project and all that was made for it.
    fn gone(root: &Path) {
        fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    /// The view had what the author of a file had written, after the command
    /// had made that file again (`node gen.mjs && biome check`).
    #[test]
    fn a_file_the_command_made_again_is_in_the_view_as_it_is_now() {
        let (place, root) = workspace();
        let (workspace, view) = (place.workspace(), place.root());
        let source = workspace.join("src/a.js");
        let length = fs::metadata(&source).unwrap().len();
        fs::write(
            workspace.join(".supercov/node_modules/authored-sizes.json"),
            format!("[{length},{length}]"),
        )
        .unwrap();
        let in_view = || {
            refresh(&place, Some(&root)).unwrap();
            fs::read_to_string(view.join("src/a.js")).unwrap()
        };
        assert_eq!(in_view(), "const a = 1;\n");
        fs::write(&source, "const a = 2;\n").unwrap();
        assert_eq!(in_view(), "const a = 2;\n");
        // A tool's change to it is a change to that file.
        fs::write(view.join("src/a.js"), "const a = 2\n").unwrap();
        assert_eq!(fs::read_to_string(&source).unwrap(), "const a = 2\n");
        assert_eq!(in_view(), "const a = 2\n");
        gone(&root);
    }

    #[test]
    fn a_view_holds_each_file_as_its_author_wrote_it() {
        let (place, root) = workspace();
        let (workspace, view) = (place.workspace(), place.root());
        // An empty directory is an empty directory in the view.
        fs::create_dir(workspace.join("empty")).unwrap();
        let state = refresh(&place, Some(&root)).unwrap();
        assert!(view.join("empty").is_dir());
        assert_eq!(
            fs::read_to_string(view.join("src/a.js")).unwrap(),
            "const a = 1;\n"
        );
        assert!(crate::source_view::same_file(
            &fs::metadata(view.join("README.md")).unwrap(),
            &fs::metadata(workspace.join("README.md")).unwrap()
        ));
        assert_eq!(
            fs::read_link(view.join("node_modules")).unwrap(),
            root.join("node_modules")
        );
        assert!(!view.join(".supercov").exists());
        assert_eq!(state.authored.len(), 1);
        assert!(view.join(".git").is_dir());

        // What a tool writes there is the workspace's: a new file, a file
        // replaced by another, a file removed, a file changed in place.
        fs::create_dir(view.join("reports")).unwrap();
        fs::write(view.join("reports/lint.json"), "[]").unwrap();
        fs::remove_file(view.join("README.md")).unwrap();
        fs::write(view.join("README.md"), "replaced\n").unwrap();
        let changed = reconcile(&place, &state).unwrap();
        assert_eq!(
            fs::read_to_string(workspace.join("reports/lint.json")).unwrap(),
            "[]"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("README.md")).unwrap(),
            "replaced\n"
        );
        assert_eq!(changed, 0);
        assert!(!workspace.join(".git").exists());
        // The instrumented file stays what was instrumented.
        assert_eq!(
            fs::read_to_string(workspace.join("src/a.js")).unwrap(),
            "probe(); const a = 1;\n"
        );

        // A change to a source file is kept beside the instrumented copy,
        // which stays what the tests run, and the authored text stays what
        // the run started from.
        fs::write(view.join("src/a.js"), "const a = 1\n").unwrap();
        assert_eq!(reconcile(&place, &state).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(workspace.join(".supercov/node_modules/.changed/src/a.js")).unwrap(),
            "const a = 1\n"
        );
        assert_eq!(
            fs::read_to_string(workspace.join(".supercov/node_modules/.authored/src/a.js"))
                .unwrap(),
            "const a = 1;\n"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("src/a.js")).unwrap(),
            "probe(); const a = 1;\n"
        );
        // Nothing more to keep when the next tool leaves it as it found it.
        assert_eq!(reconcile(&place, &state).unwrap(), 0);

        // The next tool starts from the workspace again.
        fs::remove_file(workspace.join("reports/lint.json")).unwrap();
        let state = refresh(&place, Some(&root)).unwrap();
        assert!(!view.join("reports/lint.json").exists());
        // And from the source as the tool before it left it.
        assert_eq!(
            fs::read_to_string(view.join("src/a.js")).unwrap(),
            "const a = 1\n"
        );
        fs::remove_file(view.join("README.md")).unwrap();
        reconcile(&place, &state).unwrap();
        assert!(!workspace.join("README.md").exists());

        // A source the tool deleted keeps what was instrumented, and nothing
        // is kept beside it; a deleted file that cannot be removed from the
        // workspace fails the reconciling.
        let state = refresh(&place, Some(&root)).unwrap();
        fs::remove_file(view.join("src/a.js")).unwrap();
        assert_eq!(reconcile(&place, &state).unwrap(), 0);
        assert_eq!(
            fs::read_to_string(workspace.join("src/a.js")).unwrap(),
            "probe(); const a = 1;\n"
        );
        fs::write(workspace.join("NOTES.md"), "notes\n").unwrap();
        let state = refresh(&place, Some(&root)).unwrap();
        fs::remove_file(view.join("NOTES.md")).unwrap();
        assert!(crate::fault::during("fs.remove_file", || reconcile(&place, &state)).is_err());
        // A view of nothing linked and nothing authored changes nothing.
        assert_eq!(reconcile(&place, &View::default()).unwrap(), 0);
        gone(&root);
    }

    /// A tool's exit status is the command's even when what it wrote cannot
    /// be brought back into the workspace.
    #[test]
    fn a_tools_status_stands_when_its_changes_cannot_be_kept() {
        let (place, root) = workspace();
        let workspace = place.workspace();
        // Where a changed source is kept is a file, so nothing can be kept.
        fs::write(workspace.join(".supercov/node_modules/.changed"), "").unwrap();
        let variable = |name: &str| match name {
            "SUPERCOV_PROJECT_ROOT" => Some(workspace.clone().into_os_string()),
            "SUPERCOV_SOURCE_PROJECT_ROOT" => Some(root.clone().into_os_string()),
            _ => None,
        };
        let code = run_source_tool_in(
            Path::new("/bin/sh"),
            &[
                "-c".into(),
                "printf 'const a = 2\\n' > src/a.js; exit 3".into(),
            ],
            Ok(workspace.clone()),
            variable,
            Vec::new(),
        );
        assert_eq!(code, 3);
        assert_eq!(
            fs::read_to_string(workspace.join("src/a.js")).unwrap(),
            "probe(); const a = 1;\n"
        );
        assert_eq!(
            fs::read_to_string(place.root().join("src/a.js")).unwrap(),
            "const a = 2\n"
        );
        gone(&root);
    }

    /// A tool is run as it is, in the directory it was started in, where
    /// there is no workspace to lay a view out for, or the view cannot be
    /// laid out; and one that cannot start says so.
    #[test]
    fn a_tool_runs_as_it_is_where_no_view_can_be_laid_out() {
        let (place, root) = workspace();
        let workspace = place.workspace();
        let exit = |given: Option<&Path>| {
            run_source_tool_in(
                Path::new("/bin/sh"),
                &[
                    "-c".into(),
                    "cd \"$1\" && grep -q probe src/a.js && exit 4; exit 5".into(),
                    "sh".into(),
                    workspace.clone().into(),
                ],
                Ok(workspace.clone()),
                |name| {
                    given
                        .filter(|_| name == "SUPERCOV_PROJECT_ROOT")
                        .map(|root| root.as_os_str().to_owned())
                },
                Vec::new(),
            )
        };
        assert_eq!(exit(Some(&workspace)), 5);
        assert_eq!(exit(None), 4);
        assert_eq!(
            crate::fault::during("fs.read_dir#source-view.mirror.of", || exit(Some(
                &workspace
            ))),
            4
        );
        assert_eq!(status(&mut Command::new("/no/such/tool")), 127);
        gone(&root);
    }

    /// Ignore files are read up to where the project's repository begins: at
    /// the project, above the package that it is, or, in none, at the copy.
    #[test]
    fn a_views_repository_begins_where_the_projects_does() {
        let (place, root) = workspace();
        let package = Place::beside(&place.copy.join("repo/packages/a"), "source").unwrap();
        let checkout = root.join("repo/packages/a");
        fs::create_dir_all(&checkout).unwrap();
        for (repository, begins) in [
            (None, "repo/.git"),
            (Some("repo/.git"), "repo/.git"),
            (Some("repo/packages/a/.git"), "repo/packages/a/.git"),
        ] {
            if let Some(repository) = repository {
                fs::create_dir(root.join(repository)).unwrap();
            }
            assert_eq!(
                boundary(&package, Some(&checkout)),
                Path::new(begins),
                "{repository:?}"
            );
        }
        assert_eq!(boundary(&package, None), Path::new("repo/.git"));
        gone(&root);
    }

    /// A linter of a package read the instrumented files: only a project that
    /// is a repository of its own had a view.
    #[test]
    fn a_package_has_its_view_as_its_repository_has_it() {
        let (place, root) = workspace();
        let around = place.copy.join("repo");
        fs::create_dir_all(around.join("packages")).unwrap();
        fs::rename(place.workspace(), around.join("packages/a")).unwrap();
        fs::write(around.join("biome.json"), "{}").unwrap();
        std::os::unix::fs::symlink(&root, around.join("packages/b")).unwrap();
        let place = Place::beside(&around.join("packages/a"), "source").unwrap();
        let state = refresh(&place, Some(&root)).unwrap();
        let view = place.view.join("repo");
        assert_eq!(
            fs::read_to_string(view.join("packages/a/src/a.js")).unwrap(),
            "const a = 1;\n"
        );
        assert_eq!(fs::read_link(view.join("packages/b")).unwrap(), root);
        assert_eq!(
            fs::read_link(view.join("packages/a/node_modules")).unwrap(),
            root.join("node_modules")
        );
        assert!(view.join("biome.json").is_file() && view.join(".git").is_dir());
        // What a tool changes is kept for the package.
        fs::write(view.join("packages/a/src/a.js"), "const a = 1\n").unwrap();
        assert_eq!(reconcile(&place, &state).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(changed_path(&place.workspace(), Path::new("src/a.js"))).unwrap(),
            "const a = 1\n"
        );
        assert!(!around.join(".git").exists());
        gone(&root);
    }

    #[test]
    fn a_tools_change_to_source_is_the_projects_when_the_command_ends() {
        let (place, root) = workspace();
        let workspace = place.workspace();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(workspace.join("lib")).unwrap();
        // Three rewritten files a formatter wrote. One of them was edited in
        // the project while the command ran, and one was written as it was.
        for (file, authored, project, written) in [
            (
                "src/a.js",
                "const a = 1;\n",
                "const a = 1;\n",
                "const a = 1\n",
            ),
            (
                "src/b.js",
                "const b = 2;\n",
                "const b = 3;\n",
                "const b = 2\n",
            ),
            (
                "src/c.js",
                "const c = 4\n",
                "const c = 4\n",
                "const c = 4\n",
            ),
        ] {
            fs::write(authored_path(&workspace, Path::new(file)), authored).unwrap();
            fs::write(root.join(file), project).unwrap();
            let changed = changed_path(&workspace, Path::new(file));
            fs::create_dir_all(changed.parent().unwrap()).unwrap();
            fs::write(changed, written).unwrap();
        }

        let changes = apply_source_changes(&root, &workspace).unwrap();

        assert_eq!(changes.applied, [PathBuf::from("src/a.js")]);
        assert_eq!(changes.kept_back, [PathBuf::from("src/b.js")]);
        assert_eq!(
            fs::read_to_string(root.join("src/a.js")).unwrap(),
            "const a = 1\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("src/b.js")).unwrap(),
            "const b = 3;\n"
        );
        // Applied once: the next command starts with nothing to apply.
        assert_eq!(
            apply_source_changes(&root, &workspace).unwrap(),
            SourceChanges::default()
        );
        gone(&root);
    }

    #[test]
    fn a_launcher_survives_a_quote_in_a_path() {
        let text = launcher(
            Path::new("/opt/it's here/supercov"),
            Path::new("/work/app/node_modules/.bin/biome"),
        );
        assert!(text.starts_with("#!/bin/sh\n"), "{text}");
        assert!(
            text.contains("exec '/opt/it'\\''s here/supercov' __source-tool '/work/app/node_modules/.bin/biome' \"$@\"\n"),
            "{text}"
        );
    }

    #[test]
    fn a_windows_tool_gets_a_launcher_for_each_of_its_shims() {
        // npm writes three files for a tool on Windows: one `cmd.exe` runs,
        // one for PowerShell, one for a POSIX shell. Each is replaced in its
        // own language, and each runs the `.cmd`.
        let (place, root) = workspace();
        let workspace = place.workspace();
        let tools = workspace.join("node_modules/.bin");
        for file in ["biome", "biome.cmd", "biome.ps1", "jest.cmd"] {
            fs::write(tools.join(file), "").unwrap();
        }
        let judges = BTreeSet::from(["biome".to_owned()]);
        let binary = Path::new("C:/Program Files/supercov.exe");
        let shim = tools.join("biome.cmd");
        let launcher = |name: &str| launcher_on(true, &judges, binary, &tools, OsStr::new(name));
        assert_eq!(
            launcher("biome.cmd").unwrap(),
            format!(
                "@ECHO off\r\n\"C:/Program Files/supercov.exe\" __source-tool \"{}\" %*\r\n",
                shim.display()
            )
        );
        assert_eq!(
            launcher("biome.ps1").unwrap(),
            format!(
                "& 'C:/Program Files/supercov.exe' __source-tool '{}' @args\r\nexit $LASTEXITCODE\r\n",
                shim.display()
            )
        );
        assert!(launcher("biome").unwrap().starts_with("#!/bin/sh\n"));
        assert!(
            launcher("biome")
                .unwrap()
                .contains(&format!("'{}'", shim.display()))
        );
        // A tool that runs code is started as it is.
        assert_eq!(launcher("jest.cmd"), None);
        // Elsewhere a tool is one file, started by its name.
        assert!(launcher_on(false, &judges, binary, &tools, OsStr::new("biome")).is_some());
        assert_eq!(
            launcher_on(false, &judges, binary, &tools, OsStr::new("biome.cmd")),
            None
        );
        gone(&root);
    }

    #[test]
    fn a_package_bin_of_its_own_gets_launchers_in_place() {
        // A workspace package's dependencies are a tree of their own in the
        // workspace, hard links to the project's files where the filesystem
        // has no clones. A launcher replaces the entry: written through it,
        // it would have been written into the project.
        let (place, root) = workspace();
        let workspace = place.workspace();
        let tools = root.join("node_modules").join(".bin");
        fs::create_dir_all(&tools).unwrap();
        fs::write(tools.join("oxlint"), "the project's own\n").unwrap();
        fs::write(tools.join("jest"), "runs code\n").unwrap();
        let copy = workspace.join("packages/app/node_modules/.bin");
        fs::create_dir_all(&copy).unwrap();
        fs::hard_link(tools.join("oxlint"), copy.join("oxlint")).unwrap();
        fs::hard_link(tools.join("jest"), copy.join("jest")).unwrap();

        place_launchers(&tools, &copy).unwrap();
        // An empty `.bin` gets none.
        let empty = root.join("node_modules").join("empty");
        fs::create_dir(&empty).unwrap();
        place_launchers(&empty, &copy).unwrap();

        assert!(
            fs::read_to_string(copy.join("oxlint"))
                .unwrap()
                .contains("__source-tool"),
        );
        assert_eq!(
            fs::read_to_string(tools.join("oxlint")).unwrap(),
            "the project's own\n"
        );
        assert_eq!(
            fs::read_to_string(copy.join("jest")).unwrap(),
            "runs code\n"
        );
        // An entry of the `.bin` that cannot be listed fails the placing.
        assert!(
            crate::fault::during("fs.read_dir entry", || place_launchers(&tools, &copy)).is_err()
        );
        // A name that is no text names no tool, where the system allows one.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"\xff");
            assert_eq!(
                launcher_on(false, &source_tools(), Path::new("/s"), &tools, name),
                None
            );
        }
        gone(&root);
    }

    #[test]
    fn tools_named_by_the_variable_are_judges_too() {
        let named = OsString::from("eslint, ,../bin/x,a\\b,stylelint");
        let tools = source_tools_naming(SOURCE_TOOLS, Some(named));
        assert!(tools.contains("eslint") && tools.contains("stylelint"));
        assert!(tools.contains("biome"));
        assert_eq!(tools.len(), SOURCE_TOOLS.len() + 2, "{tools:?}");
        assert_eq!(
            source_tools_naming(SOURCE_TOOLS, None).len(),
            SOURCE_TOOLS.len()
        );
    }

    #[test]
    fn a_windows_name_with_another_extension_gets_no_launcher() {
        let judges = BTreeSet::from(["biome".to_owned()]);
        assert_eq!(
            launcher_on(
                true,
                &judges,
                Path::new("supercov.exe"),
                Path::new("."),
                OsStr::new("biome.exe")
            ),
            None
        );
    }

    #[test]
    fn a_bin_that_is_a_link_gets_no_launchers() {
        // A link leads to a `.bin` that is not the workspace's own: a
        // launcher written there would be written into the project.
        let (place, root) = workspace();
        let workspace = place.workspace();
        let tools = root.join("node_modules").join(".bin");
        fs::create_dir_all(&tools).unwrap();
        fs::write(tools.join("oxlint"), "the project's own\n").unwrap();
        let copy = workspace.join("packages/app/node_modules/.bin");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&tools, &copy).unwrap();

        place_launchers(&tools, &copy).unwrap();

        assert_eq!(
            fs::read_to_string(tools.join("oxlint")).unwrap(),
            "the project's own\n"
        );
        gone(&root);
    }

    #[test]
    fn a_view_follows_what_the_workspace_has() {
        let (place, root) = workspace();
        let (workspace, view) = (place.workspace(), place.root());
        // A link, a named pipe, a rewritten file whose authored text is
        // gone, and the project's own `.git`.
        std::os::unix::fs::symlink("README.md", workspace.join("readme")).unwrap();
        use std::os::unix::ffi::OsStringExt;
        let pipe =
            std::ffi::CString::new(workspace.join("pipe").into_os_string().into_vec()).unwrap();
        // SAFETY: `pipe` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        fs::write(workspace.join("src/b.js"), "probe(); const b = 2;\n").unwrap();
        fs::write(
            workspace.join(".supercov/node_modules/authored-sources.json"),
            "[\"src/a.js\", \"src/b.js\"]",
        )
        .unwrap();
        fs::create_dir(workspace.join(".git")).unwrap();
        fs::write(workspace.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        // The project's dependencies are not installed.
        fs::remove_dir(root.join("node_modules")).unwrap();
        fs::create_dir_all(&view).unwrap();
        fs::write(view.join("stale.txt"), "from an earlier tool\n").unwrap();
        fs::write(
            view.join("src"),
            "a file where the workspace has a directory\n",
        )
        .unwrap();

        let state = refresh(&place, Some(&root)).unwrap();

        assert_eq!(
            fs::read_link(view.join("readme")).unwrap(),
            Path::new("README.md")
        );
        assert!(!view.join("pipe").exists());
        assert_eq!(
            fs::read_to_string(view.join("src/b.js")).unwrap(),
            "probe(); const b = 2;\n"
        );
        assert!(state.linked.contains(Path::new("project/src/b.js")));
        assert_eq!(
            fs::read_link(view.join("node_modules")).unwrap(),
            workspace.join("node_modules")
        );
        assert_eq!(
            fs::read_to_string(view.join(".git/HEAD")).unwrap(),
            "ref: refs/heads/main\n"
        );
        assert!(!view.join("stale.txt").exists());

        // A tool that writes over the authored text in the view is given it
        // back by the next refresh.
        fs::write(view.join("src/a.js"), "const a = 'mangled';\n").unwrap();
        refresh(&place, Some(&root)).unwrap();
        assert_eq!(
            fs::read_to_string(view.join("src/a.js")).unwrap(),
            "const a = 1;\n"
        );

        // What the tool did in the project's `.git` and the links it made are
        // the workspace's.
        fs::write(view.join(".git/FETCH_HEAD"), "").unwrap();
        std::os::unix::fs::symlink("src/a.js", view.join("main")).unwrap();
        // One gone again before it could be read is passed over.
        crate::fault::during("view-link", || reconcile(&place, &state)).unwrap();
        assert!(fs::symlink_metadata(workspace.join("main")).is_err());
        reconcile(&place, &state).unwrap();
        assert!(workspace.join(".git/FETCH_HEAD").is_file());
        assert_eq!(
            fs::read_link(workspace.join("main")).unwrap(),
            Path::new("src/a.js")
        );
        gone(&root);
    }

    #[test]
    fn a_file_left_in_a_view_is_gone_at_the_next_refresh() {
        let (place, root) = workspace();
        let view = place.root();
        refresh(&place, Some(&root)).unwrap();
        fs::write(view.join("stale.txt"), "from an earlier tool\n").unwrap();
        refresh(&place, Some(&root)).unwrap();
        assert!(!view.join("stale.txt").exists());
        assert!(view.join(".git").is_dir());
        gone(&root);
    }

    #[test]
    fn a_file_a_tool_made_a_directory_is_a_directory_in_the_workspace() {
        let (place, root) = workspace();
        let (workspace, view) = (place.workspace(), place.root());
        let state = refresh(&place, Some(&root)).unwrap();
        fs::remove_file(view.join("README.md")).unwrap();
        fs::create_dir(view.join("README.md")).unwrap();
        fs::write(view.join("README.md/index.md"), "read me\n").unwrap();

        reconcile(&place, &state).unwrap();

        assert_eq!(
            fs::read_to_string(workspace.join("README.md/index.md")).unwrap(),
            "read me\n"
        );
        gone(&root);
    }

    #[test]
    fn a_change_to_a_file_the_run_has_no_authored_text_of_is_kept_back() {
        let (place, root) = workspace();
        let workspace = place.workspace();
        let changed = changed_path(&workspace, Path::new("src/new.js"));
        fs::create_dir_all(changed.parent().unwrap()).unwrap();
        fs::write(&changed, "const n = 1\n").unwrap();

        let changes = apply_source_changes(&root, &workspace).unwrap();

        assert_eq!(changes.kept_back, [PathBuf::from("src/new.js")]);
        assert!(!root.join("src/new.js").exists());
        gone(&root);
    }
}
