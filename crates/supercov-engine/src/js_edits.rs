//! Supercov's text, recorded by each transformer where it puts it: the copy
//! is the author's text with these edits laid in, without a walk of the
//! transformed program to find what changed.
//!
//! An edit sits at an offset of the author's source. At one offset, a `;`
//! that ends the author's statement before Supercov's comes first, then text
//! that closes around the author's text before the offset (innermost first),
//! then text that opens before the author's text after it (outermost first).
//! Of two edits that open at one offset, the one of the earlier stage, or
//! recorded first in one stage, is the outer. Of two that close, the one
//! around more of the author's text, from an earlier offset, is the outer and
//! comes last; around the same text, the stages decide as they do opening.

use crate::js_reconcile::Piece;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

/// Each transformer that records its text, in the order they run: an earlier
/// one's text is outside a later one's at the same place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    /// An anonymous function's value, passed through a helper that keeps
    /// the name an assignment gives it.
    AssignmentNameSafety,
    /// The runtime's bindings and the registration at the top, and the
    /// `loaded()` call at the end.
    Header,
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
}

/// Where at its offset an edit goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    /// The `;` an author's statement without one needs before Supercov's.
    Terminate,
    /// Text that closes around the author's text that ends here.
    Close,
    /// Text that opens before the author's text that starts here.
    Open,
    /// Text in place of the author's text from here to the edit's `end`,
    /// inside whatever opens here.
    Replace,
}

#[derive(Debug)]
struct Edit {
    at: u32,
    /// Where the author's text resumes: past what a replacement drops,
    /// `at` for every other edit.
    end: u32,
    side: Side,
    stage: Stage,
    sequence: u32,
    piece: Piece,
    /// The statement point a probe is for: the merge of adjacent probes may
    /// drop it, and with it the `;` it needed before it.
    place: Option<usize>,
    /// For text that closes: where the author's text it closes around starts.
    from: u32,
}

impl Edit {
    /// The order at one offset: an outer edit's opening first, its closing
    /// last.
    fn order(&self) -> (u32, Side, i64, i64, i64) {
        let (stage, sequence) = (self.stage as i64, i64::from(self.sequence));
        match self.side {
            Side::Close => (self.at, self.side, -i64::from(self.from), -stage, -sequence),
            _ => (self.at, self.side, 0, stage, sequence),
        }
    }
}

/// One transformer's edits.
#[derive(Debug)]
pub(crate) struct Edits {
    stage: Stage,
    items: Vec<Edit>,
    /// Why some of the transformer's change has no edit: the copy is then
    /// the reconciler's.
    unrecorded: Option<&'static str>,
}

impl Edits {
    pub(crate) fn new(stage: Stage) -> Self {
        Self {
            stage,
            items: Vec::new(),
            unrecorded: None,
        }
    }

    /// The transformer changed the program in a way it records no edit for.
    pub(crate) fn unrecorded(&mut self, why: &'static str) {
        self.unrecorded.get_or_insert(why);
    }

    fn push(&mut self, at: u32, side: Side, piece: Piece) {
        self.push_for(at, side, piece, None);
    }

    fn push_for(&mut self, at: u32, side: Side, piece: Piece, place: Option<usize>) {
        let sequence = self.items.len() as u32;
        self.items.push(Edit {
            at,
            end: at,
            side,
            stage: self.stage,
            sequence,
            piece,
            place,
            from: 0,
        });
    }

    /// Supercov's statement before the author's text that starts at `at`.
    pub(crate) fn statement(&mut self, at: u32, text: String) {
        self.push(at, Side::Open, Piece::Statement(text));
    }

    /// A statement point's probe before the author's text that starts at
    /// `at`, and the `;` the author's statement ending at `after` needs
    /// before it.
    pub(crate) fn probe(&mut self, at: u32, text: String, place: usize, after: Option<u32>) {
        if let Some(end) = after {
            self.push_for(
                end,
                Side::Terminate,
                Piece::Inserted(";".into()),
                Some(place),
            );
        }
        self.push_for(at, Side::Open, Piece::Statement(text), Some(place));
    }

    /// Supercov's text before the author's text that starts at `at`.
    pub(crate) fn open(&mut self, at: u32, text: &str) {
        self.push(at, Side::Open, Piece::Inserted(text.into()));
    }

    /// Supercov's text after the author's text from `start` to `end`.
    pub(crate) fn close(&mut self, start: u32, end: u32, text: &str) {
        self.push(end, Side::Close, Piece::Inserted(text.into()));
        self.items.last_mut().expect("just pushed").from = start;
    }

    /// Supercov's statement after the author's text from `start` to `end`:
    /// the block of a `finally` it adds.
    pub(crate) fn close_statement(&mut self, start: u32, end: u32, text: String) {
        self.push(end, Side::Close, Piece::Statement(text));
        self.items.last_mut().expect("just pushed").from = start;
    }

    /// Supercov's text in place of the author's from `start` to `end`. No
    /// other edit may fall inside what it drops. With no text it only
    /// deletes.
    pub(crate) fn replace(&mut self, start: u32, end: u32, text: &str) {
        self.push(start, Side::Replace, Piece::Inserted(text.into()));
        if let Some(edit) = self.items.last_mut() {
            edit.end = end;
        }
    }

    /// The `;` the author's statement ending at `at` leaves out, before
    /// Supercov's statement after it. Once at each place, whoever asks.
    pub(crate) fn terminate(&mut self, at: u32) {
        self.push(at, Side::Terminate, Piece::Inserted(";".into()));
    }
}

/// Every transformer's edits.
#[derive(Debug, Default)]
pub(crate) struct EditList {
    items: Vec<Edit>,
    unrecorded: Option<&'static str>,
}

impl EditList {
    pub(crate) fn add(&mut self, edits: Edits) {
        self.items.extend(edits.items);
        if let Some(why) = edits.unrecorded {
            self.unrecorded.get_or_insert(why);
        }
    }

    /// Something changed the program in a way no edit records.
    pub(crate) fn unrecorded(&mut self, why: &'static str) {
        self.unrecorded.get_or_insert(why);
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
        self.items.sort_by_key(Edit::order);
        let mut pieces = Vec::with_capacity(self.items.len() * 2 + 1);
        let mut cursor = start;
        let mut terminated = None;
        for edit in self.items {
            if edit.side == Side::Terminate {
                if terminated == Some(edit.at) {
                    continue;
                }
                terminated = Some(edit.at);
            }
            if edit.at < cursor {
                if std::env::var_os("SUPERCOV_EDITS_TRACE").is_some() {
                    eprintln!("inside replaced: {edit:?} cursor {cursor}");
                }
                return Err("an edit inside text another edit replaced");
            }
            if edit.at > cursor {
                pieces.push(Piece::Source(cursor, edit.at));
            }
            cursor = edit.end;
            // A replacement with nothing in it only deletes.
            if !matches!(&edit.piece, Piece::Inserted(text) if text.is_empty()) {
                pieces.push(edit.piece);
            }
        }
        if cursor < end {
            pieces.push(Piece::Source(cursor, end));
        }
        Ok(pieces)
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
    let first = block.body.iter().find_map(authored_bounds)?;
    let last = block
        .body
        .iter()
        .rev()
        .find_map(authored_bounds)
        .unwrap_or(first);
    Some((first.0, last.1))
}

/// Whether the author's statement leaves out the `;` its grammar ends in.
pub(crate) fn unterminated(statement: &Statement<'_>, source: &str) -> bool {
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
    crate::js_reconcile::unterminated(kind, statement.span(), source)
}

/// The end of a body's last directive, where it leaves out its `;`.
pub(crate) fn directives_end(directives: &[Directive<'_>], source: &str) -> Option<u32> {
    let last = directives.last()?;
    crate::js_reconcile::unterminated(AstKind::Directive(last), last.span, source)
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
    pub(crate) header: usize,
    pub(crate) trailer: bool,
    pub(crate) dropped: Vec<usize>,
}

/// The copy's pieces before `js_reconcile::finish`, or why the edits do not
/// make it.
pub(crate) fn lay_out(
    mut plan: Plan,
    program: &Program<'_>,
    source: &str,
) -> Result<Vec<Piece>, &'static str> {
    if let Some(why) = plan.list.unrecorded {
        return Err(why);
    }
    let body = &program.body;
    let mut header = Edits::new(Stage::Header);
    // The author's statements, and the blocks of Supercov's around them (a
    // switch's), by where the author's text in them starts and ends.
    let authors = || body.iter().filter_map(authored_bounds);
    let top = authors()
        .next()
        .map_or(program.span.end, |(start, _)| start);
    if plan.header > 0
        && let Some(end) = directives_end(&program.directives, source)
    {
        header.terminate(end);
    }
    for statement in body.iter().take(plan.header) {
        if !is_supercovs(statement.span()) {
            return Err("the header is not the program's first statements");
        }
        header.statement(
            top,
            crate::js_reconcile::print_statement(statement)
                .ok_or("a header statement the printer does not know")?,
        );
    }
    if plan.trailer {
        let last = body.last().ok_or("no trailer")?;
        if let Some((author, (_, end))) = body
            .iter()
            .rev()
            .find_map(|statement| authored_bounds(statement).map(|bounds| (statement, bounds)))
            && !is_supercovs(author.span())
            && unterminated(author, source)
        {
            header.terminate(end);
        }
        // After the author's last text, comments included. A line comment
        // that runs to the end of the file would take the call into it.
        let at = program.span.end;
        if program
            .comments
            .last()
            .is_some_and(|comment| comment.is_line() && comment.span.end == at)
        {
            header.open(at, "\n");
        }
        header.statement(
            at,
            crate::js_reconcile::print_statement(last)
                .ok_or("a trailer the printer does not know")?,
        );
    }
    plan.list.add(header);
    plan.dropped.sort_unstable();
    plan.list
        .lay_out(program.span.start, program.span.end, &plan.dropped)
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
    /// it, without parentheses: the reconciler read it as a changed operator
    /// and printed the expression again without it.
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
        let copy = crate::js_reconcile::finish(pieces, program.span, source, &program);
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
            ("x();\n// end", "x();\n// end\nf.loaded();"),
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
            let copy = crate::js_reconcile::finish(pieces, program.span, source, &program);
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
        outer.open(2, "(");
        outer.close(2, 4, ")");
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
                Piece::Inserted("[`b`]".into()),
                Piece::Inserted(")".into()),
                Piece::Source(4, 6),
            ]
        );
        let mut overlapping = Edits::new(Stage::StatementProbe);
        overlapping.replace(1, 4, "x");
        overlapping.open(2, "y");
        let mut list = EditList::default();
        list.add(overlapping);
        assert!(list.lay_out(0, 6, &[]).is_err());
    }
}
