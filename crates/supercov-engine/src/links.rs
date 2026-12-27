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
        Ok(Self { root, at, left })
    }

    /// The directory of links `name` in it.
    #[track_caller]
    pub(crate) fn directory(&mut self, name: &OsStr) -> Result<Self, WorkspaceError> {
        self.left.remove(name);
        Self::at(self.root, self.at.join(name))
    }

    /// Puts a link at `name` that says `text`.
    #[cfg_attr(windows, allow(dead_code))]
    #[track_caller]
    pub(crate) fn link(&mut self, name: &OsStr, text: &Path) -> Result<(), WorkspaceError> {
        let at = self.at.join(name);
        if self.left.contains(name) && fs::read_link(&at).is_ok_and(|there| there == text) {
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
