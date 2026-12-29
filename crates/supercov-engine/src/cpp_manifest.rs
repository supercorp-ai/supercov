//! What a C or C++ run is measured against, once it was built.
//!
//! Only a build says which files are part of a program and which of their
//! `#if`s a compiler kept, so what there is to cover is known after the tests
//! ran: what no compiler read is not the tests' to reach.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::coverage_report::{CoverageManifest, PointMeta};
use crate::cpp_compiler::Compiled;
use crate::cpp_instrumenter::{CppFile, CppLimitation};
use crate::cpp_project::{Dropped, PreparedCppProject, State};
use crate::fault_fs as fs;
use crate::go_instrumenter::{GoProbe, GoProbeTarget, stable_obligation_id};
use crate::interned::FastMap;
use crate::source_discovery::{ExplicitSourceRoots, automatic_scope};

/// A run's obligations, and what each number of the run's proves of them.
#[derive(Debug)]
pub(crate) struct Measured {
    pub(crate) manifest: CoverageManifest,
    pub(crate) probes: BTreeMap<u64, GoProbe>,
    pub(crate) widths: Vec<u8>,
    /// The probes each number proves.
    pub(crate) proven: FastMap<u32, Vec<u32>>,
    /// The decision and the vector of each number that is a way through one.
    pub(crate) ways: FastMap<u32, (u32, u64)>,
    /// How many files a compiler read.
    pub(crate) files: usize,
}

/// What a compiler is known to have done with a part of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Compiled,
    LeftOut,
    /// Nothing says, and none of it ran.
    Unknown,
    /// The compiler refused what would say so, and none of it ran.
    Refused,
}

/// What compilers wrote down of the objects that are there now.
pub(crate) fn compiled(state: &State) -> Vec<Compiled> {
    // fault-site: cpp-manifest.compiled
    let entries = fs::read_dir(state.marks()).into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path()).collect::<Vec<_>>();
    let read = crate::threads::parallel_map(&paths, |path| {
        let text = fs::read(path).unwrap_or_default();
        let compiled = serde_json::from_slice::<Compiled>(&text).ok();
        compiled.filter(|compiled| compiled.object.exists())
    });
    read.into_iter().flatten().collect()
}

/// The innermost region that holds two, whose outer ones come before them.
fn around_both(file: &CppFile, mut one: usize, mut other: usize) -> usize {
    while one != other {
        let inner = one.max(other);
        let outer = file.regions[inner].outer.unwrap_or_default();
        (one, other) = (one.min(other), outer);
    }
    one
}

/// The fate of each region of `file`: `marks` is what was compiled of it, and
/// `ran` says of a number whether it was written.
fn fates(
    file: &CppFile,
    marks: &BTreeSet<u32>,
    refused: &BTreeSet<u32>,
    ran: impl Fn(u32) -> bool,
) -> Vec<Fate> {
    let mut reached = vec![false; file.regions.len()];
    let points = file
        .points
        .iter()
        .map(|point| (point.region, &point.numbers));
    let arms = file.branches.iter().flat_map(|branch| &branch.arms);
    let arms = arms.map(|arm| (arm.region, &arm.numbers));
    // The first statement in an `#if` may be known by the number of the one
    // before it: a number is only of the region that holds all it is for.
    let mut homes = BTreeMap::<u32, usize>::new();
    for (region, numbers) in points.chain(arms) {
        for number in numbers {
            let home = homes.entry(*number).or_insert(region);
            *home = around_both(file, *home, region);
        }
    }
    for (number, home) in homes {
        reached[home] |= ran(number);
    }
    // What runs was compiled, and so was what is around it.
    (0..reached.len()).rev().for_each(|region| {
        if let Some(outer) = file.regions[region].outer.filter(|_| reached[region]) {
            reached[outer] = true;
        }
    });
    let mut fates = Vec::with_capacity(file.regions.len());
    file.regions
        .iter()
        .zip(reached)
        .for_each(|(region, reached)| {
            let outer = region.outer.map(|outer: usize| fates[outer]);
            fates.push(match outer {
                _ if reached => Fate::Compiled,
                Some(Fate::LeftOut) => Fate::LeftOut,
                _ if region.marked && marks.contains(&region.number) => Fate::Compiled,
                _ if region.marked && refused.contains(&region.number) => Fate::Refused,
                _ if region.marked => Fate::LeftOut,
                _ => Fate::Unknown,
            });
        });
    fates
}

struct Builder<'a> {
    out: Measured,
    first: u32,
    /// Whether some object holds the file without probes: what did not write
    /// its number may have run there.
    unseen: bool,
    ran: &'a BTreeSet<u32>,
}

impl Builder<'_> {
    fn probe(&mut self, target: GoProbeTarget, numbers: &[u32]) {
        let id = self.out.probes.len() as u64;
        self.out.probes.insert(
            id,
            GoProbe {
                id,
                target,
                at: 0,
                by: Vec::new(),
            },
        );
        for number in numbers {
            let proven = self.out.proven.entry(self.first + number);
            proven.or_default().push(id as u32);
        }
    }

    /// Something of a file that is there and cannot be measured.
    fn limitation(&mut self, meta: &PointMeta, kind: &str, reason: &str, blocking: bool) {
        let mut value = json!({
            "id": format!("{}:{kind}", meta.id),
            "kind": kind,
            "file": meta.file,
            "source": meta.source,
            "line": meta.line,
            "column": meta.column,
            "reason": reason,
        });
        if !blocking {
            value["blocking"] = false.into();
        }
        self.out.manifest.limitations.push(value);
    }

    /// Whether none of `numbers` says what became of what they are for.
    fn unsaid(&self, numbers: &[u32]) -> bool {
        let mut written = numbers.iter().map(|number| self.first + number);
        numbers.is_empty() || self.unseen && !written.any(|number| self.ran.contains(&number))
    }

    fn file(&mut self, file: CppFile, fates: &[Fate], dropped: &BTreeSet<u32>) {
        let kept = |numbers: &[u32]| {
            let kept = numbers.iter().filter(|number| !dropped.contains(number));
            kept.copied().collect::<Vec<_>>()
        };
        let none = |numbers: &[u32], kept: &[u32]| !numbers.is_empty() && kept.is_empty();
        let mut unknown = None::<(PointMeta, usize)>;
        let mut refused = None::<(PointMeta, usize)>;
        let count = |first: &mut Option<(PointMeta, usize)>, meta: PointMeta| {
            first.get_or_insert((meta, 0)).1 += 1;
        };
        for point in file.points {
            if fates[point.region] == Fate::LeftOut {
                continue;
            }
            let numbers = kept(&point.numbers);
            if fates[point.region] == Fate::Unknown {
                count(&mut unknown, point.meta.clone());
            } else if fates[point.region] == Fate::Refused || none(&point.numbers, &numbers) {
                count(&mut refused, point.meta.clone());
            }
            if fates[point.region] != Fate::Compiled || self.unsaid(&numbers) {
                self.out.manifest.unmeasured.push(point.meta.id.clone());
            }
            let id = point.meta.id.clone();
            let target = match point.meta.kind {
                crate::coverage_analysis::PointKind::Function => GoProbeTarget::Function { id },
                _ => GoProbeTarget::Statement { id },
            };
            self.probe(target, &numbers);
            self.out.manifest.points.push(point.meta);
        }
        for decision in file.decisions {
            if fates[decision.region] == Fate::LeftOut {
                continue;
            }
            let index = self.out.widths.len() as u32;
            self.out.widths.push(decision.meta.conditions.len() as u8);
            let unknown = fates[decision.region] != Fate::Compiled || self.unseen;
            if unknown || dropped.contains(&decision.first) {
                self.out.manifest.unmeasured.push(decision.meta.id.clone());
            } else {
                let ways = (self.first + decision.first..).zip(decision.vectors);
                let ways = ways.map(|(number, vector)| (number, (index, vector)));
                self.out.ways.extend(ways);
            }
            self.out.manifest.decisions.push(decision.meta);
        }
        for mut branch in file.branches {
            let mut alternatives = Vec::new();
            let arms = branch.meta.alternatives.drain(..).zip(branch.arms);
            let arms = arms.filter(|(_, arm)| fates[arm.region] != Fate::LeftOut);
            arms.for_each(|(alternative, arm)| {
                let numbers = kept(&arm.numbers);
                if fates[arm.region] != Fate::Compiled || self.unsaid(&numbers) {
                    self.out.manifest.unmeasured.push(alternative.id.clone());
                }
                let target = GoProbeTarget::Alternative {
                    branch: branch.meta.id.clone(),
                    alternative: alternative.id.clone(),
                };
                self.probe(target, &numbers);
                alternatives.push(alternative);
            });
            if !alternatives.is_empty() {
                branch.meta.alternatives = alternatives;
                self.out.manifest.branches.push(branch.meta);
            }
        }
        for CppLimitation { value, region } in file.limitations {
            if fates[region] == Fate::Compiled {
                self.out.manifest.limitations.push(value);
            }
        }
        if let Some((meta, count)) = unknown {
            let reason = format!(
                "nothing says whether a compiler kept {count} statement(s) or function(s) here, and none of them ran: they are in a part of the file that an `#if` decides on"
            );
            self.limitation(&meta, "not-known-to-be-compiled", &reason, false);
        }
        if let Some((meta, count)) = refused {
            let reason = format!(
                "the compiler refuses a probe in {count} statement(s) or function(s) of this file, this one first, so it is not known whether they ran"
            );
            self.limitation(&meta, "probe-refused", &reason, true);
        }
    }
}

const UNREAD: &str = "not compiled in this run";
const EMPTY: &str = "nothing in it runs";

/// A file that some object could only be compiled from as its author wrote
/// it, or that every one was (`whole`).
fn plain_limitation(source: &str, whole: bool) -> Value {
    let mut value = json!({
        "id": stable_obligation_id("cpp", source, "compiled-without-probes", 0, 0),
        "kind": "compiled-without-probes",
        "file": source,
        "source": source,
        "line": 1,
        "column": 1,
        "reason": "the compiler refused this file with probes in it, or one that includes it, so that was compiled as it is and what it runs is not recorded",
    });
    if whole {
        value["wholeFile"] = true.into();
    }
    value
}

/// The dropped numbers of `file`, those of a whole decision for its first.
fn without(file: &CppFile, dropped: Option<&BTreeSet<u32>>) -> BTreeSet<u32> {
    let mut without = dropped.cloned().unwrap_or_default();
    for decision in &file.decisions {
        if without.contains(&decision.first) {
            without.extend(decision.first..decision.first + decision.vectors.len() as u32);
        }
    }
    without
}

/// What the run is measured against: `ran` holds every number written.
pub(crate) fn measure(
    project: &mut PreparedCppProject,
    compiled: &[Compiled],
    dropped: &Dropped,
    ran: &BTreeSet<u32>,
    roots: Option<&ExplicitSourceRoots>,
) -> Result<Measured, String> {
    let mut marks = BTreeMap::<&str, BTreeSet<u32>>::new();
    for (file, (digest, numbers)) in compiled.iter().flat_map(|object| &object.files) {
        if project.digests.get(file) == Some(digest) {
            marks.entry(file).or_default().extend(numbers);
        }
    }
    let mut builder = Builder {
        out: Measured {
            manifest: CoverageManifest {
                metrics: None,
                decisions: Vec::new(),
                points: Vec::new(),
                branches: Vec::new(),
                limitations: Vec::new(),
                unmeasured: Vec::new(),
                scope: None,
                assertion_sites: Vec::new(),
                probe_tables: BTreeMap::new(),
            },
            probes: BTreeMap::new(),
            widths: Vec::new(),
            proven: FastMap::default(),
            ways: FastMap::default(),
            files: 0,
        },
        first: 0,
        unseen: false,
        ran,
    };
    let plain = compiled.iter().flat_map(|object| &object.plain);
    let plain = plain.map(String::as_str).collect::<BTreeSet<_>>();
    let none = BTreeSet::new();
    let mut read = Vec::new();
    let mut unread = Vec::new();
    let planned = std::mem::take(&mut project.planned).into_iter();
    planned.for_each(|(path, first, file)| {
        let numbers = marks.get(path.as_str()).unwrap_or(&none);
        let refused = dropped.get(&path);
        let refused = refused.filter(|(digest, _)| project.digests.get(&path) == Some(digest));
        let refused = without(&file, refused.map(|(_, numbers)| numbers));
        let mut fates = fates(&file, numbers, &refused, |number| {
            ran.contains(&(first + number))
        });
        let reached = fates.contains(&Fate::Compiled);
        builder.unseen = plain.contains(path.as_str());
        if builder.unseen {
            let limitation = plain_limitation(&path, !reached);
            builder.out.manifest.limitations.push(limitation);
            if !reached {
                fates.fill(Fate::Compiled);
            }
        }
        // Of a file whose whole is not known nothing is, unless some ran.
        if !fates.contains(&Fate::Compiled) && !fates.contains(&Fate::Refused) {
            // A file of declarations leaves no mark.
            let empty = file.points.is_empty();
            unread.push((path, if empty { EMPTY } else { UNREAD }));
            return;
        }
        builder.first = first;
        builder.file(file, &fates, &refused);
        read.push(path);
    });
    let mut out = builder.out;
    out.files = read.len();
    let scope = match roots {
        Some(roots) => {
            let mut excluded = project.files.excluded.clone();
            excluded.extend(unread);
            roots
                .scope(&read, &excluded)
                .map_err(|error| error.to_string())?
        }
        None => automatic_scope(
            read.into_iter()
                .map(|file| (file, "C or C++ source of the build".into())),
            unread
                .into_iter()
                .map(|(file, reason)| (file, reason.to_owned()))
                .chain(
                    project
                        .files
                        .excluded
                        .iter()
                        .map(|(file, reason)| (file.clone(), (*reason).to_owned())),
                ),
        ),
    };
    out.manifest.scope = Some(serde_json::to_value(scope).expect("plain data serializes"));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpp_macros::Macros;
    use crate::cpp_project::CppFiles;

    const SOURCE: &str = "int a(int b) {
    if (b && b > 1) { b = 1; } else { b = 2; }
#ifdef X
    b = 3;
#ifdef Y
    if (b && b < 9) b = 4;
#endif
#endif
    return b;
}
";

    fn planned(source: &str) -> CppFile {
        crate::cpp_instrumenter::instrument(
            "a.c",
            source.as_bytes(),
            false,
            &Macros::default(),
            false,
        )
    }

    /// `a.c` of `file` with its numbers from 10, where the objects have
    /// `marks` of it, `refused` was, and `ran` did.
    fn said(
        file: CppFile,
        marks: &[u32],
        plain: bool,
        refused: &[u32],
        ran: &[u32],
        roots: Option<&ExplicitSourceRoots>,
    ) -> String {
        let of = |digest: &str, numbers: &[u32]| Compiled {
            files: BTreeMap::from([("a.c".to_owned(), (digest.to_owned(), numbers.to_vec()))]),
            plain: if plain {
                vec!["a.c".into()]
            } else {
                Vec::new()
            },
            ..serde_json::from_value(json!({"object": "", "source": "", "files": {}, "plain": []}))
                .unwrap()
        };
        // What was compiled of another text says nothing.
        let compiled = [
            of("now", marks),
            of("before", &(0..200).collect::<Vec<_>>()),
        ];
        let mut project = PreparedCppProject {
            files: CppFiles {
                excluded: vec![("t.c".into(), "test file")],
                ..CppFiles::default()
            },
            planned: vec![("a.c".into(), 10, file)],
            digests: BTreeMap::from([("a.c".to_owned(), "now".to_owned())]),
            rewritten: Vec::new(),
        };
        let refused = ("now".to_owned(), refused.iter().copied().collect());
        let dropped = Dropped::from([("a.c".to_owned(), refused)]);
        let ran = ran.iter().map(|number| number + 10).collect();
        let measured = measure(&mut project, &compiled, &dropped, &ran, roots).unwrap();
        let manifest = measured.manifest;
        let kinds = manifest.limitations.iter();
        let kinds = kinds.map(|limitation| {
            let has = |name: &'static str| {
                if limitation.get(name).is_some() {
                    name
                } else {
                    ""
                }
            };
            let kind = limitation["kind"].as_str().unwrap();
            format!(" {kind} {}{}", has("blocking"), has("wholeFile"))
        });
        let scope = manifest.scope.as_ref().unwrap()["entries"]
            .as_array()
            .unwrap();
        let scope = scope
            .iter()
            .map(|entry| format!(" {}:{}", entry["file"], entry["status"]));
        format!(
            "{} points {} decisions {} branches {} ways {} unmeasured;{};{}",
            manifest.points.len(),
            manifest.decisions.len(),
            manifest.branches.len(),
            measured.ways.len(),
            manifest.unmeasured.len(),
            kinds.collect::<String>(),
            scope.collect::<String>()
        )
        .replace('"', "")
    }

    #[test]
    fn a_part_of_a_file_is_measured_where_it_was_compiled() {
        let file = planned(SOURCE);
        assert_eq!(file.regions.len(), 3);
        let marks = file
            .regions
            .iter()
            .map(|region| region.number)
            .collect::<Vec<_>>();
        let of = |marks: &[u32], refused: &[u32], ran: &[u32]| {
            said(planned(SOURCE), marks, false, refused, ran, None)
        };
        let first = |region: usize| {
            let mut points = file.points.iter().filter(|point| point.region == region);
            points.next_back().unwrap().numbers[0]
        };
        assert_eq!(
            of(&marks, &[], &[]),
            "8 points 2 decisions 2 branches 6 ways 0 unmeasured;; a.c:included t.c:excluded"
        );
        assert_eq!(
            of(&marks[..2], &[], &[]),
            "6 points 1 decisions 1 branches 3 ways 0 unmeasured;; a.c:included t.c:excluded"
        );
        assert_eq!(
            of(&marks[..1], &[], &[]),
            "5 points 1 decisions 1 branches 3 ways 0 unmeasured;; a.c:included t.c:excluded"
        );
        assert_eq!(
            of(&[], &[], &[]),
            "0 points 0 decisions 0 branches 0 ways 0 unmeasured;; a.c:excluded t.c:excluded"
        );
        assert_eq!(
            of(&[], &[], &[first(2)]),
            "8 points 2 decisions 2 branches 6 ways 0 unmeasured;; a.c:included t.c:excluded"
        );
        assert_eq!(
            of(&marks[..1], &[marks[1]], &[]),
            "6 points 1 decisions 1 branches 3 ways 1 unmeasured; probe-refused ; a.c:included t.c:excluded"
        );
        let decision = file.decisions[0].first;
        assert_eq!(
            of(&marks, &[decision], &[]),
            "8 points 2 decisions 2 branches 3 ways 5 unmeasured; probe-refused ; a.c:included t.c:excluded"
        );
        assert_eq!(
            of(&marks, &file.points[1].numbers, &[]),
            "8 points 2 decisions 2 branches 6 ways 5 unmeasured; probe-refused ; a.c:included t.c:excluded"
        );

        // An object without probes may have run what no number says.
        let plain = |ran: &[u32]| said(planned(SOURCE), &[], true, &[], ran, None);
        assert_eq!(
            plain(&[]),
            "8 points 2 decisions 2 branches 0 ways 14 unmeasured; compiled-without-probes wholeFile; a.c:included t.c:excluded"
        );
        assert_eq!(
            plain(&[first(0)]),
            "5 points 1 decisions 1 branches 0 ways 5 unmeasured; compiled-without-probes ; a.c:included t.c:excluded"
        );
        // Nothing says so of a part without a mark.
        let mut unmarked = planned(SOURCE);
        unmarked.regions[1].marked = false;
        unmarked.regions[2].marked = false;
        assert_eq!(
            said(unmarked, &marks[..1], false, &[], &[], None),
            "8 points 2 decisions 2 branches 3 ways 6 unmeasured; not-known-to-be-compiled blocking; a.c:included t.c:excluded"
        );
        assert_eq!(
            said(planned("int a;\n"), &[], false, &[], &[], None),
            "0 points 0 decisions 0 branches 0 ways 0 unmeasured;; a.c:excluded t.c:excluded"
        );
        // Without probes it is known to have been compiled, whatever it holds.
        assert_eq!(
            said(planned("int a;\n"), &[], true, &[], &[], None),
            "0 points 0 decisions 0 branches 0 ways 0 unmeasured; compiled-without-probes wholeFile; a.c:included t.c:excluded"
        );
        assert_eq!(
            of(&[], &marks, &[]),
            "8 points 2 decisions 2 branches 0 ways 14 unmeasured; probe-refused ; a.c:included t.c:excluded"
        );
        assert_eq!(
            said(planned("#define A 1\n"), &[], false, &[], &[], None),
            "0 points 0 decisions 0 branches 0 ways 0 unmeasured;; a.c:excluded t.c:excluded"
        );
    }

    #[test]
    fn named_roots_are_the_scope() {
        let root = std::env::temp_dir().join(format!("supercov-cpp-scope-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let root = crate::workspace::canonicalize_simplified(root).unwrap();
        let named = BTreeMap::from([("SUPERCOV_SOURCE_ROOTS".to_owned(), "src".to_owned())]);
        let roots = ExplicitSourceRoots::from_environment_in(&root, &root, &named).unwrap();
        let file = planned(SOURCE);
        let marks = file
            .regions
            .iter()
            .map(|region| region.number)
            .collect::<Vec<_>>();
        assert_eq!(
            said(file, &marks, false, &[], &[], roots.as_ref()),
            "8 points 2 decisions 2 branches 6 ways 0 unmeasured;; a.c:included"
        );

        // Marks of what is no more, or of nothing.
        let state = State(root.clone());
        assert!(compiled(&state).is_empty());
        std::fs::create_dir_all(state.marks()).unwrap();
        let mark = |object: &std::path::Path| {
            let mark = json!({"object": object, "source": "", "files": {}, "plain": []});
            serde_json::to_vec(&mark).unwrap()
        };
        std::fs::write(state.marks().join("a"), "none").unwrap();
        std::fs::write(state.marks().join("b"), mark(&root.join("gone.o"))).unwrap();
        std::fs::write(state.marks().join("c"), mark(&root.join("src"))).unwrap();
        assert_eq!(compiled(&state).len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
