//! Each Go file's instrumented code, numbered in a place of its own and kept
//! for the next run.
//!
//! A probe and a decision are numbers written into the code. Numbered one
//! file after another, an edit that added a probe renumbered every file after
//! it, and Go compiled their packages again. A file keeps its place, with
//! room beside what it uses, so an edit changes its own file alone, and a
//! file nobody edited is neither parsed nor instrumented again.
use crate::{
    coverage_report::CoverageManifest,
    go_instrumenter::{GoFileObligations, GoProbe, RUNTIME_ALIAS, SiteFacts},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::Path,
};

const KEPT: &str = ".supercov/cache/go-files";

/// A file to instrument, and the Go version it is compiled as.
pub(crate) struct Source<'a> {
    pub(crate) file: &'a str,
    pub(crate) text: &'a str,
    pub(crate) language: u32,
}

/// How many probes and decisions the tables hold, slots no file has among
/// them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sizes {
    pub(crate) probes: u64,
    pub(crate) decisions: u32,
}

impl Sizes {
    fn plus(self, other: Self) -> Self {
        Self {
            probes: self.probes + other.probes,
            decisions: self.decisions + other.decisions,
        }
    }

    fn holds(self, other: Self) -> bool {
        self.probes >= other.probes && self.decisions >= other.decisions
    }

    /// With room for a later edit.
    fn with_room(self, least: Self) -> Self {
        self.plus(Self {
            probes: (self.probes / 8).max(least.probes),
            decisions: (self.decisions / 8).max(least.decisions),
        })
    }
}

/// A file's place in the tables.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    /// The digest of what the file was instrumented from.
    from: String,
    start: Sizes,
    room: Sizes,
}

impl Place {
    fn end(&self) -> Sizes {
        self.start.plus(self.room)
    }
}

/// One file instrumented.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Instrumented {
    /// Kept in the header, where it is read without the rest.
    #[serde(skip)]
    place: Place,
    pub(crate) manifest: CoverageManifest,
    pub(crate) probes: BTreeMap<u64, GoProbe>,
    pub(crate) decision_widths: Vec<u8>,
    pub(crate) text: String,
}

impl Instrumented {
    fn at(
        source: &Source<'_>,
        tree: &tree_sitter::Tree,
        start: Sizes,
        facts: Option<&HashMap<String, HashMap<usize, SiteFacts>>>,
    ) -> Self {
        let Sizes {
            mut probes,
            mut decisions,
        } = start;
        let obligations = crate::go_instrumenter::build_go_obligations_in(
            tree,
            source.file,
            source.text,
            &mut probes,
            &mut decisions,
            RUNTIME_ALIAS,
            source.language >= 18,
            facts.is_some(),
            facts.and_then(|facts| facts.get(source.file)),
        );
        let GoFileObligations {
            manifest,
            probes,
            edits,
            decision_widths,
            removed,
        } = obligations;
        let mut text = crate::go_instrumenter::rewrite_removing(source.text, &edits, &removed);
        if !removed.is_empty() && source.language < 21 {
            crate::go_instrumenter::upgrade_to_go_1_21(&mut text);
        }
        let used = Sizes {
            probes: probes.len() as u64,
            decisions: decision_widths.len() as u32,
        };
        Self {
            place: Place {
                from: made_from(source),
                start,
                room: used,
            },
            manifest,
            probes,
            decision_widths,
            text,
        }
    }

    fn with_room(mut self, room: Sizes) -> Self {
        self.place.room = room;
        self
    }

    /// The slot of each of its decisions.
    pub(crate) fn decision_slots(&self) -> Range<u32> {
        let start = self.place.start.decisions;
        start..start + self.decision_widths.len() as u32
    }
}

fn made_from(source: &Source<'_>) -> String {
    let mut digest = Sha256::new();
    digest.update(source.language.to_le_bytes());
    digest.update(source.text.as_bytes());
    format!("{:x}", digest.finalize())
}

/// A project's files instrumented, in the order given: each, or why it could
/// not be parsed.
pub(crate) struct Project {
    pub(crate) files: Vec<Result<Instrumented, String>>,
    pub(crate) sizes: Sizes,
    /// What to keep for the next run, where it is not what was kept.
    pub(crate) keep: Option<Vec<u8>>,
}

/// What the last run kept: the tables' sizes, and each file's place and line.
/// A line is read only where its file is unchanged, beside the files that are
/// instrumented again.
struct Kept {
    sizes: Sizes,
    data: Vec<u8>,
    files: BTreeMap<String, (Range<usize>, Place)>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    kind: String,
    sizes: Sizes,
    /// Each file, in the order of the lines after this one.
    places: Vec<(String, Place)>,
}

/// What decides how every file is instrumented, whatever it holds.
fn kind() -> String {
    format!(
        "{} {} {:?}",
        env!("CARGO_PKG_VERSION"),
        env!("SUPERCOV_ENGINE_SOURCE_SHA256"),
        crate::metric_selection::selected().names(),
    )
}

impl Kept {
    fn read(project: &Path) -> Option<Self> {
        let data = crate::fault::aside(|| {
            // fault-site: go-kept.read
            crate::rust_build_cache::read_checked(project, &project.join(KEPT))
        })?;
        let mut start = 0;
        let mut lines = Vec::new();
        for line in data.split_inclusive(|byte| *byte == b'\n') {
            lines.push(start..start + line.len());
            start += line.len();
        }
        let (header, lines) = lines.split_first()?;
        let header: Header = serde_json::from_slice(&data[header.clone()]).ok()?;
        if header.kind != kind() {
            return None;
        }
        if header.places.len() != lines.len() {
            return None;
        }
        let files = header
            .places
            .into_iter()
            .zip(lines)
            .map(|((file, place), line)| (file, (line.clone(), place)))
            .collect();
        Some(Self {
            sizes: header.sizes,
            data,
            files,
        })
    }
}

/// Keep `data`, a [`Project`]'s, for the next run of `project`.
pub(crate) fn write(project: &Path, data: &[u8]) {
    crate::fault::aside(|| {
        // fault-site: go-kept.write
        crate::rust_build_cache::write_checked(project, &project.join(KEPT), data);
    });
}

/// Every source instrumented. `project` is where the last run kept its files,
/// where a next run will read them; `facts` what the type checker knows of
/// each file, for a run that lists its mutants, which keeps nothing.
pub(crate) fn instrument(
    sources: &[Source<'_>],
    project: Option<&Path>,
    facts: Option<&HashMap<String, HashMap<usize, SiteFacts>>>,
) -> Project {
    let project = project.filter(|_| facts.is_none());
    project
        .and_then(Kept::read)
        .and_then(|kept| place(sources, Some(kept), true, facts))
        .unwrap_or_else(|| {
            place(sources, None, project.is_some(), facts)
                .expect("tables of its own hold every file")
        })
}

enum Draft {
    /// As kept.
    Same(Box<Instrumented>),
    /// Instrumented again, in its place.
    InPlace(Box<Instrumented>),
    /// Its place is to be found, for what this used.
    New(tree_sitter::Tree, Sizes),
    Unparsed(String),
}

/// `None` where the files no longer fit the tables kept: numbered afresh, the
/// slots of files that are gone are given back.
fn place(
    sources: &[Source<'_>],
    kept: Option<Kept>,
    read_again: bool,
    facts: Option<&HashMap<String, HashMap<usize, SiteFacts>>>,
) -> Option<Project> {
    let known = |file: &str| Some(&kept.as_ref()?.files.get(file)?.1);
    let unchanged = |source: &Source<'_>| {
        let kept = kept.as_ref()?;
        let (line, place) = kept.files.get(source.file)?;
        (place.from == made_from(source))
            .then(|| serde_json::from_slice::<Instrumented>(&kept.data[line.clone()]).ok())?
            .map(|instrumented| Instrumented {
                place: place.clone(),
                ..instrumented
            })
    };
    let drafts = crate::threads::parallel_map_up_to(sources, sources.len(), |source| {
        if let Some(instrumented) = unchanged(source) {
            return Draft::Same(Box::new(instrumented));
        }
        let last = known(source.file);
        let tree = match crate::go_instrumenter::parse(source.text) {
            Ok(tree) => tree,
            Err(error) => return Draft::Unparsed(error.to_string()),
        };
        let start = last.map_or_else(Sizes::default, |last| last.start);
        let instrumented = Instrumented::at(source, &tree, start, facts);
        let used = instrumented.place.room;
        match last.filter(|last| last.room.holds(used)) {
            Some(last) => Draft::InPlace(Box::new(instrumented.with_room(last.room))),
            None => Draft::New(tree, used),
        }
    });
    let mut end = sources
        .iter()
        .filter_map(|source| known(source.file))
        .map(Place::end)
        .fold(Sizes::default(), |end, other| Sizes {
            probes: end.probes.max(other.probes),
            decisions: end.decisions.max(other.decisions),
        });
    let placed = drafts
        .into_iter()
        .map(|draft| {
            let room = match &draft {
                Draft::New(_, used) if read_again => used.with_room(Sizes {
                    probes: 8,
                    decisions: 2,
                }),
                Draft::New(_, used) => *used,
                _ => Sizes::default(),
            };
            let start = end;
            end = end.plus(room);
            (draft, start, room)
        })
        .collect::<Vec<_>>();
    let sizes = match &kept {
        Some(kept) if !kept.sizes.holds(end) => return None,
        Some(kept) => kept.sizes,
        None if read_again => end.with_room(Sizes {
            probes: 128,
            decisions: 32,
        }),
        None => end,
    };
    let numbered = placed.iter().zip(sources).collect::<Vec<_>>();
    let numbered = crate::threads::parallel_map_up_to(
        &numbered,
        numbered.len(),
        |((draft, start, room), source)| match draft {
            Draft::New(tree, _) => {
                Some(Instrumented::at(source, tree, *start, facts).with_room(*room))
            }
            _ => None,
        },
    );
    let (data, mut last) = kept.map_or_else(Default::default, |kept| (kept.data, kept.files));
    let mut changed = false;
    let mut places = Vec::new();
    let mut lines = Vec::new();
    let files = placed
        .into_iter()
        .zip(numbered)
        .zip(sources)
        .map(|(((draft, ..), numbered), source)| {
            let kept = last.remove(source.file);
            let (instrumented, line) = match (draft, numbered) {
                (Draft::Unparsed(error), _) => {
                    changed |= kept.is_some();
                    return Err(error);
                }
                (Draft::Same(instrumented), _) => (*instrumented, kept.map(|(line, _)| line)),
                (Draft::InPlace(instrumented), _) => (*instrumented, None),
                (Draft::New(..), instrumented) => {
                    (instrumented.expect("a new file was numbered"), None)
                }
            };
            changed |= line.is_none();
            if read_again {
                match line {
                    Some(line) => lines.extend_from_slice(&data[line]),
                    None => {
                        serde_json::to_writer(&mut lines, &instrumented)
                            .expect("plain data serializes");
                        lines.push(b'\n');
                    }
                }
                places.push((source.file.to_owned(), instrumented.place.clone()));
            }
            Ok(instrumented)
        })
        .collect();
    // A file that is gone leaves its line, and its place, to be dropped.
    let keep = (read_again && (changed || !last.is_empty())).then(|| {
        let header = Header {
            kind: kind(),
            sizes,
            places,
        };
        let mut data = serde_json::to_vec(&header).expect("plain data serializes");
        data.push(b'\n');
        data.extend(lines);
        data
    });
    Some(Project { files, sizes, keep })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    fn project(label: &str) -> TestDirectory {
        let root = std::env::temp_dir().join(format!(
            "supercov-go-kept-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        TestDirectory::adopt(root)
    }

    /// A function of `decisions` ifs.
    fn text(decisions: usize) -> String {
        let body = "\tif a > 1 && a < 9 {\n\t\treturn 1\n\t}\n".repeat(decisions);
        format!("package p\n\nfunc F(a int) int {{\n{body}\treturn 0\n}}\n")
    }

    fn run(root: Option<&Path>, files: &[(&str, &str)]) -> Project {
        let sources = files
            .iter()
            .map(|(file, text)| Source {
                file,
                text,
                language: 22,
            })
            .collect::<Vec<_>>();
        let project = instrument(&sources, root, None);
        root.zip(project.keep.as_deref())
            .into_iter()
            .for_each(|(root, data)| write(root, data));
        // Whatever was kept, no two files share a slot and none passes the
        // tables' ends.
        let mut probes = std::collections::BTreeSet::new();
        let mut decisions = std::collections::BTreeSet::new();
        for file in project.files.iter().flatten() {
            assert!(file.probes.keys().all(|probe| probes.insert(*probe)));
            assert!(file.decision_slots().all(|slot| decisions.insert(slot)));
        }
        assert!(probes.iter().all(|probe| *probe <= project.sizes.probes));
        assert!(decisions.iter().all(|slot| *slot < project.sizes.decisions));
        project
    }

    fn texts(project: &Project) -> Vec<&str> {
        let files = project.files.iter().flatten();
        files.map(|file| file.text.as_str()).collect()
    }

    #[test]
    fn a_place_holds_what_has_no_more_of_either() {
        let sizes = |probes, decisions| Sizes { probes, decisions };
        let held = [sizes(2, 2), sizes(3, 1), sizes(1, 3)].map(|used| sizes(2, 2).holds(used));
        assert_eq!(held, [true, false, false]);
    }

    /// Without a next run to read them, files are numbered one after another
    /// with nothing between.
    #[test]
    fn a_run_that_keeps_nothing_numbers_without_gaps() {
        let project = run(None, &[("a.go", &text(1)), ("b.go", &text(2))]);
        assert!(project.keep.is_none());
        let files = project.files.iter().flatten().collect::<Vec<_>>();
        let probes = files.iter().flat_map(|file| file.probes.keys());
        assert!(probes.copied().eq(1..=project.sizes.probes));
        assert_eq!(files[1].decision_slots(), 1..3);
        assert_eq!(project.sizes.decisions, 3);
    }

    #[test]
    fn an_edit_renumbers_no_other_file() {
        let root = project("edit");
        let (one, two, much) = (text(1), text(2), text(400));
        let first = run(Some(&root), &[("a.go", &one), ("b.go", &one)]);
        assert!(first.keep.is_some());
        // Nothing changed: all as it was, and nothing to write.
        let again = run(Some(&root), &[("a.go", &one), ("b.go", &one)]);
        assert_eq!(again.files, first.files);
        assert!(again.keep.is_none());
        // A little more fits the file's own place.
        let edited = run(Some(&root), &[("a.go", &two), ("b.go", &one)]);
        assert_eq!(texts(&edited)[1], texts(&first)[1]);
        assert_eq!(edited.sizes, first.sizes);
        let (before, after) = (first.files[0].as_ref(), edited.files[0].as_ref());
        assert_eq!(after.unwrap().place.start, before.unwrap().place.start);
        assert_eq!(after.unwrap().decision_widths, [2, 2]);
        // More than fits moves to the end, and the others stay.
        let four = text(4);
        let moved = run(Some(&root), &[("a.go", &four), ("b.go", &one)]);
        assert_eq!(texts(&moved)[1], texts(&first)[1]);
        assert_ne!(
            moved.files[0].as_ref().unwrap().place.start,
            Sizes::default()
        );
        // More than the tables hold numbers every file afresh.
        let grown = run(Some(&root), &[("a.go", &much), ("b.go", &one)]);
        assert!(grown.sizes.probes > first.sizes.probes);
        assert_eq!(
            grown.files[0].as_ref().unwrap().place.start,
            Sizes::default()
        );
        // A file that is gone, or no longer parses, is not kept.
        let gone = run(Some(&root), &[("b.go", &one)]);
        assert!(gone.keep.is_some());
        assert!(run(Some(&root), &[("b.go", &one)]).keep.is_none());
        let broken = run(Some(&root), &[("b.go", "func {")]);
        assert!(broken.files[0].is_err() && broken.keep.is_some());
        let fixed = run(Some(&root), &[("b.go", &one)]);
        assert_eq!(
            fixed.files[0].as_ref().unwrap().place.start,
            Sizes::default()
        );
    }

    /// The Go a file is compiled as decides its probes, and another Supercov
    /// instruments differently.
    #[test]
    fn what_was_kept_answers_for_the_same_inputs_alone() {
        let root = project("inputs");
        let one = text(1);
        let older = [Source {
            file: "a.go",
            text: &one,
            language: 17,
        }];
        write(&root, &instrument(&older, Some(&root), None).keep.unwrap());
        assert!(instrument(&older, Some(&root), None).keep.is_none());
        assert!(run(Some(&root), &[("a.go", &one)]).keep.is_some());
        let kept = Kept::read(&root).unwrap();
        let line = String::from_utf8(kept.data.clone()).unwrap();
        write(&root, line.replacen(&kind(), "another", 1).as_bytes());
        assert!(Kept::read(&root).is_none());
        for damaged in ["", "{", &format!("{line}{{\n")] {
            write(&root, damaged.as_bytes());
            assert!(Kept::read(&root).is_none(), "{damaged}");
        }
        assert!(run(Some(&root), &[("a.go", &one)]).keep.is_some());
        // A line that says nothing of its file has the file instrumented.
        let header = line.lines().next().unwrap();
        write(&root, format!("{header}\n{{}}\n").as_bytes());
        let again = run(Some(&root), &[("a.go", &one)]);
        assert!(again.files[0].is_ok() && again.keep.is_some());
    }
}
