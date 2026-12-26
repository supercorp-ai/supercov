//! A private working directory for each worker.
//!
//! Test programs write files with fixed names, and a run that crashes leaves them behind, so
//! two runs of one program in one directory fail each other. Each worker gets a copy of the
//! test's directory made of links, with the levels above it so that `../data` still works, and
//! an empty temporary directory. After a run everything new is removed.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Levels above the working directory that are made private too
const LEVELS: usize = 3;

struct Level {
    original: PathBuf,
    private: PathBuf,
    entries: HashSet<OsString>,
}

pub struct Yard {
    root: PathBuf,
    known: HashMap<PathBuf, (PathBuf, Vec<Level>)>,
}

impl Yard {
    pub fn new(root: PathBuf) -> Yard {
        let _ = std::fs::create_dir_all(root.join("tmp"));
        Yard { root, known: HashMap::new() }
    }

    pub fn temporary(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// The private copy of a directory
    pub fn enter(&mut self, directory: &Path) -> PathBuf {
        if let Some((private, _)) = self.known.get(directory) {
            return private.clone();
        }
        let names: Vec<OsString> = directory.components().filter_map(|c| if let std::path::Component::Normal(n) = c { Some(n.to_owned()) } else { None }).collect();
        let kept = names.len().min(LEVELS);
        let mut original: PathBuf = std::iter::once(OsString::from("/")).chain(names[..names.len() - kept].iter().cloned()).collect();
        let mut private = self.root.join(self.known.len().to_string());
        let mut levels = Vec::new();
        for i in 0..=kept {
            let next = names.get(names.len() - kept + i);
            let _ = std::fs::create_dir_all(&private);
            let mut entries = HashSet::new();
            for entry in std::fs::read_dir(&original).into_iter().flatten().flatten().take(20_000) {
                let name = entry.file_name();
                if Some(&name) != next {
                    let _ = std::os::unix::fs::symlink(entry.path(), private.join(&name));
                }
                entries.insert(name);
            }
            levels.push(Level { original: original.clone(), private: private.clone(), entries });
            if let Some(name) = next {
                original.push(name);
                private.push(name);
            }
        }
        self.known.insert(directory.to_path_buf(), (private.clone(), levels));
        private
    }

    /// Removes what a run left, and puts back what it took away
    pub fn restore(&self, directory: &Path) {
        let _ = std::fs::read_dir(self.temporary()).map(|entries| entries.flatten().for_each(|e| remove(&e.path())));
        let Some((_, levels)) = self.known.get(directory) else { return };
        for (i, level) in levels.iter().enumerate() {
            let inner = levels.get(i + 1).and_then(|l| l.private.file_name());
            let mut seen = 0;
            for entry in std::fs::read_dir(&level.private).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let own = level.entries.contains(&name);
                if own && (Some(name.as_os_str()) == inner || entry.file_type().is_ok_and(|t| t.is_symlink())) {
                    seen += 1;
                    continue;
                }
                remove(&entry.path());
            }
            if seen != level.entries.len() {
                for name in level.entries.iter().filter(|n| Some(n.as_os_str()) != inner) {
                    let path = level.private.join(name);
                    if path.symlink_metadata().is_err() {
                        let _ = std::os::unix::fs::symlink(level.original.join(name), path);
                    }
                }
            }
        }
    }
}

/// Never follows a link
fn remove(path: &Path) {
    if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        let _ = std::fs::remove_dir_all(path);
    } else {
        let _ = std::fs::remove_file(path);
    }
}
