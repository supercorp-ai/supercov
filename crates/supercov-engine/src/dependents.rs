//! The packages that use the project from beside it.
//!
//! A test calls `third` from the registry, whose peer is `own`, and `own` is
//! a package of the project's: pnpm links it beside `third` in its store, npm
//! and Yarn leave both in the root `node_modules`. The copy of a run has a
//! link to each installed package, whose files are then those of the
//! checkout, and there `third` finds the checkout's `own`: a second one beside
//! the copy's. `tsc` sees two classes where there is one, Vitest and a bundler
//! load both, and where the command builds `own` first, `third` finds no build
//! at all. For a run of one package of a repository each of the others is a
//! link too, and `test-utils`, which its tests share, finds a second one.
//!
//! So the copy has each package that uses the project whole, whether it does
//! by itself or through another: what such a package looks for is found from
//! where it is. It has only those that the project uses in turn. A library
//! has many users in its repository, and its tests load few of them.
//!
//! The copy starts without the project's build, though, which is what most
//! packages are entered by. Where the checkout has one and the command makes
//! none, those that use the project have the checkout's, unless some of what
//! they import is in the source: then the copy has that build too.

use crate::ant_build::normalized;
use crate::fault_fs as fs;
use crate::javascript_run::BUILD_OUTPUTS;
use crate::lifecycle::atomic_cache_write;
use crate::project_discovery::{command_builds, source_file};
use crate::threads::parallel_map;
use crate::workspace::{enclosing_tree, is_left_out};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

const MODULES: &str = "node_modules";

/// Where a package manager keeps each package apart, with links beside it to
/// those it uses: pnpm, Bun, and Yarn and npm.
const STORES: [&str; 3] = [".pnpm", ".bun", ".store"];

/// What was found of an installation, until the next one.
const KEPT: &str = ".supercov/cache/own-dependents.json";

/// What was found of a run's project, in its copy.
const IN_COPY: &str = ".supercov/own-dependents.json";

/// Where a manifest names the files that are imported of its package.
const ENTRIES: [&str; 7] = [
    "browser",
    "exports",
    "main",
    "module",
    "types",
    "typesVersions",
    "typings",
];

/// Which of what a manifest names a package may import.
const INSTALLED: [&str; 3] = ["dependencies", "peerDependencies", "optionalDependencies"];

/// One of the repository's own is imported where it is developed, too.
const DEVELOPED: [&str; 4] = [
    "dependencies",
    "peerDependencies",
    "optionalDependencies",
    "devDependencies",
];

/// The project, and the tree its copy is laid out in. Every package is known
/// by its path in the tree: one in a store by the path of what holds it with
/// its links.
#[derive(Clone, Debug)]
pub(crate) struct Packages {
    /// The repository the project is a package of, or the project itself: a
    /// path without links.
    pub(crate) tree: PathBuf,
    pub(crate) project: PathBuf,
}

/// The packages that use the project.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Dependents {
    packages: BTreeSet<PathBuf>,
    /// Each `node_modules` around the project that has a name for it or for
    /// one of them.
    around: BTreeSet<PathBuf>,
    /// The project, where its copy has what is imported of it.
    project: Option<PathBuf>,
    /// The folders of the checkout's build that its copy has for that.
    built: BTreeSet<PathBuf>,
}

/// What is in one `node_modules`.
#[derive(Default)]
struct Names {
    /// Where each package is, by the name it is imported by.
    all: BTreeMap<PathBuf, PathBuf>,
    /// Those that are in it themselves.
    here: Vec<PathBuf>,
}

/// A directory from the project up to the tree, and what all below it finds
/// there.
struct Level<'a> {
    directory: &'a Path,
    names: Names,
}

/// What each package uses.
type Users = BTreeMap<PathBuf, BTreeSet<PathBuf>>;

#[derive(Serialize, Deserialize)]
struct Kept {
    installation: String,
    users: Users,
}

impl Dependents {
    /// Those that the project uses, as `command` tests it.
    pub(crate) fn of(packages: &Packages, command: &[String]) -> Self {
        let project = &packages.project;
        let levels = project.ancestors();
        let levels = levels.map(|directory| Level {
            directory,
            names: packages.names(directory),
        });
        let levels = levels.collect::<Vec<_>>();
        let mut users = packages.installed(&levels);
        let mut uses = packages.uses(project, &levels[0].names, &levels);
        // What is installed in the project is for all that is developed there.
        let within = users.keys().filter(|user| user.starts_with(project));
        uses.extend(within.cloned());
        let shared = packages.shared(&levels);
        let next = uses.iter().chain(shared.values()).cloned();
        packages.add_beside(&levels, next.collect(), &mut users);
        let names = levels.iter().flat_map(|level| level.names.all.values());
        let used = users.values().flatten().chain(names);
        let used = used.filter(|package| packages.is_ours(package));
        let mut used = used.cloned().collect::<BTreeSet<_>>();
        let is_used = used.contains(project);
        let built = is_used.then(|| packages.entered(command)).flatten();
        if built.is_none() {
            used.remove(project);
        }
        let mut found = through(used.clone(), &users);
        let shared = shared.into_iter();
        let shared = shared.filter(|(_, package)| found.contains(package));
        uses.extend(packages.named(shared.collect(), command));
        let reached = reached(uses, &users);
        // The copy has those that are developed in the project as it is.
        found.retain(|package| reached.contains(package) && !packages.is_ours(package));
        let in_copy = |package: &PathBuf| used.contains(package) || found.contains(package);
        let around = levels.iter().skip(1).filter_map(|level| {
            let modules = level.directory.join(MODULES);
            let names_one = level.names.all.values().any(in_copy);
            let has_one = || found.iter().any(|package| package.starts_with(&modules));
            (names_one || has_one()).then_some(modules)
        });
        Self {
            around: around.collect(),
            project: built.is_some().then(|| project.clone()),
            built: built.unwrap_or_default(),
            packages: found,
        }
    }

    /// Those that were found for the copy `workspace`.
    pub(crate) fn in_copy(workspace: &Path) -> Self {
        // fault-site: dependents.in-copy
        let found = fs::read(workspace.join(IN_COPY)).ok();
        let found = found.and_then(|found| serde_json::from_slice(&found).ok());
        found.unwrap_or_default()
    }

    /// Leaves them in the copy `workspace` for a program that lays its
    /// packages out again.
    pub(crate) fn leave_in(&self, workspace: &Path) -> std::io::Result<()> {
        if *self == Self::default() {
            return Ok(());
        }
        let path = workspace.join(IN_COPY);
        // fault-site: dependents.leave-in.create-dir-all
        fs::create_dir_all(path.parent().expect("it is in Supercov's own directory"))?;
        // A path that is no text cannot be written: then it finds none.
        let text = serde_json::to_vec(self).unwrap_or_default();
        // fault-site: dependents.leave-in.write
        fs::write(&path, text)
    }

    /// Whether the package at `path` is one of them.
    pub(crate) fn hold(&self, path: &Path) -> bool {
        self.packages.contains(path)
    }

    /// Whether what leads to the package at `path` leads to the copy: it is
    /// one of them, or the project.
    pub(crate) fn have(&self, path: &Path) -> bool {
        self.hold(path) || self.project.as_deref() == Some(path)
    }

    /// The folders of the checkout's build that the project's copy has.
    pub(crate) fn built(&self) -> &BTreeSet<PathBuf> {
        &self.built
    }

    /// Whether one of them is somewhere in the directory `path`.
    pub(crate) fn any_in(&self, path: &Path) -> bool {
        let mut packages = self.packages.iter();
        packages.any(|package| package != path && package.starts_with(path))
    }

    /// Whether the directory `path` is a `node_modules` around the project
    /// that leads to it or to one of them.
    pub(crate) fn are_named_in(&self, path: &Path) -> bool {
        self.around.contains(path)
    }
}

/// Whether `name`, in a `node_modules`, is a store.
pub(crate) fn is_store(name: &OsStr) -> bool {
    STORES.iter().any(|store| name == *store)
}

/// Whether `package` is one that is developed here.
fn is_own(package: &Path) -> bool {
    !package.iter().any(|part| part == MODULES)
}

/// What a link in the tree leads to.
#[derive(Debug, PartialEq)]
enum Leads {
    /// A directory that is developed here.
    Own(PathBuf),
    /// A package in a store.
    Stored(PathBuf),
    Elsewhere,
}

impl Packages {
    /// The project at `root`, a path without links, and what is around it.
    pub(crate) fn of(root: &Path) -> Self {
        let around = enclosing_tree(root);
        let (tree, project) = around.unwrap_or_else(|| (root.into(), PathBuf::new()));
        Self { tree, project }
    }

    /// Whether `package` is the project, or one that is developed in it.
    pub(crate) fn is_ours(&self, package: &Path) -> bool {
        is_own(package) && package.starts_with(&self.project)
    }

    /// Which folders of the checkout's build the project's copy needs, so that
    /// it has what is imported of it as `command` runs. None where all of that
    /// is in such a folder: then it is the checkout's.
    fn entered(&self, command: &[String]) -> Option<BTreeSet<PathBuf>> {
        let root = self.root();
        let manifest = manifest(&root);
        let mut entries = Vec::new();
        for entry in ENTRIES.iter().filter_map(|field| manifest.get(field)) {
            strings(entry, &mut entries);
        }
        if manifest.get("main").or(manifest.get("exports")).is_none() {
            entries.push("index");
        }
        let build = |path: &Path| {
            let folder = path.iter().next()?;
            let is_built = BUILD_OUTPUTS.iter().any(|output| folder == *output);
            (is_built && is_left_out(path) && root.join(folder).is_dir()).then(|| folder.into())
        };
        let (mut built, mut has_source) = (BTreeSet::<PathBuf>::new(), false);
        for entry in entries {
            let entry = normalized(Path::new(entry));
            if let Some(folder) = build(&entry) {
                built.insert(folder);
                continue;
            }
            let entry = entry.to_string_lossy();
            let directory = |path: &str| Path::new(path).parent().map(Path::to_owned);
            if entry.contains('*') {
                // `./src/*.ts` stands for each file there.
                let directory = directory(&entry).unwrap_or_default();
                has_source |= is_source(&entry) && root.join(directory).is_dir();
                continue;
            }
            let ends = ["", ".js", ".ts", "/index.js", "/index.ts"];
            let files = ends.iter().map(|end| format!("{entry}{end}"));
            // `"main": "."` is the package itself, not the file system's root.
            let mut files = files.map(|file| file.trim_start_matches('/').to_owned());
            let Some(file) = files.find(|file| root.join(file).is_file()) else {
                continue;
            };
            has_source |= is_source(&file);
            // `module.exports = require("./dist/own.cjs")` in `index.js`.
            // fault-site: dependents.entry
            let text = fs::read(root.join(&file)).unwrap_or_default();
            let texts = text.split(|byte| matches!(byte, b'"' | b'\'' | b'`'));
            let texts = texts.filter(|text| text.starts_with(b"."));
            let texts = texts.filter_map(|text| std::str::from_utf8(text).ok());
            let directory = directory(&file).unwrap_or_default();
            built.extend(texts.filter_map(|text| build(&normalized(&directory.join(text)))));
        }
        if built.is_empty() || command_builds(&root, command) {
            return Some(BTreeSet::new());
        }
        has_source.then_some(built)
    }

    /// The project.
    pub(crate) fn root(&self) -> PathBuf {
        self.tree.join(&self.project)
    }

    /// What `link` leads to: it says `to`.
    fn leads(&self, link: &Path, to: &Path) -> Leads {
        let directory = link.parent().expect("a link is in a directory");
        let to = normalized(&self.tree.join(directory).join(to));
        let Ok(local) = to.strip_prefix(&self.tree) else {
            return Leads::Elsewhere;
        };
        let parts = || local.components().map(Component::as_os_str);
        if parts().any(|part| part == ".supercov") {
            return Leads::Elsewhere;
        }
        let Some(modules) = parts().position(|part| part == MODULES) else {
            return Leads::Own(local.into());
        };
        let stored = parts().nth(modules + 1).is_some_and(is_store);
        if stored && parts().nth(modules + 2).is_some() {
            Leads::Stored(parts().take(modules + 3).collect())
        } else {
            Leads::Elsewhere
        }
    }

    /// The package `link` leads to, which says `to`. One that is neither
    /// developed here nor in a store is known by the link.
    pub(crate) fn package(&self, link: &Path, to: &Path) -> PathBuf {
        match self.leads(link, to) {
            Leads::Own(local) if local.starts_with(&self.project) => local,
            // `packages/a/dist` is what is published of `packages/a`, and
            // looks for what it uses from there.
            Leads::Own(local) => {
                let up = local.ancestors();
                let mut up = up.take_while(|up| !self.project.starts_with(up));
                let whole = up.find(|up| self.tree.join(up).join(MODULES).is_dir());
                whole.unwrap_or(&local).to_owned()
            }
            Leads::Stored(package) => package,
            Leads::Elsewhere => link.into(),
        }
    }

    /// The links at `there`, which is `modules`, a directory of packages, or
    /// a copy of it, that lead to a package of the project's own: the name of
    /// each, and where in the project that is.
    pub(crate) fn own_links(&self, there: &Path, modules: &Path) -> Vec<(PathBuf, PathBuf)> {
        let links = listed(there).links.into_iter();
        let own = links.filter_map(|(name, to)| {
            let local = self.own(&modules.join(&name), &to)?;
            Some((name, local))
        });
        own.collect()
    }

    /// Where in the project the package is that `link`, which says `to`, leads
    /// to, if it is one of the project's own.
    pub(crate) fn own(&self, link: &Path, to: &Path) -> Option<PathBuf> {
        let Leads::Own(local) = self.leads(link, to) else {
            return None;
        };
        local.strip_prefix(&self.project).ok().map(Path::to_owned)
    }

    /// What `package` finds in its own `node_modules`.
    fn names(&self, package: &Path) -> Names {
        let modules = package.join(MODULES);
        let listed = listed(&self.tree.join(&modules));
        let here = listed.packages.iter();
        let here = here.map(|name| (name.clone(), modules.join(name)));
        let links = listed.links.into_iter();
        let links = links.map(|(name, to)| {
            let package = self.package(&modules.join(&name), &to);
            (name, package)
        });
        Names {
            all: here.chain(links).collect(),
            here: listed.packages,
        }
    }

    /// The installed packages that use one that is developed here, by itself
    /// or through another.
    fn installed(&self, levels: &[Level<'_>]) -> Users {
        let mut named = levels.iter().flat_map(|level| level.names.all.values());
        let named = named.any(|package| is_own(package));
        let stores = levels.iter().flat_map(|level| {
            let modules = level.directory.join(MODULES);
            STORES.map(|store| modules.join(store))
        });
        let stores = stores.filter(|store| may_use_own(&self.tree.join(store)));
        let stores = stores.collect::<Vec<_>>();
        if !named && stores.is_empty() {
            return Users::new();
        }
        let root = self.root();
        let installation = levels
            .iter()
            .map(|level| self.installation(level.directory));
        let installation = installation.collect::<Vec<_>>().join(" ");
        // fault-site: dependents.kept
        let kept = fs::read(root.join(KEPT)).ok();
        let kept = kept.and_then(|kept| serde_json::from_slice::<Kept>(&kept).ok());
        if let Some(kept) = kept.filter(|kept| kept.installation == installation) {
            return kept.users;
        }
        let mut users = Users::new();
        for store in stores {
            users.extend(self.stored(&store));
        }
        if named {
            let in_each = levels.iter();
            users.extend(
                in_each.flat_map(|level| self.side_by_side(level.directory, &level.names, levels)),
            );
            // Each package of the project's own has some to itself, too.
            let own = self.own_links(&root.join(MODULES), &self.project.join(MODULES));
            for (_, local) in own {
                let package = self.project.join(local);
                if package != self.project {
                    let names = self.names(&package);
                    users.extend(self.side_by_side(&package, &names, levels));
                }
            }
        }
        let own = users.values().flatten().filter(|package| is_own(package));
        let own = own.cloned().collect::<BTreeSet<_>>();
        let found = through(own, &users);
        users.retain(|package, _| found.contains(package));
        for uses in users.values_mut() {
            uses.retain(|package| is_own(package) || found.contains(package));
        }
        let kept = Kept {
            installation,
            users,
        };
        // fault-site: dependents.keep
        let keep = |text: Vec<u8>| atomic_cache_write(&root, &root.join(KEPT), &text);
        let _ = serde_json::to_vec(&kept).map(keep);
        kept.users
    }

    /// The packages of a store.
    fn stored(&self, store: &Path) -> Users {
        // fault-site: dependents.store
        let entries = fs::read_dir(self.tree.join(store)).into_iter().flatten();
        let entries = entries.flatten().map(|entry| store.join(entry.file_name()));
        let entries = entries.collect::<Vec<_>>();
        let uses = parallel_map(&entries, |entry| {
            self.names(entry).all.into_values().collect()
        });
        entries.iter().cloned().zip(uses).collect()
    }

    /// The packages that are in the `node_modules` of `holder` themselves, as
    /// npm and Yarn install them. It has `names`.
    fn side_by_side(&self, holder: &Path, names: &Names, levels: &[Level<'_>]) -> Users {
        let uses = parallel_map(&names.here, |name| {
            let package = &names.all[name];
            let mut needed = BTreeSet::new();
            needs(&self.tree.join(package), &mut Vec::new(), &mut needed);
            let find = |name: &PathBuf| names.all.get(name).or_else(|| above(levels, holder, name));
            let uses = needed.iter().filter_map(find).cloned();
            (package.clone(), uses.collect())
        });
        uses.into_iter().collect()
    }

    /// What `package`, one that is developed here, uses. It has `names` in its
    /// own `node_modules`.
    fn uses(&self, package: &Path, names: &Names, levels: &[Level<'_>]) -> BTreeSet<PathBuf> {
        let manifest = manifest(&self.tree.join(package));
        let mut declared = declared(&manifest, &INSTALLED);
        let mut developed = self::declared(&manifest, &["devDependencies"]);
        // Published, it has whatever it imports installed with it. What only
        // its own tests need is no part of the project's.
        if self.is_ours(package) || !is_published(&manifest) {
            declared.append(&mut developed);
        }
        let here = names.all.iter();
        let here = here.filter(|(name, _)| declared.contains(*name) || !developed.contains(*name));
        let others = declared.iter();
        let others = others.filter(|name| !names.all.contains_key(*name));
        let others = others.filter_map(|name| above(levels, package, name));
        here.map(|(_, package)| package)
            .chain(others)
            .cloned()
            .collect()
    }

    /// What the directories around the project declare: every package in them
    /// finds it by its name.
    fn shared(&self, levels: &[Level<'_>]) -> BTreeMap<PathBuf, PathBuf> {
        let mut shared = BTreeMap::new();
        for level in levels.iter().skip(1) {
            let manifest = manifest(&self.tree.join(level.directory));
            for name in declared(&manifest, &DEVELOPED) {
                if let Some(package) = level.names.all.get(&name) {
                    shared.entry(name).or_insert_with(|| package.clone());
                }
            }
        }
        shared
    }

    /// Which of `shared` the project's code names, or `command` does. Each has
    /// the project itself among what it uses.
    fn named(&self, shared: BTreeMap<PathBuf, PathBuf>, command: &[String]) -> Vec<PathBuf> {
        if shared.is_empty() {
            return Vec::new();
        }
        let names = shared.keys().map(|name| name.as_os_str());
        let names = names.map(OsStr::as_encoded_bytes).collect::<Vec<_>>();
        let named_in = |text: &[u8]| {
            let is_in = |name: &&[u8]| memchr::memmem::find(text, name).is_some();
            names.iter().map(is_in).collect::<Vec<_>>()
        };
        let mut named = parallel_map(&code_in(&self.root()), |file| {
            // fault-site: dependents.named
            named_in(&fs::read(file).unwrap_or_default())
        });
        named.push(named_in(command.join(" ").as_bytes()));
        let packages = shared.values().enumerate();
        let packages = packages.filter(|(at, _)| named.iter().any(|text| text[*at]));
        packages.map(|(_, package)| package.clone()).collect()
    }

    /// Adds the packages of the repository among `next`, what the project
    /// uses, and those that they use. The rest of those that use the project
    /// are no part of its tests.
    fn add_beside(&self, levels: &[Level<'_>], mut next: BTreeSet<PathBuf>, users: &mut Users) {
        if levels.len() == 1 {
            return;
        }
        let mut seen = BTreeSet::new();
        while let Some(package) = next.pop_first() {
            if !seen.insert(package.clone()) {
                continue;
            }
            if let Some(uses) = users.get(&package) {
                next.extend(uses.iter().cloned());
                continue;
            }
            // What the project is in is never whole.
            if !is_own(&package) || self.project.starts_with(&package) {
                continue;
            }
            let names = self.names(&package);
            users.extend(self.side_by_side(&package, &names, levels));
            // Installed for it alone, it has a store of its own.
            for store in STORES.map(|store| package.join(MODULES).join(store)) {
                if may_use_own(&self.tree.join(&store)) {
                    users.extend(self.stored(&store));
                }
            }
            let uses = self.uses(&package, &names, levels);
            next.extend(uses.iter().cloned());
            users.insert(package, uses);
        }
    }

    /// What changes in the `node_modules` of `directory` with each
    /// installation, whatever makes it.
    fn installation(&self, directory: &Path) -> String {
        let modules = self.tree.join(directory).join(MODULES);
        let notes = [
            "",
            ".pnpm",
            ".bun",
            ".store",
            ".modules.yaml",
            ".pnpm/lock.yaml",
            ".package-lock.json",
            ".yarn-integrity",
            ".yarn-state.yml",
            "../bun.lock",
            "../bun.lockb",
        ];
        let notes = notes.map(|note| {
            // fault-site: dependents.installation
            let Ok(metadata) = fs::metadata(modules.join(note)) else {
                return "-".to_owned();
            };
            let modified = metadata.modified().ok();
            let modified = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
            let modified = modified.unwrap_or_default().as_nanos();
            format!("{modified}/{}", metadata.len())
        });
        format!("{} {}", env!("CARGO_PKG_VERSION"), notes.join(" "))
    }
}

/// The package that one at `from` finds by `name` in a directory it is in.
fn above<'a>(levels: &'a [Level<'_>], from: &Path, name: &Path) -> Option<&'a PathBuf> {
    let above = levels
        .iter()
        .filter(|level| from.starts_with(level.directory));
    let mut above = above.filter(|level| from != level.directory);
    above.find_map(|level| level.names.all.get(name))
}

/// What is in a directory of packages, each by its name.
#[derive(Default)]
struct Listed {
    packages: Vec<PathBuf>,
    /// Each link, and what it says.
    links: Vec<(PathBuf, PathBuf)>,
}

fn listed(modules: &Path) -> Listed {
    let mut found = Listed::default();
    found.add(modules, Path::new(""));
    found
}

impl Listed {
    /// Adds what is in `directory` of `modules`: that itself, or a scope.
    fn add(&mut self, modules: &Path, directory: &Path) {
        // fault-site: dependents.listed
        let entries = fs::read_dir(modules.join(directory)).into_iter().flatten();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let path = directory.join(&name);
            if begins(&name, b'.') {
                continue;
            }
            match fs::file_type(&entry) {
                Ok(kind) if kind.is_symlink() => {
                    let to = fs::read_link(entry.path()).ok();
                    self.links.extend(to.map(|to| (path, to)));
                }
                Ok(kind) if kind.is_dir() && begins(&name, b'@') => self.add(modules, &path),
                Ok(kind) if kind.is_dir() => self.packages.push(path),
                _ => {}
            }
        }
    }
}

fn begins(name: &OsStr, with: u8) -> bool {
    name.as_encoded_bytes().first() == Some(&with)
}

/// Whether a package in the store at `path` may use one that is developed
/// here.
fn may_use_own(path: &Path) -> bool {
    // pnpm's own note of what it installed: what uses such a package says
    // `link:`, as every package that is developed here does before those.
    // fault-site: dependents.lock
    let Ok(lock) = fs::read(path.join("lock.yaml")) else {
        return path.is_dir();
    };
    let find = |text: &[u8], what: &str| memchr::memmem::find(text, what.as_bytes());
    let packages = find(&lock, "\npackages:").map(|at| &lock[at..]);
    packages.is_some_and(|packages| find(packages, " link:").is_some())
}

fn manifest(package: &Path) -> Value {
    // fault-site: dependents.manifest
    let manifest = fs::read(package.join("package.json")).ok();
    let manifest = manifest.and_then(|text| serde_json::from_slice(&text).ok());
    manifest.unwrap_or_default()
}

/// Whether the file at `path` is code, and no declaration of what other code
/// has.
fn is_source(path: &str) -> bool {
    let mut declarations = [".d.ts", ".d.mts", ".d.cts"].iter();
    source_file(Path::new(path)) && !declarations.any(|end| path.ends_with(end))
}

/// Adds each text in `value`, however deep.
fn strings<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => found.push(text),
        Value::Array(values) => values.iter().for_each(|value| strings(value, found)),
        Value::Object(values) => values.values().for_each(|value| strings(value, found)),
        _ => {}
    }
}

/// Whether the package with `manifest` is one that others install.
fn is_published(manifest: &Value) -> bool {
    let version = manifest.get("version").and_then(Value::as_str);
    manifest.get("private") != Some(&Value::Bool(true))
        && version.is_some_and(|version| version != "0.0.0")
}

/// The files with code in the project at `root`, and those that say how it
/// runs.
fn code_in(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    add_code(root, Path::new(""), &mut found);
    found
}

/// Adds those in `directory` of `root`.
fn add_code(root: &Path, directory: &Path, found: &mut Vec<PathBuf>) {
    // fault-site: dependents.code-in
    let entries = fs::read_dir(root.join(directory)).into_iter().flatten();
    for entry in entries.flatten() {
        let path = directory.join(entry.file_name());
        if is_left_out(&path) {
            continue;
        }
        match fs::file_type(&entry) {
            Ok(kind) if kind.is_dir() => add_code(root, &path, found),
            Ok(kind) if kind.is_file() && has_code(&path) => found.push(entry.path()),
            _ => {}
        }
    }
}

/// Whether the file at `path` is code, or one that tells a tool what to do.
fn has_code(path: &Path) -> bool {
    let Some(ending) = path.extension().and_then(OsStr::to_str) else {
        return true;
    };
    source_file(path) || matches!(ending, "astro" | "json" | "svelte" | "vue" | "yaml" | "yml")
}

/// The names in `manifest` of each of `kinds`.
fn declared(manifest: &Value, kinds: &[&str]) -> BTreeSet<PathBuf> {
    let names = kinds
        .iter()
        .filter_map(|kind| manifest.get(kind)?.as_object());
    names
        .flat_map(|names| names.keys().map(PathBuf::from))
        .collect()
}

/// Adds what the installed package at `path` and those installed in it need
/// from beside it. `nearer` is what each that it is in has inside.
fn needs(path: &Path, nearer: &mut Vec<BTreeSet<PathBuf>>, needed: &mut BTreeSet<PathBuf>) {
    let modules = path.join(MODULES);
    let within = listed(&modules);
    let links = within.links.into_iter().map(|(name, _)| name);
    nearer.push(within.packages.iter().cloned().chain(links).collect());
    let names = declared(&manifest(path), &INSTALLED).into_iter();
    needed.extend(names.filter(|name| !nearer.iter().any(|within| within.contains(name))));
    for package in within.packages {
        needs(&modules.join(package), nearer, needed);
    }
    nearer.pop();
}

/// The packages `next`, and all they use.
fn reached(mut next: BTreeSet<PathBuf>, users: &Users) -> BTreeSet<PathBuf> {
    let mut reached = BTreeSet::new();
    while let Some(package) = next.pop_first() {
        if reached.insert(package.clone()) {
            next.extend(users.get(&package).into_iter().flatten().cloned());
        }
    }
    reached
}

/// The packages that use one of `used`, or one that does.
fn through(mut used: BTreeSet<PathBuf>, users: &Users) -> BTreeSet<PathBuf> {
    let mut by_used = BTreeMap::<&Path, Vec<&PathBuf>>::new();
    for (user, uses) in users {
        for used in uses {
            by_used.entry(used).or_default().push(user);
        }
    }
    let mut found = BTreeSet::new();
    while let Some(next) = used.pop_first() {
        for user in by_used.get(&*next).into_iter().flatten() {
            if found.insert((*user).clone()) {
                used.insert((*user).clone());
            }
        }
    }
    found
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;
    use std::os::unix::fs::symlink;

    /// A directory with `files`, and with `links`: where each is, and what it
    /// says.
    fn tree(files: &[(&str, &str)], links: &[(&str, &str)]) -> TestDirectory {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let number = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("supercov-dependents-{}-{number}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).unwrap();
        let root = TestDirectory::adopt(root.canonicalize().unwrap());
        write(&root, files);
        for (link, to) in links {
            let link = root.join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(to, link).unwrap();
        }
        root
    }

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (file, text) in files {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    fn packages(tree: &Path, project: &str) -> Packages {
        Packages {
            tree: tree.into(),
            project: project.into(),
        }
    }

    fn paths(paths: &[&str]) -> BTreeSet<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    const VITEST: [&str; 3] = ["npx", "vitest", "run"];

    /// Those of the project at `project`, tested by `command`.
    fn of(tree: &Path, project: &str, command: &[&str]) -> Dependents {
        let command = command.iter().map(|word| (*word).into());
        Dependents::of(&packages(tree, project), &command.collect::<Vec<_>>())
    }

    #[test]
    fn a_link_leads_to_a_package_developed_here_or_to_one_in_a_store() {
        let tree = tree(
            &[
                ("packages/a/dist/index.js", ""),
                ("packages/a/node_modules/x/index.js", ""),
                ("packages/own/part/index.js", ""),
            ],
            &[],
        );
        let packages = packages(&tree, "packages/own");
        let linked = |link: &str, to: &str| packages.package(Path::new(link), Path::new(to));
        for (link, to, package) in [
            ("node_modules/own", "../packages/own", "packages/own"),
            (
                "node_modules/part",
                "../packages/own/part",
                "packages/own/part",
            ),
            ("node_modules/a", "../packages/a", "packages/a"),
            // What is published of it looks for what it uses from there.
            ("node_modules/a", "../packages/a/dist", "packages/a"),
            // The project is in it, so it is no package beside it.
            ("node_modules/all", "../packages", "packages"),
            ("node_modules/b", "../packages/b/dist", "packages/b/dist"),
            (
                "packages/own/node_modules/x",
                "../../../node_modules/.pnpm/x@1/node_modules/x",
                "node_modules/.pnpm/x@1",
            ),
            (
                "node_modules/.bun/y@1/node_modules/@s/x",
                "../../../x@1/node_modules/@s/x",
                "node_modules/.bun/x@1",
            ),
            (
                "node_modules/x",
                ".store/x-npm-1/package",
                "node_modules/.store/x-npm-1",
            ),
            // One that is hoisted, a store itself, what is not in the tree, and
            // what is Supercov's are known by the link.
            (
                "node_modules/x",
                "../packages/a/node_modules/x",
                "node_modules/x",
            ),
            ("node_modules/x", ".pnpm", "node_modules/x"),
            ("node_modules/x", "../../elsewhere/x", "node_modules/x"),
            ("node_modules/x", "../.supercov/x", "node_modules/x"),
        ] {
            assert_eq!(linked(link, to), Path::new(package), "{link} -> {to}");
        }
        let absolute = tree.join("packages/a");
        assert_eq!(
            linked("node_modules/a", absolute.to_str().unwrap()),
            Path::new("packages/a")
        );
    }

    /// pnpm's layout: `third` has `own` as its peer and `fourth` uses it,
    /// `fifth` neither.
    fn pnpm() -> TestDirectory {
        let store = |path: &str| format!("node_modules/.pnpm/{path}");
        let manifest = "{}";
        let files = [
            store("third@1/node_modules/third/package.json"),
            store("fourth@1/node_modules/fourth/package.json"),
            store("fifth@1/node_modules/fifth/package.json"),
            "packages/own/package.json".into(),
            "packages/helper/package.json".into(),
            "packages/other/package.json".into(),
        ];
        let files = files.iter().map(|file| (file.as_str(), manifest));
        let third = "../../../node_modules/.pnpm/third@1/node_modules/third";
        let fourth = "../../../node_modules/.pnpm/fourth@1/node_modules/fourth";
        let fifth = "../../../node_modules/.pnpm/fifth@1/node_modules/fifth";
        let links = [
            (
                store("third@1/node_modules/own"),
                "../../../../packages/own",
            ),
            (
                store("fourth@1/node_modules/third"),
                "../../third@1/node_modules/third",
            ),
            (
                store("fifth@1/node_modules/sixth"),
                "../../sixth@1/node_modules/sixth",
            ),
            ("packages/own/node_modules/fourth".into(), fourth),
            ("packages/own/node_modules/helper".into(), "../../helper"),
            ("packages/own/node_modules/fifth".into(), fifth),
            ("packages/helper/node_modules/third".into(), third),
            ("packages/other/node_modules/own".into(), "../../own"),
        ];
        let links = links.iter().map(|(link, to)| (link.as_str(), *to));
        tree(&files.collect::<Vec<_>>(), &links.collect::<Vec<_>>())
    }

    #[test]
    fn a_package_uses_the_project_by_itself_or_through_another() {
        let tree = pnpm();
        let own = of(&tree, "packages/own", &VITEST);
        assert_eq!(
            own.packages,
            paths(&[
                "node_modules/.pnpm/fourth@1",
                "node_modules/.pnpm/third@1",
                // `other` uses it too, but is no part of its tests.
                "packages/helper",
            ])
        );
        assert_eq!(own.around, paths(&["node_modules"]));
        assert!(own.are_named_in(Path::new("node_modules")));
        assert!(own.hold(Path::new("packages/helper")));
        assert!(!own.hold(Path::new("packages/own")));
        assert!(own.have(Path::new("packages/own")));
        assert!(own.have(Path::new("packages/helper")));
        assert!(!own.have(Path::new("packages/other")));
        assert!(own.any_in(Path::new("packages")));
        assert!(own.any_in(Path::new("node_modules/.pnpm")));
        assert!(!own.any_in(Path::new("packages/helper")));
        // The same for a run of the repository, whose copy has each of its
        // packages.
        let whole = of(&tree, "", &VITEST);
        assert_eq!(
            whole.packages,
            paths(&["node_modules/.pnpm/fourth@1", "node_modules/.pnpm/third@1"])
        );
        assert_eq!(whole.around, paths(&[]));
        // Nothing in it uses `other`, or finds it by its name.
        assert_eq!(of(&tree, "packages/other", &VITEST), Dependents::default());
    }

    #[test]
    fn a_hoisted_package_uses_what_its_manifest_names() {
        let peer = r#"{"peerDependencies": {"own": "*"}, "dependencies": 1}"#;
        let tree = tree(
            &[
                ("node_modules/third/package.json", peer),
                (
                    "node_modules/@s/fourth/package.json",
                    r#"{"dependencies": {"third": "1", "own": "1"}}"#,
                ),
                // One in it needs what is beside it, or in between.
                (
                    "node_modules/nested/package.json",
                    r#"{"dependencies": {"inner": "1"}}"#,
                ),
                (
                    "node_modules/nested/node_modules/inner/package.json",
                    r#"{"optionalDependencies": {"third": "1"}}"#,
                ),
                (
                    "node_modules/apart/package.json",
                    r#"{"dependencies": {"third": "2"}}"#,
                ),
                ("node_modules/apart/node_modules/third/package.json", "{}"),
                // What only its own development needs is not installed.
                (
                    "node_modules/fifth/package.json",
                    r#"{"devDependencies": {"own": "*"}}"#,
                ),
                ("node_modules/broken/package.json", "{"),
                ("node_modules/.hidden/package.json", peer),
                ("node_modules/a-file", ""),
                (
                    "packages/own/package.json",
                    r#"{"devDependencies": {"helper": "*"}}"#,
                ),
                (
                    "packages/helper/package.json",
                    r#"{"devDependencies": {"@s/fourth": "1"}}"#,
                ),
            ],
            &[
                ("node_modules/own", "../packages/own"),
                ("node_modules/helper", "../packages/helper"),
                ("node_modules/a-link", "a-file"),
            ],
        );
        let hoisted = [
            "node_modules/@s/fourth",
            "node_modules/nested",
            "node_modules/third",
        ];
        assert_eq!(of(&tree, "", &VITEST).packages, paths(&hoisted));
        // `nested` uses it too, but nothing that the project uses needs that.
        let own = of(&tree, "packages/own", &VITEST);
        let found = [
            "node_modules/@s/fourth",
            "node_modules/third",
            "packages/helper",
        ];
        assert_eq!(own.packages, paths(&found));
        assert_eq!(own.around, paths(&["node_modules"]));
    }

    /// What a package uses that is developed in the project itself, the
    /// project uses.
    #[test]
    fn a_package_in_the_project_is_the_projects_own() {
        let uses = |name: &str| format!(r#"{{"dependencies": {{"{name}": "*"}}}}"#);
        let (part, helper, own) = (uses("part"), uses("helper"), uses("own"));
        let tree = tree(
            &[
                ("packages/own/package.json", &part),
                ("packages/own/part/package.json", &helper),
                ("packages/helper/package.json", &own),
            ],
            &[
                ("packages/own/node_modules/part", "../part"),
                ("node_modules/own", "../packages/own"),
                ("node_modules/helper", "../packages/helper"),
            ],
        );
        let found = of(&tree, "packages/own", &VITEST);
        assert_eq!(found.packages, paths(&["packages/helper"]));
        // What cannot be listed has nothing in it, and what cannot be read
        // names nothing: that is the manifest of `part`.
        for fault in [
            "fs.read_dir#dependents.listed",
            "fs.read#dependents.manifest@4",
        ] {
            let _ = std::fs::remove_file(tree.join("packages/own").join(KEPT));
            let found = || of(&tree, "packages/own", &VITEST).packages;
            assert_eq!(crate::fault::during(fault, found), paths(&[]), "{fault}");
        }
    }

    /// What was found of the npm packages is kept until something is installed
    /// again, whatever became of it since.
    #[test]
    fn what_uses_the_project_is_read_once_for_each_installation() {
        let tree = pnpm();
        let find = || of(&tree, "packages/own", &VITEST);
        let kept = tree.join("packages/own").join(KEPT);
        let first = find();
        let text = std::fs::read_to_string(&kept).unwrap();
        assert!(
            text.contains("fourth@1") && !text.contains("fifth"),
            "{text}"
        );
        let mut other = serde_json::from_str::<Value>(&text).unwrap();
        other["users"] = serde_json::json!({});
        std::fs::write(&kept, other.to_string()).unwrap();
        assert_eq!(find(), Dependents::default());
        std::fs::write(&kept, "{").unwrap();
        assert_eq!(find(), first);
        std::fs::write(&kept, other.to_string()).unwrap();
        write(
            &tree,
            &[("node_modules/.modules.yaml", "layoutVersion: 5\n")],
        );
        assert_eq!(find(), first);
        // A store that cannot be listed has nothing, but what is linked from
        // the project's own packages.
        std::fs::remove_file(&kept).unwrap();
        let unlisted = crate::fault::during("fs.read_dir#dependents.store", find);
        assert_eq!(unlisted.packages, paths(&[]));
        // Kept or not, it is found.
        std::fs::remove_file(&kept).unwrap();
        for fault in [
            "fs.read#dependents.kept",
            "fs.open_with#dependents.keep",
            "fs.metadata#dependents.installation",
        ] {
            assert_eq!(crate::fault::during(fault, find), first, "{fault}");
        }
    }

    /// pnpm says of each package it installed what that uses. Where none uses
    /// one that is developed here, the thousands it has are not looked at.
    #[test]
    fn a_store_that_uses_none_of_the_projects_own_is_not_read() {
        let tree = pnpm();
        let importers = "importers:\n  packages/own:\n    version: link:../helper\n";
        let lock = |packages: &str| {
            let text = format!("{importers}\npackages:\n{packages}");
            write(&tree, &[("node_modules/.pnpm/lock.yaml", &text)]);
        };
        lock("  third@1:\n    peerDependencies: { own: '*' }\n");
        assert_eq!(of(&tree, "packages/own", &VITEST).packages, paths(&[]));
        lock("  third@1:\n    dependencies:\n      own: link:packages/own\n");
        assert_eq!(of(&tree, "packages/own", &VITEST).packages.len(), 3);
        write(&tree, &[("node_modules/.pnpm/lock.yaml", importers)]);
        assert_eq!(of(&tree, "packages/own", &VITEST).packages, paths(&[]));
        // A note that cannot be read says nothing.
        std::fs::remove_file(tree.join("packages/own").join(KEPT)).unwrap();
        let read = || of(&tree, "packages/own", &VITEST).packages.len();
        assert_eq!(crate::fault::during("fs.read#dependents.lock@7", read), 3);
    }

    /// A package beside the project may be installed alone, with a store of
    /// its own, and leads to the project through that.
    #[test]
    fn a_package_beside_the_project_has_a_store_of_its_own() {
        let store = "packages/helper/node_modules/.pnpm/third@1/node_modules";
        let tree = tree(
            &[
                ("packages/own/package.json", "{}"),
                ("packages/helper/package.json", "{}"),
                (&format!("{store}/third/package.json"), "{}"),
            ],
            &[
                ("packages/own/node_modules/helper", "../../helper"),
                (&format!("{store}/own"), "../../../../../own"),
                (
                    "packages/helper/node_modules/third",
                    ".pnpm/third@1/node_modules/third",
                ),
            ],
        );
        assert_eq!(
            of(&tree, "packages/own", &VITEST).packages,
            paths(&[
                "packages/helper",
                "packages/helper/node_modules/.pnpm/third@1"
            ])
        );
    }

    /// A library has many users in its repository. Its copy has those that its
    /// tests can load.
    #[test]
    fn a_package_that_the_project_does_not_use_is_not_copied_with_it() {
        let uses = r#""dependencies": {"own": "*"}"#;
        let develops = r#""devDependencies": {"own": "*"}"#;
        let mut files = vec![
            (
                "package.json".into(),
                r#"{"devDependencies": {"setup": "*", "register": "*", "lint-own": "*", "gone": "*"}}"#
                    .into(),
            ),
            (
                "packages/own/package.json".into(),
                r#"{"version": "1.0.0", "devDependencies": {"published": "*", "private": "*", "early": "*"}}"#
                    .into(),
            ),
            ("node_modules/third/package.json".into(), format!("{{{uses}}}")),
            // What is installed, what is built, what holds no code and what a
            // link leads to is not looked at.
            ("packages/own/node_modules/x/x.js".into(), "'lint-own'".into()),
            ("packages/own/dist/x.js".into(), "'lint-own'".into()),
            ("packages/own/notes.txt".into(), "lint-own".into()),
        ];
        let own = || "../../own".to_owned();
        let mut links = vec![
            ("packages/own/linked.js".to_owned(), "dist/x.js".to_owned()),
            ("packages/published/node_modules/own".to_owned(), own()),
            ("packages/private/node_modules/own".to_owned(), own()),
        ];
        for (name, manifest) in [
            ("own", String::new()),
            ("unused", uses.into()),
            // What only its own tests use is no part of it, once it is
            // installed.
            ("published", format!(r#""version": "1.0.0", {develops}"#)),
            (
                "private",
                format!(r#""version": "1.0.0", "private": true, {develops}"#),
            ),
            ("early", format!(r#""version": "0.0.0", {develops}"#)),
            // Any package finds these by their names.
            ("setup", uses.into()),
            ("register", uses.into()),
            ("lint-own", uses.into()),
        ] {
            links.push((
                format!("node_modules/{name}"),
                format!("../packages/{name}"),
            ));
            if name != "own" {
                files.push((
                    format!("packages/{name}/package.json"),
                    format!("{{{manifest}}}"),
                ));
            }
        }
        let files = files
            .iter()
            .map(|(file, text): &(String, String)| (file.as_str(), text.as_str()));
        let links = links.iter().map(|(link, to)| (link.as_str(), to.as_str()));
        let tree = tree(&files.collect::<Vec<_>>(), &links.collect::<Vec<_>>());
        let found = |command: &[&str]| of(&tree, "packages/own", command).packages;
        let used = ["packages/early", "packages/private"];
        assert_eq!(found(&VITEST), paths(&used));
        let named = ["npx", "mocha", "-r", "register/node"];
        let with = |name| paths(&[used[0], used[1], name]);
        assert_eq!(found(&named), with("packages/register"));
        for (file, text) in [
            ("test/deep/a.test.ts", "import 'setup';"),
            ("App.vue", "<script>import 'setup'</script>"),
            (".mocharc.yml", "require: setup/node"),
            (".babelrc", r#"{"presets": ["setup"]}"#),
        ] {
            let file = format!("packages/own/{file}");
            write(&tree, &[(&file, text)]);
            assert_eq!(found(&VITEST), with("packages/setup"), "{file}");
            // What cannot be read names nothing: one of the two files, or the
            // directory they are in.
            let misses = |fault: &str| {
                let found = crate::fault::during(fault, || found(&VITEST));
                usize::from(found == paths(&used))
            };
            let read = [1, 2].map(|at| misses(&format!("fs.read#dependents.named@{at}")));
            assert_eq!(read.iter().sum::<usize>(), 1, "{file}");
            assert_eq!(misses("fs.read_dir#dependents.code-in"), 1, "{file}");
            std::fs::remove_file(tree.join(file)).unwrap();
        }
    }

    /// The project alone, with a link to itself, a manifest with `fields`, and
    /// `files`.
    fn alone(fields: &str, files: &[&str]) -> TestDirectory {
        let mut all = vec![("package.json", fields)];
        all.extend(files.iter().map(|file| match file.split_once(':') {
            Some((file, text)) => (file, text),
            None => (*file, "export {};\n"),
        }));
        tree(&all, &[("node_modules/own", "..")])
    }

    #[test]
    fn a_projects_copy_has_what_is_imported_of_it() {
        // Whether what uses the project finds the copy, and with what of the
        // checkout's build.
        for (fields, files, command, expected) in [
            // All of it is source, or there is no build yet.
            (
                r#"{"main": "src/index.js"}"#,
                vec!["src/index.js", "dist/index.js"],
                "npx vitest",
                Some(""),
            ),
            (
                r#"{"main": "./dist/index.js"}"#,
                vec![],
                "npx vitest",
                Some(""),
            ),
            (
                r#"{}"#,
                vec!["index.js", "dist/index.js"],
                "npx vitest",
                Some(""),
            ),
            (
                r#"{"main": "lib", "types": "dist.d.ts"}"#,
                vec!["lib/index.js", "dist/x"],
                "npx vitest",
                Some(""),
            ),
            // Its own directory is a way to name its index, and what names no
            // file at all has no source.
            (
                r#"{"main": "."}"#,
                vec!["index.js", "dist/index.js"],
                "npx vitest",
                Some(""),
            ),
            (
                r#"{"main": "./"}"#,
                vec![
                    "index.js:module.exports = require('./dist/own.cjs');",
                    "dist/own.cjs",
                ],
                "npx vitest",
                Some("dist"),
            ),
            (
                r#"{"main": null}"#,
                vec!["index.js", "dist/index.js"],
                "npx vitest",
                Some(""),
            ),
            // `out` is in the copy as it is.
            (
                r#"{"main": "out/index.js"}"#,
                vec!["out/index.js"],
                "npx vitest",
                Some(""),
            ),
            // It has a build and the command makes none.
            (
                r#"{"main": "./dist/index.js"}"#,
                vec!["dist/index.js"],
                "npx vitest",
                None,
            ),
            (
                r#"{"module": "build/a.js"}"#,
                vec!["build/a.js"],
                "npx vitest",
                None,
            ),
            (
                r#"{"exports": {".": [{"import": "./dist/a.js"}]}}"#,
                vec!["dist/a.js", "index.js"],
                "npx vitest",
                None,
            ),
            (
                r#"{"main": "dist/a.js", "types": "own.d.ts"}"#,
                vec!["dist/a.js", "own.d.ts"],
                "npx vitest",
                None,
            ),
            // The command makes it.
            (
                r#"{"main": "dist/a.js", "scripts": {"build": "rollup -c", "test": "npm run build && vitest"}}"#,
                vec!["dist/a.js"],
                "npm test",
                Some(""),
            ),
            (
                r#"{"main": "dist/a.js", "scripts": {"pretest": "npm run build:js", "build:js": "tsup", "test": "vitest"}}"#,
                vec!["dist/a.js"],
                "npm test",
                Some(""),
            ),
            // Some of it is source, as the tool that asks has it.
            (
                r#"{"exports": {".": {"source": "./src/index.ts", "default": "./dist/index.js"}}}"#,
                vec!["src/index.ts", "dist/index.js"],
                "npx vitest",
                Some("dist"),
            ),
            (
                r#"{"exports": {"./*": {"types": "./src/*.ts", "default": "./dist/*.js"}}}"#,
                vec!["src/a.ts", "dist/a.js"],
                "npx vitest",
                Some("dist"),
            ),
            (
                r#"{"exports": {"./*": {"types": "./gone/*.ts", "default": "./dist/*.js"}}}"#,
                vec!["dist/a.js"],
                "npx vitest",
                None,
            ),
            (
                r#"{"exports": {".": "./dist/a.js", "./*": "./*.json"}}"#,
                vec!["dist/a.js", "a.json"],
                "npx vitest",
                None,
            ),
            // The source leads to the build.
            (
                r#"{"main": "index.js"}"#,
                vec![
                    "index.js:module.exports = require('./dist/own.cjs');",
                    "dist/own.cjs",
                ],
                "npx vitest",
                Some("dist"),
            ),
            (
                r#"{"main": "lib/index"}"#,
                vec![
                    "lib/index.js:export * from \"../build/own.js\";",
                    "build/own.js",
                ],
                "npx vitest",
                Some("build"),
            ),
            (
                r#"{"main": "lib/index"}"#,
                vec![
                    "lib/index.js:export * from \"./build/own.js\";",
                    "build/own.js",
                ],
                "npx vitest",
                Some(""),
            ),
        ] {
            let tree = alone(fields, &files);
            let command = command.split(' ').collect::<Vec<_>>();
            let found = of(&tree, "", &command);
            let built = found.project.as_ref().map(|_| found.built().clone());
            let expected = expected.map(|built| {
                paths(
                    &built
                        .split(',')
                        .filter(|name| !name.is_empty())
                        .collect::<Vec<_>>(),
                )
            });
            assert_eq!(built, expected, "{fields} {files:?}");
        }
        // One that nothing leads to is not asked about.
        let tree = tree(&[("package.json", "{}")], &[]);
        assert_eq!(of(&tree, "", &VITEST), Dependents::default());
    }

    /// A program that lays out the packages of a copy again goes by what was
    /// found for it.
    #[test]
    fn what_was_found_is_left_in_the_copy() {
        let tree = pnpm();
        let copy = tree.join("copy");
        Dependents::default().leave_in(&copy).unwrap();
        assert!(!copy.exists());
        assert_eq!(Dependents::in_copy(&copy), Dependents::default());
        let found = of(&tree, "packages/own", &VITEST);
        for fault in [
            "fs.create_dir_all#dependents.leave-in.create-dir-all",
            "fs.write#dependents.leave-in.write",
        ] {
            let left = crate::fault::during(fault, || found.leave_in(&copy));
            assert!(left.is_err(), "{fault}");
        }
        found.leave_in(&copy).unwrap();
        assert_eq!(Dependents::in_copy(&copy), found);
        let read = || Dependents::in_copy(&copy);
        let unread = crate::fault::during("fs.read#dependents.in-copy", read);
        assert_eq!(unread, Dependents::default());
        // A path that is no text cannot be left there.
        use std::os::unix::ffi::OsStrExt;
        let unwritten = Dependents {
            packages: [PathBuf::from(OsStr::from_bytes(b"packages/\xff"))].into(),
            ..Dependents::default()
        };
        unwritten.leave_in(&copy).unwrap();
        assert_eq!(read(), Dependents::default());
    }
}
