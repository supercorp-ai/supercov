//! What a build of C# leaves: for each project, and each framework it is
//! built for, what every probe in it stands for.
//!
//! A project that is built for several frameworks is compiled for each, with
//! probes of its own every time. The code is the same, so what a test of one
//! reached is reached, and only the code some test could reach counts: a
//! library built for .NET Standard too, whose tests run on .NET alone, is not
//! half uncovered for that.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{
    BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
};
use crate::csharp_project::{CSharpFiles, TEST};
use crate::fault_fs as fs;
use crate::go_instrumenter::{GoProbe, GoProbeTarget, stable_obligation_id};
use crate::source_discovery::{ExplicitSourceRoots, automatic_scope};

const NOT_BUILT: &str = "not built by the test command";
const NOT_COMPILED: &str = "its project could not be compiled with probes";

/// A project as one build of the run compiled it.
#[derive(Debug, Deserialize)]
pub(crate) struct Build {
    /// The project's file, and the files below, are named as in the copy.
    project: String,
    framework: String,
    assembly: String,
    tests: bool,
    /// Why nothing in it is measured.
    unmeasured: Vec<String>,
    /// Why its tests are not told apart.
    untold: Vec<String>,
    files: Vec<BuiltFile>,
    /// The class, the method, the file and the line of each test.
    cases: Vec<(String, String, String, usize)>,
}

/// Where something is in a file: from which character to which, as C# counts
/// them.
type Span = (usize, usize);

#[derive(Debug, Deserialize)]
struct BuiltFile {
    path: String,
    functions: Vec<(u32, usize, usize, Option<String>)>,
    statements: Vec<(u32, usize, usize)>,
    branches: Vec<BuiltBranch>,
    decisions: Vec<BuiltDecision>,
    limitations: Vec<BuiltLimitation>,
}

#[derive(Debug, Deserialize)]
struct BuiltBranch {
    kind: String,
    start: usize,
    end: usize,
    /// The probe, the key and the label of each arm.
    arms: Vec<(u32, String, String)>,
}

impl BuiltBranch {
    fn has_the_arms_of(&self, other: &Self) -> bool {
        let arms = self.arms.iter().map(|(_, key, label)| (key, label));
        arms.eq(other.arms.iter().map(|(_, key, label)| (key, label)))
    }
}

#[derive(Debug, Deserialize)]
struct BuiltDecision {
    kind: String,
    start: usize,
    end: usize,
    conditions: Vec<Span>,
    /// For each way it ends the probe, the outcome, and what each condition
    /// was: 1, 0, or -1 where it was not looked at.
    ends: Vec<Vec<i64>>,
}

#[derive(Debug, Deserialize)]
struct BuiltLimitation {
    kind: String,
    start: usize,
    end: usize,
    reason: String,
}

impl BuiltFile {
    fn probes(&self) -> impl Iterator<Item = u32> {
        let functions = self.functions.iter().map(|(probe, ..)| *probe);
        let statements = self.statements.iter().map(|(probe, ..)| *probe);
        let arms = self.branches.iter().flat_map(|branch| &branch.arms);
        let ends = self.decisions.iter().flat_map(|decision| &decision.ends);
        functions
            .chain(statements)
            .chain(arms.map(|(probe, ..)| *probe))
            .chain(ends.map(|end| end[0] as u32))
    }
}

/// The projects that the builds of a run compiled or found up to date: `run`
/// is where each left the name of its map.
pub(crate) fn read_builds(run: &Path) -> Result<Vec<Build>, String> {
    let directory = run.join("projects");
    let failed =
        |path: &Path, error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
    // fault-site: csharp-map.read-builds.read-dir
    let mut notes = fs::read_dir(&directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| failed(&directory, &error))?;
    // The numbers of a project's probes are in its map: any order does, as
    // long as it is the same one each time.
    notes.sort();
    let builds = crate::threads::parallel_map(&notes, |note| {
        // fault-site: csharp-map.read-builds.note
        let map = fs::read_to_string(note).map_err(|error| failed(note, &error))?;
        let map = Path::new(map.trim_end());
        // One the SDK's own compiler had to compile has none.
        if !map.is_file() {
            return Ok(None);
        }
        // fault-site: csharp-map.read-builds.map
        let bytes = fs::read(map).map_err(|error| failed(map, &error))?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| failed(map, &error))
    });
    builds.into_iter().filter_map(Result::transpose).collect()
}

/// The builds that count, of each project: those a test reached something in,
/// and one where none did.
fn counted<'b>(builds: &'b [Build], reached: &[bool]) -> Vec<&'b Build> {
    let mut projects = BTreeMap::<&str, Vec<&Build>>::new();
    for build in builds {
        projects.entry(&build.project).or_default().push(build);
    }
    projects
        .into_values()
        .flat_map(|mut builds| {
            builds.sort_by(|left, right| left.framework.cmp(&right.framework));
            let is_reached = |build: &&Build| {
                let mut probes = build.files.iter().flat_map(BuiltFile::probes);
                probes.any(|probe| reached.get(probe as usize) == Some(&true))
            };
            let reached = builds.iter().copied().filter(is_reached);
            let reached = reached.collect::<Vec<_>>();
            if reached.is_empty() {
                builds.truncate(1);
                return builds;
            }
            reached
        })
        .collect()
}

/// The paths of a copy as the project has them.
struct Places<'a> {
    /// The copy's directory, with what separates it from the rest.
    copy: String,
    /// Each measured file's path, by the same in small letters.
    sources: BTreeMap<String, &'a str>,
}

impl<'a> Places<'a> {
    fn new(copy: &Path, sources: &'a [String]) -> Self {
        Self {
            copy: format!("{}{}", copy.display(), std::path::MAIN_SEPARATOR),
            sources: sources
                .iter()
                .map(|file| (file.to_lowercase(), file.as_str()))
                .collect(),
        }
    }

    /// `path` from the copy's directory on: none where it is not in there.
    fn local(&self, path: &str) -> Option<String> {
        let (copy, local) = path.split_at_checked(self.copy.len())?;
        // Windows writes one path in several ways.
        copy.eq_ignore_ascii_case(&self.copy)
            .then(|| local.replace(std::path::MAIN_SEPARATOR, "/"))
    }

    /// The measured file at `path`. A project names it in small letters or
    /// large ones where the file system does not care.
    fn source(&self, path: &str) -> Option<&'a str> {
        let local = self.local(path)?.to_lowercase();
        self.sources.get(&local).copied()
    }
}

// ---- a file's obligations

/// A file's text, as C# counts it: in UTF-16, and without a byte order mark.
struct Text {
    text: String,
    /// Where each line begins, as C# counts and in bytes.
    lines: Vec<(usize, usize)>,
}

impl Text {
    fn read(bytes: &[u8]) -> Self {
        let wide = |unit: fn([u8; 2]) -> u16| {
            let units = bytes[2..].as_chunks::<2>().0.iter().map(|pair| unit(*pair));
            char::decode_utf16(units)
                .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        };
        let text = match bytes {
            [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
            [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
            _ => {
                let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
                match std::str::from_utf8(bytes) {
                    Ok(text) => text.to_owned(),
                    // Each byte is a character in Windows' older encodings.
                    Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
                }
            }
        };
        let (mut unit, mut byte) = (0, 0);
        let mut lines = vec![(0, 0)];
        for line in text.split_inclusive('\n') {
            unit += line.chars().map(char::len_utf16).sum::<usize>();
            byte += line.len();
            lines.push((unit, byte));
        }
        Self { text, lines }
    }

    /// The line `unit` is on.
    fn line(&self, unit: usize) -> usize {
        self.lines.partition_point(|(first, _)| *first <= unit) - 1
    }

    /// The line and the column of `unit`, both from 1.
    fn place(&self, unit: usize) -> (usize, usize) {
        let line = self.line(unit);
        (line + 1, unit - self.lines[line].0 + 1)
    }

    fn byte(&self, unit: usize) -> usize {
        let (mut at, mut byte) = self.lines[self.line(unit)];
        for character in self.text[byte..].chars() {
            if at >= unit {
                break;
            }
            at += character.len_utf16();
            byte += character.len_utf8();
        }
        byte
    }

    fn between(&self, (start, end): Span) -> &str {
        let start = self.byte(start);
        self.text[start..self.byte(end).max(start)].trim()
    }

    fn first_line(&self, span: Span) -> String {
        let line = self.between(span).lines().next().unwrap_or_default();
        line.trim_end().to_owned()
    }
}

/// Where an obligation is, an outer one before those in it, and what it is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct At {
    start: usize,
    end: Reverse<usize>,
    kind: String,
    /// The framework, where the code is another in a build for it: a
    /// condition may be there for some frameworks only.
    only: String,
}

impl At {
    fn new(kind: &str, start: usize, end: usize) -> Self {
        Self {
            start,
            end: Reverse(end),
            kind: kind.to_owned(),
            only: String::new(),
        }
    }

    fn span(&self) -> Span {
        (self.start, self.end.0)
    }

    /// The identity of the obligation `kind` that is here.
    fn id(&self, file: &str, kind: &str) -> String {
        let (start, end) = self.span();
        if self.only.is_empty() {
            return stable_obligation_id("csharp", file, kind, start, end);
        }
        let kind = format!("{kind}-{}", self.only);
        stable_obligation_id("csharp", file, &kind, start, end)
    }
}

/// A file's obligations, those of every build that counts: each once, with
/// all the probes that prove it.
#[derive(Default)]
struct Obligations<'b> {
    functions: BTreeMap<At, (Option<&'b str>, Vec<u32>)>,
    statements: BTreeMap<At, Vec<u32>>,
    branches: BTreeMap<At, Vec<&'b BuiltBranch>>,
    decisions: BTreeMap<At, Vec<&'b BuiltDecision>>,
    limitations: BTreeMap<At, &'b str>,
}

impl<'b> Obligations<'b> {
    fn add(&mut self, framework: &str, file: &'b BuiltFile) {
        for (probe, start, end, name) in &file.functions {
            let function = self.functions.entry(At::new("function", *start, *end));
            let (_, probes) = function.or_insert_with(|| (name.as_deref(), Vec::new()));
            probes.push(*probe);
        }
        for (probe, start, end) in &file.statements {
            let statement = self.statements.entry(At::new("statement", *start, *end));
            statement.or_default().push(*probe);
        }
        for branch in &file.branches {
            let mut at = At::new(&branch.kind, branch.start, branch.end);
            let known = self.branches.get(&at);
            if known.is_some_and(|known| !known[0].has_the_arms_of(branch)) {
                framework.clone_into(&mut at.only);
            }
            self.branches.entry(at).or_default().push(branch);
        }
        for decision in &file.decisions {
            let mut at = At::new(&decision.kind, decision.start, decision.end);
            let known = self.decisions.get(&at);
            if known.is_some_and(|known| known[0].conditions != decision.conditions) {
                framework.clone_into(&mut at.only);
            }
            self.decisions.entry(at).or_default().push(decision);
        }
        for limitation in &file.limitations {
            let at = At::new(&limitation.kind, limitation.start, limitation.end);
            self.limitations.entry(at).or_insert(&limitation.reason);
        }
    }
}

/// How a decision ended, as `owned_evidence::unpack_vector` reads it.
fn vector(outcome: bool, values: &[i64]) -> u64 {
    let conditions = values.iter().enumerate();
    conditions.fold(u64::from(outcome) << 48, |vector, (index, value)| {
        vector
            | match value {
                0 => 1 << index,
                1 => 1 << index | 1 << (24 + index),
                _ => 0,
            }
    })
}

/// One that is a boundary of what can be measured, and not a hole in what was.
fn is_boundary(kind: &str) -> bool {
    matches!(
        kind,
        "csharp-decision-of-another-type"
            | "csharp-dynamic"
            | "csharp-expression-tree"
            | "csharp-tests"
    )
}

fn limitation(file: &str, at: &At, text: &Text, reason: &str) -> Value {
    let (line, column) = text.place(at.start);
    let mut limitation = json!({
        "id": at.id(file, &at.kind),
        "kind": at.kind,
        "file": file,
        "source": text.first_line(at.span()),
        "line": line,
        "column": column,
        "reason": reason,
    });
    if is_boundary(&at.kind) {
        limitation["blocking"] = false.into();
    }
    limitation
}

fn branch(file: &str, at: &At, text: &Text, id: &str, arms: &[(&str, &str)]) -> BranchMeta {
    let (line, column) = text.place(at.start);
    let arms = arms.iter().map(|(key, label)| BranchAlternativeMeta {
        id: format!("{id}.{key}"),
        label: (*label).to_owned(),
    });
    BranchMeta {
        id: id.to_owned(),
        kind: at.kind.clone(),
        file: file.to_owned(),
        line,
        column,
        source: text.first_line(at.span()),
        alternatives: arms.collect(),
    }
}

/// The target of a probe that says a branch took the arm at `index`.
fn arm(branch: &BranchMeta, index: usize) -> GoProbeTarget {
    GoProbeTarget::Alternative {
        branch: branch.id.clone(),
        alternative: branch.alternatives[index].id.clone(),
    }
}

/// What is measured, and which probes prove it.
pub(crate) struct Measured {
    pub(crate) manifest: CoverageManifest,
    pub(crate) probes: BTreeMap<u64, GoProbe>,
    /// Conditions per decision, in the manifest's order.
    pub(crate) widths: Vec<u8>,
    /// The files, by their paths in the project.
    pub(crate) sources: Vec<String>,
    /// The file of each test, by its assembly, class and method.
    cases: BTreeMap<(String, String, String), String>,
    /// The file of the first test of each class.
    classes: BTreeMap<(String, String), String>,
}

impl Measured {
    fn new() -> Self {
        Self {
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
            sources: Vec::new(),
            cases: BTreeMap::new(),
            classes: BTreeMap::new(),
        }
    }

    /// Where a test is written: known by its class where the framework runs a
    /// method the source does not have.
    pub(crate) fn file_of(&self, assembly: &str, class: &str, method: &str) -> Option<&str> {
        let class = (assembly.to_owned(), class.to_owned());
        let case = (class.0.clone(), class.1.clone(), method.to_owned());
        let file = self.cases.get(&case).or_else(|| self.classes.get(&class));
        file.map(String::as_str)
    }

    fn prove(&mut self, probe: u32, at: &At, target: GoProbeTarget) {
        let (id, at) = (u64::from(probe), at.start);
        self.probes.insert(id, GoProbe { id, target, at });
    }

    /// Adds one file's obligations. No build has a probe for an arm that
    /// several conditions lead to: those are numbered from `arms` on.
    fn add(&mut self, file: &str, text: &Text, found: &Obligations<'_>, arms: &mut u32) {
        let mut points = Vec::new();
        for (at, (name, probes)) in &found.functions {
            points.push((at, PointKind::Function, *name));
            for probe in probes {
                let id = at.id(file, "function");
                self.prove(*probe, at, GoProbeTarget::Function { id });
            }
        }
        for (at, probes) in &found.statements {
            points.push((at, PointKind::Statement, None));
            for probe in probes {
                let id = at.id(file, "statement");
                self.prove(*probe, at, GoProbeTarget::Statement { id });
            }
        }
        points.sort_by_key(|(at, ..)| *at);
        for (at, kind, name) in points {
            let (line, column) = text.place(at.start);
            self.manifest.points.push(PointMeta {
                id: at.id(file, &at.kind),
                kind,
                file: file.to_owned(),
                line,
                column,
                source: text.first_line(at.span()),
                label: name.map(str::to_owned),
            });
        }
        let mut branches = Vec::new();
        for (at, builds) in &found.branches {
            let arms = builds[0].arms.iter();
            let arms = arms.map(|(_, key, label)| (key.as_str(), label.as_str()));
            let id = at.id(file, &at.kind);
            let meta = branch(file, at, text, &id, &arms.collect::<Vec<_>>());
            for built in builds {
                for (index, (probe, ..)) in built.arms.iter().enumerate() {
                    self.prove(*probe, at, arm(&meta, index));
                }
            }
            branches.push((at, meta));
        }
        for (at, builds) in &found.decisions {
            let id = at.id(file, "branch");
            let sides = [("true", "true"), ("false", "false")];
            let meta = branch(file, at, text, &id, &sides);
            let conditions = &builds[0].conditions;
            let several = conditions.len() > 1;
            let decision = self.manifest.decisions.len() as u32;
            for end in builds.iter().flat_map(|built| &built.ends) {
                let (outcome, values) = (end[1] == 1, &end[2..]);
                let side = usize::from(!outcome);
                let target = if several {
                    GoProbeTarget::End {
                        decision,
                        vector: vector(outcome, values),
                        alternative: *arms + side as u32,
                    }
                } else {
                    arm(&meta, side)
                };
                self.prove(end[0] as u32, at, target);
            }
            if several {
                self.prove(*arms, at, arm(&meta, 0));
                self.prove(*arms + 1, at, arm(&meta, 1));
                *arms += 2;
                self.widths.push(conditions.len() as u8);
                let conditions = conditions.iter().map(|span| text.between(*span).to_owned());
                self.manifest.decisions.push(DecisionMeta {
                    id: at.id(file, "decision"),
                    file: file.to_owned(),
                    line: meta.line,
                    column: meta.column,
                    source: meta.source.clone(),
                    conditions: conditions.collect(),
                    kind: at.kind.clone(),
                });
            }
            branches.push((at, meta));
        }
        branches.sort_by_key(|(at, _)| *at);
        let branches = branches.into_iter().map(|(_, meta)| meta);
        self.manifest.branches.extend(branches);
        let limitations = found.limitations.iter();
        let limitations = limitations.map(|(at, reason)| limitation(file, at, text, reason));
        self.manifest.limitations.extend(limitations);
    }
}

/// What the run measured. `reached` says of every probe whether any process
/// set it; `trouble` has the projects that the SDK's own compiler compiled,
/// each with why.
pub(crate) fn measured(
    copy: &Path,
    builds: &[Build],
    reached: &[bool],
    mut files: CSharpFiles,
    roots: Option<&ExplicitSourceRoots>,
    trouble: &BTreeMap<String, String>,
) -> Result<Measured, String> {
    if let Some(roots) = roots {
        roots.narrow(&mut files.sources, &mut files.excluded, String::as_str);
        roots.refuse_if_empty(files.sources.len(), "C#")?;
    }
    let places = Places::new(copy, &files.sources);
    let counted = counted(builds, reached);
    let mut found = BTreeMap::<&str, Obligations>::new();
    for build in counted.iter().filter(|build| !build.tests || files.alone) {
        for file in &build.files {
            if let Some(source) = places.source(&file.path) {
                let obligations = found.entry(source).or_default();
                obligations.add(&build.framework, file);
            }
        }
    }
    let texts = found.keys().copied().collect::<Vec<_>>();
    let texts = crate::threads::parallel_map(&texts, |file| {
        let path = copy.join(file);
        // fault-site: csharp-map.measured
        let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok::<_, String>(Text::read(&bytes))
    });
    let mut measured = Measured::new();
    let probes = builds.iter().flat_map(|build| &build.files);
    let last = probes.flat_map(BuiltFile::probes).max();
    let mut arms = last.map_or(0, |last| last + 1);
    let mut sources = Vec::new();
    for ((file, obligations), text) in found.into_iter().zip(texts) {
        measured.add(file, &text?, &obligations, &mut arms);
        sources.push(file.to_owned());
    }
    let excluded = left_out(&places, &files, &sources, builds, trouble);
    let scope = match roots {
        Some(roots) => roots
            .scope(&sources, &excluded)
            .map_err(|error| error.to_string())?,
        None => automatic_scope(
            sources.iter().map(|file| {
                (
                    file.clone(),
                    "compiled by the test command's build".to_owned(),
                )
            }),
            excluded
                .into_iter()
                .map(|(file, reason)| (file, reason.to_owned())),
        ),
    };
    measured.manifest.scope = Some(serde_json::to_value(scope).expect("plain data serializes"));
    let projects = projects_said(&places, &counted, trouble);
    measured.manifest.limitations.extend(projects);
    for build in builds {
        for (class, method, file, _) in &build.cases {
            let Some(file) = places.local(file) else {
                continue;
            };
            let class = (build.assembly.clone(), class.clone());
            let case = (class.0.clone(), class.1.clone(), method.clone());
            measured.cases.insert(case, file.clone());
            measured.classes.entry(class).or_insert(file);
        }
    }
    measured.sources = sources;
    Ok(measured)
}

/// Every C# file that is not measured, and why.
fn left_out(
    places: &Places<'_>,
    files: &CSharpFiles,
    measured: &[String],
    builds: &[Build],
    trouble: &BTreeMap<String, String>,
) -> Vec<(String, &'static str)> {
    let directory = |project: &str| {
        let project = places.local(project)?;
        Some(crate::csharp_project::directory_of(&project).to_owned())
    };
    let tests = builds.iter().filter(|build| build.tests && !files.alone);
    let tests = tests.filter_map(|build| directory(&build.project));
    let tests = tests.collect::<BTreeSet<_>>();
    let troubled = trouble.keys().filter_map(|project| directory(project));
    let troubled = troubled.collect::<BTreeSet<_>>();
    let why = |file: &str| {
        crate::csharp_project::upwards(crate::csharp_project::directory_of(file))
            .find_map(|at| {
                let tests = tests.contains(at).then_some(TEST);
                tests.or_else(|| troubled.contains(at).then_some(NOT_COMPILED))
            })
            .unwrap_or(NOT_BUILT)
    };
    let missing = files
        .sources
        .iter()
        .filter(|file| measured.binary_search(file).is_err());
    let missing = missing.map(|file| (file.clone(), why(file)));
    files.excluded.iter().cloned().chain(missing).collect()
}

/// What there is to say of whole projects, each of them once.
fn projects_said(
    places: &Places<'_>,
    counted: &[&Build],
    trouble: &BTreeMap<String, String>,
) -> Vec<Value> {
    let mut said = BTreeSet::new();
    for build in counted {
        for (kind, reasons) in [
            ("csharp-project", &build.unmeasured),
            ("csharp-tests", &build.untold),
        ] {
            for reason in reasons {
                said.insert((build.project.as_str(), kind, reason.as_str()));
            }
        }
    }
    for (project, reason) in trouble {
        said.insert((project, "csharp-project", reason));
    }
    let nothing = Text::read(b"");
    said.into_iter()
        .filter_map(|(project, kind, reason)| {
            let project = places.local(project)?;
            Some(limitation(&project, &At::new(kind, 0, 0), &nothing, reason))
        })
        .collect()
}
