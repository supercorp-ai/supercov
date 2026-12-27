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
    go_instrumenter::{GoFileObligations, GoInstrumenterError, GoProbe, RUNTIME_ALIAS, SiteFacts},
    go_test_harness::{GoTestFile, instrument_test_file},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    path::Path,
};

const KEPT: &str = ".supercov/cache/go-files";
const TESTS: &str = ".supercov/cache/go-tests";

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

/// One file instrumented, and its place in the tables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Instrumented {
    /// The digest of what it was made from.
    from: String,
    start: Sizes,
    room: Sizes,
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
            from: made_from(source),
            start,
            room: used,
            manifest,
            probes,
            decision_widths,
            text,
        }
    }

    fn end(&self) -> Sizes {
        self.start.plus(self.room)
    }

    /// The slot of each of its decisions.
    pub(crate) fn decision_slots(&self) -> Range<u32> {
        self.start.decisions..self.start.decisions + self.decision_widths.len() as u32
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

/// What the last run kept: the tables' sizes, and each file with its line.
struct Kept {
    sizes: Sizes,
    data: Vec<u8>,
    files: BTreeMap<String, (Range<usize>, Instrumented)>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    kind: String,
    sizes: Sizes,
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
        let data = read(project, KEPT)?;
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
        let files = crate::threads::parallel_map_up_to(lines, lines.len(), |line| {
            let (file, instrumented) =
                serde_json::from_slice::<(String, Instrumented)>(&data[line.clone()]).ok()?;
            Some((file, (line.clone(), instrumented)))
        })
        .into_iter()
        .collect::<Option<_>>()?;
        Some(Self {
            sizes: header.sizes,
            data,
            files,
        })
    }
}

fn read(project: &Path, name: &str) -> Option<Vec<u8>> {
    crate::fault::aside(|| {
        // fault-site: go-kept.read
        crate::rust_build_cache::read_checked(project, &project.join(name))
    })
}

/// Keep `files`, a [`Project`]'s, and `tests`, [`instrument_tests`]'s, for
/// the next run of `project`, where they are not what was kept.
pub(crate) fn write(project: &Path, files: Option<&[u8]>, tests: Option<&[u8]>) {
    for (name, data) in [(KEPT, files), (TESTS, tests)] {
        data.into_iter().for_each(|data| {
            crate::fault::aside(|| {
                // fault-site: go-kept.write
                crate::rust_build_cache::write_checked(project, &project.join(name), data);
            });
        });
    }
}

/// A test file to instrument, and where its package writes its evidence.
pub(crate) struct Test<'a> {
    pub(crate) text: &'a str,
    pub(crate) evidence: String,
}

/// The test files the last run instrumented, by the digest of what each was
/// made from.
#[derive(Default, Serialize, Deserialize)]
struct KeptTests {
    kind: String,
    files: BTreeMap<String, GoTestFile>,
}

/// Every test file instrumented, in the order given, and what to keep for the
/// next run where it is not what was kept. A file nobody edited is not parsed
/// again.
pub(crate) fn instrument_tests(
    project: &Path,
    tests: &[Test<'_>],
    serialised: bool,
) -> (
    Vec<Result<GoTestFile, GoInstrumenterError>>,
    Option<Vec<u8>>,
) {
    let kept = read(project, TESTS)
        .and_then(|data| serde_json::from_slice::<KeptTests>(&data).ok())
        .filter(|kept| kept.kind == kind())
        .unwrap_or_default();
    let (names, files): (Vec<_>, Vec<_>) =
        crate::threads::parallel_map_up_to(tests, tests.len(), |test| {
            let mut digest = Sha256::new();
            digest.update([u8::from(serialised)]);
            digest.update((test.evidence.len() as u64).to_le_bytes());
            digest.update(test.evidence.as_bytes());
            digest.update(test.text.as_bytes());
            let name = format!("{:x}", digest.finalize());
            let file = kept.files.get(&name).cloned().map_or_else(
                || instrument_test_file(test.text, RUNTIME_ALIAS, &test.evidence, serialised),
                Ok,
            );
            (name, file)
        })
        .into_iter()
        .unzip();
    let now = names
        .into_iter()
        .zip(&files)
        .filter_map(|(name, file)| Some((name, file.as_ref().ok()?.clone())))
        .collect::<BTreeMap<_, _>>();
    let keep = (!now.keys().eq(kept.files.keys())).then(|| {
        serde_json::to_vec(&KeptTests {
            kind: kind(),
            files: now,
        })
        .expect("plain data serializes")
    });
    (files, keep)
}

/// What the last run kept, and the files edited since instrumented again: what
/// a run can do before its copy is made.
#[derive(Default)]
pub(crate) struct Ahead {
    kept: Option<Kept>,
    /// Each with the digest of what it was made from.
    edited: HashMap<String, (String, Draft)>,
}

impl Ahead {
    /// Of `project`, where the last run kept its files and a next run will
    /// read them, whose `sources` they were.
    pub(crate) fn of(project: &Path, sources: &[Source<'_>]) -> Self {
        let Some(kept) = Kept::read(project) else {
            return Self::default();
        };
        // One the last run did not have may not be a file to measure.
        let known = sources
            .iter()
            .filter_map(|source| Some((source, &kept.files.get(source.file)?.1)))
            .collect::<Vec<_>>();
        let edited = crate::threads::parallel_map_up_to(&known, known.len(), |(source, last)| {
            let from = made_from(source);
            let draft = Draft::of(source, &from, Some(last), None);
            (source.file.to_owned(), (from, draft))
        });
        Self {
            edited: edited.into_iter().collect(),
            kept: Some(kept),
        }
    }
}

/// Every source instrumented. `ahead` is what the last run kept, for a run
/// that keeps its own for the next; `facts` what the type checker knows of
/// each file, for a run that lists its mutants, which keeps nothing.
pub(crate) fn instrument(
    sources: &[Source<'_>],
    ahead: Option<Ahead>,
    facts: Option<&HashMap<String, HashMap<usize, SiteFacts>>>,
) -> Project {
    let ahead = ahead.filter(|_| facts.is_none());
    let keep = ahead.is_some();
    ahead
        .filter(|ahead| ahead.kept.is_some())
        .and_then(|ahead| place(sources, ahead, true, facts))
        .unwrap_or_else(|| {
            place(sources, Ahead::default(), keep, facts)
                .expect("tables of its own hold every file")
        })
}

enum Draft {
    /// As kept.
    Same,
    /// Instrumented again, in its place.
    InPlace(Box<Instrumented>),
    /// Its place is to be found, for what this used.
    New(tree_sitter::Tree, Sizes),
    Unparsed(String),
}

impl Draft {
    /// Of `source`, whose digest is `from`, and which was `last` in the last
    /// run.
    fn of(
        source: &Source<'_>,
        from: &str,
        last: Option<&Instrumented>,
        facts: Option<&HashMap<String, HashMap<usize, SiteFacts>>>,
    ) -> Self {
        if last.is_some_and(|last| last.from == from) {
            return Self::Same;
        }
        let tree = match crate::go_instrumenter::parse(source.text) {
            Ok(tree) => tree,
            Err(error) => return Self::Unparsed(error.to_string()),
        };
        let start = last.map_or_else(Sizes::default, |last| last.start);
        let instrumented = Instrumented::at(source, &tree, start, facts);
        match last.filter(|last| last.room.holds(instrumented.room)) {
            Some(last) => Self::InPlace(Box::new(Instrumented {
                room: last.room,
                ..instrumented
            })),
            None => Self::New(tree, instrumented.room),
        }
    }
}

/// `None` where the files no longer fit the tables kept: numbered afresh, the
/// slots of files that are gone are given back.
fn place(
    sources: &[Source<'_>],
    Ahead { kept, edited }: Ahead,
    read_again: bool,
    facts: Option<&HashMap<String, HashMap<usize, SiteFacts>>>,
) -> Option<Project> {
    let known = |file: &str| Some(&kept.as_ref()?.files.get(file)?.1);
    let edited = std::sync::Mutex::new(edited);
    let drafts = crate::threads::parallel_map_up_to(sources, sources.len(), |source| {
        let from = made_from(source);
        let ahead = edited
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(source.file);
        match ahead {
            Some((made_from, draft)) if made_from == from => draft,
            _ => Draft::of(source, &from, known(source.file), facts),
        }
    });
    let mut end = sources
        .iter()
        .filter_map(|source| known(source.file))
        .map(Instrumented::end)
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
            Draft::New(tree, _) => Some(Instrumented {
                room: *room,
                ..Instrumented::at(source, tree, *start, facts)
            }),
            _ => None,
        },
    );
    let (data, mut last) = kept.map_or_else(Default::default, |kept| (kept.data, kept.files));
    let mut changed = false;
    let mut lines = read_again.then(|| {
        let header = Header {
            kind: kind(),
            sizes,
        };
        let mut lines = serde_json::to_vec(&header).expect("plain data serializes");
        lines.push(b'\n');
        lines
    });
    let files = placed
        .into_iter()
        .zip(numbered)
        .zip(sources)
        .map(|(((draft, ..), numbered), source)| {
            let kept = last.remove(source.file);
            let instrumented = match (draft, numbered) {
                (Draft::Unparsed(error), _) => {
                    changed |= kept.is_some();
                    return Err(error);
                }
                (Draft::InPlace(instrumented), _) => *instrumented,
                (_, Some(instrumented)) => instrumented,
                _ => {
                    let (line, instrumented) = kept.expect("a file as kept was kept");
                    lines.iter_mut().for_each(|lines| {
                        lines.extend_from_slice(&data[line.clone()]);
                    });
                    return Ok(instrumented);
                }
            };
            changed = true;
            lines.iter_mut().for_each(|lines| {
                serde_json::to_writer(&mut *lines, &(source.file, &instrumented))
                    .expect("plain data serializes");
                lines.push(b'\n');
            });
            Ok(instrumented)
        })
        .collect();
    Some(Project {
        files,
        sizes,
        // A file that is gone leaves its line, and its place, to be dropped.
        keep: lines.filter(|_| changed || !last.is_empty()),
    })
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
        let project = instrument(&sources, root.map(|root| Ahead::of(root, &sources)), None);
        root.zip(project.keep.as_deref())
            .into_iter()
            .for_each(|(root, data)| write(root, Some(data), None));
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
        assert_eq!(after.unwrap().start, before.unwrap().start);
        assert_eq!(after.unwrap().decision_widths, [2, 2]);
        // More than fits moves to the end, and the others stay.
        let four = text(4);
        let moved = run(Some(&root), &[("a.go", &four), ("b.go", &one)]);
        assert_eq!(texts(&moved)[1], texts(&first)[1]);
        assert_ne!(moved.files[0].as_ref().unwrap().start, Sizes::default());
        // More than the tables hold numbers every file afresh.
        let grown = run(Some(&root), &[("a.go", &much), ("b.go", &one)]);
        assert!(grown.sizes.probes > first.sizes.probes);
        assert_eq!(grown.files[0].as_ref().unwrap().start, Sizes::default());
        // A file that is gone, or no longer parses, is not kept.
        let gone = run(Some(&root), &[("b.go", &one)]);
        assert!(gone.keep.is_some());
        assert!(run(Some(&root), &[("b.go", &one)]).keep.is_none());
        let broken = run(Some(&root), &[("b.go", "func {")]);
        assert!(broken.files[0].is_err() && broken.keep.is_some());
        let fixed = run(Some(&root), &[("b.go", &one)]);
        assert_eq!(fixed.files[0].as_ref().unwrap().start, Sizes::default());
    }

    /// What was instrumented before the copy was made is taken for the file as
    /// the copy has it, and for no other.
    #[test]
    fn a_file_instrumented_ahead_is_the_copys_or_is_instrumented_again() {
        let root = project("ahead");
        let (one, two, four) = (text(1), text(2), text(4));
        let of = |text| {
            [Source {
                file: "a.go",
                text,
                language: 22,
            }]
        };
        run(Some(&root), &[("a.go", &one)]);
        let files = |ahead, text| instrument(&of(text), Some(ahead), None).files;
        for edited in [&two, &four, "func {"] {
            let ahead = || Ahead::of(&root, &of(edited));
            assert_eq!(ahead().edited.len(), 1);
            let late = Ahead::of(&root, &[]);
            assert!(late.edited.is_empty());
            assert_eq!(files(ahead(), edited), files(late, edited));
            // The project changed between the two.
            assert_eq!(files(ahead(), &one), files(Ahead::of(&root, &[]), &one));
        }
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
        let keep = |data: &[u8]| write(&root, Some(data), None);
        let again = || instrument(&older, Some(Ahead::of(&root, &older)), None).keep;
        keep(&again().unwrap());
        assert!(again().is_none());
        assert!(run(Some(&root), &[("a.go", &one)]).keep.is_some());
        let kept = Kept::read(&root).unwrap();
        let line = String::from_utf8(kept.data.clone()).unwrap();
        keep(line.replacen(&kind(), "another", 1).as_bytes());
        assert!(Kept::read(&root).is_none());
        for damaged in ["", "{", &format!("{line}{{\n")] {
            keep(damaged.as_bytes());
            assert!(Kept::read(&root).is_none(), "{damaged}");
        }
        assert!(run(Some(&root), &[("a.go", &one)]).keep.is_some());
    }

    /// A test file is kept for the same text, evidence and attribution alone.
    #[test]
    fn a_test_file_is_instrumented_again_only_where_it_changed() {
        let root = project("tests");
        let text = |name: &str| {
            format!("package p\n\nimport \"testing\"\n\nfunc {name}(t *testing.T) {{}}\n")
        };
        let (one, two) = (text("TestOne"), text("TestTwo"));
        let run = |texts: &[&str], evidence: &str, serialised| {
            let tests = texts
                .iter()
                .map(|text| Test {
                    text,
                    evidence: evidence.to_owned(),
                })
                .collect::<Vec<_>>();
            let (files, keep) = instrument_tests(&root, &tests, serialised);
            write(&root, None, keep.as_deref());
            for (test, file) in tests.iter().zip(&files) {
                let fresh = instrument_test_file(test.text, RUNTIME_ALIAS, evidence, serialised);
                assert_eq!(file.as_ref().ok(), fresh.as_ref().ok());
            }
            keep.is_some()
        };
        assert!(run(&[&one, &two], "/a", false));
        assert!(!run(&[&one, &two], "/a", false));
        assert!(run(&[&one, &two], "/b", false));
        assert!(run(&[&one, &two], "/b", true));
        // An edited file, one that is gone and one that no longer parses.
        assert!(run(&[&one, &one], "/b", true));
        assert!(run(&["func {"], "/b", true));
        // Another Supercov's, and what is not a list of files.
        assert!(run(&[&one], "/b", true));
        let data = String::from_utf8(read(&root, TESTS).unwrap()).unwrap();
        for damaged in [&data.replacen(&kind(), "another", 1), "{"] {
            write(&root, None, Some(damaged.as_bytes()));
            assert!(run(&[&one], "/b", true), "{damaged}");
        }
    }
}
