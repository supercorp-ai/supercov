//! The region runtime for owned Rust probes, and its strict reader.
//!
//! Each instrumented crate owns its state. The recorder code is shared
//! by native crates or embedded when the build needs its own compiler.
//! All crates of a process map one region, holding each probe's sequence and
//! thread. The runtime never computes coverage: the reader rebuilds the
//! records in execution order and the evidence model takes them from there.

use crate::fault_fs as fs;
use crate::fault_process::Launch;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RustProbeObservation<'a> {
    Hit {
        id: &'a str,
    },
    Decision {
        id: &'a str,
        values: Vec<Option<bool>>,
        outcome: bool,
    },
    /// Control passed a statement that asserts. A failing assertion panics,
    /// so reaching the marker means it held.
    Assertion {
        id: &'a str,
    },
}

/// One record a process wrote, with the thread that wrote it. Records come
/// back in execution order, but a test that spawns threads interleaves them:
/// an assertion witnesses its own thread's records and no other's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustProbeEntry<'a> {
    pub thread: u64,
    pub observation: RustProbeObservation<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RustProbeReadError {
    Io(String),
    UnsafeEntry(String),
    InvalidHeader,
    InvalidRecord(usize),
}

impl std::fmt::Display for RustProbeReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "Rust probe I/O failed: {error}"),
            Self::UnsafeEntry(path) => write!(formatter, "unsafe Rust probe entry: {path}"),
            Self::InvalidHeader => write!(formatter, "invalid Rust probe header"),
            Self::InvalidRecord(line) => {
                write!(formatter, "invalid Rust probe record at line {line}")
            }
        }
    }
}

impl std::error::Error for RustProbeReadError {}

const REGION_TEMPLATE: &str = include_str!("../runtime-assets/rust-region-runtime.rs");

/// Where a test's instrumented code writes its evidence.
pub const EVIDENCE_DIR_ENV: &str = "SUPERCOV_RUST_EVIDENCE_DIR";
/// Every process a measured command starts finds the run's id here: a test
/// or a harness that wants to know it is measured looks for this variable.
pub const RUN_ID_ENV: &str = "SUPERCOV_RUN_ID";

/// The environment a measured command runs in: the inherited one, with the
/// run's id in `RUN_ID_ENV` and, where Supercov set one of the command's own
/// variables (Go's `GOFLAGS`, Maven's `MAVEN_OPTS`), that value in place of
/// the inherited one.
pub(crate) fn measured_environment(
    inherited: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    replaced: Option<(&str, String)>,
    run_id: &str,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let replaced_name = replaced.as_ref().map(|(name, _)| *name);
    inherited
        .filter(|(name, _)| {
            name != RUN_ID_ENV && replaced_name.is_none_or(|replaced| name != replaced)
        })
        .chain(replaced.map(|(name, value)| (name.into(), value.into())))
        .chain([(RUN_ID_ENV.into(), run_id.into())])
        .collect()
}
/// The instrumentation the tests a runner starts belong to: a runner of
/// Supercov's (nextest's target runner, the doctest wrappers) runs in a
/// process of its own and reads it from here.
pub const PROBE_TOKEN_ENV: &str = "SUPERCOV_RUST_PROBE_TOKEN";

/// A test's evidence directory, said twice: by the variable every
/// instrumentation reads, and by one only `token`'s reads first. A Supercov
/// that a test starts -- Supercov measuring itself -- sets the first for its
/// own tests; this instrumentation's code below them still writes into this
/// test's evidence, where it is read.
pub fn evidence_environment(token: &str, directory: &Path) -> [(String, std::path::PathBuf); 2] {
    [
        (EVIDENCE_DIR_ENV.to_owned(), directory.to_owned()),
        (format!("{EVIDENCE_DIR_ENV}_{token}"), directory.to_owned()),
    ]
}
const REGION_MAGIC: &[u8; 8] = b"SCVRGN01";
const REGION_VERSION: u32 = 1;

/// The region runtime for one crate root. Every crate of an instrumentation
/// shares `token` and `layout`, so their copies map one region per process.
/// `crate_key` names the crate's exports where the region is static memory
/// (wasm): each crate of a module keeps its own there.
pub fn render_rust_region_runtime(
    module_name: &str,
    token: &str,
    crate_key: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
    // The ordinals of the `cfgs` in this crate's own files.
    crate_cfgs: &[usize],
    // The crate's place among `layout`'s stamps.
    place: usize,
) -> String {
    // Every name here is Supercov's own: the runtime module chosen to clash
    // with none of the crate's, the instrumentation's hex token and a crate
    // key of it, and gates the instrumenter read with `cfg!`'s parser.
    let template = include_str!("../runtime-assets/rust-probe-bindings.rs");
    let backend =
        format!("mod backend {{ {REGION_TEMPLATE} }}").replace("__SUPERCOV_INLINE__", "always");
    // A test can build this same source again with its own Cargo command.
    // Only the build given this recorder's search paths can link the library.
    // A nested build keeps the same token, layout and crate-specific exports.
    let backend = if layout.native_collector {
        let name = format!("supercov_collector_{token}");
        // A Worker build can inherit the host flags, but its compiler
        // cannot link the host library.
        let native = format!(r#"all({COLLECTOR_CFG}, not(target_family = "wasm"))"#);
        format!(
            "#[cfg({native})] extern crate {name} as backend;\n    #[cfg(not({native}))] {backend}"
        )
    } else {
        backend
    };
    let stamp = layout.stamps.get(place).copied().unwrap_or_default();
    // Every crate compiles what it is given: only a run that places value
    // probes pays for them.
    let values = if crate::rust_instrumenter::value_probes() {
        include_str!("../runtime-assets/rust-value-bindings.rs")
    } else {
        ""
    };
    render(
        &template
            .replace("__SUPERCOV_BACKEND__", &backend)
            .replace("__SUPERCOV_STAMP__", &format!("({place}, {stamp})"))
            .replace("__SUPERCOV_VALUES__", values),
        module_name,
        token,
        crate_key,
        layout,
        crate_cfgs,
    )
}

// Cargo fingerprints RUSTFLAGS for every dependency. Only advertise
// that this build can link a native recorder there. The instrumented
// roots still name the exact library for their layout in extern crate.
pub(crate) const COLLECTOR_CFG: &str = "__supercov_native_collector";

pub(crate) const COLLECTOR_DIR: &str = ".supercov/recorder";

/// Where a project keeps the library it built last.
const COLLECTOR_STORE: &str = ".supercov/cache/rust-recorder";

pub(crate) fn collector_file(token: &str) -> String {
    format!("{COLLECTOR_DIR}/libsupercov_collector_{token}.rlib")
}

/// Rustc needs the crate directly when building a measured module and
/// as a dependency when linking that module into another executable.
/// Keep this directory off the native linker and framework search paths.
pub(crate) fn collector_flags(directory: &Path) -> [String; 2] {
    ["crate", "dependency"].map(|kind| format!("-L{kind}={}", directory.display()))
}

/// The compiler selected for the command builds Supercov's own library
/// with optimization. The application keeps its own profile. `kept` is the
/// project whose last library serves again where the same compiler would
/// build the same code, and what else says it is the same compiler.
pub(crate) fn build_collector(
    mut command: std::process::Command,
    workspace: &Path,
    token: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
    kept: Option<(&Path, &str)>,
) -> Result<(), String> {
    let dir = workspace.join(COLLECTOR_DIR);
    let name = format!("supercov_collector_{token}");
    let code = render(REGION_TEMPLATE, "recorder", token, "native", layout, &[])
        .replace("__SUPERCOV_INLINE__", "never");
    let input = dir.join("collector.rs");
    // Only a freshly prepared workspace gets a library. Create the
    // reserved directory ourselves, rejecting a pre-existing link.
    // fault-site: rust-runtime.recorder-parent
    fs::create_dir(workspace.join(".supercov")).map_err(|e| e.to_string())?;
    // fault-site: rust-runtime.recorder-directory
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    // fault-site: rust-runtime.recorder-source
    fs::write(&input, &code).map_err(|e| e.to_string())?;
    let library = workspace.join(collector_file(token));
    let identity =
        kept.map(|(_, build)| Sha256::digest(format!("{command:?}\0{build}\0{code}").as_bytes()));
    let store = |(root, _): (&Path, &str)| root.join(COLLECTOR_STORE);
    let stored = kept.zip(identity.as_ref()).and_then(|(kept, digest)| {
        // fault-site: rust-runtime.recorder-stored
        crate::rust_build_cache::read_checked(kept.0, &store(kept))
            .and_then(|bytes| bytes.strip_prefix(&digest[..]).map(<[u8]>::to_vec))
    });
    if let Some(bytes) = stored {
        // fault-site: rust-runtime.recorder-reuse
        return fs::write(&library, bytes).map_err(|e| e.to_string());
    }
    let result = command
        .current_dir(workspace)
        .args([
            "--edition=2021",
            "--crate-name",
            &name,
            "--crate-type=rlib",
            "-O",
            "--out-dir",
        ])
        .arg(&dir)
        .arg(&input)
        // fault-site: rust-runtime.compile-recorder
        .launch_output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).to_string());
    }
    // Keeping it is optional: the next edit then compiles it again.
    if let (Some(kept), Some(identity)) = (kept, identity)
        // fault-site: rust-runtime.recorder-keep
        && let Ok(bytes) = fs::read(&library)
    {
        // fault-site: rust-runtime.recorder-store
        crate::rust_build_cache::write_checked(
            kept.0,
            &store(kept),
            &[&identity[..], &bytes].concat(),
        );
    }
    Ok(())
}

fn render(
    template: &str,
    module_name: &str,
    token: &str,
    crate_key: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
    crate_cfgs: &[usize],
) -> String {
    let mut table = String::new();
    for ordinal in crate_cfgs {
        let predicate = &layout.cfgs[*ordinal].predicate;
        table.push_str(&format!("({ordinal}, cfg!({predicate})), "));
    }
    template
        .replace("__SUPERCOV_MODULE__", module_name)
        .replace("__SUPERCOV_HITS__", &layout.hits.len().to_string())
        .replace(
            "__SUPERCOV_ASSERTIONS__",
            &layout.assertions.len().to_string(),
        )
        .replace(
            "__SUPERCOV_DECISIONS__",
            &layout.decisions.len().to_string(),
        )
        .replace("__SUPERCOV_CFGS__", &layout.cfgs.len().to_string())
        .replace("__SUPERCOV_STAMPS__", &layout.stamps.len().to_string())
        .replace("__SUPERCOV_CFG_TABLE__", &table)
        .replace("__SUPERCOV_TOKEN__", token)
        .replace(
            "__SUPERCOV_REGION_EXPORT__",
            &format!("__supercov_region_{crate_key}"),
        )
        .replace(
            "__SUPERCOV_CLEAR_EXPORT__",
            &format!("__supercov_clear_{crate_key}"),
        )
}

const REGION_HEADER: usize = 128;
const REGION_PAGE: usize = 4096;

struct RegionHeader {
    entries_per_decision: usize,
    body_at: usize,
    /// Where the `cfg` gates' bytes start.
    cfgs_at: usize,
    /// Whether every crate that wrote into the region was built from the
    /// sources this numbering is of. One built before an edit numbers its
    /// probes as they were then, so nothing in its region can be read.
    current: bool,
}

/// A region's header, checked against this instrumentation: its token, the
/// size of every table and each crate's stamp. `None` where its process was
/// killed before the header was finished, as a test that starts programs and
/// kills them does: a probe records nothing until then.
fn region_header(
    bytes: &[u8],
    token: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
) -> Result<Option<RegionHeader>, RustProbeReadError> {
    const HEADER: usize = REGION_HEADER;
    // Made, and not given its size yet.
    if bytes.is_empty() {
        return Ok(None);
    }
    let header = bytes
        .get(..HEADER)
        .ok_or(RustProbeReadError::InvalidHeader)?;
    let u32_at = |offset: usize| {
        u32::from_le_bytes(
            header[offset..offset + 4]
                .try_into()
                .expect("four bytes of the header"),
        )
    };
    // The magic number is the last the runtime writes of the header. Before
    // it, each field is there or still zero, and nothing is recorded.
    let unfinished = header[..8] == [0; 8];
    let is = |wrote: u32, expected: usize| wrote as usize == expected || unfinished && wrote == 0;
    // The token, Supercov's own hex, fits the header's sixteen bytes for it.
    let mut named = header[56..].iter().zip(token.as_bytes());
    if !unfinished && header[..8] != *REGION_MAGIC
        || !is(u32_at(8), REGION_VERSION as usize)
        || !is(u32_at(12), HEADER)
        || !is(u32_at(16), layout.hits.len())
        || !is(u32_at(20), layout.assertions.len())
        || !is(u32_at(24), layout.decisions.len())
        || !is(u32_at(72), layout.cfgs.len())
        || !is(u32_at(76), layout.stamps.len())
        || !named.all(|(wrote, expected)| is((*wrote).into(), (*expected).into()))
    {
        return Err(RustProbeReadError::InvalidHeader);
    }
    if unfinished {
        let body = &bytes[HEADER..bytes.len().min(REGION_HEAD)];
        let recorded = body.iter().any(|byte| *byte != 0);
        return if recorded {
            Err(RustProbeReadError::InvalidHeader)
        } else {
            Ok(None)
        };
    }
    let entries_per_decision = u32_at(28) as usize;
    let body_at = u32_at(32) as usize;
    let cfgs_at = body_at
        + layout.hits.len() * 8
        + layout.assertions.len() * 8
        + layout.decisions.len() * entries_per_decision * 32;
    let stamps = bytes
        .get(cfgs_at + layout.cfgs.len().next_multiple_of(8)..)
        .unwrap_or_default()
        .chunks_exact(8)
        .map(|stamp| u64::from_le_bytes(stamp.try_into().expect("eight bytes of a stamp")));
    Ok(Some(RegionHeader {
        entries_per_decision,
        body_at,
        cfgs_at,
        current: stamps
            .zip(&layout.stamps)
            .all(|(wrote, expected)| wrote == 0 || wrote == *expected),
    }))
}

/// The first bytes read of a region's file: its header, and which pages were
/// marked in any but the largest.
const REGION_HEAD: usize = 4096;

/// What a region's file must be read for beside its head: the pages marked,
/// each with the entry that may run into the page after it, and the tail its
/// gates and stamps are in. A test touches a few pages of a file that has
/// room for every probe of the project, and read whole for each test, those
/// files were a third of a second of ripgrep's run.
fn marked_parts(
    head: &[u8],
    length: usize,
    token: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
) -> Vec<std::ops::Range<usize>> {
    const ENTRY: usize = 32;
    // A header that is not this run's is refused by whoever parses it.
    let Ok(Some(header)) = region_header(head, token, layout) else {
        return Vec::new();
    };
    let mut parts = Vec::<std::ops::Range<usize>>::new();
    let tail = header.cfgs_at.min(length);
    let pages = (header.body_at..tail).step_by(REGION_PAGE).enumerate();
    // Past the head, a page's mark is not known yet: it is read.
    let marked = pages.filter(|(page, _)| {
        head.get(REGION_HEADER + page / 8)
            .is_none_or(|byte| byte & (1 << (page % 8)) != 0)
    });
    marked.for_each(|(_, start)| {
        let end = start + REGION_PAGE + ENTRY;
        match parts.last_mut() {
            Some(last) if last.end >= start => last.end = end,
            _ => parts.push(start..end),
        }
    });
    parts.push(REGION_HEAD..header.body_at.max(REGION_HEAD));
    parts.push(tail..length);
    parts
}

/// One region, read back as the records its process wrote, in the order it
/// wrote them: each slot holds its first sighting's sequence and thread, and
/// the overflow file beside it the decision combinations the region had no
/// room for. Pages the bitmap says no probe touched are not read.
pub fn parse_rust_region<'a>(
    bytes: &[u8],
    overflow: Option<&[u8]>,
    token: &str,
    layout: &'a crate::rust_instrumenter::RustProbeLayout,
) -> Result<Vec<RustProbeEntry<'a>>, RustProbeReadError> {
    const HEADER: usize = REGION_HEADER;
    const PAGE: usize = REGION_PAGE;
    const ENTRY: usize = 32;
    // marked_slots yields only complete slots, including on a truncated page.
    let u64_at = |offset: usize| {
        u64::from_le_bytes(
            bytes[offset..offset + 8]
                .try_into()
                .expect("eight bytes of a slot"),
        )
    };
    let Some(RegionHeader {
        entries_per_decision,
        body_at,
        current: true,
        ..
    }) = region_header(bytes, token, layout)?
    else {
        return Ok(Vec::new());
    };
    // Visit only slots that start on marked pages. Tables can start partway
    // through a page, and a decision can span two pages. Round both bounds
    // up so its first byte alone determines which page owns it.
    let marked_slots = |start: usize, stride: usize, count: usize| {
        let slots = count.min(bytes.len().saturating_sub(start) / stride);
        let first = start - body_at;
        let end = first + slots * stride;
        (first / PAGE..end.div_ceil(PAGE))
            .filter(move |page| {
                bytes
                    .get(HEADER + page / 8)
                    .is_some_and(|byte| byte & (1 << (page % 8)) != 0)
            })
            .flat_map(move |page| {
                let offset = page * PAGE;
                let low = offset.saturating_sub(first).div_ceil(stride);
                let high = (offset + PAGE - first).div_ceil(stride);
                low..high.min(slots)
            })
    };
    let slot = |offset: usize| -> Option<(u64, u64)> {
        let value = u64_at(offset);
        (value != 0).then_some((value >> 32, value & 0xffff_ffff))
    };
    let mut records = Vec::<(u64, RustProbeEntry<'a>)>::new();
    let hits_at = body_at;
    for ordinal in marked_slots(hits_at, 8, layout.hits.len()) {
        let id = &layout.hits[ordinal];
        if let Some((sequence, thread)) = slot(hits_at + ordinal * 8) {
            records.push((
                sequence,
                RustProbeEntry {
                    thread,
                    observation: RustProbeObservation::Hit { id },
                },
            ));
        }
    }
    let assertions_at = hits_at + layout.hits.len() * 8;
    for ordinal in marked_slots(assertions_at, 8, layout.assertions.len()) {
        let id = &layout.assertions[ordinal];
        if let Some((sequence, thread)) = slot(assertions_at + ordinal * 8) {
            records.push((
                sequence,
                RustProbeEntry {
                    thread,
                    observation: RustProbeObservation::Assertion { id },
                },
            ));
        }
    }
    let decisions_at = assertions_at + layout.assertions.len() * 8;
    // Two bits per condition, in the same u128 as the runtime's frame.
    const MAX_CONDITIONS: usize = u128::BITS as usize / 2;
    // A slot past the end of the file holds nothing, so only the slots the
    // file has are read: a damaged header naming billions of entries per
    // decision reads as what is there instead of looping through them.
    let slots = layout.decisions.len().saturating_mul(entries_per_decision);
    for entry in marked_slots(decisions_at, ENTRY, slots) {
        let at = decisions_at + entry * ENTRY;
        if bytes[at] != 2 {
            continue;
        }
        let id = &layout.decisions[entry / entries_per_decision];
        let first = u64_at(at + 8);
        if first == 0 {
            continue;
        }
        let invalid = || RustProbeReadError::InvalidRecord(entry + 1);
        let outcome = match bytes[at + 1] {
            1 => false,
            2 => true,
            _ => return Err(invalid()),
        };
        let width = bytes[at + 2] as usize;
        if width > MAX_CONDITIONS {
            return Err(invalid());
        }
        let bits = u128::from_le_bytes(bytes[at + 16..at + 32].try_into().expect("complete slot"));
        let mut values = Vec::with_capacity(width);
        for index in 0..width {
            values.push(match (bits >> (2 * index)) & 3 {
                0 => None,
                1 => Some(false),
                2 => Some(true),
                _ => return Err(invalid()),
            });
        }
        records.push((
            first >> 32,
            RustProbeEntry {
                thread: first & 0xffff_ffff,
                observation: RustProbeObservation::Decision {
                    id,
                    values,
                    outcome,
                },
            },
        ));
    }
    // Overflow: `D <sequence> <thread> <ordinal> <values> <outcome>`.
    for (index, row) in overflow
        .unwrap_or_default()
        .split_inclusive(|byte| *byte == b'\n')
        .enumerate()
    {
        // The last write can stop just after the tab before the outcome.
        // Never supply a false observation for an unwritten value.
        let line = row.strip_suffix(b"\n").unwrap_or(row);
        if line.is_empty() {
            continue;
        }
        let invalid = || RustProbeReadError::InvalidRecord(index + 1);
        let line = std::str::from_utf8(line).map_err(|_| invalid())?;
        let fields = line.split('\t').collect::<Vec<_>>();
        let [kind, sequence, thread, ordinal, values, outcome] = fields.as_slice() else {
            if !row.ends_with(b"\n") && fields.len() < 6 {
                continue;
            }
            return Err(invalid());
        };
        if *kind != "D" || values.len() > MAX_CONDITIONS {
            return Err(invalid());
        }
        let outcome = match *outcome {
            "0" => false,
            "1" => true,
            "" if !row.ends_with(b"\n") => continue,
            _ => return Err(invalid()),
        };
        let id = layout
            .decisions
            .get(ordinal.parse::<usize>().map_err(|_| invalid())?)
            .ok_or_else(invalid)?;
        let values = values
            .bytes()
            .map(|digit| match digit {
                b'1' => Ok(Some(false)),
                b'2' => Ok(Some(true)),
                b'0' => Ok(None),
                _ => Err(invalid()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        records.push((
            sequence.parse().map_err(|_| invalid())?,
            RustProbeEntry {
                thread: thread.parse().map_err(|_| invalid())?,
                observation: RustProbeObservation::Decision {
                    id,
                    values,
                    outcome,
                },
            },
        ));
    }
    records.sort_by_key(|(sequence, _)| *sequence);
    Ok(records.into_iter().map(|(_, entry)| entry).collect())
}

/// What the builds of a run said of each `cfg` gate: bit 0 some crate was
/// built without the gated code, bit 1 some crate with it. Zero: no process
/// of a crate holding it ever mapped a region, and the run cannot tell.
pub fn parse_rust_region_cfgs(
    bytes: &[u8],
    token: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
) -> Result<Vec<u8>, RustProbeReadError> {
    let header = region_header(bytes, token, layout)?.filter(|header| header.current);
    let gates = header.and_then(|header| bytes.get(header.cfgs_at..));
    let gates = gates.unwrap_or_default();
    Ok((0..layout.cfgs.len())
        .map(|ordinal| gates.get(ordinal).copied().unwrap_or(0) & 3)
        .collect())
}

/// Every region of `token`'s instrumentation under `root`, at any depth --
/// a run keeps a directory per test -- with what each said of the `cfg`
/// gates, accumulated.
pub fn read_rust_cfg_settlement(
    root: &Path,
    token: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
) -> Result<Vec<u8>, RustProbeReadError> {
    let mut settled = vec![0_u8; layout.cfgs.len()];
    if layout.cfgs.is_empty() {
        return Ok(settled);
    }
    settle_under(root, token, layout, &mut settled)?;
    Ok(settled)
}

/// What the regions of `token` at any depth under `directory` said of the
/// `cfg` gates, folded into `settled`.
fn settle_under(
    directory: &Path,
    token: &str,
    layout: &crate::rust_instrumenter::RustProbeLayout,
    settled: &mut [u8],
) -> Result<(), RustProbeReadError> {
    // fault-site: rust-runtime.settle-under.read-dir
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(RustProbeReadError::Io(error.to_string())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| RustProbeReadError::Io(error.to_string()))?;
        let kind =
            // fault-site: rust-runtime.settle-under.file-type
            fs::file_type(&entry).map_err(|error| RustProbeReadError::Io(error.to_string()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if kind.is_dir() {
            settle_under(&entry.path(), token, layout, settled)?;
        } else if kind.is_file()
            && name.starts_with(&format!("{token}-"))
            && name.ends_with(".region")
        {
            // fault-site: rust-runtime.settle-under.read-file
            let bytes = fs::read_parts(entry.path(), REGION_HEAD, |head, length| {
                // The gates and the stamps are all of it this reads.
                let header = region_header(head, token, layout).ok().flatten();
                header
                    .map(|header| header.cfgs_at..length)
                    .into_iter()
                    .collect()
            })
            .map_err(|error| RustProbeReadError::Io(error.to_string()))?;
            // Both as long as the layout's cfgs, which are some.
            settled
                .iter_mut()
                .zip(parse_rust_region_cfgs(&bytes, token, layout)?)
                .for_each(|(slot, bits)| *slot |= bits);
        }
    }
    Ok(())
}

/// Every region of `token`'s instrumentation in a test's evidence
/// directory -- one per process the test ran -- read back as records, by
/// file name. A region another instrumentation wrote (a fixture instrumented
/// on its own inside the workspace) is not this run's and is left out.
pub fn read_rust_region_directory<'a>(
    directory: &Path,
    token: &str,
    layout: &'a crate::rust_instrumenter::RustProbeLayout,
) -> Result<Vec<(String, Vec<RustProbeEntry<'a>>)>, RustProbeReadError> {
    // The directory tells us which processes overflowed. Most did
    // not, so looking up a second file for every process is unnecessary.
    let prefix = format!("{token}-");
    let mut extra = std::collections::HashMap::new();
    let mut files = Vec::new();
    // fault-site: rust-runtime.read-rust-region-directory
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(RustProbeReadError::Io(error.to_string())),
    };
    for entry in entries {
        let entry = entry.map_err(|error| RustProbeReadError::Io(error.to_string()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !(name.ends_with(".region") || name.ends_with(".overflow"))
        {
            continue;
        }
        // fault-site: rust-runtime.region-file-type
        if !fs::file_type(&entry)
            .map_err(|error| RustProbeReadError::Io(error.to_string()))?
            .is_file()
        {
            return Err(RustProbeReadError::UnsafeEntry(name));
        }
        if let Some(stem) = name.strip_suffix(".overflow") {
            extra.insert(stem.to_owned(), entry.path());
        } else {
            files.push(name);
        }
    }
    files.sort();
    let mut read = Vec::new();
    for name in files {
        let bytes = fs::read_parts(directory.join(&name), REGION_HEAD, |head, length| {
            marked_parts(head, length, token, layout)
        })
        .map_err(|error| RustProbeReadError::Io(error.to_string()))?;
        let stem = name.strip_suffix(".region").expect("region filename");
        let overflow = if let Some(path) = extra.get(stem) {
            // fault-site: rust-runtime.read-overflow
            let bytes = fs::read(path);
            Some(bytes.map_err(|error| RustProbeReadError::Io(error.to_string()))?)
        } else {
            None
        };
        read.push((
            name,
            parse_rust_region(&bytes, overflow.as_deref(), token, layout)?,
        ));
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    /// A measured command's environment: the run's id in place of any it
    /// inherited, and a variable Supercov set in place of the inherited one;
    /// the rest as inherited.
    #[test]
    fn a_measured_command_gets_the_run_id_and_what_supercov_set() {
        use std::ffi::OsString;
        let pair = |name: &str, value: &str| (OsString::from(name), OsString::from(value));
        let inherited = || {
            [
                pair(RUN_ID_ENV, "outer"),
                pair("GOFLAGS", "-v"),
                pair("HOME", "/home/t"),
            ]
            .into_iter()
        };
        assert_eq!(
            super::measured_environment(inherited(), Some(("GOFLAGS", "-count=1".into())), "run"),
            [
                pair("HOME", "/home/t"),
                pair("GOFLAGS", "-count=1"),
                pair(RUN_ID_ENV, "run"),
            ]
        );
        assert_eq!(
            super::measured_environment(inherited(), None, "run"),
            [
                pair("GOFLAGS", "-v"),
                pair("HOME", "/home/t"),
                pair(RUN_ID_ENV, "run"),
            ]
        );
    }

    #[test]
    fn each_probe_read_error_says_what_failed() {
        use super::RustProbeReadError as E;
        let messages = [
            E::Io("gone".into()),
            E::UnsafeEntry("../p".into()),
            E::InvalidHeader,
            E::InvalidRecord(4),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "Rust probe I/O failed: gone",
                "unsafe Rust probe entry: ../p",
                "invalid Rust probe header",
                "invalid Rust probe record at line 4",
            ]
        );
    }

    use super::*;
    use crate::rust_instrumenter::{RustProbeLayout, instrument_rust_source};
    use std::collections::BTreeMap;

    const TOKEN: &str = "0123456789ab";

    /// The region runtime as a crate root gets it, for a source whose probes
    /// were numbered alone.
    fn region_runtime(probes: &RustProbeLayout) -> String {
        // One crate: every gate is in its files.
        let crate_cfgs = (0..probes.cfgs.len()).collect::<Vec<_>>();
        render_rust_region_runtime(
            "__supercov_runtime_v1",
            TOKEN,
            "abcdef012345",
            probes,
            &crate_cfgs,
            0,
        )
    }

    /// Every region an evidence directory holds, read back as records.
    fn read_regions<'a>(
        evidence: &std::path::Path,
        probes: &'a RustProbeLayout,
    ) -> std::collections::BTreeMap<String, Vec<RustProbeEntry<'a>>> {
        read_rust_region_directory(evidence, TOKEN, probes)
            .unwrap()
            .into_iter()
            .collect()
    }

    fn temporary_directory(name: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "supercov-rust-runtime-{}-{nonce}-{name}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    /// A program in a container writes into a region on a bind mount the
    /// host reads while it runs. Docker Desktop's VM shows the host a shared
    /// mapping only after `msync`, so with `SUPERCOV_CONTAINER` set a flusher
    /// syncs every few milliseconds and stamps an epoch. Needs Docker and
    /// pulls an image: `scripts/rust-region-container.mjs` runs it.
    #[test]
    #[ignore = "needs a Docker daemon; run by scripts/rust-region-container.mjs"]
    fn a_region_in_a_container_is_read_live_from_the_host() {
        // The program maps its region first (main's own probe), waits to be
        // told to go, takes the decision, and says so: the host then has a
        // second to see it while the program sleeps on. Without the flusher
        // the VM's writeback shows it only seconds later, or at exit.
        let source = r#"fn work(n: u32) -> u32 {
    if n > 2 { n * 2 } else { n }
}

fn main() {
    std::fs::write("/w/ready", "ready").unwrap();
    while !std::path::Path::new("/w/go").exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    println!("{}", work(5));
    std::fs::write("/w/done", "done").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(120));
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("container");
        fs::write(
            directory.join("main.rs"),
            format!("{}\n{runtime}", transformed.code),
        )
        .unwrap();
        let image =
            std::env::var("SUPERCOV_RUST_IMAGE").unwrap_or_else(|_| "rust:1-bookworm".into());
        let name = format!(
            "supercov-region-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let started = Command::new("docker")
            .args(["run", "-d", "--name", &name])
            .arg("-v")
            .arg(format!("{}:/w", directory.display()))
            .args([
                "-e",
                "SUPERCOV_CONTAINER=1",
                "-e",
                "SUPERCOV_RUST_EVIDENCE_DIR=/w/evidence",
                &image,
                "sh",
                "-c",
                "cd /tmp && rustc --edition=2024 -O /w/main.rs -o program && ./program",
            ])
            .output()
            .unwrap();
        assert!(
            started.status.success(),
            "{}",
            String::from_utf8_lossy(&started.stderr)
        );
        struct Removed(String);
        impl Drop for Removed {
            fn drop(&mut self) {
                let _ = Command::new("docker").args(["rm", "-f", &self.0]).output();
            }
        }
        let _container = Removed(name.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
        while !directory.join("ready").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the program never got ready: {}",
                String::from_utf8_lossy(
                    &Command::new("docker")
                        .args(["logs", &name])
                        .output()
                        .unwrap()
                        .stderr
                )
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // Let the guest's periodic writeback carry everything written so far.
        std::thread::sleep(std::time::Duration::from_secs(6));
        fs::write(directory.join("go"), "go").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !directory.join("done").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the program never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The program sleeps for two minutes yet: whatever the host reads
        // now came through the live mapping.
        let evidence = directory.join("evidence");
        let work = transformed
            .manifest
            .decisions
            .iter()
            .find(|decision| decision.line == 2)
            .unwrap()
            .id
            .clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let (decisions, epoch) = loop {
            let regions = read_regions(&evidence, &transformed.probes);
            let decisions = regions
                .values()
                .flatten()
                .filter(|entry| {
                    matches!(&entry.observation, RustProbeObservation::Decision { id, .. } if *id == work)
                })
                .count();
            let epoch = fs::read_dir(&evidence)
                .ok()
                .and_then(|mut entries| entries.next())
                .and_then(|entry| fs::read(entry.ok()?.path()).ok())
                .and_then(|bytes| {
                    bytes
                        .get(48..52)
                        .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                })
                .unwrap_or(0);
            if decisions > 0 && epoch > 0 || std::time::Instant::now() > deadline {
                break (decisions, epoch);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let running = Command::new("docker")
            .args(["inspect", "-f", "{{.State.Running}}", &name])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&running.stdout).trim(), "true");
        assert_eq!(
            decisions, 1,
            "the decision the program took is visible while it runs"
        );
        assert!(epoch > 0, "the flusher stamps its epoch");
        drop(_container);
        let _ = Command::new("docker")
            .args(["run", "--rm", "-v"])
            .arg(format!("{}:/w", directory.display()))
            .args([
                &image,
                "rm",
                "-rf",
                "/w/evidence",
                "/w/ready",
                "/w/go",
                "/w/done",
            ])
            .output();
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_statement_after_one_the_target_strips_keeps_its_probe() {
        // semver's identifier.rs: the probe of the line after a stripped
        // statement goes right after that statement's `;`, and was dropped
        // with it, so a line every test ran read as never executed.
        let source = r#"fn width(value: u64) -> u32 {
    #[cfg(target_endian = "little")]
    let zero = value.leading_zeros();
    #[cfg(target_endian = "big")]
    let zero = value.trailing_zeros();

    let bytes = 8 - zero / 8;
    bytes
}

fn main() {
    println!("{}", width(1));
}
"#;
        let endian = if cfg!(target_endian = "little") {
            "little"
        } else {
            "big"
        };
        let cfg =
            crate::rust_instrumenter::TargetCfg::new(&[format!("target_endian=\"{endian}\"")
                .parse::<cargo_platform::Cfg>()
                .unwrap()]);
        let transformed = crate::rust_instrumenter::instrument_rust_file(
            "src/main.rs",
            source,
            "crate::__supercov_runtime_v1",
            false,
            Some(&cfg),
        )
        .unwrap();
        let after = transformed
            .manifest
            .points
            .iter()
            .find(|point| point.line == 7)
            .unwrap()
            .id
            .clone();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("stripped-neighbour");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        let hits = read_regions(&evidence, &transformed.probes)
            .into_values()
            .flatten()
            .filter_map(|entry| match entry.observation {
                RustProbeObservation::Hit { id } => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(hits.contains(&after.as_str()), "{after} not among {hits:?}");
        fs::remove_dir_all(directory).unwrap();
    }

    /// A program that hands its process to another with `exec` -- a cache
    /// front end handing over to the runner's Node -- runs no exit code; the
    /// region is the file, so what it recorded is there anyway.
    #[cfg(unix)]
    #[test]
    fn what_a_program_ran_before_exec_is_kept() {
        let source = r#"use std::os::unix::process::CommandExt;

fn restore(key: &str) -> &'static str {
    if key.starts_with("v1-") { "hit" } else { "miss" }
}

fn main() {
    let outcome = restore("v1-abc");
    let error = std::process::Command::new("/bin/sh")
        .args(["-c", &format!("echo {outcome}")])
        .exec();
    panic!("exec failed: {error}");
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("exec");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"hit\n");
        let decisions = read_regions(&evidence, &transformed.probes)
            .into_values()
            .flatten()
            .filter_map(|entry| match entry.observation {
                RustProbeObservation::Decision {
                    values, outcome, ..
                } => Some((values, outcome)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(decisions, [(vec![Some(true)], true)]);
        fs::remove_dir_all(directory).unwrap();
    }

    /// A Worker's take carries the region's header and the body pages its
    /// bitmap marks, nothing else. A decision entry follows the 8-byte
    /// slots, so it can start eight bytes before a page ends: its sighting
    /// and values are on the next page, which its record must mark too, or
    /// the take reads the entry as empty and loses the decision.
    #[test]
    fn a_decision_entry_across_a_page_is_read_from_marked_pages_alone() {
        // Pad the statements until the decision's first entry starts 8
        // bytes before a page ends (the slots are 8 bytes each).
        let mut padding = 0;
        let (transformed, entry_at) = loop {
            let source = format!(
                "fn main() {{\n    if std::env::args().count() > 0 {{ println!(\"some\"); }}\n{}}}\n",
                "    let _ = 0;\n".repeat(padding)
            );
            let transformed =
                instrument_rust_source("src/main.rs", &source, "crate::__supercov_runtime_v1")
                    .unwrap();
            let probes = &transformed.probes;
            assert_eq!(probes.decisions.len(), 1);
            let entry_at = (probes.hits.len() + probes.assertions.len()) * 8;
            if entry_at % 4096 == 4096 - 8 {
                break (transformed, entry_at);
            }
            padding += 1;
        };
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("entry-across-a-page");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        let region = fs::read_dir(&evidence)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "region")
            })
            .unwrap();
        let mut bytes = fs::read(&region).unwrap();
        // The take: every body page the bitmap leaves unmarked is zeros.
        let body_at = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
        let pages = (bytes.len() - body_at).div_ceil(4096);
        for page in 0..pages {
            if bytes[128 + page / 8] & (1 << (page % 8)) == 0 {
                let from = body_at + page * 4096;
                let to = bytes.len().min(from + 4096);
                bytes[from..to].fill(0);
            }
        }
        let decisions = parse_rust_region(&bytes, None, TOKEN, &transformed.probes)
            .unwrap()
            .into_iter()
            .filter_map(|entry| match entry.observation {
                RustProbeObservation::Decision {
                    values, outcome, ..
                } => Some((values, outcome)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            decisions,
            [(vec![Some(true)], true)],
            "the entry at body offset {entry_at}"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    /// A Supercov a test starts -- Supercov measuring itself -- names the
    /// shared evidence directory anew for its own tests. Code of the outer
    /// instrumentation running below them still writes where its own run
    /// reads: the directory named for its token.
    #[test]
    fn code_below_a_nested_run_writes_into_its_own_run_s_evidence() {
        let source = r#"fn main() {
    if std::env::args().count() > 99 { println!("many"); } else { println!("few"); }
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("nested");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let ours = directory.join("ours");
        let nested = directory.join("nested");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .envs(evidence_environment(TOKEN, &ours))
            .env(EVIDENCE_DIR_ENV, &nested)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"few\n");
        assert_eq!(read_regions(&ours, &transformed.probes).len(), 1);
        assert!(!nested.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_runtime_records_which_gated_code_the_compiler_built() {
        let source = r#"#[cfg(feature = "on")]
fn built() -> u8 {
    if std::env::args().count() > 99 { 1 } else { 2 }
}

#[cfg(feature = "off")]
fn left_out() -> u8 {
    3
}

#[cfg(not(feature = "on"))]
fn not_on() -> u8 {
    4
}

fn main() {
    println!("{}", built());
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let predicates = transformed
            .probes
            .cfgs
            .iter()
            .map(|gate| gate.predicate.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            predicates,
            [
                "feature = \"on\"",
                "feature = \"off\"",
                "not(feature = \"on\")"
            ]
        );
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("cfg-table");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence").join("test-1");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .args(["--edition=2024", "--cfg", "feature=\"on\""])
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"2\n");
        // Read from the run's root, a directory per test below it.
        let settled =
            read_rust_cfg_settlement(&directory.join("evidence"), TOKEN, &transformed.probes)
                .unwrap();
        assert_eq!(settled, [2, 1, 1]);
        // A process that never maps a region answers for nothing.
        let silent = directory.join("silent");
        fs::create_dir(&silent).unwrap();
        assert_eq!(
            read_rust_cfg_settlement(&silent, TOKEN, &transformed.probes).unwrap(),
            [0, 0, 0]
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn generated_runtime_records_owned_points_and_exact_short_circuit_vectors() {
        let source = r#"fn choose(first: bool, second: bool) -> i32 {
    if first && second { 7 } else { 3 }
}

fn main() {
    for _ in 0..100 {
        choose(false, true);
        choose(true, true);
        choose(true, false);
    }
    println!("{} {}", choose(false, true), choose(true, true));
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("record");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"3 7\n");
        let files = read_regions(&evidence, &transformed.probes);
        assert_eq!(files.len(), 1);
        let observations = files.values().next().unwrap();
        // A second test process executes the same hot sites. Every hit
        // belongs to both tests, exactly once within each.
        let second = directory.join("second");
        assert!(
            Command::new(&binary)
                .env("SUPERCOV_RUST_EVIDENCE_DIR", &second)
                .output()
                .unwrap()
                .status
                .success()
        );
        let other = read_regions(&second, &transformed.probes);
        let hit_ids = |entries: &[RustProbeEntry]| {
            entries
                .iter()
                .filter_map(|entry| match &entry.observation {
                    RustProbeObservation::Hit { id } => Some((*id).to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let hits = hit_ids(observations);
        assert!(!hits.is_empty());
        assert_eq!(
            hits.iter().collect::<std::collections::BTreeSet<_>>().len(),
            hits.len()
        );
        assert_eq!(hits, hit_ids(other.values().next().unwrap()));
        let decisions = observations
            .iter()
            .filter_map(|entry| match &entry.observation {
                RustProbeObservation::Decision {
                    values, outcome, ..
                } => Some((values.clone(), *outcome)),
                RustProbeObservation::Hit { .. } | RustProbeObservation::Assertion { .. } => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            decisions,
            [
                (vec![Some(false), None], false),
                (vec![Some(true), Some(true)], true),
                (vec![Some(true), Some(false)], false),
            ]
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn generated_runtime_compiles_into_a_no_std_host_crate() {
        // `#![no_std]` swaps the std prelude for core's, so `format!`, `vec!`
        // and `Vec` are simply not in scope. The injected module named them
        // unqualified and every no_std crate failed to build -- found on
        // bytes-1.12.1, which is `#![no_std]` (src/lib.rs:6). `extern crate std`
        // here mirrors what the injected module does: it links std without
        // restoring the prelude, which is precisely the condition under test.
        let source = r#"#![no_std]

extern crate std;

fn choose(first: bool, second: bool) -> i32 {
    if first && second { 7 } else { 3 }
}

fn main() {
    std::println!("{} {}", choose(false, true), choose(true, true));
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("no-std");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"3 7\n");
        // Probes must still record, not merely compile.
        let files = read_regions(&evidence, &transformed.probes);
        assert_eq!(files.len(), 1);
        assert!(!files.values().next().unwrap().is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn probes_reached_through_a_global_allocator_do_not_recurse() {
        // The shape from bytes-1.12.1 tests/test_bytes_vec_alloc.rs: the
        // allocator's `alloc` calls an inherent method, which calls a FREE
        // FUNCTION. Skipping `impl GlobalAlloc` blocks syntactically does not
        // cover `note`, and nothing syntactic can -- the chain may leave the
        // file or the crate. Only the runtime knows a probe is already running,
        // so the guard has to live there. Without it this binary dies with
        // SIGSEGV instead of printing anything.
        let source = r#"use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEEN: AtomicUsize = AtomicUsize::new(0);

fn note(size: usize) {
    if size > 0 {
        SEEN.fetch_add(1, Ordering::SeqCst);
    }
}

struct Ledger;

impl Ledger {
    fn record(&self, size: usize) {
        note(size);
    }
}

unsafe impl GlobalAlloc for Ledger {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.record(layout.size());
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // dealloc must be instrumented too, or the test never exercises the
        // ladder that actually crashed: freeing the probe's OWN buffer re-enters
        // here, and a guard released before that free recurses without bound.
        self.record(layout.size());
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static LEDGER: Ledger = Ledger;

fn classify(flag: bool) -> usize {
    if flag { 1 } else { 2 }
}

fn main() {
    let held = std::vec![7u8; 32];
    println!("{} {}", classify(!held.is_empty()), held.len());
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        // `note` is a free function, so it IS instrumented -- proving the guard,
        // not a syntactic skip, is what prevents the recursion.
        assert!(
            transformed
                .code
                .contains("fn note(size: usize) {crate::__supercov_runtime_v1::hit_pair("),
            "the free function reached from the allocator should still be probed"
        );
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("allocator-reentry");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "instrumented allocator did not survive: {:?}",
            output.status
        );
        assert_eq!(output.stdout, b"1 32\n");
        let files = read_regions(&evidence, &transformed.probes);
        let observations = files.values().next().unwrap();
        let decisions = observations
            .iter()
            .filter_map(|entry| match &entry.observation {
                RustProbeObservation::Decision {
                    id,
                    values,
                    outcome,
                } => Some((*id, values.clone(), *outcome)),
                RustProbeObservation::Hit { .. } | RustProbeObservation::Assertion { .. } => None,
            })
            .collect::<Vec<_>>();
        // Suppression costs only duplicates: `classify` runs outside any probe,
        // so its decision is still recorded exactly.
        let classify = transformed
            .manifest
            .decisions
            .iter()
            .find(|decision| decision.source == "flag")
            .expect("classify's decision reached the manifest");
        assert!(
            decisions
                .iter()
                .any(|(id, values, outcome)| id == &classify.id
                    && values == &[Some(true)]
                    && *outcome),
            "classify's decision was lost: {decisions:?}"
        );
        // `note` records too -- every ordinary allocation reaches it outside a
        // probe -- which is why suppressing the nested ones loses nothing.
        let note = transformed
            .manifest
            .decisions
            .iter()
            .find(|decision| decision.source == "size > 0")
            .expect("note's decision reached the manifest");
        assert!(decisions.iter().any(|(id, ..)| id == &note.id));
        // No frame built while nested may reach the log: a zero-width vector
        // for a one-condition decision is a malformed record, not a lost one.
        assert!(
            decisions.iter().all(|(_, values, _)| values.len() == 1),
            "a suppressed frame emitted a malformed vector: {decisions:?}"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_hit_in_a_loop_is_written_once_but_decisions_keep_every_vector() {
        // bytes' advance_bytes_mut_remaining_capacity is a triple-nested loop of
        // ~2.8M iterations. One write syscall per probe per iteration left it
        // still running after four minutes. A hit only answers "did this ever
        // run", so the repeats carry nothing -- but a decision's condition
        // vector differs per iteration and every distinct one must survive.
        let source = r#"fn step(value: usize) -> bool {
    let doubled = value * 2;
    doubled > 4
}

fn main() {
    let mut seen = 0;
    for value in 0_usize..64 {
        assert_eq!(seen, value.saturating_sub(3));
        if step(value) { seen += 1; }
        match value % 3 {
            0 => (),
            1 => (),
            _ => (),
        }
    }
    println!("{seen}");
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        assert!(
            transformed.code.contains("::hit_pair("),
            "{}",
            transformed.code
        );
        assert!(
            transformed.code.contains("::single_condition("),
            "{}",
            transformed.code
        );
        let directory = temporary_directory("dedup");
        super::build_collector(
            Command::new("rustc"),
            &directory,
            TOKEN,
            &transformed.probes,
            None,
        )
        .unwrap();
        let mut layout = transformed.probes.clone();
        layout.native_collector = true;
        let runtime = region_runtime(&layout);
        let run = |name: &str, native: bool| {
            let input = directory.join("main.rs");
            let binary = directory.join("program");
            let evidence = directory.join(name);
            fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
            let mut compiler = Command::new("rustc");
            if native {
                compiler
                    .arg(format!("--cfg={COLLECTOR_CFG}"))
                    .args(super::collector_flags(
                        &directory.join(super::COLLECTOR_DIR),
                    ));
            }
            let compile = compiler
                .arg("--edition=2024")
                .arg(&input)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compile.status.success(),
                "{}",
                String::from_utf8_lossy(&compile.stderr)
            );
            let output = Command::new(&binary)
                .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
                .output()
                .unwrap();
            assert_eq!(output.stdout, b"61\n");
            let files = read_regions(&evidence, &transformed.probes);

            assert_eq!(files.len(), 1);
            let entries = files.into_values().next().unwrap();
            assert!(entries.iter().all(|e| e.thread == entries[0].thread));
            entries
        };
        let control = run("control", false);
        let observations = run("native", true);
        assert!(
            observations
                .iter()
                .map(|e| &e.observation)
                .eq(control.iter().map(|e| &e.observation))
        );
        // The assertion ran on every iteration. Its first success
        // precedes the first decision, even after 63 more returns.
        let mut assertions = observations.iter().enumerate().filter(|(_, entry)| {
            matches!(entry.observation, RustProbeObservation::Assertion { .. })
        });
        let (asserted, assertion) = assertions.next().unwrap();
        // The loop is also a statement containing the assertion.
        // Its own success is recorded only once it has finished.
        let (finished, completion) = assertions.next().unwrap();
        assert!(assertions.next().is_none());
        assert_ne!(assertion.observation, completion.observation);
        let (decided, first) = observations
            .iter()
            .enumerate()
            .find(|(_, entry)| matches!(entry.observation, RustProbeObservation::Decision { .. }))
            .unwrap();
        assert!(asserted < decided && decided < finished);
        assert_eq!(assertion.thread, first.thread);
        assert_eq!(completion.thread, first.thread);

        // `doubled > 4` runs 64 times; its hit is recorded once.
        let mut hits = BTreeMap::<&str, usize>::new();
        for entry in &observations {
            if let RustProbeObservation::Hit { id } = &entry.observation {
                *hits.entry(id).or_default() += 1;
            }
        }
        let step = transformed
            .manifest
            .points
            .iter()
            .find(|point| point.label.as_deref() == Some("step"))
            .unwrap();
        let body = transformed
            .manifest
            .points
            .iter()
            .find(|point| point.line == 2)
            .unwrap();
        let ordered = observations
            .iter()
            .filter_map(|entry| match &entry.observation {
                RustProbeObservation::Hit { id } if id == &step.id || id == &body.id => Some(id),
                _ => None,
            })
            .collect::<Vec<_>>();
        // The statement probe moves before its line, to the same offset
        // as the function probe. The instrumenter inserts statements
        // first there, so their original order must survive pairing.
        assert_eq!(ordered, [&body.id, &step.id]);
        assert!(!hits.is_empty(), "no hits recorded at all");
        assert!(
            hits.values().all(|count| *count == 1),
            "a repeated hit was written more than once: {hits:?}"
        );

        // A different arm can still run after the first one repeats.
        // Only the two arms before the final choice can be missed.
        let arms = observations
            .iter()
            .filter_map(|entry| match &entry.observation {
                RustProbeObservation::Hit { id }
                    if id.ends_with(":selected") || id.ends_with(":missed") =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(arms.len(), 5, "{arms:?}");
        assert!(arms[0].ends_with(":selected"));
        assert_eq!(arms[1], arms[0].replace(":selected", ":missed"));
        assert!(arms[2].ends_with(":selected"));
        assert_eq!(arms[3], arms[2].replace(":selected", ":missed"));
        assert!(arms[4].ends_with(":selected"));

        // MC/DC needs the SET of condition vectors, not how often each recurred,
        // so a repeat of an already-seen vector carries nothing -- but every
        // DISTINCT vector must still arrive. `doubled > 4` is evaluated 64 times
        // and takes exactly two distinct shapes, so exactly two records survive.
        let decisions = observations
            .iter()
            .filter_map(|entry| match &entry.observation {
                RustProbeObservation::Decision {
                    values, outcome, ..
                } => Some((values.clone(), *outcome)),
                RustProbeObservation::Hit { .. } | RustProbeObservation::Assertion { .. } => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            decisions,
            // In first-occurrence order: `step(0)` is false before any value
            // exceeds the threshold.
            [(vec![Some(false)], false), (vec![Some(true)], true)],
            "both distinct vectors must survive, and neither may repeat"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    /// Probes that share a call record what each records alone: the branch
    /// not taken yet, and what only an outcome leads to, included.
    #[test]
    fn probes_that_share_a_call_each_leave_their_own_record() {
        let source = r#"fn step(count: usize, limit: usize) -> usize {
    if count == 9 {
        return 0;
    }
    if count < limit {
        assert!(limit > 0);
        unsafe { std::hint::black_box(count) };
    } else {
        std::hint::black_box(limit);
    }
    if let Some(left) = count.checked_sub(3) {
        return left;
    }
    count
}

fn main() {
    let most = std::env::args().count() * 5;
    println!("{}", (0..most).map(|count| step(count, 5)).sum::<usize>());
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        for call in ["::branch(", "::assertion_hit(", "::hit_pair("] {
            assert!(transformed.code.contains(call), "{}", transformed.code);
        }
        let directory = temporary_directory("shared-calls");
        super::build_collector(
            Command::new("rustc"),
            &directory,
            TOKEN,
            &transformed.probes,
            None,
        )
        .unwrap();
        let mut layout = transformed.probes.clone();
        layout.native_collector = true;
        let binary = directory.join("program");
        let input = directory.join("main.rs");
        fs::write(
            &input,
            format!("{}\n{}", transformed.code, region_runtime(&layout)),
        )
        .unwrap();
        for native in [true, false] {
            let mut compiler = Command::new("rustc");
            if native {
                compiler
                    .arg(format!("--cfg={COLLECTOR_CFG}"))
                    .args(super::collector_flags(
                        &directory.join(super::COLLECTOR_DIR),
                    ));
            }
            let compiled = compiler
                .arg("--edition=2024")
                .arg(&input)
                .arg("-o")
                .arg(&binary)
                .output()
                .unwrap();
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            let run = |arguments: &[&str]| {
                let evidence = directory.join(format!("{native}-{}", arguments.len()));
                let status = Command::new(&binary)
                    .args(arguments)
                    .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
                    .output()
                    .unwrap()
                    .status;
                assert!(status.success());
                let entries = read_regions(&evidence, &transformed.probes)
                    .into_values()
                    .next()
                    .unwrap();
                let lines = transformed
                    .manifest
                    .points
                    .iter()
                    .filter(|point| {
                        entries.iter().any(|entry| {
                            matches!(&entry.observation,
                                RustProbeObservation::Hit { id } if *id == point.id)
                        })
                    })
                    .map(|point| point.line)
                    .collect::<std::collections::BTreeSet<_>>();
                let outcomes = entries
                    .iter()
                    .filter(|entry| {
                        matches!(entry.observation, RustProbeObservation::Decision { .. })
                    })
                    .count();
                let asserted = entries
                    .iter()
                    .filter(|entry| {
                        matches!(entry.observation, RustProbeObservation::Assertion { .. })
                    })
                    .count();
                (lines, outcomes, asserted)
            };
            // Counts to 4: never 9, always under the limit.
            let few = std::collections::BTreeSet::from([1, 2, 5, 6, 7, 11, 12, 14, 17, 18, 19]);
            assert_eq!(run(&[]), (few.clone(), 5, 2), "native {native}");
            // Counts to 9, so every line and every outcome.
            let all = few.into_iter().chain([3, 9]).collect();
            assert_eq!(run(&["more"]), (all, 7, 2), "native {native}");
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn generated_runtime_survives_a_host_without_the_prelude() {
        // tracing's macro tests carry `#![no_implicit_prelude]` on purpose,
        // to prove their macros do not depend on it. The runtime imports
        // every name it uses for `no_std` hosts, but three `TryProbe` impls
        // reached for `matches!`, which is a prelude macro.
        let source = r#"#![no_implicit_prelude]

fn parse(text: &str) -> ::std::option::Option<i32> {
    let value: i32 = text.parse().ok()?;
    ::std::option::Option::Some(value * 2)
}

fn main() {
    ::std::println!("{:?} {:?}", parse("4"), parse("x"));
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        // The `?` takes a probe, which is what pulls in the TryProbe impls.
        assert!(transformed.code.contains("TryProbe"));
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("no-implicit-prelude");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg("--cap-lints=allow")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary).output().unwrap();
        assert_eq!(output.stdout, b"Some(8) None\n");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn generated_runtime_survives_a_deny_warnings_host() {
        // serde builds with `#![deny(warnings)]`; the injected module's
        // fully-qualified imports (required for no_std hosts) read as unused
        // imports and became hard errors. Injected code must be immune to the
        // host's lint policy.
        let source = r#"#![deny(warnings)]

fn choose(first: bool, second: bool) -> i32 {
    if first && second { 7 } else { 3 }
}

fn main() {
    println!("{} {}", choose(false, true), choose(true, true));
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let runtime = region_runtime(&transformed.probes);
        let directory = temporary_directory("deny-warnings");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        fs::write(&input, format!("{}\n{runtime}", transformed.code)).unwrap();
        // --cap-lints=allow mirrors what the runner passes for the instrumented
        // workspace: the host policy must not reject generated code, including
        // the `if ({{ frame ... }})` decision wrapping that trips unused_parens.
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg("--cap-lints=allow")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary).output().unwrap();
        assert_eq!(output.stdout, b"3 7\n");
        fs::remove_dir_all(directory).unwrap();
    }

    fn layout(hits: &[&str], decisions: &[&str]) -> RustProbeLayout {
        RustProbeLayout {
            token: TOKEN.into(),
            depinfo_marker: None,
            native_collector: false,
            hits: hits.iter().map(|id| (*id).to_owned()).collect(),
            assertions: Vec::new(),
            decisions: decisions.iter().map(|id| (*id).to_owned()).collect(),
            cfgs: Vec::new(),
            crates: Default::default(),
            workers: Default::default(),
            stamps: Vec::new(),
        }
    }

    /// The numbering outlives an edit, so a program built before one writes
    /// yesterday's numbers under today's token: what it recorded is another
    /// line's, and none of it is read.
    #[test]
    fn a_region_a_crate_built_before_an_edit_wrote_into_says_nothing() {
        let source = "fn main() {\n    #[cfg(debug_assertions)]\n    println!(\"ran\");\n}\n";
        let mut probes =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        probes.probes.stamps = vec![41, 0];
        let directory = temporary_directory("stamps");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        let runtime = region_runtime(&probes.probes);
        fs::write(&input, format!("{}\n{runtime}", probes.code)).unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        let read = |stamps: Vec<u64>| {
            let probes = RustProbeLayout {
                stamps,
                ..probes.probes.clone()
            };
            let regions = read_rust_region_directory(&evidence, TOKEN, &probes).unwrap();
            let [(_, entries)] = regions.as_slice() else {
                panic!("one process, one region: {regions:?}");
            };
            let gates = read_rust_cfg_settlement(&evidence, TOKEN, &probes).unwrap();
            (entries.len(), gates)
        };
        let gates = probes.probes.cfgs.len();
        let (entries, settled) = read(vec![41, 7]);
        assert!(entries > 0);
        assert_eq!(settled, vec![2; gates]);
        assert_eq!(read(vec![43, 7]), (0, vec![0; gates]));
        // A numbering with other places is another layout.
        let other = RustProbeLayout {
            stamps: vec![41],
            ..probes.probes.clone()
        };
        assert_eq!(
            read_rust_region_directory(&evidence, TOKEN, &other),
            Err(RustProbeReadError::InvalidHeader)
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_region_of_another_layout_or_instrumentation_is_refused() {
        let probes = layout(&["rs:point:a"], &[]);
        assert_eq!(
            parse_rust_region(b"not a region", None, TOKEN, &probes),
            Err(RustProbeReadError::InvalidHeader)
        );
        // A valid header, written for two probes, read with a layout of one.
        let mut bytes = vec![0u8; 4096];
        bytes[..8].copy_from_slice(b"SCVRGN01");
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&128u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&2u32.to_le_bytes());
        bytes[56..56 + TOKEN.len()].copy_from_slice(TOKEN.as_bytes());
        assert_eq!(
            parse_rust_region(&bytes, None, TOKEN, &probes),
            Err(RustProbeReadError::InvalidHeader)
        );
        // The right layout, but another instrumentation's token.
        bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            parse_rust_region(&bytes, None, "ba9876543210", &probes),
            Err(RustProbeReadError::InvalidHeader)
        );
        assert_eq!(
            parse_rust_region(&bytes, None, TOKEN, &probes),
            Ok(Vec::new())
        );
    }

    #[test]
    fn the_directory_reader_takes_only_this_instrumentations_regular_files() {
        let directory = temporary_directory("regions");
        let probes = layout(&["rs:point:a"], &[]);
        fs::write(
            directory.join("ba9876543210-7.region"),
            b"another instrumentation",
        )
        .unwrap();
        fs::write(directory.join("notes.txt"), b"unrelated").unwrap();
        assert_eq!(
            read_rust_region_directory(&directory, TOKEN, &probes),
            Ok(Vec::new())
        );
        fs::create_dir(directory.join(format!("{TOKEN}-9.region"))).unwrap();
        assert!(matches!(
            read_rust_region_directory(&directory, TOKEN, &probes),
            Err(RustProbeReadError::UnsafeEntry(_))
        ));
        assert!(
            read_rust_region_directory(&directory.join("absent"), TOKEN, &probes)
                .unwrap()
                .is_empty()
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn only_a_process_with_overflow_reads_an_extra_file() {
        let directory = temporary_directory("overflow-files");
        let probes = layout(&[], &["rs:decision:d"]);
        for number in [1, 2] {
            fs::write(
                directory.join(format!("{TOKEN}-{number}.region")),
                empty_region(&probes),
            )
            .unwrap();
        }
        fs::write(
            directory.join(format!("{TOKEN}-2.overflow")),
            b"D\t1\t1\t0\t201\t1\n",
        )
        .unwrap();
        fs::write(directory.join(format!("{TOKEN}-3.overflow")), b"other\n").unwrap();
        fs::write(directory.join(format!("{TOKEN}-1.note")), b"other\n").unwrap();
        let results = read_rust_region_directory(&directory, TOKEN, &probes).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].1.is_empty());
        assert_eq!(results[1].1.len(), 1);
        let failed = crate::fault::during("fs.read#rust-runtime.read-overflow", || {
            read_rust_region_directory(&directory, TOKEN, &probes)
        });
        assert!(matches!(failed, Err(RustProbeReadError::Io(_))));
        fs::remove_dir_all(directory).unwrap();
    }

    /// A region header for `probes`, its body at the end of the header.
    fn empty_region(probes: &RustProbeLayout) -> Vec<u8> {
        let mut bytes = vec![0u8; 4096];
        bytes[..8].copy_from_slice(b"SCVRGN01");
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&128u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&(probes.hits.len() as u32).to_le_bytes());
        bytes[24..28].copy_from_slice(&(probes.decisions.len() as u32).to_le_bytes());
        bytes[32..36].copy_from_slice(&128u32.to_le_bytes());
        bytes[56..56 + TOKEN.len()].copy_from_slice(TOKEN.as_bytes());
        bytes[72..76].copy_from_slice(&(probes.cfgs.len() as u32).to_le_bytes());
        bytes
    }

    /// What a process leaves that was killed as it began: a file of no
    /// length, one of zeros, and a header after each of the runtime's writes
    /// to it (`initialise`) but the last, which is the magic number.
    fn unfinished_regions(finished: &[u8]) -> Vec<Vec<u8>> {
        let mut region = vec![0; finished.len()];
        let mut left = vec![Vec::new(), region.clone()];
        let fields = [8, 12, 16, 20, 24, 28, 32, 36, 72, 76].map(|at| at..at + 4);
        let token = (56..56 + TOKEN.len()).map(|at| at..at + 1);
        for write in fields.into_iter().chain(token) {
            region[write.clone()].copy_from_slice(&finished[write]);
            left.push(region.clone());
        }
        left
    }

    /// Tests start programs and kill them, so a process can end between
    /// making its region and finishing its header. It recorded nothing yet,
    /// and what the others of its test recorded is read.
    #[test]
    fn a_process_killed_before_its_header_was_written_recorded_nothing() {
        let mut probes = layout(&["rs:point:a"], &[]);
        probes.cfgs.push(crate::rust_instrumenter::RustCfgGate {
            file: "src/lib.rs".into(),
            predicate: "feature = \"x\"".into(),
            line: 1,
            end_line: 2,
            obligations: vec!["rs:point:a".into()],
        });
        let mut finished = empty_region(&probes);
        finished[28..32].copy_from_slice(&8u32.to_le_bytes());
        finished[32..36].copy_from_slice(&256u32.to_le_bytes());
        finished[36..40].copy_from_slice(&4096u32.to_le_bytes());
        // Its first probe ran, and its gate was built.
        finished[128] = 1;
        finished[256..264].copy_from_slice(&(1u64 << 32 | 7).to_le_bytes());
        finished[264] = 2;
        for (at, left) in unfinished_regions(&finished).into_iter().enumerate() {
            let directory = temporary_directory("killed");
            fs::write(directory.join(format!("{TOKEN}-1.region")), &left).unwrap();
            fs::write(directory.join(format!("{TOKEN}-2.region")), &finished).unwrap();
            let read = read_rust_region_directory(&directory, TOKEN, &probes);
            let read = read.unwrap_or_else(|error| panic!("write {at}: {error}"));
            let records = read.iter().map(|(_, records)| records.len());
            assert_eq!(records.collect::<Vec<_>>(), [0, 1], "write {at}");
            assert_eq!(
                read_rust_cfg_settlement(&directory, TOKEN, &probes),
                Ok(vec![2]),
                "write {at}"
            );
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// Only what the runtime can leave is taken for a process that recorded
    /// nothing: without the magic number too, wrong contents are refused.
    #[test]
    fn an_unfinished_header_with_something_wrong_in_it_is_refused() {
        let probes = layout(&["rs:point:a"], &[]);
        let mut unfinished = empty_region(&probes);
        unfinished[..8].fill(0);
        let read = |bytes: &[u8]| parse_rust_region(bytes, None, TOKEN, &probes);
        assert_eq!(read(&unfinished), Ok(Vec::new()));
        // A field, the token, and a mark that a probe wrote.
        for at in [8, 12, 16, 20, 24, 56, 72, 76, 128, 4095] {
            let mut wrong = unfinished.clone();
            wrong[at] ^= 0x40;
            assert_eq!(read(&wrong), Err(RustProbeReadError::InvalidHeader), "{at}");
        }
        // A finished header has all of its fields.
        let mut finished = empty_region(&probes);
        finished[16..20].fill(0);
        assert_eq!(read(&finished), Err(RustProbeReadError::InvalidHeader));
        // A file of zeros too short for a header is none of the runtime's.
        assert_eq!(read(&[0; 127]), Err(RustProbeReadError::InvalidHeader));
    }

    #[test]
    fn sparse_region_skips_whole_pages_between_recorded_slots() {
        let probes = layout(&["p"; 1600], &["first", "last"]);
        let mut bytes = empty_region(&probes);
        bytes.resize(4096 * 5, 0);
        bytes[28..32].copy_from_slice(&8u32.to_le_bytes());
        bytes[32..36].copy_from_slice(&4096u32.to_le_bytes());
        bytes[128] = 0b1001;
        for ordinal in [0, 511, 512, 1535, 1536, 1599] {
            let at = 4096 + ordinal * 8;
            bytes[at..at + 8].copy_from_slice(&(ordinal as u64 + 1).to_le_bytes());
        }
        let at = 4096 + 1600 * 8 + 15 * 32;
        bytes[at] = 2;
        bytes[at + 1] = 2;
        bytes[at + 8] = 42;
        let entries = parse_rust_region(&bytes, None, TOKEN, &probes).unwrap();
        assert_eq!(
            entries.iter().map(|entry| entry.thread).collect::<Vec<_>>(),
            [1, 512, 1537, 1600, 42]
        );
        assert!(matches!(
            &entries[4].observation,
            RustProbeObservation::Decision { id: "last", .. }
        ));
    }

    #[test]
    fn an_unwritten_overflow_outcome_is_not_a_false_result() {
        let probes = layout(&[], &["rs:decision:d"]);
        let region = empty_region(&probes);
        let read = |tail: &[u8]| {
            let bytes = [b"D\t1\t1\t0\t102\t1\n".as_slice(), tail].concat();
            parse_rust_region(&region, Some(&bytes), TOKEN, &probes)
        };
        let row = b"D\t2\t1\t0\t201\t0\n";
        // An interrupted process can leave any prefix of its final record.
        for len in 0..row.len() - 1 {
            assert_eq!(read(&row[..len]).unwrap().len(), 1, "{len}");
        }
        let complete = read(row).unwrap();
        assert_eq!(read(b"\n").unwrap().len(), 1);
        assert_eq!(read(&row[..row.len() - 1]).unwrap(), complete);
        assert_eq!(complete.len(), 2);
        assert!(matches!(
            complete[1].observation,
            RustProbeObservation::Decision { outcome: false, .. }
        ));
        for bad in [
            b"D\t2\t1\t0\t102\t\n".as_slice(),
            b"D\t2\t1\t0\t102\t2\n",
            b"D\t2\t1\t0\t102\n",
            b"D\t2\t1\t0\t102\t1\textra",
            b"D\t2\t1\t0\t00000000000000000000000000000000000000000000000000000000000000000\t1\n",
        ] {
            assert_eq!(read(bad), Err(RustProbeReadError::InvalidRecord(2)));
        }
    }

    #[test]
    fn a_region_vector_needs_a_valid_outcome_width_and_conditions() {
        let probes = layout(&[], &["rs:decision:d"]);
        let mut region = empty_region(&probes);
        region[28..32].copy_from_slice(&1u32.to_le_bytes());
        region[32..36].copy_from_slice(&256u32.to_le_bytes());
        region[128] = 1;
        region[256..259].copy_from_slice(&[2, 1, 64]);
        region[264..272].copy_from_slice(&(1u64 << 32 | 7).to_le_bytes());
        region[272] = 1;
        let read = |bytes: &[u8]| parse_rust_region(bytes, None, TOKEN, &probes);
        assert_eq!(read(&region).unwrap().len(), 1);
        for (at, value) in [(258, 65), (257, 3), (272, 3)] {
            let mut damaged = region.clone();
            damaged[at] = value;
            assert_eq!(read(&damaged), Err(RustProbeReadError::InvalidRecord(1)));
        }
    }

    #[test]
    fn an_overflow_record_of_another_kind_is_refused() {
        let probes = layout(&["rs:point:a"], &[]);
        assert_eq!(
            parse_rust_region(
                &empty_region(&probes),
                Some(b"X\t1\t1\t0\t1\t1\n"),
                TOKEN,
                &probes
            ),
            Err(RustProbeReadError::InvalidRecord(1))
        );
        // Each field of a decision record that cannot be read is named by
        // its line, and a record cut off mid-write is passed over.
        let probes = layout(&[], &["rs:decision:d"]);
        let region = empty_region(&probes);
        for record in [
            &b"D\t1\t1\t0\t\xff\t1\n"[..],
            b"D\t1\t1\tx\t12\t1\n",
            b"D\t1\t1\t9\t12\t1\n",
            b"D\t1\t1\t0\t13\t1\n",
            b"D\tx\t1\t0\t12\t1\n",
            b"D\t1\tx\t0\t12\t1\n",
        ] {
            assert_eq!(
                parse_rust_region(&region, Some(record), TOKEN, &probes),
                Err(RustProbeReadError::InvalidRecord(1)),
                "{}",
                String::from_utf8_lossy(record)
            );
        }
        let read = parse_rust_region(
            &region,
            Some(b"D\t1\t1\t0\t102\t1\nD\t2\t1"),
            TOKEN,
            &probes,
        )
        .unwrap();
        assert_eq!(read.len(), 1);
    }

    /// A run's regions are found at any depth; anything else under the root,
    /// a link among it, is passed over; and a root that is a file is an
    /// error, as an absent one is not.
    #[cfg(unix)]
    #[test]
    fn the_cfg_settlement_reads_every_region_of_the_run_below_its_root() {
        let mut probes = layout(&[], &[]);
        let root = temporary_directory("cfgs");
        // No gate: nothing to read, wherever the root is.
        assert_eq!(
            read_rust_cfg_settlement(&root.join("absent"), TOKEN, &probes),
            Ok(Vec::new())
        );
        probes.cfgs.push(crate::rust_instrumenter::RustCfgGate {
            file: "src/lib.rs".into(),
            predicate: "feature = \"x\"".into(),
            line: 1,
            end_line: 2,
            obligations: vec!["rs:point:a".into()],
        });
        assert_eq!(
            read_rust_cfg_settlement(&root.join("absent"), TOKEN, &probes),
            Ok(vec![0])
        );
        let mut region = empty_region(&probes);
        region[128] = 2;
        fs::create_dir(root.join("test-1")).unwrap();
        fs::write(root.join(format!("test-1/{TOKEN}-1.region")), &region).unwrap();
        region[128] = 1;
        fs::write(root.join(format!("{TOKEN}-2.overflow")), &region).unwrap();
        std::os::unix::fs::symlink(
            root.join(format!("test-1/{TOKEN}-1.region")),
            root.join(format!("{TOKEN}-3.region")),
        )
        .unwrap();
        assert_eq!(read_rust_cfg_settlement(&root, TOKEN, &probes), Ok(vec![2]));
        let file = root.join(format!("{TOKEN}-2.overflow"));
        assert!(matches!(
            read_rust_cfg_settlement(&file, TOKEN, &probes),
            Err(RustProbeReadError::Io(_))
        ));
        // An entry, its type, a directory below or a region that cannot be
        // read stops the settlement.
        for fault in [
            "fs.read_dir entry#rust-runtime.settle-under.read-dir",
            "fs.read_dir entry#rust-runtime.settle-under.read-dir@2",
            "fs.file_type#rust-runtime.settle-under.file-type",
            "fs.read#rust-runtime.settle-under.read-file",
        ] {
            let read =
                crate::fault::during(fault, || read_rust_cfg_settlement(&root, TOKEN, &probes));
            assert!(
                matches!(read, Err(RustProbeReadError::Io(_))),
                "{fault}: {read:?}"
            );
        }
        // A region that is none.
        fs::write(root.join(format!("{TOKEN}-9.region")), b"not a region").unwrap();
        assert_eq!(
            read_rust_cfg_settlement(&root, TOKEN, &probes),
            Err(RustProbeReadError::InvalidHeader)
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// A region is read where it is marked, and says what the whole file
    /// says: hits on pages apart from one another, a combination that runs
    /// into the next page, the gates at the end. A page whose mark lies past
    /// the head is read, marked or not.
    #[test]
    fn a_region_read_in_parts_says_what_the_whole_file_says() {
        let ids = (0..3000)
            .map(|n| format!("rs:point:{n}"))
            .collect::<Vec<_>>();
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>();
        let mut probes = layout(&ids, &["rs:decision:a", "rs:decision:b"]);
        probes.cfgs.push(crate::rust_instrumenter::RustCfgGate {
            file: "src/lib.rs".into(),
            predicate: "unix".into(),
            line: 1,
            end_line: 1,
            obligations: Vec::new(),
        });
        let directory = temporary_directory("parts");
        let path = directory.join(format!("{TOKEN}-1.region"));
        for body_at in [4096_usize, 8192 + 24] {
            let mut region = empty_region(&probes);
            region[28..32].copy_from_slice(&8_u32.to_le_bytes());
            region[32..36].copy_from_slice(&(body_at as u32).to_le_bytes());
            let decisions_at = body_at + 3000 * 8;
            let cfgs_at = decisions_at + 2 * 8 * 32;
            region.truncate(128);
            region.resize(cfgs_at + 8 + probes.stamps.len() * 8, 0);
            let mut mark = |at: usize, bytes: &[u8]| {
                region[at..at + bytes.len()].copy_from_slice(bytes);
                let page = (at - body_at) / 4096;
                region[128 + page / 8] |= 1 << (page % 8);
            };
            for (sequence, ordinal) in [(1_u64, 2_usize), (2, 511), (3, 2999)] {
                mark(body_at + ordinal * 8, &((sequence << 32) | 7).to_le_bytes());
            }
            // The sixteenth byte of an entry on starts the values.
            let mut entry = [0_u8; 32];
            entry[..3].copy_from_slice(&[2, 2, 1]);
            entry[8..16].copy_from_slice(&((4_u64 << 32) | 7).to_le_bytes());
            entry[16] = 2;
            mark(decisions_at + 9 * 32, &entry);
            region[cfgs_at] = 2;
            // Written, and never marked: neither way of reading sees it.
            region[body_at + 1200 * 8] = 1;
            fs::write(&path, &region).unwrap();
            let whole = parse_rust_region(&region, None, TOKEN, &probes).unwrap();
            assert_eq!(whole.len(), 4, "{body_at}");
            let read = read_rust_region_directory(&directory, TOKEN, &probes).unwrap();
            assert_eq!(read, [(format!("{TOKEN}-1.region"), whole)], "{body_at}");
            assert_eq!(
                read_rust_cfg_settlement(&directory, TOKEN, &probes),
                Ok(vec![2])
            );
            // Only what is marked is asked for.
            let asked = super::marked_parts(&region[..4096], region.len(), TOKEN, &probes);
            assert!(
                !asked
                    .iter()
                    .any(|part| part.contains(&(body_at + 1200 * 8))),
                "{asked:?}"
            );
        }
        // Marks past what was read of the file: their pages are read.
        let region = fs::read(&path).unwrap();
        let blind = super::marked_parts(&region[..128], region.len(), TOKEN, &probes);
        assert!(
            blind
                .iter()
                .any(|part| part.contains(&(8192 + 24 + 1200 * 8))),
            "{blind:?}"
        );
        fs::remove_dir_all(directory).unwrap();
    }

    /// A region cut short after its header, its page still marked touched,
    /// holds none of the slots past its end.
    #[test]
    fn a_region_cut_short_reads_no_slot_past_its_end() {
        let probes = layout(&["rs:point:a"], &[]);
        let mut region = empty_region(&probes);
        region[128] |= 1;
        let body_at = u32::from_le_bytes(region[32..36].try_into().unwrap()) as usize;
        region.truncate(body_at + 4);
        assert_eq!(
            parse_rust_region(&region, None, TOKEN, &probes),
            Ok(Vec::new())
        );
    }

    /// A decision slot marked as written but holding no first sighting --
    /// torn as it was written -- reads as nothing.
    #[test]
    fn a_decision_slot_with_no_first_sighting_reads_as_nothing() {
        let probes = layout(&[], &["rs:decision:d"]);
        let mut region = empty_region(&probes);
        // One slot a decision, its body past the page map.
        region[28..32].copy_from_slice(&1u32.to_le_bytes());
        region[32..36].copy_from_slice(&256u32.to_le_bytes());
        region[128] |= 1;
        region[256] = 2;
        assert_eq!(
            parse_rust_region(&region, None, TOKEN, &probes),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_region_directory_that_cannot_be_read_is_an_error() {
        let probes = layout(&["rs:point:a"], &[]);
        let directory = temporary_directory("unreadable");
        fs::write(directory.join("file"), b"").unwrap();
        assert!(matches!(
            read_rust_region_directory(&directory.join("file"), TOKEN, &probes),
            Err(RustProbeReadError::Io(_))
        ));
        // An overflow that is no file.
        fs::write(
            directory.join(format!("{TOKEN}-1.region")),
            empty_region(&probes),
        )
        .unwrap();
        fs::create_dir(directory.join(format!("{TOKEN}-1.overflow"))).unwrap();
        assert!(matches!(
            read_rust_region_directory(&directory, TOKEN, &probes),
            Err(RustProbeReadError::UnsafeEntry(_))
        ));
        // An entry that cannot be read, and a region that is none.
        assert!(matches!(
            crate::fault::during(
                "fs.read_dir entry#rust-runtime.read-rust-region-directory",
                || { read_rust_region_directory(&directory, TOKEN, &probes) }
            ),
            Err(RustProbeReadError::Io(_))
        ));
        fs::remove_dir(directory.join(format!("{TOKEN}-1.overflow"))).unwrap();
        fs::write(directory.join(format!("{TOKEN}-1.region")), b"not a region").unwrap();
        assert_eq!(
            read_rust_region_directory(&directory, TOKEN, &probes),
            Err(RustProbeReadError::InvalidHeader)
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn combinations_beyond_a_decisions_entries_overflow_and_are_all_read_back() {
        // `(a || b) && (c || d) && e` reaches eleven distinct (vector,
        // outcome) combinations, against eight entries in the region.
        let source = r#"fn all(a: bool, b: bool, c: bool, d: bool, e: bool) -> bool {
    if (a || b) && (c || d) && e { true } else { false }
}

fn main() {
    let mut taken = 0;
    for bits in 0..32u8 {
        for _ in 0..3 {
            if all(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0, bits & 16 != 0) {
                taken += 1;
            }
        }
    }
    println!("{taken}");
}
"#;
        let transformed =
            instrument_rust_source("src/main.rs", source, "crate::__supercov_runtime_v1").unwrap();
        let directory = temporary_directory("overflow");
        let input = directory.join("main.rs");
        let binary = directory.join("program");
        let evidence = directory.join("evidence");
        fs::write(
            &input,
            format!(
                "{}\n{}",
                transformed.code,
                region_runtime(&transformed.probes)
            ),
        )
        .unwrap();
        let compile = Command::new("rustc")
            .arg("--edition=2024")
            .arg(&input)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = Command::new(&binary)
            .env("SUPERCOV_RUST_EVIDENCE_DIR", &evidence)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"27\n");
        let mut vectors = read_regions(&evidence, &transformed.probes)
            .into_values()
            .flatten()
            .filter_map(|entry| match entry.observation {
                // The five-condition decision; `main`'s `if` is one of its own.
                RustProbeObservation::Decision {
                    values, outcome, ..
                } if values.len() == 5 => Some((values, outcome)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let total = vectors.len();
        vectors.sort();
        vectors.dedup();
        // Every combination, the three the region had no room for included,
        // read back once.
        assert_eq!(total, vectors.len(), "a combination was recorded twice");
        assert_eq!(vectors.len(), 11, "{vectors:?}");
        // A record cut off by the process dying mid-write is not an error.
        let overflow = fs::read_dir(&evidence)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().ends_with(".overflow"));
        let overflow = overflow.expect("the combinations past eight overflowed");
        {
            let mut bytes = fs::read(overflow.path()).unwrap();
            bytes.extend_from_slice(b"D\t99\t1");
            fs::write(overflow.path(), bytes).unwrap();
            assert!(read_rust_region_directory(&evidence, TOKEN, &transformed.probes).is_ok());
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_runtime_names_and_the_region_header_are_checked_field_by_field() {
        let source = "fn f(a: bool, b: bool) -> bool {\n    a && b\n}\n";
        let probes = instrument_rust_source("src/lib.rs", source, "crate::__supercov_runtime_v1")
            .unwrap()
            .probes;
        // A header as the runtime writes it, then each field wrong in turn.
        let mut header = vec![0u8; 128];
        header[..8].copy_from_slice(REGION_MAGIC);
        let put = |bytes: &mut Vec<u8>, at: usize, value: usize| {
            bytes[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        };
        put(&mut header, 8, REGION_VERSION as usize);
        put(&mut header, 12, 128);
        put(&mut header, 16, probes.hits.len());
        put(&mut header, 20, probes.assertions.len());
        put(&mut header, 24, probes.decisions.len());
        put(&mut header, 72, probes.cfgs.len());
        header[56..56 + TOKEN.len()].copy_from_slice(TOKEN.as_bytes());
        assert!(matches!(
            region_header(&header, TOKEN, &probes),
            Ok(Some(_))
        ));
        let broken = |at: usize, value: usize| {
            let mut bytes = header.clone();
            put(&mut bytes, at, value);
            bytes
        };
        let mut wrong_magic = header.clone();
        wrong_magic[0] ^= 1;
        let mut wrong_token = header.clone();
        wrong_token[56] = b'z';
        // A header that names billions of entries per decision is read as
        // the slots the file has, at once.
        let mut huge = header.clone();
        put(&mut huge, 28, u32::MAX as usize);
        put(&mut huge, 32, 128);
        let started = std::time::Instant::now();
        assert!(
            parse_rust_region(&huge, None, TOKEN, &probes)
                .unwrap()
                .is_empty()
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        for bytes in [
            wrong_magic,
            broken(8, 999),
            broken(12, 64),
            broken(16, probes.hits.len() + 1),
            broken(20, probes.assertions.len() + 1),
            broken(24, probes.decisions.len() + 1),
            broken(72, probes.cfgs.len() + 1),
            wrong_token,
            header[..40].to_vec(),
        ] {
            assert!(matches!(
                region_header(&bytes, TOKEN, &probes),
                Err(RustProbeReadError::InvalidHeader)
            ));
        }
        // A header cut short anywhere is no header.
        for cut in 1..header.len().min(76) {
            assert!(
                matches!(
                    region_header(&header[..cut], TOKEN, &probes),
                    Err(RustProbeReadError::InvalidHeader)
                ),
                "cut at {cut}"
            );
        }
    }
}
