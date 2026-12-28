//! C#, Dart, C and C++, and Swift: read by their brackets and words, as only
//! two of them have a grammar here and what their own tools recorded says
//! already where each statement begins.
use super::{Change, Language, Located, line_of, line_starts, project_files};
use crate::cpp_lex::{Lexed, TokenKind};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Words of statements that hold others, and end where those do.
const HOLDING: &[&str] = &[
    "await",
    "checked",
    "defer",
    "do",
    "fixed",
    "for",
    "foreach",
    "lock",
    "repeat",
    "switch",
    "unchecked",
    "unsafe",
    "while",
];

/// Words of statements that are asked about as they are: with none of it run.
const WHOLE: &[&str] = &[
    "assert",
    "break",
    "co_yield",
    "continue",
    "delete",
    "fallthrough",
    "goto",
    "rethrow",
    "throw",
    "yield",
];

/// Words that begin a declaration that nothing runs of.
const DECLARING: &[&str] = &[
    "actor",
    "class",
    "enum",
    "extension",
    "func",
    "import",
    "interface",
    "namespace",
    "protocol",
    "record",
    "struct",
    "template",
    "typealias",
    "typedef",
];

const TYPES: &[&str] = &[
    "actor",
    "class",
    "enum",
    "extension",
    "interface",
    "mixin",
    "protocol",
    "record",
    "struct",
];

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

/// Where the text of Dart ends that begins at `at`.
fn dart_text(bytes: &[u8], at: usize) -> Option<usize> {
    let raw = bytes[at] == b'r' && (at == 0 || !is_word(bytes[at - 1]));
    let mut at = at + usize::from(raw);
    let quote = *bytes.get(at).filter(|byte| matches!(byte, b'\'' | b'"'))?;
    let long = bytes[at..].starts_with(&[quote; 3]);
    let count = if long { 3 } else { 1 };
    let closes = vec![quote; count];
    at += closes.len();
    while at < bytes.len() {
        let rest = &bytes[at..];
        if rest.starts_with(&closes) {
            return Some(at + closes.len());
        }
        // It has no end, in a text that is not compiled.
        if !long && rest[0] == b'\n' {
            return Some(at);
        }
        at += match rest {
            [b'\\', _, ..] if !raw => 2,
            [b'$', b'{', ..] if !raw => dart_value(rest),
            _ => 1,
        };
    }
    Some(bytes.len())
}

/// How long the `${…}` is that `bytes` begins with.
fn dart_value(bytes: &[u8]) -> usize {
    let (mut at, mut depth) = (2, 1);
    while depth > 0 && at < bytes.len() {
        if let Some(end) = dart_text(bytes, at) {
            at = end;
            continue;
        }
        depth += i32::from(bytes[at] == b'{') - i32::from(bytes[at] == b'}');
        at += 1;
    }
    at
}

/// A word that is followed by what it is called or declared with.
struct Call<'a> {
    at: usize,
    word: &'a str,
    open: usize,
    close: usize,
}

/// What is asked of a statement.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) change: Change,
    /// All of it: only its first line is recorded.
    pub(super) text: String,
    pub(super) replacement: Option<String>,
}

pub(super) struct Code<'a> {
    language: Language,
    source: &'a str,
    /// The source with its comments blank and its texts all quotes, byte for
    /// byte.
    plain: Vec<u8>,
    texts: Vec<Range<usize>>,
    starts: Vec<usize>,
}

impl<'a> Code<'a> {
    pub(super) fn read(language: Language, source: &'a str) -> Self {
        let bytes = source.as_bytes();
        let mut code = Self {
            language,
            source,
            plain: bytes.to_vec(),
            texts: Vec::new(),
            starts: line_starts(source),
        };
        if language == Language::Cpp {
            let lexed = Lexed::of(bytes);
            let mut from = 0;
            for token in &lexed.tokens {
                code.blank(from..token.start);
                match token.kind {
                    TokenKind::Text | TokenKind::Character => code.quote(token.start..token.end),
                    TokenKind::Directive => code.blank(token.start..token.end),
                    _ => {}
                }
                from = token.end;
            }
            code.blank(from..bytes.len());
            return code;
        }
        let mut at = 0;
        while at < bytes.len() {
            let (comment, text) = match language {
                Language::CSharp => match crate::csharp_outline::text(bytes, at) {
                    Some((crate::csharp_outline::Text::Comment, end)) => (Some(end), None),
                    Some((_, end)) => (None, Some(end)),
                    None => (None, None),
                },
                Language::Dart => (
                    crate::swift_outline::comment(bytes, at),
                    dart_text(bytes, at),
                ),
                _ => (
                    crate::swift_outline::comment(bytes, at),
                    crate::swift_outline::string(bytes, at),
                ),
            };
            if let Some(end) = comment {
                code.blank(at..end);
                at = end;
            } else if let Some(end) = text {
                code.quote(at..end);
                at = end;
            } else {
                at += 1;
            }
        }
        code
    }

    fn blank(&mut self, range: Range<usize>) {
        let bytes = self.plain[range].iter_mut();
        bytes
            .filter(|byte| **byte != b'\n')
            .for_each(|byte| *byte = b' ');
    }

    fn quote(&mut self, range: Range<usize>) {
        self.plain[range.clone()].fill(b'"');
        self.texts.push(range);
    }

    fn line(&self, at: usize) -> usize {
        line_of(&self.starts, at) - 1
    }

    fn lines(&self, range: Range<usize>) -> std::ops::RangeInclusive<usize> {
        self.line(range.start)..=self.line(range.end)
    }

    /// The first byte from `at` on that is no space.
    fn past_space(&self, at: usize) -> usize {
        let rest = self.plain.get(at..).unwrap_or_default();
        at + rest
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count()
    }

    fn before_space(&self, at: usize) -> &[u8] {
        self.plain[..at].trim_ascii_end()
    }

    /// The word that begins at `at`: empty for a mark.
    fn word(&self, at: usize) -> &'a str {
        let rest = self.plain.get(at..).unwrap_or_default();
        let length = rest.iter().take_while(|byte| is_word(**byte)).count();
        self.source.get(at..at + length).unwrap_or_default()
    }

    /// The word that ends before `at`, and where it begins.
    fn word_before(&self, at: usize) -> (&'a str, usize) {
        let end = self.before_space(at).len();
        let word = self.plain[..end].iter().rev();
        let start = end - word.take_while(|byte| is_word(**byte)).count();
        (self.source.get(start..end).unwrap_or_default(), start)
    }

    /// Where the bracket that opens at `open` closes.
    fn closing(&self, open: usize) -> Option<usize> {
        let mut depth = 0;
        let end = self.plain[open..].iter().position(|byte| {
            depth += i32::from(matches!(byte, b'(' | b'[' | b'{'));
            depth -= i32::from(matches!(byte, b')' | b']' | b'}'));
            depth == 0
        });
        end.map(|end| open + end)
    }

    /// Where a line of Swift ends the statement it is in.
    fn ends_a_statement(&self, at: usize) -> bool {
        let last = self.before_space(at).last();
        if last.is_some_and(|byte| b",=+-*/%&|<:".contains(byte)) {
            return false;
        }
        let next = self.past_space(at);
        let goes_on = match self.plain.get(next) {
            Some(b'-') => self.plain.get(next + 1) == Some(&b' '),
            Some(byte) => b".?:&|+*/=<>%{".contains(byte),
            None => false,
        };
        !goes_on && !["as", "catch", "else", "is"].contains(&self.word(next))
    }

    /// Where the statement or the value ends that begins at `at`.
    fn end(&self, at: usize, value: bool) -> usize {
        let swift = self.language == Language::Swift;
        let word = self.word(at);
        // `using (var a = b) {` and `try {`, but neither `using var a = b;`
        // nor `try a()`.
        let next = self.plain.get(self.past_space(at + word.len()));
        let holding = HOLDING.contains(&word)
            || ["if", "guard"].contains(&word)
            || word == "using" && next == Some(&b'(')
            || word == "try" && next == Some(&b'{');
        let mut depth = 0;
        for (index, byte) in self.plain.iter().enumerate().skip(at) {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' if depth == 0 => return self.before_space(index).len().max(at),
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth > 0 || *byte == b')' || *byte == b']' || !holding {
                        continue;
                    }
                    let next = self.word(self.past_space(index + 1));
                    let goes_on = ["catch", "else", "finally", "on"].contains(&next)
                        || next == "while" && ["do", "repeat"].contains(&word);
                    if !goes_on {
                        return index + 1;
                    }
                }
                b';' if depth == 0 => return index + usize::from(!swift && !value),
                b',' if depth == 0 && value => return index,
                b'\n' if depth == 0 && swift && self.ends_a_statement(index) => {
                    return self.before_space(index).len().max(at);
                }
                _ => {}
            }
        }
        self.before_space(self.plain.len()).len().max(at)
    }

    /// Whether the condition at `at` is an `else if`'s.
    fn of_an_else_if(&self, at: usize) -> bool {
        let before = self.plain[..at]
            .iter()
            .rposition(|byte| !byte.is_ascii_whitespace() && *byte != b'(');
        let (word, start) = self.word_before(before.map_or(0, |before| before + 1));
        word == "if" && self.word_before(start).0 == "else"
    }

    /// What is asked of the statement recorded on `line` with `text`, and of
    /// a decision only if it is an `else if`'s, which may be recorded as
    /// nothing else. `None` for what is no code or can only be as it is.
    pub(super) fn asked(&self, line: usize, text: &str, decision: bool) -> Option<Asked> {
        let first = text.lines().next().unwrap_or("").trim();
        let start = *self.starts.get(line.checked_sub(1)?)?;
        let written = self.source[start..].lines().next().unwrap_or("");
        let at = start + written.find(first).filter(|_| !first.is_empty())?;
        if decision {
            return self.of_an_else_if(at).then(|| Asked {
                change: Change::Invert,
                text: text.to_owned(),
                replacement: None,
            });
        }
        let before = self.before_space(at);
        let arrow =
            matches!(self.language, Language::CSharp | Language::Dart) && before.ends_with(b"=>");
        let end = self.end(at, arrow);
        let text = self.source.get(at..end).unwrap_or_default().to_owned();
        let whole = |change| {
            Some(Asked {
                change,
                text: text.clone(),
                replacement: None,
            })
        };
        let code = String::from_utf8_lossy(&self.plain[at..end]);
        let code = code.trim_end().trim_end_matches(';').trim_end();
        let word = self.word(at);
        let rest = code.get(word.len()..).unwrap_or_default();
        // The value from `from` on in `code`, and what it can be else.
        let value = |from: usize, change| {
            let becomes = |other: &str| {
                let kept = text.get(..from).unwrap_or_default();
                let after = if text.ends_with(';') { ";" } else { "" };
                Some(Asked {
                    change,
                    text: text.clone(),
                    replacement: Some(format!("{}{other}{after}", kept.to_owned())),
                })
            };
            match code[from..].trim() {
                "true" | "false" => whole(Change::Flip),
                "null" | "nil" | "nullptr" | "NULL" | "default" | "{}" | "[]" | "[:]"
                | "nullopt" | "std::nullopt"
                    if change == Change::ExpressionUndefined =>
                {
                    None
                }
                "null" | "nil" | "nullptr" | "NULL" | "default" | "{}" | "[]" | "[:]"
                | "nullopt" | "std::nullopt" => whole(Change::Skip),
                // What it would become is what it is.
                "0" => becomes("1"),
                "0.0" => becomes("1.0"),
                "\"\"" => becomes("\"a\""),
                _ => whole(change),
            }
        };
        let spaced = |from: usize| from + code[from..].len() - code[from..].trim_start().len();
        if arrow {
            return value(0, Change::ExpressionUndefined);
        }
        match word {
            "if" if ["constexpr", "consteval"].contains(&self.word(self.past_space(at + 2))) => {
                return None;
            }
            "if" | "guard" => return whole(Change::Invert),
            "return" | "co_return" if rest.is_empty() => return whole(Change::Skip),
            "return" | "co_return" => {
                return value(spaced(word.len()), Change::ReturnUndefined);
            }
            _ if WHOLE.contains(&word) || HOLDING.contains(&word) && word != "await" => {
                return whole(Change::Skip);
            }
            "using" | "try" if rest.trim_start().starts_with(['(', '{']) => {
                return whole(Change::Skip);
            }
            "await" if ["for", "foreach"].contains(&self.word(self.past_space(at + 5))) => {
                return whole(Change::Skip);
            }
            _ => {}
        }
        if let Some(sign) = assignment(code) {
            let name = code[..sign].trim();
            // What is given to nothing is only run.
            return if ["_", "let _", "var _"].contains(&name) {
                whole(Change::Skip)
            } else {
                value(spaced(sign + 1), Change::ValueUndefined)
            };
        }
        let swift = self.language == Language::Swift;
        if code.is_empty() || DECLARING.contains(&word) || swift && ["let", "var"].contains(&word) {
            return None;
        }
        // The only thing in a body of Swift is what the body gives.
        let opens = before.ends_with(b"{") || self.word_before(at).0 == "in";
        if swift && opens && self.plain.get(self.past_space(end)) == Some(&b'}') {
            return value(0, Change::ExpressionUndefined);
        }
        match declared(code) {
            Declares::Nothing => whole(Change::Skip),
            Declares::NoValue => None,
            Declares::Value if self.language == Language::Cpp => whole(Change::ValueUndefined),
            Declares::Value => whole(Change::Skip),
        }
    }

    /// Every word that something in parentheses follows.
    fn calls(&self) -> Vec<Call<'a>> {
        let mut calls = Vec::new();
        let mut at = 0;
        while at < self.plain.len() {
            let word = self.word(at);
            if word.is_empty() {
                at += 1;
                continue;
            }
            let mut open = self.past_space(at + word.len());
            if self.plain.get(open) == Some(&b'<') {
                let mut depth = 0;
                let length = self.plain[open..].iter().position(|byte| {
                    depth += i32::from(*byte == b'<') - i32::from(*byte == b'>');
                    depth == 0 || matches!(byte, b';' | b'{' | b'(')
                });
                open = self.past_space(open + length.map_or(0, |length| length + 1));
            }
            if self.plain.get(open) == Some(&b'(')
                && let Some(close) = self.closing(open)
            {
                calls.push(Call {
                    at,
                    word,
                    open,
                    close,
                });
            }
            at += word.len();
        }
        calls
    }

    /// The body of what `call` declares, if it declares something: `{…}` or
    /// `=> …`.
    fn body(&self, call: &Call) -> Option<Range<usize>> {
        let before = self.before_space(call.at).last();
        let (word, _) = self.word_before(call.at);
        if !before.is_some_and(|byte| is_word(*byte) || b">]?*&".contains(byte))
            || ["await", "else", "new", "return", "throw", "case", "in"].contains(&word)
        {
            return None;
        }
        let after = &self.plain[call.close + 1..];
        let mut depth = 0;
        let length = after.iter().position(|byte| {
            let ends = depth == 0 && matches!(byte, b'{' | b'}' | b';' | b'=' | b')' | b',');
            depth += i32::from(matches!(byte, b'(' | b'['));
            depth -= i32::from(matches!(byte, b')' | b']'));
            ends
        })?;
        let at = call.close + 1 + length;
        match &self.plain[at..] {
            [b'{', ..] => Some(at..self.closing(at)?),
            [b'=', b'>', ..] => Some(at..self.end(self.past_space(at + 2), false)),
            _ => None,
        }
    }

    /// Where what stands around `at` opens, the outermost first.
    fn around(&self, at: usize) -> Vec<usize> {
        let mut open = Vec::new();
        for (index, byte) in self.plain[..at].iter().enumerate() {
            match byte {
                b'{' => open.push(index),
                b'}' => {
                    open.pop();
                }
                _ => {}
            }
        }
        open
    }

    /// The beginning of the declaration `at` is in the head of, with its
    /// attributes.
    fn head(&self, at: usize) -> usize {
        if self.language == Language::Swift {
            let line = self.line(at);
            let mut first = line;
            // An attribute may be of several lines.
            for above in (line.saturating_sub(10)..line).rev() {
                let start = self.past_space(self.starts[above]);
                let blank = self.line(start) != above;
                let last = self.before_space(self.starts[above + 1]).last();
                if blank || last.is_some_and(|byte| matches!(byte, b'{' | b'}')) {
                    break;
                }
                if self.plain[start] == b'@' {
                    first = above;
                }
            }
            return self.starts[first];
        }
        let mut depth = 0;
        let before = self.plain[..at].iter().rposition(|byte| {
            let ends = depth == 0 && matches!(byte, b'{' | b'}' | b';');
            depth += i32::from(matches!(byte, b')' | b']'));
            depth -= i32::from(matches!(byte, b'(' | b'['));
            ends
        });
        self.past_space(before.map_or(0, |before| before + 1))
    }

    /// The type whose body opens at `open`.
    fn type_at(&self, open: usize) -> Option<(&'a str, Range<usize>)> {
        let mut start = self.head(open);
        if self.language == Language::Swift {
            // Its head may be of several lines.
            let before = self.plain[..open]
                .iter()
                .rposition(|byte| matches!(byte, b'{' | b'}'));
            start = start.min(self.past_space(before.map_or(0, |before| before + 1)));
        }
        let mut at = start;
        let mut name = None;
        while at < open {
            let word = self.word(at);
            if TYPES.contains(&word) {
                let next = self.word(self.past_space(at + word.len()));
                // `record struct A` and `enum class A`.
                if !next.is_empty() && !TYPES.contains(&next) {
                    name = Some((next, at));
                    break;
                }
            }
            at += word.len().max(1);
        }
        let (name, at) = name?;
        // Swift's head goes back to what stands before the type.
        let start = if self.language == Language::Swift {
            self.head(at)
        } else {
            start
        };
        Some((name, start..open))
    }

    /// The method of C# or Swift that is the test `name`, or the one C# is
    /// told to call so.
    fn method(&self, name: &str) -> Option<Located> {
        let swift = self.language == Language::Swift;
        let (class, title) = if swift {
            swift_name(name)
        } else {
            csharp_name(name)
        };
        let calls = self.calls();
        let own = |at: usize| {
            let types = self.around(at).into_iter();
            types
                .filter_map(|open| self.type_at(open))
                .collect::<Vec<_>>()
        };
        let mut found = None;
        for call in calls.iter().filter(|call| call.word == title) {
            if swift && self.word_before(call.at).0 != "func" {
                continue;
            }
            let Some(body) = self.body(call) else {
                continue;
            };
            let types = own(call.at);
            let same = types.last().is_some_and(|(name, _)| *name == class);
            if same || found.is_none() {
                found = Some((call.at, body, types));
            }
            if same {
                break;
            }
        }
        let (at, body, types) = if let Some(found) = found {
            found
        } else {
            // `` func `adds up`() `` and `[Fact(DisplayName = "adds up")]`.
            let at = if swift {
                self.source.find(&format!("func `{title}`"))
            } else {
                let given = name.split('(').next().unwrap_or(name);
                let texts = self.texts.iter();
                texts
                    .map(|text| {
                        (
                            text,
                            self.source[text.clone()].trim_matches(['@', '$', '"']),
                        )
                    })
                    .find(|(_, text)| *text == name || *text == given)
                    .map(|(text, _)| text.end)
            }?;
            let open = at + self.plain[at..].iter().position(|byte| *byte == b'{')?;
            let at = if swift { at } else { open };
            (at, open..self.closing(open)?, own(at))
        };
        let mut context = Vec::new();
        for (_, head) in &types {
            context.extend(self.lines(head.clone()));
        }
        if let Some((class, head)) = types.last() {
            for call in &calls {
                let start = self.head(call.at);
                let attributes = String::from_utf8_lossy(&self.plain[start..call.at]);
                let sets_up = if swift {
                    ["setUp", "setUpWithError", "init"].contains(&call.word)
                } else {
                    call.word == *class
                        || call.word == "InitializeAsync"
                        || ["SetUp]", "TestInitialize]", "ClassInitialize"]
                            .iter()
                            .any(|word| attributes.contains(word))
                };
                if sets_up
                    && self.around(call.at).last() == Some(&head.end)
                    && let Some(body) = self.set_up(call)
                {
                    context.extend(self.lines(start..body.end));
                }
            }
        }
        Some(Located {
            context,
            start: self.line(self.head(at)),
            end: self.line(body.end),
        })
    }

    /// As `body`, where nothing has to stand before it: `init() {`.
    fn set_up(&self, call: &Call) -> Option<Range<usize>> {
        self.body(call).or_else(|| {
            let open = self.past_space(call.close + 1);
            let opens = self.plain.get(open) == Some(&b'{');
            Some(open..self.closing(open).filter(|_| opens)?)
        })
    }

    /// The words a call begins with: `None` if it does not with a text.
    fn title(&self, call: &Call) -> Option<String> {
        let mut at = self.past_space(call.open + 1);
        let mut title = None::<String>;
        while let Ok(text) = self.texts.binary_search_by_key(&at, |text| text.start) {
            let text = &self.texts[text];
            let written = &self.source[text.clone()];
            let raw = written.starts_with('r');
            let written = written.trim_start_matches('r');
            let quote = if written.starts_with("'''") || written.starts_with("\"\"\"") {
                3
            } else {
                1
            };
            let inner = written.get(quote..written.len().saturating_sub(quote));
            let mut inner = inner.unwrap_or_default().to_owned();
            if !raw {
                for mark in ["'", "\"", "\\"] {
                    inner = inner.replace(&format!("\\{mark}"), mark);
                }
            }
            title.get_or_insert_default().push_str(&inner);
            at = self.past_space(text.end);
        }
        title
    }

    /// What a file of Dart registers with a text.
    fn titled(&self) -> Titles {
        let mut titles = Titles::default();
        // Calls come in the order they begin in.
        let mut around = Vec::<(usize, usize)>::new();
        for call in self.calls() {
            around.retain(|(_, close)| call.at < *close);
            let groups = around.iter().map(|(group, _)| *group).collect::<Vec<_>>();
            let lines = self.line(call.at)..self.line(call.close);
            if call.word.starts_with("setUp") {
                titles.set_ups.push((lines, groups));
                continue;
            }
            let Some(title) = self.title(&call) else {
                continue;
            };
            let group = call.word == "group";
            if group {
                around.push((titles.all.len(), call.close));
            }
            titles.all.push(Titled {
                group,
                test: call.word.to_lowercase().contains("test"),
                title,
                groups,
                lines,
            });
        }
        titles
    }

    /// The macro, or for Unity the function, that is the test `name`.
    fn macro_of(&self, name: &str, runner: &str) -> Option<Located> {
        let calls = self.calls();
        let arguments = |call: &Call| {
            let within = String::from_utf8_lossy(&self.plain[call.open + 1..call.close]);
            let within = within.split(',').map(|word| word.trim().to_owned());
            within.collect::<Vec<_>>()
        };
        let is = |call: &Call| match runner {
            "googletest" | "cpputest" => {
                // `Values/Suite.name/0` and `Suite/0.name`.
                let (suite, own) = name.split_once('.').unwrap_or_default();
                let own = own.split('/').next().unwrap_or_default();
                let mut suite = suite.rsplit('/');
                let suite = suite.find(|part| !part.bytes().all(|byte| byte.is_ascii_digit()));
                call.word.contains("TEST")
                    && arguments(call)
                        .iter()
                        .map(String::as_str)
                        .eq([suite.unwrap_or_default(), own])
            }
            "catch2" | "doctest" => {
                let scenario = call.word.contains("SCENARIO");
                let case = call.word.contains("TEST_CASE") && !call.word.starts_with("BOOST");
                if !scenario && !case {
                    return false;
                }
                let texts = self.texts.iter();
                let mut texts = texts
                    .filter(|text| call.open < text.start && text.end <= call.close)
                    .peekable();
                let mut title = None::<String>;
                while let Some(text) = texts.next() {
                    let written = self.source[text.clone()].trim_start_matches('"');
                    let written = written.strip_suffix('"').unwrap_or(written);
                    let title = title.get_or_insert_default();
                    title.push_str(&written.replace("\\\"", "\""));
                    // One right behind another goes on with it.
                    let next = self.past_space(text.end);
                    if texts.peek().is_none_or(|text| text.start != next) {
                        break;
                    }
                }
                let name = name.trim_start();
                let name = name.strip_prefix("Scenario: ").unwrap_or(name);
                title.is_some_and(|title| {
                    name.strip_prefix(title.trim()).is_some_and(|rest| {
                        rest.is_empty() || rest.starts_with(" - ") || rest.starts_with('<')
                    })
                })
            }
            "boost-test" => {
                // `suite/name<int>/_0`.
                let own = name.rsplit('/').find(|part| !part.starts_with('_'));
                let own = own.unwrap_or_default().split('<').next();
                call.word.contains("TEST_CASE")
                    && arguments(call).first().map(String::as_str) == own
            }
            _ => runner == "unity" && call.word == name,
        };
        let opens = |call: &Call| {
            let after = self.plain[call.close..].iter();
            let mut after = after.enumerate().skip(1);
            let open = after.find(|(_, byte)| matches!(byte, b'{' | b';'))?;
            let open = (*open.1 == b'{').then_some(call.close + open.0)?;
            Some(call.at..self.closing(open)?)
        };
        // `#define SCENARIO(name) TEST(Suite, name)`: a macro of its own.
        let own = name.rsplit(['/', '.']).next().unwrap_or(name);
        let own = own.strip_prefix("test_").unwrap_or(own);
        let by_its_own = |call: &&Call| {
            !["automake", "ctest", "program"].contains(&runner)
                && call.word.contains("TEST")
                && arguments(call).iter().any(|word| word == own)
        };
        let named = calls.iter().filter(|call| is(call)).find_map(opens);
        let found = named.or_else(|| calls.iter().filter(by_its_own).find_map(opens))?;
        let mut context = Vec::new();
        let set_ups = calls
            .iter()
            .filter(|call| ["SetUp", "setUp", "setup", "SetUpTestSuite"].contains(&call.word));
        let set_ups = set_ups.filter_map(opens);
        set_ups.for_each(|range| context.extend(self.lines(range)));
        Some(Located {
            context,
            start: self.line(found.start),
            end: self.line(found.end),
        })
    }

    /// The types it declares.
    fn types(&self) -> Vec<&'a str> {
        let opens = self.plain.iter().enumerate();
        let opens = opens.filter(|(_, byte)| **byte == b'{');
        opens
            .filter_map(|(open, _)| Some(self.type_at(open)?.0))
            .collect()
    }

    fn words(&self) -> BTreeSet<&'a str> {
        let mut words = BTreeSet::new();
        let mut at = 0;
        while at < self.plain.len() {
            let word = self.word(at);
            at += word.len().max(1);
            words.insert(word);
        }
        words
    }
}

/// A `group` or a test of Dart.
struct Titled {
    group: bool,
    /// Whether what registers it is called a test: `testWidgets`, `blocTest`.
    test: bool,
    title: String,
    /// Those it is in, the outermost first.
    groups: Vec<usize>,
    lines: Range<usize>,
}

/// The groups and tests of a file of Dart, and what is run before the tests.
#[derive(Default)]
struct Titles {
    all: Vec<Titled>,
    set_ups: Vec<(Range<usize>, Vec<usize>)>,
}

impl Titles {
    /// The test `name`: the words of its groups and its own.
    fn whole(&self, name: &str) -> Option<Located> {
        let words = |test: &Titled| {
            let around = test.groups.iter().map(|group| &self.all[*group]);
            let titles = around.chain([test]).map(|titled| titled.title.as_str());
            titles.collect::<Vec<_>>().join(" ")
        };
        let tests = || self.all.iter().filter(|titled| !titled.group);
        let exact = tests().find(|test| {
            name.contains(&test.title) && {
                let words = words(test);
                name == words || name.starts_with(&format!("{words} (variant"))
            }
        });
        // A helper is given texts too: `expectRelative('c/d', …)`.
        let known = || tests().filter(|titled| titled.test);
        let found = exact.or_else(|| known().find(|test| fits(&words(test), name)));
        found.map(|test| self.located(test))
    }

    /// The test that `name` ends as, where a function or a loop makes groups
    /// around it that are named by values. Or the group that it is in, where
    /// it is itself named so, or is another file's: whether it is the test.
    fn part(&self, name: &str) -> Option<(bool, Located)> {
        let tails = std::iter::once(0).chain(name.match_indices(' ').map(|(at, _)| at + 1));
        let tails = tails.collect::<Vec<_>>();
        // How much of the name before `end` its groups say.
        let said = |titled: &Titled, end: usize| {
            let mut rest = &name[..end];
            let mut said = 0;
            for group in &titled.groups {
                let title = self.all[*group].title.as_str();
                if title.contains('$') {
                    continue;
                }
                let at = rest.find(title)?;
                rest = &rest[at + title.len()..];
                said += title.len();
            }
            Some(said)
        };
        let mut best = None::<((bool, usize), &Titled)>;
        for titled in &self.all {
            let title = titled.title.as_str();
            let known = if titled.group {
                if title.is_empty() || title.contains('$') {
                    continue;
                }
                name.find(title)
                    .and_then(|at| Some((said(titled, at)?, title.len())))
            } else if !titled.test {
                None
            } else {
                let mut tails = tails.iter().filter(|at| {
                    let tail = &name[**at..];
                    tail == title || fits(title, tail)
                });
                tails.find_map(|at| {
                    let own = title.split('$').next().unwrap_or("").len();
                    Some((said(titled, *at)?, own))
                })
            };
            let Some((around, own)) = known else {
                continue;
            };
            let score = (!titled.group, around + own);
            if own > 0 && best.as_ref().is_none_or(|(before, _)| *before < score) {
                best = Some((score, titled));
            }
        }
        best.map(|(_, titled)| (!titled.group, self.located(titled)))
    }

    fn located(&self, test: &Titled) -> Located {
        let groups = test.groups.iter();
        let mut context = groups
            .map(|group| self.all[*group].lines.start)
            .collect::<Vec<_>>();
        for (lines, groups) in &self.set_ups {
            if groups.iter().all(|group| test.groups.contains(group)) {
                context.extend(lines.start..=lines.end);
            }
        }
        Located {
            context,
            start: test.lines.start,
            end: test.lines.end,
        }
    }
}

/// Where the `=` of an assignment or of a declaration with a value is.
fn assignment(code: &str) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0;
    bytes.iter().enumerate().position(|(at, byte)| {
        depth += i32::from(matches!(byte, b'(' | b'[' | b'{'));
        depth -= i32::from(matches!(byte, b')' | b']' | b'}'));
        depth == 0
            && *byte == b'='
            && at > 0
            && !b"=!<>+-*/%&|^?~".contains(&bytes[at - 1])
            && !bytes
                .get(at + 1)
                .is_some_and(|next| matches!(next, b'=' | b'>'))
    })
}

enum Declares {
    Nothing,
    NoValue,
    /// `std::string name("a")`.
    Value,
}

/// Whether what has no `=` declares a variable: two words follow each other.
fn declared(code: &str) -> Declares {
    let head = code.split(['(', '{']).next().unwrap_or("").trim_end();
    let own = head.bytes().rev().take_while(|byte| is_word(*byte)).count();
    let of = &head[..head.len() - own];
    let first = of
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next();
    let kind = of.trim_end();
    let spaced = kind.len() < of.len() || kind.ends_with(['*', '&']);
    let is_type = kind.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        || kind.ends_with(['>', '*', '&', '?', ']'])
            && ![">>", "->", "&&", "**"]
                .iter()
                .any(|mark| kind.ends_with(mark));
    if own == 0
        || !spaced
        || !is_type
        || first.is_some_and(|word| ["await", "co_await", "delete", "new", "not"].contains(&word))
    {
        Declares::Nothing
    } else if head.len() == code.len() {
        Declares::NoValue
    } else {
        Declares::Value
    }
}

/// `ShopTests.BasketTests/parses(_:_:)` and `ShopTests.adds()` -> the type
/// and the function.
fn swift_name(name: &str) -> (&str, &str) {
    let (head, title) = match name.split_once('`') {
        Some((head, title)) => (head, title.split('`').next().unwrap_or(title)),
        None => {
            let name = name.split('(').next().unwrap_or(name);
            let at = name.rfind(['/', '.']).map_or(0, |at| at + 1);
            name.split_at(at)
        }
    };
    let class = head.strip_suffix('/').unwrap_or_default();
    (class.rsplit('.').next().unwrap_or(class), title)
}

/// `Tests.Outer+Plain(1).Big(2, "a.b")` -> the type and the method.
fn csharp_name(name: &str) -> (&str, &str) {
    let mut depth = 0;
    let mut parts = vec![(0, name.len())];
    let mut cut = false;
    for (at, byte) in name.bytes().enumerate() {
        let part = parts.last_mut().expect("there is a first");
        match byte {
            b'(' | b'<' | b'[' => {
                depth += 1;
                if !cut {
                    part.1 = at;
                    cut = true;
                }
            }
            b')' | b'>' | b']' => depth -= 1,
            b'.' | b'+' if depth <= 0 => {
                if !cut {
                    part.1 = at;
                }
                cut = false;
                parts.push((at + 1, name.len()));
            }
            _ => {}
        }
    }
    let mut parts = parts.iter().rev().map(|(from, to)| &name[*from..*to]);
    let title = parts.next().unwrap_or(name);
    (parts.next().unwrap_or(""), title)
}

/// Whether `name` is what `title` can be, whose `$values` are not known.
fn fits(title: &str, name: &str) -> bool {
    let mut known = vec![String::new()];
    let mut rest = title;
    while let Some(at) = rest.find('$') {
        known
            .last_mut()
            .expect("there is a first")
            .push_str(&rest[..at]);
        let value = &rest[at..];
        let length = if value.starts_with("${") {
            dart_value(value.as_bytes())
        } else {
            1 + value[1..]
                .bytes()
                .take_while(|byte| is_word(*byte) && *byte != b'$')
                .count()
        };
        rest = value.get(length..).unwrap_or_default();
        known.push(String::new());
    }
    known.last_mut().expect("there is a first").push_str(rest);
    // A title that is all value could be any test's.
    if known.len() == 1 || known.iter().all(|part| part.trim().is_empty()) {
        return false;
    }
    let (first, last) = (&known[0], &known[known.len() - 1]);
    let Some(mut rest) = name
        .strip_prefix(first.as_str())
        .and_then(|rest| rest.strip_suffix(last.as_str()))
    else {
        return false;
    };
    known[1..known.len() - 1]
        .iter()
        .all(|part| match rest.find(part.as_str()) {
            Some(at) => {
                rest = &rest[at + part.len()..];
                true
            }
            None => false,
        })
}

/// Where a test is in its file, of any of them but Dart.
fn locate(language: Language, source: &str, name: &str, runner: &str) -> Option<Located> {
    let code = Code::read(language, source);
    match language {
        Language::Cpp => code.macro_of(name, runner),
        _ => code.method(name),
    }
}

/// What a Swift `if` or `guard` tests, and whether something is named by it.
fn swift_condition(line: &str) -> (bool, &str, bool) {
    let line = line.trim();
    let guard = line.starts_with("guard ");
    let tested = ["if ", "guard "]
        .iter()
        .find_map(|word| line.strip_prefix(word))
        .unwrap_or(line);
    let tested = match tested.rfind(" else") {
        Some(at) if guard => &tested[..at],
        _ => tested.split_once(" {").map_or(tested, |(tested, _)| tested),
    };
    let tested = tested.trim().trim_end_matches(['{', ',']).trim_end();
    let names = tested.split(',').any(|part| {
        ["let ", "var ", "case "]
            .iter()
            .any(|word| part.trim_start().starts_with(word))
    });
    (guard, tested, names)
}

/// The questions of a Swift `if` or `guard`. What has names for what it finds
/// can be made to fail and not to succeed: they would have no value.
pub(super) fn swift_inversions(line: &str) -> Vec<String> {
    let (guard, tested, names) = swift_condition(line);
    let (skipped, entered) = if guard {
        ("its `else` runs, and leaves", "its `else` is skipped")
    } else {
        (
            "the branch it would enter is skipped",
            "the branch is entered",
        )
    };
    let holds = format!(
        "`{line}`: whenever the condition `{tested}` is true it is treated as false ({skipped})"
    );
    let fails = format!(
        "`{line}`: whenever the condition `{tested}` is false it is treated as true ({entered})"
    );
    if names {
        vec![holds]
    } else {
        vec![holds, fails]
    }
}

/// The name of what a line of a test file declares.
pub(super) fn definition(language: Language, line: &str) -> Option<String> {
    let written = line.trim_start();
    let indent = line.len() - written.len();
    let ident = |text: &str| {
        let name = text
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_');
        Some(name.collect::<String>()).filter(|name| !name.is_empty())
    };
    let words = written.split_whitespace().collect::<Vec<_>>();
    let head = words.iter().take(5).position(|word| TYPES.contains(word));
    if let Some(at) = head
        && let Some(name) = words[at + 1..].iter().find(|word| !TYPES.contains(word))
        && words[..at]
            .iter()
            .all(|word| ident(word).as_deref() == Some(*word))
    {
        return ident(name);
    }
    if language == Language::Swift {
        if let Some((head, rest)) = written.split_once("func ") {
            return (!head.contains(['(', '{', '=']))
                .then(|| ident(rest.trim_start_matches('`')))?;
        }
        // Those of a test are deeper, and its own.
        let member = indent <= 4;
        let at = words
            .iter()
            .take(4)
            .position(|word| ["let", "var"].contains(word))
            .filter(|_| member)?;
        return ident(words.get(at + 1)?);
    }
    if language == Language::Cpp
        && let Some(rest) = written.strip_prefix("#define ")
    {
        return ident(rest);
    }
    let leaves = [
        "return", "new", "if", "for", "foreach", "while", "switch", "catch", "else", "try",
        "throw", "assert", "await", "using", "case", "yield", "delete", "expect",
    ];
    let first = ident(written)?;
    if leaves.contains(&first.as_str()) {
        return None;
    }
    let mut sign = written.find(['(', '=', '{', ';']).unwrap_or(written.len());
    // `=> x` is of what stands before it.
    sign = sign.min(written.len());
    let (before, after) = written.split_at(sign);
    // `Type name<T>(`.
    let before = before.trim_end();
    let before = if before.ends_with('>') {
        before.rfind('<').map_or(before, |at| &before[..at])
    } else {
        before
    };
    let own = before
        .bytes()
        .rev()
        .take_while(|byte| is_word(*byte))
        .count();
    let name = &before[before.len() - own..];
    if own == 0 || before.len() == own || before[..before.len() - own].ends_with(['.', ':', '<']) {
        return None;
    }
    let calls = after.starts_with('(') && written.ends_with(';') && !written.contains("=>");
    let shared = match language {
        Language::CSharp => {
            ["public", "private", "internal", "protected", "static"].contains(&first.as_str())
        }
        // `main` holds what its groups share.
        Language::Dart => indent <= 2,
        _ => indent == 0,
    };
    // A value a test holds is its own.
    let value = !after.starts_with('(') && !shared;
    (!calls && !value).then(|| name.to_owned())
}

/// The files a test's own can get its helpers from.
#[derive(Default)]
pub(super) struct Files {
    all: BTreeSet<String>,
    /// The files of tests that declare a type, by its name.
    types: BTreeMap<String, Vec<String>>,
    /// What each file was found to use: every question about its tests asks.
    used: Mutex<BTreeMap<String, Arc<Vec<String>>>>,
    /// What each file of Dart registers.
    titles: Mutex<BTreeMap<String, Arc<Titles>>>,
}

/// `map`'s value for `file`, made the first time.
fn kept<T>(map: &Mutex<BTreeMap<String, Arc<T>>>, file: &str, make: impl FnOnce() -> T) -> Arc<T> {
    let known = |map: &Mutex<BTreeMap<String, Arc<T>>>| {
        let map = map.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(file).cloned()
    };
    known(map).unwrap_or_else(|| {
        let made = Arc::new(make());
        let mut map = map.lock().unwrap_or_else(PoisonError::into_inner);
        map.insert(file.to_owned(), made.clone());
        made
    })
}

/// The directory of what is built together with a test's file.
fn built_with(language: Language, file: &str, projects: &BTreeSet<&str>) -> String {
    let mut above = Path::new(file).ancestors().skip(1);
    let found = above.find(|directory| match language {
        Language::CSharp => directory
            .to_str()
            .is_some_and(|path| projects.contains(path)),
        _ => directory
            .parent()
            .is_some_and(|parent| parent.ends_with("Tests")),
    });
    let found = found.or(Path::new(file).parent()).unwrap_or(Path::new(""));
    found.to_string_lossy().replace('\\', "/")
}

fn within(file: &str, directory: &str) -> bool {
    directory.is_empty()
        || file
            .strip_prefix(directory)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl Files {
    pub(super) fn of<'t>(
        language: Language,
        root: &Path,
        tests: impl Iterator<Item = &'t str>,
    ) -> Self {
        let extensions: &[&str] = match language {
            Language::CSharp => &["cs", "csproj"],
            Language::Swift => &["swift"],
            Language::Dart => &["dart"],
            _ => &["h", "hh", "hpp", "hxx", "inc", "inl", "ipp"],
        };
        let mut all = project_files(root, extensions);
        let mut files = Self::default();
        if matches!(language, Language::CSharp | Language::Swift) {
            let projects = all.iter().filter(|file| file.ends_with(".csproj"));
            let projects = projects.map(|file| file.rsplit_once('/').map_or("", |(path, _)| path));
            let projects = projects.collect::<BTreeSet<_>>();
            let tests = tests.collect::<BTreeSet<_>>().into_iter();
            let places = tests.map(|file| built_with(language, file, &projects));
            let places = places.collect::<BTreeSet<_>>();
            all.retain(|file| {
                !file.ends_with(".csproj") && places.iter().any(|place| within(file, place))
            });
            for file in &all {
                let source = std::fs::read_to_string(root.join(file)).unwrap_or_default();
                let types = Code::read(language, &source).types();
                for name in types.into_iter().collect::<BTreeSet<_>>() {
                    let named = files.types.entry(name.to_owned()).or_default();
                    named.push(file.clone());
                }
            }
        }
        files.all.extend(all);
        files
    }

    /// The file that has the test `name` of `file`, and where in it. A file
    /// of Dart, C or C++ may only run the tests of those it takes in.
    pub(super) fn place(
        &self,
        language: Language,
        (file, name, runner): (&str, &str, &str),
        read: impl Fn(&str) -> Option<Arc<str>>,
    ) -> (String, Option<Located>) {
        let source = read(file).unwrap_or_default();
        if matches!(language, Language::CSharp | Language::Swift) {
            return (file.to_owned(), locate(language, &source, name, runner));
        }
        let helpers = self.helpers(language, file, &source);
        let files = || std::iter::once(file).chain(helpers.iter().map(String::as_str));
        let placed = |found: Option<(&str, Located)>| match found {
            Some((file, located)) => (file.to_owned(), Some(located)),
            None => (file.to_owned(), None),
        };
        if language == Language::Cpp {
            return placed(files().find_map(|file| {
                let source = read(file).unwrap_or_default();
                Some((file, locate(language, &source, name, runner)?))
            }));
        }
        let titles = |file: &str| {
            kept(&self.titles, file, || {
                Code::read(language, &read(file).unwrap_or_default()).titled()
            })
        };
        let whole = files().find_map(|file| Some((file, titles(file).whole(name)?)));
        let part = |of_a_test: bool| {
            files().find_map(|file| {
                let (test, located) = titles(file).part(name)?;
                (test || !of_a_test).then_some((file, located))
            })
        };
        placed(whole.or_else(|| part(true)).or_else(|| part(false)))
    }

    /// The files of the project that a test's file gets something from.
    pub(super) fn helpers(&self, language: Language, from: &str, source: &str) -> Arc<Vec<String>> {
        kept(&self.used, from, || self.used_by(language, from, source))
    }

    fn used_by(&self, language: Language, from: &str, source: &str) -> Vec<String> {
        let mut found = Vec::<String>::new();
        let mut add = |file: &str| {
            if file != from && !found.iter().any(|one| one == file) {
                found.push(file.to_owned());
            }
        };
        if matches!(language, Language::CSharp | Language::Swift) {
            for word in Code::read(language, source).words() {
                let declaring = self.types.get(word);
                declaring.into_iter().flatten().for_each(|file| add(file));
            }
            return found;
        }
        let written = if language == Language::Dart {
            crate::dart_outline::loads(source).map_or_else(Vec::new, |loads| loads.uris)
        } else {
            let lines = source.lines().filter_map(|line| {
                let rest = line.trim_start().strip_prefix('#')?.trim_start();
                let rest = rest.strip_prefix("include")?.trim_start();
                Some(rest.strip_prefix('"')?.split_once('"')?.0.to_owned())
            });
            lines.collect()
        };
        let beside = Path::new(from).parent().unwrap_or(Path::new(""));
        for path in written {
            let near = beside.join(&path);
            let near = crate::workspace::lexical_normalize(&near).unwrap_or(PathBuf::from(&path));
            let near = near.to_string_lossy().replace('\\', "/");
            if self.all.contains(&near) {
                add(&near);
            } else if language == Language::Cpp {
                // One the build finds in a directory of its own.
                let ends = |file: &&String| super::ends_with_path(file, &path);
                self.all
                    .iter()
                    .find(ends)
                    .into_iter()
                    .for_each(|file| add(file));
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is asked of each statement of `source`, whose first words are
    /// given with it: `change`, with what it would become.
    fn asks(language: Language, source: &str, expected: &[(&str, &str)]) {
        let code = Code::read(language, source);
        for (text, expected) in expected {
            let at = source.find(text).unwrap_or_else(|| panic!("{text}"));
            let line = line_of(&code.starts, at);
            let first = source[at..].lines().next().unwrap();
            let asked = code.asked(line, first, false);
            let told = asked.map_or("none".to_owned(), |asked| {
                let becomes = asked.replacement.map(|text| format!(" -> {text}"));
                format!("{:?}{}", asked.change, becomes.unwrap_or_default())
            });
            assert_eq!(told, *expected, "{text}");
        }
    }

    #[test]
    fn a_statement_of_c_sharp_has_its_change() {
        let source = r#"class A {
    int Twice(int a) => a * 2;
    bool Never() => false;
    string? Gone() => null;
    void Run(int a) {
        #region it's
        var sum = Add(a);
        int count = 0;
        string name = "";
        bool open = true;
        double low = 0.0;
        A? none = null;
        _ = Go();
        sum += 1;
        Foo plain;
        if (sum > 1) { return; }
        else if (a <= 2) x = 1;
        using var file = Open();
        using (var other = Open()) { Read(other); }
        try { Go(); } catch (E e) when (e.A) { } finally { Stop(); }
        do { a--; } while (a > 0);
        await foreach (var x in y) { Go(x = 2); }
        throw new E($"a {b("}")} c;");
        yield return a;
        this.name ??= Make();
        call("=", b => b);
        return a == 1 ? "a;" : 'b' + @"c""d;";
        return 0;
    }
}"#;
        asks(
            Language::CSharp,
            source,
            &[
                ("a * 2;", "ExpressionUndefined"),
                ("false;", "Flip"),
                ("null;", "none"),
                ("var sum", "ValueUndefined"),
                ("int count", "ValueUndefined -> int count = 1;"),
                ("string name", "ValueUndefined -> string name = \"a\";"),
                ("bool open", "Flip"),
                ("double low", "ValueUndefined -> double low = 1.0;"),
                ("A? none", "Skip"),
                ("_ = Go", "Skip"),
                ("sum += 1", "Skip"),
                ("Foo plain", "none"),
                ("if (sum", "Invert"),
                ("return; }", "Skip"),
                ("using var", "ValueUndefined"),
                ("using (var", "Skip"),
                ("try {", "Skip"),
                ("do {", "Skip"),
                ("await foreach", "Skip"),
                ("throw new", "Skip"),
                ("yield return", "Skip"),
                ("this.name", "Skip"),
                ("call(", "Skip"),
                ("return a ==", "ReturnUndefined"),
                ("return 0", "ReturnUndefined -> return 1;"),
            ],
        );
        let code = Code::read(Language::CSharp, source);
        let text = |line, first| code.asked(line, first, false).unwrap().text;
        assert_eq!(
            text(20, "try {"),
            "try { Go(); } catch (E e) when (e.A) { } finally { Stop(); }"
        );
        assert_eq!(text(21, "do {"), "do { a--; } while (a > 0);");
        assert_eq!(
            text(27, "return a"),
            "return a == 1 ? \"a;\" : 'b' + @\"c\"\"d;\";"
        );
        // An `else if`, recorded by what it tests; not what another decides.
        assert!(code.asked(17, "a <= 2", true).is_some());
        assert_eq!(code.asked(16, "sum > 1", true), None);
        assert_eq!(code.asked(21, "a > 0", true), None);
        for (line, first) in [(0, "a"), (99, "a"), (2, "not there"), (2, "")] {
            assert_eq!(code.asked(line, first, false), None, "{line} {first}");
        }
    }

    #[test]
    fn a_statement_of_dart_has_its_change() {
        let source = r#"int twice(int a) => a * 2;
String none() => '';
void run(int a) {
  final sum = add('${b('}')} \' ;', r'\');
  late int later;
  items.map((x) => x + 1, 3).toList();
  final Map<String, int> all = {};
  if (a > 1) return;
  await for (final x in y) {
    go(x);
  }
  try {
    go();
  } on E catch (e) {
    stop();
  }
  assert(a > 0);
  return """a;
b""";
  return '';
}
"#;
        asks(
            Language::Dart,
            source,
            &[
                ("a * 2", "ExpressionUndefined"),
                ("'';\nvoid", "ExpressionUndefined -> \"a\""),
                ("final sum", "ValueUndefined"),
                ("late int", "none"),
                ("items.map", "Skip"),
                ("x + 1, 3", "ExpressionUndefined"),
                ("final Map", "Skip"),
                ("if (a", "Invert"),
                ("await for", "Skip"),
                ("try {", "Skip"),
                ("assert(", "Skip"),
                ("return \"\"\"", "ReturnUndefined"),
                ("return '';", "ReturnUndefined -> return \"a\";"),
            ],
        );
        let code = Code::read(Language::Dart, source);
        let text = |line, first| code.asked(line, first, false).unwrap().text;
        assert_eq!(text(6, "x + 1, 3)"), "x + 1");
        assert_eq!(text(12, "try {").lines().count(), 5);
        assert_eq!(text(18, "return \"\"\"a;"), "return \"\"\"a;\nb\"\"\";");
        // Texts that do not end.
        for source in [
            "'a\nb", "'''a", "'${a", "'${", "r'${", "r", "'\\", "'", "ér'a'",
        ] {
            assert_eq!(Code::read(Language::Dart, source).plain.len(), source.len());
        }
        for language in [Language::Cpp, Language::CSharp] {
            assert!(Code::read(language, "").plain.is_empty());
        }
        assert_eq!(assignment("= a"), None);
        assert_eq!(assignment("a == b"), None);
        assert_eq!(assignment("a => b"), None);
    }

    #[test]
    fn a_statement_of_c_and_cpp_has_its_change() {
        let source = r#"#include "a.h"
int run(int a) {
    std::string name("a");
    Foo made{1, 2};
    int *p = nullptr;
    int count = 0;
    Foo plain;
    std::cout << f(a);
    a && go(b);
    delete p;
    delete[] p;
    go(a, '}', R"(})"); /* ; */
    p->next = q;
    if constexpr (a) { go(); }
    if (a) { go(); } else if (b) { }
    switch (a) { case 1: break; }
    while (a) a = 2;
    a++;
    struct Own { int a; };
    Foo_ kept;
    ;
    return a <= 1;
}
"#;
        asks(
            Language::Cpp,
            source,
            &[
                ("std::string name", "ValueUndefined"),
                ("Foo made", "ValueUndefined"),
                ("int *p", "Skip"),
                ("int count", "ValueUndefined -> int count = 1;"),
                ("Foo plain", "none"),
                ("std::cout", "Skip"),
                ("a && go", "Skip"),
                ("delete p", "Skip"),
                ("delete[] p", "Skip"),
                ("go(a, '", "Skip"),
                ("p->next", "ValueUndefined"),
                ("if constexpr", "none"),
                ("if (a)", "Invert"),
                ("switch", "Skip"),
                ("while", "Skip"),
                ("a++", "Skip"),
                ("struct Own", "none"),
                ("Foo_ kept", "none"),
                (";\n    return", "none"),
                ("return a", "ReturnUndefined"),
            ],
        );
        let code = Code::read(Language::Cpp, source);
        assert_eq!(
            code.asked(12, "go(a,", false).unwrap().text,
            "go(a, '}', R\"(})\");"
        );
    }

    #[test]
    fn a_statement_of_swift_has_its_change() {
        let source = r##"struct A {
    var count: Int { items.count }
    var open: Bool { true }
    var none: A? { nil }
    func run(a: Int?) throws -> Int {
        let sum = add("\(b("}"))", #"a"b"#)
            .map { $0 + 1 }
            + 2
        var later: Int
        let empty = [Int]()
        _ = go()
        try go(a) { x in x * 2 }
        guard let a, a > 1 else { return 0 }
        if a > 1 {
            total = 3
        } else if a > 2, b {
            log("a")
            log("b")
        }
        for x in y where x > 1 {
            go(x)
        }
        repeat { go() } while a > 1
        defer { stop() }
        do {
            try go()
        } catch {
            stop()
        }
        throw E.a
        return a -
            1
        let less = a
            - 1
        let whole = a
            as Int
        go(); stop()
    }
}
"##;
        asks(
            Language::Swift,
            source,
            &[
                ("items.count", "ExpressionUndefined"),
                ("true }", "Flip"),
                ("nil }", "none"),
                ("let sum", "ValueUndefined"),
                ("$0 + 1", "ExpressionUndefined"),
                ("var later", "none"),
                ("let empty", "ValueUndefined"),
                ("_ = go", "Skip"),
                ("try go(a)", "Skip"),
                ("x * 2", "ExpressionUndefined"),
                ("guard", "Invert"),
                ("return 0", "ReturnUndefined -> return 1"),
                ("if a > 1 {", "Invert"),
                ("total = 3", "ValueUndefined"),
                ("log(\"a\")", "Skip"),
                ("for x in", "Skip"),
                ("repeat", "Skip"),
                ("defer", "Skip"),
                ("do {", "Skip"),
                ("throw", "Skip"),
                ("return a -", "ReturnUndefined"),
            ],
        );
        let code = Code::read(Language::Swift, source);
        let text = |line, first| code.asked(line, first, false).unwrap().text;
        assert_eq!(text(6, "let sum").lines().count(), 3);
        assert_eq!(text(15, "total = 3"), "total = 3");
        assert_eq!(text(20, "for x in").lines().count(), 3);
        assert_eq!(text(23, "repeat"), "repeat { go() } while a > 1");
        assert_eq!(text(25, "do {").lines().count(), 5);
        assert_eq!(text(31, "return a -").lines().count(), 2);
        assert_eq!(text(33, "let less").lines().count(), 2);
        assert_eq!(text(35, "let whole").lines().count(), 2);
        assert_eq!(text(37, "go(); stop()"), "go()");
        assert!(code.asked(16, "a > 2, b", true).is_some());
        assert_eq!(code.asked(13, "let a, a > 1", true), None);
        // A file's last line may not end.
        for last in ["go(a)", "go(a)\n"] {
            let last = Code::read(Language::Swift, last);
            assert_eq!(last.asked(1, "go(a)", false).unwrap().text, "go(a)");
        }
    }

    #[test]
    fn what_a_swift_condition_names_cannot_be_made_to_hold() {
        let told = |line| swift_inversions(line).join("\n");
        assert_eq!(
            told("if a > 1 {"),
            "`if a > 1 {`: whenever the condition `a > 1` is true it is treated as false (the branch it would enter is skipped)\n`if a > 1 {`: whenever the condition `a > 1` is false it is treated as true (the branch is entered)"
        );
        assert_eq!(
            told("guard let a, a > 1 else { return }"),
            "`guard let a, a > 1 else { return }`: whenever the condition `let a, a > 1` is true it is treated as false (its `else` runs, and leaves)"
        );
        assert!(told("guard a else {").contains("its `else` is skipped"));
        assert_eq!(swift_inversions("if a, case .b = c {").len(), 1);
        assert!(told("guard a,").contains("condition `a` is"));
        assert!(told("if a { b() } else { c() }").contains("condition `a` is"));
        // An `else if` is recorded by what it tests.
        assert!(told("a > 2").contains("condition `a > 2` is"));
    }

    /// The lines a test is shown with, each between `|`.
    fn shown(language: Language, source: &str, name: &str, runner: &str) -> Option<String> {
        let lines = source.split('\n').collect::<Vec<_>>();
        let read = |_: &str| Some(source.into());
        let (_, located) = Files::default().place(language, ("a", name, runner), read);
        let located = located?;
        let of = |at: Vec<usize>| {
            let lines = at.into_iter().map(|at| lines[at].trim());
            lines.collect::<Vec<_>>().join("|")
        };
        let test = (located.start..=located.end).collect();
        Some(format!("{} << {}", of(test), of(located.context)))
    }

    #[test]
    fn a_test_of_c_sharp_is_its_method_with_what_runs_before_it() {
        let source = r#"namespace Tests {
    public class Other { [Fact] public void Big() { Go(); } }
    public class Plain<T> : Base {
        public Plain() : base(1) { made = new Plain(); }
        [SetUp]
        public void Before() { }
        [Theory]
        [InlineData(new[] { 1 })]
        public async Task Big(int a)
        {
            Big(a);
        }
        [Test] public void Short() => Go();
        [Fact(DisplayName = "adds up")]
        public void Named() { }
        void Generic<U>(U a) where U : new() { }
    }
}"#;
        let shown = |name| shown(Language::CSharp, source, name, "xunit");
        let before = " << public class Plain<T> : Base {|public Plain() : base(1) { made = new Plain(); }|[SetUp]|public void Before() { }";
        let big = "[Theory]|[InlineData(new[] { 1 })]|public async Task Big(int a)|{|Big(a);|}";
        for name in [
            "Tests.Plain.Big",
            "Tests.Outer+Plain.Big(a: \"b.c(\", 1)",
            "Tests.Plain<Int32>(1.5).Big(2)",
        ] {
            assert_eq!(shown(name), Some(format!("{big}{before}")), "{name}");
        }
        assert!(
            shown("Tests.Other.Big")
                .unwrap()
                .starts_with("public class Other")
        );
        assert!(
            shown("Tests.Plain.Short")
                .unwrap()
                .starts_with("[Test] public void Short() => Go(); <<")
        );
        for name in ["adds up", "adds up(a: 1)"] {
            let named = shown(name).unwrap();
            assert!(named.starts_with("[Fact(DisplayName"), "{named}");
        }
        assert!(shown("Tests.Plain.Generic").is_some());
        assert_eq!(shown("Tests.Plain.Gone"), None);
        assert_eq!(csharp_name("Big"), ("", "Big"));
        assert_eq!(csharp_name(""), ("", ""));
    }

    /// The first and the last line of the test, and how many are before it.
    #[test]
    fn a_method_is_found_in_what_is_not_whole_or_has_others_like_it() {
        use Language::{CSharp, Swift};
        for (language, source, name, expected) in [
            (CSharp, "", "A.B", None),
            // Nothing after its head, and what does not end.
            (CSharp, "class A { void B()", "A.B", None),
            (CSharp, "class A { void B(", "A.B", None),
            (CSharp, "class A { void B() {", "A.B", None),
            (CSharp, "class A { void B() =>", "A.B", Some((0, 0))),
            (CSharp, "[Fact(DisplayName = \"b\")]", "b", None),
            (CSharp, "[Fact(DisplayName = \"b\")] {", "b", None),
            // One that is only declared, one that is called, one like it.
            (
                CSharp,
                "interface I { void B(); }\nclass C { int D() { return B(1 < 2); } }\nclass A {\n  Task<int> B() { }\n}",
                "A.B",
                Some((3, 3)),
            ),
            (
                CSharp,
                "class A { void B() { } }\nclass C { void B() { } }",
                "Gone.B",
                Some((0, 0)),
            ),
            // In a type of two words, in one with no name, in none.
            (
                CSharp,
                "record struct A { void B() { } }",
                "A.B",
                Some((0, 0)),
            ),
            (CSharp, "class { void B() { } }", "A.B", Some((0, 0))),
            (CSharp, "{ void B() { } }", "A.B", Some((0, 0))),
            (Swift, "", "T.b()", None),
            (
                Swift,
                "func a() { b() }\nfunc b() { }",
                "T.b()",
                Some((1, 1)),
            ),
            (Swift, "func `a b`() { }", "T.`a b`()", Some((0, 0))),
            (Swift, "class A { func `b` { } }", "T.A/`b`", Some((0, 0))),
        ] {
            let located = locate(language, source, name, "");
            let lines = located.map(|located| (located.start, located.end));
            assert_eq!(lines, expected, "{source}");
        }
        let source = "class A {\n  Task InitializeAsync() { }\n  void B() { if (a < b) { } }\n}";
        let located = locate(CSharp, source, "A.B", "").unwrap();
        assert_eq!(located.context, [0, 1]);
    }

    #[test]
    fn a_test_of_swift_is_its_function_with_what_runs_before_it() {
        let source = r#"import Testing
final class PricesTests: XCTestCase {
    override func setUp() { fill() }
    func testTill() {
        testTill()
    }
}
@Suite struct Basket {
    init() { fill() }
    @Test("parses", arguments: [
        1, 2,
    ])
    func parses(_ a: Int) { }
    @Test func `adds up`() { }
}

@Test
func parses() { }
"#;
        let shown = |name| shown(Language::Swift, source, name, "xctest");
        assert_eq!(
            shown("ShopTests.PricesTests/testTill").unwrap(),
            "func testTill() {|testTill()|} << final class PricesTests: XCTestCase {|override func setUp() { fill() }"
        );
        assert_eq!(
            shown("ShopTests.Basket/parses(_:)").unwrap(),
            "@Test(\"parses\", arguments: [|1, 2,|])|func parses(_ a: Int) { } << @Suite struct Basket {|init() { fill() }"
        );
        assert_eq!(
            shown("ShopTests.Basket/`adds up`()").unwrap(),
            "@Test func `adds up`() { } << @Suite struct Basket {|init() { fill() }"
        );
        assert_eq!(shown("ShopTests.gone()"), None);
        assert_eq!(swift_name("parses()"), ("", "parses"));
        let alone = "@Test\nfunc parses() { }\n";
        let located = locate(Language::Swift, alone, "ShopTests.parses()", "").unwrap();
        assert_eq!((located.start, located.end), (0, 1));
    }

    fn locate_dart(source: &str, name: &str) -> Option<String> {
        shown(Language::Dart, source, name, "dart-test")
    }

    #[test]
    fn a_test_of_dart_is_the_call_with_its_words() {
        let source = r#"void main() {
  setUp(() => fill());
  test('adds up', () {
    expect(1, 1);
  });
  group('a cart', () {
    setUp(() { open(); });
    group("isn't " 'empty', () {
      testWidgets('adds up', (tester) async => 2);
    });
    for (final a in all) {
      test('has $a of ${a.of('b')} left', () => 3);
      test('$a', () => 4);
    }
    blocTest<A, B>('adds \'up\'', build: () => A());
  });
  test(named, () => 5);
  each((kind) {
    group('$kind', () {
      group('told', () {
        test('of all', () => 6);
        test('from $a to $b', () => 7);
        check('from', () => 8);
        group('', () {});
      });
      test('$a more', () => 11);
    });
    group('other', () => test('of all', () => 10));
  });
  test('''of three''', () => 12);
  test("""of "three\"""", () => 13);
  test(r'of \d', () => 14);
  test('all', () => 15);
}
"#;
        let shown = |name| locate_dart(source, name);
        let first = "setUp(() => fill());";
        for (name, expected) in [
            (
                "adds up",
                format!("test('adds up', () {{|expect(1, 1);|}}); << {first}"),
            ),
            (
                "a cart isn't empty adds up",
                format!(
                    "testWidgets('adds up', (tester) async => 2); << group('a cart', () {{|group(\"isn't \" 'empty', () {{|{first}|setUp(() {{ open(); }});"
                ),
            ),
            (
                "a cart has 1 of 2 left",
                format!(
                    "test('has $a of ${{a.of('b')}} left', () => 3); << group('a cart', () {{|{first}|setUp(() {{ open(); }});"
                ),
            ),
            (
                "a cart adds 'up' (variant: iOS)",
                format!(
                    "blocTest<A, B>('adds \\'up\\'', build: () => A()); << group('a cart', () {{|{first}|setUp(() {{ open(); }});"
                ),
            ),
        ] {
            assert_eq!(shown(name), Some(expected), "{name}");
        }
        // Groups that are named by values, or by what calls the function the
        // test is in.
        let begins = |name, with: &str| {
            let shown = shown(name).unwrap();
            assert!(shown.starts_with(with), "{name}: {shown}");
        };
        begins("one told of all", "test('of all', () => 6);");
        begins("one two told of all", "test('of all', () => 6);");
        begins("one other of all", "group('other', () => test('of all'");
        begins("one told from  to 2", "test('from $a to $b', () => 7);");
        // Not the text of a helper; and only what is around it, where the
        // test's own name is not known.
        begins("one told that from", "group('told', () {");
        begins("a cart", "group('a cart', () {");
        // What calls it adds nothing to the names of its groups.
        begins("told of all", "test('of all', () => 6);");
        begins("told from 1 to 2", "test('from $a to $b', () => 7);");
        begins("of three", "test('''of three''', () => 12);");
        begins("of \"three\"", "test(\"\"\"of \"three");
        begins("of \\d", "test(r'of \\d', () => 14);");
        for name in ["is not there", "1 more", "isn't empty at all?"] {
            assert_eq!(shown(name), None, "{name}");
        }
        assert!(locate_dart("", "a").is_none());
        for (title, name, expected) in [
            ("$a", "b", false),
            ("a", "a", false),
            ("a $b c", "a c", false),
            ("a $b c", "a 1 c", true),
            ("a $b$c d", "a 12 d", true),
            ("a $b of $c d", "a 1 of 2 d", true),
            ("a $b of $c d", "a 1 in 2 d", false),
        ] {
            assert_eq!(fits(title, name), expected, "{title} {name}");
        }
    }

    #[test]
    fn a_test_of_c_or_cpp_is_what_its_macro_names() {
        let source = r#"#include "gtest/gtest.h"
class Numbers : public ::testing::Test { void SetUp() override { fill(); } };
TEST_F(Numbers, larger) {
  EXPECT_EQ(1, 1);
}
TEST_CASE("adds up", "[a]") { CHECK(1); }
TEST_CASE("one that is too long for " "a \"line\"" * suite("b")) { CHECK(4); }
SCENARIO("a \"cart\"") { CHECK(2); }
TEST_CASE_METHOD(Fix, "of a fixture") { CHECK(3); }
BOOST_AUTO_TEST_CASE(low, * boost::unit_test::label("a")) { }
void test_high(void) { }
void test_high(void);
TEST_F(Numbers, macro);
MY_TEST(total) { }
"#;
        let shown = |name, runner| {
            let shown = shown(Language::Cpp, source, name, runner)?;
            Some(shown.split(" << ").next().unwrap().to_owned())
        };
        let larger = "TEST_F(Numbers, larger) {|EXPECT_EQ(1, 1);|}";
        for (name, runner, expected) in [
            ("Numbers.larger", "googletest", larger),
            ("All/Numbers.larger/0", "googletest", larger),
            ("Numbers/0.larger", "googletest", larger),
            ("Numbers.larger", "cpputest", larger),
            (
                "adds up",
                "catch2",
                "TEST_CASE(\"adds up\", \"[a]\") { CHECK(1); }",
            ),
            (
                "one that is too long for a \"line\"",
                "doctest",
                "TEST_CASE(\"one that is too long for \" \"a \\\"line\\\"\" * suite(\"b\")) { CHECK(4); }",
            ),
            (
                "adds up - int",
                "catch2",
                "TEST_CASE(\"adds up\", \"[a]\") { CHECK(1); }",
            ),
            (
                "adds up<int>",
                "doctest",
                "TEST_CASE(\"adds up\", \"[a]\") { CHECK(1); }",
            ),
            (
                "Scenario: a \"cart\"",
                "catch2",
                "SCENARIO(\"a \\\"cart\\\"\") { CHECK(2); }",
            ),
            (
                "  Scenario: a \"cart\"",
                "doctest",
                "SCENARIO(\"a \\\"cart\\\"\") { CHECK(2); }",
            ),
            (
                "of a fixture",
                "catch2",
                "TEST_CASE_METHOD(Fix, \"of a fixture\") { CHECK(3); }",
            ),
            (
                "numbers/low",
                "boost-test",
                "BOOST_AUTO_TEST_CASE(low, * boost::unit_test::label(\"a\")) { }",
            ),
            (
                "low<int>/_0",
                "boost-test",
                "BOOST_AUTO_TEST_CASE(low, * boost::unit_test::label(\"a\")) { }",
            ),
            ("test_high", "unity", "void test_high(void) { }"),
            ("test_total", "unity", "MY_TEST(total) { }"),
            ("Numbers.total", "googletest", "MY_TEST(total) { }"),
        ] {
            assert_eq!(shown(name, runner).as_deref(), Some(expected), "{name}");
        }
        for (name, runner) in [
            ("Numbers.macro", "googletest"),
            ("adds", "catch2"),
            ("adds upwards", "catch2"),
            ("low", "ctest"),
        ] {
            assert_eq!(shown(name, runner), None, "{name}");
        }
        for source in ["", "TEST(A, b)", "TEST(A, b) {"] {
            assert!(locate(Language::Cpp, source, "A.b", "googletest").is_none());
        }
        let located = locate(Language::Cpp, source, "Numbers.larger", "googletest").unwrap();
        assert_eq!(located.context, [1]);
    }

    #[test]
    fn what_a_test_file_defines_is_known_by_its_name() {
        use Language::{CSharp, Cpp, Dart, Swift};
        for (language, line, expected) in [
            (
                CSharp,
                "    public static IEnumerable<object[]> Sums =>",
                Some("Sums"),
            ),
            (
                CSharp,
                "    private readonly Cart cart = new();",
                Some("cart"),
            ),
            (CSharp, "    static int Twice<T>(T a) => 2;", Some("Twice")),
            (
                CSharp,
                "    internal sealed class Fake : ICart",
                Some("Fake"),
            ),
            (CSharp, "    record struct Pair(int A);", Some("Pair")),
            (CSharp, "        var cart = Make();", None),
            (CSharp, "        await Go(a);", None),
            (CSharp, "        cart.Add(1);", None),
            (CSharp, "        Go(1);", None),
            (CSharp, "}", None),
            (CSharp, "class", None),
            (Dart, "Cart made(int a) => Cart(a);", Some("made")),
            (Dart, "final all = [1];", Some("all")),
            (Dart, "  late List<int> all;", Some("all")),
            (Dart, "    final all = [1];", None),
            (Dart, "  expect(a, b);", None),
            (Cpp, "static int twice(int a) {", Some("twice")),
            (Cpp, "#define CHECKED(a) a", Some("CHECKED")),
            (Cpp, "class Numbers : public Test {", Some("Numbers")),
            (Cpp, "  std::string a(b);", None),
            (Cpp, "void Numbers::fill() {", None),
            (
                Swift,
                "    private func made<T>(a: T) -> Cart {",
                Some("made"),
            ),
            (Swift, "    let cart = Cart()", Some("cart")),
            (Swift, "        let cart = Cart()", None),
            (Swift, "    run(func a)", None),
            (Swift, "extension Cart {", Some("Cart")),
            (Swift, "import XCTest", None),
            (Swift, "    let", None),
        ] {
            assert_eq!(definition(language, line).as_deref(), expected, "{line}");
        }
    }

    /// `all_test.dart` that calls the `main` of others.
    #[test]
    fn a_test_may_be_in_a_file_that_its_own_takes_in() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let write = |file: &str, text: &str| std::fs::write(root.join(file), text).unwrap();
        write(
            "all_test.dart",
            "import 'a.dart' as a;\nimport 'b.dart' as b;\nvoid main() {\n  group('all', () { a.main(); });\n  b.main();\n}\n",
        );
        write("a.dart", "void main() {\n\n  test('adds', () => 1);\n}\n");
        write("b.dart", "void main() {\n  test('adds up', () => 2);\n}\n");
        let files = Files::of(Language::Dart, root, std::iter::empty());
        let place = |name: &str| {
            let test = ("all_test.dart", name, "dart-test");
            let read = |file: &str| Some(std::fs::read_to_string(root.join(file)).ok()?.into());
            let (file, located) = files.place(Language::Dart, test, read);
            (file, located.map(|located| located.start))
        };
        assert_eq!(place("adds up"), ("b.dart".into(), Some(1)));
        // In a group of the file that calls it.
        assert_eq!(place("all adds"), ("a.dart".into(), Some(2)));
        assert_eq!(place("all else"), ("all_test.dart".into(), Some(3)));
        assert_eq!(place("else"), ("all_test.dart".into(), None));

        write(
            "all.c",
            "#include \"own.inc\"\nint main(void) { RUN_TEST(test_adds); }\n",
        );
        write("own.inc", "\nMY_TEST(adds) { }\n");
        let files = Files::of(Language::Cpp, root, std::iter::empty());
        let place = |name: &str| {
            let read = |file: &str| Some(std::fs::read_to_string(root.join(file)).ok()?.into());
            let (file, located) = files.place(Language::Cpp, ("all.c", name, "unity"), read);
            (file, located.map(|located| located.start))
        };
        assert_eq!(place("test_adds"), ("own.inc".into(), Some(1)));
        assert_eq!(place("test_else"), ("all.c".into(), None));
    }

    #[test]
    fn a_test_s_helpers_are_the_files_it_takes_something_from() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let write = |file: &str, text: &str| {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        };
        write("tests/A/A.csproj", "");
        write("tests/A/Sub/ATests.cs", "class ATests { }");
        write("tests/A/Fakes.cs", "class Fake { }\nclass Other { }");
        write("tests/A/Usings.cs", "global using Xunit;");
        write("tests/AB/Fakes.cs", "class Fake { }");
        write(
            "Swift/Tests/ShopTests/CartTests.swift",
            "class CartTests { }",
        );
        write(
            "Swift/Tests/ShopTests/Help/Fakes.swift",
            "extension Fake { }",
        );
        write("Sources/Fake.swift", "struct Fake { }");
        write("test/a_test.dart", "");
        write("test/help/fakes.dart", "");
        write("test/a.cpp", "");
        write("test/near.h", "");
        write("include/far/far.hpp", "");
        let helpers = |language, from: &str, source: &str| {
            let files = Files::of(language, root, [from].into_iter());
            files.helpers(language, from, source).to_vec()
        };
        assert_eq!(
            helpers(
                Language::CSharp,
                "tests/A/Sub/ATests.cs",
                "class ATests { Fake a; Other b; /* Gone */ }"
            ),
            ["tests/A/Fakes.cs"]
        );
        assert_eq!(
            helpers(
                Language::Swift,
                "Swift/Tests/ShopTests/CartTests.swift",
                "class CartTests { let a = Fake() }"
            ),
            ["Swift/Tests/ShopTests/Help/Fakes.swift"]
        );
        assert_eq!(
            helpers(
                Language::Dart,
                "test/a_test.dart",
                "import 'help/fakes.dart';\nimport 'package:test/test.dart';\nimport '../../../out.dart';\nvoid main() {}\n"
            ),
            ["test/help/fakes.dart"]
        );
        assert_eq!(
            helpers(
                Language::Cpp,
                "test/a.cpp",
                "#include \"near.h\"\n#  include \"far.hpp\"\n#include <vector>\n#include \"gone.h\"\n#include \"near.h\nint a;\n"
            ),
            ["test/near.h", "include/far/far.hpp"]
        );
        for from in ["tests/A/Sub/ATests.cs", "gone/ATests.cs"] {
            assert!(helpers(Language::CSharp, from, "").is_empty());
        }
        // One with no project of its own is built with what is beside it.
        let none = BTreeSet::new();
        assert_eq!(built_with(Language::CSharp, "a/b.cs", &none), "a");
        assert!(within("a/b.cs", "") && !within("ab/c.cs", "a"));
    }
}
