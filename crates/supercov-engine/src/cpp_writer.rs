//! Writes the copy of a C or C++ file that records what ran.
//!
//! What is written is the file's own text with pieces put in, and with each
//! decision written as every way through it. Lines stay where they were, so
//! what the compiler and the debugger say of a line is said of the author's.
//!
//! Numbers count from the file's own start: where a project's other files
//! leave off is known when the file is written.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::cpp_lex::{Lexed, TokenKind};

/// What a condition's value leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Next {
    /// Another condition, always one further on.
    Condition(usize),
    /// The decision's outcome.
    End(bool),
}

/// The order a decision's conditions are evaluated in: for each, what it
/// leads to when it is true and when it is false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Flow(pub(crate) Vec<[Next; 2]>);

/// One way through a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Way {
    /// The conditions evaluated, their values from bit 24, and the outcome in
    /// bit 48, as evidence holds a vector.
    pub(crate) vector: u64,
    pub(crate) outcome: bool,
}

const VALUES: usize = 24;
const OUTCOME: usize = 48;

impl Flow {
    /// How many ways lead from each condition to an end.
    fn ways_from(&self) -> Vec<usize> {
        let mut ways = vec![0_usize; self.0.len()];
        for (index, next) in self.0.iter().enumerate().rev() {
            let of = |next: &Next| match next {
                Next::Condition(next) => ways[*next],
                Next::End(_) => 1,
            };
            ways[index] = of(&next[0]).saturating_add(of(&next[1]));
        }
        ways
    }

    /// How many ways there are through the decision.
    pub(crate) fn count(&self) -> usize {
        self.ways_from()[0]
    }

    /// How many ways lead to each condition: how often it is written where
    /// each way is written out.
    pub(crate) fn copies(&self) -> Vec<usize> {
        let mut copies = vec![1_usize];
        copies.resize(self.0.len(), 0);
        for (index, next) in self.0.iter().enumerate() {
            let conditions = next.iter().filter_map(|next| match next {
                Next::Condition(next) => Some(*next),
                Next::End(_) => None,
            });
            for next in conditions {
                copies[next] = copies[next].saturating_add(copies[index]);
            }
        }
        copies
    }

    /// Every way through, in the order they are written and numbered. Of more
    /// conditions than a vector holds, the outcome is right and the rest not.
    pub(crate) fn ways(&self) -> Vec<Way> {
        let mut ways = Vec::new();
        self.follow(Next::Condition(0), 0, &mut ways);
        ways
    }

    fn follow(&self, next: Next, vector: u64, ways: &mut Vec<Way>) {
        match next {
            Next::End(outcome) => ways.push(Way {
                vector: vector | u64::from(outcome) << OUTCOME,
                outcome,
            }),
            Next::Condition(index) => {
                let bit = 1 << (index % VALUES);
                let [yes, no] = self.0[index];
                self.follow(yes, vector | bit | bit << VALUES, ways);
                self.follow(no, vector | bit, ways);
            }
        }
    }
}

/// A part of what is put in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Piece {
    Text(Cow<'static, str>),
    /// A number, counted from the file's own start.
    Number(u32),
    /// A line's number.
    Line(usize),
    /// The file's own text between two places.
    Source(usize, usize),
}

/// Where something goes that is put in at a place others are, too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Rank {
    /// It ends what began this many bytes before the file's end: of two that
    /// end here, the one inside goes first, which of two around the same is
    /// the one made last.
    Closes(usize, Reverse<usize>),
    /// It stands between the two.
    Between,
    /// It begins what ends this many bytes before the file's end: of two that
    /// begin here, the one outside goes first.
    Opens(usize),
}

/// Something put in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Insertion {
    pub(crate) at: usize,
    pub(crate) rank: Rank,
    /// What it is known by when a compiler refuses it.
    pub(crate) site: u32,
    /// How much of the source it stands for.
    #[serde(default)]
    pub(crate) over: usize,
    pub(crate) pieces: Vec<Piece>,
}

/// A condition of a decision, with what is put into it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Condition {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) edits: Vec<Edit>,
}

/// A decision, written so that each way through it writes a number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Decision {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) flow: Flow,
    pub(crate) conditions: Vec<Condition>,
    /// The number of the first way, and what the decision is known by when a
    /// compiler refuses it.
    pub(crate) number: u32,
    /// One call with the selected path, for constant evaluation in C++
    /// and to keep the code for each arm small in static C functions.
    pub(crate) guarded: bool,
    /// Whether each way is written out. If not, the conditions add up to the
    /// way that was taken.
    pub(crate) written_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Edit {
    Insertion(Insertion),
    Decision(Decision),
}

impl Edit {
    /// Where it goes, and what it is known by when a compiler refuses it.
    pub(crate) fn site(&self) -> (usize, u32) {
        match self {
            Self::Insertion(insertion) => (insertion.at, insertion.site),
            Self::Decision(decision) => (decision.start, decision.number),
        }
    }

    fn order(&self) -> (usize, u8, Rank) {
        match self {
            // What is around an operand that ends where its operator begins is
            // before what stands for the operator.
            Self::Insertion(insertion) if insertion.over > 0 => (insertion.at, 2, insertion.rank),
            Self::Insertion(insertion) => (insertion.at, 0, insertion.rank),
            // What opens where a decision starts is around it.
            Self::Decision(decision) => (decision.start, 1, Rank::Between),
        }
    }
}

/// Puts edits in the order they are written in. Of those of one rank at one
/// place, the one made first goes first.
pub(crate) fn sort(edits: &mut [Edit]) {
    edits.sort_by_key(Edit::order);
}

/// Where in the written text something was put, and what it is known by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) site: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Written {
    pub(crate) text: Vec<u8>,
    pub(crate) marks: Vec<Mark>,
}

/// One line of source without its comments, `None` where a literal goes over
/// more than one.
pub(crate) fn flat(source: &[u8]) -> Option<Vec<u8>> {
    let lexed = Lexed::of_a_macro(source);
    let mut out = Vec::with_capacity(source.len());
    let mut last = 0;
    for (index, token) in lexed.tokens.iter().enumerate() {
        if token.start > last {
            out.push(b' ');
        }
        last = token.end;
        let text = lexed.text(index);
        let literal = matches!(token.kind, TokenKind::Text | TokenKind::Character);
        if literal && text.contains(&b'\n') {
            return None;
        }
        out.extend_from_slice(text);
    }
    Some(out)
}

/// `source` with `edits` in it, its first number `base`. What is `dropped` is
/// left as the author wrote it.
pub(crate) fn write(source: &[u8], edits: &[Edit], base: u32, dropped: &BTreeSet<u32>) -> Written {
    let mut writer = Writer {
        source,
        base,
        dropped,
        written: Written {
            text: Vec::with_capacity(source.len() * 2),
            marks: Vec::new(),
        },
        flat: false,
    };
    writer.range(0, source.len(), edits);
    writer.written
}

struct Writer<'s> {
    source: &'s [u8],
    base: u32,
    dropped: &'s BTreeSet<u32>,
    written: Written,
    /// Whether what is written is a copy on one line: the line breaks are in
    /// another one.
    flat: bool,
}

/// What a decision written out has yet to write.
struct Left {
    /// The copies of each condition.
    copies: Vec<usize>,
    /// The number of the next way.
    number: u32,
    /// Where the line breaks were written up to.
    at: usize,
}

impl Writer<'_> {
    fn put(&mut self, text: impl AsRef<[u8]>) {
        self.written.text.extend_from_slice(text.as_ref());
    }

    fn range(&mut self, start: usize, end: usize, edits: &[Edit]) {
        let mut at = start;
        for edit in edits {
            let (from, to, site) = match edit {
                Edit::Insertion(insertion) => {
                    let end = insertion.at + insertion.over;
                    (insertion.at, end, insertion.site)
                }
                Edit::Decision(decision) => (decision.start, decision.end, decision.number),
            };
            if self.dropped.contains(&site) {
                if let Edit::Decision(decision) = edit {
                    for condition in &decision.conditions {
                        self.source(at, condition.start);
                        self.range(condition.start, condition.end, &condition.edits);
                        at = condition.end;
                    }
                }
                continue;
            }
            self.source(at, from);
            at = to;
            let start = self.written.text.len();
            match edit {
                Edit::Insertion(insertion) => self.pieces(&insertion.pieces),
                Edit::Decision(decision) => self.decision(decision),
            }
            let end = self.written.text.len();
            self.written.marks.push(Mark { start, end, site });
        }
        self.source(at, end);
    }

    fn source(&mut self, start: usize, end: usize) {
        let text = &self.source[start..end];
        if self.flat && !text.is_empty() {
            let text = flat(text).unwrap_or_default();
            self.put(b" ");
            self.put(text);
            self.put(b" ");
        } else {
            self.put(text);
        }
    }

    /// The line breaks between two places of the file.
    fn line_breaks(&mut self, start: usize, end: usize) {
        if !self.flat {
            let breaks = memchr::memchr_iter(b'\n', &self.source[start..end]).count();
            self.put("\n".repeat(breaks));
        }
    }

    fn pieces(&mut self, pieces: &[Piece]) {
        for piece in pieces {
            match piece {
                Piece::Text(text) => self.put(text.as_bytes()),
                Piece::Number(number) => self.put((self.base + number).to_string()),
                Piece::Line(line) => self.put(line.to_string()),
                Piece::Source(start, end) => self.put(&self.source[*start..*end]),
            }
        }
    }

    fn decision(&mut self, decision: &Decision) {
        let (open, close) = match (decision.written_out, decision.guarded) {
            (true, false) => ("", ""),
            // Where the compiler may evaluate a condition itself, the way is
            // a number that a call records: Clang decides whether to run both
            // sides of a `?:` as if in a constant expression, where a probe
            // is nothing, and then runs both sides' probes.
            (true, true) => (" __SCV_W(", ")"),
            (false, false) => ("__SCV_SB(", " __SCV_SE"),
            (false, true) => ("__SCV_SB(", " __SCV_SEK"),
        };
        self.put(open);
        if decision.written_out {
            let mut left = Left {
                copies: decision.flow.copies(),
                number: decision.number,
                at: decision.start,
            };
            let flat = self.flat;
            self.ways(decision, Next::Condition(0), &mut left, flat);
            self.flat = flat;
            // The lines after the last condition: closing parentheses.
            self.line_breaks(left.at, decision.end);
        } else {
            self.put((self.base + decision.number).to_string());
            self.put(")");
            self.sum(decision);
        }
        self.put(close);
    }

    /// Writes `next` and all that follows it, each end with its number.
    fn ways(&mut self, decision: &Decision, next: Next, left: &mut Left, flat: bool) {
        let index = match next {
            Next::Condition(index) => index,
            Next::End(outcome) => {
                let number = (self.base + left.number).to_string();
                left.number += 1;
                let (before, after) = match (decision.guarded, outcome) {
                    (false, true) => ("__SCV_T(", ")"),
                    (false, false) => ("__SCV_F(", ")"),
                    (true, true) => ("", ""),
                    (true, false) => ("~", ""),
                };
                for text in [before, &number, after] {
                    self.put(text);
                }
                return;
            }
        };
        let condition = &decision.conditions[index];
        left.copies[index] -= 1;
        // The last copy of each is on the lines the author wrote it on.
        self.flat = flat || left.copies[index] > 0;
        if left.copies[index] == 0 {
            self.line_breaks(left.at, condition.start);
            left.at = condition.end;
        }
        self.put("((");
        self.range(condition.start, condition.end, &condition.edits);
        self.put(")?");
        let [yes, no] = decision.flow.0[index];
        self.ways(decision, yes, left, flat);
        self.put(":");
        self.ways(decision, no, left, flat);
        self.put(")");
    }

    /// Writes the decision as it is, each condition adding what tells the way
    /// taken from the others: the ways through its true side come first.
    fn sum(&mut self, decision: &Decision) {
        let ways = decision.flow.ways_from();
        let mut at = decision.start;
        for (condition, next) in decision.conditions.iter().zip(&decision.flow.0) {
            self.source(at, condition.start);
            self.put("((");
            self.range(condition.start, condition.end, &condition.edits);
            let before = match next[0] {
                Next::Condition(next) => ways[next],
                Next::End(_) => 1,
            };
            self.put(format!(")?__SCV_ON:__SCV_OFF({before}))"));
            at = condition.end;
        }
        self.source(at, decision.end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const YES: Next = Next::End(true);
    const NO: Next = Next::End(false);

    fn to(index: usize) -> Next {
        Next::Condition(index)
    }

    /// `a && b`, `(a || b) && c`.
    fn both() -> Flow {
        Flow(vec![[to(1), NO], [YES, NO]])
    }

    fn either_and() -> Flow {
        Flow(vec![[to(2), to(1)], [to(2), NO], [YES, NO]])
    }

    fn conditions(source: &str, names: &[&str]) -> Vec<Condition> {
        let named = names.iter().map(|name| {
            let start = source.find(name).unwrap();
            Condition {
                start,
                end: start + name.len(),
                edits: Vec::new(),
            }
        });
        named.collect()
    }

    fn decision(source: &str, names: &[&str], flow: Flow) -> Decision {
        let conditions = conditions(source, names);
        Decision {
            start: 0,
            end: source.len(),
            flow,
            conditions,
            number: 5,
            guarded: false,
            written_out: true,
        }
    }

    fn written(source: &str, edits: Vec<Edit>) -> String {
        String::from_utf8(write(source.as_bytes(), &edits, 100, &BTreeSet::new()).text).unwrap()
    }

    #[test]
    fn a_flow_has_its_ways() {
        assert_eq!(both().count(), 3);
        assert_eq!(both().copies(), [1, 1]);
        assert_eq!(either_and().count(), 5);
        assert_eq!(either_and().copies(), [1, 1, 2]);
        let ways = either_and().ways();
        let of = |evaluated: u64, values: u64, outcome: bool| Way {
            vector: evaluated | values << 24 | u64::from(outcome) << 48,
            outcome,
        };
        assert_eq!(
            ways,
            [
                of(0b101, 0b101, true),
                of(0b101, 0b001, false),
                of(0b111, 0b110, true),
                of(0b111, 0b010, false),
                of(0b011, 0, false),
            ]
        );
    }

    #[test]
    fn a_decision_is_every_way_through_it() {
        let write =
            |source: &str, decision: Decision| written(source, vec![Edit::Decision(decision)]);
        assert_eq!(
            write("a && b", decision("a && b", &["a", "b"], both())),
            "((a)?((b)?__SCV_T(105):__SCV_F(106)):__SCV_F(107))"
        );
        let source = "(a // x\n || b)\n && c\n";
        let either = decision(source, &["a", "b", "c"], either_and());
        assert_eq!(
            write(source, either.clone()),
            "((a)?(( c )?__SCV_T(105):__SCV_F(106)):\n((b)?\n((c)?__SCV_T(107):__SCV_F(108)):__SCV_F(109)))\n"
        );
        let guarded = Decision {
            guarded: true,
            ..either.clone()
        };
        assert_eq!(
            write(source, guarded.clone()),
            " __SCV_W(((a)?(( c )?105:~106):\n((b)?\n((c)?107:~108):~109))\n)"
        );
        let sum = Decision {
            written_out: false,
            ..either
        };
        assert_eq!(
            write(source, sum),
            "__SCV_SB(105)(((a)?__SCV_ON:__SCV_OFF(2)) // x\n || ((b)?__SCV_ON:__SCV_OFF(2)))\n && ((c)?__SCV_ON:__SCV_OFF(1))\n __SCV_SE"
        );
        let sum = Decision {
            written_out: false,
            ..guarded
        };
        assert!(write(source, sum).ends_with("__SCV_SEK"));
        let nothing = Decision {
            written_out: false,
            ..decision("a", &[], Flow(Vec::new()))
        };
        assert!(nothing.flow.copies().is_empty());
        assert_eq!(write("a", nothing.clone()), "__SCV_SB(105)a __SCV_SE");
        let dropped = BTreeSet::from([5]);
        assert_eq!(
            super::write(b"a", &[Edit::Decision(nothing)], 100, &dropped).text,
            b"a"
        );
        assert_eq!(flat(b""), Some(Vec::new()));
        assert_eq!(flat(b"\"a\\\nb\""), None);
    }

    /// The first copy of a condition is on one line with all that is in it.
    #[test]
    fn a_decision_in_a_copy_is_on_one_line() {
        let source = "(a || b) && f(x\n&& y)";
        let mut outer = decision(source, &["a", "b", "f(x\n&& y)"], either_and());
        let mut inner = decision(source, &["x", "y"], both());
        (inner.start, inner.end, inner.number) = (14, 20, 20);
        outer.conditions[2].edits = vec![Edit::Decision(inner)];
        assert_eq!(
            written(source, vec![Edit::Decision(outer)]),
            "((a)?(( f( (( x )?(( y )?__SCV_T(120):__SCV_F(121)):__SCV_F(122)) ) )?__SCV_T(105):__SCV_F(106)):((b)?((f(((x)?\n((y)?__SCV_T(120):__SCV_F(121)):__SCV_F(122))))?__SCV_T(107):__SCV_F(108)):__SCV_F(109)))"
        );
    }

    fn insertion(at: usize, rank: Rank, text: &'static str) -> Edit {
        Edit::Insertion(Insertion {
            at,
            rank,
            site: 9,
            over: 0,
            pieces: vec![Piece::Text(text.into())],
        })
    }

    #[test]
    fn what_is_put_in_is_in_order() {
        let mut edits = vec![
            insertion(2, Rank::Opens(1), "("),
            insertion(2, Rank::Opens(0), "{"),
            insertion(2, Rank::Between, "x;"),
            insertion(3, Rank::Closes(3, Reverse(0)), "}"),
            insertion(3, Rank::Closes(1, Reverse(0)), ")"),
            Edit::Decision(decision("c", &["c"], Flow(vec![[YES, NO]]))),
        ];
        let Some(Edit::Decision(last)) = edits.last_mut() else {
            unreachable!("made last");
        };
        (last.start, last.end) = (2, 3);
        last.conditions[0] = Condition {
            start: 2,
            end: 3,
            edits: vec![insertion(3, Rank::Between, "!")],
        };
        sort(&mut edits);
        assert_eq!(
            written("a c b", edits.clone()),
            "a x;{(((c!)?__SCV_T(105):__SCV_F(106)))} b"
        );
        let left = write(b"a c b", &edits, 100, &BTreeSet::from([5]));
        assert_eq!(left.text, b"a x;{(c!)} b");
        let left = write(b"a c b", &edits, 100, &BTreeSet::from([5, 9]));
        assert_eq!(left.text, b"a c b");
        let marks = write(b"a c b", &edits, 100, &BTreeSet::new()).marks;
        let sites = marks.iter().map(|mark| (mark.start, mark.end, mark.site));
        assert_eq!(
            sites.collect::<Vec<_>>(),
            [
                (2, 4, 9),
                (4, 5, 9),
                (5, 6, 9),
                (9, 10, 9),
                (6, 38, 5),
                (38, 39, 9),
                (39, 40, 9)
            ]
        );
    }

    #[test]
    fn a_piece_is_text_a_number_or_the_files_own() {
        let pieces = vec![
            Piece::Text("<".into()),
            Piece::Number(3),
            Piece::Line(3),
            Piece::Source(0, 1),
        ];
        let edits = vec![Edit::Insertion(Insertion {
            at: 1,
            rank: Rank::Between,
            site: 0,
            pieces,
            over: 0,
        })];
        assert_eq!(written("ab", edits), "a<1033ab");
    }

    /// A condition written again is on one line, with what is put into it.
    #[test]
    fn a_copy_is_on_one_line() {
        let source = "(a||b)&&c /* d */\n+ e";
        let mut either = decision(source, &["a", "b", "c /* d */\n+ e"], either_and());
        either.conditions[2].edits = vec![insertion(source.len(), Rank::Between, "!")];
        assert_eq!(
            written(source, vec![Edit::Decision(either)]),
            "((a)?(( c + e !)?__SCV_T(105):__SCV_F(106)):((b)?((c /* d */\n+ e!)?__SCV_T(107):__SCV_F(108)):__SCV_F(109)))"
        );
        assert_eq!(flat(b"a  +\"b\\\nc\""), None);
        assert_eq!(flat(b" a\\\n+\t'b'").unwrap(), b" a + 'b'");
    }
}
