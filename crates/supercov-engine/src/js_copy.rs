//! The instrumented copy as the author's text with Supercov's code inserted,
//! and its map.
//!
//! The transformers record the text they add as edits at the author's
//! offsets (`js_edits`); `finish` takes the laid-out pieces and makes the
//! copy: the author's text before and after the program as written, a space
//! where Supercov's text and the author's would run into one token, and
//! Supercov's statements and blocks spaced as a coverage tool reading the map
//! needs them. Every character the author wrote keeps its own position in
//! the map (`identity_map`); what Supercov inserted maps to nothing.
//!
//! Supercov's own nodes print here as the minifying code generator prints
//! them (`print_statement`, `print_expression` and the others), on one line,
//! so no line of the author's moves.

use std::sync::Arc;

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_ast::ast::*;
use oxc_ast_visit::{VisitMut, walk_mut};
use oxc_codegen::{Codegen, CodegenOptions, CommentOptions, Context, Gen, GenExpr};
use oxc_parser::{ParseOptions, Parser};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::precedence::Precedence;

use crate::js_instrumenter::TextEdit;

/// What the copy is made of, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// The author's text at this range of the source.
    Source(u32, u32),
    /// Supercov's text inside a statement of the author's or around one: a
    /// probe's wrapper, its parentheses, a block's braces.
    Inserted(String),
    /// Supercov's statements of their own: a probe, a temporary's
    /// declaration.
    Statement(String),
    /// Supercov's text in place of the author's at this range of the
    /// source, as laid out: `finish` makes it inserted text and keeps where
    /// it is (`Copied::replaced`).
    Replaced(String, u32, u32),
}

impl Piece {
    /// The piece's text in the copy. Supercov's is on one line, but where it
    /// copies text of the author's that spans lines (a mutant's copy of a
    /// template).
    fn text<'s>(&'s self, source: &'s str) -> &'s str {
        match self {
            Piece::Source(start, end) => &source[*start as usize..*end as usize],
            Piece::Inserted(text) | Piece::Statement(text) | Piece::Replaced(text, ..) => text,
        }
    }

    /// The part of the piece from `from` to `to`, by the bytes of its text.
    fn part(&self, from: usize, to: usize) -> Piece {
        match self {
            Piece::Source(start, _) => Piece::Source(start + from as u32, start + to as u32),
            Piece::Statement(text) => Piece::Statement(text[from..to].to_owned()),
            Piece::Inserted(text) | Piece::Replaced(text, ..) => {
                Piece::Inserted(text[from..to].to_owned())
            }
        }
    }
}

/// A space where Supercov's text follows the author's word and the two would
/// run into one token: `delete[1]?.r` whose operand Supercov replaced reads
/// `delete __scOS16(…)`. Supercov's text ends in punctuation, so only its
/// start can meet a word of the author's.
fn separate_tokens(source: &str, pieces: Vec<Piece>) -> Vec<Piece> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    // The author's last character, where the piece before is the author's.
    let mut authors: Option<char> = None;
    pieces.into_iter().for_each(|piece| {
        match &piece {
            Piece::Source(start, end) => {
                authors = source[*start as usize..*end as usize].chars().next_back();
            }
            Piece::Inserted(text) | Piece::Statement(text) | Piece::Replaced(text, ..) => {
                if let (Some(left), Some(right)) = (authors, text.chars().next())
                    && word(left)
                    && word(right)
                {
                    out.push(Piece::Inserted(" ".into()));
                }
                authors = None;
            }
        }
        out.push(piece);
    });
    out
}

/// One of Supercov's statements, as the minifying code generator prints it
/// among others: ended by its `;` or `}`.
pub(crate) fn print_statement(statement: &Statement<'_>) -> String {
    // The minifying generator leaves a statement's `;` to whatever follows.
    let mut text = print_any_statement(statement);
    if !text.ends_with('}') {
        text.push(';');
    }
    text
}

/// Any statement of Supercov's, as the minifying code generator prints it.
pub(crate) fn print_any_statement(statement: &Statement<'_>) -> String {
    printed(|p| statement.print(p, Context::default()))
}

/// A list item's range with the comma that separates it from the next
/// item (and the space after that comma), or from the item before it: an
/// item of a list that keeps another has one of the two.
pub(crate) fn with_separator(source: &str, start: u32, end: u32) -> (u32, u32) {
    let bytes = source.as_bytes();
    let mut after = end as usize;
    while bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
        after += 1;
    }
    if bytes.get(after) == Some(&b',') {
        let mut through = after + 1;
        while bytes.get(through).is_some_and(u8::is_ascii_whitespace) {
            through += 1;
        }
        return (start, through as u32);
    }
    let mut before = start as usize;
    while bytes[before - 1].is_ascii_whitespace() {
        before -= 1;
    }
    (before as u32 - 1, end)
}

/// A call's type arguments, as the minifying code generator prints them.
pub(crate) fn print_type_arguments(arguments: &TSTypeParameterInstantiation<'_>) -> String {
    printed(|p| arguments.print(p, Context::default()))
}

/// A string literal of Supercov's, as the minifying code generator prints it.
pub(crate) fn print_string(value: &str) -> String {
    let allocator = Allocator::default();
    let ast = oxc_ast::AstBuilder::new(&allocator);
    let literal = ast.string_literal(Span::default(), ast.str(value), None);
    printed(|p| literal.print(p, Context::default()))
}

/// A module's name as the code generator prints an import's: in quotes, as
/// a module's name cannot be a template.
pub(crate) fn print_module(value: &str) -> String {
    let allocator = Allocator::default();
    let ast = oxc_ast::AstBuilder::new(&allocator);
    let source = ast.string_literal(Span::default(), ast.str(value), None);
    let import = ast.import_declaration(
        Span::default(),
        None,
        source,
        None,
        oxc_ast::NONE,
        ImportOrExportKind::Value,
    );
    let text = printed(|p| import.print(p, Context::default()));
    text["import".len()..].trim_end_matches(';').to_owned()
}

/// An expression of Supercov's with none of the author's nodes in it, as
/// the minifying code generator prints it on its own.
pub(crate) fn print_expression(expression: &Expression<'_>) -> String {
    printed(|p| expression.print_expr(p, Precedence::Lowest, Context::default()))
}

/// A type annotation of Supercov's (`: string`) as the copy prints it.
pub(crate) fn print_type_annotation(annotation: &TSTypeAnnotation<'_>) -> String {
    format!(
        ":{}",
        printed(|p| annotation.type_annotation.print(p, Context::default()))
    )
}

fn printed(print: impl FnOnce(&mut Codegen)) -> String {
    let options = CodegenOptions {
        minify: true,
        comments: CommentOptions::disabled(),
        ..CodegenOptions::default()
    };
    let mut codegen = Codegen::new().with_options(options);
    print(&mut codegen);
    codegen.into_source_text()
}

/// An author's statement whose grammar ends in `;` and whose text has none:
/// what Supercov puts after it is a statement of its own only after a `;`.
pub(crate) fn unterminated(kind: AstKind<'_>, span: Span, source: &str) -> bool {
    let terminated_kind = matches!(
        kind,
        AstKind::ExpressionStatement(_)
            | AstKind::Directive(_)
            | AstKind::VariableDeclaration(_)
            | AstKind::ReturnStatement(_)
            | AstKind::ThrowStatement(_)
            | AstKind::BreakStatement(_)
            | AstKind::ContinueStatement(_)
            | AstKind::DebuggerStatement(_)
            | AstKind::DoWhileStatement(_)
            | AstKind::ImportDeclaration(_)
            | AstKind::ExportAllDeclaration(_)
    ) || matches!(kind, AstKind::ExportNamedDeclaration(export) if export.declaration.is_none())
        || matches!(kind, AstKind::ExportDefaultDeclaration(export) if export.declaration.is_expression());
    terminated_kind && !source[span.start as usize..span.end as usize].ends_with(';')
}

/// The copy, and what it is made of.
pub(crate) struct Copied {
    pub code: String,
    pub pieces: Vec<Piece>,
    /// Where Supercov's text in place of the author's is: for each, the
    /// copy's offset and length and the source's offset and length of what
    /// it replaced, in UTF-16 units as V8 counts a script's offsets. A range
    /// of V8's that starts in such a text starts where the author's text it
    /// replaced does, and one that ends in it ends where that text ends.
    pub replaced: Vec<u32>,
}

/// Supercov's text in place of the author's: `length` bytes from `offset`
/// in the text of the piece at `piece`, in place of the source from `start`
/// to `end`.
struct Replacement {
    piece: usize,
    offset: usize,
    length: usize,
    start: u32,
    end: u32,
}

/// The copy from what the program prints as, the whole source: a space
/// wherever Supercov's text and the author's would run into one token, and
/// Supercov's statements and blocks spaced as a coverage tool reading the
/// map needs them.
pub(crate) fn finish(
    emitted: Vec<Piece>,
    span: Span,
    source: &str,
    program: &Program<'_>,
) -> Copied {
    let mut pieces = separate_tokens(source, emitted);
    // A line comment that ends the program, with no line break after it,
    // would take in Supercov's text after it (`// end __scF7.loaded();`):
    // that text begins a line of its own. The comment is the author's last
    // text, so Supercov's after it is what follows the last author's piece.
    let after_authors = pieces
        .iter()
        .rposition(|piece| matches!(piece, Piece::Source(..)))
        .map_or(0, |at| at + 1);
    if program
        .comments
        .last()
        .is_some_and(|comment| comment.is_line() && comment.span.end == span.end)
        && after_authors < pieces.len()
    {
        pieces.insert(after_authors, Piece::Inserted("\n".into()));
    }
    let (mut pieces, mut replaced) =
        merge_inserted(off_the_line_start(merge_sources(pieces), source, program));
    // A statement of Supercov's that would begin a line begins one column in:
    // the space before it carries the mapping a tool needs to tell where it
    // starts (see `identity_map`).
    // A mutant branch can contain an entire JSX tree. Its closing tags
    // are not regular expressions and its text is not JavaScript. Keep the
    // generator's spacing for that piece, including the text between tags.
    let space_blocks = |text: &str| {
        text.contains('{')
            && !(program.source_type.is_jsx() && (text.contains("</") || text.contains("/>")))
    };
    let mut line_start = true;
    pieces.iter_mut().enumerate().for_each(|(index, piece)| {
        match piece {
            // The author's pieces are never empty (`EditList::lay_out`).
            Piece::Source(_, end) => line_start = source[..*end as usize].ends_with('\n'),
            Piece::Inserted(text) | Piece::Replaced(text, ..) => {
                if space_blocks(text) {
                    let spaced = spaced_blocks(text);
                    let moved = moved_by_spacing(text, &spaced);
                    replaced
                        .iter_mut()
                        .filter(|replacement| replacement.piece == index)
                        .for_each(|replacement| {
                            let end = moved(replacement.offset + replacement.length);
                            replacement.offset = moved(replacement.offset);
                            replacement.length = end - replacement.offset;
                        });
                    *text = spaced;
                }
                line_start &= text.is_empty();
            }
            Piece::Statement(text) => {
                if space_blocks(text) {
                    *text = spaced_blocks(text);
                }
                if line_start {
                    text.insert(0, ' ');
                }
                line_start = false;
            }
        }
    });
    let mut code = String::new();
    let mut starts = Vec::with_capacity(pieces.len());
    pieces.iter().for_each(|piece| {
        starts.push(code.len());
        code.push_str(piece.text(source));
    });
    let units = |text: &str| text.encode_utf16().count() as u32;
    let replaced = replaced
        .iter()
        .flat_map(|replacement| {
            let at = starts[replacement.piece] + replacement.offset;
            let start = replacement.start as usize;
            [
                units(&code[..at]),
                units(&code[at..at + replacement.length]),
                units(&source[..start]),
                units(&source[start..replacement.end as usize]),
            ]
        })
        .collect();
    Copied {
        code,
        pieces,
        replaced,
    }
}

/// A finished copy that another pass over its text changes: what is the
/// author's in it stays the author's, in its place in the map, and what the
/// pass writes is Supercov's.
pub(crate) struct Finished<'s> {
    source: &'s str,
    pieces: Vec<Piece>,
    /// Where each piece starts in the copy, in bytes.
    starts: Vec<usize>,
}

impl<'s> Finished<'s> {
    pub(crate) fn new(source: &'s str, pieces: Vec<Piece>) -> Self {
        let mut end = 0;
        let starts = pieces
            .iter()
            .map(|piece| {
                let start = end;
                end += piece.text(source).len();
                start
            })
            .collect();
        Self {
            source,
            pieces,
            starts,
        }
    }

    /// Where the copy's byte `at` is in the source: in a text of Supercov's,
    /// where the author's next one begins.
    pub(crate) fn authors_offset(&self, at: usize) -> usize {
        let index = self.starts.partition_point(|start| *start <= at) - 1;
        if let Piece::Source(start, _) = self.pieces[index] {
            return start as usize + at - self.starts[index];
        }
        self.pieces[index..]
            .iter()
            .find_map(|piece| match piece {
                Piece::Source(start, _) => Some(*start as usize),
                _ => None,
            })
            .unwrap_or(self.source.len())
    }

    /// The copy, whose text is `code` and which has Supercov's texts in place
    /// of the author's at `replaced` ([`Copied::replaced`]), once `edits` are
    /// laid in, one after another by the copy's bytes, and `statements` after
    /// it. A piece is cut where an edit falls in it.
    pub(crate) fn edited(
        &self,
        code: &str,
        replaced: &[u32],
        edits: Vec<TextEdit>,
        statements: Vec<String>,
    ) -> Copied {
        let units = |text: &str| text.encode_utf16().count() as u32;
        // Where each edit starts and ends in the copy as it was, and how far
        // it and those before it move what comes after, in UTF-16 units.
        let mut moves: Vec<(u32, u32, i64)> = Vec::with_capacity(edits.len());
        let mut taken = Vec::new();
        let (mut at, mut end, mut moved) = (0, 0, 0);
        for edit in &edits {
            let start = end + units(&code[at..edit.start]);
            end = start + units(&code[edit.start..edit.end]);
            at = edit.end;
            let length = units(&edit.text);
            if edit.end > edit.start {
                let from = self.authors_offset(edit.start);
                let to = self.authors_offset(edit.end - 1) + 1;
                taken.push([
                    (i64::from(start) + moved) as u32,
                    length,
                    crate::js_instrumenter::utf16_offset(self.source, from) as u32,
                    units(&self.source[from..to]),
                ]);
            }
            moved += i64::from(length) - i64::from(end - start);
            moves.push((start, end, moved));
        }
        let after = |edits: usize, at: u32| {
            let moved = edits.checked_sub(1).map_or(0, |last| moves[last].2);
            (i64::from(at) + moved) as u32
        };
        let mut replaced = replaced
            .chunks(4)
            .map(|run| {
                let (start, end) = (run[0], run[0] + run[1]);
                let start = after(moves.partition_point(|(_, to, _)| *to <= start), start);
                let end = after(moves.partition_point(|(from, ..)| *from < end), end);
                [start, end - start, run[2], run[3]]
            })
            .chain(taken)
            .collect::<Vec<_>>();
        replaced.sort_unstable();

        let mut pieces = Vec::with_capacity(self.pieces.len() + edits.len() * 2);
        let mut edits = edits.into_iter().peekable();
        // How far the copy as it was is laid out again, or taken out.
        let mut done = 0;
        for (piece, start) in self.pieces.iter().zip(&self.starts) {
            let end = start + piece.text(self.source).len();
            while let Some(edit) = edits.next_if(|edit| edit.start <= end) {
                if done < edit.start {
                    pieces.push(piece.part(done - start, edit.start - start));
                }
                pieces.push(Piece::Inserted(edit.text));
                done = edit.end;
            }
            if done < end {
                pieces.push(piece.part(done - start, end - start));
                done = end;
            }
        }
        pieces.extend(statements.into_iter().map(Piece::Statement));
        let code = pieces
            .iter()
            .map(|piece| piece.text(self.source))
            .collect::<String>();
        Copied {
            code,
            pieces,
            replaced: replaced.into_iter().flatten().collect(),
        }
    }
}

/// Where each offset of `text` is in `spaced`, which `spaced_blocks` made of
/// it: the same characters with a space after some of its `{`. The end of
/// the text is the end of `spaced`.
fn moved_by_spacing(text: &str, spaced: &str) -> impl Fn(usize) -> usize + use<> {
    let mut moved = Vec::with_capacity(text.len() + 1);
    let mut there = spaced.char_indices().peekable();
    text.char_indices().for_each(|(at, unit)| {
        while there.next_if(|(_, other)| *other != unit).is_some() {}
        let (to, _) = there.next().expect("the spaced text holds each character");
        moved.push((at, to));
    });
    moved.push((text.len(), spaced.len()));
    move |offset| {
        moved
            .iter()
            .find(|(at, _)| *at == offset)
            .map(|(_, to)| *to)
            .expect("an offset at a character of the text")
    }
}

/// A space before each top-level function or class declaration that starts a
/// line. Node's own coverage looks up a range that starts a line on the line
/// before half the time (its search over the map meets the end of the line
/// before and the start of this one at one column, and the file's length
/// decides which it takes): a top-level function was reported a line early,
/// or lost its range and a branch with it. Only such a declaration starts a
/// range at a line's first column; one column in, the declaration's own
/// mapping is the only one there.
fn off_the_line_start(pieces: Vec<Piece>, source: &str, program: &Program<'_>) -> Vec<Piece> {
    let mut starts = Vec::new();
    let mut after_signature = false;
    program.body.iter().for_each(|statement| {
        let declares = match statement {
            Statement::FunctionDeclaration(function) => !function.declare,
            Statement::ClassDeclaration(class) => !class.declare,
            _ => false,
        };
        let start = statement.span().start;
        // An overload signature and its implementation stay together.
        if declares
            && !after_signature
            && start > 0
            && source.as_bytes()[start as usize - 1] == b'\n'
        {
            starts.push(start);
        }
        after_signature = matches!(statement, Statement::FunctionDeclaration(function) if function.body.is_none());
    });
    if starts.is_empty() {
        return pieces;
    }
    let mut spaced = Vec::with_capacity(pieces.len() + starts.len() * 2);
    pieces.into_iter().for_each(|piece| {
        let Piece::Source(mut from, end) = piece else {
            spaced.push(piece);
            return;
        };
        let inside: Vec<u32> = starts
            .iter()
            .copied()
            .filter(|start| from < *start && *start < end)
            .collect();
        for start in inside {
            spaced.push(Piece::Source(from, start));
            spaced.push(Piece::Inserted(" ".into()));
            from = start;
        }
        spaced.push(Piece::Source(from, end));
    });
    spaced
}

/// Supercov's `{` followed by a space where text follows it: V8 begins a
/// block's range at the `{`, which maps to nothing, and the statement after it
/// begins past the space, which maps to the author's text before it, so the
/// statement's own start stays unmapped where a tool composes this map with
/// its own (see `open_statement`).
fn spaced_blocks(text: &str) -> String {
    // No string, template or regular expression in it: each brace is code.
    if !text.contains(['\'', '"', '`', '/']) {
        let mut spaced = String::with_capacity(text.len() + 4);
        let nexts = text.chars().skip(1).map(Some).chain([None]);
        text.chars().zip(nexts).for_each(|(unit, next)| {
            spaced.push(unit);
            if unit == '{' && next.is_some_and(|next| !next.is_whitespace() && next != '}') {
                spaced.push(' ');
            }
        });
        return spaced;
    }
    let units: Vec<char> = text.chars().collect();
    let mut spaced = String::with_capacity(text.len() + 4);
    // Braces opened in code, and whether each opened a template's `${`.
    let mut braces: Vec<bool> = Vec::new();
    // The last character of code that was not whitespace: a `/` after an
    // operand divides, anywhere else it opens a regular expression.
    let mut previous: Option<char> = None;
    let mut word = String::new();
    let mut at = 0;
    // Copies a string, template text or regular expression as it is, from
    // `at` (its opening character) through its closing one.
    let quoted = |at: &mut usize, spaced: &mut String, close: char| {
        // The code generator closes what it opens.
        let mut class = false;
        spaced.push(units[*at]);
        *at += 1;
        loop {
            let unit = units[*at];
            spaced.push(unit);
            *at += 1;
            if unit == '\\' {
                spaced.push(units[*at]);
                *at += 1;
            } else if close == '/' && unit == '[' {
                class = true;
            } else if close == '/' && unit == ']' {
                class = false;
            } else if unit == close && !class {
                return;
            }
        }
    };
    // Template text from `at` (just past its backtick or `}`) to its end or
    // its next `${`, whose brace is pushed.
    let template = |at: &mut usize, spaced: &mut String, braces: &mut Vec<bool>| {
        loop {
            let unit = units[*at];
            spaced.push(unit);
            *at += 1;
            if unit == '\\' {
                spaced.push(units[*at]);
                *at += 1;
            } else if unit == '`' {
                return;
            } else if unit == '$' && units.get(*at) == Some(&'{') {
                spaced.push('{');
                *at += 1;
                braces.push(true);
                return;
            }
        }
    };
    loop {
        let Some(&unit) = units.get(at) else {
            return spaced;
        };
        let is_word = word_unit(unit);
        // A regular expression may follow these words, not a division.
        let after_keyword = unit == '/'
            && matches!(
                word.as_str(),
                "return"
                    | "typeof"
                    | "case"
                    | "void"
                    | "delete"
                    | "in"
                    | "of"
                    | "new"
                    | "instanceof"
                    | "do"
                    | "else"
                    | "throw"
                    | "yield"
                    | "await"
            );
        if !is_word && !unit.is_whitespace() {
            word.clear();
        }
        match unit {
            '\'' | '"' => {
                quoted(&mut at, &mut spaced, unit);
                previous = Some(unit);
                continue;
            }
            '`' => {
                spaced.push(unit);
                at += 1;
                template(&mut at, &mut spaced, &mut braces);
                previous = Some('`');
                continue;
            }
            '/' if !previous.is_some_and(|before| {
                before.is_alphanumeric()
                    || matches!(before, '_' | '$' | ')' | ']' | '}' | '\'' | '"' | '`')
            }) || after_keyword =>
            {
                quoted(&mut at, &mut spaced, '/');
                while units.get(at).is_some_and(|unit| unit.is_alphabetic()) {
                    spaced.push(units[at]);
                    at += 1;
                }
                previous = Some('/');
                word.clear();
                continue;
            }
            '{' => {
                spaced.push(unit);
                at += 1;
                braces.push(false);
                if units
                    .get(at)
                    .is_some_and(|next| !next.is_whitespace() && *next != '}')
                {
                    spaced.push(' ');
                }
                previous = Some('{');
                continue;
            }
            '}' => {
                spaced.push(unit);
                at += 1;
                if braces.pop() == Some(true) {
                    template(&mut at, &mut spaced, &mut braces);
                    previous = Some('`');
                } else {
                    previous = Some('}');
                }
                continue;
            }
            _ => {}
        }
        if is_word {
            let joined = at > 0 && word_unit(units[at - 1]);
            if !joined {
                word.clear();
            }
            word.push(unit);
        }
        if !unit.is_whitespace() {
            previous = Some(unit);
        }
        spaced.push(unit);
        at += 1;
    }
}

/// Adjacent pieces of the author's text as one.
fn merge_sources(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    pieces
        .into_iter()
        .for_each(|piece| match (merged.last_mut(), piece) {
            (Some(Piece::Source(_, end)), Piece::Source(start, next_end)) if *end == start => {
                *end = next_end
            }
            (_, piece) => merged.push(piece),
        });
    merged
}

/// Adjacent pieces of Supercov's text as one, but its statements, which each
/// keep their own start; a text in place of the author's is one of them, and
/// where it is is kept.
fn merge_inserted(pieces: Vec<Piece>) -> (Vec<Piece>, Vec<Replacement>) {
    let mut merged: Vec<Piece> = Vec::with_capacity(pieces.len());
    let mut replaced = Vec::new();
    pieces.into_iter().for_each(|piece| {
        let (next, replacing) = match piece {
            Piece::Replaced(text, start, end) => (text, Some((start, end))),
            Piece::Inserted(text) => (text, None),
            piece => {
                merged.push(piece);
                return;
            }
        };
        let length = next.len();
        let offset = match merged.pop() {
            Some(Piece::Inserted(mut text)) => {
                let offset = text.len();
                text.push_str(&next);
                merged.push(Piece::Inserted(text));
                offset
            }
            before => {
                merged.extend(before);
                merged.push(Piece::Inserted(next));
                0
            }
        };
        if let Some((start, end)) = replacing {
            replaced.push(Replacement {
                piece: merged.len() - 1,
                offset,
                length,
                start,
                end,
            });
        }
    });
    (merged, replaced)
}

/// The author's text the copy holds, in order: exactly the source when nothing
/// of it was left out.
#[cfg(test)]
pub(crate) fn authored_text(source: &str, pieces: &[Piece]) -> String {
    pieces
        .iter()
        .filter_map(|piece| match piece {
            Piece::Source(start, end) => Some(&source[*start as usize..*end as usize]),
            Piece::Inserted(_) | Piece::Statement(_) | Piece::Replaced(..) => None,
        })
        .collect()
}

/// The program a text is, printed so that two texts print the same exactly
/// when they are the same program: no comments, no parentheses the parser
/// kept, no layout.
pub(crate) fn normalized(text: &str, source_type: SourceType) -> Option<String> {
    let allocator = Allocator::default();
    let options = ParseOptions {
        preserve_parens: false,
        ..ParseOptions::default()
    };
    let mut parsed = Parser::new(&allocator, text, source_type)
        .with_options(options)
        .parse();
    if !parsed.errors.is_empty() {
        return None;
    }
    InfinityAsNumber {
        ast: oxc_ast::AstBuilder::new(&allocator),
    }
    .visit_program(&mut parsed.program);
    LayoutFlagsCleared.visit_program(&mut parsed.program);
    Some(printed(|p| {
        parsed.program.print(p, Context::default());
    }))
}

/// The global `Infinity` read as the number. The code generator prints a
/// literal too large for a double (`1e10000`) as `Infinity`; the copy keeps
/// the author's literal, which the minifying printer writes `1/0`. The two
/// are one program, unless the author shadowed `Infinity`, where the
/// generator's is the one that changed it.
struct InfinityAsNumber<'a> {
    ast: oxc_ast::AstBuilder<'a>,
}

impl<'a> VisitMut<'a> for InfinityAsNumber<'a> {
    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        if let Expression::Identifier(identifier) = expression
            && identifier.name == "Infinity"
        {
            *expression = self.ast.expression_numeric_literal(
                identifier.span,
                f64::INFINITY,
                None,
                NumberBase::Decimal,
            );
            return;
        }
        walk_mut::walk_expression(self, expression);
    }
}

/// A function's parentheses as written: oxc keeps whether one was
/// parenthesized (`pife`) and prints it so; the copy has the author's
/// parentheses, a function the transformers made has none. Layout, not the
/// program.
pub(crate) struct LayoutFlagsCleared;

impl<'a> VisitMut<'a> for LayoutFlagsCleared {
    fn visit_arrow_function_expression(
        &mut self,
        arrow: &mut oxc_ast::ast::ArrowFunctionExpression<'a>,
    ) {
        arrow.pife = false;
        walk_mut::walk_arrow_function_expression(self, arrow);
    }

    fn visit_function(
        &mut self,
        function: &mut oxc_ast::ast::Function<'a>,
        flags: oxc_syntax::scope::ScopeFlags,
    ) {
        function.pife = false;
        walk_mut::walk_function(self, function, flags);
    }
}

/// Where the author's text runs in the copy: for each of its pieces, the
/// copy's offset, its length and the source's offset, in UTF-16 units as V8
/// counts a script's offsets. A reader of V8's coverage of the copy turns a
/// range back into the source's offsets with it, exactly, where a source
/// map's nearest mapping only approximates a position between tokens.
pub(crate) fn authored_runs(source: &str, pieces: &[Piece]) -> Vec<u32> {
    let units = |text: &str| text.encode_utf16().count() as u32;
    let mut runs = Vec::new();
    // The source's UTF-16 offset of its byte offset `at`, counted on from the
    // last one asked, or from the start where the copy moved the author's
    // text before it (a re-export's specifier).
    let mut cursor = (0usize, 0u32);
    let mut copy = 0u32;
    pieces.iter().for_each(|piece| match piece {
        Piece::Source(start, end) => {
            let (start, end) = (*start as usize, *end as usize);
            if start < cursor.0 {
                cursor = (0, 0);
            }
            cursor.1 += units(&source[cursor.0..start]);
            cursor.0 = start;
            let length = units(&source[start..end]);
            runs.extend([copy, length, cursor.1]);
            copy += length;
        }
        Piece::Inserted(text) | Piece::Statement(text) | Piece::Replaced(text, ..) => {
            copy += units(text)
        }
    });
    runs
}

/// The copy's source map: each piece of the author's text maps to itself at
/// every token boundary and line end; what Supercov inserted maps to nothing.
pub(crate) fn identity_map(source: &str, pieces: &[Piece], file: &str) -> oxc_sourcemap::SourceMap {
    let source_lines = LineIndex::new(source);
    // The source position of an offset, counted on from the last one asked
    // (the author's text comes in order): counting each from its line's
    // start was quadratic on a long line.
    let mut cursor = (0u32, 0u32, 0u32);
    let mut position = |at: u32| {
        if at < cursor.0 {
            let (line, column) = source_lines.position(source, at);
            cursor = (at, line, column);
        } else {
            for unit in source[cursor.0 as usize..at as usize].chars() {
                if unit == '\n' {
                    cursor.1 += 1;
                    cursor.2 = 0;
                } else {
                    cursor.2 += unit.len_utf16() as u32;
                }
            }
            cursor.0 = at;
        }
        (cursor.1, cursor.2)
    };
    let mut tokens = Vec::new();
    let (mut line, mut column) = (0u32, 0u32);
    // Each token of Supercov's statements maps to nothing, so a range or a
    // statement that starts anywhere in one (a probe, a probe's own branch)
    // is in no report, whichever way a tool looks for the nearest mapping.
    // Its last character maps where the author's text before it does: a
    // range of the author's that ends just before it (V8's, read at its end
    // less one) stays the author's. Supercov's text that opens around the
    // author's (a wrapper's parentheses, the `{` of a block it made of an
    // arrow's body) maps to where the author's text next begins, which is
    // where the wrapped expression begins without Supercov; text that closes
    // around it has no mapping, so a position there reads as the author's
    // text before it.
    let mut last: Option<(u32, u32)> = None;
    pieces.iter().enumerate().for_each(|(index, piece)| {
        match piece {
            Piece::Inserted(text) | Piece::Replaced(text, ..) => {
                let units: Vec<char> = text.chars().collect();
                let closing = units
                    .iter()
                    .take_while(|unit| matches!(unit, ')' | ']' | '}' | ';' | ',' | ' '))
                    .count();
                let tail = units
                    .iter()
                    .rposition(|unit| *unit == ';')
                    .map_or(closing, |at| (at + 1).max(closing));
                let statements = units[closing..]
                    .iter()
                    .position(|unit| matches!(unit, ';' | '{' | '}'))
                    .map_or(units.len(), |at| closing + at + 1);
                let wrapper = text[units[..tail]
                    .iter()
                    .map(|unit| unit.len_utf8())
                    .sum::<usize>()..]
                    .starts_with("try");
                let opens = !text.trim_end().ends_with([';', ')', ']', '}']) && !wrapper;
                let next = pieces[index + 1..]
                    .iter()
                    .find_map(|piece| match piece {
                        Piece::Source(start, _) => Some(*start),
                        _ => None,
                    })
                    .filter(|start| {
                        opens
                            && !source[*start as usize..]
                                .starts_with(|unit: char| unit.is_whitespace())
                    })
                    .map(&mut position);
                let mut previous_word = false;
                units.iter().enumerate().for_each(|(at, unit)| {
                    let word = word_unit(*unit);
                    let begins =
                        at == statements || at > 0 && matches!(units[at - 1], ';' | '{' | '}');
                    if at >= statements && at < tail && begins && !unit.is_whitespace() {
                        open_statement(&mut tokens, line, column, last);
                    } else if at >= statements && at < tail && (!word || !previous_word) {
                        tokens.push(supercovs_token(line, column, *unit, last));
                    }
                    if at == tail {
                        if let Some((source_line, source_column)) = next {
                            tokens.push(oxc_sourcemap::Token::new(
                                line,
                                column,
                                source_line,
                                source_column,
                                Some(0),
                                None,
                            ));
                        } else if tail > closing || wrapper {
                            open_statement(&mut tokens, line, column, last);
                        }
                    }
                    previous_word = word;
                    advance(*unit, &mut line, &mut column);
                });
            }
            Piece::Statement(text) => {
                let mut previous_word = false;
                let count = text.chars().count();
                let leading = text.chars().take_while(|unit| *unit == ' ').count();
                text.chars().enumerate().for_each(|(at, unit)| {
                    let word = word_unit(unit);
                    if at + 1 == count {
                        if let Some((source_line, source_column)) = last {
                            tokens.push(oxc_sourcemap::Token::new(
                                line,
                                column,
                                source_line,
                                source_column,
                                Some(0),
                                None,
                            ));
                        } else {
                            tokens.push(oxc_sourcemap::Token::new(line, column, 0, 0, None, None));
                        }
                    } else if at == leading {
                        open_statement(&mut tokens, line, column, last);
                    } else if at > leading && (!word || !previous_word) {
                        tokens.push(supercovs_token(line, column, unit, last));
                    }
                    previous_word = word;
                    advance(unit, &mut line, &mut column);
                });
            }
            Piece::Source(start, end) => {
                let text = &source[*start as usize..*end as usize];
                let mut previous_word = false;
                // The author's text runs on in the copy as in the source: its
                // place there moves with its place here.
                let (mut source_line, mut source_column) = position(*start);
                text.chars().for_each(|unit| {
                    let word = word_unit(unit);
                    // A line break has no mapping: without Supercov, a tool
                    // that maps the file through its own map (Vite's) finds
                    // none there either, and reads a range that ends at the
                    // line's end as ending past the last mapped character.
                    // Nor does a line's indentation: c8 takes a range whose
                    // start maps to nothing (Supercov's) to start where the
                    // line's first column maps, and counted Supercov's ranges
                    // as the author's while the indentation mapped.
                    let indentation = unit.is_whitespace()
                        && tokens.last().is_none_or(|token: &oxc_sourcemap::Token| {
                            token.get_dst_line() != line
                        });
                    if (!word || !previous_word) && unit != '\n' && !indentation {
                        last = Some((source_line, source_column));
                        tokens.push(oxc_sourcemap::Token::new(
                            line,
                            column,
                            source_line,
                            source_column,
                            Some(0),
                            None,
                        ));
                    }
                    previous_word = word;
                    advance(unit, &mut line, &mut column);
                    advance(unit, &mut source_line, &mut source_column);
                });
            }
        }
    });
    oxc_sourcemap::SourceMap::new(
        None,
        Vec::<Arc<str>>::new(),
        None,
        vec![Arc::from(file)],
        vec![Some(Arc::from(source))],
        tokens.into_boxed_slice(),
        None,
    )
}

/// A token of Supercov's statement: unmapped where an expression or a
/// statement can begin (a word, a quote, a prefix operator), so that no tool
/// counts one of Supercov's as the author's; mapped where the author's text
/// before it is where none can (`;`, `)`, `{`, `||`, `.`…), so that the
/// unmapped token after it stays apart when a tool composes this map with its
/// own (see `open_statement`), and a range that ends there reads as the
/// author's, as the code generator's copy had it.
fn supercovs_token(
    line: u32,
    column: u32,
    unit: char,
    last: Option<(u32, u32)>,
) -> oxc_sourcemap::Token {
    let (source_line, source_column) = last.unwrap_or((0, 0));
    if after_no_expression(unit) {
        oxc_sourcemap::Token::new(line, column, source_line, source_column, Some(0), None)
    } else {
        oxc_sourcemap::Token::new(line, column, 0, 0, None, None)
    }
}

/// Text no expression or statement begins with, and where no range of V8's
/// begins: V8 begins a block's range at its `{`, a wrapped operand's at its
/// `(`, and the range of the right side of `||`, `&&`, `??` or `? :` at the
/// operator.
fn after_no_expression(unit: char) -> bool {
    matches!(
        unit,
        ' ' | ';' | ',' | ')' | ']' | '}' | '=' | '.' | '*' | '%' | '^' | '>'
    )
}

/// A character of a name or a number.
fn word_unit(unit: char) -> bool {
    unit.is_alphanumeric() || unit == '_' || unit == '$'
}

/// The line and column past `unit`.
fn advance(unit: char, line: &mut u32, column: &mut u32) {
    if unit == '\n' {
        *line += 1;
        *column = 0;
    } else {
        *column += unit.len_utf16() as u32;
    }
}

/// An unmapped token where a statement of Supercov's begins, after a mapped
/// one on the character before it. A tool that composes its own map with this
/// one (Vite) drops an unmapped token that follows another or begins a line;
/// with nothing unmapped at the statement's start, a look to the right would
/// find the author's next token and count Supercov's statement as the
/// author's. The character before maps where the author's text before it does.
fn open_statement(
    tokens: &mut Vec<oxc_sourcemap::Token>,
    line: u32,
    column: u32,
    last: Option<(u32, u32)>,
) {
    let (source_line, source_column) = last.unwrap_or((0, 0));
    let mapped = oxc_sourcemap::Token::new(
        line,
        column.saturating_sub(1),
        source_line,
        source_column,
        Some(0),
        None,
    );
    match tokens.last_mut() {
        Some(token)
            if token.get_dst_line() == line
                && token.get_dst_col() + 1 == column
                && token.get_source_id().is_none() =>
        {
            *token = mapped;
        }
        Some(token) if token.get_dst_line() == line && token.get_source_id().is_some() => {}
        _ if column > 0 => tokens.push(mapped),
        _ => {}
    }
    tokens.push(oxc_sourcemap::Token::new(line, column, 0, 0, None, None));
}

/// Where each line of the source starts, for a byte offset's line and its
/// column in UTF-16 units, as source maps count them.
struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    fn new(source: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(at, _)| at as u32 + 1));
        Self { starts }
    }

    fn position(&self, source: &str, at: u32) -> (u32, u32) {
        let line = self.starts.partition_point(|start| *start <= at) - 1;
        let start = self.starts[line] as usize;
        let column = source[start..at as usize].encode_utf16().count() as u32;
        (line as u32, column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each token of the author's text maps to its own place, wherever
    /// Supercov's insertions moved it on its line; a line break and a line's
    /// indentation map to nothing. Supercov's statement maps to nothing where
    /// an expression can begin and to the author's last character before it
    /// elsewhere; Supercov's text that opens around the author's maps to where
    /// the author's begins.
    #[test]
    fn the_authors_text_maps_to_itself_and_what_was_inserted_to_nothing() {
        let source = "let a = 1\nfoo(a);\n";
        let pieces = [
            Piece::Source(0, 10),
            Piece::Statement("X();".into()),
            Piece::Source(10, 13),
            Piece::Inserted("(".into()),
            Piece::Source(13, 18),
        ];
        let map = identity_map(source, &pieces, "src/a.js");
        let tokens = map
            .get_tokens()
            .map(|token| {
                (
                    token.get_dst_line(),
                    token.get_dst_col(),
                    token
                        .get_source_id()
                        .map(|_| (token.get_src_line(), token.get_src_col())),
                )
            })
            .collect::<Vec<_>>();
        for expected in [
            (0, 0, Some((0, 0))),
            (0, 4, Some((0, 4))),
            (0, 6, Some((0, 6))),
            (0, 8, Some((0, 8))),
            (1, 0, None),
            (1, 1, None),
            (1, 2, Some((0, 8))),
            (1, 3, Some((0, 8))),
            (1, 4, Some((1, 0))),
            (1, 7, Some((1, 3))),
            (1, 8, Some((1, 3))),
            (1, 9, Some((1, 4))),
            (1, 10, Some((1, 5))),
            (1, 11, Some((1, 6))),
        ] {
            assert!(tokens.contains(&expected), "{expected:?} in {tokens:?}");
        }
        for line_break in [(0, 9), (1, 12)] {
            assert!(
                !tokens
                    .iter()
                    .any(|(line, column, _)| (*line, *column) == line_break),
                "{line_break:?} in {tokens:?}"
            );
        }
        assert_eq!(
            map.get_sources().collect::<Vec<_>>(),
            [&Arc::from("src/a.js")]
        );
        assert_eq!(
            map.get_source_contents().collect::<Vec<_>>(),
            [Some(&Arc::from(source))]
        );
    }

    /// Non-ASCII text counts columns in UTF-16 units, as source maps do.
    #[test]
    fn columns_are_counted_in_utf16_units() {
        let source = "const s = '\u{1F600}'; f()\n";
        let pieces = [Piece::Source(0, source.len() as u32)];
        let map = identity_map(source, &pieces, "src/e.js");
        let f = source.find(" f()").unwrap() as u32 + 1;
        assert_eq!(LineIndex::new(source).position(source, f), (0, 16));
        assert!(
            map.get_tokens()
                .any(|token| token.get_dst_col() == 16 && token.get_src_col() == 16)
        );
    }

    /// Only a brace of code gets its space: text inside a string, a template
    /// or a regular expression is the program's, left as it is.
    #[test]
    fn only_a_brace_of_code_is_spaced() {
        for (text, spaced) in [
            ("{a()}", "{ a()}"),
            ("{}", "{}"),
            ("if(x){y()}", "if(x){ y()}"),
            ("{ a()}{\nb()}{{c}}", "{ a()}{\nb()}{ { c}}"),
            (r"/\p{L}+/u.test(s)", r"/\p{L}+/u.test(s)"),
            (r"x=/[{]/;{y()}", r"x=/[{]/;{ y()}"),
            (r"return /a{2}/", r"return /a{2}/"),
            ("a/b;{c()}", "a/b;{ c()}"),
            ("a=`x{y}${z}{w}`;{v()}", "a=`x{y}${z}{w}`;{ v()}"),
            ("a=`${{b:1}}`", "a=`${{ b:1}}`"),
            ("s='{x}';t=\"{y}\";{z()}", "s='{x}';t=\"{y}\";{ z()}"),
            (r"s='\'{';{z()}", r"s='\'{';{ z()}"),
            ("s='x';{}{ a()}{\nb()}{c}", "s='x';{}{ a()}{\nb()}{ c}"),
        ] {
            assert_eq!(spaced_blocks(text), spaced, "{text}");
        }
    }

    /// Statements stay apart: each begins with its own unmapped token. A
    /// text in place of the author's joins Supercov's text beside it, and
    /// where it is in that text is kept.
    #[test]
    fn adjacent_pieces_of_one_kind_merge() {
        let (pieces, replaced) = merge_inserted(merge_sources(vec![
            Piece::Source(0, 2),
            Piece::Source(2, 5),
            Piece::Inserted("a".into()),
            Piece::Replaced("bc".into(), 5, 7),
            Piece::Source(7, 9),
            Piece::Replaced("d".into(), 9, 10),
            Piece::Statement("x;".into()),
            Piece::Statement("y;".into()),
        ]));
        assert_eq!(
            pieces,
            [
                Piece::Source(0, 5),
                Piece::Inserted("abc".into()),
                Piece::Source(7, 9),
                Piece::Inserted("d".into()),
                Piece::Statement("x;".into()),
                Piece::Statement("y;".into()),
            ]
        );
        let places = replaced
            .iter()
            .map(|at| (at.piece, at.offset, at.length, at.start, at.end))
            .collect::<Vec<_>>();
        assert_eq!(places, [(1, 1, 2, 5, 7), (3, 0, 1, 9, 10)]);
    }

    /// Where Supercov's text in place of the author's is in the copy, in
    /// UTF-16 units: moved by the spaces after the `{` of Supercov's text
    /// before it and in it, the source's offsets past the author's wide
    /// characters.
    #[test]
    fn a_replacement_is_placed_where_the_copy_holds_it() {
        let source = "é = a.b;\n";
        let allocator = Allocator::default();
        let program = Parser::new(&allocator, source, SourceType::mjs())
            .parse()
            .program;
        let member = source.find(".b").unwrap() as u32;
        let copy = finish(
            vec![
                Piece::Source(0, member),
                Piece::Inserted("{x}".into()),
                Piece::Replaced("[(()=>{return`b`})()]".into(), member, member + 2),
                Piece::Source(member + 2, source.len() as u32),
            ],
            program.span,
            source,
            &program,
        );
        assert_eq!(copy.code, "é = a{ x}[(()=>{ return`b`})()];\n");
        let at = copy.code.find('[').unwrap();
        assert_eq!(
            copy.replaced,
            [
                copy.code[..at].encode_utf16().count() as u32,
                "[(()=>{ return`b`})()]".len() as u32,
                5,
                2
            ]
        );
    }

    /// A pass over a finished copy: the author's text it cuts keeps its place
    /// in the source, what it writes over is Supercov's in place of it, and
    /// what an earlier pass wrote over moves, or grows where an edit falls in
    /// it. An offset in Supercov's text is where the author's next begins.
    #[test]
    fn a_pass_over_a_finished_copy_keeps_the_authors_text_in_place() {
        let source = "\u{e9} = a.b(c)[d];\n";
        let at = |text: &str| source.find(text).unwrap() as u32;
        let end = source.len() as u32;
        // The copy as it was: `é = P(a.b(c)XY);` and a statement after it,
        // where `XY` is in place of `[d]`.
        let copy = Finished::new(
            source,
            vec![
                Piece::Source(0, at("a")),
                Piece::Inserted("P(".into()),
                Piece::Source(at("a"), at("[")),
                Piece::Inserted("XY)".into()),
                Piece::Source(at(";"), end),
                Piece::Statement("q(1);".into()),
            ],
        );
        let code = "\u{e9} = P(a.b(c)XY);\nq(1);";
        let place = |text: &str| code.find(text).unwrap();
        assert_eq!(copy.authors_offset(0), 0);
        assert_eq!(copy.authors_offset(place("b(")), at("b(") as usize);
        assert_eq!(copy.authors_offset(place("P(")), at("a") as usize);
        assert_eq!(copy.authors_offset(place("Y)")), at(";") as usize);
        assert_eq!(copy.authors_offset(place("q(")), source.len());
        let edited = copy.edited(
            code,
            &[12, 2, 10, 3],
            vec![
                TextEdit::insert(place("a."), 0, "w(".into()),
                TextEdit::replace(place(".b"), place("(c)"), ", 'b')".into()),
                TextEdit::insert(place("XY"), 0, ")".into()),
                TextEdit::insert(place("Y)"), 0, "-".into()),
                TextEdit::insert(place("1)"), 0, "0, ".into()),
            ],
            vec!["\n end();".into()],
        );
        assert_eq!(
            edited.code,
            "\u{e9} = P(w(a, 'b')(c))X-Y);\nq(0, 1);\n end();"
        );
        assert_eq!(
            edited.pieces,
            [
                Piece::Source(0, at("a")),
                Piece::Inserted("P(".into()),
                Piece::Inserted("w(".into()),
                Piece::Source(at("a"), at(".b")),
                Piece::Inserted(", 'b')".into()),
                Piece::Source(at("(c)"), at("[")),
                Piece::Inserted(")".into()),
                Piece::Inserted("X".into()),
                Piece::Inserted("-".into()),
                Piece::Inserted("Y)".into()),
                Piece::Source(at(";"), end),
                Piece::Statement("q(".into()),
                Piece::Inserted("0, ".into()),
                Piece::Statement("1);".into()),
                Piece::Statement("\n end();".into()),
            ]
        );
        // `, 'b')` in place of `.b`, and `X-Y` in place of `[d]`.
        let unit = |text: &str| {
            edited.code[..edited.code.find(text).unwrap()]
                .encode_utf16()
                .count() as u32
        };
        assert_eq!(
            edited.replaced,
            [unit(", 'b')"), 6, 5, 2, unit("X-Y"), 3, 10, 3]
        );
        // An edit may take out text of both: what is the author's in it. One
        // where it ends finds nothing to lay out before it.
        let mixed = copy.edited(
            code,
            &[],
            vec![
                TextEdit::replace(place("(c)"), place("Y)"), "!".into()),
                TextEdit::insert(place("Y)"), 0, "?".into()),
            ],
            Vec::new(),
        );
        assert_eq!(mixed.code, "\u{e9} = P(a.b!?Y);\nq(1);");
        // With no edit it is the copy it was, and so is one of nothing.
        let same = copy.edited(code, &[12, 2, 10, 3], Vec::new(), Vec::new());
        assert_eq!((same.code.as_str(), &same.pieces), (code, &copy.pieces));
        assert_eq!(same.replaced, [12, 2, 10, 3]);
        let empty = Finished::new("", Vec::new()).edited("", &[], Vec::new(), Vec::new());
        assert_eq!((empty.code.as_str(), empty.pieces.len()), ("", 0));
    }

    /// A top-level function or class that starts a line starts one column in;
    /// an implementation after its overload signature stays beside it, and a
    /// declaration that only declares is left where it is.
    #[test]
    fn a_top_level_declaration_starts_off_its_line_start() {
        let source = "a();\nfunction f() {}\nclass C {}\nfunction g(): void;\nfunction g() {}\ndeclare function h(): void;\nconst x = 1;\n";
        let allocator = Allocator::default();
        let program = oxc_parser::Parser::new(&allocator, source, SourceType::ts())
            .parse()
            .program;
        let untouched = |program: &Program<'_>, source: &str| {
            let span = program.span;
            finish(
                vec![Piece::Source(span.start, span.end)],
                span,
                source,
                program,
            )
            .code
        };
        assert_eq!(
            untouched(&program, source),
            "a();\n function f() {}\n class C {}\n function g(): void;\nfunction g() {}\ndeclare function h(): void;\nconst x = 1;\n"
        );
        // A declaration that opens the file has no line before it.
        let source = "function f() {}\n";
        let program = oxc_parser::Parser::new(&allocator, source, SourceType::mjs())
            .parse()
            .program;
        assert_eq!(untouched(&program, source), source);
    }

    /// Two texts normalize alike exactly when they are the same program;
    /// text that does not parse normalizes to nothing.
    /// A literal too large for a double is the number the generator prints
    /// as `Infinity`: the copy that keeps the author's literal is the same
    /// program. A different number is not.
    #[test]
    fn an_overflowing_literal_is_the_generators_infinity() {
        let module = SourceType::mjs();
        assert_eq!(
            normalized("x = 10e10000; y = [-1e400]", module),
            normalized("x = Infinity; y = [-Infinity]", module)
        );
        assert_ne!(
            normalized("x = 1e300", module),
            normalized("x = Infinity", module)
        );
        // Where the author shadows `Infinity`, the generator's identifier
        // reads the parameter: its program is the changed one. The copy keeps
        // the author's literal, and is accepted.
        assert_eq!(
            normalized("function f(Infinity) { return 1e10000 }", module),
            normalized("function f(Infinity) { return Infinity }", module)
        );
    }

    #[test]
    fn normalizing_keeps_the_program_and_drops_its_layout() {
        let module = SourceType::mjs();
        assert_eq!(
            normalized("a = (1)\n// c\nf(a)", module),
            normalized("a=1;f(a);", module)
        );
        assert_ne!(
            normalized("a = 1; f(a)", module),
            normalized("a = 1; g(a)", module)
        );
        assert_eq!(normalized("a = (", module), None);
    }
}
