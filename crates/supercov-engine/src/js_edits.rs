//! Supercov's text, recorded by each transformer where it puts it: the copy
//! is the author's text with these edits laid in, without a walk of the
//! transformed program to find what changed.
//!
//! # Where an edit goes
//!
//! An edit sits at an offset of the author's source. The edits at one
//! offset go in this order of groups:
//!
//! 1. `CloseExpression`: text closing around an expression of the author's
//!    that ends here (`)`).
//! 2. `Terminate`: the `;` the author's statement ending here leaves out,
//!    once. It comes after the expressions' closes (`f(x);`, never
//!    `f(x;)`) and before the statements' closes (`{p;g();}`).
//! 3. `CloseStatement`: text closing around a whole statement (a block's
//!    `}`), and statements of Supercov's after it inside that block.
//! 4. `OpenStatement`: a block Supercov opens around the author's
//!    statement or an arrow's body, holding the statements at its top.
//! 5. `Statement`: Supercov's own statements, probes included.
//! 6. `Wrap`: a block opened inside the statement's probe (a `try` or loop
//!    flag's block, a control probe's block), with the statements at its
//!    top, in the order recorded.
//! 7. `OpenExpression`: text opening around an expression of the author's
//!    starting here (`f(`, `return `).
//! 8. `Replace`: Supercov's text in place of the author's from here.
//!
//! Within a group, an opening around more of the author's text (a later
//! `extent`) comes first, and its closing last. Around the same text, the
//! stage earlier in `Stage` is outside, and within one stage the order
//! recorded is. Closes are the reverse: the inner one first.
//!
//! The stage order is the nesting order, not the order the transformers
//! run in. A transformer whose statements must come before another's in
//! the same block (an entry put at the block's index 0) records them in a
//! stage before that one. One whose block goes around the other's probe
//! records it in a stage after it, in the `Wrap` group.
//!
//! A slot wrapper (`wrap` with `slot`) wraps whatever is in a value's
//! place, a wrapper of the same text already there included, an earlier
//! transformer's or its own (`a ??= b && c`: the selection's record of
//! `b && c`, inside the assignment's of its value), so it goes outside
//! those. Every other wrapper wraps the author's node itself, inside such
//! wrappers.
//!
//! # Which call
//!
//! - `statement(at, text)`: a statement of Supercov's before the author's
//!   text at `at`. In a `Wrap` stage it is in the wrap's block.
//! - `probe(at, text, place, after)`: a statement point's probe, which the
//!   merge of adjacent probes may drop, and the boundary at `after`.
//! - `open(at, text)` and `close(start, end, text)`: text around the
//!   author's text from `start` to `end`. The close gives its open the
//!   extent; an open with no close goes first at its offset. The stage
//!   decides the groups: `Block` is a statement's block, `ExtendedWrap` and
//!   `SwitchWrap` are `Wrap`s, and every other stage is an expression's.
//! - `wrap(start, end, open, close, slot)`: both at once, with `slot`.
//! - `open_expression`, `close_expression`, `open_statement` and
//!   `close_statement`: the same with the group named.
//! - `close_statement_with(at, extent, text)`: a statement after the
//!   author's, inside the blocks closing there (a `finally`'s block).
//! - `statement_pieces` and `open_statement_with`: a statement that holds
//!   the author's text, and a piece right after a block's `{`.
//! - `replace(start, end, text)`: Supercov's text in place of the
//!   author's; no other edit may fall inside it.
//! - `terminate(at)`: the `;` before Supercov's text after the author's
//!   statement ending at `at`.
//! - `reprint_call`, `reprint_new` and `reprint_array`: a list printed
//!   again, joined with `,`, when an item's node is replaced rather than
//!   wrapped.

use crate::js_copy::Piece;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

/// Each transformer that records its text, in the order they run: an earlier
/// one's text is outside a later one's at the same place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Stage {
    /// An anonymous function's value, passed through a helper that keeps
    /// the name an assignment gives it.
    AssignmentNameSafety,
    /// The strong pass's switches on a function body's or a `case`'s
    /// statements: outside a switch on the one statement among them.
    StrongBody,
    /// The strong pass's switches: a mutant's branches and the author's
    /// node as the last.
    Strong,
    /// The runtime's bindings and the registration at the top, and the
    /// `loaded()` call at the end.
    Header,
    /// The `const` that wraps a capability import's values, right after the
    /// import: before the author's next statement and every other
    /// transformer's statements there.
    CapabilityImports,
    /// A route module's handlers and a server entry's default export,
    /// wrapped to run in their request's phase: its statements go before
    /// the probes of the author's statement after them, and its wrappers
    /// around a whole value outside any other.
    RouteRequestPhase,
    /// A `for await` body's block, around the statement probe's block.
    ResumeLoop,
    /// A default's value, through the helper that counts it: outside a
    /// function's own text when the value is a function.
    DefaultValue,
    /// The braces of a block Supercov makes of an arrow's expression body or
    /// of a statement it probes: around every statement any transformer
    /// puts at the top of that block.
    Block,
    /// A switch case's statements at the top of its consequent: placed
    /// last, so printed first.
    SwitchEntries,
    /// The selections' temporaries' `let`, at the top of their scope or of
    /// a decision's frame: placed after the decisions', so printed before.
    SelectionTemporaries,
    /// A selection tree's record after the declaration it initializes,
    /// before the next statement's probes.
    SelectionRecords,
    /// The decisions' temporaries' `let`, at the top of their scope.
    DecisionTemporaries,
    /// A decision's outcomes at the top of a branch or a loop's body: placed
    /// after the try and loop flags' statements there, so printed before.
    DecisionEntries,
    /// The `try` and loop flags' `let`, at the top of their scope.
    ExtendedTemporaries,
    /// A `try`'s and a loop's statements at the top of its catch, finally
    /// or body: placed after the defaults' and the probes there.
    ExtendedEntries,
    /// A default's entry statements, at the top of a body or a loop's body
    /// or after a declaration: placed after the statement and function
    /// probes there, so printed before them.
    DefaultEntries,
    /// The optional-call temporaries' `let`, at the top of their scope:
    /// placed after the function probe, so printed before it.
    OptionalCallTemporaries,
    /// A function's entry probe, before its first statement's probes.
    FunctionProbe,
    StatementProbe,
    /// The block around a `try` or a loop that resets its flag: inside the
    /// statement's probe.
    ExtendedWrap,
    /// The block a decision puts around its statement, holding the
    /// statements before and after it.
    DecisionWrap,
    /// The block around a switch that declares its flag.
    SwitchWrap,
    /// A JSX expression's rendered value.
    RenderedExpression,
    /// The marker an optional call puts first in the arguments of the call
    /// that is its callee (`a?.b()?.()`), before that call's own.
    OptionalCallCalleeMarker,
    /// The marker an optional call puts first in its own arguments.
    OptionalCallMarker,
    /// The chain an optional call is in, through the helper that reads its
    /// frame: outside the members' helpers at the same place.
    OptionalCallRoot,
    /// The object of `a?.b`, through the helper that records whether it
    /// was nullish.
    OptionalMember,
    /// What an optional call's callee position records it reached.
    OptionalCall,
    /// The record of the branch a conditional's value takes.
    DecisionBranch,
    /// A function a decision's value runs in where it has no statement to
    /// declare its temporaries before.
    DecisionFrame,
    /// A decision's value, kept to record its outcome.
    DecisionValue,
    /// A decision's conditions, each kept in its temporary.
    DecisionCondition,
    /// A selection's records around its leaves and its tree: outside the
    /// decision's where it holds what a decision put in an operand's place.
    Selection,
    /// A relational or equality comparison's operands, read by the
    /// mutants' comparison probe.
    Comparison,
    /// The mutants' arithmetic, assignment, method and arrow probes.
    InfectionProbe,
    /// A module-level literal whose reads the mutants' probes track.
    ValueRead,
    /// Where the module's top level resumes after an await.
    Resume,
    /// A server's request callbacks, wrapped to run in their request's
    /// phase.
    RequestPhase,
    /// A type assertion taken off an assignment's target.
    AssertedTarget,
    /// The `loaded()` call at the end, after any statement of Supercov's
    /// there.
    Trailer,
}

/// Where at its offset an edit goes, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    /// Text that closes around an expression of the author's ending here.
    CloseExpression,
    /// The `;` an author's statement without one needs before Supercov's.
    Terminate,
    /// Text that closes around a statement of the author's.
    CloseStatement,
    /// Text that opens around a statement of the author's.
    OpenStatement,
    /// Supercov's statements of its own.
    Statement,
    /// A block Supercov puts around the author's statement inside its
    /// probe, and the statements at its top, in the order recorded.
    Wrap,
    /// Text that opens around an expression of the author's starting here.
    OpenExpression,
    /// Supercov's text in place of the author's from here to `end`, after
    /// what opens here (a statement's probes before the `export` a wrapper
    /// takes off it).
    Replace,
}

#[derive(Debug)]
struct Edit {
    at: u32,
    group: Group,
    stage: Stage,
    /// The order between edits of one group at one offset, from the stage:
    /// a slot's wrapper is moved outside the earlier wrappers it holds.
    rank: i64,
    sequence: u32,
    piece: Piece,
    /// The statement point a probe is for: the merge of adjacent probes may
    /// drop it.
    place: Option<usize>,
    /// Where the author's text a replacement stands for ends.
    end: u32,
    /// The other end of the text a wrapper is around.
    extent: u32,
    /// A wrapper of what a slot holds.
    slot: bool,
    /// A wrapper's opening and closing share it.
    pair: Option<(Stage, u32)>,
}

impl Edit {
    /// The order at one offset: an outer edit's opening first, its closing
    /// last.
    fn order(&self) -> (u32, Group, i64, i64, i64) {
        let (rank, sequence) = (self.rank, i64::from(self.sequence));
        let extent = -i64::from(self.extent);
        match self.group {
            Group::CloseExpression | Group::CloseStatement => {
                (self.at, self.group, extent, -rank, -sequence)
            }
            Group::Wrap => (self.at, self.group, 0, rank, sequence),
            _ => (self.at, self.group, extent, rank, sequence),
        }
    }
}

/// One transformer's edits.
#[derive(Debug)]
pub(crate) struct Edits {
    stage: Stage,
    items: Vec<Edit>,
    pairs: u32,
}

impl Edits {
    pub(crate) fn new(stage: Stage) -> Self {
        Self {
            stage,
            items: Vec::new(),
            pairs: 0,
        }
    }

    /// Each of the texts recorded, rewritten by `rewrite`: a name the
    /// transformer gives only after its walk.
    pub(crate) fn rewrite(&mut self, mut rewrite: impl FnMut(&mut String)) {
        for edit in &mut self.items {
            if let Piece::Inserted(text) | Piece::Statement(text) = &mut edit.piece {
                rewrite(text);
            }
        }
    }

    fn push(&mut self, at: u32, group: Group, piece: Piece) -> &mut Edit {
        let sequence = self.items.len() as u32;
        self.items.push(Edit {
            at,
            group,
            stage: self.stage,
            rank: self.stage as i64 * 1024,
            sequence,
            piece,
            place: None,
            end: at,
            extent: 0,
            slot: false,
            pair: None,
        });
        self.items.last_mut().expect("just pushed")
    }

    /// Supercov's statement before the author's text that starts at `at`.
    pub(crate) fn statement(&mut self, at: u32, text: String) {
        let group = match self.stage {
            Stage::ExtendedWrap | Stage::DecisionWrap | Stage::SwitchWrap => Group::Wrap,
            _ => Group::Statement,
        };
        self.push(at, group, Piece::Statement(text));
    }

    /// Supercov's statement in pieces, the author's text in it included,
    /// before the author's text that starts at `at`.
    pub(crate) fn statement_pieces(&mut self, at: u32, pieces: Vec<Piece>) {
        pieces.into_iter().for_each(|piece| {
            self.push(at, Group::Statement, piece);
        });
    }

    /// A statement point's probe before the author's text that starts at
    /// `at`, and the `;` the author's statement ending at `after` needs
    /// before it.
    pub(crate) fn probe(&mut self, at: u32, text: String, place: usize, after: Option<u32>) {
        if let Some(end) = after {
            // The boundary still matters when adjacent probes merge.
            // A wrapper can turn the next statement into a call on the
            // previous value: `let s = ''\nx ||= []` becomes `let s = ''\n((…))`.
            self.terminate(end);
        }
        self.push(at, Group::Statement, Piece::Statement(text))
            .place = Some(place);
    }

    /// Supercov's text around the author's expression from `start` to
    /// `end`. A `slot` wrapper wraps whatever is in the expression's place,
    /// a wrapper of the same text recorded before it included; another
    /// wraps the author's node itself, inside such wrappers.
    pub(crate) fn wrap(&mut self, start: u32, end: u32, open: &str, close: &str, slot: bool) {
        self.pair(
            start,
            end,
            (Group::OpenExpression, open),
            (Group::CloseExpression, close),
            slot,
        );
    }

    /// Supercov's text before the author's expression that starts at `at`
    /// and ends at `extent`, as part of a statement it puts around it (an
    /// arrow body's `return`), not a wrapper of what is there.
    pub(crate) fn open_expression(&mut self, at: u32, extent: u32, text: &str) {
        self.push(at, Group::OpenExpression, Piece::Inserted(text.into()))
            .extent = extent;
    }

    /// A piece of `open_expression`'s, in the order recorded: a statement
    /// in a function Supercov runs the expression in.
    pub(crate) fn open_expression_with(&mut self, at: u32, extent: u32, statement: String) {
        self.push(at, Group::OpenExpression, Piece::Statement(statement))
            .extent = extent;
    }

    /// The closing counterpart of `open_expression`, after the author's
    /// expression that ends at `at` and starts at `extent`.
    pub(crate) fn close_expression(&mut self, at: u32, extent: u32, text: &str) {
        self.push(at, Group::CloseExpression, Piece::Inserted(text.into()))
            .extent = extent;
    }

    /// Supercov's text before the author's statement that starts at `at`
    /// and ends at `extent`, opening a block whose closing another edit
    /// puts.
    pub(crate) fn open_statement(&mut self, at: u32, extent: u32, text: &str) {
        self.push(at, Group::OpenStatement, Piece::Inserted(text.into()))
            .extent = extent;
    }

    /// Supercov's piece right after its `open_statement` text of the same
    /// statement, before what a later transformer opens there.
    pub(crate) fn open_statement_with(&mut self, at: u32, extent: u32, statement: String) {
        self.push(at, Group::OpenStatement, Piece::Statement(statement))
            .extent = extent;
    }

    /// The closing of `open_statement`'s block, after the author's
    /// statement that ends at `at` and starts at `extent`.
    pub(crate) fn close_statement(&mut self, at: u32, extent: u32, text: &str) {
        self.push(at, Group::CloseStatement, Piece::Inserted(text.into()))
            .extent = extent;
    }

    fn pair(
        &mut self,
        start: u32,
        end: u32,
        (open_group, open): (Group, &str),
        (close_group, close): (Group, &str),
        slot: bool,
    ) {
        let pair = Some((self.stage, self.pairs));
        self.pairs += 1;
        for (at, extent, group, text) in [
            (start, end, open_group, open),
            (end, start, close_group, close),
        ] {
            if text.is_empty() {
                continue;
            }
            let edit = self.push(at, group, Piece::Inserted(text.into()));
            edit.extent = extent;
            edit.slot = slot;
            edit.pair = pair;
        }
    }

    /// Supercov's text in place of the author's between `start` and `end`
    /// (an operator a probe's call takes the place of, an `export` a
    /// wrapper takes over), or none.
    pub(crate) fn replace(&mut self, start: u32, end: u32, text: &str) {
        self.push(start, Group::Replace, Piece::Inserted(text.into()))
            .end = end;
    }

    /// The groups a stage's text around the author's goes in: a block
    /// Supercov makes holds the statements at its top; a statement's wrap
    /// opens inside its probe and closes after its `;`.
    fn sides(&self) -> (Group, Group) {
        match self.stage {
            Stage::Block => (Group::OpenStatement, Group::CloseStatement),
            Stage::ExtendedWrap | Stage::DecisionWrap | Stage::SwitchWrap => {
                (Group::Wrap, Group::CloseStatement)
            }
            _ => (Group::OpenExpression, Group::CloseExpression),
        }
    }

    /// Supercov's text before the author's text that starts at `at`, around
    /// it up to where the `close` from `at` ends; with no `close`, before
    /// whatever else opens there.
    pub(crate) fn open(&mut self, at: u32, text: &str) {
        let (open, _) = self.sides();
        self.push(at, open, Piece::Inserted(text.into())).extent = u32::MAX;
    }

    /// Supercov's text after the author's text from `start` to `end`,
    /// closing the latest `open` at `start` that nothing closed yet.
    pub(crate) fn close(&mut self, start: u32, end: u32, text: &str) {
        // Only `open` leaves its extent open.
        let (_, close) = self.sides();
        // A wrapper, its opening and closing paired as `wrap`'s.
        let pair = Some((self.stage, self.pairs));
        self.pairs += 1;
        if let Some(opened) = self
            .items
            .iter_mut()
            .rev()
            .find(|edit| edit.at == start && edit.extent == u32::MAX)
        {
            opened.extent = end;
            opened.pair = pair;
        }
        let closed = self.push(end, close, Piece::Inserted(text.into()));
        closed.extent = start;
        closed.pair = pair;
    }

    /// Supercov's statement after the author's statement from `extent` to
    /// `at`, inside the blocks that close there (a `finally`'s block).
    pub(crate) fn close_statement_with(&mut self, at: u32, extent: u32, text: String) {
        self.push(at, Group::CloseStatement, Piece::Statement(text))
            .extent = extent;
    }

    /// The `;` the author's statement ending at `at` leaves out, before
    /// Supercov's statement after it. Once at each place, whoever asks.
    pub(crate) fn terminate(&mut self, at: u32) {
        self.push(at, Group::Terminate, Piece::Inserted(";".into()));
    }
}

/// The earlier transformers' wrappers of the author's expressions: where
/// each opens, and where it ends.
#[derive(Debug, Default)]
pub(crate) struct Wrappers(rustc_hash::FxHashMap<u32, Vec<u32>>);

impl Wrappers {
    /// Where the text a wrapper opened at `at` ends: the widest such
    /// wrapper's, reaching `end` but not past `bound`, or `end` where there
    /// is none. A later transformer finds that wrapper's node in the place
    /// of the author's expression, with only part of the author's text left
    /// in it, and wraps all of it.
    pub(crate) fn extent(&self, at: u32, end: u32, bound: u32) -> u32 {
        self.0
            .get(&at)
            .into_iter()
            .flatten()
            .copied()
            .filter(|extent| (end..=bound).contains(extent))
            .max()
            .unwrap_or(end)
    }
}

/// Every transformer's edits.
#[derive(Debug, Default)]
pub(crate) struct EditList {
    items: Vec<Edit>,
}

impl EditList {
    pub(crate) fn add(&mut self, edits: Edits) {
        self.items.extend(edits.items);
    }

    /// Where the wrappers recorded so far end, by where they open.
    pub(crate) fn wrappers(&self) -> Wrappers {
        let mut ends = rustc_hash::FxHashMap::<u32, Vec<u32>>::default();
        for edit in &self.items {
            if edit.group == Group::OpenExpression && edit.pair.is_some() {
                ends.entry(edit.at).or_default().push(edit.extent);
            }
        }
        Wrappers(ends)
    }

    /// A slot's wrapper goes outside the wrappers of the same text recorded
    /// before it, by an earlier transformer or its own: its rank is moved
    /// below theirs, its closing's with it.
    fn rank_slots(&mut self) {
        if !self.items.iter().any(|edit| edit.slot) {
            return;
        }
        let mut opens = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, edit)| edit.group == Group::OpenExpression && edit.pair.is_some())
            .map(|(index, edit)| {
                (
                    edit.at,
                    edit.extent,
                    edit.stage,
                    edit.sequence,
                    index,
                    edit.slot,
                )
            })
            .collect::<Vec<_>>();
        opens.sort_unstable();
        let mut moved = rustc_hash::FxHashMap::default();
        // Every run of openings at one place and extent, and in each the
        // slots (there is one, as an edit with a slot is an opening).
        opens
            .chunk_by(|a, b| (a.0, a.1) == (b.0, b.1))
            .flat_map(|run| {
                run.iter()
                    .enumerate()
                    .map(move |(position, open)| (run, position, open))
            })
            .filter(|(.., open)| open.5)
            .for_each(|(run, position, &(.., index, _))| {
                // Sorted by the stage, and in one by the order recorded.
                let held = run[..position]
                    .iter()
                    .map(|(.., earlier, _)| self.items[*earlier].rank)
                    .min();
                if let Some(rank) = held {
                    self.items[index].rank = rank - 1;
                    moved.insert(self.items[index].pair, rank - 1);
                }
            });
        self.items
            .iter_mut()
            .filter(|edit| edit.group == Group::CloseExpression)
            .for_each(|edit| {
                if let Some(rank) = moved.get(&edit.pair) {
                    edit.rank = *rank;
                }
            });
    }

    /// The program's text between `start` and `end` with the edits laid in,
    /// but for the probes of the places in `dropped` (sorted).
    fn lay_out(
        mut self,
        start: u32,
        end: u32,
        dropped: &[usize],
    ) -> Result<Vec<Piece>, &'static str> {
        if !dropped.is_empty() {
            self.items.retain(|edit| {
                edit.place
                    .is_none_or(|place| dropped.binary_search(&place).is_err())
            });
        }
        self.rank_slots();
        self.items.sort_by_key(Edit::order);
        let mut pieces = Vec::with_capacity(self.items.len() * 2 + 1);
        let mut cursor = start;
        let mut terminated = None;
        let mut replaced: Option<(u32, u32)> = None;
        for edit in self.items {
            match edit.group {
                Group::Terminate => {
                    if terminated == Some(edit.at) {
                        continue;
                    }
                    terminated = Some(edit.at);
                }
                // Two transformers reprint one list of the author's alike.
                Group::Replace if replaced == Some((edit.at, edit.end)) => continue,
                _ => {}
            }
            if edit.at < cursor {
                return Err("an edit inside the author's text another replaced");
            }
            if edit.at > cursor {
                pieces.push(Piece::Source(cursor, edit.at));
                cursor = edit.at;
            }
            if edit.group == Group::Replace {
                cursor = edit.end;
                replaced = Some((edit.at, edit.end));
                match edit.piece {
                    Piece::Inserted(text) if !text.is_empty() => {
                        pieces.push(Piece::Replaced(text, edit.at, edit.end));
                    }
                    _ => {}
                }
                continue;
            }
            pieces.push(edit.piece);
        }
        if cursor < end {
            pieces.push(Piece::Source(cursor, end));
        }
        Ok(pieces)
    }
}

/// Whether the author's expression is an operand that needs no
/// parentheses of its own where a reprinted list holds it.
fn tight(expression: &Expression<'_>) -> bool {
    matches!(
        expression,
        Expression::Identifier(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
            | Expression::NumericLiteral(_)
            | Expression::BigIntLiteral(_)
            | Expression::StringLiteral(_)
            | Expression::RegExpLiteral(_)
            | Expression::TemplateLiteral(_)
            | Expression::ThisExpression(_)
            | Expression::ParenthesizedExpression(_)
            | Expression::CallExpression(_)
            | Expression::StaticMemberExpression(_)
            | Expression::ComputedMemberExpression(_)
            | Expression::PrivateFieldExpression(_)
            | Expression::ArrayExpression(_)
            | Expression::Super(_)
    )
}

/// An author's call, `new` or array printed afresh once Supercov takes one
/// of its items' places (the item is then not the author's): `,` between
/// the items, the author's space and comments between them gone. These
/// edits make the author's text that print.
impl Edits {
    /// A callee or `new`'s class that needs parentheses.
    fn operand(&mut self, expression: &Expression<'_>) {
        if !tight(expression) {
            let span = expression.span();
            self.wrap(span.start, span.end, "(", ")", false);
        }
    }

    /// The items, from the `,` between the first and the second on, and
    /// the `...` of a spread; where the first starts and the last ends. A
    /// list is reprinted for an item of the author's in it.
    fn items(&mut self, items: impl Iterator<Item = (Span, Option<Span>)>) -> (u32, u32) {
        // An item of Supercov's (the optional call's spread first among a
        // call's arguments) is laid out by its own transformer's edits.
        items
            .filter(|(item, _)| !is_supercovs(*item))
            .fold(None, |range: Option<(u32, u32)>, (item, spread)| {
                if let Some((_, end)) = range {
                    self.replace(end, item.start, ",");
                }
                if let Some(argument) = spread {
                    self.replace(item.start, argument.start, "...");
                }
                Some((range.map_or(item.start, |(start, _)| start), item.end))
            })
            .expect("a reprinted list holds an item of the author's")
    }

    pub(crate) fn reprint_call(&mut self, call: &CallExpression<'_>, source: &str) {
        let (first, last) = self.items(call.arguments.iter().map(argument_spans));
        // A callee of Supercov's (the optional call's sequence around the
        // author's) is parenthesized by its own transformer's edits.
        let callee = match crate::js_instrumenter::authored_span(&call.callee) {
            Some(authored) if is_supercovs(call.callee.span()) => authored.end,
            _ => {
                self.operand(&call.callee);
                call.callee.span().end
            }
        };
        let open = if call.optional { "?.(" } else { "(" };
        let types = call
            .type_arguments
            .as_ref()
            .map(|arguments| crate::js_copy::print_type_arguments(arguments));
        let rest = &source[callee as usize..call.span.end as usize];
        let own = (types.is_none() && rest.trim_start().starts_with(open))
            .then(|| callee + (rest.len() - rest.trim_start().len()) as u32);
        match own {
            Some(at) => {
                if at > callee {
                    self.replace(callee, at, "");
                }
                let after = at + open.len() as u32;
                if first > after {
                    self.replace(after, first, "");
                }
                // The call's own `)` ends it.
                let close = call.span.end - 1;
                if close > last {
                    self.replace(last, close, "");
                }
            }
            None => {
                self.replace(
                    callee,
                    first,
                    &format!("{}{open}", types.unwrap_or_default()),
                );
                self.replace(last, call.span.end, ")");
            }
        }
    }

    pub(crate) fn reprint_new(&mut self, new: &NewExpression<'_>) {
        let (first, last) = self.items(new.arguments.iter().map(argument_spans));
        // Only a call's arguments take an item of Supercov's (the optional
        // call's spread) and its callee a wrapper: a `new`'s are the author's.
        let callee = new.callee.span();
        self.replace(new.span.start, callee.start, "new ");
        self.operand(&new.callee);
        self.replace(callee.end, first, "(");
        self.replace(last, new.span.end, ")");
    }

    pub(crate) fn reprint_array(&mut self, array: &ArrayExpression<'_>) {
        let count = array.elements.len();
        let mut previous: Option<(usize, u32)> = None;
        let items = array
            .elements
            .iter()
            .enumerate()
            .filter(|(_, element)| !matches!(element, ArrayExpressionElement::Elision(_)));
        items.for_each(|(index, element)| {
            let (span, spread) = match element {
                ArrayExpressionElement::SpreadElement(spread) => {
                    (spread.span, Some(spread.argument.span()))
                }
                element => (
                    crate::js_instrumenter::authored_span(element.to_expression())
                        .unwrap_or_default(),
                    None,
                ),
            };
            let (from, text) = match previous {
                None => (array.span.start, format!("[{}", ",".repeat(index))),
                Some((before, end)) => (end, ",".repeat(index - before)),
            };
            self.replace(from, span.start, &text);
            if let Some(argument) = spread {
                self.replace(span.start, argument.start, "...");
            }
            previous = Some((index, span.end));
        });
        let (last, end) = previous.expect("a reprinted array holds an item of the author's");
        let trailing = count - 1 - last + usize::from(last + 1 < count);
        self.replace(end, array.span.end, &format!("{}]", ",".repeat(trailing)));
    }
}

/// An item's text and its spread's argument: the author's, through the
/// wrappers an earlier transformer put around it (empty where there is none
/// of the author's).
fn argument_spans(argument: &Argument<'_>) -> (Span, Option<Span>) {
    let authored = |expression: &Expression<'_>| {
        crate::js_instrumenter::authored_span(expression).unwrap_or_default()
    };
    match argument {
        Argument::SpreadElement(spread) => (spread.span, Some(authored(&spread.argument))),
        argument => (authored(argument.to_expression()), None),
    }
}

/// Where a statement's text starts: a class's decorators come before the
/// `export` around it (`@decorate export class C`), outside the export's own
/// span.
pub(crate) fn statement_start(statement: &Statement<'_>) -> u32 {
    let decorators = match statement {
        Statement::ClassDeclaration(class) => Some(&class.decorators),
        Statement::ExportNamedDeclaration(export) => match &export.declaration {
            Some(Declaration::ClassDeclaration(class)) => Some(&class.decorators),
            _ => None,
        },
        Statement::ExportDefaultDeclaration(export) => match &export.declaration {
            ExportDefaultDeclarationKind::ClassDeclaration(class) => Some(&class.decorators),
            _ => None,
        },
        _ => None,
    };
    let start = statement.span().start;
    decorators
        .and_then(|decorators| decorators.first())
        .map_or(start, |decorator| decorator.span.start.min(start))
}

/// Where the author's text in a statement starts and ends: its own, or that
/// of the author's statements in a block of Supercov's around them.
fn authored_bounds(statement: &Statement<'_>) -> Option<(u32, u32)> {
    if !is_supercovs(statement.span()) {
        return Some((statement_start(statement), statement.span().end));
    }
    let Statement::BlockStatement(block) = statement else {
        return None;
    };
    let mut authors = block.body.iter().filter_map(authored_bounds);
    let first = authors
        .next()
        .expect("a block of Supercov's holds the author's statements");
    let last = authors.next_back().unwrap_or(first);
    Some((first.0, last.1))
}

/// Whether the author's statement leaves out the `;` its grammar ends in.
pub(crate) fn unterminated(statement: &Statement<'_>, source: &str) -> bool {
    // A statement that ends with a body of one statement ends as that body
    // does: `} else f(x)` and `if (c) return x` leave the `;` out, and a `(`
    // after them would call what they end with.
    let body = match statement {
        Statement::IfStatement(node) => Some(node.alternate.as_ref().unwrap_or(&node.consequent)),
        Statement::ForStatement(node) => Some(&node.body),
        Statement::ForInStatement(node) => Some(&node.body),
        Statement::ForOfStatement(node) => Some(&node.body),
        Statement::WhileStatement(node) => Some(&node.body),
        Statement::LabeledStatement(node) => Some(&node.body),
        Statement::WithStatement(node) => Some(&node.body),
        _ => None,
    };
    if let Some(body) = body {
        return unterminated(body, source);
    }
    let kind = match statement {
        Statement::ExpressionStatement(node) => AstKind::ExpressionStatement(node),
        Statement::VariableDeclaration(node) => AstKind::VariableDeclaration(node),
        Statement::ReturnStatement(node) => AstKind::ReturnStatement(node),
        Statement::ThrowStatement(node) => AstKind::ThrowStatement(node),
        Statement::BreakStatement(node) => AstKind::BreakStatement(node),
        Statement::ContinueStatement(node) => AstKind::ContinueStatement(node),
        Statement::DebuggerStatement(node) => AstKind::DebuggerStatement(node),
        Statement::DoWhileStatement(node) => AstKind::DoWhileStatement(node),
        Statement::ImportDeclaration(node) => AstKind::ImportDeclaration(node),
        Statement::ExportAllDeclaration(node) => AstKind::ExportAllDeclaration(node),
        Statement::ExportNamedDeclaration(node) => AstKind::ExportNamedDeclaration(node),
        Statement::ExportDefaultDeclaration(node) => AstKind::ExportDefaultDeclaration(node),
        _ => return false,
    };
    crate::js_copy::unterminated(kind, statement.span(), source)
}

/// The end of a body's last directive, where it leaves out its `;`.
pub(crate) fn directives_end(directives: &[Directive<'_>], source: &str) -> Option<u32> {
    let last = directives.last()?;
    crate::js_copy::unterminated(AstKind::Directive(last), last.span, source)
        .then_some(last.span.end)
}

/// A node with no text of the author's: one a transformer made.
pub(crate) fn is_supercovs(span: Span) -> bool {
    span.is_empty()
}

/// What the copy is made from: the transformers' edits, how many of the
/// program's first statements are the runtime's header, whether its last is
/// the `loaded()` call, and the probes the merge dropped.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub(crate) list: EditList,
    /// For each loop Supercov wraps in a `try`, where the loop ends and
    /// where V8's range of what runs after it ends without Supercov (see
    /// `ExtendedTransformer::continued`).
    pub(crate) continued: Vec<(u32, u32)>,
    pub(crate) header: usize,
    /// Where the header goes, if before the author's first statement.
    pub(crate) top: Option<u32>,
    pub(crate) trailer: bool,
    pub(crate) dropped: Vec<usize>,
}

/// The copy's pieces before `js_copy::finish`, or why the edits do not
/// make it.
pub(crate) fn lay_out(
    mut plan: Plan,
    program: &Program<'_>,
    source: &str,
) -> Result<Vec<Piece>, &'static str> {
    let body = &program.body;
    let mut header = Edits::new(Stage::Header);
    // The author's statements, and the blocks of Supercov's around them (a
    // switch's), by where the author's text in them starts and ends.
    let authors = || body.iter().filter_map(authored_bounds);
    let first = authors()
        .next()
        .map_or(program.span.end, |(start, _)| start);
    let top = plan.top.map_or(first, |top| top.min(first));
    if plan.header > 0
        && let Some(end) = directives_end(&program.directives, source)
    {
        header.terminate(end);
    }
    // The runtime's bindings: Supercov's, before the author's statements.
    for statement in body.iter().take(plan.header) {
        // Before every opening at the author's first statement, a switch
        // around that statement included.
        header.open_statement_with(top, u32::MAX, crate::js_copy::print_statement(statement));
    }
    if plan.trailer {
        let last = body
            .last()
            .expect("the trailer is the program's last statement");
        if let Some((author, (_, end))) = body
            .iter()
            .rev()
            .find_map(|statement| authored_bounds(statement).map(|bounds| (statement, bounds)))
            && !is_supercovs(author.span())
            && unterminated(author, source)
        {
            header.terminate(end);
        }
        // After the author's last text, comments included; `finish` starts
        // it on a line of its own after a line comment that ends the file.
        let mut trailer = Edits::new(Stage::Trailer);
        trailer.statement(program.span.end, crate::js_copy::print_statement(last));
        plan.list.add(trailer);
    }
    plan.list.add(header);
    plan.dropped.sort_unstable();
    plan.list
        .lay_out(program.span.start, program.span.end, &plan.dropped)
}

/// A string as the minifying code generator prints it: in backticks, where
/// nothing in it needs escaping or another quote.
pub(crate) fn string(value: &str) -> String {
    if value
        .bytes()
        .all(|byte| (0x20..0x7f).contains(&byte) && !b"`\\$'\"".contains(&byte))
    {
        format!("`{value}`")
    } else {
        crate::js_copy::print_string(value)
    }
}

/// A whole number as the minifying code generator prints it: `1e3` for
/// `1000`, where that is shorter.
pub(crate) fn number(value: usize) -> String {
    let text = value.to_string();
    let zeros = text.bytes().rev().take_while(|byte| *byte == b'0').count();
    if value == 0 || zeros == 0 {
        return text;
    }
    let base = &text[..text.len() - zeros];
    let short = format!("{base}e{zeros}");
    if short.len() < text.len() {
        short
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_allocator::{Allocator, CloneIn};
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    /// A comment between an operator's operands stays where the author put
    /// it, without parentheses: the copy does not print the expression
    /// again without it.
    #[test]
    fn a_comment_between_operands_is_copied_as_written() {
        let source = "x = a && /* c */ b;\ny = a + // d\n  b;\n";
        let allocator = Allocator::default();
        let program = Parser::new(&allocator, source, SourceType::mjs())
            .parse()
            .program;
        let mut edits = Edits::new(Stage::StatementProbe);
        edits.probe(0, "hit(0);".into(), 0, None);
        edits.probe(20, "hit(1);".into(), 1, None);
        let mut plan = Plan::default();
        plan.list.add(edits);
        let pieces = lay_out(plan, &program, source).unwrap();
        let copy = crate::js_copy::finish(pieces, program.span, source, &program);
        assert_eq!(
            copy.code,
            " hit(0);x = a && /* c */ b;\n hit(1);y = a + // d\n  b;\n"
        );
    }

    /// The call that ends a module's loading goes after the author's last
    /// text, comments included, and on a line of its own where that text is
    /// a line comment without a newline: the comment would take it in.
    #[test]
    fn the_end_of_program_call_is_never_inside_a_line_comment() {
        let allocator = Allocator::default();
        let call = Parser::new(&allocator, "f.loaded();", SourceType::mjs())
            .parse()
            .program
            .body
            .into_iter()
            .next()
            .unwrap();
        for (source, expected) in [
            ("x();\n// end", "x();\n// end\n f.loaded();"),
            ("x();\n// end\n", "x();\n// end\n f.loaded();"),
            ("x(); /* end */", "x(); /* end */f.loaded();"),
        ] {
            let mut program = Parser::new(&allocator, source, SourceType::mjs())
                .parse()
                .program;
            // Supercov's statement has no text of the author's.
            let mut call = call.clone_in(&allocator);
            if let Statement::ExpressionStatement(statement) = &mut call {
                statement.span = Span::default();
            }
            program.body.push(call);
            let plan = Plan {
                trailer: true,
                ..Plan::default()
            };
            let pieces = lay_out(plan, &program, source).unwrap();
            let copy = crate::js_copy::finish(pieces, program.span, source, &program);
            assert_eq!(copy.code, expected, "{source:?}");
        }
    }
}

#[cfg(test)]
mod replace_tests {
    use super::*;

    /// A replacement drops the author's text it covers, inside what opens at
    /// its start and outside what closes at its end; an edit inside the
    /// dropped text cannot be laid out.
    #[test]
    fn a_replacement_takes_the_place_of_the_author_text() {
        let mut outer = Edits::new(Stage::AssignmentNameSafety);
        outer.wrap(2, 4, "(", ")", false);
        let mut inner = Edits::new(Stage::StatementProbe);
        inner.replace(2, 4, "[`b`]");
        let mut list = EditList::default();
        list.add(outer);
        list.add(inner);
        assert_eq!(
            list.lay_out(0, 6, &[]).unwrap(),
            vec![
                Piece::Source(0, 2),
                Piece::Inserted("(".into()),
                Piece::Replaced("[`b`]".into(), 2, 4),
                Piece::Inserted(")".into()),
                Piece::Source(4, 6),
            ]
        );
        let mut overlapping = Edits::new(Stage::StatementProbe);
        overlapping.replace(1, 4, "x");
        overlapping.open_expression(2, 3, "y");
        let mut list = EditList::default();
        list.add(overlapping);
        assert!(list.lay_out(0, 6, &[]).is_err());
    }

    /// A name given after the walk reaches Supercov's text, never the
    /// author's text a statement of Supercov's holds.
    #[test]
    fn a_rewrite_renames_only_supercovs_text() {
        let mut edits = Edits::new(Stage::ValueRead);
        edits.statement_pieces(
            4,
            vec![
                Piece::Inserted("NAME(".into()),
                Piece::Source(0, 4),
                Piece::Statement(");".into()),
            ],
        );
        edits.rewrite(|text| *text = text.replace("NAME", "__scV2"));
        let mut list = EditList::default();
        list.add(edits);
        assert_eq!(
            list.lay_out(0, 6, &[]).unwrap(),
            vec![
                Piece::Source(0, 4),
                Piece::Inserted("__scV2(".into()),
                Piece::Source(0, 4),
                Piece::Statement(");".into()),
                Piece::Source(4, 6),
            ]
        );
    }
}

/// Group C's control probe against the statement and function probes, as
/// the copy lays them out. The try and loop stages stand in for the
/// control probe's: its `let` before the probes (`ExtendedTemporaries`),
/// its entries in a probe's block before the probe (`ExtendedEntries`), its
/// own block inside the probe (`ExtendedWrap`), and its expression wrappers
/// (the optional chain's stages, outer to inner).
#[cfg(test)]
mod order_tests {
    use super::*;

    fn text(list: EditList, source: &str) -> String {
        list.lay_out(0, source.len() as u32, &[])
            .unwrap()
            .into_iter()
            .map(|piece| match piece {
                Piece::Source(start, end) => source[start as usize..end as usize].to_owned(),
                Piece::Inserted(text) | Piece::Statement(text) | Piece::Replaced(text, ..) => text,
            })
            .collect()
    }

    fn at(source: &str, needle: &str) -> u32 {
        source.find(needle).unwrap() as u32
    }

    fn list(all: Vec<Edits>) -> EditList {
        let mut list = EditList::default();
        for edits in all {
            list.add(edits);
        }
        list
    }

    /// `while(x) if(a&&b) g()`: the control probe's entry goes in the
    /// statement probe's block before its probe, its own block around the
    /// same `if` after the probe, and at `g`'s end the closes interleave:
    /// the probe's `}` around `g`, the control probe's statement and `}`,
    /// the probe's `}` around the `if`.
    #[test]
    fn a_control_block_sits_inside_the_probe_around_the_same_statement() {
        let source = "while(x) if(a&&b) g()";
        let (x, iff, a, b, g, end) = (
            at(source, "x"),
            at(source, "if"),
            at(source, "a"),
            at(source, "b"),
            at(source, "g"),
            source.len() as u32,
        );
        let mut temporaries = Edits::new(Stage::ExtendedTemporaries);
        temporaries.statement(0, "let _f0,_f1,_v1,_v2;".into());
        let mut probes = Edits::new(Stage::StatementProbe);
        probes.probe(0, "p0;".into(), 0, None);
        probes.probe(iff, "p1;".into(), 1, None);
        probes.probe(g, "p2;".into(), 2, None);
        probes.terminate(end);
        let mut blocks = Edits::new(Stage::Block);
        blocks.open(iff, "{");
        blocks.close(iff, end, "}");
        blocks.open(g, "{");
        blocks.close(g, end, "}");
        let mut entries = Edits::new(Stage::ExtendedEntries);
        entries.statement(iff, "e0;".into());
        entries.statement(g, "e1;".into());
        let mut wraps = Edits::new(Stage::ExtendedWrap);
        wraps.open(0, "{");
        wraps.close(0, end, "}");
        wraps.close_statement_with(end, 0, "after0;".into());
        wraps.open(iff, "{");
        wraps.close(iff, end, "}");
        wraps.close_statement_with(end, iff, "after1;".into());
        let mut conditions = Edits::new(Stage::OptionalMember);
        conditions.open(x, "((F0=1),");
        conditions.close(x, x + 1, ")");
        conditions.open(a, "((F1=1),(V=");
        conditions.close(a, a + 1, "))");
        conditions.open(b, "((F1+=3),(V=");
        conditions.close(b, b + 1, "))");
        assert_eq!(
            text(
                list(vec![
                    temporaries,
                    probes,
                    blocks,
                    entries,
                    wraps,
                    conditions
                ]),
                source
            ),
            "let _f0,_f1,_v1,_v2;p0;{while(((F0=1),x)) {e0;p1;{if(((F1=1),(V=a))&&((F1+=3),(V=b))) {e1;p2;g();}after1;}}after0;}"
        );
    }

    /// `const f = (a, b) => a && b || c;`: the control probe's `let` goes
    /// inside the function probe's `{` before its probe, its value wrapper
    /// after the probe's `return `, its condition's inside that.
    #[test]
    fn an_arrow_body_holds_the_let_before_the_probe_and_the_value_after_return() {
        let source = "const f = (a, b) => a && b || c;";
        let (body, b, end) = (at(source, "a &&"), at(source, "b ||"), at(source, ";"));
        let mut temporaries = Edits::new(Stage::ExtendedTemporaries);
        temporaries.statement(body, "let _f,_r;".into());
        let mut blocks = Edits::new(Stage::Block);
        blocks.open(body, "{");
        let mut function = Edits::new(Stage::FunctionProbe);
        function.statement(body, "p1;".into());
        function.open(body, "return ");
        function.close(body, end, ";}");
        let mut value = Edits::new(Stage::OptionalMember);
        value.open(body, "((_r=");
        value.close(body, end, "),end(),_r)");
        let mut condition = Edits::new(Stage::OptionalCall);
        condition.open(body, "((F=1),(V=");
        condition.close(body, body + 1, "))");
        condition.open(b, "((F+=3),(V=");
        condition.close(b, b + 1, "))");
        assert_eq!(
            text(
                list(vec![temporaries, blocks, function, value, condition]),
                source
            ),
            "const f = (a, b) => {let _f,_r;p1;return ((_r=((F=1),(V=a)) && ((F+=3),(V=b)) || c),end(),_r);};"
        );
    }

    /// `x = c ? a : b` then `y()`: the branch's `)` comes before the `;`
    /// the next statement's probe needs.
    #[test]
    fn an_expression_closes_before_the_semicolon() {
        let source = "x = c ? a : b\ny()";
        let (a, b, y) = (at(source, "a"), at(source, "b"), at(source, "y"));
        let mut probes = Edits::new(Stage::StatementProbe);
        probes.probe(0, "p0;".into(), 0, None);
        probes.probe(y, "p1;".into(), 1, Some(b + 1));
        let mut branches = Edits::new(Stage::OptionalMember);
        branches.open(a, "((void e(1)),");
        branches.close(a, a + 1, ")");
        branches.open(b, "((void e(0)),");
        branches.close(b, b + 1, ")");
        assert_eq!(
            text(list(vec![probes, branches]), source),
            "p0;x = c ? ((void e(1)),a) : ((void e(0)),b);\np1;y()"
        );
    }

    /// `do g(); while (a && b)`: the control probe's block holds its own
    /// statement before the loop, its entry goes in the probe's block of
    /// the body, and after the loop come the `;`, its statement and `}`.
    #[test]
    fn a_wrap_holds_its_statements_in_the_order_recorded() {
        let source = "do g(); while (a && b)";
        let (g, a, b, end) = (
            at(source, "g"),
            at(source, "a"),
            at(source, "b"),
            source.len() as u32,
        );
        let mut probes = Edits::new(Stage::StatementProbe);
        probes.probe(0, "p0;".into(), 0, None);
        probes.probe(g, "p1;".into(), 1, None);
        let mut blocks = Edits::new(Stage::Block);
        blocks.open(g, "{");
        blocks.close(g, g + 4, "}");
        let mut entries = Edits::new(Stage::ExtendedEntries);
        entries.statement(g, "e;".into());
        let mut wraps = Edits::new(Stage::ExtendedWrap);
        wraps.open(0, "{");
        wraps.statement(0, "_f=0;".into());
        wraps.close(0, end, "}");
        wraps.close_statement_with(end, 0, "after;".into());
        wraps.terminate(end);
        let mut conditions = Edits::new(Stage::OptionalMember);
        conditions.open(a, "((F=1),(V=");
        conditions.close(a, a + 1, "))");
        conditions.open(b, "((F+=3),(V=");
        conditions.close(b, b + 1, "))");
        assert_eq!(
            text(
                list(vec![probes, blocks, entries, wraps, conditions]),
                source
            ),
            "p0;{_f=0;do {e;p1;g();} while (((F=1),(V=a)) && ((F+=3),(V=b)));after;}"
        );
    }

    /// `a ? b && c : !(a || c)`: around the same text, the branch's text
    /// (an earlier stage) is outside the value's; the conditions are inside.
    #[test]
    fn around_the_same_text_the_earlier_stage_is_outside() {
        let source = "v = a ? b && c : !(a || c);";
        let (then, otherwise, a, c, end) = (
            at(source, "b &&"),
            at(source, "!("),
            at(source, "a ||"),
            at(source, "c)"),
            at(source, ";"),
        );
        let mut branches = Edits::new(Stage::OptionalCallRoot);
        branches.open(then, "((void e(1)),");
        branches.close(then, then + 6, ")");
        branches.open(otherwise, "((void e(0)),");
        branches.close(otherwise, end, ")");
        let mut value = Edits::new(Stage::OptionalMember);
        value.open(otherwise, "((_r=");
        value.close(otherwise, end, "),_r)");
        let mut conditions = Edits::new(Stage::OptionalCall);
        conditions.open(a, "((F=1),(V=");
        conditions.close(a, a + 1, "))");
        conditions.open(c, "((F+=3),(V=");
        conditions.close(c, c + 1, "))");
        assert_eq!(
            text(list(vec![branches, value, conditions]), source),
            "v = a ? ((void e(1)),b && c) : ((void e(0)),((_r=!(((F=1),(V=a)) || ((F+=3),(V=c)))),_r));"
        );
    }
}
