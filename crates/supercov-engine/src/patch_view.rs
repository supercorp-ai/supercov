//! Changed-line coverage: are the lines this change touches tested?
//!
//! The denominator is the part that has to be right. It is the intersection of
//! two facts already established elsewhere: the lines a patch added or
//! modified, and the lines the run's language adapter decided were executable.
//! Taking the intersection means comments, blank lines and declarations are
//! excluded because the adapter already excluded them, not because this module
//! guessed at syntax it does not parse.
//!
//! Git invocation lives at the edge, in the CLI. Everything here is a pure
//! function of a diff and a run view, so the cases that matter -- renames,
//! deletions, comment-only changes, files absent from the recording -- are
//! testable without a repository.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::run_view::{Metric, RunView};

/// Added and modified lines per file, as a unified diff describes them.
pub type ChangedLines = BTreeMap<String, BTreeSet<usize>>;

/// Parse `git diff --unified=0` output into the lines each file gained.
///
/// Only the post-image side is read. A deleted line has no line in the new
/// file to cover, and counting it would ask a patch to test code it removed.
///
/// A hunk's header says how many old and new lines follow it, and those
/// lines are read as lines, whatever they start with: an added line that
/// reads `++ x` comes out as `+++ x`, which is not a file header there.
pub fn changed_lines(diff: &str) -> ChangedLines {
    let mut changed = ChangedLines::new();
    let mut file: Option<String> = None;
    // Lines of the current hunk still to come, old and new.
    let mut pending = (0_usize, 0_usize);
    for line in diff.lines() {
        if pending != (0, 0) {
            let consumed = match line.as_bytes().first() {
                Some(b'-') => {
                    pending.0 = pending.0.saturating_sub(1);
                    true
                }
                Some(b'+') => {
                    pending.1 = pending.1.saturating_sub(1);
                    true
                }
                Some(b' ') => {
                    pending = (pending.0.saturating_sub(1), pending.1.saturating_sub(1));
                    true
                }
                // `\ No newline at end of file` belongs to the line before.
                Some(b'\\') => true,
                _ => {
                    pending = (0, 0);
                    false
                }
            };
            if consumed {
                continue;
            }
        }
        if line.starts_with("diff --git ") {
            file = None;
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            // `/dev/null` is a deletion; it has no post-image to attribute to.
            file = rest
                .strip_prefix("b/")
                .or(Some(rest))
                .filter(|path| *path != "/dev/null")
                .map(|path| path.trim_end().to_owned());
            continue;
        }
        let Some(rest) = line.strip_prefix("@@ ") else {
            continue;
        };
        // "@@ -12,0 +13,4 @@" -- each side is start[,count], count
        // defaulting to 1 and 0 meaning nothing on that side.
        let side = |sign: char| {
            let part = rest
                .split_whitespace()
                .find(|part| part.starts_with(sign))?;
            let mut numbers = part[1..].split(',');
            let start = numbers
                .next()
                .and_then(|start| start.parse::<usize>().ok())?;
            let count = match numbers.next() {
                Some(count) => count.parse::<usize>().ok()?,
                None => 1,
            };
            Some((start, count))
        };
        let old = side('-').map_or(0, |(_, count)| count);
        let Some((start, count)) = side('+') else {
            pending = (old, 0);
            continue;
        };
        pending = (old, count);
        let Some(file) = file.as_ref() else {
            continue;
        };
        if count == 0 {
            continue;
        }
        changed
            .entry(file.clone())
            .or_default()
            .extend(start..start + count);
    }
    changed
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchFile {
    pub file: String,
    /// Changed lines the run measured, in source order.
    pub executable: Vec<usize>,
    pub uncovered: Vec<usize>,
    /// The file changed but the run never measured it. That is not the same as
    /// a file with no executable change, and calling it zero uncovered lines
    /// would report success for code nothing ran.
    pub missing_from_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchView {
    pub schema_version: u32,
    pub run: String,
    pub covered: usize,
    pub eligible: usize,
    pub files: Vec<PatchFile>,
    /// Files that changed and are absent from the run, named so the reader can
    /// tell an untested change from an unmeasured one.
    pub missing_from_run: Vec<String>,
}

impl PatchView {
    /// No executable line changed. Honest absence, not a perfect score: a
    /// comment-only patch should say so rather than claim full coverage.
    pub fn is_empty(&self) -> bool {
        self.eligible == 0
    }

    pub fn meets(&self, floor_ppm: u64) -> bool {
        u128::from(self.covered as u64) * 1_000_000
            >= u128::from(floor_ppm) * u128::from(self.eligible as u64)
    }

    pub fn percentage(&self) -> Option<f64> {
        (self.eligible > 0).then(|| self.covered as f64 * 100.0 / self.eligible as f64)
    }
}

/// Intersect a patch with what the run measured.
pub fn build(view: &RunView, changed: &ChangedLines) -> PatchView {
    let measured = view
        .files
        .iter()
        .map(|file| {
            let uncovered = file
                .uncovered_lines
                .iter()
                .copied()
                .collect::<BTreeSet<_>>();
            let eligible = file.metric(Metric::Lines).eligible;
            (file.file.as_str(), (uncovered, eligible))
        })
        .collect::<BTreeMap<_, _>>();

    let mut files = Vec::new();
    let mut missing = Vec::new();
    let (mut covered, mut eligible) = (0_usize, 0_usize);
    for (path, lines) in changed {
        let Some((uncovered_lines, _)) = measured.get(path.as_str()) else {
            // Only product source is worth reporting as unmeasured. A changed
            // README, lockfile or test is not a coverage gap, and a list that
            // is mostly those stops being read -- which costs more than the
            // occasional new file it would have caught.
            if view.looks_like_source(path) {
                missing.push(path.clone());
                files.push(PatchFile {
                    file: path.clone(),
                    executable: Vec::new(),
                    uncovered: Vec::new(),
                    missing_from_run: true,
                });
            }
            continue;
        };
        // A changed line is executable exactly when the run measured it. The
        // run view lists a file's uncovered measured lines; every other
        // measured line in it was covered, so membership of the file plus the
        // adapter's own line set is what decides this.
        let executable = lines
            .iter()
            .copied()
            .filter(|line| view.measured_line(path, *line))
            .collect::<Vec<_>>();
        let uncovered = executable
            .iter()
            .copied()
            .filter(|line| uncovered_lines.contains(line))
            .collect::<Vec<_>>();
        covered += executable.len() - uncovered.len();
        eligible += executable.len();
        if !executable.is_empty() {
            files.push(PatchFile {
                file: path.clone(),
                executable,
                uncovered,
                missing_from_run: false,
            });
        }
    }
    PatchView {
        schema_version: crate::run_view::RUN_VIEW_SCHEMA_VERSION,
        run: view.run.clone(),
        covered,
        eligible,
        files,
        missing_from_run: missing,
    }
}

/// Collapse consecutive uncovered lines into inclusive ranges, so a block of
/// twenty untested lines is one annotation rather than twenty.
pub fn ranges(lines: &[usize]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for line in lines {
        match out.last_mut() {
            Some(last) if last.1 + 1 == *line => last.1 = *line,
            _ => out.push((*line, *line)),
        }
    }
    out
}

/// Escape a value for a GitHub Actions workflow command.
///
/// The transport is line based and delimits properties with `,` and `::`, so
/// an unescaped newline or colon in a path does not merely look wrong -- it
/// ends the command early and lets the remainder be read as a new one.
pub fn escape_property(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
        .replace(':', "%3A")
        .replace(',', "%2C")
}

pub fn escape_message(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Render GitHub Actions annotations for the uncovered ranges, capped.
///
/// `prefix` is where the run stood below the top of the repository (`web/`, or
/// nothing): a workflow finds a file by its name from the top.
pub fn annotations(view: &PatchView, cap: usize, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    for file in &view.files {
        for (start, end) in ranges(&file.uncovered) {
            if out.len() == cap {
                return out;
            }
            let lines = if start == end {
                format!("line {start}")
            } else {
                format!("lines {start} to {end}")
            };
            out.push(format!(
                "::warning file={},line={},endLine={}::{}",
                escape_property(&format!("{prefix}{}", file.file)),
                start,
                end,
                escape_message(&format!(
                    "Changed {lines} not covered by the selected tests."
                )),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_view::{Applicability, FileView, MetricView, RUN_VIEW_SCHEMA_VERSION};

    fn file(name: &str, eligible: usize, measured: &[usize], uncovered: &[usize]) -> FileView {
        FileView {
            file: name.into(),
            metrics: vec![MetricView {
                metric: Metric::Lines,
                covered: eligible - uncovered.len(),
                eligible,
                applicability: Applicability::Measured,
            }],
            measured_lines: measured.to_vec(),
            uncovered_lines: uncovered.to_vec(),
            missing_branches: Vec::new(),
            missing_conditions: Vec::new(),
            functions: Vec::new(),
            branches: Vec::new(),
            conditions: Vec::new(),
            points: Vec::new(),
            branch_sites: Vec::new(),
        }
    }

    fn view(files: Vec<FileView>) -> RunView {
        let source_neighbourhoods = files
            .iter()
            .filter_map(|file| {
                let (directory, name) = file.file.rsplit_once('/').unwrap_or(("", &file.file));
                let (_, extension) = name.rsplit_once('.')?;
                Some((directory.to_owned(), extension.to_owned()))
            })
            .collect();
        RunView {
            not_measured: Vec::new(),
            source_neighbourhoods,
            schema_version: RUN_VIEW_SCHEMA_VERSION,
            run: "run_1".into(),
            generated_at: "now".into(),
            suite_passed: true,
            stale: false,
            stale_reasons: Vec::new(),
            complete: true,
            limitations: Vec::new(),
            totals: Vec::new(),
            files,
        }
    }

    #[test]
    fn only_the_post_image_of_a_diff_becomes_a_denominator() {
        // A deleted line has nothing left to cover, and a pure deletion hunk
        // (`+21,0`) must not claim line 21 of the new file.
        let diff = "\
diff --git a/src/a.ts b/src/a.ts
--- a/src/a.ts
+++ b/src/a.ts
@@ -1,2 +1,3 @@
-one
-two
+one
+two
+three
@@ -20,4 +21,0 @@
-a
-b
-c
-d
diff --git a/src/gone.ts b/src/gone.ts
deleted file mode 100644
--- a/src/gone.ts
+++ /dev/null
@@ -1,5 +0,0 @@
-1
-2
-3
-4
-5
diff --git a/src/b.ts b/src/b.ts
--- a/src/b.ts
+++ b/src/b.ts
@@ -7 +7 @@
-x
+y
@@ -9 @@
-z
@@ -10 +x,2 @@
";
        let changed = changed_lines(diff);
        assert_eq!(changed["src/a.ts"], BTreeSet::from([1, 2, 3]));
        // A hunk with no new side, or one that names no line, adds none.
        assert_eq!(changed["src/b.ts"], BTreeSet::from([7]));
        assert!(!changed.contains_key("/dev/null"));
        assert!(!changed.contains_key("src/gone.ts"));
    }

    /// What a hunk's lines say is content, whatever it starts with; a
    /// renamed file's lines are its new name's; a new file is all added;
    /// the marker of a last line without a newline is no line.
    #[test]
    fn a_diff_is_read_hunk_by_hunk() {
        let diff = "\
diff --git a/src/old.ts b/src/new.ts
similarity index 90%
rename from src/old.ts
rename to src/new.ts
--- a/src/old.ts
+++ b/src/new.ts
@@ -3 +3,2 @@
--- not a header
+++ not a header either
+const added = 1;
diff --git a/src/same.ts b/src/moved.ts
similarity index 100%
rename from src/same.ts
rename to src/moved.ts
diff --git a/src/fresh.ts b/src/fresh.ts
new file mode 100644
--- /dev/null
+++ b/src/fresh.ts
@@ -0,0 +1,2 @@
+export const a = 1;
+export const b = 2;
\\ No newline at end of file
diff --git a/src/tail.ts b/src/tail.ts
--- a/src/tail.ts
+++ b/src/tail.ts
@@ -4 +4 @@
-end
\\ No newline at end of file
+end;
\\ No newline at end of file
";
        let changed = changed_lines(diff);
        assert_eq!(
            changed,
            ChangedLines::from([
                ("src/fresh.ts".to_owned(), BTreeSet::from([1, 2])),
                ("src/new.ts".to_owned(), BTreeSet::from([3, 4])),
                ("src/tail.ts".to_owned(), BTreeSet::from([4])),
            ])
        );
    }

    /// A hunk's context lines are counted on both sides; a hunk cut short by
    /// the next file's header ends there; a header whose new side does not
    /// read names no line.
    #[test]
    fn a_hunk_ends_where_its_lines_do_and_an_unreadable_header_names_none() {
        let diff = "\
diff --git a/src/a.ts b/src/a.ts
--- a/src/a.ts
+++ b/src/a.ts
@@ -1,3 +1,4 @@
 before
+added
 after
 last
@@ -9,2 +10,3 @@
+cut short
diff --git a/src/b.ts b/src/b.ts
--- a/src/b.ts
+++ b/src/b.ts
@@ -1 +x @@
@@ -2 +3,y @@
@@ -5 +5 @@
+read
";
        assert_eq!(
            changed_lines(diff),
            ChangedLines::from([
                (
                    "src/a.ts".to_owned(),
                    BTreeSet::from([1, 2, 3, 4, 10, 11, 12])
                ),
                ("src/b.ts".to_owned(), BTreeSet::from([5])),
            ])
        );
    }

    #[test]
    fn the_denominator_is_the_adapter_s_executable_lines_not_every_changed_line() {
        // Lines 1 and 5 are comments as far as the adapter is concerned: it
        // never measured them, so they are not obligations this patch failed.
        let run = view(vec![file("src/a.ts", 3, &[2, 3, 4], &[3])]);
        let changed = ChangedLines::from([("src/a.ts".into(), BTreeSet::from([1, 2, 3, 5]))]);
        let patch = build(&run, &changed);
        assert_eq!(patch.files[0].executable, [2, 3]);
        assert_eq!(patch.files[0].uncovered, [3]);
        assert_eq!((patch.covered, patch.eligible), (1, 2));
        assert!(!patch.meets(1_000_000));
        assert!(patch.meets(500_000));
    }

    #[test]
    fn a_comment_only_change_is_empty_rather_than_perfect() {
        // Reporting 100% here would claim a patch was tested when nothing
        // testable changed. The distinction is the point.
        let run = view(vec![file("src/a.ts", 2, &[2, 3], &[])]);
        let changed = ChangedLines::from([("src/a.ts".into(), BTreeSet::from([1, 9]))]);
        let patch = build(&run, &changed);
        assert!(patch.is_empty());
        assert_eq!(patch.percentage(), None);
        assert!(patch.files.is_empty());
    }

    #[test]
    fn changed_source_the_run_never_measured_is_named_not_counted_as_covered() {
        // Silently treating it as zero uncovered lines would report success
        // for code that nothing ran.
        let run = view(vec![file("src/a.ts", 1, &[2], &[])]);
        let changed = ChangedLines::from([("src/new.ts".into(), BTreeSet::from([1, 2]))]);
        let patch = build(&run, &changed);
        assert_eq!(patch.missing_from_run, ["src/new.ts"]);
        assert!(patch.files[0].missing_from_run);
        assert_eq!((patch.covered, patch.eligible), (0, 0));

        // A document, a lockfile and a test in a directory nothing is measured
        // in are not coverage gaps. Announcing them would bury the one file
        // that is, which is how a useful list becomes an ignored one.
        let quiet = build(
            &run,
            &ChangedLines::from([
                ("README.md".into(), BTreeSet::from([1])),
                ("package-lock.json".into(), BTreeSet::from([2])),
                ("tests/a.test.ts".into(), BTreeSet::from([3])),
            ]),
        );
        assert!(
            quiet.missing_from_run.is_empty(),
            "{:?}",
            quiet.missing_from_run
        );
        assert!(quiet.files.is_empty());
    }

    #[test]
    fn adjacent_misses_become_one_annotation_and_the_transport_is_escaped() {
        // A file name carrying a comma, colon or newline would otherwise end
        // the workflow command early and let the rest be read as a new one.
        let run = view(vec![file("a,b:c.ts", 5, &[1, 2, 3, 4, 9], &[2, 3, 4, 9])]);
        let changed = ChangedLines::from([("a,b:c.ts".into(), BTreeSet::from([1, 2, 3, 4, 9]))]);
        let patch = build(&run, &changed);
        assert_eq!(ranges(&patch.files[0].uncovered), [(2, 4), (9, 9)]);
        let rendered = annotations(&patch, 10, "");
        assert_eq!(rendered.len(), 2);
        assert!(rendered[0].contains("file=a%2Cb%3Ac.ts"), "{}", rendered[0]);
        assert!(rendered[0].contains("line=2,endLine=4"), "{}", rendered[0]);
        assert!(!rendered[0].contains("\n"));
        assert_eq!(annotations(&patch, 1, "").len(), 1, "the cap is honoured");
        assert_eq!(escape_message("a\nb%c"), "a%0Ab%25c");
    }
}
