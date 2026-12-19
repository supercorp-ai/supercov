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
    use std::sync::atomic::{AtomicU64, Ordering};

    /// The active mutant's index in its file's list; `UNREAD` before the
    /// environment is read, `NONE` where it names none.
    static ACTIVE: AtomicU64 = AtomicU64::new(UNREAD);
    /// The active mutant's `key`, which each switch carries for itself:
    /// `UNREAD` and `NONE` as `ACTIVE` is.
    static KEY: AtomicU64 = AtomicU64::new(UNREAD);
    /// The active mutant's file, as `mutants.json` keys it. A wasm host
    /// may switch another file's mutant on in the same instance.
    static FILE: Mutex<String> = Mutex::new(String::new());
    static HITS: AtomicU64 = AtomicU64::new(0);
    static LIMIT: AtomicU64 = AtomicU64::new(0);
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
        let named = match std::env::var("SUPERCOV_ACTIVE_MUTANT") {
            Ok(value) => value,
            _ => String::new(),
        };
        let (active, key) = match named.rsplit_once('#') {
            Some((file, index)) => match index.parse::<u64>() {
                Ok(index) if index < NONE => {
                    set_file(file);
                    (index, key(file, index))
                }
                _ => (NONE, NONE),
            },
            None => (NONE, NONE),
        };
        ACTIVE.store(active, Ordering::Relaxed);
        KEY.store(key, Ordering::Relaxed);
        active
    }

    /// The number the switches of mutant `index` of `file` carry
    /// (`rust_schemata::switch_key`): FNV-1a over the file, `#` and the
    /// index's bytes, kept clear of `UNREAD` and `NONE`.
    fn key(file: &str, index: u64) -> u64 {
        // Written for every edition: before 2021 an array's `into_iter`
        // yields references.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in file.bytes().chain(Some(b'#')).chain(index.to_le_bytes().iter().copied()) {
            hash = (hash ^ byte as u64).wrapping_mul(0x0100_0000_01b3);
        }
        if hash >= NONE { hash - 2 } else { hash }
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
        let file = String::from_utf8_lossy(bytes);
        set_file(&file);
        LIMIT.store(0, Ordering::Relaxed);
        HITS.store(0, Ordering::Relaxed);
        let (active, key) = if index < NONE { (index, key(&file, index)) } else { (NONE, NONE) };
        ACTIVE.store(active, Ordering::Relaxed);
        KEY.store(key, Ordering::Relaxed);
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
    }

    fn is_file(file: &str) -> bool {
        match FILE.lock() {
            Ok(held) => held.as_str() == file,
            Err(poisoned) => poisoned.into_inner().as_str() == file,
        }
    }

    /// Whether mutant `index` of `file`, whose switches carry `key`, is the
    /// process's active one. Counts its evaluations. Inlined even where the
    /// test profile does not optimize: a switch that is not the active
    /// mutant's is one load and one compare.
    #[inline(always)]
    pub fn on(file: &'static str, index: u64, key: u64) -> bool {
        let active = KEY.load(Ordering::Relaxed);
        if active != key && active != UNREAD {
            return false;
        }
        matched(file, index)
    }

    /// `on` where the key matches, or before the environment is read: the
    /// file and index decide, as two mutants may share a key.
    #[cold]
    #[inline(never)]
    fn matched(file: &'static str, index: u64) -> bool {
        let mut active = ACTIVE.load(Ordering::Relaxed);
        if active == UNREAD {
            active = read();
        }
        if active != index || !is_file(file) {
            return false;
        }
        let hits = HITS.fetch_add(1, Ordering::Relaxed) + 1;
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
