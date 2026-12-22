//! The order a mutant's candidate tests run in. The first kill ends its run,
//! so the likeliest to kill it go first: a test whose name shares words with
//! the mutated line and the lines beside it (`superClassOnlyValidForClasses`
//! for a `check` that says "only classes have super classes"), the rarer the
//! word among the tests' names the more it counts; a test of the test file
//! named after the source; and of two alike, the faster. The order decides
//! no verdict, only how soon it is known.
//!
//! Measured with every killing test of 427 kotlinpoet, 440 commons-cli
//! mutants known (2026-12-22): the tests run up to a first kill took 116 s
//! instead of 447 s, and 38 s instead of 77 s, against the named test file's
//! first and then the fastest.

use crate::strong_plan::PlannedTest;
use std::collections::{BTreeMap, HashMap};

/// A word is told by its first letters: `param` and `parameters` are one.
const LETTERS: usize = 4;
const SHORTEST: usize = 3;
/// What a word of the lines beside the mutant counts, of one on its own.
const BESIDE: f64 = 0.6;
/// What being in the test file named after the source counts, in words.
const OWN_FILE: f64 = 2.0;
/// Added to each test's time: starting one takes some.
const START_MS: u64 = 10;

/// The words each test's name and each source line hold, by number.
pub(crate) struct Order {
    /// How much each word counts: the fewer tests name it, the more.
    counts: Vec<f64>,
    tests: Vec<Vec<usize>>,
    lines: HashMap<String, Vec<Vec<usize>>>,
}

impl Order {
    /// Of `tests`, for mutants of `files`; `source` reads one of them, and a
    /// file it cannot read counts for nothing.
    pub(crate) fn new(
        tests: &[PlannedTest],
        files: &[&String],
        source: &(dyn Fn(&str) -> Option<String> + Sync),
    ) -> Self {
        let mut numbers = BTreeMap::<String, usize>::new();
        let mut named = Vec::<usize>::new();
        let tests = tests
            .iter()
            .map(|test| {
                let mut own = words(own_name(test.title.as_ref().unwrap_or(&test.name)))
                    .map(|word| {
                        let next = numbers.len();
                        *numbers.entry(word).or_insert(next)
                    })
                    .collect::<Vec<_>>();
                own.sort_unstable();
                own.dedup();
                named.resize(numbers.len(), 0);
                own.iter().for_each(|word| named[*word] += 1);
                own
            })
            .collect::<Vec<_>>();
        let counts = named
            .iter()
            .map(|named| (tests.len() as f64 / *named as f64).ln())
            .collect();
        let lines = crate::threads::parallel_map(files, |file| {
            let text = source(file).unwrap_or_default();
            let lines = text
                .lines()
                .map(|line| {
                    words(line)
                        .filter_map(|word| numbers.get(&word).copied())
                        .collect()
                })
                .collect();
            ((*file).clone(), lines)
        });
        Self {
            counts,
            tests,
            lines: lines.into_iter().collect(),
        }
    }

    /// What each word near `line` (1-based) of `file` counts for a mutant
    /// there.
    pub(crate) fn near(&self, file: &str, line: u32) -> HashMap<usize, f64> {
        let lines = self.lines.get(file).map_or(&[][..], Vec::as_slice);
        let at = line as usize;
        let mut near = HashMap::new();
        // Its own line last: a word on both counts as there.
        for (line, share) in [
            (at.checked_sub(2), BESIDE),
            (Some(at), BESIDE),
            (at.checked_sub(1), 1.0),
        ] {
            for word in line.and_then(|line| lines.get(line)).into_iter().flatten() {
                near.insert(*word, share * self.counts[*word]);
            }
        }
        near
    }

    /// Where test `index` goes among a mutant's candidates: the least first.
    pub(crate) fn rank(
        &self,
        near: &HashMap<usize, f64>,
        index: usize,
        own_file: bool,
        duration_ms: Option<u64>,
    ) -> u64 {
        let shared = self.tests[index]
            .iter()
            .filter_map(|word| near.get(word))
            .sum::<f64>();
        let likely = 1.0 + shared + if own_file { OWN_FILE } else { 0.0 };
        let millis = duration_ms.unwrap_or(0).saturating_add(START_MS);
        (millis as f64 * 1000.0 / (likely * likely)) as u64
    }
}

/// A test's own part of its name: what follows its class
/// (`FooTest#method`) or its path (`test_a.py::test_b`).
fn own_name(name: &str) -> &str {
    let after = |separator: &str| name.rfind(separator).map_or(0, |at| at + separator.len());
    &name[after("::").max(after("#"))..]
}

/// The words of a name or a line, `camelCase` ones apart.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|letter: char| !letter.is_alphabetic())
        .flat_map(|run| {
            let letters = run.chars().collect::<Vec<_>>();
            let starts = (0..letters.len())
                .filter(|&at| {
                    at == 0
                        || letters[at].is_uppercase()
                            && (!letters[at - 1].is_uppercase()
                                || letters.get(at + 1).is_some_and(|next| next.is_lowercase()))
                })
                .chain([letters.len()])
                .collect::<Vec<_>>();
            starts
                .windows(2)
                .map(|word| &letters[word[0]..word[1]])
                .filter(|word| word.len() >= SHORTEST)
                .map(|word| {
                    word.iter()
                        .take(LETTERS)
                        .flat_map(|letter| letter.to_lowercase())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test(name: &str, title: Option<&str>) -> PlannedTest {
        PlannedTest {
            id: name.into(),
            file: None,
            name: name.into(),
            title: title.map(Into::into),
            runner: String::new(),
            duration_ms: None,
            span: None,
            runnable: true,
            failed: false,
            skipped: false,
        }
    }

    #[test]
    fn a_name_and_a_line_are_told_apart_into_words() {
        let of = |text| words(text).collect::<Vec<_>>();
        assert_eq!(
            of("superClassOnlyValidForHTMLParser_v2"),
            ["supe", "clas", "only", "vali", "for", "html", "pars"]
        );
        assert_eq!(of("check(parameters) // of x"), ["chec", "para"]);
        assert_eq!(of(""), [""; 0]);
        assert_eq!(own_name("com.acme.FooTest#kdoc()"), "kdoc()");
        assert_eq!(own_name("tests/test_a.py::TestA::test_b"), "test_b");
        assert_eq!(own_name("reads a file"), "reads a file");
    }

    #[test]
    fn a_test_named_for_the_mutated_line_goes_before_a_faster_one() {
        let tests = [
            test("a.ATest#quick", None),
            test("a.ATest#kdocWithParameters", None),
            test("a.ATest#superClass", None),
            test("four", Some("emits a class")),
        ];
        let (known, missing) = ("A.kt".to_owned(), "B.kt".to_owned());
        let order = Order::new(&tests, &[&known, &missing], &|file| {
            (file == "A.kt").then(|| "class A\nfun kdoc() {\n  superclass()\n}\n".to_owned())
        });
        let first = |file: &str, line, durations: [Option<u64>; 4], own: usize| {
            let near = order.near(file, line);
            let rank = |index| order.rank(&near, index, index == own, durations[index]);
            (0..4).min_by_key(|index| rank(*index)).expect("a test")
        };
        let even = [Some(20), Some(30), Some(30), Some(30)];
        // `kdoc` on the mutant's own line, then beside it, and out of reach.
        assert_eq!(first("A.kt", 2, even, 9), 1);
        assert_eq!(first("A.kt", 3, even, 9), 2);
        assert_eq!(first("A.kt", 9, even, 9), 0);
        // A shared word is not worth any time; the named file's tests are.
        assert_eq!(first("A.kt", 2, [Some(20), Some(900), None, None], 9), 2);
        assert_eq!(first("B.kt", 1, even, 3), 3);
        assert_eq!(first("C.kt", 0, even, 9), 0);
    }
}
