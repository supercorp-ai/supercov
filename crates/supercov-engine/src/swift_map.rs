//! What the probes of a Swift run stand for: the obligations the rewriter
//! found in each source (`crate::swift_build::Records`), and which of them a
//! probe proves.
//!
//! One probe proves whatever follows from it. A function's first says that the
//! function was entered, that its statements up to the first that can leave it
//! ran, and which way the `if` around it went, so the code has few of them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::coverage_analysis::PointKind;
use crate::coverage_report::{
    BranchAlternativeMeta, BranchMeta, CoverageManifest, DecisionMeta, PointMeta,
};
use crate::csharp_map::without_comments;
use crate::fault_fs as fs;
use crate::go_instrumenter::{GoProbe, GoProbeTarget, stable_obligation_id};
use crate::source_discovery::{ExplicitSourceRoots, automatic_scope};
use crate::swift_build::{Decision, End, Package, Records};
use crate::swift_project::SwiftFiles;

const NOT_BUILT: &str = "not built by the test command";

type Span = (usize, usize);

/// A file's text and where each of its lines begins.
pub(crate) struct Text {
    text: String,
    lines: Vec<usize>,
}

impl Text {
    pub(crate) fn new(bytes: &[u8]) -> Self {
        // A character that is none stays as many bytes long.
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes
                .iter()
                .map(|byte| {
                    if byte.is_ascii() {
                        char::from(*byte)
                    } else {
                        '?'
                    }
                })
                .collect(),
        };
        let lines = memchr::memchr_iter(b'\n', bytes).map(|end| end + 1);
        Self {
            lines: std::iter::once(0).chain(lines).collect(),
            text,
        }
    }

    /// The line and in it the byte, both from 1.
    fn place(&self, at: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|start| *start <= at);
        (line, at - self.lines[line - 1] + 1)
    }

    pub(crate) fn between(&self, (start, end): Span) -> &str {
        self.text.get(start..end).unwrap_or_default()
    }

    /// The line and in it the UTF-16 unit, both from 1.
    pub(crate) fn place_in_units(&self, at: usize) -> (u32, u32) {
        let (line, _) = self.place(at);
        let before = self.between((self.lines[line - 1], at));
        (line as u32, before.encode_utf16().count() as u32 + 1)
    }

    fn first_line(&self, span: Span) -> String {
        let line = self.between(span).trim().lines().next();
        line.unwrap_or_default().trim_end().to_owned()
    }

    /// A decision's conditions and what joins them, without the comments
    /// between: which run would show a condition deciding is read from this.
    fn joined(&self, (start, end): Span, conditions: &[Span]) -> String {
        let mut text = String::new();
        let mut at = start;
        for condition in conditions {
            text.push_str(&without_comments(self.between((at, condition.0))));
            text.push_str(self.between(*condition));
            at = condition.1;
        }
        text.push_str(&without_comments(self.between((at, end))));
        text.trim().to_owned()
    }
}

/// How a decision ended, as `owned_evidence::unpack_vector` reads it.
fn vector(end: &End) -> u64 {
    let values = end.values.iter().enumerate();
    values.fold(u64::from(end.outcome) << 48, |vector, (index, value)| {
        vector
            | match value {
                0 => 1 << index,
                1 => 1 << index | 1 << (24 + index),
                _ => 0,
            }
    })
}

/// A limit that is a boundary of what can be measured, and not a hole in what
/// was.
fn is_boundary(kind: &str) -> bool {
    matches!(kind, "swift-initial-value" | "swift-macro")
}

/// What is measured, and which probes prove it.
pub(crate) struct Measured {
    pub(crate) manifest: CoverageManifest,
    pub(crate) probes: BTreeMap<u64, GoProbe>,
    /// By each probe of the run, the entries of `probes` that it proves.
    pub(crate) proves: Vec<Vec<u32>>,
    /// Conditions per decision, in the manifest's order.
    pub(crate) widths: Vec<u8>,
    /// Each with its text.
    pub(crate) sources: BTreeMap<String, Text>,
    /// The first probe of each package.
    pub(crate) bases: Vec<usize>,
    /// The file of each method XCTest may run, by its class and its name, and
    /// of each class by its first.
    cases: BTreeMap<(String, String), String>,
}

impl Measured {
    pub(crate) fn file_of(&self, class: &str, method: &str) -> Option<&str> {
        let of = |method: &str| self.cases.get(&(class.to_owned(), method.to_owned()));
        // One that a class has from another is written there.
        of(method).or_else(|| of("")).map(String::as_str)
    }

    /// Notes that any of the probes `by` prove `target`; its number.
    fn prove(
        &mut self,
        by: impl IntoIterator<Item = usize>,
        at: usize,
        target: GoProbeTarget,
    ) -> u32 {
        let number = self.probes.len() as u32;
        let id = u64::from(number);
        self.probes.insert(
            id,
            GoProbe {
                id,
                target,
                at,
                by: Vec::new(),
            },
        );
        by.into_iter()
            .for_each(|probe| self.proves[probe].push(number));
        number
    }

    fn point(
        &mut self,
        file: &str,
        text: &Text,
        span: Span,
        kind: PointKind,
        label: Option<&str>,
    ) -> String {
        let name = match kind {
            PointKind::Statement => "statement",
            PointKind::Function => "function",
        };
        let id = stable_obligation_id("swift", file, name, span.0, span.1);
        let (line, column) = text.place(span.0);
        self.manifest.points.push(PointMeta {
            id: id.clone(),
            kind,
            file: file.to_owned(),
            line,
            column,
            source: text.first_line(span),
            label: label.map(str::to_owned),
        });
        id
    }

    /// Adds a branch and returns the number of each of its arms.
    fn branch(
        &mut self,
        place: (&str, &Text, Span),
        (id, kind): (String, &str),
        arms: &[(&str, &str, Vec<usize>)],
    ) -> Vec<u32> {
        let (file, text, span) = place;
        let (line, column) = text.place(span.0);
        let alternatives = arms.iter().map(|(key, label, _)| BranchAlternativeMeta {
            id: format!("{id}:{key}"),
            label: (*label).to_owned(),
        });
        self.manifest.branches.push(BranchMeta {
            id: id.clone(),
            kind: kind.to_owned(),
            file: file.to_owned(),
            line,
            column,
            source: text.first_line(span),
            alternatives: alternatives.collect(),
        });
        arms.iter()
            .map(|(key, _, by)| {
                let target = GoProbeTarget::Alternative {
                    branch: id.clone(),
                    alternative: format!("{id}:{key}"),
                };
                self.prove(by.iter().copied(), span.0, target)
            })
            .collect()
    }

    fn decision(&mut self, file: &str, text: &Text, base: usize, found: &Decision) {
        let span = (found.start, found.end);
        let id = |kind: &str| stable_obligation_id("swift", file, kind, span.0, span.1);
        let of = |by: &[u32]| by.iter().map(|probe| base + *probe as usize).collect();
        let several = !found.conditions.is_empty();
        // The report gives a decision a branch of this name, unless it has
        // one.
        let name = if several {
            format!("{}:outcome", id("decision"))
        } else {
            id("branch")
        };
        let arms = [
            ("true", "true", of(&found.yes)),
            ("false", "false", of(&found.no)),
        ];
        let sides = self.branch((file, text, span), (name, &found.kind), &arms);
        if !several {
            return;
        }
        let decision = self.manifest.decisions.len() as u32;
        for end in &found.ends {
            let target = GoProbeTarget::End {
                decision,
                vector: vector(end),
                alternative: sides[usize::from(!end.outcome)],
            };
            self.prove(of(&end.by), span.0, target);
        }
        self.widths.push(found.conditions.len() as u8);
        let (line, column) = text.place(span.0);
        let conditions = found.conditions.iter();
        self.manifest.decisions.push(DecisionMeta {
            id: id("decision"),
            file: file.to_owned(),
            line,
            column,
            source: text.joined(span, &found.conditions),
            conditions: conditions
                .map(|condition| text.between(*condition).to_owned())
                .collect(),
            kind: found.kind.clone(),
        });
    }

    /// Adds one file, whose first probe is `base`.
    fn add(&mut self, file: &str, text: &Text, base: usize, records: &Records) {
        let of = |by: &[u32]| {
            by.iter()
                .map(|probe| base + *probe as usize)
                .collect::<Vec<_>>()
        };
        for function in &records.functions {
            let span = (function.start, function.end);
            let id = self.point(file, text, span, PointKind::Function, Some(&function.name));
            self.prove(of(&function.by), span.0, GoProbeTarget::Function { id });
        }
        for statement in &records.statements {
            let span = (statement.start, statement.end);
            let id = self.point(file, text, span, PointKind::Statement, None);
            self.prove(of(&statement.by), span.0, GoProbeTarget::Statement { id });
        }
        for branch in &records.branches {
            let span = (branch.start, branch.end);
            let id = stable_obligation_id("swift", file, &branch.kind, span.0, span.1);
            let arms = branch.arms.iter();
            let arms = arms.map(|arm| (arm.key.as_str(), arm.label.as_str(), of(&arm.by)));
            let arms = arms.collect::<Vec<_>>();
            self.branch((file, text, span), (id, &branch.kind), &arms);
        }
        for decision in &records.decisions {
            self.decision(file, text, base, decision);
        }
        for limit in &records.limits {
            let span = (limit.start, limit.end);
            let (line, column) = text.place(span.0);
            let mut limitation = json!({
                "id": stable_obligation_id("swift", file, &limit.kind, span.0, span.1),
                "kind": limit.kind,
                "file": file,
                "source": text.first_line(span),
                "line": line,
                "column": column,
                "reason": limit.reason,
            });
            if is_boundary(&limit.kind) {
                limitation["blocking"] = false.into();
            }
            self.manifest.limitations.push(limitation);
        }
    }

    /// Puts what was found into the order it is written in.
    fn sort(&mut self) {
        let manifest = &mut self.manifest;
        manifest
            .points
            .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
        manifest
            .branches
            .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
        let place = |limit: &Value| {
            let number = |key: &str| limit[key].as_u64();
            (limit["file"].to_string(), number("line"), number("column"))
        };
        manifest.limitations.sort_by_key(place);
    }
}

/// What a run of `packages` measured.
pub(crate) fn measured(
    packages: &[(PathBuf, Package)],
    mut files: SwiftFiles,
    roots: Option<&ExplicitSourceRoots>,
) -> Result<Measured, String> {
    if let Some(roots) = roots {
        roots.narrow(&mut files.sources, &mut files.excluded, String::as_str);
        roots.refuse_if_empty(files.sources.len(), "Swift")?;
    }
    let mut measured = Measured {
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
        proves: Vec::new(),
        widths: Vec::new(),
        sources: BTreeMap::new(),
        bases: Vec::new(),
        cases: BTreeMap::new(),
    };
    for (place, package) in packages {
        let first = measured.proves.len();
        measured.bases.push(first);
        measured
            .proves
            .resize_with(first + package.next as usize, Vec::new);
        for (file, source) in &package.files {
            if files.sources.binary_search(file).is_err() {
                continue;
            }
            let path = place.join("authored").join(file);
            // fault-site: swift-map.measured
            let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            let base = first + source.base as usize;
            let text = Text::new(&bytes);
            measured.add(file, &text, base, &source.records);
            measured.sources.insert(file.clone(), text);
        }
        for (file, cases) in &package.cases {
            for case in &cases.found {
                for method in [case.method.as_str(), ""] {
                    let key = (case.class.clone(), method.to_owned());
                    let place = || file.clone();
                    measured.cases.entry(key).or_insert_with(place);
                }
            }
        }
    }
    measured.sort();
    let missing = files.sources.iter();
    let missing = missing.filter(|file| !measured.sources.contains_key(file.as_str()));
    let missing = missing.map(|file| (file.clone(), NOT_BUILT));
    let excluded = files.excluded.iter().cloned().chain(missing);
    let excluded = excluded.collect::<Vec<_>>();
    let scope = match roots {
        Some(roots) => roots
            .scope(
                &measured.sources.keys().cloned().collect::<Vec<_>>(),
                &excluded,
            )
            .map_err(|error| error.to_string())?,
        None => {
            let compiled = "compiled by the test command's build";
            let sources = measured.sources.keys();
            automatic_scope(
                sources.map(|file| (file.clone(), compiled.to_owned())),
                excluded
                    .into_iter()
                    .map(|(file, reason)| (file, reason.to_owned())),
            )
        }
    };
    measured.manifest.scope = Some(serde_json::to_value(scope).expect("plain data serializes"));
    Ok(measured)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_in_a_text_that_is_no_utf8_stays_where_it_is() {
        let text = Text::new(b"a\xff\nb = 1  \nc");
        assert_eq!(text.text, "a?\nb = 1  \nc");
        assert_eq!(text.place(1), (1, 2));
        assert_eq!(text.place(3), (2, 1));
        assert_eq!(text.first_line((3, 12)), "b = 1");
        assert_eq!(text.between((3, 99)), "");
        assert_eq!(text.first_line((3, 99)), "");
    }

    #[test]
    fn conditions_are_joined_without_the_comments_between() {
        let text = Text::new(b"a /* one */ && b // two\n && c /* three */");
        let joined = text.joined((0, text.text.len()), &[(0, 1), (15, 16), (28, 29)]);
        assert_eq!(
            joined.split_whitespace().collect::<Vec<_>>(),
            ["a", "&&", "b", "&&", "c"]
        );
        assert_eq!(text.joined((0, 14), &[]), "a  &&");
    }

    /// A file may have limits and nothing else, a decision no way through it,
    /// and a package no file.
    #[test]
    fn what_a_file_does_not_have_is_not_in_the_report() {
        let name = format!("supercov-swift-map-{}", std::process::id());
        let place = std::env::temp_dir().join(name);
        let file = place.join("authored/a.swift");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "let a = b && c\n").unwrap();
        let limit = |kind: &str| json!({ "kind": kind, "start": 0, "end": 5, "reason": "so" });
        let records = json!({
            "functions": [], "statements": [], "branches": [],
            "decisions": [{
                "kind": "if", "start": 8, "end": 14, "conditions": [[8, 9], [13, 14]],
                "ends": [], "yes": [], "no": [],
            }],
            "limits": [limit("swift-initial-value"), limit("swift-other")],
        });
        let mut package = Package::default();
        let source = json!({
            "base": 0, "room": 0, "slots": 0, "records": records, "mutants": [],
            "groups": [], "places": [], "declares": false, "of": "",
        });
        package
            .files
            .insert("a.swift".into(), serde_json::from_value(source).unwrap());
        let files = SwiftFiles {
            sources: vec!["a.swift".into()],
            ..SwiftFiles::default()
        };
        let packages = [
            (place.clone(), package),
            (place.clone(), Package::default()),
        ];
        let measured = measured(&packages, files, None).unwrap();
        let blocking = measured.manifest.limitations.iter();
        let blocking = blocking.map(|limit| (limit["kind"].as_str(), limit["blocking"].as_bool()));
        assert_eq!(
            blocking.collect::<Vec<_>>(),
            [
                (Some("swift-initial-value"), Some(false)),
                (Some("swift-other"), None)
            ]
        );
        assert_eq!(measured.manifest.decisions[0].conditions, ["b", "c"]);
        fs::remove_dir_all(&place).unwrap();
    }
}
