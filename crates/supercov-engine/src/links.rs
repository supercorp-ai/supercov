//! A directory of links that is corrected, not made anew.
//!
//! A copy's `node_modules` has a link for each package that is installed,
//! often more than a thousand, and from one run to the next hardly one of
//! them changes. To make 1,500 took 40 ms of every run and to remove them
//! 14 ms more. So a run corrects the directory that the last one left: what
//! is there as it is to be stays, and everything else goes, whoever put it
//! there.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::fault_fs as fs;
use crate::lifecycle::remove_scratch_tree_deferred;
use crate::workspace::{WorkspaceError, create_link, io_error};

pub(crate) struct Links<'a> {
    /// The project in whose store the directory is.
    root: &'a Path,
    at: PathBuf,
    #[cfg(unix)]
    opened: fs::OpenDirectory,
    /// The names of what was there that nothing was put at yet.
    left: BTreeSet<OsString>,
}

impl<'a> Links<'a> {
    /// The directory `at`, made if there is none.
    #[track_caller]
    pub(crate) fn at(root: &'a Path, at: PathBuf) -> Result<Self, WorkspaceError> {
        let mut left = BTreeSet::new();
        if fs::symlink_metadata(&at).is_ok_and(|there| there.is_dir()) {
            for entry in fs::read_dir(&at).map_err(|error| io_error(&at, error))? {
                left.insert(entry.map_err(|error| io_error(&at, error))?.file_name());
            }
        } else {
            remove(root, &at)?;
            fs::create_dir_all(&at).map_err(|error| io_error(&at, error))?;
        }
        Ok(Self {
            root,
            #[cfg(unix)]
            opened: fs::OpenDirectory::at(&at).map_err(|error| io_error(&at, error))?,
            at,
            left,
        })
    }

    /// The directory of links `name` in it.
    #[track_caller]
    pub(crate) fn directory(&mut self, name: &OsStr) -> Result<Self, WorkspaceError> {
        self.left.remove(name);
        Self::at(self.root, self.at.join(name))
    }

    /// Puts a link at `name` that says `text`.
    #[cfg(unix)]
    #[track_caller]
    pub(crate) fn link(&mut self, name: &OsStr, text: &Path) -> Result<(), WorkspaceError> {
        let there = |links: &Self| links.opened.read_link(name);
        if self.left.contains(name) && there(self).is_ok_and(|there| there == text) {
            self.left.remove(name);
            return Ok(());
        }
        let at = self.free(name)?;
        create_link(text, &at, false).map_err(|error| io_error(&at, error))
    }

    /// Where `name` is to be, with nothing there: the caller makes it.
    #[track_caller]
    pub(crate) fn free(&mut self, name: &OsStr) -> Result<PathBuf, WorkspaceError> {
        let at = self.at.join(name);
        if self.left.remove(name) {
            remove(self.root, &at)?;
        }
        Ok(at)
    }

    /// Removes what is still as it was found.
    #[track_caller]
    pub(crate) fn done(self) -> Result<(), WorkspaceError> {
        for name in &self.left {
            remove(self.root, &self.at.join(name))?;
        }
        Ok(())
    }
}

/// Removes what is at `path`, in the store of the project at `root`. A
/// directory goes into the trash: it may be a large one.
#[track_caller]
pub(crate) fn remove(root: &Path, path: &Path) -> Result<(), WorkspaceError> {
    match fs::symlink_metadata(path) {
        Ok(there) if there.is_dir() => remove_scratch_tree_deferred(root, path)
            .map(drop)
            .map_err(WorkspaceError::from),
        // Windows removes a link to a directory as one.
        Ok(_) => fs::remove_file(path)
            .or_else(|_| fs::remove_dir(path))
            .map_err(|error| io_error(path, error)),
        Err(_) => Ok(()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, symlink};

    use super::*;

    /// A project, and where in its store the links are.
    fn project() -> (crate::test_directory::TestDirectory, PathBuf) {
        let root = tempfile::tempdir().unwrap().keep();
        let root = crate::test_directory::TestDirectory::adopt(root);
        let at = root.join(".supercov/links");
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        (root, at)
    }

    fn corrected(root: &Path, at: &Path) -> Result<(), WorkspaceError> {
        let mut links = Links::at(root, at.to_owned())?;
        links.link("a".as_ref(), Path::new("/to/a"))?;
        links.link("b".as_ref(), Path::new("/to/b"))?;
        let mut scope = links.directory("@scope".as_ref())?;
        scope.link("c".as_ref(), Path::new("../c"))?;
        scope.done()?;
        let note = links.free("note".as_ref())?;
        fs::write(&note, "new").map_err(|error| io_error(&note, error))?;
        links.done()
    }

    /// Each entry, by its name and what it says.
    fn entries(at: &Path) -> Vec<String> {
        let mut found = Vec::new();
        for directory in ["", "@scope"] {
            for entry in fs::read_dir(at.join(directory)).unwrap() {
                let path = entry.unwrap().path();
                let what = match fs::read_link(&path) {
                    Ok(to) => format!("-> {}", to.display()),
                    Err(_) => fs::read_to_string(&path).unwrap_or("directory".into()),
                };
                let name = path.strip_prefix(at).unwrap().display();
                found.push(format!("{name} {what}"));
            }
        }
        found.sort();
        found
    }

    const RIGHT: [&str; 5] = [
        "@scope directory",
        "@scope/c -> ../c",
        "a -> /to/a",
        "b -> /to/b",
        "note new",
    ];

    /// What a command or another run left in place of each entry, and beside
    /// them.
    fn spoil(at: &Path) {
        for name in ["b", "note"] {
            fs::remove_file(at.join(name)).unwrap();
        }
        symlink("/to/another", at.join("b")).unwrap();
        fs::create_dir(at.join("note")).unwrap();
        fs::write(at.join("note/inner"), "").unwrap();
        fs::write(at.join("@scope/left"), "").unwrap();
        symlink("/gone", at.join("left")).unwrap();
        fs::create_dir(at.join(".cache")).unwrap();
        fs::write(at.join(".cache/inner"), "").unwrap();
    }

    #[test]
    fn what_is_as_it_is_to_be_stays_and_the_rest_is_made_anew() {
        let (root, at) = project();
        let is = |name: &str| {
            let there = fs::symlink_metadata(at.join(name)).unwrap();
            (there.ino(), there.ctime_nsec())
        };
        corrected(&root, &at).unwrap();
        assert_eq!(entries(&at), RIGHT);
        let made = [is("a"), is("@scope/c")];
        spoil(&at);
        assert_ne!(entries(&at), RIGHT);
        corrected(&root, &at).unwrap();
        assert_eq!(entries(&at), RIGHT);
        assert_eq!([is("a"), is("@scope/c")], made);
        // A directory of links in place of which something else is.
        for link in [true, false] {
            fs::remove_dir_all(&at).unwrap();
            if link {
                symlink("/elsewhere", &at).unwrap();
            } else {
                fs::write(&at, "").unwrap();
            }
            corrected(&root, &at).unwrap();
            assert_eq!(entries(&at), RIGHT);
        }
        // A link that cannot be read is made again.
        let read = crate::fault::during("fs.read_link", || corrected(&root, &at));
        read.unwrap();
        assert_eq!(entries(&at), RIGHT);
    }

    #[test]
    fn each_step_that_fails_is_said() {
        let unremovable = "fs.remove_file,fs.remove_dir";
        for (fault, there) in [
            ("fs.create_dir_all", "nothing"),
            ("fs.open", "nothing"),
            ("fs.symlink", "nothing"),
            ("fs.create_dir_all@2", "nothing"),
            ("fs.read_dir", "links"),
            ("fs.read_dir entry", "links"),
            (unremovable, "a file"),
            // Another link in place of `b`.
            (unremovable, "spoiled links"),
            // The scope's, and what is left over.
            ("fs.remove_file@2,fs.remove_dir@1", "spoiled links"),
            ("fs.remove_file@3,fs.remove_dir@1", "spoiled links"),
        ] {
            let (root, at) = project();
            match there {
                "nothing" => {}
                "a file" => fs::write(&at, "").unwrap(),
                _ => corrected(&root, &at).unwrap(),
            }
            if there == "spoiled links" {
                spoil(&at);
            }
            let made = crate::fault::during(fault, || corrected(&root, &at));
            assert!(
                matches!(made, Err(WorkspaceError::Io { .. })),
                "{fault} with {there}"
            );
        }
        // Only a directory of the project's store goes into its trash.
        let (root, _) = project();
        let (elsewhere, at) = project();
        fs::create_dir(&at).unwrap();
        assert!(matches!(
            remove(&root, &at),
            Err(WorkspaceError::Lifecycle(_))
        ));
        assert!(at.is_dir());
        remove(&elsewhere, &elsewhere.join("nothing")).unwrap();
    }
}
