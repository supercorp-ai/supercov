//! The lines a change added or modified, as `--diff <base>` reads them, and
//! which of a run's obligations sit on them.
//!
//! One reader for every query that takes `--diff`: `check`, `gaps`, `file`,
//! `mutants` and `report`. The obligations counted are the run's own, kept
//! to the changed lines (`CoverageView::on_lines`), so comments, blank lines
//! and declarations are left out because the language adapter left them
//! out, not because this module guessed at syntax it does not parse.
//!
//! Git invocation lives at the edge, in the CLI. Everything here is a pure
//! function of a diff and a run view, so the cases that matter -- renames,
//! deletions, comment-only changes, files absent from the recording -- are
//! testable without a repository.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::run_view::RunView;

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

/// The lines a change added or modified, by file, as `--diff <base>` reads
/// them from git, and what they were read against.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeDiff {
    /// The ref asked for (`origin/main`).
    pub base: String,
    /// Where the change left it.
    pub merge_base: String,
    /// The commit the run measured, compared with the merge base; `None`
    /// where the working tree was, as for a run with uncommitted changes.
    pub commit: Option<String>,
    /// Added and modified lines, 1-based, by file as the run names it.
    pub changed: BTreeMap<String, BTreeSet<u32>>,
    /// Files the change added whole that git does not track yet: every line.
    pub untracked: BTreeSet<String>,
}

/// What `--diff` was read against, in a reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffRead {
    pub base: String,
    pub merge_base: String,
    /// The commit compared with the merge base, or null for the working
    /// tree.
    pub commit: Option<String>,
}

impl ChangeDiff {
    /// Whether any of lines `start..=end` of `file` is one the change added
    /// or modified.
    pub fn touches(&self, file: &str, start: u32, end: u32) -> bool {
        self.untracked.contains(file)
            || self
                .changed
                .get(file)
                .is_some_and(|lines| lines.range(start..=end).next().is_some())
    }

    /// Whether an obligation of `file` that starts on `line`, and whose
    /// source is `source`, is on the change.
    ///
    /// An obligation counts where `file` and `gaps` list it: on the line it
    /// starts on. A decision is the exception, since each of its conditions
    /// can sit on a line of its own: it counts when any line of its condition
    /// changed. A function or a loop whose body changed is not on the change
    /// by its body alone -- the changed lines in the body are, each on its
    /// own -- or a loop never skipped would make every edit inside it a gap
    /// of its author's.
    pub fn holds(&self, file: &str, line: usize, decision_source: Option<&str>) -> bool {
        let start = u32::try_from(line).unwrap_or(u32::MAX);
        let spans = decision_source.map_or(0, |source| source.matches('\n').count());
        let end = start.saturating_add(u32::try_from(spans).unwrap_or(u32::MAX));
        self.touches(file, start, end)
    }

    /// Whether `file` changed at all.
    pub fn changes(&self, file: &str) -> bool {
        self.untracked.contains(file) || self.changed.contains_key(file)
    }

    pub fn read(&self) -> DiffRead {
        DiffRead {
            base: self.base.clone(),
            merge_base: self.merge_base.clone(),
            commit: self.commit.clone(),
        }
    }
}

/// The files the change touched that look like this project's source and
/// that the run never measured: an untested change, not one with nothing to
/// test. A changed README, lockfile or test is no coverage gap, and a list
/// that is mostly those stops being read.
pub fn unmeasured_files(view: &RunView, diff: &ChangeDiff) -> Vec<String> {
    diff.changed
        .keys()
        .chain(&diff.untracked)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|path| view.file(path).is_none() && view.looks_like_source(path))
        .cloned()
        .collect()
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

/// Render GitHub Actions annotations for a changed-lines view's lines no
/// test ran, capped.
///
/// `prefix` is where the run stood below the top of the repository (`web/`, or
/// nothing): a workflow finds a file by its name from the top.
pub fn annotations(view: &RunView, cap: usize, prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    for file in &view.files {
        for (start, end) in ranges(&file.uncovered_lines) {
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
    use crate::run_view::{Applicability, FileView, Metric, MetricView, RUN_VIEW_SCHEMA_VERSION};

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
            unmeasured: 0,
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
    fn changed_source_the_run_never_measured_is_named() {
        // Silently treating it as zero uncovered lines would report success
        // for code that nothing ran. A document, a lockfile and a test in a
        // directory nothing is measured in are no coverage gaps: announcing
        // them would bury the one file that is.
        let run = view(vec![file("src/a.ts", 1, &[2], &[])]);
        let diff = ChangeDiff {
            changed: BTreeMap::from([
                ("src/a.ts".into(), BTreeSet::from([2])),
                ("README.md".into(), BTreeSet::from([1])),
                ("package-lock.json".into(), BTreeSet::from([2])),
                ("tests/a.test.ts".into(), BTreeSet::from([3])),
            ]),
            untracked: BTreeSet::from(["src/new.ts".into()]),
            ..ChangeDiff::default()
        };
        assert_eq!(unmeasured_files(&run, &diff), ["src/new.ts"]);
        assert!(diff.changes("src/new.ts") && diff.changes("README.md"));
        assert!(!diff.changes("src/b.ts"));
    }

    #[test]
    fn an_obligation_is_on_the_change_by_its_first_line_and_a_decision_by_any() {
        let diff = ChangeDiff {
            changed: BTreeMap::from([("src/a.ts".into(), BTreeSet::from([5]))]),
            ..ChangeDiff::default()
        };
        assert!(diff.holds("src/a.ts", 5, None));
        // A loop that starts on line 4 is not the change's for its body.
        assert!(!diff.holds("src/a.ts", 4, None));
        // A condition split over lines 4 and 5 is.
        assert!(diff.holds("src/a.ts", 4, Some("a &&\n b")));
        assert!(!diff.holds("src/a.ts", 3, Some("a &&\n b")));
        assert!(!diff.holds("src/b.ts", 5, None));
        // A file git does not track yet is new, every line of it.
        let untracked = ChangeDiff {
            untracked: BTreeSet::from(["src/n.ts".into()]),
            ..ChangeDiff::default()
        };
        assert!(untracked.holds("src/n.ts", 40, None));
    }

    #[test]
    fn adjacent_misses_become_one_annotation_and_the_transport_is_escaped() {
        // A file name carrying a comma, colon or newline would otherwise end
        // the workflow command early and let the rest be read as a new one.
        let run = view(vec![file("a,b:c.ts", 5, &[1, 2, 3, 4, 9], &[2, 3, 4, 9])]);
        assert_eq!(ranges(&run.files[0].uncovered_lines), [(2, 4), (9, 9)]);
        let rendered = annotations(&run, 10, "");
        assert_eq!(rendered.len(), 2);
        assert!(rendered[0].contains("file=a%2Cb%3Ac.ts"), "{}", rendered[0]);
        assert!(rendered[0].contains("line=2,endLine=4"), "{}", rendered[0]);
        assert!(!rendered[0].contains("\n"));
        assert_eq!(annotations(&run, 1, "").len(), 1, "the cap is honoured");
        assert_eq!(escape_message("a\nb%c"), "a%0Ab%25c");
    }
}
