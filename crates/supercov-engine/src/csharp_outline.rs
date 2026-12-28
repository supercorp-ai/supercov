//! What a C# file declares, for `crate::source_units`.
//!
//! Told by its brackets and by the words a declaration begins with, and not
//! by a grammar: C# gets new syntax every year, and these stay as they are.
//! What is not understood belongs to what it stands in, so that a change
//! there is one of the whole type or of the whole file.

use std::ops::Range;

use crate::source_units::{Item, Outline, universally_significant};

/// Words that may stand before a declaration's own.
const MODIFIERS: &[&str] = &[
    "abstract",
    "async",
    "closed",
    "const",
    "event",
    "extern",
    "file",
    "fixed",
    "internal",
    "new",
    "override",
    "partial",
    "private",
    "protected",
    "public",
    "readonly",
    "ref",
    "required",
    "scoped",
    "sealed",
    "static",
    "unsafe",
    "virtual",
    "volatile",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A name or a keyword.
    Word,
    /// A string, a character or a number.
    Value,
    /// `=>`.
    Arrow,
    Mark(u8),
}

#[derive(Clone, Copy)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
}

/// A `#if`, the next of its branches, and its end.
enum Branch {
    If,
    Else,
    End,
}

pub(crate) enum Text {
    Comment,
    String,
}

fn line_end(bytes: &[u8], at: usize) -> usize {
    let end = bytes[at..].iter().position(|byte| *byte == b'\n');
    end.map_or(bytes.len(), |end| at + end)
}

fn run(bytes: &[u8], at: usize, of: u8) -> usize {
    bytes[at..].iter().take_while(|byte| **byte == of).count()
}

/// Where the comment, the string or the character that begins at `at` ends.
pub(crate) fn text(bytes: &[u8], at: usize) -> Option<(Text, usize)> {
    match (bytes[at], bytes.get(at + 1)) {
        (b'/', Some(b'/')) => Some((Text::Comment, line_end(bytes, at))),
        (b'/', Some(b'*')) => {
            let end = bytes[at + 2..].windows(2).position(|pair| pair == b"*/");
            Some((Text::Comment, end.map_or(bytes.len(), |end| at + end + 4)))
        }
        (b'"' | b'$' | b'@', _) => string(bytes, at).map(|end| (Text::String, end)),
        (b'\'', _) => character(bytes, at).map(|end| (Text::String, end)),
        _ => None,
    }
}

/// `'a'`, and `None` for a quote that is no character's: in a text that is
/// not compiled, or in the format of a string's value.
fn character(bytes: &[u8], at: usize) -> Option<usize> {
    let line = &bytes[at + 1..line_end(bytes, at)];
    let first = if line.first() == Some(&b'\\') {
        2
    } else {
        // The bytes of one character.
        1 + line
            .iter()
            .skip(1)
            .take_while(|byte| **byte & 0xC0 == 0x80)
            .count()
    };
    let end = line.iter().skip(first).position(|byte| *byte == b'\'')?;
    // `'\u{…}'` and its like have more after the backslash.
    (end == 0 || first == 2 && end < 9).then_some(at + first + end + 2)
}

/// `"…"`, `@"…"`, `$"…{…}…"`, `"""…"""` and `$$"""…{{…}}…"""`.
fn string(bytes: &[u8], at: usize) -> Option<usize> {
    let prefix = bytes[at..]
        .iter()
        .take_while(|byte| matches!(byte, b'$' | b'@'));
    let prefix = prefix.count();
    let holes = bytes[at..at + prefix]
        .iter()
        .filter(|byte| **byte == b'$')
        .count();
    let verbatim = holes < prefix;
    let mut at = at + prefix;
    let quotes = run(bytes, at, b'"');
    if quotes == 0 {
        return None;
    }
    let raw = quotes > 2 && !verbatim;
    if quotes == 2 {
        return Some(at + 2);
    }
    let closing = if raw { quotes } else { 1 };
    at += closing;
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                let quotes = run(bytes, at, b'"');
                if verbatim && quotes.is_multiple_of(2) || quotes < closing {
                    at += quotes;
                } else {
                    return Some(at + if verbatim { quotes } else { closing });
                }
            }
            b'{' if holes > 0 => {
                let braces = run(bytes, at, b'{');
                at += braces;
                // Two are one of the text, where one begins a value.
                let opens = if raw {
                    braces >= holes
                } else {
                    braces % 2 == 1
                };
                if opens {
                    at = hole(bytes, at) + holes;
                }
            }
            b'\\' if !raw && !verbatim => at += 2,
            // It has no end, in a text that is not compiled.
            b'\n' if !raw && !verbatim => return Some(at),
            _ => at += 1,
        }
    }
    Some(bytes.len())
}

/// Where the value ends that begins at `at` within a string.
fn hole(bytes: &[u8], mut at: usize) -> usize {
    let mut depth = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b'}' if depth == 0 => break,
            b')' | b']' | b'}' => depth -= 1,
            _ => {
                if let Some((_, end)) = text(bytes, at) {
                    at = end;
                    continue;
                }
            }
        }
        at += 1;
    }
    at
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// A file's tokens. Where its brackets do not match, none.
struct File<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    /// Where the bracket that a token opens is closed.
    closed: Vec<usize>,
    comments: Vec<(usize, usize)>,
    strings: Vec<(usize, usize)>,
}

impl<'a> File<'a> {
    fn read(source: &'a str) -> Self {
        let mut file = Self {
            source,
            tokens: Vec::new(),
            closed: Vec::new(),
            comments: Vec::new(),
            strings: Vec::new(),
        };
        let branches = file.split();
        file.choose(&branches);
        if !file.matches() {
            file.tokens.clear();
        }
        file
    }

    /// Each `#if` and what goes with it, and how many tokens are before it.
    fn split(&mut self) -> Vec<(Branch, usize)> {
        let bytes = self.source.as_bytes();
        let mut branches = Vec::new();
        let mut at = if self.source.starts_with('\u{feff}') {
            3
        } else {
            0
        };
        let mut first_of_line = true;
        while at < bytes.len() {
            let start = at;
            if bytes[at].is_ascii_whitespace() {
                first_of_line |= bytes[at] == b'\n';
                at += 1;
                continue;
            }
            if bytes[at] == b'#' && first_of_line {
                at = line_end(bytes, at);
                self.directive(start..at, &mut branches);
                continue;
            }
            first_of_line = false;
            if let Some((text, end)) = text(bytes, at) {
                at = end;
                match text {
                    Text::Comment => self.comment(start, end),
                    Text::String => {
                        self.strings.push((start, end));
                        self.push(Kind::Value, start, end);
                    }
                }
                continue;
            }
            at += 1;
            let kind = match bytes[start] {
                b'=' if bytes.get(at) == Some(&b'>') => {
                    at += 1;
                    Kind::Arrow
                }
                first if is_word(first) || first == b'@' => {
                    at += bytes[at..]
                        .iter()
                        .take_while(|byte| is_word(**byte))
                        .count();
                    if first.is_ascii_digit() {
                        Kind::Value
                    } else {
                        Kind::Word
                    }
                }
                mark => Kind::Mark(mark),
            };
            self.push(kind, start, at);
        }
        branches
    }

    fn push(&mut self, kind: Kind, start: usize, end: usize) {
        self.tokens.push(Token { kind, start, end });
    }

    fn comment(&mut self, start: usize, end: usize) {
        if !universally_significant(&self.source[start..end]) {
            self.comments.push((start, end));
        }
    }

    /// A line for the compiler. One that only an editor or the compiler's
    /// warnings read is a comment.
    fn directive(&mut self, line: Range<usize>, branches: &mut Vec<(Branch, usize)>) {
        let said = &self.source[line.clone()];
        let word = said[1..].trim_start();
        let end = word.find(|character: char| !character.is_ascii_alphabetic());
        let (word, rest) = word.split_at(end.unwrap_or(word.len()));
        let branch = match word {
            "if" => Branch::If,
            "elif" | "else" => Branch::Else,
            "endif" => Branch::End,
            _ => {
                if matches!(word, "region" | "endregion")
                    || word == "pragma" && rest.trim_start().starts_with("warning")
                {
                    self.comment(line.start, line.end);
                }
                return;
            }
        };
        if let Some(comment) = said.find("//") {
            self.comment(line.start + comment, line.end);
        }
        branches.push((branch, self.tokens.len()));
    }

    /// The branches of an `#if` stand next to each other, unless one opens
    /// what is closed after them all: the first is read then.
    fn choose(&mut self, branches: &[(Branch, usize)]) {
        let mut left_out = vec![false; self.tokens.len()];
        let mut open = Vec::<Vec<usize>>::new();
        for (branch, at) in branches {
            match branch {
                Branch::If => open.push(vec![*at]),
                Branch::Else => open
                    .iter_mut()
                    .last()
                    .into_iter()
                    .for_each(|group| group.push(*at)),
                Branch::End => {
                    let Some(mut group) = open.pop() else {
                        continue;
                    };
                    group.push(*at);
                    let whole = group.windows(2).all(|branch| {
                        let tokens = branch[0]..branch[1];
                        let mut depth = 0;
                        tokens.filter(|at| !left_out[*at]).all(|at| {
                            match self.tokens[at].kind {
                                Kind::Mark(b'(' | b'[' | b'{') => depth += 1,
                                Kind::Mark(b')' | b']' | b'}') => depth -= 1,
                                _ => {}
                            }
                            depth >= 0
                        }) && depth == 0
                    });
                    if !whole {
                        left_out[group[1]..*at].fill(true);
                    }
                }
            }
        }
        let mut left_out = left_out.into_iter();
        self.tokens.retain(|_| left_out.next() == Some(false));
    }

    fn matches(&mut self) -> bool {
        self.closed = vec![0; self.tokens.len()];
        let mut open = Vec::new();
        for (at, token) in self.tokens.iter().enumerate() {
            let opened_by = match token.kind {
                Kind::Mark(b'(' | b'[' | b'{') => {
                    open.push(at);
                    continue;
                }
                Kind::Mark(b')') => b'(',
                Kind::Mark(b']') => b'[',
                Kind::Mark(b'}') => b'{',
                _ => continue,
            };
            match open.pop() {
                Some(before) if self.tokens[before].kind == Kind::Mark(opened_by) => {
                    self.closed[before] = at;
                }
                _ => return false,
            }
        }
        open.is_empty()
    }

    fn word(&self, at: usize) -> &'a str {
        match self.tokens.get(at) {
            Some(token) if token.kind == Kind::Word => &self.source[token.start..token.end],
            _ => "",
        }
    }

    fn is(&self, at: usize, mark: u8) -> bool {
        self.tokens
            .get(at)
            .is_some_and(|token| token.kind == Kind::Mark(mark))
    }

    /// The tokens from `at` on that are in no bracket, and those that open
    /// one.
    fn outer(&self, at: usize, end: usize) -> impl Iterator<Item = usize> {
        let next = |at: &usize| self.closed.get(*at).map(|closed| closed.max(at) + 1);
        std::iter::successors(Some(at), next).take_while(move |at| *at < end)
    }

    /// The first of them that `stops`, or `end`.
    fn find(&self, at: usize, end: usize, stops: impl Fn(Kind) -> bool) -> usize {
        let mut tokens = self.outer(at, end);
        tokens
            .find(|at| stops(self.tokens[*at].kind))
            .unwrap_or(end)
    }

    /// Where the body begins of what is declared from `at` on, and where it
    /// ends: both `end` for what is not understood.
    fn body(&self, at: usize, end: usize) -> (usize, usize) {
        let begins = |kind| matches!(kind, Kind::Mark(b'{' | b';') | Kind::Arrow);
        let begin = self.find(at, end, begins);
        let last = if begin < end && self.is(begin, b'{') {
            self.closed[begin]
        } else {
            self.find(begin, end, |kind| kind == Kind::Mark(b';'))
        };
        (begin, last)
    }

    fn after_attributes(&self, mut at: usize) -> usize {
        while self.is(at, b'[') {
            at = self.closed[at] + 1;
        }
        at
    }

    fn after_words(&self, mut at: usize, words: &[&str]) -> usize {
        while words.contains(&self.word(at)) {
            at += 1;
        }
        at
    }

    /// What comes after the list of types that may begin at `at`.
    fn after_types(&self, at: usize, end: usize) -> usize {
        if !self.is(at, b'<') {
            return at;
        }
        let last = self.find(at, end, |kind| kind == Kind::Mark(b'>'));
        (last + 1).min(end)
    }

    /// Where the list of types begins that ends at `at`, or `at` itself.
    fn before_types(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        (0..=at).rev().find(|begin| {
            depth += i32::from(self.is(*begin, b'>')) - i32::from(self.is(*begin, b'<'));
            depth <= 0
        })
    }

    /// Where the name begins whose last word, or list of types, is at `at`:
    /// with the interface in front that a member is for. `None` where no
    /// name ends there.
    fn name(&self, at: usize) -> Option<usize> {
        let types = self.before_types(at)?;
        let word = if types < at {
            types.checked_sub(1)?
        } else {
            at
        };
        if self.word(word).is_empty() {
            return None;
        }
        let before = word
            .checked_sub(2)
            .filter(|before| self.is(before + 1, b'.'));
        before.map_or(Some(word), |before| self.name(before))
    }

    /// Where the name begins of what is declared from `at` on, and where its
    /// parameters do. A tuple begins as they do, with no name in front.
    fn named(&self, at: usize, end: usize) -> Option<(usize, usize)> {
        let brackets = self.outer(at, end).skip(1);
        let mut brackets = brackets.filter(|open| self.is(*open, b'('));
        brackets.find_map(|open| Some((self.name(open - 1)?, open)))
    }

    /// The name of the property or the event whose own words are these.
    fn property(&self, words: Range<usize>) -> Option<String> {
        let last = self.outer(words.start, words.end).last()?;
        if !self.is(last, b'[') {
            return Some(self.joined(self.name(last)?..words.end));
        }
        let name = self.joined(self.name(last - 1)?..last);
        Some(format!("{name}[{}]", self.parameters(last)))
    }

    /// The types of the parameters that begin at `open`: overloads are told
    /// apart by them.
    fn parameters(&self, open: usize) -> String {
        let end = self.closed[open];
        let mut types = Vec::new();
        let mut at = open + 1;
        while at < end {
            let (mut depth, mut value) = (0, None);
            let mut tokens = self.outer(at, end);
            let stop = tokens.find(|at| {
                match self.tokens[*at].kind {
                    Kind::Mark(b',') => return depth <= 0,
                    Kind::Mark(b'<') => depth += 1,
                    Kind::Mark(b'>') => depth -= 1,
                    Kind::Mark(b'=') => value = value.or(Some(*at)),
                    _ => {}
                }
                false
            });
            let stop = stop.unwrap_or(end);
            let from = self.after_attributes(at);
            let from = self.after_words(from, &["params", "readonly", "scoped", "this"]);
            // Its name comes last.
            let until = value.unwrap_or(stop);
            let named = from + 1 < until && !self.word(until - 1).is_empty();
            types.push(self.joined(from..until - usize::from(named)));
            at = stop + 1;
        }
        types.join(", ")
    }

    /// What `tokens` say, however they are set, and without what is said of a
    /// type parameter.
    fn joined(&self, tokens: Range<usize>) -> String {
        let mut text = String::new();
        let mut before = None;
        let mut at = tokens.start;
        while at < tokens.end {
            if let Some(before) = before {
                let another = self.is(before, b',');
                if self.is(at, b'[') && (another || self.is(before, b'<')) {
                    at = self.closed[at] + 1;
                    continue;
                }
                let word = self.word(before);
                let words = !word.is_empty() && !self.word(at).is_empty();
                if words || another || word == "operator" {
                    text.push(' ');
                }
            }
            let token = self.tokens[at];
            text.push_str(&self.source[token.start..token.end]);
            before = Some(at);
            at += 1;
        }
        text
    }
}

/// What is declared between two braces, or in the whole file.
struct Body {
    tokens: Range<usize>,
    of_type: bool,
}

struct Declarations<'a> {
    file: &'a File<'a>,
    found: Vec<Item>,
    bodies: Vec<Body>,
}

impl Declarations<'_> {
    fn add(&mut self, name: String, kind: &'static str, first: usize, last: usize) {
        self.found.push(Item {
            name,
            kind,
            start: self.file.tokens[first].start,
            end: self.file.tokens[last].end,
            inert: false,
        });
    }

    /// What is between these braces is read later.
    fn within(&mut self, open: usize, of_type: bool) {
        self.bodies.push(Body {
            tokens: open + 1..self.file.closed[open],
            of_type,
        });
    }

    /// Reads what begins at `first`, and says where the next begins.
    fn next(&mut self, mut first: usize, end: usize, of_type: bool) -> usize {
        let file = self.file;
        // What is said of the assembly stands before whatever comes first.
        while file.is(first, b'[')
            && matches!(file.word(first + 1), "assembly" | "module")
            && file.is(first + 2, b':')
        {
            first = file.closed[first] + 1;
        }
        let at = file.after_words(file.after_attributes(first), MODIFIERS);
        let takes = |at| file.is(file.after_types(at, end), b'(');
        let kind = match (file.word(at), file.word(at + 1)) {
            ("delegate", _) if !file.is(at + 1, b'*') => "delegate",
            ("extension", _) if of_type && takes(at + 1) => "extension",
            (_, "") => "",
            ("namespace", _) => "namespace",
            ("class", _) => "class",
            ("struct", _) => "struct",
            ("interface", _) => "interface",
            ("enum", _) => "enum",
            ("record", _) => "record",
            ("union", _) if takes(at + 2) => "union",
            _ => "",
        };
        if of_type && kind.is_empty() {
            return self.member(first, at, end);
        }
        let open = file.find(at, end, |kind| matches!(kind, Kind::Mark(b'{' | b';')));
        let last = if open < end {
            file.closed[open].max(open)
        } else {
            end
        };
        if last == end {
            return end;
        }
        let name = match kind {
            // A statement of the program, or a `using`.
            "" => return last + 1,
            "namespace" => {
                if last > open {
                    self.within(open, false);
                }
                return last + 1;
            }
            "extension" => {
                let receiver = file.parameters(file.after_types(at + 1, end));
                format!("extension({receiver})")
            }
            "delegate" => {
                let returned = file.after_words(at + 1, MODIFIERS);
                match file.named(returned, last) {
                    Some((name, parameters)) => file.joined(name..parameters),
                    None => return last + 1,
                }
            }
            _ => {
                let name = at + 1 + usize::from(matches!(file.word(at + 1), "class" | "struct"));
                file.joined(name..file.after_types(name + 1, open))
            }
        };
        self.add(name, kind, first, last);
        if last > open && kind != "enum" {
            self.within(open, true);
        }
        last + 1
    }

    /// A type's member, whose own words begin at `at`.
    fn member(&mut self, first: usize, at: usize, end: usize) -> usize {
        let file = self.file;
        let (mut body, last) = file.body(at, end);
        if last == end {
            return end;
        }
        let operator = file.outer(at, body).find(|at| file.word(*at) == "operator");
        let named = match operator {
            Some(operator) => {
                let converts = matches!(file.word(operator - 1), "implicit" | "explicit");
                let brackets = file.outer(operator, body);
                let parameters = brackets.filter(|open| file.is(*open, b'(')).last();
                parameters.map(|open| (operator - usize::from(converts), open))
            }
            None => {
                // What a field begins with is no name of its own.
                body = file.find(at, body, |kind| kind == Kind::Mark(b'='));
                file.named(at, body)
            }
        };
        if let Some((name, parameters)) = named {
            let kind = if name == at && operator.is_none() {
                "constructor"
            } else {
                "method"
            };
            let name = name - usize::from(file.is(name - 1, b'~'));
            let types = file.parameters(parameters);
            self.add(
                format!("{}({types})", file.joined(name..parameters)),
                kind,
                first,
                last,
            );
            return last + 1;
        }
        let arrow = file.tokens[body].kind == Kind::Arrow;
        if !arrow && !file.is(body, b'{') {
            return last + 1;
        }
        let Some(name) = file.property(at..body) else {
            return last + 1;
        };
        if arrow {
            self.add(format!("{name}.get"), "get", first, last);
            return last + 1;
        }
        self.accessors(&name, body + 1, last);
        // What the property begins with comes after them.
        if file.is(last + 1, b'=') {
            return file.find(last + 1, end, |kind| kind == Kind::Mark(b';')) + 1;
        }
        last + 1
    }

    /// What a property or an event does. What the compiler writes of it is
    /// the type's, as a field is.
    fn accessors(&mut self, of: &str, mut first: usize, end: usize) {
        let file = self.file;
        while first < end {
            let at = file.after_words(file.after_attributes(first), MODIFIERS);
            let word = file.word(at);
            let kind = match word {
                "get" => Some("get"),
                "set" => Some("set"),
                "init" => Some("init"),
                "add" | "remove" => Some("method"),
                _ => None,
            };
            let (body, last) = file.body(at, end);
            if let Some(kind) = kind
                && body < last
                && last < end
            {
                self.add(format!("{of}.{word}"), kind, first, last);
            }
            first = last + 1;
        }
    }
}

/// The outline of a file. One whose brackets do not match is read as a whole.
pub(crate) fn outline(source: &str) -> Outline {
    let file = File::read(source);
    let mut declarations = Declarations {
        file: &file,
        found: Vec::new(),
        bodies: Vec::new(),
    };
    let mut body = Body {
        tokens: 0..file.tokens.len(),
        of_type: false,
    };
    loop {
        let mut at = body.tokens.start;
        while at < body.tokens.end {
            at = declarations.next(at, body.tokens.end, body.of_type);
        }
        let Some(next) = declarations.bodies.pop() else {
            break;
        };
        body = next;
    }
    let declarations = declarations.found;
    Outline {
        comments: file.comments,
        strings: file.strings,
        declarations,
        separator: ".",
    }
}

#[cfg(test)]
mod tests {
    use crate::source_units::{Code, code};

    fn read(source: &str) -> Code {
        code("a.cs", source).unwrap()
    }

    fn declared(source: &str) -> Vec<String> {
        let units = read(source).units.into_iter().skip(1);
        units
            .map(|unit| format!("{} {} {}", unit.kind, unit.path, unit.line))
            .collect()
    }

    /// What is another between two texts that declare the same.
    fn changed(before: &str, after: &str) -> Vec<String> {
        let (before, after) = (read(before), read(after));
        let (before, after) = (before.by_path(), after.by_path());
        assert!(before.keys().eq(after.keys()), "{before:?} {after:?}");
        let changed = before.iter();
        let changed = changed.filter(|(path, unit)| after[*path].digest != unit.digest);
        changed.map(|(path, _)| (*path).to_owned()).collect()
    }

    #[test]
    fn everything_a_file_declares_is_named() {
        let source = "\u{feff}using System;
[assembly: CLSCompliant(true)]
namespace Shop.Prices;
[Serializable]
public abstract partial class Price<[Tag(1 > 0)] in T, [A] U>(int start) : Base(x => { }), IPrice where T : new()
{
    const int A = 1, B = 2;
    static readonly Func<int, int> twice = x => x * 2;
    int[] sizes = { 1, 2 }, more = new[] { 3 };
    unsafe fixed byte bytes[10];
    unsafe delegate*<int, void> pointer;
    event EventHandler Changed;
    static Price() { }
    public Price(int[] a, params string[] b) : this(a.Length) => Go();
    ~Price() => Go();
    [Test(\"a\")] public (int A, int B) Both<V>([In] ref readonly Dictionary<string, (int, V)> of, int c = 1 + (2), dynamic? d = null) where V : new() { return (1, 2); }
    static extern int Out(out int a, in int b, __arglist);
    int IComparer<Price<T, U>>.Compare(Price<T, U> a, @object b) => 0;
    public static bool operator ==(Price<T, U> a, Price<T, U> b) => true;
    public static explicit operator checked (int, int)(Price<T, U> a) => (1, 2);
    public static implicit operator string(Price<T, U> a) { return \"\"; }
    public int Auto { get; private set; } = 5;
    public List<int> Listed { get; } = new() { 1, 2 };
    public int Short => 1;
    public required int Size
    {
        [Pure] get => field;
        protected internal set { field = value; }
    } = 3;
    int IPrice.Late { get { return 1; } init; }
    public int this[int a, string b] { get { return a; } }
    int IPrice.this[long a] => 1;
    event Action IPrice.Told { add { } remove => Go(); }
}
file enum Kind : byte { One = 1, Two = (int)3 }
internal readonly ref struct Slice { public interface IInner { void Go(); int Count { get; } } }
record Line(int A, string B = \"\");
public sealed record class Row<T>(T Of) { public T Twice() => Of; }
readonly record struct Cell;
public union Paid(Cash, Card<int>);
closed record Shape;
delegate ref (int, int) Reads<T>(string text) where T : class;
static class Extended { extension<T>(IEnumerable<T> source) where T : class { public bool IsEmpty => true; } extension(string) { public static void Say() { } } }
";
        let declared = declared(source);
        let declared = Vec::from_iter(declared.iter().map(String::as_str));
        assert_eq!(
            declared,
            [
                "class Price<in T, U> 4",
                "constructor Price<in T, U>.Price() 13",
                "constructor Price<in T, U>.Price(int[], string[]) 14",
                "method Price<in T, U>.~Price() 15",
                "method Price<in T, U>.Both<V>(ref readonly Dictionary<string, (int, V)>, int, dynamic?) 16",
                "method Price<in T, U>.Out(out int, in int, __arglist) 17",
                "method Price<in T, U>.IComparer<Price<T, U>>.Compare(Price<T, U>, @object) 18",
                "method Price<in T, U>.operator ==(Price<T, U>, Price<T, U>) 19",
                "method Price<in T, U>.explicit operator checked(int, int)(Price<T, U>) 20",
                "method Price<in T, U>.implicit operator string(Price<T, U>) 21",
                "get Price<in T, U>.Short.get 24",
                "get Price<in T, U>.Size.get 27",
                "set Price<in T, U>.Size.set 28",
                "get Price<in T, U>.IPrice.Late.get 30",
                "get Price<in T, U>.this[int, string].get 31",
                "get Price<in T, U>.IPrice.this[long].get 32",
                "method Price<in T, U>.IPrice.Told.add 33",
                "method Price<in T, U>.IPrice.Told.remove 33",
                "enum Kind 35",
                "struct Slice 36",
                "interface Slice.IInner 36",
                "method Slice.IInner.Go() 36",
                "record Line 37",
                "record Row<T> 38",
                "method Row<T>.Twice() 38",
                "record Cell 39",
                "union Paid 40",
                "record Shape 41",
                "delegate Reads<T> 42",
                "class Extended 43",
                "extension Extended.extension(IEnumerable<T>) 43",
                "get Extended.extension(IEnumerable<T>).IsEmpty.get 43",
                "extension Extended.extension(string) 43",
                "method Extended.extension(string).Say() 43",
            ]
        );
    }

    #[test]
    fn a_program_s_own_statements_are_the_file_s() {
        let source = "using System;
extern alias other;
var app = Make(args);
app.Map(\"/\", () => { class_(); return 1; });
if (app.Ok) { app.Run(); } else return;
static int Local(int a) { return a; }
namespace A { namespace B { class C { } } struct D; }
";
        assert_eq!(declared(source), ["class C 7", "struct D 7"]);
    }

    #[test]
    fn a_change_is_one_of_the_declaration_it_is_in() {
        let source = "namespace A;
class C
{
    int field = 1;
    public int Auto { get; set; } = 2;
    public int Size { get { return 3; } set { Go(4); } }
    public int Short => 5;
    int Run(int a)
    {
        int Local() => 6;
        return Local() + a;
    }
    enum E { One = 7 }
}
";
        let of = |number: &str| changed(source, &source.replace(number, "0"));
        assert_eq!(of("1"), ["C"]);
        assert_eq!(of("2"), ["C"]);
        assert_eq!(of("3"), ["C.Size.get"]);
        assert_eq!(of("4"), ["C.Size.set"]);
        assert_eq!(of("5"), ["C.Short.get"]);
        assert_eq!(of("6"), ["C.Run(int)"]);
        assert_eq!(of("7"), ["C.E"]);
        assert_eq!(
            changed(source, &source.replace("namespace A", "namespace B")),
            [""]
        );
    }

    #[test]
    fn comments_and_what_an_editor_reads_change_nothing() {
        let before = "// The shop.
#region Prices // all
class C // of
{
    /// <summary>One.</summary>
    #pragma warning disable CS0168 // \"
    int /* no } */ One(int a) { return a; } // plain
    #endregion
#if NET // new \"
    int Two() => 2;
#endif
}
";
        let after = "class C\n{\n\n    int One(int a) { return a; }\n\n#if NET\n    int Two() => 2;\n#endif\n}\n/* The end";
        assert_eq!(changed(before, after), Vec::<String>::new());
        assert_eq!(read(before).semantic, read(after).semantic);
        // One that says something to Supercov is no longer plain.
        let asked = before.replace("// plain", "// supercov: plain");
        assert_eq!(changed(before, &asked), ["C"]);
        // The compiler reads its other lines.
        let checked = after.replace("#if NET", "#nullable enable\n#if NET");
        assert_eq!(changed(after, &checked), ["C"]);
        let checked = after.replace("#if NET", "#pragma checksum \"a\"\n#if NET");
        assert_eq!(changed(after, &checked), ["C"]);
    }

    /// Nothing in a string declares or closes anything, and its spaces are
    /// its own.
    #[test]
    fn a_string_is_read_to_its_end() {
        for text in [
            r#""} \" // {""#,
            r#""\\""#,
            "@\"} \"\" \\\n#if {  \n\"",
            "@\"\"\"}  \n\"\"\"",
            r#"@"" + "}""#,
            r#"$"}} {{ {(a ? "}" : 'x')} {b["{"]:0.0} {new { A = '\'' }}""#,
            r#"$"{{{a}}}""#,
            "$@\"{{ {a} \"\" }}  \n\"",
            r#"@$"{'\u0022'}{""}{d:h'h'}""#,
            "\"\"\"\n } \"\" \\ {  \n\"\"\"",
            "$$\"\"\"{ {{a + \"}}\"}} {{{b}}}  \n\"\"\"",
            r#"$"{/* " } */ a}""#,
            r#"'{' + "" + '\\' + '"' + 'é'"#,
        ] {
            let source = |text: &str| {
                format!(
                    "class C {{\n    string A() {{ return {text}; }}\n    int B() {{ return 1; }}\n}}\n"
                )
            };
            let written = declared(&source(text));
            let names = written.iter().map(|unit| unit.rsplit_once(' ').unwrap().0);
            assert_eq!(
                Vec::from_iter(names),
                ["class C", "method C.A()", "method C.B()"],
                "{text}"
            );
            if text.contains("  \n") {
                let less = source(&text.replace("  \n", "\n"));
                assert_eq!(changed(&source(text), &less), ["C.A()"], "{text}");
            }
        }
    }

    /// Of a text that is not compiled nobody knows what it says, and where a
    /// method has a head in each branch the first is its own.
    #[test]
    fn both_branches_of_a_condition_are_read() {
        let source = "class C {
#if A
    void One() { }
#elif B
    void Two() { }
#else
    void Three() { }
#endif
#if A
    void Four(int a) {
#if B
        Go(
#endif
        Go(1
#if B
        )
#endif
        );
#else
    void Five(long a) {
#endif
    }
#if A
    int Six
#else
    int Seven
#endif
    { get { return 1; } }
#if false
    It isn't code, and it doesn't end: \"
    #error no
#endif
    void Eight() { }
}
#else
#endif
#if A
";
        assert_eq!(
            declared(source),
            [
                "class C 1",
                "method C.One() 3",
                "method C.Two() 5",
                "method C.Three() 7",
                "method C.Four(int) 10",
                "get C.Seven.get 28",
                "method C.Eight() 30",
            ]
        );
    }

    /// The file or the type holds it, and what comes after it is read.
    #[test]
    fn what_is_not_understood_is_of_what_it_stands_in() {
        for source in [
            "",
            "'\\ is no character, so far from it '",
            "class C { void A() { } ",
            "class C { void A() ) }",
            "class C { void A(] { } }",
            "class",
            "class C",
            "delegate",
            "delegate int;",
            "[assembly: A]",
            "'",
            "\"",
            "$",
            "@",
            "/",
            "/*",
            "$\"{",
            "$\"{\"",
            "\"\"\"",
            "@\"",
            "#",
            "'\\",
        ] {
            assert_eq!(declared(source), Vec::<String>::new(), "{source}");
        }
        let source = "class C<T {
    => 1;
    { }
    , { }
    > { }
    < Up() { }
    int > { }
    [A]
}
class D {
    int A { get; other { } set
    }
    int B { [A] }
    [B] this[int a] => 1;
    int Last
}
class E { void Go() }
class F {
    operator;
    int operator +;
    void One() { }
    List<(int, long)> Größe(, int) { }
    + [int a] { get { return 1; } }
    extension field;
    int Cut { get => 1 }
}
extension(1);
union total;
static class G { extension(List<int>) { public static void Say() { } } }
";
        assert_eq!(
            declared(source),
            [
                "class C<T 1",
                "method C<T.Up() 6",
                "class D 10",
                "get D.this[int].get 14",
                "class E 17",
                "class F 18",
                "method F.One() 21",
                "method F.Größe(, int) 22",
                "class G 29",
                "extension G.extension(List<int>) 29",
                "method G.extension(List<int>).Say() 29",
            ]
        );
        // What comes before a list of types may be nothing at all.
        for source in [
            "class C { int > { } }",
            "< ; class C { int > { } }",
            "class C { # }",
            "[assembly] class C { }",
        ] {
            assert_eq!(declared(source), ["class C 1"], "{source}");
        }
    }

    /// `tests affected` compares these across runs: every stored C# run
    /// reads as changed where one of them does.
    #[test]
    fn declaration_digests_are_pinned() {
        let code = read(
            "// lead\nclass A\n{\n    /// <returns>the size</returns>\n    int Run(int x) { return x + \"a  b\".Length; } // tail\n    int Size { get => 1; }\n}\n",
        );
        let units = code.units.iter().map(|unit| unit.digest.as_str());
        let digests = [code.semantic.as_str(), code.structure.as_str()];
        assert_eq!(
            digests.into_iter().chain(units).collect::<Vec<_>>(),
            [
                "57545d6d683dfd59e2a196b7e8e2ae4e",
                "3490c2d3b6f3a7729fffd9d1bcce081f",
                "67ebbd370daa02ba9aadd05d8e091e86",
                "d269019cc8631b206a7cbe3ec136cd73",
                "960c77aacf88ee233580d7c6f8966172",
                "67e298389635a7be6fc1fb43d8a742c7",
            ]
        );
    }
}
