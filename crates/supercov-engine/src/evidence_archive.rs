//! Language-neutral, streaming implementation of the frozen evidence archive.
//!
//! The framing contract is the authority. In particular, the reader does not
//! preserve historical permissiveness from the JavaScript implementation:
//! paths must be canonical and sorted, headers must use the exact canonical
//! JSON encoding, and a gzip member may not hide trailing data.

use crate::{
    fault_fs::{self as fs, OpenOptions},
    result_ids,
};
use std::{
    collections::BTreeSet,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use flate2::{Compress, Compression, FlushCompress, Status, bufread::GzDecoder};
use serde::{Deserialize, Serialize};
use supercov_contracts::{EVIDENCE_ARCHIVE_MAGIC, EVIDENCE_ARCHIVE_SCHEMA_VERSION};

/// A byte-aligned piece of raw DEFLATE, ready to splice into a gzip
/// stream. Keep the uncompressed length and CRC so the writer need not
/// inflate unchanged payloads to frame them or finish the gzip trailer.
pub(crate) struct PackedEntry {
    deflated: Vec<u8>,
    len: usize,
    crc: crc32fast::Hasher,
}

impl PackedEntry {
    pub(crate) fn new(bytes: &[u8]) -> Self {
        let mut crc = crc32fast::Hasher::new();
        crc.update(bytes);
        let mut deflated = deflate_piece(bytes, false);
        deflated.shrink_to_fit();
        Self {
            deflated,
            len: bytes.len(),
            crc,
        }
    }

    pub(crate) fn unpack(&self) -> Vec<u8> {
        // A sync-flush left the stream open. Supply an empty final block
        // when reading this piece in isolation.
        let mut bytes = Vec::with_capacity(self.len);
        let stream = self.deflated.as_slice().chain(&[3u8, 0][..]);
        flate2::read::DeflateDecoder::new(stream)
            .read_to_end(&mut bytes)
            .expect("our own deflate stream");
        bytes
    }
}

static TEMPORARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const MAX_ENTRY_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum EvidenceArchiveError {
    Io(io::Error),
    Json(serde_json::Error),
    InvalidMagic,
    InvalidHeader(&'static str),
    InvalidPath(String),
    InvalidResultIds(String),
    DuplicatePath(String),
    UnsortedPath { previous: String, current: String },
    MissingManifest,
    MissingFrontend,
    MissingCoverageModel,
    Truncated(&'static str),
    TrailingCompressedData,
    UnsupportedSource(PathBuf),
}

impl std::fmt::Display for EvidenceArchiveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Json(error) => write!(formatter, "{error}"),
            Self::InvalidMagic => write!(formatter, "unsupported Supercov evidence archive"),
            Self::InvalidHeader(reason) => {
                write!(
                    formatter,
                    "invalid Supercov evidence archive header: {reason}"
                )
            }
            Self::InvalidPath(path) => {
                write!(
                    formatter,
                    "invalid Supercov evidence archive path: {path:?}"
                )
            }
            Self::InvalidResultIds(path) => {
                write!(
                    formatter,
                    "Supercov evidence archive entry {path} refers to an id the archive does not hold"
                )
            }
            Self::DuplicatePath(path) => {
                write!(
                    formatter,
                    "duplicate Supercov evidence archive path: {path}"
                )
            }
            Self::UnsortedPath { previous, current } => write!(
                formatter,
                "unsorted Supercov evidence archive paths: {previous} before {current}",
            ),
            Self::MissingManifest => write!(
                formatter,
                "Supercov evidence archive is missing manifest.json",
            ),
            Self::MissingFrontend => write!(
                formatter,
                "Supercov evidence archive is missing frontend.json",
            ),
            Self::MissingCoverageModel => write!(
                formatter,
                "Supercov evidence archive is missing coverage-model.json",
            ),
            Self::Truncated(part) => {
                write!(formatter, "truncated Supercov evidence archive {part}")
            }
            Self::TrailingCompressedData => write!(
                formatter,
                "Supercov evidence archive contains trailing compressed data",
            ),
            Self::UnsupportedSource(path) => {
                write!(
                    formatter,
                    "unsupported raw evidence entry: {}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for EvidenceArchiveError {}

impl From<io::Error> for EvidenceArchiveError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for EvidenceArchiveError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceArchiveEntry {
    pub path: String,
    pub contents: Vec<u8>,
}

/// Each test's record as `results/<index>/mcdc.json`, serialized side by
/// side: on a suite of many tests the serializing is most of an archive's
/// time. In order, so the archive is the one a loop would write. Where the
/// records name the manifest's ids over and over, the ids are an entry of
/// their own that the records refer to; see `result_ids`.
pub(crate) fn test_result_entries(
    manifest: &crate::coverage_report::CoverageManifest,
    results: &[crate::coverage_report::RawTestResult],
) -> impl Iterator<Item = EvidenceArchiveEntry> {
    let ids = result_ids::repeated(manifest, results);
    let packer = ids.as_deref().map(result_ids::Packer::new);
    ids.map(|ids| EvidenceArchiveEntry {
        path: result_ids::RESULT_IDS_ENTRY.into(),
        contents: serde_json::to_vec(&ids).expect("plain data serializes"),
    })
    .into_iter()
    .chain(
        crate::threads::parallel_map(results, |result| match &packer {
            Some(packer) => packer.pack(result),
            None => serde_json::to_vec(result).expect("plain data serializes"),
        })
        .into_iter()
        .enumerate()
        .map(|(index, contents)| EvidenceArchiveEntry {
            path: format!("results/{index:08}/mcdc.json"),
            contents,
        }),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceArchiveMetadata {
    pub schema_version: u32,
    pub format: &'static str,
    pub file: &'static str,
    pub files: usize,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceArchiveSource {
    Directory {
        directory: PathBuf,
        prefix: Option<String>,
    },
    File {
        file: PathBuf,
        path: String,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct EntryHeader {
    path: String,
    bytes: u64,
}

struct CountingWriter<W> {
    inner: W,
    written: u64,
}

/// A disk filling mid-archive, injected by the test that proves no partial
/// archive is ever published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum EvidenceArchiveWriteFault {
    NoSpaceAfterBytes(u64),
}

struct FaultingWriter<W> {
    inner: W,
    fault: Option<EvidenceArchiveWriteFault>,
    written: u64,
}

impl<W> FaultingWriter<W> {
    fn new(inner: W, fault: Option<EvidenceArchiveWriteFault>) -> Self {
        Self {
            inner,
            fault,
            written: 0,
        }
    }
}

impl<W: Write> Write for FaultingWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let allowed = match self.fault {
            Some(EvidenceArchiveWriteFault::NoSpaceAfterBytes(limit)) => {
                if self.written >= limit {
                    return Err(io::Error::new(
                        io::ErrorKind::StorageFull,
                        "injected ENOSPC while writing evidence archive",
                    ));
                }
                usize::try_from(limit - self.written)
                    .unwrap_or(usize::MAX)
                    .min(buffer.len())
            }
            None => buffer.len(),
        };
        let written = self.inner.write(&buffer[..allowed])?;
        // A count of bytes written is far below what a u64 holds.
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<W> CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner, written: 0 }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        // A count of bytes written is far below what a u64 holds.
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn validate_archive_path(path: &str) -> Result<(), EvidenceArchiveError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(EvidenceArchiveError::InvalidPath(path.to_owned()));
    }
    Ok(())
}

fn validate_prefix(prefix: &str) -> Result<(), EvidenceArchiveError> {
    validate_archive_path(prefix)
}

/// A walked file's path below the directory walked, as the archive names
/// it: its parts, each a name (a walk meets no `..` or root), joined by `/`;
/// refused where a part is not UTF-8 or not a name the archive allows.
fn path_from_relative(path: &Path) -> Result<String, EvidenceArchiveError> {
    let archive_path = path
        .components()
        .map(|component| component.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| EvidenceArchiveError::InvalidPath(path.display().to_string()))?
        .join("/");
    validate_archive_path(&archive_path)?;
    Ok(archive_path)
}

fn collect_directory(
    root: &Path,
    current: &Path,
    prefix: Option<&str>,
    entries: &mut Vec<EvidenceArchiveEntry>,
) -> Result<(), EvidenceArchiveError> {
    // fault-site: evidence-archive.collect-directory
    let mut children = fs::read_dir(current)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let path = child.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            collect_directory(root, &path, prefix, entries)?;
            continue;
        }
        if !metadata.is_file() {
            return Err(EvidenceArchiveError::UnsupportedSource(path));
        }
        let relative = path_from_relative(
            path.strip_prefix(root)
                .expect("a walked file lies under the directory walked"),
        )?;
        // A valid prefix and a valid path make a valid path.
        let archive_path = match prefix {
            Some(prefix) => format!("{prefix}/{relative}"),
            None => relative,
        };
        entries.push(EvidenceArchiveEntry {
            path: archive_path,
            contents: fs::read(path)?,
        });
    }
    Ok(())
}

pub fn collect_sources(
    sources: &[EvidenceArchiveSource],
) -> Result<Vec<EvidenceArchiveEntry>, EvidenceArchiveError> {
    let mut entries = Vec::new();
    for source in sources {
        match source {
            EvidenceArchiveSource::Directory { directory, prefix } => {
                if let Some(prefix) = prefix {
                    validate_prefix(prefix)?;
                }
                match fs::symlink_metadata(directory) {
                    Ok(metadata) if metadata.is_dir() => {
                        collect_directory(directory, directory, prefix.as_deref(), &mut entries)?
                    }
                    Ok(_) => {
                        return Err(EvidenceArchiveError::UnsupportedSource(directory.clone()));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            EvidenceArchiveSource::File { file, path } => {
                validate_archive_path(path)?;
                let metadata = fs::symlink_metadata(file)?;
                if !metadata.is_file() {
                    return Err(EvidenceArchiveError::UnsupportedSource(file.clone()));
                }
                entries.push(EvidenceArchiveEntry {
                    path: path.clone(),
                    contents: fs::read(file)?,
                });
            }
        }
    }
    canonicalize_entries(entries)
}

/// Entries in the order an archive holds them, each path checked and held
/// once, with the manifest among them: what reading the archive gives back.
/// The archive entry naming the coverage kinds a narrowed run measured.
pub const METRICS_ENTRY: &str = "metrics.json";

pub(crate) fn canonicalize_entries(
    mut entries: Vec<EvidenceArchiveEntry>,
) -> Result<Vec<EvidenceArchiveEntry>, EvidenceArchiveError> {
    // A run that measures fewer coverage kinds (`--metric`) says which in its
    // evidence, where every analysis of it reads it, now or later.
    if let Some(names) = crate::metric_selection::selected().names()
        && !entries.iter().any(|entry| entry.path == METRICS_ENTRY)
    {
        entries.push(EvidenceArchiveEntry {
            path: METRICS_ENTRY.into(),
            contents: serde_json::to_vec(&names).expect("names serialize"),
        });
    }
    for entry in &entries {
        validate_archive_path(&entry.path)?;
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    for pair in entries.windows(2) {
        if pair[0].path == pair[1].path {
            return Err(EvidenceArchiveError::DuplicatePath(pair[0].path.clone()));
        }
    }
    if !entries.iter().any(|entry| entry.path == "manifest.json") {
        return Err(EvidenceArchiveError::MissingManifest);
    }
    Ok(entries)
}

#[cfg(test)]
fn write_framed_with_magic<W: Write>(
    entries: &[EvidenceArchiveEntry],
    output: W,
    magic: &str,
) -> Result<(W, u64), EvidenceArchiveError> {
    write_framed_resolving(
        entries,
        output,
        magic,
        original_contents,
        |_, _| unreachable!(),
    )
}

fn original_contents(_: &EvidenceArchiveEntry) -> Option<PackedEntry> {
    None
}

fn write_framed_resolving<W: Write>(
    entries: &[EvidenceArchiveEntry],
    output: W,
    magic: &str,
    mut contents: impl FnMut(&EvidenceArchiveEntry) -> Option<PackedEntry>,
    splice: impl Fn(&mut W, PackedEntry) -> io::Result<()>,
) -> Result<(W, u64), EvidenceArchiveError> {
    let mut writer = CountingWriter::new(output);
    writer.write_all(magic.as_bytes())?;
    for entry in entries {
        let payload = contents(entry);
        let header = EntryHeader {
            path: entry.path.clone(),
            // Lossless: `usize` is 64 bits on every target Supercov builds for.
            bytes: payload
                .as_ref()
                .map_or(entry.contents.len(), |piece| piece.len) as u64,
        };
        let mut encoded = serde_json::to_vec(&header).expect("plain data serializes");
        encoded.push(b'\n');
        let header_size = u32::try_from(encoded.len())
            .expect("an entry header, a path and a size, is shorter than 4 GiB");
        writer.write_all(&header_size.to_be_bytes())?;
        writer.write_all(&encoded)?;
        if let Some(piece) = payload {
            writer.written += header.bytes;
            splice(&mut writer.inner, piece)?;
        } else {
            writer.write_all(&entry.contents)?;
        }
    }
    // Flushing is the caller's: an archive's compressor flushes as it
    // finishes, and a flush here as well only wrote a sync marker first.
    Ok((writer.inner, writer.written))
}

fn temporary_path(destination: &Path, sequence: u64) -> Result<PathBuf, EvidenceArchiveError> {
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| EvidenceArchiveError::InvalidPath(destination.display().to_string()))?;
    Ok(destination.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), sequence,)))
}

fn sync_directory(directory: &Path) {
    if let Ok(directory) = fs::open(directory) {
        let _ = directory.sync_all();
    }
}

pub fn write_archive(
    entries: Vec<EvidenceArchiveEntry>,
    destination: &Path,
) -> Result<EvidenceArchiveMetadata, EvidenceArchiveError> {
    write_archive_resolving(entries, destination, None, original_contents)
}

/// Resolve the payload only when its path is next in canonical order.
/// A merge can keep large entries compressed up to this point.
pub(crate) fn write_archive_resolving(
    entries: Vec<EvidenceArchiveEntry>,
    destination: &Path,
    fault: Option<EvidenceArchiveWriteFault>,
    contents: impl FnMut(&EvidenceArchiveEntry) -> Option<PackedEntry>,
) -> Result<EvidenceArchiveMetadata, EvidenceArchiveError> {
    let paths = entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect::<BTreeSet<_>>();
    if !paths.contains("frontend.json") {
        return Err(EvidenceArchiveError::MissingFrontend);
    }
    if !paths.contains("coverage-model.json") {
        return Err(EvidenceArchiveError::MissingCoverageModel);
    }
    write_entries(
        &canonicalize_entries(entries)?,
        destination,
        EVIDENCE_ARCHIVE_SCHEMA_VERSION,
        EVIDENCE_ARCHIVE_MAGIC,
        fault,
        contents,
    )
}

#[cfg(test)]
pub(crate) fn write_archive_with_fault(
    entries: Vec<EvidenceArchiveEntry>,
    destination: &Path,
    fault: EvidenceArchiveWriteFault,
) -> Result<EvidenceArchiveMetadata, EvidenceArchiveError> {
    write_archive_resolving(entries, destination, Some(fault), original_contents)
}

/// `write_archive` for entries `canonicalize_entries` already put in order,
/// borrowed: what the archive is written from can be read meanwhile.
pub(crate) fn write_canonical_archive(
    entries: &[EvidenceArchiveEntry],
    destination: &Path,
) -> Result<EvidenceArchiveMetadata, EvidenceArchiveError> {
    let held = |path: &str| entries.iter().any(|entry| entry.path == path);
    if !held("frontend.json") {
        return Err(EvidenceArchiveError::MissingFrontend);
    }
    if !held("coverage-model.json") {
        return Err(EvidenceArchiveError::MissingCoverageModel);
    }
    assert!(
        entries.windows(2).all(|pair| pair[0].path < pair[1].path),
        "the entries are canonical"
    );
    write_entries(
        entries,
        destination,
        EVIDENCE_ARCHIVE_SCHEMA_VERSION,
        EVIDENCE_ARCHIVE_MAGIC,
        None,
        original_contents,
    )
}

fn write_entries(
    entries: &[EvidenceArchiveEntry],
    destination: &Path,
    schema_version: u32,
    magic: &str,
    fault: Option<EvidenceArchiveWriteFault>,
    contents: impl FnMut(&EvidenceArchiveEntry) -> Option<PackedEntry>,
) -> Result<EvidenceArchiveMetadata, EvidenceArchiveError> {
    let parent = destination
        .parent()
        .ok_or_else(|| EvidenceArchiveError::InvalidPath(destination.display().to_string()))?;
    // fault-site: evidence-archive.write-entries.create-dir-all
    fs::create_dir_all(parent)?;

    let (temporary, file) = loop {
        let sequence = TEMPORARY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temporary = temporary_path(destination, sequence)?;
        // fault-site: evidence-archive.write-entries.open-with
        match fs::open_with(OpenOptions::new().write(true).create_new(true), &temporary) {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    };

    let result = (|| {
        let mut buffered = BufWriter::new(FaultingWriter::new(file, fault));
        buffered
            .write_all(&GZIP_HEADER)
            .expect("ten bytes fit an empty buffer, and nothing is written yet");
        // Compressed on every core, as one gzip member any reader reads: on
        // one core, compressing was most of a large run's evidence step.
        // See `ParallelGzip`.
        let gzip = ParallelGzip::new(buffered);
        let (gzip, uncompressed_bytes) =
            write_framed_resolving(entries, gzip, magic, contents, ParallelGzip::splice)?;
        // Finishing flushed the buffer, so nothing is left in it.
        let (faulting, _) = gzip.finish()?.into_parts();
        let file = faulting.inner;
        fs::sync_all(&file)?;
        let compressed_bytes = fs::file_metadata(&file)?.len();
        drop(file);
        // fault-site: evidence-archive.write-entries.rename
        fs::rename(&temporary, destination)?;
        sync_directory(parent);
        Ok(EvidenceArchiveMetadata {
            schema_version,
            format: "framed+gzip",
            file: "evidence.raw.gz",
            files: entries.len(),
            uncompressed_bytes,
            compressed_bytes,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn read_exact_or_truncated<R: Read>(
    reader: &mut R,
    buffer: &mut [u8],
    part: &'static str,
) -> Result<(), EvidenceArchiveError> {
    reader
        .read_exact(buffer)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => EvidenceArchiveError::Truncated(part),
            _ => EvidenceArchiveError::Io(error),
        })
}

fn read_framed_entries<R: Read>(
    reader: &mut R,
    retain: impl Fn(&str) -> bool,
    mut visit: impl FnMut(EvidenceArchiveEntry) -> Result<(), EvidenceArchiveError>,
) -> Result<(), EvidenceArchiveError> {
    let mut seen = BTreeSet::new();
    let mut previous: Option<String> = None;
    let mut discarded = Vec::new();
    let mut result_ids = None;
    loop {
        let mut encoded_size = [0; 4];
        let first = reader.read(&mut encoded_size[..1])?;
        if first == 0 {
            break;
        }
        read_exact_or_truncated(reader, &mut encoded_size[1..], "header length")?;
        let header_size = u32::from_be_bytes(encoded_size) as usize;
        if header_size == 0 {
            return Err(EvidenceArchiveError::InvalidHeader("empty header"));
        }
        if header_size > MAX_ENTRY_HEADER_BYTES {
            return Err(EvidenceArchiveError::InvalidHeader("header is too large"));
        }
        let mut encoded_header = vec![0; header_size];
        read_exact_or_truncated(reader, &mut encoded_header, "header")?;
        if encoded_header.last() != Some(&b'\n') {
            return Err(EvidenceArchiveError::InvalidHeader(
                "header is not newline terminated",
            ));
        }
        let header: EntryHeader =
            serde_json::from_slice(&encoded_header[..encoded_header.len() - 1])?;
        let mut canonical = serde_json::to_vec(&header).expect("plain data serializes");
        canonical.push(b'\n');
        if encoded_header != canonical {
            return Err(EvidenceArchiveError::InvalidHeader(
                "header is not canonical JSON",
            ));
        }
        validate_archive_path(&header.path)?;
        if let Some(previous) = &previous {
            if previous == &header.path {
                return Err(EvidenceArchiveError::DuplicatePath(header.path));
            }
            if previous > &header.path {
                return Err(EvidenceArchiveError::UnsortedPath {
                    previous: previous.clone(),
                    current: header.path,
                });
            }
        }
        // Each path follows the one before in order, so none is seen twice.
        seen.insert(header.path.clone());
        let payload_size = header.bytes as usize;
        previous = Some(header.path.clone());
        // The ids are the archive's own, read whatever is asked for and shown
        // to no caller: each record is handed on with its ids back in it.
        let ids = header.path == result_ids::RESULT_IDS_ENTRY;
        if ids || retain(&header.path) {
            // Read as the bytes arrive: a damaged header's size is never
            // allocated up front.
            let mut contents = Vec::with_capacity(payload_size.min(64 << 20));
            reader
                .by_ref()
                .take(header.bytes)
                .read_to_end(&mut contents)
                .map_err(EvidenceArchiveError::Io)?;
            if contents.len() != payload_size {
                return Err(EvidenceArchiveError::Truncated("payload"));
            }
            if ids {
                result_ids = Some(result_ids::Ids::read(&contents)?);
                continue;
            }
            if let Some(ids) = &result_ids
                && header.path.starts_with("results/")
            {
                contents = ids
                    .unpack(&contents)
                    .ok_or_else(|| EvidenceArchiveError::InvalidResultIds(header.path.clone()))?;
            }
            visit(EvidenceArchiveEntry {
                path: header.path,
                contents,
            })?;
        } else {
            // A bounded, reused buffer avoids retaining a whole test trace.
            // 256 KiB also lets the decoder process long matches efficiently;
            // io::copy's 8 KiB buffer was slower than retaining every payload.
            let capacity = payload_size.min(256 * 1024);
            if discarded.len() < capacity {
                discarded.resize(capacity, 0);
            }
            let mut remaining = payload_size;
            while remaining != 0 {
                let length = remaining.min(discarded.len());
                read_exact_or_truncated(reader, &mut discarded[..length], "payload")?;
                remaining -= length;
            }
        }
    }
    if !seen.contains("manifest.json") {
        return Err(EvidenceArchiveError::MissingManifest);
    }
    if !seen.contains("frontend.json") {
        return Err(EvidenceArchiveError::MissingFrontend);
    }
    if !seen.contains("coverage-model.json") {
        return Err(EvidenceArchiveError::MissingCoverageModel);
    }
    Ok(())
}

pub fn read_archive(path: &Path) -> Result<Vec<EvidenceArchiveEntry>, EvidenceArchiveError> {
    read_archive_selected(path, |_| true)
}

/// Retain only the requested payloads while validating the entire archive,
/// including skipped payload lengths, framing, the gzip checksum and trailer.
/// Assertion manifests need a few small entries, not every test's trace.
pub(crate) fn read_archive_selected(
    path: &Path,
    retain: impl Fn(&str) -> bool,
) -> Result<Vec<EvidenceArchiveEntry>, EvidenceArchiveError> {
    let mut entries = Vec::new();
    read_archive_each(path, retain, |entry| {
        entries.push(entry);
        Ok(())
    })?;
    Ok(entries)
}

/// The SHA-256 and length of an archive's compressed bytes: of exactly the
/// bytes a reading of it went through, so what was read and what it is
/// named by cannot differ, however the file changes meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveDigest {
    pub sha256: [u8; 32],
    pub bytes: u64,
}

/// A reader that hashes every byte it hands on.
struct Hashing<R> {
    inner: R,
    hash: sha2::Sha256,
    bytes: u64,
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // fault-site: evidence-archive.read.read-from
        let read = fs::read_from(&mut self.inner, buffer)?;
        sha2::Digest::update(&mut self.hash, &buffer[..read]);
        self.bytes += read as u64;
        Ok(read)
    }
}

/// Hand each retained entry to `visit` as it is read, validating the whole
/// archive as [`read_archive_selected`] does. A reader that parses an entry
/// and drops its bytes never holds the decompressed archive whole: a gigabyte
/// on a 1,100-test run. The archive is read to its end, so the digest is of
/// all of it.
pub(crate) fn read_archive_each(
    path: &Path,
    retain: impl Fn(&str) -> bool,
    visit: impl FnMut(EvidenceArchiveEntry) -> Result<(), EvidenceArchiveError>,
) -> Result<ArchiveDigest, EvidenceArchiveError> {
    let input = BufReader::with_capacity(
        128 * 1024,
        Hashing {
            // fault-site: evidence-archive.read-archive-each
            inner: fs::open(path)?,
            hash: sha2::Digest::new(),
            bytes: 0,
        },
    );
    let mut decoder = GzDecoder::new(input);
    let mut magic = vec![0; EVIDENCE_ARCHIVE_MAGIC.len()];
    read_exact_or_truncated(&mut decoder, &mut magic, "magic")?;
    schema_version_from_magic(&magic)?;
    read_framed_entries(&mut decoder, retain, visit)?;
    let mut input = decoder.into_inner();
    let mut trailing = [0; 1];
    if input.read(&mut trailing)? != 0 {
        return Err(EvidenceArchiveError::TrailingCompressedData);
    }
    let read = input.into_inner();
    Ok(ArchiveDigest {
        sha256: sha2::Digest::finalize(read.hash).into(),
        bytes: read.bytes,
    })
}

fn schema_version_from_magic(magic: &[u8]) -> Result<u32, EvidenceArchiveError> {
    if magic == EVIDENCE_ARCHIVE_MAGIC.as_bytes() {
        Ok(EVIDENCE_ARCHIVE_SCHEMA_VERSION)
    } else {
        Err(EvidenceArchiveError::InvalidMagic)
    }
}

pub fn read_archive_schema_version(path: &Path) -> Result<u32, EvidenceArchiveError> {
    let input = BufReader::new(fs::open(path)?);
    let mut decoder = GzDecoder::new(input);
    let mut magic = vec![0; EVIDENCE_ARCHIVE_MAGIC.len()];
    read_exact_or_truncated(&mut decoder, &mut magic, "magic")?;
    schema_version_from_magic(&magic)
}

/// The header of the gzip member a `ParallelGzip` writes after it: the one
/// `GzBuilder` wrote at the fastest level: no name, no time, unknown system.
const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 4, 255];

/// The body of a gzip member made by compressing fixed-size pieces of the
/// input side by side, as pigz does, written after a [`GZIP_HEADER`]. Each
/// piece is raw deflate from a fresh compressor, ended by a sync flush and
/// the last by the final block, so the pieces join into one deflate stream;
/// their CRCs combine into the member's.
struct ParallelGzip<W: Write> {
    inner: W,
    pending: Vec<u8>,
    crc: crc32fast::Hasher,
    total: u64,
    piece: usize,
    threads: usize,
}

const PARALLEL_GZIP_PIECE: usize = 4 << 20;

/// How many pieces a `ParallelGzip` compresses at once: one per core.
fn parallel_gzip_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(32)
}

impl<W: Write> ParallelGzip<W> {
    fn new(inner: W) -> Self {
        Self::with_pieces(inner, PARALLEL_GZIP_PIECE, parallel_gzip_threads())
    }

    /// Pieces of `piece` bytes, `threads` of them to a batch.
    fn with_pieces(inner: W, piece: usize, threads: usize) -> Self {
        Self {
            inner,
            pending: Vec::new(),
            crc: crc32fast::Hasher::new(),
            total: 0,
            piece,
            threads,
        }
    }

    /// Compress the pieces of `input`, the last ending the stream when
    /// `last`, and write them in order. `input` is never empty: a batch is
    /// written once more than a batch is held, and the rest when it is.
    fn compress(&mut self, input: &[u8], last: bool) -> io::Result<()> {
        let pieces = input.chunks(self.piece).collect::<Vec<_>>();
        let count = pieces.len();
        let compressed = std::thread::scope(|scope| {
            let handles = pieces
                .iter()
                .enumerate()
                .map(|(index, piece)| {
                    let ends = last && index + 1 == count;
                    crate::threads::spawn_scoped(scope, move || {
                        let mut crc = crc32fast::Hasher::new();
                        crc.update(piece);
                        (deflate_piece(piece, ends), crc)
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_else(crate::threads::rethrow))
                .collect::<Vec<_>>()
        });
        compressed.into_iter().try_for_each(|(bytes, crc)| {
            self.inner.write_all(&bytes)?;
            self.crc.combine(&crc);
            Ok(())
        })
    }

    /// The frame header just written precedes this payload. Flush it at a
    /// block boundary, then append the already compressed blocks in order.
    fn splice(&mut self, piece: PackedEntry) -> io::Result<()> {
        // Small entries compress better batched with their neighbours.
        if piece.len < 64 * 1024 {
            return self.write_all(&piece.unpack());
        }
        let mut pending = std::mem::take(&mut self.pending);
        self.compress(&pending, false)?;
        pending.clear();
        self.pending = pending;
        self.inner.write_all(&piece.deflated)?;
        self.crc.combine(&piece.crc);
        self.total += piece.len as u64;
        Ok(())
    }

    fn finish(mut self) -> io::Result<W> {
        let pending = std::mem::take(&mut self.pending);
        if pending.is_empty() {
            self.inner.write_all(&deflate_piece(&[], true))?;
        } else {
            self.compress(&pending, true)?;
        }
        let crc = self.crc.clone().finalize();
        self.inner.write_all(&crc.to_le_bytes())?;
        // ISIZE is the input's length modulo 2^32.
        self.inner.write_all(&(self.total as u32).to_le_bytes())?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for ParallelGzip<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let batch = self.piece * self.threads;
        let mut rest = buffer;
        // Hold one batch for the final block. Large entries can then be
        // compressed straight from the caller's slice without copying their
        // remaining bytes into a fresh buffer after every batch.
        if !self.pending.is_empty() && rest.len() > batch - self.pending.len() {
            let (fill, tail) = rest.split_at(batch - self.pending.len());
            self.pending.extend_from_slice(fill);
            let mut pending = std::mem::take(&mut self.pending);
            self.compress(&pending, false)?;
            pending.clear();
            self.pending = pending;
            rest = tail;
        }
        while rest.len() > batch {
            let (piece, tail) = rest.split_at(batch);
            self.compress(piece, false)?;
            rest = tail;
        }
        self.pending.extend_from_slice(rest);
        self.total += buffer.len() as u64;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// One piece as raw deflate: sync-flushed, or ending the stream.
fn deflate_piece(piece: &[u8], last: bool) -> Vec<u8> {
    let mut compressor = Compress::new(Compression::fast(), false);
    let flush = if last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    };
    let mut output = Vec::with_capacity(piece.len() / 2 + 1024);
    loop {
        if output.len() == output.capacity() {
            output.reserve(output.capacity().max(4096));
        }
        let consumed = compressor.total_in() as usize;
        // Deflate refuses only a call it cannot make progress on, and every
        // call here has room in the output, which is grown when full.
        let status = compressor
            .compress_vec(&piece[consumed..], &mut output, flush)
            .expect("deflate has room in the output to compress into");
        let all_in = compressor.total_in() as usize == piece.len();
        match status {
            Status::StreamEnd => break,
            _ if !last && all_in && output.len() < output.capacity() => break,
            _ => {}
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::Write,
        time::{SystemTime, UNIX_EPOCH},
    };

    use flate2::{Compression, GzBuilder, write::GzEncoder};

    use super::*;

    fn temporary_directory(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "supercov-rust-{label}-{}-{nonce}",
            std::process::id(),
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn entry(path: &str, contents: &[u8]) -> EvidenceArchiveEntry {
        EvidenceArchiveEntry {
            path: path.to_owned(),
            contents: contents.to_vec(),
        }
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn frame(entries: &[EvidenceArchiveEntry]) -> Vec<u8> {
        let (bytes, _) =
            write_framed_with_magic(entries, Vec::new(), EVIDENCE_ARCHIVE_MAGIC).unwrap();
        bytes
    }

    fn identity_entries() -> Vec<EvidenceArchiveEntry> {
        vec![
            entry("coverage-model.json", b"{}"),
            entry("frontend.json", b"{}"),
            entry("manifest.json", b"{}"),
        ]
    }

    fn write_compressed(root: &Path, bytes: &[u8]) -> PathBuf {
        let path = root.join("archive.gz");
        fs::write(&path, gzip(bytes)).unwrap();
        path
    }

    /// No sources make no entries, and an archive of none has no manifest.
    #[test]
    fn no_sources_are_refused_for_the_manifest_they_lack() {
        assert!(matches!(
            collect_sources(&[]),
            Err(EvidenceArchiveError::MissingManifest)
        ));
    }

    /// An entry the reader does not keep is read past whatever its size, an
    /// empty one included.
    #[test]
    fn an_empty_entry_left_unread_is_read_past() {
        let root = temporary_directory("archive-empty-skipped");
        let mut entries = identity_entries();
        entries.push(entry("results/empty.json", b""));
        entries.push(entry("results/kept.json", b"[1]"));
        let path = root.join("archive.gz");
        write_archive(entries, &path).unwrap();
        let kept = read_archive_selected(&path, |name| name == "results/kept.json").unwrap();
        assert_eq!(kept, [entry("results/kept.json", b"[1]")]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn round_trips_binary_evidence_in_canonical_unicode_order() {
        let root = temporary_directory("archive-roundtrip");
        let first = root.join("first.gz");
        let second = root.join("second.gz");
        let entries = vec![
            entry("coverage-model.json", b"{}"),
            entry("frontend.json", b"{}"),
            entry("𐀀/result.bin", &[0, 255, b'\n']),
            entry("manifest.json", br#"{"decisions":[]}"#),
            entry("é/result.jsonl", b"{}\n"),
            entry("\u{e000}/result.jsonl", b"private\n"),
            entry("a/result.jsonl", b"{\"hit\":true}\n"),
        ];
        let metadata = write_archive(entries.clone(), &first).unwrap();
        write_archive(entries, &second).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        assert_eq!(metadata.schema_version, EVIDENCE_ARCHIVE_SCHEMA_VERSION);
        assert_eq!(metadata.files, 7);
        assert!(metadata.uncompressed_bytes > 0);
        assert!(metadata.compressed_bytes > 0);
        assert_eq!(
            read_archive(&first).unwrap(),
            vec![
                entry("a/result.jsonl", b"{\"hit\":true}\n"),
                entry("coverage-model.json", b"{}"),
                entry("frontend.json", b"{}"),
                entry("manifest.json", br#"{"decisions":[]}"#),
                entry("é/result.jsonl", b"{}\n"),
                entry("\u{e000}/result.jsonl", b"private\n"),
                entry("𐀀/result.bin", &[0, 255, b'\n']),
            ],
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selecting_payloads_still_validates_skipped_entries_and_gzip_trailer() {
        let root = temporary_directory("archive-selected");
        let mut entries = identity_entries();
        entries.push(entry("z-large-trace.jsonl", &vec![b'x'; 1_000_000]));
        let framed = frame(&entries);
        let path = write_compressed(&root, &framed);
        assert_eq!(
            read_archive_selected(&path, |name| name == "manifest.json").unwrap(),
            vec![entry("manifest.json", b"{}")]
        );
        assert!(read_archive_selected(&path, |_| false).unwrap().is_empty());
        let compressed = fs::read(&path).unwrap();
        let mut corrupt = compressed.clone();
        let crc = corrupt.len() - 8;
        corrupt[crc] ^= 1;
        fs::write(&path, corrupt).unwrap();
        assert!(read_archive_selected(&path, |_| false).is_err());
        for end in compressed.len() - 8..compressed.len() {
            fs::write(&path, &compressed[..end]).unwrap();
            assert!(read_archive_selected(&path, |_| false).is_err());
        }
        // A stream shorter than the magic names what it lacks.
        fs::write(&path, gzip(b"SC")).unwrap();
        assert!(matches!(
            read_archive_selected(&path, |_| false),
            Err(EvidenceArchiveError::Truncated("magic"))
        ));
        assert!(matches!(
            read_archive_schema_version(&path),
            Err(EvidenceArchiveError::Truncated("magic"))
        ));
        let second_member = [compressed.as_slice(), gzip(b"hidden").as_slice()].concat();
        fs::write(&path, second_member).unwrap();
        assert!(matches!(
            read_archive_selected(&path, |_| false),
            Err(EvidenceArchiveError::TrailingCompressedData)
        ));
        let mut duplicate = entries.clone();
        duplicate.push(entries.last().unwrap().clone());
        assert!(
            read_archive_selected(&write_compressed(&root, &frame(&duplicate)), |_| false).is_err()
        );
        entries.swap(0, 1);
        assert!(
            read_archive_selected(&write_compressed(&root, &frame(&entries)), |_| false).is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn injected_enospc_removes_partial_archive_and_preserves_no_destination() {
        let root = temporary_directory("archive-enospc");
        let destination = root.join("evidence.raw.gz");
        let error = write_archive_with_fault(
            identity_entries(),
            &destination,
            EvidenceArchiveWriteFault::NoSpaceAfterBytes(8),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            EvidenceArchiveError::Io(ref source)
                if source.kind() == io::ErrorKind::StorageFull
        ));
        assert!(!destination.exists());
        assert!(fs::read_dir(&root).unwrap().next().is_none());
        fs::remove_dir_all(root).unwrap();
    }

    /// Each step of writing an archive failing -- its directory, its
    /// temporary file, the bytes wherever the disk fills, the sync, the size,
    /// the rename -- or a destination with no name, leaves nothing behind.
    #[test]
    fn each_step_of_writing_an_archive_failing_leaves_nothing() {
        let root = temporary_directory("archive-steps");
        let destination = root.join("evidence.raw.gz");
        for fault in [
            "fs.create_dir_all",
            "fs.open_with",
            "fs.sync_all",
            "fs.file_metadata",
            "fs.rename",
        ] {
            assert!(
                crate::fault::during(fault, || write_archive(identity_entries(), &destination))
                    .is_err(),
                "{fault}"
            );
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "{fault}");
        }
        for nameless in [Path::new(""), &root.join("..")] {
            assert!(
                matches!(
                    write_archive(identity_entries(), nameless),
                    Err(EvidenceArchiveError::InvalidPath(_))
                ),
                "{}",
                nameless.display()
            );
        }
        // Bytes that do not compress, so the disk can fill at any point of
        // the stream: while it is written, as it is finished, as it is
        // flushed.
        let mut noise = Vec::with_capacity(96 * 1024);
        let mut state = 0x2545_f491_u32;
        for _ in 0..noise.capacity() {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            noise.push(state as u8);
        }
        let mut entries = identity_entries();
        entries.push(entry("noise.bin", &noise));
        let mut written = None;
        for limit in (0..110_000).step_by(1_009) {
            match write_archive_with_fault(
                entries.clone(),
                &destination,
                EvidenceArchiveWriteFault::NoSpaceAfterBytes(limit),
            ) {
                Ok(metadata) => {
                    written = Some(limit);
                    assert!(metadata.compressed_bytes <= limit);
                    fs::remove_file(&destination).unwrap();
                }
                Err(EvidenceArchiveError::Io(error)) => {
                    assert_eq!(error.kind(), io::ErrorKind::StorageFull, "{limit}");
                }
                Err(other) => panic!("{limit}: {other}"),
            }
            let left = fs::read_dir(&root)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>();
            assert!(left.is_empty(), "{limit}: {left:?}");
        }
        assert!(written.is_some());
        // The stream's last bytes, a byte at a time: the disk filling as the
        // compressor finishes, or as the buffer under it is flushed.
        let size = write_archive(entries.clone(), &destination)
            .unwrap()
            .compressed_bytes;
        fs::remove_file(&destination).unwrap();
        // The compressor's last block is larger than the buffer under it,
        // so the disk can fill while it finishes, before the final flush:
        // limits across the stream's end, closer apart than the buffer.
        for limit in (size.saturating_sub(24 * 1024)..size.saturating_sub(64))
            .step_by(61)
            .chain(size.saturating_sub(64)..size)
        {
            assert!(
                matches!(
                    write_archive_with_fault(
                        entries.clone(),
                        &destination,
                        EvidenceArchiveWriteFault::NoSpaceAfterBytes(limit),
                    ),
                    Err(EvidenceArchiveError::Io(ref error)) if error.kind() == io::ErrorKind::StorageFull
                ),
                "{limit}"
            );
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "{limit}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// Reading an archive fails where its file cannot be opened or read --
    /// as its stream is decoded, or as the end is checked -- and where the
    /// reader refuses an entry it is handed.
    #[test]
    fn an_archive_that_cannot_be_read_or_whose_entry_is_refused_fails() {
        let root = temporary_directory("archive-unread");
        let destination = root.join("evidence.raw.gz");
        write_archive(identity_entries(), &destination).unwrap();
        for fault in ["fs.read_from", "fs.read_from@2"] {
            assert!(
                matches!(
                    crate::fault::during(fault, || read_archive_each(
                        &destination,
                        |_| false,
                        |_| Ok(())
                    )),
                    Err(EvidenceArchiveError::Io(_))
                ),
                "{fault}"
            );
        }
        assert!(matches!(
            read_archive_each(
                &destination,
                |_| true,
                |_| Err(EvidenceArchiveError::MissingManifest)
            ),
            Err(EvidenceArchiveError::MissingManifest)
        ));
        assert!(matches!(
            read_archive_schema_version(&root.join("missing.raw.gz")),
            Err(EvidenceArchiveError::Io(error)) if error.kind() == io::ErrorKind::NotFound
        ));
        fs::remove_dir_all(root).unwrap();
    }

    /// A record names an id by its place in the archive's own list: a list
    /// that is none, or a place that is not in it, fails the read.
    #[test]
    fn a_record_that_refers_to_no_id_fails_the_archive() {
        let root = temporary_directory("archive-ids");
        let destination = root.join("evidence.raw.gz");
        let read = |ids: &[u8], record: &[u8]| {
            let mut entries = identity_entries();
            entries.extend([
                EvidenceArchiveEntry {
                    path: result_ids::RESULT_IDS_ENTRY.into(),
                    contents: ids.to_vec(),
                },
                EvidenceArchiveEntry {
                    path: "results/00000000/mcdc.json".into(),
                    contents: record.to_vec(),
                },
            ]);
            write_archive(entries, &destination).unwrap();
            let mut read = Vec::new();
            read_archive_each(
                &destination,
                |path| path.starts_with("result"),
                |entry| {
                    read.push((entry.path, entry.contents));
                    Ok(())
                },
            )
            .map(|_| read)
        };
        assert_eq!(
            read(br#"["a","b"]"#, b"\"\x01\x02\"").unwrap(),
            [("results/00000000/mcdc.json".to_owned(), br#""b""#.to_vec())]
        );
        assert!(matches!(
            read(br#"["a","b"]"#, b"\"\x01\x04\""),
            Err(EvidenceArchiveError::InvalidResultIds(path)) if path == "results/00000000/mcdc.json"
        ));
        assert!(matches!(
            read(b"{}", b"\"\""),
            Err(EvidenceArchiveError::Json(_))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_every_noncanonical_framing_boundary() {
        let root = temporary_directory("archive-invalid");
        let identities = identity_entries();
        let valid = frame(&identities);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "invalid magic",
                [b"WRONG\n".as_slice(), &valid[6..]].concat(),
            ),
            (
                "truncated header length",
                [valid.as_slice(), &[0, 0]].concat(),
            ),
            (
                "truncated header",
                [EVIDENCE_ARCHIVE_MAGIC.as_bytes(), &[0, 0, 0, 9], b"{}\n"].concat(),
            ),
            (
                "noncanonical header",
                [
                    EVIDENCE_ARCHIVE_MAGIC.as_bytes(),
                    &(36_u32.to_be_bytes()),
                    b"{ \"path\":\"manifest.json\",\"bytes\":0}\n",
                ]
                .concat(),
            ),
            (
                "truncated payload",
                [
                    EVIDENCE_ARCHIVE_MAGIC.as_bytes(),
                    &(35_u32.to_be_bytes()),
                    b"{\"path\":\"manifest.json\",\"bytes\":2}\n",
                    b"{",
                ]
                .concat(),
            ),
            (
                "trailing decompressed data",
                [valid.as_slice(), b"x"].concat(),
            ),
        ];
        for (label, bytes) in cases {
            let path = write_compressed(&root, &bytes);
            assert!(read_archive(&path).is_err(), "{label}");
            assert!(
                read_archive_selected(&path, |_| false).is_err(),
                "skipped {label}"
            );
        }

        // A header claiming more than any memory holds is truncated, not
        // allocated.
        let huge = b"{\"path\":\"manifest.json\",\"bytes\":1000000000000000000}\n";
        let path = write_compressed(
            &root,
            &[
                EVIDENCE_ARCHIVE_MAGIC.as_bytes(),
                &(huge.len() as u32).to_be_bytes(),
                huge,
                b"{}",
            ]
            .concat(),
        );
        assert!(matches!(
            read_archive(&path),
            Err(EvidenceArchiveError::Truncated("payload"))
        ));

        let duplicate = frame(&[
            entry("coverage-model.json", b"{}"),
            entry("frontend.json", b"{}"),
            entry("manifest.json", b"{}"),
            entry("manifest.json", b"{}"),
        ]);
        assert!(read_archive(&write_compressed(&root, &duplicate)).is_err());
        let unsorted = frame(&[
            entry("frontend.json", b"{}"),
            entry("coverage-model.json", b"{}"),
            entry("manifest.json", b"{}"),
        ]);
        assert!(read_archive(&write_compressed(&root, &unsorted)).is_err());
        let missing = frame(&[entry("result.json", b"{}")]);
        assert!(read_archive(&write_compressed(&root, &missing)).is_err());

        let path = root.join("trailing-compressed.gz");
        let mut compressed = gzip(&valid);
        compressed.push(0);
        fs::write(&path, compressed).unwrap();
        assert!(matches!(
            read_archive(&path),
            Err(EvidenceArchiveError::TrailingCompressedData)
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unsafe_duplicate_and_missing_manifest_entries_without_debris() {
        let root = temporary_directory("archive-safety");
        let destination = root.join("evidence.raw.gz");
        // Beside the identity an archive needs, so the path is what is refused.
        for invalid in ["", "/absolute", "../escape", "a/../escape", "a\\b"] {
            let mut entries = identity_entries();
            entries.push(entry(invalid, b""));
            assert!(
                matches!(
                    write_archive(entries, &destination),
                    Err(EvidenceArchiveError::InvalidPath(path)) if path == invalid
                ),
                "{invalid}"
            );
        }
        let mut doubled = identity_entries();
        doubled.push(entry("manifest.json", b"{}"));
        assert!(matches!(
            write_archive(doubled, &destination),
            Err(EvidenceArchiveError::DuplicatePath(path)) if path == "manifest.json"
        ));
        assert!(write_archive(vec![entry("result.json", b"{}")], &destination).is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    /// Each identity file an archive lacks, or a path written twice, is
    /// named, and nothing is left behind.
    #[test]
    fn an_archive_missing_or_doubling_an_entry_is_refused_by_name() {
        let root = temporary_directory("archive-named");
        let destination = root.join("evidence.raw.gz");
        let [model, frontend, manifest] = <[EvidenceArchiveEntry; 3]>::try_from(identity_entries())
            .ok()
            .unwrap();
        let doubled = vec![
            model.clone(),
            frontend.clone(),
            manifest.clone(),
            manifest.clone(),
        ];
        assert!(matches!(
            write_archive(doubled, &destination),
            Err(EvidenceArchiveError::DuplicatePath(path)) if path == "manifest.json"
        ));
        assert!(matches!(
            write_archive(vec![model, frontend.clone()], &destination),
            Err(EvidenceArchiveError::MissingManifest)
        ));
        assert!(matches!(
            write_archive(vec![frontend, manifest.clone()], &destination),
            Err(EvidenceArchiveError::MissingCoverageModel)
        ));
        assert!(matches!(
            write_archive(vec![manifest], &destination),
            Err(EvidenceArchiveError::MissingFrontend)
        ));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    /// A header of no bytes, or one not ended by a newline, is refused.
    #[test]
    fn an_empty_or_unterminated_header_is_refused() {
        let root = temporary_directory("archive-headers");
        let header = b"{\"path\":\"manifest.json\",\"bytes\":0}";
        for (bytes, said) in [
            (
                [EVIDENCE_ARCHIVE_MAGIC.as_bytes(), &0_u32.to_be_bytes()].concat(),
                "empty header",
            ),
            (
                [
                    EVIDENCE_ARCHIVE_MAGIC.as_bytes(),
                    &(header.len() as u32).to_be_bytes(),
                    header,
                ]
                .concat(),
                "header is not newline terminated",
            ),
        ] {
            let path = write_compressed(&root, &bytes);
            assert!(
                matches!(
                    read_archive(&path),
                    Err(EvidenceArchiveError::InvalidHeader(why)) if why == said
                ),
                "{said}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A directory source that is a file, or a file source that is a
    /// directory, is refused; one that is missing adds nothing; one that
    /// cannot be looked at is an error.
    #[cfg(unix)]
    #[test]
    fn a_source_of_the_wrong_kind_is_refused() {
        let root = temporary_directory("archive-kinds");
        let manifest = root.join("manifest.json");
        fs::write(&manifest, b"{}").unwrap();
        let file = |file: &Path| EvidenceArchiveSource::File {
            file: file.to_owned(),
            path: "manifest.json".to_owned(),
        };
        let directory = |directory: PathBuf| EvidenceArchiveSource::Directory {
            directory,
            prefix: None,
        };
        assert!(matches!(
            collect_sources(&[directory(manifest.clone()), file(&manifest)]),
            Err(EvidenceArchiveError::UnsupportedSource(_))
        ));
        assert!(matches!(
            collect_sources(&[directory(manifest.join("below")), file(&manifest)]),
            Err(EvidenceArchiveError::Io(_))
        ));
        assert_eq!(
            collect_sources(&[directory(root.join("missing")), file(&manifest)])
                .unwrap()
                .len(),
            1
        );
        assert!(matches!(
            collect_sources(&[file(&root)]),
            Err(EvidenceArchiveError::UnsupportedSource(_))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    /// A temporary name another writer holds is passed over for the next;
    /// one the file system cannot make fails the write.
    #[test]
    fn a_temporary_name_in_use_is_passed_over() {
        let root = temporary_directory("archive-temporary");
        let destination = root.join("evidence.raw.gz");
        let next = TEMPORARY_SEQUENCE.load(Ordering::Relaxed);
        for sequence in next..next + 256 {
            fs::write(temporary_path(&destination, sequence).unwrap(), b"held").unwrap();
        }
        write_archive(identity_entries(), &destination).unwrap();
        assert_eq!(read_archive(&destination).unwrap(), identity_entries());
        let long = root.join("e".repeat(250));
        assert!(matches!(
            write_archive(identity_entries(), &long),
            Err(EvidenceArchiveError::Io(_))
        ));
        assert!(!long.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn collects_only_regular_files_and_normalizes_host_separators() {
        let root = temporary_directory("archive-sources");
        let evidence = root.join("evidence");
        fs::create_dir_all(evidence.join("worker")).unwrap();
        fs::write(evidence.join("worker/result.jsonl"), b"{}\n").unwrap();
        let manifest = root.join("manifest.json");
        fs::write(&manifest, b"{}\n").unwrap();
        let entries = collect_sources(&[
            EvidenceArchiveSource::Directory {
                directory: evidence,
                prefix: Some("server".to_owned()),
            },
            EvidenceArchiveSource::File {
                file: manifest,
                path: "manifest.json".to_owned(),
            },
        ])
        .unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            ["manifest.json", "server/worker/result.jsonl"],
        );
        // Each read failing fails the collection: the directory listed, an
        // entry of it, a child's kind, one below it, a file in it, and the
        // named file's kind and bytes.
        let sources = [
            EvidenceArchiveSource::Directory {
                directory: root.join("evidence"),
                prefix: Some("server".to_owned()),
            },
            EvidenceArchiveSource::File {
                file: root.join("manifest.json"),
                path: "manifest.json".to_owned(),
            },
        ];
        for fault in [
            "fs.read_dir",
            "fs.read_dir entry",
            "fs.symlink_metadata@2",
            "fs.symlink_metadata@3",
            "fs.read",
            "fs.symlink_metadata@4",
            "fs.read@2",
        ] {
            assert!(
                crate::fault::during(fault, || collect_sources(&sources)).is_err(),
                "{fault}"
            );
        }
        // A prefix or a file's path the archive cannot carry is refused.
        for (prefix, path) in [
            ("../server", "manifest.json"),
            ("server", "../manifest.json"),
        ] {
            let refused = collect_sources(&[
                EvidenceArchiveSource::Directory {
                    directory: root.join("evidence"),
                    prefix: Some(prefix.to_owned()),
                },
                EvidenceArchiveSource::File {
                    file: root.join("manifest.json"),
                    path: path.to_owned(),
                },
            ]);
            assert!(
                matches!(refused, Err(EvidenceArchiveError::InvalidPath(_))),
                "{prefix} {path}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_sources_instead_of_following_them() {
        use std::os::unix::fs::symlink;

        let root = temporary_directory("archive-links");
        let evidence = root.join("evidence");
        fs::create_dir_all(&evidence).unwrap();
        fs::write(root.join("outside"), b"secret").unwrap();
        symlink(root.join("outside"), evidence.join("linked")).unwrap();
        assert!(matches!(
            collect_sources(&[EvidenceArchiveSource::Directory {
                directory: evidence,
                prefix: None,
            }]),
            Err(EvidenceArchiveError::UnsupportedSource(_))
        ));
        fs::remove_dir_all(root).unwrap();
    }

    /// A file whose name the archive cannot carry -- a backslash in it, or,
    /// where the system allows one, a name that is not UTF-8 -- is refused.
    #[cfg(unix)]
    #[test]
    fn a_file_named_what_the_archive_cannot_carry_is_refused() {
        let collect = |name: &std::ffi::OsStr| {
            let root = temporary_directory("archive-names");
            let evidence = root.join("evidence");
            fs::create_dir_all(&evidence).unwrap();
            fs::write(evidence.join(name), b"{}\n").unwrap();
            let collected = collect_sources(&[EvidenceArchiveSource::Directory {
                directory: evidence,
                prefix: None,
            }]);
            fs::remove_dir_all(root).unwrap();
            collected
        };
        assert!(matches!(
            collect(std::ffi::OsStr::new("a\\b")),
            Err(EvidenceArchiveError::InvalidPath(_))
        ));
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(matches!(
                collect(std::ffi::OsStr::from_bytes(b"\xff")),
                Err(EvidenceArchiveError::InvalidPath(_))
            ));
        }
    }

    #[test]
    fn deterministic_gzip_header_has_no_clock_or_host_identity() {
        let mut first = Vec::new();
        let mut second = Vec::new();
        for destination in [&mut first, &mut second] {
            let encoder = GzBuilder::new()
                .mtime(0)
                .operating_system(255)
                .write(destination, Compression::default());
            let (encoder, _) = write_framed_with_magic(
                &[entry("manifest.json", b"{}")],
                encoder,
                EVIDENCE_ARCHIVE_MAGIC,
            )
            .unwrap();
            encoder.finish().unwrap();
        }
        assert_eq!(first, second);
        assert_eq!(&first[4..8], &[0, 0, 0, 0]);
        assert_eq!(first[9], 255);
    }

    #[test]
    fn sole_archive_requires_and_round_trips_language_identity() {
        let root = temporary_directory("archive-identity");
        let destination = root.join("evidence.raw.gz");
        let entries = vec![
            entry("coverage-model.json", b"{}"),
            entry("frontend.json", b"{}"),
            entry("manifest.json", b"{}"),
        ];
        let metadata = write_archive(entries.clone(), &destination).unwrap();
        assert_eq!(metadata.schema_version, EVIDENCE_ARCHIVE_SCHEMA_VERSION);
        assert_eq!(read_archive(&destination).unwrap(), entries);

        let missing = root.join("missing.raw.gz");
        assert!(matches!(
            write_archive(vec![entry("manifest.json", b"{}")], &missing),
            Err(EvidenceArchiveError::MissingFrontend)
        ));
        assert!(!missing.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reader_rejects_all_truncations_oversized_headers_and_missing_identity() {
        let root = temporary_directory("archive-corruption");
        let entries = vec![
            entry("coverage-model.json", br#"{"schemaVersion":1}"#),
            entry("frontend.json", br#"{"protocolVersion":2}"#),
            entry("manifest.json", br#"{"decisions":[]}"#),
        ];
        let framed = frame(&entries);
        for end in 0..framed.len() {
            let path = write_compressed(&root, &framed[..end]);
            assert!(
                read_archive(&path).is_err(),
                "accepted truncation at byte {end}"
            );
            assert!(
                read_archive_selected(&path, |_| false).is_err(),
                "skipped truncation at byte {end}"
            );
        }
        let complete = write_compressed(&root, &framed);
        assert_eq!(read_archive(&complete).unwrap(), entries);

        let oversized_header = [
            EVIDENCE_ARCHIVE_MAGIC.as_bytes(),
            &((MAX_ENTRY_HEADER_BYTES as u32 + 1).to_be_bytes()),
        ]
        .concat();
        assert!(matches!(
            read_archive(&write_compressed(&root, &oversized_header)),
            Err(EvidenceArchiveError::InvalidHeader("header is too large"))
        ));

        for missing in ["coverage-model.json", "frontend.json", "manifest.json"] {
            let incomplete = entries
                .iter()
                .filter(|entry| entry.path != missing)
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                read_archive(&write_compressed(&root, &frame(&incomplete))).is_err(),
                "accepted archive without {missing}"
            );
            assert!(
                read_archive_selected(&write_compressed(&root, &frame(&incomplete)), |_| false)
                    .is_err(),
                "skipped missing {missing}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn an_archive_path_is_one_relative_forward_slash_path() {
        validate_archive_path("runs/a/evidence.json").unwrap();
        for bad in ["", "/abs", "dir/", "a\\b", "a\0b", "a//b", "./a", "a/../b"] {
            assert!(validate_archive_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn syncing_a_directory_that_cannot_be_opened_is_skipped() {
        // Syncing the parent is best effort: the archive is already renamed
        // into place, so a parent that cannot be opened must not fail it.
        sync_directory(Path::new("/proc/self/no-such-directory"));
        sync_directory(Path::new("/proc/self"));
    }

    #[test]
    fn each_archive_error_says_what_failed() {
        let messages = [
            EvidenceArchiveError::from(io::Error::other("disk full")),
            EvidenceArchiveError::from(serde_json::from_str::<u8>("x").unwrap_err()),
            EvidenceArchiveError::InvalidMagic,
            EvidenceArchiveError::InvalidHeader("version"),
            EvidenceArchiveError::InvalidPath("../x".into()),
            EvidenceArchiveError::InvalidResultIds("results/00000000/mcdc.json".into()),
            EvidenceArchiveError::DuplicatePath("a".into()),
            EvidenceArchiveError::UnsortedPath {
                previous: "b".into(),
                current: "a".into(),
            },
            EvidenceArchiveError::MissingManifest,
            EvidenceArchiveError::MissingFrontend,
            EvidenceArchiveError::MissingCoverageModel,
            EvidenceArchiveError::Truncated("header"),
            EvidenceArchiveError::TrailingCompressedData,
            EvidenceArchiveError::UnsupportedSource(PathBuf::from("raw/link")),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "disk full",
                "expected value at line 1 column 1",
                "unsupported Supercov evidence archive",
                "invalid Supercov evidence archive header: version",
                "invalid Supercov evidence archive path: \"../x\"",
                "Supercov evidence archive entry results/00000000/mcdc.json refers to an id the archive does not hold",
                "duplicate Supercov evidence archive path: a",
                "unsorted Supercov evidence archive paths: b before a",
                "Supercov evidence archive is missing manifest.json",
                "Supercov evidence archive is missing frontend.json",
                "Supercov evidence archive is missing coverage-model.json",
                "truncated Supercov evidence archive header",
                "Supercov evidence archive contains trailing compressed data",
                "unsupported raw evidence entry: raw/link",
            ]
        );
    }

    /// A stream that fails at its `left`th call and every one after, a byte
    /// read at a time.
    struct Failing<'a> {
        input: &'a [u8],
        left: usize,
        failed: bool,
    }

    impl Failing<'_> {
        fn spend(&mut self) -> io::Result<()> {
            if self.left == 0 {
                self.failed = true;
                return Err(io::Error::other("closed"));
            }
            self.left -= 1;
            Ok(())
        }
    }

    impl Read for Failing<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.spend()?;
            let end = buffer.len().min(1);
            self.input.read(&mut buffer[..end])
        }
    }

    impl Write for Failing<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.spend()?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.spend()
        }
    }

    /// The writers under an archive pass a flush on to what they wrap.
    #[test]
    fn the_writers_under_an_archive_pass_a_flush_on() {
        let mut counting = CountingWriter::new(Vec::new());
        counting.write_all(b"ab").unwrap();
        counting.flush().unwrap();
        assert_eq!((counting.written, counting.inner), (2, b"ab".to_vec()));
        let mut faulting = FaultingWriter::new(Vec::new(), None);
        faulting.write_all(b"ab").unwrap();
        faulting.flush().unwrap();
        assert_eq!(faulting.inner, b"ab");
        // And a write the file under them refuses.
        let mut refused = FaultingWriter::new(
            Failing {
                input: b"",
                left: 0,
                failed: false,
            },
            None,
        );
        assert!(refused.write(b"ab").is_err());
    }

    /// Framing an archive's entries, and reading them back keeping all or
    /// none, over a stream that fails at each call in turn, and from the
    /// framed bytes cut short anywhere: every failure is an error and every
    /// cut a refusal, and the whole reads back as written.
    #[test]
    fn framed_entries_whose_stream_fails_or_is_cut_are_refused() {
        let entries = vec![
            entry("coverage-model.json", b"{}"),
            entry("frontend.json", b"{}"),
            entry("manifest.json", b"{}"),
        ];
        let (framed, _) = write_framed_with_magic(&entries, Vec::new(), "").unwrap();
        // A stream that takes nothing fails at the archive's magic.
        assert!(
            write_framed_with_magic(
                &entries,
                &mut Failing {
                    input: b"",
                    left: 0,
                    failed: false,
                },
                EVIDENCE_ARCHIVE_MAGIC,
            )
            .is_err()
        );
        // No entry frames to nothing.
        assert!(
            write_framed_with_magic(&[], Vec::new(), "")
                .unwrap()
                .0
                .is_empty()
        );
        for left in 0.. {
            let mut stream = Failing {
                input: b"",
                left,
                failed: false,
            };
            let written = write_framed_with_magic(&entries, &mut stream, "").map(|_| ());
            if !stream.failed {
                assert!(written.is_ok());
                break;
            }
            assert!(written.is_err(), "failing at {left}");
        }
        for keep in [true, false] {
            for left in 0.. {
                let mut stream = Failing {
                    input: &framed,
                    left,
                    failed: false,
                };
                let read = read_framed_entries(&mut stream, |_| keep, |_| Ok(()));
                if !stream.failed {
                    assert!(read.is_ok());
                    break;
                }
                assert!(
                    matches!(read, Err(EvidenceArchiveError::Io(_))),
                    "{left}: {read:?}"
                );
            }
        }
        for cut in 0..framed.len() {
            assert!(
                read_framed_entries(&mut &framed[..cut], |_| true, |_| Ok(())).is_err(),
                "cut at {cut}"
            );
        }
        let mut read = Vec::new();
        read_framed_entries(
            &mut &framed[..],
            |_| true,
            |entry| {
                read.push(entry);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(read, entries);
        // A header that is no JSON, and one naming a path no archive holds.
        for header in [&b"not json\n"[..], b"{\"path\":\"../x\",\"bytes\":0}\n"] {
            let mut bytes = (header.len() as u32).to_be_bytes().to_vec();
            bytes.extend_from_slice(header);
            assert!(read_framed_entries(&mut &bytes[..], |_| true, |_| Ok(())).is_err());
        }
    }

    #[test]
    fn large_writes_cross_multiple_compression_batches() {
        let input = noise(257, 42);
        let mut gzip = ParallelGzip::with_pieces(GZIP_HEADER.to_vec(), 16, 2);
        gzip.write_all(&input[..32]).unwrap();
        gzip.write_all(&input[32..]).unwrap();
        let compressed = gzip.finish().unwrap();
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(compressed.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, input);
    }

    #[test]
    fn a_parallel_gzip_is_one_member_any_gzip_reader_reads_whole() {
        // Pieces of varied bytes, a few more than a batch, and the small and
        // empty inputs at the edges.
        let threads = parallel_gzip_threads();
        let large = (0..PARALLEL_GZIP_PIECE * (threads + 2) + 12_345)
            .map(|index| ((index * 31) ^ (index >> 7)) as u8)
            .collect::<Vec<_>>();
        for input in [Vec::new(), b"x".to_vec(), large] {
            let mut gzip = ParallelGzip::new(GZIP_HEADER.to_vec());
            // Written in uneven parts, as the framed writer does.
            for part in input.chunks(1_000_003) {
                gzip.write_all(part).unwrap();
            }
            let compressed = gzip.finish().unwrap();
            let mut decoder = flate2::read::GzDecoder::new(compressed.as_slice());
            let mut read = Vec::new();
            decoder.read_to_end(&mut read).unwrap();
            assert_eq!(read, input);
            // Nothing after the one member.
            assert!(decoder.into_inner().is_empty());
        }
    }

    /// Bytes that do not compress, the same for the same seed.
    fn noise(length: usize, seed: u32) -> Vec<u8> {
        let mut state = seed | 1;
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    /// A disk that fills at any byte of a gzip member's body fails its
    /// writing there: compressing a batch while input is written, the last
    /// pieces as it finishes, the empty stream's end, the CRC and the size.
    #[test]
    fn a_parallel_gzip_fails_wherever_its_disk_fills() {
        let full = |limit: u64| {
            FaultingWriter::new(
                Vec::new(),
                Some(EvidenceArchiveWriteFault::NoSpaceAfterBytes(limit)),
            )
        };
        let filled = |error: io::Error| assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        // A packed entry flushes the header and then writes its own
        // deflate blocks. Neither write may hide a full disk.
        for left in [0, 1] {
            let gzip = ParallelGzip::new(Failing {
                input: b"",
                left,
                failed: false,
            });
            let entry = EvidenceArchiveEntry {
                path: "test.jsonl".into(),
                contents: Vec::new(),
            };
            let error = write_framed_resolving(
                &[entry],
                gzip,
                "header",
                |_| Some(PackedEntry::new(&vec![0; 65536])),
                ParallelGzip::splice,
            )
            .err()
            .unwrap();
            assert!(matches!(error, EvidenceArchiveError::Io(_)));
        }
        // More than a batch written: the batch is compressed then, and fails.
        let mut gzip = ParallelGzip::with_pieces(full(0), 16, 2);
        filled(gzip.write_all(&noise(40, 3)).unwrap_err());
        // An empty stream, and a stream of input, failing as they finish.
        filled(
            ParallelGzip::with_pieces(full(0), 16, 2)
                .finish()
                .err()
                .unwrap(),
        );
        let mut gzip = ParallelGzip::with_pieces(full(0), 16, 2);
        gzip.write_all(b"x").unwrap();
        filled(gzip.finish().err().unwrap());
        // The body's deflate written, then the CRC, then the size.
        let mut whole = ParallelGzip::with_pieces(Vec::new(), 16, 2);
        whole.write_all(b"x").unwrap();
        let body = whole.finish().unwrap().len() as u64 - 8;
        for limit in [body, body + 4] {
            let mut gzip = ParallelGzip::with_pieces(full(limit), 16, 2);
            gzip.write_all(b"x").unwrap();
            filled(gzip.finish().err().unwrap());
        }
        // A flush writes nothing: the pieces are written as they are made.
        ParallelGzip::with_pieces(full(0), 16, 2).flush().unwrap();
    }

    /// A piece compresses into as much output as it needs, whether the
    /// output fills before the input is all in or exactly as it is: 1,829
    /// bytes of this noise fill their first output to the byte.
    #[test]
    fn a_piece_that_fills_its_output_is_compressed_whole() {
        for piece in [noise(1_829, 1_836), noise(64 * 1024, 5)] {
            let mut stream = deflate_piece(&piece, false);
            stream.extend(deflate_piece(&[], true));
            let mut read = Vec::new();
            flate2::read::DeflateDecoder::new(stream.as_slice())
                .read_to_end(&mut read)
                .unwrap();
            assert_eq!(read, piece);
        }
    }

    /// An archive larger than a batch is compressed as it is written, and a
    /// disk already full fails it there, leaving nothing.
    #[test]
    fn an_archive_larger_than_a_batch_fails_as_it_is_written() {
        let root = temporary_directory("archive-batch");
        let destination = root.join("evidence.raw.gz");
        let mut entries = identity_entries();
        entries.push(entry(
            "noise.bin",
            &noise(PARALLEL_GZIP_PIECE * parallel_gzip_threads() + 1, 9),
        ));
        let error = write_archive_with_fault(
            entries,
            &destination,
            EvidenceArchiveWriteFault::NoSpaceAfterBytes(0),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            EvidenceArchiveError::Io(ref source) if source.kind() == io::ErrorKind::StorageFull
        ));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    /// Canonical entries are written as they are, and only with the run's
    /// declaration and model; entries out of order are a caller's mistake.
    #[test]
    fn a_canonical_archive_holds_its_declaration_and_model() {
        let root = temporary_directory("archive-canonical");
        let destination = root.join("evidence.raw.gz");
        let entries = canonicalize_entries(identity_entries()).unwrap();
        for (missing, expected) in [
            ("frontend.json", "Frontend"),
            ("coverage-model.json", "CoverageModel"),
        ] {
            let held = entries
                .iter()
                .filter(|entry| entry.path != missing)
                .cloned()
                .collect::<Vec<_>>();
            let error = write_canonical_archive(&held, &destination).unwrap_err();
            assert!(format!("{error:?}").contains(expected), "{error:?}");
        }
        write_canonical_archive(&entries, &destination).unwrap();
        assert_eq!(read_archive(&destination).unwrap(), entries);
        let reversed = entries.iter().rev().cloned().collect::<Vec<_>>();
        assert!(
            std::panic::catch_unwind(|| write_canonical_archive(&reversed, &destination)).is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }
}
