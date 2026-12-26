//! What a run made of each JavaScript file it placed in its copy, kept for
//! the next run.
//!
//! One file beside the copy holds it all: of each project file the text its
//! author wrote, the copy made of it and what the manifest says of it, one
//! body after another, and an index of them at the end. A run reads it whole,
//! takes what was made of the same text for the same purpose, and makes only
//! the rest anew. It is not forced to disk: what a power cut left of it that
//! does not add up is not used.
use crate::{
    fault_fs::{self as fs, OpenOptions},
    js_instrumenter::{CandidateLimitation, INLINE_MAP},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// What a run asks for of a file: of one text it gets the same each time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asked {
    /// It is a source, to be measured.
    pub(crate) measured: bool,
    /// TypeScript erases its imports that only types use.
    pub(crate) elides: bool,
    /// It is bundled, and can import the one browser runtime.
    pub(crate) bundled: bool,
    /// A strong pass writes its mutants into it.
    pub(crate) switched: bool,
}

/// What is kept of a file, in the order its body has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// Its text as its author wrote it.
    Authored,
    /// The copy made of it: empty where it runs as written.
    Code,
    /// Where the author's text is in that copy.
    Layout,
    /// Its items of the manifest's lists, as they are written there.
    Decisions,
    Points,
    Branches,
    /// The statements TypeScript erases, as items of such a list.
    Exclusions,
    /// Its mutants, as `mutants.json` lists them: empty where it has none.
    Mutants,
    /// What its probes number, as an entry of the manifest's tables.
    Probes,
}

const PARTS: usize = 9;

/// What the index says of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    asked: Asked,
    /// The assertions tracked in it.
    assertions: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    limitations: Vec<CandidateLimitation>,
    /// The time its copy was first written, since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<Duration>,
    offset: usize,
    lengths: [usize; PARTS],
    /// How much of the copy is its code: its map follows that.
    code: usize,
    checksum: u32,
}

impl Entry {
    fn body<'a>(&self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        let end = self
            .lengths
            .iter()
            .fold(self.offset, |end, length| end.saturating_add(*length));
        bytes.get(self.offset..end)
    }
}

/// A file while something is made of it.
#[derive(Default)]
pub(crate) struct Making {
    parts: [Vec<u8>; PARTS],
    pub(crate) assertions: usize,
    pub(crate) limitations: Vec<CandidateLimitation>,
}

impl Making {
    /// Of a file whose author wrote `text`.
    pub(crate) fn of(text: &str) -> Self {
        let mut making = Self::default();
        making.set(Part::Authored, text);
        making
    }

    pub(crate) fn set(&mut self, part: Part, contents: impl Into<Vec<u8>>) {
        self.parts[part as usize] = contents.into();
    }

    /// Whether nothing was made of it to run in its place.
    pub(crate) fn runs_as_written(&self) -> bool {
        self.parts[Part::Code as usize].is_empty()
    }

    /// What was made of it for `asked`.
    pub(crate) fn made(self, asked: Asked) -> Made {
        let bytes = self.parts.concat();
        let copy = &self.parts[Part::Code as usize];
        let map = memchr::memmem::rfind(copy, INLINE_MAP.as_bytes());
        Made {
            entry: Entry {
                asked,
                assertions: self.assertions,
                limitations: self.limitations,
                written: None,
                offset: 0,
                code: map.unwrap_or(copy.len()),
                lengths: self.parts.map(|part| part.len()),
                checksum: crc32fast::hash(&bytes),
            },
            bytes: Arc::new(bytes),
        }
    }
}

/// What was made of a file, in this run or in one before it.
#[derive(Debug, Clone)]
pub(crate) struct Made {
    entry: Entry,
    /// Its body is in these: they are its own, or all that was kept.
    bytes: Arc<Vec<u8>>,
}

impl Made {
    fn body(&self) -> &[u8] {
        self.entry
            .body(&self.bytes)
            .expect("a body was found where its entry says")
    }

    pub(crate) fn part(&self, part: Part) -> &[u8] {
        let part = part as usize;
        let start = self.entry.lengths[..part].iter().sum::<usize>();
        &self.body()[start..start + self.entry.lengths[part]]
    }

    /// Whether the copy gets another text than its author wrote.
    pub(crate) fn is_rewritten(&self) -> bool {
        self.entry.lengths[Part::Code as usize] > 0
    }

    /// How many bytes of the copy are its code, and how many it has with the
    /// map after that.
    pub(crate) fn sizes(&self) -> [usize; 2] {
        [self.entry.code, self.entry.lengths[Part::Code as usize]]
    }

    pub(crate) fn is_measured(&self) -> bool {
        self.entry.asked.measured
    }

    pub(crate) fn assertions(&self) -> usize {
        self.entry.assertions
    }

    pub(crate) fn limitations(&self) -> &[CandidateLimitation] {
        &self.entry.limitations
    }

    /// When its copy was first written, as far as that is known.
    pub(crate) fn written(&self) -> Option<SystemTime> {
        UNIX_EPOCH.checked_add(self.entry.written?)
    }

    pub(crate) fn set_written(&mut self, at: Option<SystemTime>) {
        self.entry.written = at.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    /// What every file was made with.
    key: String,
    files: BTreeMap<String, Entry>,
}

/// The last bytes of what is kept: this mark, where the index starts, and the
/// index's checksum.
const MARK: &[u8; 8] = b"supercov";
const END: usize = 8 + 8 + 4;

/// All a run kept.
pub(crate) struct Kept {
    index: Index,
    bytes: Arc<Vec<u8>>,
}

impl Kept {
    /// What was kept at `path`, if that is whole.
    pub(crate) fn read(path: &Path) -> Option<Self> {
        // fault-site: js-kept.read
        let bytes = fs::read(path).ok()?;
        let (rest, end) = bytes.split_last_chunk::<END>()?;
        let (mark, end) = end.split_at(MARK.len());
        let (start, checksum) = end.split_at(8);
        let start = u64::from_le_bytes(start.try_into().expect("eight bytes"));
        let index = rest.get(start as usize..)?;
        if mark != MARK || crc32fast::hash(index).to_le_bytes() != checksum {
            return None;
        }
        Some(Self {
            index: serde_json::from_slice(index).ok()?,
            bytes: Arc::new(bytes),
        })
    }

    /// Whether its files were made with what `key` says.
    pub(crate) fn is_for(&self, key: &str) -> bool {
        self.index.key == key
    }

    /// What was made of `file`, where its text and what is asked for are what
    /// they were.
    pub(crate) fn made_of(&self, file: &str, text: &str, asked: Asked) -> Option<Made> {
        let entry = self.index.files.get(file)?;
        let is_whole = |body: &[u8]| {
            body.get(..entry.lengths[Part::Authored as usize]) == Some(text.as_bytes())
                && crc32fast::hash(body) == entry.checksum
        };
        (entry.asked == asked && entry.body(&self.bytes).is_some_and(is_whole)).then(|| Made {
            entry: entry.clone(),
            bytes: self.bytes.clone(),
        })
    }
}

/// Keeps `files` at `path`, made with what `key` says, in place of what is
/// there.
pub(crate) fn keep(path: &Path, key: &str, files: &[(String, Made)]) -> io::Result<()> {
    let mut end = 0;
    let files_kept = files
        .iter()
        .map(|(file, made)| {
            let offset = end;
            end += made.body().len();
            let entry = made.entry.clone();
            (file.clone(), Entry { offset, ..entry })
        })
        .collect();
    let mut index = serde_json::to_vec(&Index {
        key: key.to_owned(),
        files: files_kept,
    })
    .expect("plain data serializes");
    let checksum = crc32fast::hash(&index);
    index.extend_from_slice(MARK);
    index.extend_from_slice(&(end as u64).to_le_bytes());
    index.extend_from_slice(&checksum.to_le_bytes());
    // In one step: a run that is stopped here leaves what was kept as it was.
    let unfinished = path.with_extension("new");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // fault-site: js-kept.keep.open
    let kept = fs::open_with(&options, &unfinished)
        .and_then(|mut file| {
            let mut bodies = files
                .iter()
                .map(|(_, made)| made.body())
                .chain([&index[..]]);
            // fault-site: js-kept.keep.write
            bodies.try_for_each(|body| fs::write_all(&mut file, body))
        })
        // fault-site: js-kept.keep.rename
        .and_then(|()| fs::rename(&unfinished, path));
    if kept.is_err() {
        let _ = fs::remove_file(&unfinished);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: Asked = Asked {
        measured: true,
        elides: false,
        bundled: false,
        switched: false,
    };

    fn files() -> Vec<(String, Made)> {
        let mut source = Making::of("export const a = 1;\n");
        source.set(Part::Code, "probed(export const a = 1;\n)");
        source.set(Part::Points, r#"{"id":"p"}"#);
        source.set(Part::Probes, r#""key":{}"#);
        source.assertions = 2;
        let mut source = source.made(SOURCE);
        source.set_written(Some(UNIX_EPOCH + Duration::new(7, 9)));
        let mut unparsed = Making::of("export const");
        unparsed.limitations.push(CandidateLimitation {
            id: "javascript-file-not-parsed#src/b.js".into(),
            kind: "source-scope".into(),
            file: "src/b.js".into(),
            line: 1,
            column: 0,
            source: String::new(),
            reason: "it does not parse".into(),
        });
        vec![
            ("src/a.js".into(), source),
            ("src/b.js".into(), unparsed.made(SOURCE)),
            (
                "test/empty.js".into(),
                Making::of("").made(Asked::default()),
            ),
        ]
    }

    #[test]
    fn what_was_made_of_a_file_is_given_back_for_the_same_text_and_purpose() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(".kept");
        assert!(Kept::read(&path).is_none());
        let files = files();
        keep(&path, "with", &files).unwrap();
        // Read again, and kept again from there.
        for _ in 0..2 {
            let kept = Kept::read(&path).unwrap();
            assert!(kept.is_for("with") && !kept.is_for("without"));
            let found = |file: &str, text: &str, asked| kept.made_of(file, text, asked);
            let source = found("src/a.js", "export const a = 1;\n", SOURCE).unwrap();
            assert_eq!(source.part(Part::Authored), b"export const a = 1;\n");
            assert_eq!(source.part(Part::Code), b"probed(export const a = 1;\n)");
            assert_eq!(source.sizes(), [28, 28]);
            assert_eq!(source.part(Part::Layout), b"");
            assert_eq!(source.part(Part::Points), br#"{"id":"p"}"#);
            assert_eq!(source.part(Part::Probes), br#""key":{}"#);
            assert_eq!(source.assertions(), 2);
            assert_eq!(source.written(), Some(UNIX_EPOCH + Duration::new(7, 9)));
            assert!(source.is_rewritten() && source.is_measured());
            let unparsed = found("src/b.js", "export const", SOURCE).unwrap();
            assert_eq!(unparsed.limitations(), files[1].1.limitations());
            assert!(!unparsed.is_rewritten() && unparsed.written().is_none());
            let empty = found("test/empty.js", "", Asked::default()).unwrap();
            assert!(!empty.is_measured());
            // Another text, another purpose, or a file it does not have.
            assert!(found("src/a.js", "export const a = 2;\n", SOURCE).is_none());
            assert!(found("src/a.js", "export const a = 1;", SOURCE).is_none());
            assert!(found("src/a.js", "", SOURCE).is_none());
            let elided = Asked {
                elides: true,
                ..SOURCE
            };
            assert!(found("src/a.js", "export const a = 1;\n", elided).is_none());
            assert!(found("src/c.js", "", SOURCE).is_none());
            let again = [("src/a.js", "export const a = 1;\n", SOURCE)]
                .into_iter()
                .chain([("src/b.js", "export const", SOURCE)])
                .chain([("test/empty.js", "", Asked::default())])
                .map(|(file, text, asked)| (file.into(), found(file, text, asked).unwrap()))
                .collect::<Vec<_>>();
            keep(&path, "with", &again).unwrap();
        }
    }

    /// Of what is not as it was written, nothing is used, or the one file it
    /// is of: cut off at any byte, or with any byte another.
    #[test]
    fn what_does_not_add_up_is_not_used() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(".kept");
        let files = files();
        keep(&path, "with", &files).unwrap();
        let whole = std::fs::read(&path).unwrap();
        for length in 0..whole.len() {
            std::fs::write(&path, &whole[..length]).unwrap();
            assert!(Kept::read(&path).is_none(), "{length}");
        }
        let bodies: usize = files.iter().map(|(_, made)| made.body().len()).sum();
        let text_of = |made: &Made| String::from_utf8(made.part(Part::Authored).to_vec()).unwrap();
        for at in 0..whole.len() {
            let mut changed = whole.clone();
            changed[at] ^= 1;
            std::fs::write(&path, &changed).unwrap();
            let kept = Kept::read(&path);
            assert_eq!(kept.is_some(), at < bodies, "{at}");
            let left = kept.iter().flat_map(|kept| {
                files
                    .iter()
                    .filter_map(|(file, made)| kept.made_of(file, &text_of(made), made.entry.asked))
            });
            assert_eq!(left.count(), if at < bodies { 2 } else { 0 }, "{at}");
        }
        // An index that is whole, of bodies that are not there, or no index.
        for (index, reads) in [
            (
                r#"{"key":"with","files":{"a":{"asked":{"measured":true,"elides":false,"bundled":false,"switched":false},"assertions":0,"offset":9,"lengths":[1,0,0,0,0,0,0,0,18446744073709551615],"code":0,"checksum":0}}}"#,
                true,
            ),
            ("[]", false),
        ] {
            let mut written = index.as_bytes().to_vec();
            written.extend_from_slice(MARK);
            written.extend_from_slice(&0_u64.to_le_bytes());
            written.extend_from_slice(&crc32fast::hash(index.as_bytes()).to_le_bytes());
            std::fs::write(&path, &written).unwrap();
            let kept = Kept::read(&path);
            assert_eq!(kept.is_some(), reads);
            assert!(kept.is_none_or(|kept| kept.made_of("a", "", SOURCE).is_none()));
        }
    }

    /// A step that fails leaves what was kept, and nothing half written.
    #[test]
    fn what_was_kept_stays_where_the_next_cannot_be() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(".kept");
        keep(&path, "first", &files()).unwrap();
        for step in [
            "fs.open_with#js-kept.keep.open",
            "fs.write_all#js-kept.keep.write",
            "fs.rename#js-kept.keep.rename",
        ] {
            let kept = crate::fault::during(step, || keep(&path, "second", &files()));
            assert!(kept.is_err(), "{step}");
            assert!(Kept::read(&path).unwrap().is_for("first"), "{step}");
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        }
        keep(&path, "second", &files()).unwrap();
        assert!(Kept::read(&path).unwrap().is_for("second"));
        assert!(crate::fault::during("fs.read#js-kept.read", || Kept::read(&path)).is_none());
    }
}
