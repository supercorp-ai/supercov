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
use std::path::{Path, PathBuf};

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
    /// Where this was read.
    #[serde(skip)]
    pub(crate) map: PathBuf,
    /// The directory with what the project runs from.
    #[serde(skip)]
    pub(crate) output: PathBuf,
    /// The project's file, and the files below, are named as in the copy.
    pub(crate) project: String,
    pub(crate) framework: String,
    pub(crate) assembly: String,
    pub(crate) tests: bool,
    /// Why nothing in it is measured.
    unmeasured: Vec<String>,
    /// Why its tests are not told apart.
    pub(crate) untold: Vec<String>,
    pub(crate) files: Vec<BuiltFile>,
    /// The class, the method, the file and the line of each test.
    cases: Vec<(String, String, String, usize)>,
}

/// Where something is in a file: from which character to which, as C# counts
/// them.
pub(crate) type Span = (usize, usize);

#[derive(Debug, Deserialize)]
pub(crate) struct BuiltFile {
    pub(crate) path: String,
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
    /// For `a ?? b`, where the right operand begins, when the build recorded it.
    fallback: Option<usize>,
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
    /// Where its functions and its statements are, each with the identity the
    /// run gives it in `file`.
    pub(crate) fn points(&self, file: &str) -> [Vec<(String, Span)>; 2] {
        let point = |kind, start, end| {
            let at = At::new(kind, start, end);
            (at.id(file, kind), (start, end))
        };
        let functions = self.functions.iter();
        let functions = functions.map(|(_, start, end, _)| point("function", *start, *end));
        let statements = self.statements.iter();
        let statements = statements.map(|(_, start, end)| point("statement", *start, *end));
        [functions.collect(), statements.collect()]
    }

    /// Only a selection with its null arm in the run can rule out a mutant.
    pub(crate) fn fallbacks(&self, file: &str, recorded: &BTreeSet<String>) -> Vec<(String, Span)> {
        self.branches
            .iter()
            .filter_map(|branch| {
                let from = branch.fallback?;
                let at = At::new(&branch.kind, branch.start, branch.end);
                let id = at.id(file, &branch.kind);
                recorded
                    .contains(&format!("{id}:null"))
                    .then_some((id, (from, branch.end)))
            })
            .collect()
    }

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
    let maps = crate::threads::parallel_map(&notes, |note| {
        // fault-site: csharp-map.read-builds.note
        let note = fs::read_to_string(note).map_err(|error| failed(note, &error))?;
        let mut lines = note.lines().map(PathBuf::from);
        let mut line = || lines.next().unwrap_or_default();
        Ok((line(), line()))
    });
    read_maps(&maps.into_iter().collect::<Result<Vec<_>, String>>()?)
}

/// The builds with these maps, each with where its output is. One the SDK's
/// own compiler had to compile has none.
pub(crate) fn read_maps(maps: &[(PathBuf, PathBuf)]) -> Result<Vec<Build>, String> {
    let builds = crate::threads::parallel_map(maps, |(map, output)| {
        if !map.is_file() {
            return Ok(None);
        }
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", map.display());
        // fault-site: csharp-map.read-builds.map
        let bytes = fs::read(map).map_err(|error| failed(&error))?;
        let build = serde_json::from_slice::<Build>(&bytes).map_err(|error| failed(&error))?;
        Ok(Some(Build {
            map: map.clone(),
            output: output.clone(),
            ..build
        }))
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
pub(crate) struct Places<'a> {
    /// The copy's directory, with what separates it from the rest.
    copy: String,
    /// Each measured file's path, by the same in small letters.
    sources: BTreeMap<String, &'a str>,
}

impl<'a> Places<'a> {
    pub(crate) fn new(copy: &Path, sources: &'a [String]) -> Self {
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
    pub(crate) fn source(&self, path: &str) -> Option<&'a str> {
        let local = self.local(path)?.to_lowercase();
        self.sources.get(&local).copied()
    }
}

// ---- a file's obligations

/// A file's text, as C# counts it: in UTF-16, and without a byte order mark.
pub(crate) struct Text {
    text: String,
    /// Where each line begins, as C# counts and in bytes.
    lines: Vec<(usize, usize)>,
}

impl Text {
    pub(crate) fn read(bytes: &[u8]) -> Self {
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

    /// The line of `unit`, and in it the byte, both from 1.
    fn place(&self, unit: usize) -> (usize, usize) {
        let line = self.line(unit);
        (line + 1, self.byte(unit) - self.lines[line].1 + 1)
    }

    pub(crate) fn byte(&self, unit: usize) -> usize {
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

    pub(crate) fn between(&self, (start, end): Span) -> &str {
        let start = self.byte(start);
        &self.text[start..self.byte(end).max(start)]
    }

    fn first_line(&self, span: Span) -> String {
        let line = self.between(span).trim().lines().next();
        line.unwrap_or_default().trim_end().to_owned()
    }

    /// A decision's conditions and the operators that join them, without the
    /// comments between: which run would show a condition deciding is read
    /// from this.
    fn joined(&self, (start, end): Span, conditions: &[Span]) -> String {
        let mut text = String::new();
        let mut at = start;
        conditions.iter().for_each(|condition| {
            text.push_str(&without_comments(self.between((at, condition.0))));
            text.push_str(self.between(*condition));
            at = condition.1;
        });
        text.push_str(&without_comments(self.between((at, end))));
        text.trim().to_owned()
    }
}

/// What stands between two conditions, where a slash only begins a comment;
/// the lines it is on stay as many.
pub(crate) fn without_comments(joint: &str) -> String {
    let slash = |text: &str| text.find('/').unwrap_or(text.len());
    let (before, mut rest) = joint.split_at(slash(joint));
    let mut text = before.to_owned();
    while !rest.is_empty() {
        let line = rest.starts_with("//").then(|| rest.find('\n'));
        let end = line.unwrap_or_else(|| rest.find("*/").map(|end| end + 2));
        let (comment, after) = rest.split_at(end.unwrap_or(rest.len()));
        text.extend(comment.matches('\n'));
        let (joint, next) = after.split_at(slash(after));
        text.push_str(joint);
        rest = next;
    }
    text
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
        id: format!("{id}:{key}"),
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
    /// The number, for a probe that proves two things, under which `probes`
    /// has the second.
    pub(crate) both: BTreeMap<u32, u32>,
    /// The first number that nothing has.
    next: u32,
    /// Conditions per decision, in the manifest's order.
    pub(crate) widths: Vec<u8>,
    /// The files, by their paths in the project.
    pub(crate) sources: Vec<String>,
    /// What there is to say of whole projects, each by its own file.
    pub(crate) said: Vec<(String, String)>,
    /// The file of each test, by its assembly, class and method.
    cases: BTreeMap<(String, String, String), String>,
    /// The file of the first test of each class.
    classes: BTreeMap<(String, String), String>,
}

impl Measured {
    /// Nothing yet: no build has a probe with the number `next` or one after
    /// it.
    fn new(next: u32) -> Self {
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
            both: BTreeMap::new(),
            next,
            widths: Vec::new(),
            sources: Vec::new(),
            said: Vec::new(),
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

    fn unused(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    /// Notes what `probe` proves. One can prove two things: that a `switch`
    /// expression took an arm, and that the arm's value was worked out.
    fn prove(&mut self, probe: u32, at: &At, target: GoProbeTarget) {
        let mut number = probe;
        if self.probes.contains_key(&u64::from(probe)) {
            number = self.unused();
            self.both.insert(probe, number);
        }
        let (id, at) = (u64::from(number), at.start);
        self.probes.insert(
            id,
            GoProbe {
                id,
                target,
                at,
                by: Vec::new(),
            },
        );
    }

    /// Adds one file's obligations.
    fn add(&mut self, file: &str, text: &Text, found: &Obligations<'_>) {
        let mut points = Vec::new();
        for (at, (name, probes)) in &found.functions {
            points.push((at, PointKind::Function, *name));
            probes.iter().for_each(|probe| {
                let id = at.id(file, "function");
                self.prove(*probe, at, GoProbeTarget::Function { id });
            });
        }
        for (at, probes) in &found.statements {
            points.push((at, PointKind::Statement, None));
            probes.iter().for_each(|probe| {
                let id = at.id(file, "statement");
                self.prove(*probe, at, GoProbeTarget::Statement { id });
            });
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
            let arms = builds
                .iter()
                .flat_map(|built| built.arms.iter().enumerate());
            arms.for_each(|(index, (probe, ..))| self.prove(*probe, at, arm(&meta, index)));
            branches.push((at, meta));
        }
        for (at, builds) in &found.decisions {
            let conditions = &builds[0].conditions;
            let several = conditions.len() > 1;
            let sides = [("true", "true"), ("false", "false")];
            // The report gives a decision a branch of this name, unless it
            // has one.
            let id = if several {
                format!("{}:outcome", at.id(file, "decision"))
            } else {
                at.id(file, "branch")
            };
            let meta = branch(file, at, text, &id, &sides);
            let decision = self.manifest.decisions.len() as u32;
            // No build has a probe for an outcome that several ends have.
            let outcomes = several.then(|| [self.unused(), self.unused()]);
            let ends = builds.iter().flat_map(|built| &built.ends);
            ends.for_each(|end| {
                let (outcome, values) = (end[1] == 1, &end[2..]);
                let side = usize::from(!outcome);
                let target = match outcomes {
                    Some(outcomes) => GoProbeTarget::End {
                        decision,
                        vector: vector(outcome, values),
                        alternative: outcomes[side],
                    },
                    None => arm(&meta, side),
                };
                self.prove(end[0] as u32, at, target);
            });
            if let Some([yes, no]) = outcomes {
                self.prove(yes, at, arm(&meta, 0));
                self.prove(no, at, arm(&meta, 1));
                self.widths.push(conditions.len() as u8);
                let written = conditions.iter().map(|span| text.between(*span));
                self.manifest.decisions.push(DecisionMeta {
                    id: at.id(file, "decision"),
                    file: file.to_owned(),
                    line: meta.line,
                    column: meta.column,
                    source: text.joined(at.span(), conditions),
                    conditions: written.map(str::to_owned).collect(),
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
    let is_test = |build: &&&Build| build.tests && !files.alone;
    for build in counted.iter().filter(|build| !is_test(build)) {
        for file in &build.files {
            if let Some(source) = places.source(&file.path) {
                let obligations = found.entry(source).or_default();
                obligations.add(&build.framework, file);
            }
        }
    }
    // Tests can have files of the code they test compiled into their own
    // project: they run those, not the library's.
    for build in counted.iter().filter(is_test) {
        for file in &build.files {
            let source = places.source(&file.path);
            if let Some(obligations) = source.and_then(|source| found.get_mut(source)) {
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
    let probes = builds.iter().flat_map(|build| &build.files);
    let last = probes.flat_map(BuiltFile::probes).max();
    let mut measured = Measured::new(last.map_or(0, |last| last + 1));
    let mut sources = Vec::new();
    for ((file, obligations), text) in found.into_iter().zip(texts) {
        measured.add(file, &text?, &obligations);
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
    let nothing = Text::read(b"");
    for (project, kind, reason) in projects_said(&places, &counted, trouble) {
        let said = limitation(&project, &At::new(kind, 0, 0), &nothing, reason);
        measured.manifest.limitations.push(said);
        measured.said.push((project, reason.to_owned()));
    }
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

/// What there is to say of whole projects, each of it once: the project, the
/// kind of limit it is and the reason.
fn projects_said<'a>(
    places: &Places<'_>,
    counted: &[&'a Build],
    trouble: &'a BTreeMap<String, String>,
) -> Vec<(String, &'static str, &'a str)> {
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
    said.into_iter()
        .filter_map(|(project, kind, reason)| Some((places.local(project)?, kind, reason)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_directory::TestDirectory;

    /// A copy of a project that holds `files`.
    fn copy(files: &[(&str, &[u8])]) -> TestDirectory {
        let copy = TestDirectory::adopt(tempfile::tempdir().unwrap().keep());
        for (file, bytes) in files {
            let path = copy.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        copy
    }

    /// The part of `source` that is `part`, from its first character on to
    /// the one after its last.
    fn at(source: &str, part: &str) -> [usize; 2] {
        let start = source.find(part).unwrap();
        [start, start + part.len()]
    }

    /// `parts` as they are written in `source`, with a number before each.
    fn numbered(source: &str, first: u32, parts: &[&str]) -> Value {
        let numbered = (first..).zip(parts);
        numbered
            .map(|(probe, part)| {
                let [start, end] = at(source, part);
                json!([probe, start, end])
            })
            .collect()
    }

    fn build(copy: &Path, project: &str, framework: &str, more: Value) -> Build {
        let mut build = json!({
            "project": copy.join(project),
            "framework": framework,
            "assembly": "Shop",
            "tests": false,
            "unmeasured": [],
            "untold": [],
            "files": [],
            "cases": [],
        });
        for (key, value) in more.as_object().unwrap() {
            build[key] = value.clone();
        }
        serde_json::from_value(build).unwrap()
    }

    fn file(path: &Path, more: Value) -> Value {
        let mut file = json!({
            "path": path,
            "functions": [],
            "statements": [],
            "branches": [],
            "decisions": [],
            "limitations": [],
        });
        for (key, value) in more.as_object().unwrap() {
            file[key] = value.clone();
        }
        file
    }

    fn sources(files: &[&str]) -> CSharpFiles {
        CSharpFiles {
            sources: files.iter().map(|file| (*file).to_owned()).collect(),
            ..CSharpFiles::default()
        }
    }

    fn measure(copy: &Path, builds: &[Build], reached: &[bool], files: CSharpFiles) -> Measured {
        measured(copy, builds, reached, files, None, &BTreeMap::new()).unwrap()
    }

    /// C# counts in UTF-16 and leaves a byte order mark out, whatever the
    /// file's encoding is.
    #[test]
    fn a_file_is_counted_as_csharp_counts_it() {
        let wide = |unit: fn(u16) -> [u8; 2], mark: u16, text: &str| {
            let units = std::iter::once(mark).chain(text.encode_utf16());
            units.flat_map(unit).collect::<Vec<_>>()
        };
        let source = "// 𝄞 é\r\nint é = 1;\n";
        for bytes in [
            source.as_bytes().to_vec(),
            [b"\xEF\xBB\xBF", source.as_bytes()].concat(),
            wide(u16::to_le_bytes, 0xFEFF, source),
            wide(u16::to_be_bytes, 0xFEFF, source),
        ] {
            let text = Text::read(&bytes);
            assert_eq!(text.text, source);
            // The clef is two of C#'s characters and four bytes.
            assert_eq!(text.place(6), (1, 9));
            assert_eq!(text.between((3, 7)), "𝄞 é");
            assert_eq!(text.place(9), (2, 1));
            assert_eq!(text.between((9, 14)), "int é");
            assert_eq!(text.first_line((3, 19)), "𝄞 é");
            assert_eq!(text.place(20), (3, 1));
            // Nowhere, and the wrong way round.
            assert_eq!(text.between((40, 50)), "");
            assert_eq!(text.between((14, 9)), "");
        }
        // An older encoding of Windows', and half a pair of UTF-16's.
        assert_eq!(Text::read(b"caf\xE9").text, "café");
        assert_eq!(
            Text::read(&wide(u16::to_le_bytes, 0xFEFF, "a")[..3]).text,
            ""
        );
        assert_eq!(Text::read(b"\xFF\xFE\x00\xD8a\x00").text, "\u{FFFD}a");
    }

    #[test]
    fn what_joins_conditions_is_read_without_its_comments() {
        for (joint, read) in [
            (" && ", " && "),
            (" /* a && b */ || ", "  || "),
            (" && // not a || b\n    !(", " && \n    !("),
            (" /* a\nb */ && /* c */ // d", " \n &&  "),
            (" || /* never ends", " || "),
        ] {
            assert_eq!(without_comments(joint), read, "{joint}");
        }
    }

    /// A library built for three frameworks, whose tests run on two of them:
    /// what is the same in both is one obligation, and what is not is another
    /// one for the second.
    #[test]
    fn a_library_built_for_several_frameworks_is_measured_once() {
        let source = "bool M(bool a, bool b)\n{\n    return a /* and */ && b;\n}\n";
        let copy = copy(&[("src/M.cs", source.as_bytes())]);
        let path = copy.join("src/M.cs");
        let ([start, end], [a, _], [b, _]) = (
            at(source, "a /* and */ && b"),
            at(source, "a /*"),
            at(source, "b;"),
        );
        let framework = |framework: &str, first: u32, decision: Value, arms: Value| {
            let function = at(source, "M");
            let code = file(
                &path,
                json!({
                    "functions": [[first, function[0], function[1], "M"]],
                    "statements": numbered(source, first + 1, &["return a /* and */ && b;"]),
                    "decisions": [decision],
                    "branches": [{"kind": "switch", "start": start, "end": end, "arms": arms}],
                    "limitations": [
                        {"kind": "csharp-dynamic", "start": a, "end": a + 1, "reason": "so"},
                    ],
                }),
            );
            build(
                &copy,
                "src/Shop.csproj",
                framework,
                json!({"files": [code]}),
            )
        };
        let both = json!([[a, a + 1], [b, b + 1]]);
        let ends = |first: u32| {
            json!([
                [first, 0, 0, -1],
                [first + 1, 0, 1, 0],
                [first + 2, 1, 1, 1]
            ])
        };
        let builds = [
            framework(
                "net9.0",
                20,
                json!({"kind": "value", "start": start, "end": end,
                    "conditions": [[start, end]], "ends": [[22, 0, 0], [23, 1, 1]]}),
                json!([[24, "case-0", "case 1"]]),
            ),
            framework(
                "net8.0",
                10,
                json!({"kind": "value", "start": start, "end": end,
                    "conditions": both, "ends": ends(12)}),
                // The arm's value is the statement around it.
                json!([[11, "case-0", "case 1"], [15, "none", "no case matched"]]),
            ),
            framework(
                "netstandard2.0",
                0,
                json!({"kind": "value", "start": start, "end": end,
                    "conditions": both, "ends": ends(2)}),
                json!([]),
            ),
        ];
        let mut reached = vec![false; 21];
        reached[11] = true;
        reached[20] = true;
        let measured = measure(&copy, &builds, &reached, sources(&["src/M.cs"]));
        assert_eq!(measured.sources, ["src/M.cs"]);
        let manifest = &measured.manifest;
        let points = manifest.points.iter();
        let points = points.map(|point| (point.line, point.column, point.source.as_str()));
        assert_eq!(
            Vec::from_iter(points),
            [(1, 6, "M"), (3, 5, "return a /* and */ && b;")]
        );
        assert_eq!(manifest.points[0].label.as_deref(), Some("M"));
        let [decision] = &manifest.decisions[..] else {
            panic!("{:?}", manifest.decisions);
        };
        assert_eq!(decision.source, "a  && b");
        assert_eq!(decision.conditions, ["a", "b"]);
        assert_eq!(measured.widths, [2]);
        let branches = manifest.branches.iter().map(|branch| {
            let labels = branch.alternatives.iter();
            let labels = labels.map(|alternative| alternative.label.as_str());
            (branch.id.as_str(), Vec::from_iter(labels))
        });
        let branches = Vec::from_iter(branches);
        assert_eq!(
            branches.iter().map(|(_, arms)| arms).collect::<Vec<_>>(),
            [
                &vec!["case 1", "no case matched"],
                &vec!["case 1"],
                &vec!["true", "false"],
                &vec!["true", "false"]
            ]
        );
        assert_eq!(branches[2].0, format!("{}:outcome", decision.id));
        let ids = branches.iter().map(|(id, _)| id);
        assert_eq!(ids.collect::<BTreeSet<_>>().len(), 4);
        // One limitation, though each build has it, that hides nothing.
        let [limitation] = &manifest.limitations[..] else {
            panic!("{:?}", manifest.limitations);
        };
        assert_eq!(limitation["line"], 3);
        assert_eq!(limitation["blocking"], false);
        // Probe 11 says two things. The next four numbers are for the
        // decision's outcomes and for the second of those things.
        let second = measured.both[&11];
        assert_eq!(measured.both.len(), 1);
        assert!((25..28).contains(&second), "{second}");
        let numbers = measured.probes.keys().copied();
        assert_eq!(
            numbers.collect::<Vec<_>>(),
            Vec::from_iter((10..16).chain(20..28))
        );
        let proves = |probe: u64| &measured.probes[&probe].target;
        assert_eq!(proves(10), proves(20));
        assert_eq!(proves(11), proves(21));
        let GoProbeTarget::End {
            decision: 0,
            vector,
            alternative,
        } = proves(13)
        else {
            panic!("{:?}", proves(13));
        };
        let ended = crate::owned_evidence::unpack_vector(*vector, 2);
        assert_eq!(ended.values, [Some(true), Some(false)]);
        assert!(!ended.outcome);
        assert_eq!(
            *proves(u64::from(*alternative)),
            GoProbeTarget::Alternative {
                branch: branches[2].0.to_owned(),
                alternative: format!("{}:false", branches[2].0),
            }
        );
        // No test reached any of them: the first by its name is all there is
        // to say.
        let measured = measure(&copy, &builds, &[], sources(&["src/M.cs"]));
        let numbers = measured.probes.keys().copied();
        assert_eq!(numbers.collect::<Vec<_>>()[..6], [10, 11, 12, 13, 14, 15]);
    }

    /// Every C# file that is not measured has its reason, and so has a
    /// project whose tests nobody tells of.
    #[test]
    fn what_is_not_measured_is_said() {
        let copy = copy(&[("src/A.cs", b"class A { }\n")]);
        let code = |path: &str| file(&copy.join(path), json!({}));
        let builds = [
            build(
                &copy,
                "src/Shop.csproj",
                "net8.0",
                json!({"files": [code("src/A.cs"), code("obj/Elsewhere.cs")]}),
            ),
            build(
                &copy,
                "tests/Tests.csproj",
                "net8.0",
                json!({
                    "assembly": "Tests",
                    "tests": true,
                    "untold": ["no framework"],
                    "files": [code("tests/B.cs")],
                    "cases": [
                        ["Shop.First", "Adds", copy.join("tests/B.cs"), 1],
                        ["Shop.First", "Subtracts", copy.join("tests/C.cs"), 1],
                        ["Shop.Second", "Adds", "/elsewhere/D.cs", 1],
                    ],
                }),
            ),
        ];
        let mut files = sources(&[
            "old/E.cs",
            "src/A.cs",
            "src/F.cs",
            "tests/B.cs",
            "tools/G.cs",
        ]);
        files
            .excluded
            .push(("samples/H.cs".into(), crate::csharp_project::TEST));
        let trouble = BTreeMap::from([
            (
                copy.join("tools/Tools.csproj").display().to_string(),
                "too many errors".to_owned(),
            ),
            ("/elsewhere/Other.csproj".to_owned(), "its own".to_owned()),
        ]);
        let measured = measured(&copy, &builds, &[], files, None, &trouble).unwrap();
        assert_eq!(measured.sources, ["src/A.cs"]);
        let scope = measured.manifest.scope.as_ref().unwrap();
        let entries = scope["entries"].as_array().unwrap().iter();
        let entries = entries.map(|entry| {
            let text = |key: &str| entry[key].as_str().unwrap_or_default().to_owned();
            format!("{} {}: {}", text("file"), text("status"), text("reason"))
        });
        assert_eq!(
            entries.collect::<Vec<_>>(),
            [
                "old/E.cs excluded: not built by the test command",
                "samples/H.cs excluded: test file",
                "src/A.cs included: compiled by the test command's build",
                "src/F.cs excluded: not built by the test command",
                "tests/B.cs excluded: test file",
                "tools/G.cs excluded: its project could not be compiled with probes",
            ]
        );
        let said = measured.manifest.limitations.iter().map(|limitation| {
            let text = |key: &str| limitation[key].as_str().unwrap().to_owned();
            format!("{} {}: {}", text("file"), text("kind"), text("reason"))
        });
        assert_eq!(
            said.collect::<Vec<_>>(),
            [
                "tests/Tests.csproj csharp-tests: no framework",
                "tools/Tools.csproj csharp-project: too many errors",
            ]
        );
        let said = measured.said.iter();
        let said = said.map(|(project, why)| (project.as_str(), why.as_str()));
        assert_eq!(
            said.collect::<Vec<_>>(),
            [
                ("tests/Tests.csproj", "no framework"),
                ("tools/Tools.csproj", "too many errors"),
            ]
        );
        // A test is where its method is, or else where its class's first is.
        let file = |class: &str, method: &str| measured.file_of("Tests", class, method);
        assert_eq!(file("Shop.First", "Subtracts"), Some("tests/C.cs"));
        assert_eq!(file("Shop.First", "Generated"), Some("tests/B.cs"));
        assert_eq!(file("Shop.Second", "Adds"), None);
        assert_eq!(measured.file_of("Others", "Shop.First", "Adds"), None);
    }

    /// Where the tests are all there is, what is beside them is measured in
    /// their own project.
    #[test]
    fn a_project_of_tests_alone_has_its_own_code_measured() {
        let copy = copy(&[("Bowling.cs", b"class Bowling { }\n")]);
        let code = file(
            &copy.join("Bowling.cs"),
            json!({"functions": [[0, 0, 5, null]]}),
        );
        let builds = [build(
            &copy,
            "Kata.csproj",
            "net8.0",
            json!({"tests": true, "files": [code]}),
        )];
        let mut files = sources(&["Bowling.cs"]);
        assert_eq!(measure(&copy, &builds, &[], files.clone()).sources, [""; 0]);
        files.alone = true;
        let measured = measure(&copy, &builds, &[], files);
        assert_eq!(measured.sources, ["Bowling.cs"]);
        assert_eq!(measured.manifest.points.len(), 1);
    }

    /// A file of the library that the tests compile into their own project is
    /// measured in both. One that only tests have is theirs.
    #[test]
    fn a_library_s_file_in_the_tests_project_is_measured_there_too() {
        let copy = copy(&[("A.cs", b"class A { }\n"), ("Help.cs", b"class H { }\n")]);
        let code = |name: &str, probe: u32| {
            let functions = json!({"functions": [[probe, 0, 5, null]]});
            file(&copy.join(name), functions)
        };
        let library = json!({"files": [code("A.cs", 0)]});
        let tests = json!({"tests": true, "files": [code("A.cs", 1), code("Help.cs", 2)]});
        let builds = [
            build(&copy, "src/Shop.csproj", "net8.0", library),
            build(&copy, "tests/Tests.csproj", "net8.0", tests),
        ];
        let measured = measure(&copy, &builds, &[], sources(&["A.cs", "Help.cs"]));
        assert_eq!(measured.sources, ["A.cs"]);
        assert_eq!(measured.manifest.points.len(), 1);
        let proved = [0, 1, 2].map(|probe| measured.probes.contains_key(&probe));
        assert_eq!(proved, [true, true, false]);
    }

    /// What a project has from somewhere else is not the copy's, and one may
    /// have no file of its own.
    #[test]
    fn a_file_from_outside_the_copy_is_not_measured() {
        let copy = copy(&[("A.cs", b"class A { }\n")]);
        let functions = json!({"functions": [[0, 0, 5, null]]});
        let longer = format!("{}-of-another/A.cs", copy.display());
        let code = ["/A.cs", &longer].map(|path| file(Path::new(path), functions.clone()));
        let builds = [
            build(&copy, "A.csproj", "net8.0", json!({"files": code})),
            build(&copy, "B.csproj", "net8.0", json!({})),
        ];
        let measured = measure(&copy, &builds, &[], sources(&["A.cs"]));
        assert_eq!(measured.sources, [""; 0]);
        assert_eq!(measured.manifest.points.len(), 0);
    }

    /// The project's own list of what to measure goes before what was found.
    #[test]
    fn only_the_sources_asked_for_are_measured() {
        let copy = copy(&[("src/A.cs", b""), ("lib/B.cs", b"")]);
        let roots = |named: &str| ExplicitSourceRoots::resolve(&copy, &[named.to_owned()]).unwrap();
        let measured = |named: &str| {
            let files = sources(&["lib/B.cs", "src/A.cs"]);
            let code = ["lib/B.cs", "src/A.cs"].map(|path| file(&copy.join(path), json!({})));
            let builds = [build(&copy, "All.csproj", "net8.0", json!({"files": code}))];
            let roots = roots(named);
            let trouble = BTreeMap::new();
            measured(&copy, &builds, &[], files, Some(&roots), &trouble)
        };
        assert_eq!(measured("src").unwrap().sources, ["src/A.cs"]);
        std::fs::create_dir(copy.join("empty")).unwrap();
        let refused = measured("empty").err().unwrap();
        assert!(refused.contains("empty"), "{refused}");
    }

    /// What the builds of a run left: where each project's map is. One that
    /// the SDK's own compiler compiled has none.
    #[test]
    fn a_run_s_builds_are_read_from_where_they_say() {
        let run = copy(&[
            ("maps/A.json", b"{"),
            ("projects/b", b"/elsewhere/B.json\n"),
        ]);
        assert_eq!(read_builds(&run).unwrap().len(), 0);
        std::fs::write(run.join("maps/C.json"), {
            let build = json!({
                "project": "C.csproj", "framework": "net8.0", "assembly": "C", "tests": true,
                "unmeasured": [], "untold": [], "files": [], "cases": [],
            });
            build.to_string()
        })
        .unwrap();
        let note = |name: &str, map: &str| {
            let map = run.join(map).display().to_string();
            std::fs::write(run.join("projects").join(name), map + "\n").unwrap();
        };
        note("c", "maps/C.json");
        let builds = read_builds(&run).unwrap();
        let assemblies = builds.iter().map(|build| build.assembly.as_str());
        assert_eq!(assemblies.collect::<Vec<_>>(), ["C"]);
        note("a", "maps/A.json");
        let error = read_builds(&run).unwrap_err();
        assert!(error.contains("A.json: EOF"), "{error}");
        let error = read_builds(&run.join("missing")).unwrap_err();
        assert!(error.contains("projects: "), "{error}");
    }
}
