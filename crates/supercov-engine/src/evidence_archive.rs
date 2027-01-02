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
    borrow::Cow,
    collections::BTreeSet,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use flate2::{Compress, Compression, FlushCompress, bufread::GzDecoder};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use supercov_contracts::{EVIDENCE_ARCHIVE_MAGIC, EVIDENCE_ARCHIVE_SCHEMA_VERSION};

/// Text compressed on its own: raw DEFLATE ended at a byte, so that it can be
/// one of the pieces of a gzip stream. Its length and CRC are kept, so the
/// stream is framed and ended without reading it back.
#[derive(Clone)]
pub(crate) struct PackedEntry {
    deflated: Vec<u8>,
    len: usize,
    crc: crc32fast::Hasher,
}

impl PackedEntry {
    pub(crate) fn new(bytes: &[u8]) -> Self {
        let mut packed = Self::of(std::iter::once(Cow::Borrowed(bytes)), bytes.len());
        packed.deflated.shrink_to_fit();
        packed
    }

    /// `texts` one after another, of about `expected` bytes.
    fn of<'t>(texts: impl Iterator<Item = Cow<'t, [u8]>>, expected: usize) -> Self {
        let mut compressor = Compress::new(Compression::fast(), false);
        let mut packed = Self {
            deflated: Vec::with_capacity(expected / 2 + 1024),
            len: 0,
            crc: crc32fast::Hasher::new(),
        };
        texts.for_each(|text| {
            packed.crc.update(&text);
            packed.len += text.len();
            packed.compress(&mut compressor, &text, FlushCompress::None);
        });
        packed.compress(&mut compressor, &[], FlushCompress::Sync);
        packed
    }

    /// Hands all of `text` to the compressor and takes what it gives.
    fn compress(&mut self, compressor: &mut Compress, mut text: &[u8], flush: FlushCompress) {
        loop {
            if self.deflated.len() == self.deflated.capacity() {
                self.deflated.reserve(self.deflated.capacity().max(4096));
            }
            // Deflate refuses only a call it cannot make progress on, and
            // every call here has room in the output, which grows when full.
            let before = compressor.total_in();
            compressor
                .compress_vec(text, &mut self.deflated, flush)
                .expect("deflate has room in the output to compress into");
            text = &text[(compressor.total_in() - before) as usize..];
            if text.is_empty() && self.deflated.len() < self.deflated.capacity() {
                break;
            }
        }
    }

    pub(crate) fn unpack(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.len);
        let stream = self.deflated.as_slice().chain(&LAST_BLOCK[..]);
        flate2::read::DeflateDecoder::new(stream)
            .read_to_end(&mut bytes)
            .expect("our own deflate stream");
        bytes
    }
}

/// An empty block that says it is the last: compressed text leaves its
/// stream open for more.
const LAST_BLOCK: [u8; 2] = [3, 0];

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
    let ids = result_ids::repeated(manifest, results, 0);
    let packer = ids
        .as_deref()
        .map(|ids| result_ids::Packer::new(ids, results));
    ids.map(|ids| EvidenceArchiveEntry {
        path: result_ids::RESULT_IDS_ENTRY.into(),
        contents: serde_json::to_vec(&ids).expect("plain data serializes"),
    })
    .into_iter()
    .chain(
        crate::threads::parallel_map(results, |result| match &packer {
            Some(packer) => packer.pack_result(result),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceArchiveMetadata {
    pub schema_version: u32,
    pub format: &'static str,
    pub file: &'static str,
    pub files: usize,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
    /// Of the archive's bytes as they were written.
    pub sha256: [u8; 32],
}

/// A directory whose files an archive holds, each under `prefix` where there
/// is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceDirectory {
    pub directory: PathBuf,
    pub prefix: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct EntryHeader {
    path: String,
    bytes: u64,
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
        let written = self.inner.write(&buffer[..allowed]);
        // A count of bytes written is far below what a u64 holds.
        written.inspect(|written| self.written += *written as u64)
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

/// Lists the files below `current`, each with the path the archive gives it.
fn list_files(
    root: &Path,
    current: &Path,
    prefix: Option<&str>,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<(), EvidenceArchiveError> {
    // fault-site: evidence-archive.list-files
    for child in fs::read_dir(current)? {
        let child = child?;
        let path = child.path();
        let kind = fs::file_type(&child)?;
        if kind.is_dir() {
            list_files(root, &path, prefix, files)?;
            continue;
        }
        if !kind.is_file() {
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
        files.push((archive_path, path));
    }
    Ok(())
}

/// What a run already has of its evidence, and every file below
/// `directories`, in the order an archive holds them. A directory that is not
/// there adds nothing.
pub fn collect_sources(
    held: Vec<EvidenceArchiveEntry>,
    directories: &[EvidenceDirectory],
) -> Result<Vec<EvidenceArchiveEntry>, EvidenceArchiveError> {
    let mut files = Vec::new();
    for EvidenceDirectory { directory, prefix } in directories {
        if let Some(prefix) = prefix {
            validate_prefix(prefix)?;
        }
        match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => {
                list_files(directory, directory, prefix.as_deref(), &mut files)?
            }
            Ok(_) => return Err(EvidenceArchiveError::UnsupportedSource(directory.clone())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    // Each process a run started left a file or two: read side by side.
    let read = crate::threads::parallel_map_up_to(&files, files.len().div_ceil(16), |(_, file)| {
        // fault-site: evidence-archive.read-source
        fs::read(file)
    });
    let mut entries = held;
    for ((path, _), contents) in files.into_iter().zip(read) {
        let contents = contents?;
        entries.push(EvidenceArchiveEntry { path, contents });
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

fn original_contents(_: &EvidenceArchiveEntry) -> Option<PackedEntry> {
    None
}

/// A piece of an archive's text, compressed on its own on one core.
enum Piece<'a> {
    /// Texts one after another, and how long they are.
    Texts(Vec<Text<'a>>, usize),
    /// An entry's contents, compressed before.
    Packed(PackedEntry),
}

/// A header or an entry's contents, or a part of them.
enum Text<'a> {
    Plain(Cow<'a, [u8]>),
    /// Contents compressed before, but too short to be a piece: they
    /// compress better with their neighbours.
    Packed(PackedEntry),
}

/// Contents compressed before are a piece of their own from this length on.
const LONE_PIECE: usize = 64 * 1024;

/// How much text the `nth` piece of an archive holds. Short ones share the
/// work of a common archive evenly between the cores; past them, a large
/// one's are long enough to compress as well as the whole would.
fn piece_size(nth: usize) -> usize {
    if nth < 64 { 256 * 1024 } else { 1024 * 1024 }
}

impl Piece<'_> {
    fn packed(&self) -> Cow<'_, PackedEntry> {
        match self {
            Self::Packed(entry) => Cow::Borrowed(entry),
            Self::Texts(texts, len) => {
                let texts = texts.iter().map(|text| match text {
                    Text::Plain(text) => Cow::Borrowed(&text[..]),
                    Text::Packed(entry) => Cow::Owned(entry.unpack()),
                });
                Cow::Owned(PackedEntry::of(texts, *len))
            }
        }
    }
}

/// An archive's text, laid out in pieces.
#[derive(Default)]
struct Pieces<'a> {
    whole: Vec<Piece<'a>>,
    /// The piece being filled, and how long it is so far.
    texts: Vec<Text<'a>>,
    len: usize,
}

impl<'a> Pieces<'a> {
    /// The magic, then each entry's header and contents: its own, or what
    /// `packed` gives for it, asked for in turn.
    fn of(
        entries: &'a [EvidenceArchiveEntry],
        magic: &'a str,
        mut packed: impl FnMut(&EvidenceArchiveEntry) -> Option<PackedEntry>,
    ) -> Vec<Piece<'a>> {
        let mut pieces = Self::default();
        pieces.plain(magic.as_bytes());
        entries.iter().for_each(|entry| {
            let packed = packed(entry);
            let len = packed
                .as_ref()
                .map_or(entry.contents.len(), |packed| packed.len);
            let header = framed_header(&entry.path, len);
            let framing = header.len();
            pieces.push(Text::Plain(header.into()), framing);
            match packed {
                None => pieces.plain(&entry.contents),
                Some(packed) if len < LONE_PIECE => pieces.push(Text::Packed(packed), len),
                Some(packed) => {
                    pieces.close();
                    pieces.whole.push(Piece::Packed(packed));
                }
            }
        });
        pieces.close();
        pieces.whole
    }

    /// `text`, a part of it in each piece it reaches into.
    fn plain(&mut self, mut text: &'a [u8]) {
        while !text.is_empty() {
            let room = piece_size(self.whole.len()) - self.len;
            let (here, after) = text.split_at(room.min(text.len()));
            self.push(Text::Plain(Cow::Borrowed(here)), here.len());
            text = after;
        }
    }

    /// `text`, which counts as `len` bytes of the piece being filled; one
    /// that is full is closed.
    fn push(&mut self, text: Text<'a>, len: usize) {
        self.texts.push(text);
        self.len += len;
        if self.len >= piece_size(self.whole.len()) {
            self.close();
        }
    }

    fn close(&mut self) {
        let (texts, len) = (
            std::mem::take(&mut self.texts),
            std::mem::take(&mut self.len),
        );
        if !texts.is_empty() {
            self.whole.push(Piece::Texts(texts, len));
        }
    }
}

/// What precedes an entry's contents: the length of its header, and the
/// header.
fn framed_header(path: &str, len: usize) -> Vec<u8> {
    let header = EntryHeader {
        path: path.to_owned(),
        // Lossless: `usize` is 64 bits on every target Supercov builds for.
        bytes: len as u64,
    };
    let mut framed = vec![0; 4];
    serde_json::to_writer(&mut framed, &header).expect("plain data serializes");
    framed.push(b'\n');
    let size = u32::try_from(framed.len() - 4)
        .expect("an entry header, a path and a size, is shorter than 4 GiB");
    framed[..4].copy_from_slice(&size.to_be_bytes());
    framed
}

/// Writes `pieces` as one gzip member any reader reads, compressed on every
/// core and written in order, as pigz does: on one core, compressing was most
/// of a large run's evidence step. Returns how long their text is.
fn write_gzip(
    pieces: &[Piece<'_>],
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    write(&GZIP_HEADER)?;
    let mut crc = crc32fast::Hasher::new();
    let mut length = 0;
    crate::threads::parallel_in_order(pieces, Piece::packed, |piece| {
        crc.combine(&piece.crc);
        length += piece.len as u64;
        write(&piece.deflated)
    })?;
    let mut end = LAST_BLOCK.to_vec();
    end.extend(crc.finalize().to_le_bytes());
    // The length modulo 2^32.
    end.extend((length as u32).to_le_bytes());
    write(&end)?;
    Ok(length)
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
        true,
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
/// borrowed: what the archive is written from can be read meanwhile. It is
/// not synced to the disk: publication copies it, and syncs the copy.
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
        false,
        None,
        original_contents,
    )
}

fn write_entries(
    entries: &[EvidenceArchiveEntry],
    destination: &Path,
    schema_version: u32,
    magic: &str,
    durable: bool,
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
        let mut output = FaultingWriter::new(file, fault);
        let mut hash = sha2::Sha256::new();
        let pieces = Pieces::of(entries, magic, contents);
        let uncompressed_bytes = write_gzip(&pieces, |bytes| {
            hash.update(bytes);
            output.write_all(bytes)
        })?;
        let file = output.inner;
        if durable {
            fs::sync_all(&file)?;
        }
        let compressed_bytes = fs::file_metadata(&file)?.len();
        drop(file);
        // fault-site: evidence-archive.write-entries.rename
        fs::rename(&temporary, destination)?;
        if durable {
            sync_directory(parent);
        }
        Ok(EvidenceArchiveMetadata {
            schema_version,
            format: "framed+gzip",
            file: "evidence.raw.gz",
            files: entries.len(),
            uncompressed_bytes,
            compressed_bytes,
            sha256: hash.finalize().into(),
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
    read_schema(BufReader::new(fs::open(path)?))
}

fn read_schema(input: impl BufRead) -> Result<u32, EvidenceArchiveError> {
    let mut decoder = GzDecoder::new(input);
    let mut magic = [0; EVIDENCE_ARCHIVE_MAGIC.len()];
    read_exact_or_truncated(&mut decoder, &mut magic, "magic")?;
    schema_version_from_magic(&magic)
}

// Enough for the magic in a typical archive, including its gzip header.
const PREFIX_BYTES: usize = 128;

/// One run inventory often has the same start to every archive. Remember
/// one prefix only if those bytes alone decoded the complete magic. Every
/// file is opened and compared afresh. Its contents still need their own
/// validation when read.
#[derive(Default)]
pub(crate) struct ArchiveHeaders(std::sync::OnceLock<[u8; PREFIX_BYTES]>);

impl ArchiveHeaders {
    pub(crate) fn check(&self, path: &Path) -> Result<(), EvidenceArchiveError> {
        let mut input = BufReader::with_capacity(PREFIX_BYTES, fs::open(path)?);
        if let Some(prefix) = input.fill_buf()?.first_chunk::<PREFIX_BYTES>() {
            if let Some(known) = self.0.get() {
                if prefix == known {
                    return Ok(());
                }
            } else if read_schema(&prefix[..]).is_ok() {
                let _ = self.0.set(*prefix);
                return Ok(());
            }
        }
        // A short read, an unfamiliar prefix or a long gzip header.
        read_schema(input).map(|_| ())
    }
}

/// The header of an archive's gzip member, the one `GzBuilder` writes at the
/// fastest level: no name, no time, unknown system.
const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 4, 255];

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
        text_of(&Pieces::of(
            entries,
            EVIDENCE_ARCHIVE_MAGIC,
            original_contents,
        ))
    }

    /// What the pieces hold, one after another.
    fn text_of(pieces: &[Piece<'_>]) -> Vec<u8> {
        let texts = pieces.iter().map(|piece| piece.packed().unpack());
        texts.collect::<Vec<_>>().concat()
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

    #[test]
    fn a_shared_archive_prefix_must_itself_establish_the_schema() {
        let root = temporary_directory("prefix");
        let checks = ArchiveHeaders::default();
        let mut text = EVIDENCE_ARCHIVE_MAGIC.as_bytes().to_vec();
        text.extend(0..=255);
        let path = write_compressed(&root, &text);
        let bytes = fs::read(&path).unwrap();
        checks.check(&path).unwrap();
        assert_eq!(checks.0.get().unwrap(), &bytes[..PREFIX_BYTES]);
        checks.check(&path).unwrap();
        fs::write(&path, &bytes[..12]).unwrap();
        assert!(checks.check(&path).is_err());
        text[0] ^= 1;
        write_compressed(&root, &text);
        assert!(matches!(
            checks.check(&path),
            Err(EvidenceArchiveError::InvalidMagic)
        ));
        assert!(checks.check(&root.join("missing")).is_err());
        assert!(checks.check(&root).is_err());

        let long = ArchiveHeaders::default();
        let named = |text: &[u8]| {
            let mut out = GzBuilder::new()
                .filename(vec![b'x'; 200])
                .write(Vec::new(), Compression::fast());
            out.write_all(text).unwrap();
            out.finish().unwrap()
        };
        fs::write(&path, named(EVIDENCE_ARCHIVE_MAGIC.as_bytes())).unwrap();
        long.check(&path).unwrap();
        assert!(long.0.get().is_none());
        fs::write(&path, named(&text)).unwrap();
        assert!(matches!(
            long.check(&path),
            Err(EvidenceArchiveError::InvalidMagic)
        ));
        fs::remove_dir_all(root).unwrap();
    }

    /// No sources make no entries, and an archive of none has no manifest.
    #[test]
    fn no_sources_are_refused_for_the_manifest_they_lack() {
        assert!(matches!(
            collect_sources(Vec::new(), &[]),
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

    /// A directory that is a file is refused; one that is missing adds
    /// nothing; one that cannot be looked at is an error.
    #[cfg(unix)]
    #[test]
    fn a_source_of_the_wrong_kind_is_refused() {
        let root = temporary_directory("archive-kinds");
        let file = root.join("file");
        fs::write(&file, b"{}").unwrap();
        let collect = |directory: PathBuf| {
            let held = vec![entry("manifest.json", b"{}")];
            let prefix = None;
            collect_sources(held, &[EvidenceDirectory { directory, prefix }])
        };
        assert!(matches!(
            collect(file.clone()),
            Err(EvidenceArchiveError::UnsupportedSource(_))
        ));
        assert!(matches!(
            collect(file.join("below")),
            Err(EvidenceArchiveError::Io(_))
        ));
        assert_eq!(
            collect(root.join("missing")).unwrap(),
            [entry("manifest.json", b"{}")]
        );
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
        // More than one reader's share, and no two with the same bytes.
        let names = (0..40).map(|n| format!("worker/{n:02}.jsonl"));
        let names = names.collect::<Vec<_>>();
        for name in &names {
            fs::write(evidence.join(name), format!("{{\"n\":\"{name}\"}}\n")).unwrap();
        }
        let collect = |held: &str, prefix: &str| {
            let held = vec![entry(held, b"{}\n")];
            let directory = EvidenceDirectory {
                directory: evidence.clone(),
                prefix: Some(prefix.to_owned()),
            };
            collect_sources(held, &[directory])
        };
        let collected = collect("manifest.json", "server").unwrap();
        let mut expected = vec![entry("manifest.json", b"{}\n")];
        expected.extend(names.iter().map(|name| {
            let contents = format!("{{\"n\":\"{name}\"}}\n");
            entry(&format!("server/{name}"), contents.as_bytes())
        }));
        assert_eq!(collected, expected);
        // Each read failing fails the collection: the directory listed, an
        // entry of it, a child's kind, one below it, and a file in it.
        for fault in [
            "fs.symlink_metadata",
            "fs.read_dir#evidence-archive.list-files",
            "fs.read_dir entry#evidence-archive.list-files",
            "fs.file_type",
            "fs.file_type@2",
            "fs.read#evidence-archive.read-source@2",
        ] {
            let failed = crate::fault::during(fault, || collect("manifest.json", "server"));
            assert!(failed.is_err(), "{fault}");
        }
        // A prefix or a path the archive cannot carry is refused.
        for (held, prefix) in [
            ("manifest.json", "../server"),
            ("../manifest.json", "server"),
        ] {
            assert!(
                matches!(
                    collect(held, prefix),
                    Err(EvidenceArchiveError::InvalidPath(_))
                ),
                "{prefix} {held}"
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
            collect_sources(
                Vec::new(),
                &[EvidenceDirectory {
                    directory: evidence,
                    prefix: None,
                }]
            ),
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
            let directory = EvidenceDirectory {
                directory: evidence,
                prefix: None,
            };
            let collected = collect_sources(Vec::new(), &[directory]);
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

    /// The header is the one a gzip library writes when given no time and no
    /// system.
    #[test]
    fn deterministic_gzip_header_has_no_clock_or_host_identity() {
        let encoder = GzBuilder::new()
            .mtime(0)
            .operating_system(255)
            .write(Vec::new(), Compression::fast());
        let written = encoder.finish().unwrap();
        assert_eq!(written[..10], GZIP_HEADER);
        assert_eq!(GZIP_HEADER[4..8], [0, 0, 0, 0]);
        assert_eq!(GZIP_HEADER[9], 255);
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

    /// The writer under an archive passes a flush on to what it wraps, and
    /// what the file under it refuses.
    #[test]
    fn the_writer_under_an_archive_passes_on_a_flush_and_a_refusal() {
        let mut faulting = FaultingWriter::new(Vec::new(), None);
        faulting.write_all(b"ab").unwrap();
        faulting.flush().unwrap();
        assert_eq!(faulting.inner, b"ab");
        let full: &mut [u8] = &mut [];
        let mut refused = FaultingWriter::new(full, None);
        assert_eq!(
            refused.write_all(b"ab").unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
    }

    /// Reading an archive's entries back, keeping all or none, over a stream
    /// that fails at each call in turn, and from the framed bytes cut short
    /// anywhere: every failure is an error and every cut a refusal, and the
    /// whole reads back as written.
    #[test]
    fn framed_entries_whose_stream_fails_or_is_cut_are_refused() {
        let entries = vec![
            entry("coverage-model.json", b"{}"),
            entry("frontend.json", b"{}"),
            entry("manifest.json", b"{}"),
        ];
        let framed = text_of(&Pieces::of(&entries, "", original_contents));
        // No entry frames to nothing.
        assert!(Pieces::of(&[], "", original_contents).is_empty());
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

    /// An archive's text in pieces: contents reach from one into the next,
    /// what was compressed before is a piece of its own unless it is short,
    /// and they make one gzip member any reader reads whole.
    #[test]
    fn an_archive_in_pieces_is_one_member_any_gzip_reader_reads_whole() {
        let mib = 1024 * 1024;
        let contents = [
            noise(3, 1),
            noise(piece_size(0) + 5, 2),
            Vec::new(),
            noise(LONE_PIECE - 1, 3),
            noise(LONE_PIECE, 4),
            vec![b'x'; 18 * mib],
            b"last".to_vec(),
        ];
        let entries = contents.iter().enumerate();
        let entries = entries.map(|(index, contents)| entry(&index.to_string(), contents));
        let entries = entries.collect::<Vec<_>>();
        let expected = frame(&entries);
        for before in [&[][..], &["3", "4"], &["0", "2", "4", "6"], &["5"]] {
            // What was compressed before is not among the entries.
            let held = entries.iter().map(|held| {
                let contents = if before.contains(&&held.path[..]) {
                    b""
                } else {
                    &held.contents[..]
                };
                entry(&held.path, contents)
            });
            let held = held.collect::<Vec<_>>();
            let pieces = Pieces::of(&held, EVIDENCE_ARCHIVE_MAGIC, |held| {
                let index = held.path.parse::<usize>().unwrap();
                let packed = before.contains(&&held.path[..]);
                packed.then(|| PackedEntry::new(&contents[index]))
            });
            assert!(
                pieces.len() > parallel_threads() || before == ["5"],
                "{before:?}"
            );
            let lone = |piece: &&Piece<'_>| matches!(piece, Piece::Packed(_));
            let long = |index: &&str| contents[index.parse::<usize>().unwrap()].len() >= LONE_PIECE;
            assert_eq!(
                pieces.iter().filter(lone).count(),
                before.iter().filter(|index| long(index)).count(),
                "{before:?}"
            );
            let mut written = Vec::new();
            let length = write_gzip(&pieces, |bytes| written.write_all(bytes)).unwrap();
            assert_eq!(length, expected.len() as u64);
            let mut decoder = flate2::read::GzDecoder::new(written.as_slice());
            let mut read = Vec::new();
            decoder.read_to_end(&mut read).unwrap();
            assert!(read == expected, "{before:?}");
            // Nothing after the one member.
            assert!(decoder.into_inner().is_empty());
        }
    }

    fn parallel_threads() -> usize {
        std::thread::available_parallelism().unwrap().get()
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

    /// What is written is refused wherever it is: the header, each piece, the
    /// end. Nothing is written after it.
    #[test]
    fn a_gzip_member_fails_wherever_its_writing_does() {
        let entries = [entry("noise.bin", &noise(piece_size(0) * 3, 7))];
        let pieces = Pieces::of(&entries, EVIDENCE_ARCHIVE_MAGIC, original_contents);
        for refused in 0..pieces.len() + 3 {
            let mut writes = 0;
            let written = write_gzip(&pieces, |_| {
                writes += 1;
                if writes > refused {
                    return Err(io::ErrorKind::StorageFull.into());
                }
                Ok(())
            });
            if refused == pieces.len() + 2 {
                assert_eq!(
                    (written.unwrap(), writes),
                    (frame(&entries).len() as u64, refused)
                );
            } else {
                assert_eq!(written.unwrap_err().kind(), io::ErrorKind::StorageFull);
                assert_eq!(writes, refused + 1);
            }
        }
    }

    /// Text compresses into as much output as it needs. Longer by a byte each
    /// time, it ends short of the first output, exactly where that does and
    /// past it.
    #[test]
    fn text_that_fills_its_output_is_compressed_whole() {
        let lengths = (1_700..2_000).chain([64 * 1024]);
        let past = lengths.map(|length| {
            let text = noise(length, 1_836);
            let packed = PackedEntry::of(std::iter::once(Cow::Borrowed(&text[..])), length);
            assert!(packed.unpack() == text, "{length}");
            packed.deflated.len() > length / 2 + 1024
        });
        let past = past.collect::<std::collections::BTreeSet<_>>();
        assert_eq!(past.len(), 2);
    }

    /// An archive of more pieces than are compressed at once is written as it goes, and a
    /// disk already full fails it there, leaving nothing.
    #[test]
    fn an_archive_larger_than_a_batch_fails_as_it_is_written() {
        let root = temporary_directory("archive-batch");
        let destination = root.join("evidence.raw.gz");
        let mut entries = identity_entries();
        entries.push(entry(
            "noise.bin",
            &noise(piece_size(0) * (parallel_threads() + 1) + 1, 9),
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
