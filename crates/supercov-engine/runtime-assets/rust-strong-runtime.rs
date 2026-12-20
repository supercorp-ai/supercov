#[doc(hidden)]
// Injected code must be immune to the host crate's lint configuration, and
// work in a `#![no_std]` crate or one without the prelude.
#[allow(warnings)]
mod __SUPERCOV_MODULE__ {
    extern crate std;
    use std::option::Option::{self, None, Some};
    use std::result::Result::Ok;
    use std::string::String;
    use std::borrow::ToOwned;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// The active mutant's index in its file's list; `UNREAD` before the
    /// environment is read, `NONE` where it names none.
    static ACTIVE: AtomicU64 = AtomicU64::new(UNREAD);
    /// The active mutant's file, as `mutants.json` keys it. A wasm host
    /// may switch another file's mutant on in the same instance.
    static FILE: Mutex<String> = Mutex::new(String::new());
    /// The active file's length, so a switch of another file with the
    /// active mutant's index, which every file numbering its own mutants
    /// has, is told apart without taking the lock on every evaluation.
    static FILE_LENGTH: AtomicUsize = AtomicUsize::new(usize::MAX);
    /// The address of a `file` literal already found equal to the active
    /// file, so the active switch takes no lock either; `0` for none.
    static FILE_SEEN: AtomicUsize = AtomicUsize::new(0);
    static HITS: AtomicU64 = AtomicU64::new(0);
    static LIMIT: AtomicU64 = AtomicU64::new(0);
    /// Set where `SUPERCOV_MUTANT_COUNT_FILE` names a file: the process is a
    /// control run, which keeps the original code in place and counts the
    /// named mutant's evaluations, writing each power of two it reaches to
    /// that file. The pass sets the mutant's hit limit from it.
    static COUNT_ONLY: AtomicU64 = AtomicU64::new(0);
    const UNREAD: u64 = u64::MAX;
    const NONE: u64 = u64::MAX - 1;
    /// The hit limit where `SUPERCOV_MUTANT_HIT_LIMIT` is unset; `0` there
    /// is none.
    const DEFAULT_LIMIT: u64 = 1_000_000;

    /// Reads `SUPERCOV_ACTIVE_MUTANT` (`<file>#<index>`, `-` for none).
    #[cold]
    #[inline(never)]
    fn read() -> u64 {
        let limit = match std::env::var("SUPERCOV_MUTANT_HIT_LIMIT") {
            Ok(value) => value.trim().parse::<u64>().unwrap_or(DEFAULT_LIMIT),
            _ => DEFAULT_LIMIT,
        };
        LIMIT.store(limit, Ordering::Relaxed);
        let mut named = match std::env::var("SUPERCOV_ACTIVE_MUTANT") {
            Ok(value) => value,
            _ => String::new(),
        };
        // A control run: no mutant is active, and the counted one is named
        // apart, so nothing reading `SUPERCOV_ACTIVE_MUTANT` takes the run
        // for a mutated one.
        if named.is_empty() && std::env::var_os("SUPERCOV_MUTANT_COUNT_FILE").is_some() {
            if let Ok(counted) = std::env::var("SUPERCOV_COUNTED_MUTANT") {
                COUNT_ONLY.store(1, Ordering::Relaxed);
                LIMIT.store(0, Ordering::Relaxed);
                named = counted;
            }
        }
        let active = match named.rsplit_once('#') {
            Some((file, index)) => match index.parse::<u64>() {
                Ok(index) if index < NONE => {
                    set_file(file);
                    index
                }
                _ => NONE,
            },
            None => NONE,
        };
        ACTIVE.store(active, Ordering::Relaxed);
        active
    }

    /// Past the limit a loop the mutant made endless ends here, in its own
    /// process, which nothing the code under test catches can carry on
    /// from. The pass reads the line it appends beside the results.
    #[cold]
    #[inline(never)]
    fn timeout(file: &str, index: u64) -> ! {
        if let Ok(results) = std::env::var("SUPERCOV_STRONG_RESULTS") {
            let line = std::format!(
                "{{\"mutant\": {:?}, \"attemptId\": null, \"pass\": \"main\"}}\n",
                std::format!("{file}#{index}")
            );
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(std::format!("{results}.timeouts.jsonl"))
            {
                let _ = std::io::Write::write_all(&mut out, line.as_bytes());
            }
        }
        let _ = std::io::Write::write_all(&mut std::io::stderr(), b"\nSUPERCOV_MUTANT_TIMEOUT\n");
        std::process::abort()
    }

    #[cold]
    #[inline(never)]
    fn counted(hits: u64) {
        if let Some(path) = std::env::var_os("SUPERCOV_MUTANT_COUNT_FILE") {
            if let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = std::io::Write::write_all(&mut out, std::format!("{hits}\n").as_bytes());
            }
        }
    }

    /// The first time a process evaluates its active mutant, it says so in
    /// a line beside the pass's results: a mutant whose tests all pass and
    /// that no process reached ran in no test in its mutated form (a Worker
    /// built apart from the pass, say), and is not called a survivor.
    #[cold]
    #[inline(never)]
    fn reached(file: &str, index: u64) {
        if let Ok(results) = std::env::var("SUPERCOV_STRONG_RESULTS") {
            let line = std::format!("{file}#{index}\n");
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(std::format!("{results}.reached"))
            {
                let _ = std::io::Write::write_all(&mut out, line.as_bytes());
            }
        }
    }

    // A wasm module has no environment: the host that instantiates it (the
    // Node hook of `rust-wasm-node.mjs`) writes the active mutant's file
    // into this buffer and names its index, before any test runs.
    #[cfg(target_arch = "wasm32")]
    static mut BUFFER: [u8; 4096] = [0; 4096];

    #[cfg(target_arch = "wasm32")]
    #[unsafe(no_mangle)]
    pub extern "C" fn __SUPERCOV_BUFFER_EXPORT__() -> u32 {
        unsafe { (&raw mut BUFFER) as usize as u32 }
    }

    #[cfg(target_arch = "wasm32")]
    #[unsafe(no_mangle)]
    pub extern "C" fn __SUPERCOV_ACTIVATE_EXPORT__(length: u32, index: u64) {
        let length = (length as usize).min(4096);
        let bytes = unsafe { &(*(&raw const BUFFER))[..length] };
        set_file(&String::from_utf8_lossy(bytes));
        LIMIT.store(0, Ordering::Relaxed);
        HITS.store(0, Ordering::Relaxed);
        ACTIVE.store(if index < NONE { index } else { NONE }, Ordering::Relaxed);
    }

    /// Bounds the active mutant's evaluations in this instance, as
    /// `SUPERCOV_MUTANT_HIT_LIMIT` does a process's: a Worker serves every
    /// test from one instance, and a loop a mutant made endless there would
    /// hold it, and each test after, for good. Past the limit the instance
    /// traps, and the request that ran it fails.
    #[cfg(target_arch = "wasm32")]
    #[unsafe(no_mangle)]
    pub extern "C" fn __SUPERCOV_LIMIT_EXPORT__(limit: u64) {
        LIMIT.store(limit, Ordering::Relaxed);
    }

    /// How often the active mutant was evaluated in this instance: the
    /// host of a Worker reads it after each call into the module, as a
    /// Worker has no file to say so in.
    #[cfg(target_arch = "wasm32")]
    #[unsafe(no_mangle)]
    pub extern "C" fn __SUPERCOV_HITS_EXPORT__() -> u64 {
        HITS.load(Ordering::Relaxed)
    }

    fn set_file(file: &str) {
        let mut held = match FILE.lock() {
            Ok(held) => held,
            Err(poisoned) => poisoned.into_inner(),
        };
        held.clear();
        held.push_str(file);
        FILE_SEEN.store(0, Ordering::Relaxed);
        FILE_LENGTH.store(file.len(), Ordering::Relaxed);
    }

    #[inline]
    fn is_file(file: &'static str) -> bool {
        if file.len() != FILE_LENGTH.load(Ordering::Relaxed) {
            return false;
        }
        if file.as_ptr() as usize == FILE_SEEN.load(Ordering::Relaxed) {
            return true;
        }
        file_matches(file)
    }

    #[cold]
    #[inline(never)]
    fn file_matches(file: &'static str) -> bool {
        let held = match FILE.lock() {
            Ok(held) => held,
            Err(poisoned) => poisoned.into_inner(),
        };
        let same = held.as_str() == file;
        if same {
            FILE_SEEN.store(file.as_ptr() as usize, Ordering::Relaxed);
        }
        same
    }

    /// Whether mutant `index` of `file` is the process's active one. Counts
    /// its evaluations.
    #[inline]
    pub fn on(file: &'static str, index: u64) -> bool {
        let mut active = ACTIVE.load(Ordering::Relaxed);
        if active == UNREAD {
            active = read();
        }
        if active != index || !is_file(file) {
            return false;
        }
        let hits = HITS.fetch_add(1, Ordering::Relaxed) + 1;
        if COUNT_ONLY.load(Ordering::Relaxed) != 0 {
            if hits.is_power_of_two() {
                counted(hits);
            }
            return false;
        }
        if hits == 1 {
            reached(file, index);
        }
        let limit = LIMIT.load(Ordering::Relaxed);
        if limit != 0 && hits > limit {
            timeout(file, index);
        }
        true
    }
}
