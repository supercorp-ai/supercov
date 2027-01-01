//! C# mutants: those Stryker.NET (pinned at 5.2.0, its Standard level) would
//! make of what a run measured.
//!
//! Which changes there are to make is asked of the compiler, as only that
//! knows what a `+` joins or whether a value can be null
//! (`runtime/csharp/compiler/Mutants.cs`). It is given what the run's build
//! asked of it, so nothing is built: a run asked for its mutants lists them
//! as it ends, and any other when they are asked for, from the copy it left.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::csharp_map::{Build, Places, Span, Text, read_maps};
use crate::csharp_run::STATE;
use crate::csharp_tools::Service;
use crate::evidence_archive::EvidenceArchiveEntry;
use crate::fault_fs as fs;
use crate::mutant_list::{
    BranchLink, BranchRole, CandidateMutant, ListedMutants, MutantOperator, MutantsFile,
};

/// The language name a list gives C# files.
pub const CSHARP: &str = "csharp";

/// The mutant set every C# report names.
pub const MUTANT_SET: &str = "stryker-net@5.2.0";

/// Each file's points, as a run's manifest has them.
type Points = BTreeMap<String, BTreeSet<String>>;

type Mutants = BTreeMap<String, Vec<CandidateMutant>>;

/// A mutant as the compiler lists it.
#[derive(Debug, Deserialize)]
struct Found {
    start: usize,
    end: usize,
    start_line: u32,
    start_column: u32,
    end_line: u32,
    end_column: u32,
    mutator: String,
    replacement: String,
    /// It is in what sets a type up, which runs once.
    is_static: bool,
    /// It is in a query, which runs when what it finds is asked for.
    deferred: bool,
    operator_start: usize,
    operator_end: usize,
}

impl Found {
    /// What makes it the same mutant in a build for another framework.
    fn key(&self) -> (usize, std::cmp::Reverse<usize>, String, String) {
        let (mutator, replacement) = (self.mutator.clone(), self.replacement.clone());
        (
            self.start,
            std::cmp::Reverse(self.end),
            mutator,
            replacement,
        )
    }

    fn candidate(self, text: &Text, points: &[Vec<(String, Span)>; 2]) -> CandidateMutant {
        let [functions, statements] = points;
        let mutant = (self.start, self.end);
        let function = innermost(functions, mutant);
        // A statement around the function it is in ran as that was made, and
        // not each time it ran.
        let statement = innermost(statements, mutant);
        let statement = statement.filter(|(_, span)| {
            let around = function.map(|(_, function)| holds(*function, *span));
            around.unwrap_or(true)
        });
        // A block ran where the first statement in it did, and not where the
        // `if` it belongs to did.
        let within = statements
            .iter()
            .filter(|(_, span)| holds(mutant, *span) && innermost(functions, *span) == function);
        let first = within.min_by_key(|(_, span)| (span.0, std::cmp::Reverse(span.1)));
        let first = first.filter(|_| self.mutator == "BlockStatement");
        let statement = first.or(statement);
        let id = |point: Option<&(String, Span)>| {
            let point = point.filter(|_| !self.deferred);
            point.map(|(id, _)| id.clone())
        };
        let operator = (self.operator_start, self.operator_end);
        let has_operator = operator.0 < operator.1;
        CandidateMutant {
            id: String::new(),
            mutator: self.mutator,
            replacement: self.replacement,
            start: (self.start_line, self.start_column),
            end: (self.end_line, self.end_column),
            original: text.between(mutant).to_owned(),
            operator: has_operator.then(|| MutantOperator {
                text: text.between(operator).to_owned(),
                at: text.byte(operator.0) - text.byte(mutant.0),
            }),
            value_used: false,
            effects: false,
            statement: id(statement),
            function: id(function),
            statement_inside: !self.deferred,
            decision: None,
            branch: None,
            chain: None,
            compare: None,
            probe: None,
            arrow: None,
            equivalent: None,
            untestable: None,
            reads: None,
            used_in: None,
            is_static: self.is_static,
            unplaceable: None,
            log_only: false,
        }
    }
}

fn holds(outer: Span, inner: Span) -> bool {
    outer.0 <= inner.0 && inner.1 <= outer.1
}

fn innermost(points: &[(String, Span)], at: Span) -> Option<&(String, Span)> {
    let around = points.iter().filter(|(_, span)| holds(*span, at));
    around.min_by_key(|(_, span)| span.1 - span.0)
}

/// Notes in a copy which maps its builds left, for its mutants to be listed
/// later.
pub(crate) fn note_maps(copy: &Path, builds: &[Build]) -> std::io::Result<()> {
    let maps = builds.iter();
    let maps = maps.map(|build| format!("{}\n{}\n", build.map.display(), build.output.display()));
    // More projects are built faster side by side, and so are tests run.
    let tests = builds.iter().filter(|build| build.tests).count();
    let is_small = builds.len() <= 4 && tests == 1;
    fs::write(copy.join(STATE).join("maps"), maps.collect::<String>())
        .and_then(|()| fs::write(copy.join(STATE).join("small"), is_small.to_string()))
}

/// Whether the last build there was of a few projects, one of them tests.
pub(crate) fn was_small(copy: &Path) -> bool {
    fs::read_to_string(copy.join(STATE).join("small")).is_ok_and(|small| small == "true")
}

/// The builds that `note_maps` noted.
pub(crate) fn noted_builds(copy: &Path) -> Result<Vec<Build>, String> {
    let maps = fs::read_to_string(copy.join(STATE).join("maps")).unwrap_or_default();
    let maps = maps.lines().map(PathBuf::from).collect::<Vec<_>>();
    let maps = maps.as_chunks::<2>().0.iter();
    let maps = maps.map(|[map, output]| (map.clone(), output.clone()));
    read_maps(&maps.collect::<Vec<_>>())
}

/// The mutants of the files in `recorded`, from the builds of the copy at
/// `copy`: of each build whose code is the run's, each mutant once. A file no
/// build has as the run had it is left out.
pub(crate) fn list(
    service: &Service,
    copy: &Path,
    builds: &[Build],
    recorded: &Points,
) -> Result<Mutants, String> {
    let files = recorded.keys().cloned().collect::<Vec<_>>();
    let places = Places::new(copy, &files);
    // Of each build, the files that are the run's.
    let own = builds.iter().map(|build| {
        let files = build.files.iter().filter_map(|built| {
            let file = places.source(&built.path)?;
            let points = built.points(file);
            let mut ids = points.iter().flatten().map(|(id, _)| id);
            let is_own = ids.all(|id| recorded[file].contains(id));
            let fallbacks = built.fallbacks(file, &recorded[file]);
            is_own.then_some((built.path.as_str(), (file, points, fallbacks)))
        });
        (build, files.collect::<BTreeMap<_, _>>())
    });
    let own = own.filter(|(_, files)| !files.is_empty());
    let own = own.collect::<Vec<_>>();
    let listed = crate::threads::parallel_map(&own, |(build, _)| {
        let to = build.map.with_extension("mutants.json");
        let work = ["mutants".to_owned(), to.display().to_string()];
        let said = |why: String| format!("{}: its mutants: {why}", build.project);
        service.again(&build.map, &work).map_err(said)?;
        // fault-site: csharp-mutants.list
        let listed = fs::read(&to);
        let _ = fs::remove_file(&to);
        let listed = listed.and_then(|bytes| {
            serde_json::from_slice::<BTreeMap<String, Vec<Found>>>(&bytes).map_err(Into::into)
        });
        listed.map_err(|error| said(error.to_string()))
    });
    let mut mutants = BTreeMap::<&str, (Text, BTreeMap<_, CandidateMutant>)>::new();
    for ((_, own), listed) in own.iter().zip(listed) {
        for (path, found) in listed? {
            let Some((file, points, fallbacks)) = own.get(path.as_str()) else {
                continue;
            };
            if !mutants.contains_key(file) {
                // fault-site: csharp-mutants.list.source
                let bytes = fs::read(copy.join(file));
                let bytes = bytes.map_err(|error| format!("{file}: {error}"))?;
                mutants.insert(file, (Text::read(&bytes), BTreeMap::new()));
            }
            let (text, known) = mutants.get_mut(file).expect("just put there");
            for found in found {
                let fallback = innermost(fallbacks, (found.start, found.end));
                let branch = fallback.map(|(id, _)| BranchLink {
                    id: id.clone(),
                    role: BranchRole::Right,
                    operator: "??".into(),
                });
                let candidate = known.entry(found.key()).or_insert_with(|| {
                    let mut candidate = found.candidate(text, points);
                    candidate.branch = branch.clone();
                    candidate
                });
                // A build for another framework may lack the same probe.
                if candidate.branch != branch {
                    candidate.branch = None;
                }
            }
        }
    }
    let mutants = mutants.into_iter();
    let mutants = mutants.map(|(file, (_, known))| (file.to_owned(), known.into_values()));
    Ok(mutants
        .map(|(file, known)| (file, known.collect()))
        .collect())
}

/// A run's list as its archive has it.
pub(crate) fn entry(mut mutants: Mutants) -> EvidenceArchiveEntry {
    mutants.retain(|_, listed| !listed.is_empty());
    let listed = MutantsFile::listed(CSHARP, MUTANT_SET, mutants);
    EvidenceArchiveEntry {
        path: "mutants.json".into(),
        contents: serde_json::to_vec(&listed).expect("plain data serializes"),
    }
}

/// The mutants of the files in `recorded` that one of the project's copies
/// still has as the run measured them, and as the project has them now.
fn listed_in(root: &Path, copy: &Path, recorded: &Points) -> Result<Mutants, String> {
    let stamp = fs::read_to_string(copy.join(STATE).join("stamp")).unwrap_or_default();
    if !stamp.starts_with(&crate::csharp_tools::version()) {
        return Ok(Mutants::new());
    }
    let is_the_same = |file: &str| {
        let [ours, theirs] = [root, copy].map(|place| fs::read(place.join(file)));
        ours.is_ok_and(|ours| theirs.is_ok_and(|theirs| ours == theirs))
    };
    let recorded = recorded.iter().filter(|(file, _)| is_the_same(file));
    let recorded = recorded.map(|(file, points)| (file.clone(), points.clone()));
    let recorded = recorded.collect::<Points>();
    if recorded.is_empty() {
        return Ok(Mutants::new());
    }
    let builds = noted_builds(copy)?;
    let run = crate::csharp_tools::own_directory(root)?;
    let listed = Service::start(root, copy, &run)
        .and_then(|service| list(&service, copy, &builds, &recorded));
    let _ = fs::remove_dir_all(&run);
    listed
}

/// A run's C# mutants listed after it: of each file in `recorded` that is as
/// the run measured it.
pub(crate) fn list_mutants(root: &Path, recorded: &Points) -> ListedMutants {
    let mut left = recorded.clone();
    let mut mutants = Mutants::new();
    for copy in crate::workspace::copies(root) {
        // As the builds noted it.
        let copy = crate::csharp_tools::joined_one_way(&copy);
        // One that cannot be read is no copy of the run's.
        let listed = listed_in(root, &copy, &left).unwrap_or_default();
        left.retain(|file, _| !listed.contains_key(file));
        mutants.extend(listed);
    }
    mutants.retain(|_, listed| !listed.is_empty());
    ListedMutants {
        mutants: MutantsFile::listed(CSHARP, MUTANT_SET, mutants),
        changed: left.into_keys().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_that_is_gone_has_every_file_changed() {
        let recorded = Points::from([("A.cs".to_owned(), Default::default())]);
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let listed = list_mutants(&gone, &recorded);
        assert_eq!(listed.changed, ["A.cs"]);
    }

    #[test]
    fn a_block_ran_where_its_first_statement_did() {
        let source = "int F(int n) { if (n > 0) { Run(() => { Go(); }); return 1; } if (n < 0) { } return 0; }";
        let at = |code: &str| {
            let start = source.find(code).unwrap();
            (start, start + code.len())
        };
        let named = |codes: &[&str]| {
            let points = codes.iter().map(|code| ((*code).to_owned(), at(code)));
            points.collect::<Vec<_>>()
        };
        let whole = "{ if (n > 0) { Run(() => { Go(); }); return 1; } if (n < 0) { } return 0; }";
        let positive = "{ Run(() => { Go(); }); return 1; }";
        let outer = format!("if (n > 0) {positive}");
        let points = [
            named(&[source, "() => { Go(); }"]),
            named(&[
                &outer,
                "Go();",
                "Run(() => { Go(); });",
                "return 1;",
                "if (n < 0) { }",
                "return 0;",
            ]),
        ];
        let statement = |code: &str, mutator: &str| {
            let (start, end) = at(code);
            let found = Found {
                start,
                end,
                start_line: 1,
                start_column: 1,
                end_line: 1,
                end_column: 1,
                mutator: mutator.into(),
                replacement: "{}".into(),
                is_static: false,
                deferred: false,
                operator_start: 0,
                operator_end: 0,
            };
            let text = Text::read(source.as_bytes());
            found.candidate(&text, &points).statement.unwrap()
        };
        for (code, mutator, expected) in [
            (whole, "BlockStatement", &*outer),
            (positive, "BlockStatement", "Run(() => { Go(); });"),
            ("{ Go(); }", "BlockStatement", "Go();"),
            // Nothing in it says that it ran.
            ("{ }", "BlockStatement", "if (n < 0) { }"),
            (positive, "ArithmeticOperator", &*outer),
        ] {
            assert_eq!(statement(code, mutator), expected, "{code}");
        }
    }
}
