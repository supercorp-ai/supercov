//! The private copy of a project: which files are product code, their plans, and the sites
//! that turned out not to compile.

use crate::mask::Macros;
use crate::rewrite::{File, Mode, Plan};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub original: PathBuf,
    pub work: PathBuf,
    pub state: PathBuf,
    pub mode: Mode,
    /// Regular expressions over the path in the project
    pub product: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Planned {
    pub path: String,
    pub first_hit: u32,
    pub first_mutant: u32,
    pub plan: Plan,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub files: Vec<Planned>,
    pub hits: u32,
    pub mutants: u32,
    pub hooked: usize,
}

const SOURCES: &[&str] = &["c", "cc", "cpp", "cxx", "c++", "C", "h", "hh", "hpp", "hxx", "h++", "inl", "ipp", "tcc", "inc"];

pub fn is_source(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| SOURCES.contains(&e))
}

pub fn is_unit(path: &str) -> bool {
    matches!(path.rsplit('.').next(), Some("c" | "cc" | "cpp" | "cxx" | "c++" | "C"))
}

fn walk(root: &Path, at: &Path, skip: &[PathBuf], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(at) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if entry.file_name() == ".git" || skip.contains(&path) {
            continue;
        }
        if kind.is_dir() {
            walk(root, &path, skip, out);
        } else {
            out.push(path.strip_prefix(root).unwrap_or(&path).to_path_buf());
        }
    }
}

pub fn list(root: &Path, skip: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, root, skip, &mut out);
    out
}

pub fn copy(from: &Path, to: &Path, files: &[PathBuf]) -> std::io::Result<()> {
    for file in files {
        let target = to.join(file);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let source = from.join(file);
        let meta = std::fs::symlink_metadata(&source)?;
        if meta.file_type().is_symlink() {
            let link = std::fs::read_link(&source)?;
            let _ = std::os::unix::fs::symlink(link, &target);
        } else {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

pub struct Project {
    pub config: Config,
    pub macros: Macros,
    pub product: Vec<PathBuf>,
    pub others: Vec<PathBuf>,
}

impl Project {
    pub fn open(config: Config) -> Project {
        let files = list(&config.original, &[]);
        let include: Vec<Regex> = config.product.iter().map(|p| Regex::new(p).expect("a product pattern")).collect();
        let exclude: Vec<Regex> = config.exclude.iter().map(|p| Regex::new(p).expect("an exclude pattern")).collect();
        let mut macros = Macros::default();
        let (mut product, mut others) = (Vec::new(), Vec::new());
        for file in files.into_iter().filter(|f| is_source(f)) {
            let name = file.to_string_lossy().to_string();
            let chosen = include.iter().any(|r| r.find(&name).is_some_and(|m| m.start() == 0)) && !exclude.iter().any(|r| r.is_match(&name));
            if chosen {
                if let Ok(source) = std::fs::read(config.original.join(&file)) {
                    macros.collect(&source);
                }
                product.push(file);
            } else {
                others.push(file);
            }
        }
        macros.classify();
        Project { config, macros, product, others }
    }

    pub fn is_cpp(&self, path: &Path) -> bool {
        let kind = |p: &PathBuf| p.extension().and_then(|e| e.to_str()).map(|e| if matches!(e, "c" | "h") { e.to_string() } else { "cpp".into() });
        let has = |files: &[PathBuf], wanted: &str| files.iter().any(|p| kind(p).as_deref() == Some(wanted));
        match path.extension().and_then(|e| e.to_str()) {
            Some("c") => false,
            // A header is C where the product is; headers alone go by the code that uses them
            Some("h") => has(&self.product, "cpp") || !has(&self.product, "c") && has(&self.others, "cpp"),
            _ => true,
        }
    }

    /// Plans every product file with its numbers and writes it into the copy
    pub fn plan(&self) -> State {
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
        let sources: Vec<Vec<u8>> = self.product.iter().map(|p| std::fs::read(self.config.original.join(p)).unwrap_or_default()).collect();
        // Once to count, then once more with the numbers in place
        let count = |i: usize| {
            let file = File::plan(&sources[i], self.is_cpp(&self.product[i]), &self.macros, self.config.mode, 0, 0);
            (file.plan.hits, file.plan.mutants.len() as u32)
        };
        let counts = parallel(self.product.len(), workers, count);
        let mut state = State::default();
        let mut starts = Vec::new();
        for (hits, mutants) in counts {
            starts.push((state.hits, state.mutants));
            state.hits += hits;
            state.mutants += mutants;
        }
        let none = HashSet::new();
        state.files = parallel(self.product.len(), workers, |i| {
            let (first_hit, first_mutant) = starts[i];
            let file = File::plan(&sources[i], self.is_cpp(&self.product[i]), &self.macros, self.config.mode, first_hit, first_mutant);
            let (text, _) = file.write(&none);
            std::fs::write(self.config.work.join(&self.product[i]), text).expect("writing into the copy");
            Planned { path: self.product[i].to_string_lossy().to_string(), first_hit, first_mutant, plan: file.plan }
        });
        state
    }

    /// Writes one file again without the dropped sites; returns where the sites are
    pub fn rewrite(&self, planned: &Planned, dropped: &HashSet<u32>, save: bool) -> (String, Vec<(usize, usize, u32)>) {
        let path = PathBuf::from(&planned.path);
        let source = std::fs::read(self.config.original.join(&path)).unwrap_or_default();
        let file = File::plan(&source, self.is_cpp(&path), &self.macros, self.config.mode, planned.first_hit, planned.first_mutant);
        let (text, marks) = file.write(dropped);
        if save {
            let target = self.config.work.join(&path);
            let temporary = target.with_extension(format!("sc-{}", std::process::id()));
            std::fs::write(&temporary, &text).and_then(|_| std::fs::rename(&temporary, &target)).expect("writing into the copy");
        }
        (text, marks)
    }
}

pub fn parallel<T: Send>(count: usize, workers: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::with_capacity(count));
    std::thread::scope(|scope| {
        for _ in 0..workers.min(count.max(1)) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= count {
                    break;
                }
                let value = work(i);
                done.lock().unwrap().push((i, value));
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, v)| v).collect()
}
