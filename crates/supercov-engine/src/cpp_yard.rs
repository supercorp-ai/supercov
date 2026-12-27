//! A private copy of a test's directory for each worker.
//!
//! Test programs write files with names of their own, and one that crashes
//! leaves them behind, so two runs of a program in one directory fail each
//! other. A yard is the directory made of links, with the levels above it so
//! that `../data` is where it was, and an empty temporary directory. What the
//! tests wrote there before is a real copy, so that nothing writes through a
//! link into what others read. After a run all is as it was.
//!
//! Windows lets few make a symbolic link. There a file is one by another name,
//! a hard link, and a directory is a junction.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::fault_fs as fs;

/// How many levels above the directory are private too.
const LEVELS: usize = 3;

/// How many files of a directory are looked at.
const MOST: usize = 20_000;

/// Files over this size stay links.
const LARGE: u64 = 1 << 26;

struct Level {
    original: PathBuf,
    private: PathBuf,
    entries: BTreeSet<OsString>,
    copied: BTreeSet<OsString>,
}

pub(crate) struct Yard {
    root: PathBuf,
    /// When the tests ran first: what changed since in their directory is
    /// their own.
    first: SystemTime,
    known: BTreeMap<PathBuf, (PathBuf, Vec<Level>)>,
    /// Entered since the last run, and when this one began.
    used: BTreeSet<PathBuf>,
    began: SystemTime,
}

/// How far a file's times may be behind the clock.
const BEHIND: Duration = Duration::from_millis(20);

/// Whether a file changed since. No program can set this time: some give what
/// they write the time of what they read.
#[cfg(unix)]
fn changed(about: &Metadata, since: SystemTime) -> bool {
    use std::os::unix::fs::MetadataExt;
    let at = Duration::new(about.ctime().cast_unsigned(), about.ctime_nsec() as u32);
    SystemTime::UNIX_EPOCH + at >= since
}

/// Whether a file changed or was made since. What a program copies has the
/// time of what it is of, and the time it was made.
#[cfg(windows)]
fn changed(about: &Metadata, since: SystemTime) -> bool {
    [about.modified(), about.created()]
        .into_iter()
        .any(|at| at.is_ok_and(|at| at >= since))
}

fn entries(directory: &Path) -> impl Iterator<Item = std::fs::DirEntry> {
    // fault-site: cpp-yard.entries
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    entries.take(MOST)
}

/// What is there, not where a link goes.
fn about(path: &Path) -> Option<Metadata> {
    // fault-site: cpp-yard.about
    fs::symlink_metadata(path).ok()
}

impl Yard {
    pub(crate) fn new(root: PathBuf, first: SystemTime) -> Self {
        let yard = Self {
            root,
            first: first - BEHIND,
            known: BTreeMap::new(),
            used: BTreeSet::new(),
            began: SystemTime::now() - BEHIND,
        };
        // fault-site: cpp-yard.new
        let _ = fs::create_dir_all(yard.temporary());
        yard
    }

    pub(crate) fn temporary(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// An empty page for a test program to write what it runs on.
    pub(crate) fn page(&self) -> PathBuf {
        let page = self.root.join("page");
        // fault-site: cpp-yard.page
        let _ = fs::write(&page, [0; 4096]);
        page
    }

    /// An argument or a setting that names a place `within` the project, as
    /// `/a/b` or `NAME=/a/b`, in the private copy.
    pub(crate) fn path(&mut self, value: &str, within: &Path) -> String {
        let (name, path) = match value.split_once('=') {
            Some((name, path)) if Path::new(path).is_absolute() => {
                (format!("{name}="), Path::new(path))
            }
            _ => (String::new(), Path::new(value)),
        };
        if !path.is_absolute() {
            return value.to_owned();
        }
        let (directory, file) = if path.is_dir() {
            (Some(path), None)
        } else {
            (path.parent(), path.file_name())
        };
        // One place has several names: with `..` in them, or through a link.
        let directory = directory
            .and_then(|directory| crate::workspace::canonicalize_simplified(directory).ok());
        let Some(directory) = directory.filter(|directory| directory.starts_with(within)) else {
            return value.to_owned();
        };
        let private = self.enter(&directory);
        let private = file.map_or(private.clone(), |file| private.join(file));
        name + &private.to_string_lossy()
    }

    pub(crate) fn begin(&mut self) {
        self.began = SystemTime::now() - BEHIND;
    }

    /// Whether the tests wrote this, or something in it.
    fn written(&self, path: &Path, left: &mut usize) -> bool {
        let Some(about) = about(path).filter(|about| !about.is_symlink() && *left > 0) else {
            return false;
        };
        *left -= 1;
        changed(&about, self.first)
            || about.is_dir() && entries(path).any(|entry| self.written(&entry.path(), left))
    }

    /// The private copy of `directory`.
    pub(crate) fn enter(&mut self, directory: &Path) -> PathBuf {
        self.used.insert(directory.to_owned());
        if let Some((private, _)) = self.known.get(directory) {
            return private.clone();
        }
        // `/`, or a drive and that.
        let (root, names) = directory
            .components()
            .partition::<Vec<_>, _>(|part| !matches!(part, Component::Normal(_)));
        let names = names.iter().map(|name| name.as_os_str().to_owned());
        let names = names.collect::<Vec<_>>();
        let above = names.len().saturating_sub(LEVELS);
        let mut original = root.iter().collect::<PathBuf>();
        original.extend(&names[..above]);
        let mut private = self.root.join(self.known.len().to_string());
        let mut levels = Vec::new();
        for next in names[above..].iter().map(Some).chain([None]) {
            // fault-site: cpp-yard.enter
            let _ = fs::create_dir_all(&private);
            let mut level = Level {
                original: original.clone(),
                private: private.clone(),
                entries: BTreeSet::new(),
                copied: BTreeSet::new(),
            };
            let mut left = MOST;
            for entry in entries(&original) {
                let name = entry.file_name();
                if Some(&name) != next {
                    // What ctest writes down is of no use to a test.
                    let own = next.is_none() && name != "Testing";
                    if own && self.written(&entry.path(), &mut left) {
                        level.copied.insert(name.clone());
                    }
                    self.place(
                        &entry.path(),
                        &private.join(&name),
                        level.copied.contains(&name),
                    );
                }
                level.entries.insert(name);
            }
            levels.push(level);
            original.extend(next);
            private.extend(next);
        }
        let entered = (private.clone(), levels);
        self.known.insert(directory.to_owned(), entered);
        private
    }

    /// Removes what a run left, and puts back what it took away.
    pub(crate) fn restore(&mut self) {
        for entry in entries(&self.temporary()) {
            remove(&entry.path());
        }
        for directory in std::mem::take(&mut self.used) {
            let (_, levels) = &self.known[&directory];
            let inner = levels.iter().skip(1);
            let inner = inner.map(|level| level.private.file_name()).chain([None]);
            let levels = levels.iter().zip(inner);
            levels.for_each(|(level, inner)| self.put_back(level, inner.map(OsString::from)));
        }
    }

    fn put_back(&self, level: &Level, inner: Option<OsString>) {
        let mut seen = BTreeSet::new();
        for entry in entries(&level.private) {
            let name = entry.file_name();
            let is_a_link = self.is_a_link(&entry);
            if level.copied.contains(&name) {
                self.reset(&level.original.join(&name), &entry.path());
            } else if !level.entries.contains(&name) || !is_a_link && Some(&name) != inner.as_ref()
            {
                remove(&entry.path());
                continue;
            }
            seen.insert(name);
        }
        for name in level.entries.difference(&seen) {
            if Some(name) != inner.as_ref() {
                let private = level.private.join(name);
                self.place(
                    &level.original.join(name),
                    &private,
                    level.copied.contains(name),
                );
            }
        }
    }

    /// Whether this is what [`Self::place`] put there for a link.
    fn is_a_link(&self, entry: &std::fs::DirEntry) -> bool {
        about(&entry.path()).is_some_and(|about| {
            // Nothing tells a file from another name of it, but one that a run
            // put there is new.
            #[cfg(windows)]
            if about.is_file() && !changed(&about, self.began) {
                return true;
            }
            about.is_symlink()
        })
    }

    /// A link to the original, or a real copy with its times.
    fn place(&self, original: &Path, private: &Path, real: bool) {
        match about(original).filter(|_| real) {
            Some(about) if about.is_dir() => {
                // fault-site: cpp-yard.place.directory
                let _ = fs::create_dir_all(private);
                for entry in entries(original) {
                    let written = self.written(&entry.path(), &mut MOST.clone());
                    self.place(&entry.path(), &private.join(entry.file_name()), written);
                }
            }
            Some(about) if about.is_file() && about.len() < LARGE => {
                // fault-site: cpp-yard.place.copy
                let _ = fs::copy(original, private)
                    .and_then(|_| std::fs::File::options().append(true).open(private))
                    .and_then(|file| about.modified().and_then(|time| file.set_modified(time)));
            }
            _ => link(original, private),
        }
    }

    /// Makes a real copy the same as its original again.
    fn reset(&self, original: &Path, private: &Path) {
        let (Some(was), Some(is)) = (about(original), about(private)) else {
            return;
        };
        if is.is_symlink() {
            return;
        }
        if is.is_dir() && was.is_dir() {
            for entry in entries(private) {
                let original = original.join(entry.file_name());
                if about(&original).is_some() {
                    self.reset(&original, &entry.path());
                } else {
                    remove(&entry.path());
                }
            }
            for entry in entries(original) {
                let path = private.join(entry.file_name());
                if about(&path).is_none() {
                    let written = self.written(&entry.path(), &mut MOST.clone());
                    self.place(&entry.path(), &path, written);
                }
            }
        } else if !is.is_file() || !was.is_file() || changed(&is, self.began) {
            remove(private);
            self.place(original, private, true);
        }
    }
}

fn link(original: &Path, private: &Path) {
    #[cfg(windows)]
    if original.is_file() {
        // Another drive has no names for it.
        let _ = std::fs::hard_link(original, private)
            .or_else(|_| fs::copy(original, private).map(drop));
        return;
    }
    let _ = crate::workspace::create_link(original, private, original.is_dir());
}

/// Never what a link leads to.
fn remove(path: &Path) {
    let about = about(path);
    // fault-site: cpp-yard.remove
    let _ = if about.as_ref().is_some_and(|about| about.is_dir()) {
        fs::remove_dir_all(path)
    } else {
        // A junction goes as a directory does.
        #[cfg(windows)]
        let gone = fs::remove_dir(path).or_else(|_| fs::remove_file(path));
        #[cfg(not(windows))]
        let gone = fs::remove_file(path);
        gone
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever a run does to a place, the next one finds it as it was.
    #[test]
    fn a_yard_is_put_back_whatever_became_of_it() {
        let root =
            std::env::temp_dir().join(format!("supercov-cpp-odd-yard-{}", std::process::id()));
        let project = root.join("project");
        let tests = project.join("tests");
        std::fs::create_dir_all(tests.join("Testing")).unwrap();
        std::fs::write(project.join("beside"), "beside").unwrap();
        std::fs::write(tests.join("Testing/log"), "log").unwrap();
        std::fs::write(tests.join("large"), "").unwrap();
        let large = std::fs::File::options()
            .write(true)
            .open(tests.join("large"));
        large.unwrap().set_len(LARGE).unwrap();
        for made in ["made/deep", "empty", "bare"] {
            std::fs::create_dir_all(tests.join(made)).unwrap();
        }
        for (file, text) in [
            ("made/deep/a", "a"),
            ("made/b", "b"),
            ("one", "one"),
            ("two", "two"),
        ] {
            std::fs::write(tests.join(file), text).unwrap();
        }
        let project = crate::workspace::canonicalize_simplified(project).unwrap();
        let tests = project.join("tests");
        let mut yard = Yard::new(root.join("yard"), SystemTime::UNIX_EPOCH + BEHIND);
        yard.restore();

        // Names of places, and what is none.
        let within = tests.to_string_lossy().into_owned();
        let private = yard.enter(&tests);
        let at = private.to_string_lossy().into_owned();
        for (value, expected) in [
            (within.clone(), at.clone()),
            (format!("--out={within}/one"), format!("--out={at}/one")),
            ("a=b".to_owned(), "a=b".to_owned()),
            ("one".to_owned(), "one".to_owned()),
            ("/no/such/place".to_owned(), "/no/such/place".to_owned()),
        ] {
            let put = yard.path(&value, &project).replace('\\', "/");
            assert_eq!(put, expected.replace('\\', "/"));
        }

        // A link is never what the tests wrote, nor is anything past the most
        // that is looked at.
        assert!(!yard.written(&private.join("Testing"), &mut MOST.clone()));
        assert!(!yard.written(&tests.join("one"), &mut 0));
        assert!(yard.written(&tests.join("one"), &mut 1));

        std::thread::sleep(Duration::from_millis(60));
        yard.begin();
        yard.enter(&tests);
        let swap = |file: &str| {
            remove(&private.join(file));
            std::fs::create_dir_all(private.join(file)).unwrap();
        };
        swap("one");
        remove(&private.join("made"));
        std::fs::write(private.join("made"), "now a file").unwrap();
        remove(&private.join("empty"));
        link(&tests.join("two"), &private.join("empty"));
        remove(&private.join("Testing"));
        std::fs::write(private.join("Testing"), "now a file").unwrap();
        remove(&private.join("../beside"));
        yard.restore();
        let read = |name: &str| std::fs::read_to_string(private.join(name)).ok();
        assert_eq!(read("one").as_deref(), Some("one"));
        assert_eq!(read("two").as_deref(), Some("two"));
        assert_eq!(read("made/deep/a").as_deref(), Some("a"));
        assert_eq!(read("Testing/log").as_deref(), Some("log"));
        assert_eq!(read("../beside").as_deref(), Some("beside"));

        // The whole place gone, and an original that is no more.
        yard.begin();
        yard.enter(&tests);
        remove(&private);
        yard.restore();
        assert_eq!(read("one").as_deref(), Some("one"));
        yard.reset(&tests.join("none"), &private.join("one"));
        yard.reset(&tests.join("bare"), &private.join("bare"));
        // What is neither a file nor a directory has no copy.
        let (odd, kept) = (root.join("odd"), private.join("kept"));
        link(&tests.join("one"), &odd);
        yard.place(&odd, &kept, true);
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "one");
        yard.reset(&tests.join("one"), &private.join("none"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_yard_is_as_it_was_after_each_run() {
        let root = std::env::temp_dir().join(format!(
            "supercov-cpp-yard-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let root_of = root.join("project/build");
        std::fs::create_dir_all(root_of.join("tests/data")).unwrap();
        std::fs::write(root_of.join("tests/data/in.txt"), "in").unwrap();
        std::fs::write(root_of.join("beside.txt"), "beside").unwrap();
        // The project's own is older than the tests' first run.
        std::thread::sleep(Duration::from_millis(60));
        let first = SystemTime::now();
        std::fs::create_dir_all(root_of.join("tests/out")).unwrap();
        std::fs::write(root_of.join("tests/out/log"), "first").unwrap();
        std::fs::write(root_of.join("tests/last"), "first").unwrap();
        let directory = crate::workspace::canonicalize_simplified(root_of.join("tests")).unwrap();
        let mut yard = Yard::new(root.join("yard"), first);
        let private = yard.enter(&directory);
        assert_eq!(
            std::fs::read_to_string(private.join("../beside.txt")).unwrap(),
            "beside"
        );
        std::thread::sleep(Duration::from_millis(60));
        for _ in 0..2 {
            yard.begin();
            assert_eq!(yard.enter(&directory), private);
            std::fs::write(private.join("last"), "mutant").unwrap();
            std::fs::write(private.join("out/log"), "mutant").unwrap();
            std::fs::write(private.join("out/more"), "mutant").unwrap();
            std::fs::write(private.join("core"), "mutant").unwrap();
            std::fs::write(yard.temporary().join("t"), "mutant").unwrap();
            remove(&private.join("data"));
            yard.restore();
            let read = |name: &str| std::fs::read_to_string(private.join(name)).ok();
            assert_eq!(read("last").as_deref(), Some("first"));
            assert_eq!(read("out/log").as_deref(), Some("first"));
            assert_eq!(read("data/in.txt").as_deref(), Some("in"));
            assert_eq!([read("out/more"), read("core")], [None, None]);
            assert!(!yard.temporary().join("t").exists());
            std::fs::remove_file(private.join("out/log")).unwrap();
            yard.begin();
            yard.enter(&directory);
            yard.restore();
            assert_eq!(read("out/log").as_deref(), Some("first"));
        }
        assert_eq!(
            std::fs::read_to_string(directory.join("last")).unwrap(),
            "first"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
