//! The tokens of C and C++ source, by where they are in the file.
//!
//! A C or C++ file is two languages in one: what the compiler reads, and the
//! preprocessor lines that decide what it reads. The grammar Supercov parses
//! with knows little of the second, so the project's macros, its `#if`s and
//! its literals are found here, before anything is parsed.
//!
//! Source is bytes. Every token is a range of them, comments are left out, and
//! a mark of several characters is as many tokens: `>>` is two.

use memchr::memchr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Word,
    Number,
    /// A string literal, raw ones among them.
    Text,
    Character,
    Mark,
    /// A whole preprocessor line, with the lines a `\` continues it on.
    Directive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// A text and its tokens.
pub(crate) struct Lexed<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) tokens: Vec<Token>,
}

/// Prefixes that make a string literal a raw one.
const RAW: [&[u8]; 5] = [b"R", b"LR", b"uR", b"UR", b"u8R"];

/// Prefixes of the other literals.
const ENCODINGS: [&[u8]; 4] = [b"L", b"u", b"U", b"u8"];

pub(crate) fn starts_a_word(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

pub(crate) fn is_of_a_word(byte: u8) -> bool {
    starts_a_word(byte) || byte.is_ascii_digit()
}

/// Past the `\` at `at` and what it escapes, a line break of two bytes too.
fn escaped(bytes: &[u8], at: usize) -> usize {
    at + if bytes[at + 1..].starts_with(b"\r\n") {
        3
    } else {
        2
    }
}

/// Where the literal whose opening quote is at `open` ends. One without a
/// closing quote ends with its line: it is an apostrophe in an `#error`.
fn quoted(bytes: &[u8], open: usize) -> usize {
    let mut at = open + 1;
    while let Some(byte) = bytes.get(at) {
        at = match byte {
            b'\\' => escaped(bytes, at),
            b'\n' => return at,
            byte if *byte == bytes[open] => return at + 1,
            _ => at + 1,
        };
    }
    bytes.len()
}

/// Where the raw string whose opening quote is at `open` ends.
fn raw(bytes: &[u8], open: usize) -> usize {
    let text = &bytes[open + 1..];
    let delimiter = &text[..memchr(b'(', text).unwrap_or(text.len())];
    let close = [b")", delimiter, b"\""].concat();
    let end = memchr::memmem::find(text, &close);
    end.map_or(bytes.len(), |end| open + 1 + end + close.len())
}

/// Where the line `at` is in ends, over the lines a `\` continues it on.
fn line_end(bytes: &[u8], at: usize) -> usize {
    let mut from = at;
    while let Some(length) = memchr(b'\n', &bytes[from..]) {
        let line = &bytes[from..from + length];
        if !line.strip_suffix(b"\r").unwrap_or(line).ends_with(b"\\") {
            return from + length;
        }
        from += length + 1;
    }
    bytes.len()
}

/// Where the comment at `at` ends, if one starts there.
fn comment_end(bytes: &[u8], at: usize) -> Option<usize> {
    let text = &bytes[at..];
    if text.starts_with(b"//") {
        return Some(line_end(bytes, at));
    }
    text.starts_with(b"/*").then(|| {
        let end = memchr::memmem::find(&text[2..], b"*/");
        end.map_or(bytes.len(), |end| at + end + 4)
    })
}

fn directive_end(bytes: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while let Some(byte) = bytes.get(at) {
        at = match byte {
            b'\n' => return at,
            b'\\' => escaped(bytes, at),
            b'"' | b'\'' => quoted(bytes, at),
            _ => comment_end(bytes, at).unwrap_or(at + 1),
        };
    }
    bytes.len()
}

fn word_end(bytes: &[u8], start: usize) -> usize {
    let length = bytes[start..]
        .iter()
        .take_while(|byte| is_of_a_word(**byte));
    start + length.count()
}

fn number_end(bytes: &[u8], start: usize) -> usize {
    let hexadecimal = bytes[start..].starts_with(b"0x") || bytes[start..].starts_with(b"0X");
    let mut at = start + 1;
    while let Some(byte) = bytes.get(at) {
        let goes_on = match byte {
            // Between digits: `1'000`.
            b'\'' => bytes.get(at + 1).is_some_and(u8::is_ascii_alphanumeric),
            b'+' | b'-' => match bytes[at - 1] {
                b'p' | b'P' => true,
                b'e' | b'E' => !hexadecimal,
                _ => false,
            },
            byte => *byte == b'.' || is_of_a_word(*byte),
        };
        if !goes_on {
            break;
        }
        at += 1;
    }
    at
}

/// The token at `at`, where neither a comment nor a blank is.
fn token(bytes: &[u8], at: usize) -> (TokenKind, usize) {
    let starts_a_number = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_digit);
    match bytes[at] {
        b'"' => (TokenKind::Text, quoted(bytes, at)),
        b'\'' => (TokenKind::Character, quoted(bytes, at)),
        byte if starts_a_word(byte) => {
            let end = word_end(bytes, at);
            let word = &bytes[at..end];
            match bytes.get(end) {
                Some(b'"') if RAW.contains(&word) => (TokenKind::Text, raw(bytes, end)),
                Some(b'"') if ENCODINGS.contains(&word) => (TokenKind::Text, quoted(bytes, end)),
                Some(b'\'') if ENCODINGS.contains(&word) => {
                    (TokenKind::Character, quoted(bytes, end))
                }
                _ => (TokenKind::Word, end),
            }
        }
        byte if starts_a_number(Some(&byte))
            || byte == b'.' && starts_a_number(bytes.get(at + 1)) =>
        {
            (TokenKind::Number, number_end(bytes, at))
        }
        _ => (TokenKind::Mark, at + 1),
    }
}

/// Which of `count` tokens closes the bracket token `open` opens, `(`, `[` or
/// `{`, where `text` gives each token's text.
pub(crate) fn closing<'t>(
    text: impl Fn(usize) -> &'t [u8],
    count: usize,
    open: usize,
) -> Option<usize> {
    let opens = text(open);
    let closes: &[u8] = match opens {
        b"(" => b")",
        b"[" => b"]",
        b"{" => b"}",
        _ => return None,
    };
    let mut depth = 0;
    (open..count).find(|index| {
        let text = text(*index);
        depth += i32::from(text == opens) - i32::from(text == closes);
        depth == 0
    })
}

impl<'a> Lexed<'a> {
    /// The tokens of a file, or of a piece of one.
    pub(crate) fn of(bytes: &'a [u8]) -> Self {
        Self::read(bytes, true)
    }

    /// The tokens of a macro's body, where `#` is an operator.
    pub(crate) fn of_a_macro(bytes: &'a [u8]) -> Self {
        Self::read(bytes, false)
    }

    fn read(bytes: &'a [u8], directives: bool) -> Self {
        let mut tokens = Vec::with_capacity(bytes.len() / 4);
        let mut at = 0;
        // Whether nothing but blanks and comments was on this line.
        let mut first = true;
        while let Some(byte) = bytes.get(at) {
            if *byte == b'\n' {
                first = true;
                at += 1;
            } else if byte.is_ascii_whitespace() || *byte == b'\\' {
                at += 1;
            } else if let Some(end) = comment_end(bytes, at) {
                at = end;
            } else {
                let (kind, end) = if *byte == b'#' && first && directives {
                    (TokenKind::Directive, directive_end(bytes, at))
                } else {
                    token(bytes, at)
                };
                first = false;
                // A literal cut off at the end of the text ends there.
                let end = end.min(bytes.len());
                tokens.push(Token {
                    kind,
                    start: at,
                    end,
                });
                at = end;
            }
        }
        Self { bytes, tokens }
    }

    /// The text of token `index`, empty where there is none.
    /// `text`, which has these tokens, as it is to be parsed: nothing where it
    /// declares nothing. A list of numbers that a file includes is one long
    /// mistake to the parser, which then takes seconds.
    pub(crate) fn to_parse<'t>(&self, text: &'t [u8]) -> &'t [u8] {
        let mut tokens = 0..self.tokens.len();
        let declares = tokens.any(|index| matches!(self.text(index), b"{" | b";"));
        if declares { text } else { &[] }
    }

    pub(crate) fn text(&self, index: usize) -> &'a [u8] {
        let token = self.tokens.get(index);
        token.map_or(b"", |token| &self.bytes[token.start..token.end])
    }

    /// The text of the token before `index`.
    pub(crate) fn before(&self, index: usize) -> &'a [u8] {
        index.checked_sub(1).map_or(b"", |before| self.text(before))
    }

    pub(crate) fn is_word(&self, index: usize) -> bool {
        let token = self.tokens.get(index);
        token.is_some_and(|token| token.kind == TokenKind::Word)
    }

    /// What the preprocessor line token `index` is does: `if`, `define`.
    /// Empty where it is none.
    pub(crate) fn directive(&self, index: usize) -> &'a [u8] {
        let line = self.tokens.get(index);
        let line = line.filter(|token| token.kind == TokenKind::Directive);
        let text = line.map_or(&b""[..], |line| &self.bytes[line.start + 1..line.end]);
        let text = text.trim_ascii_start();
        &text[..word_end(text, 0)]
    }

    /// Which token closes the bracket token `open` opens.
    pub(crate) fn closing(&self, open: usize) -> Option<usize> {
        closing(|index| self.text(index), self.tokens.len(), open)
    }

    /// The same where token `open` is the parenthesis of an argument list.
    pub(crate) fn arguments(&self, open: usize) -> Option<usize> {
        self.closing(open).filter(|_| self.text(open) == b"(")
    }
}

/// Where each line of a text starts.
pub(crate) struct Lines(Vec<usize>);

impl Lines {
    pub(crate) fn of(bytes: &[u8]) -> Self {
        let breaks = memchr::memchr_iter(b'\n', bytes).map(|at| at + 1);
        Self(std::iter::once(0).chain(breaks).collect())
    }

    /// The line and the column of a byte, both from one.
    pub(crate) fn position(&self, at: usize) -> (usize, usize) {
        let line = self.0.partition_point(|start| *start <= at);
        (line, at - self.0[line - 1] + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts<'a>(lexed: &Lexed<'a>) -> Vec<(TokenKind, &'a str)> {
        let texts = lexed.tokens.iter().enumerate().map(|(index, token)| {
            let text = std::str::from_utf8(lexed.text(index)).unwrap();
            (token.kind, text)
        });
        texts.collect()
    }

    #[test]
    fn a_list_that_declares_nothing_is_not_parsed() {
        for (text, parsed) in [
            ("0144, ';', \"{\", // ;\n", false),
            ("int a;", true),
            ("f {}", true),
        ] {
            let text = text.as_bytes();
            assert_eq!(!Lexed::of(text).to_parse(text).is_empty(), parsed);
        }
    }

    #[test]
    fn tokens_are_where_they_are_and_comments_are_not() {
        use TokenKind::{Character, Directive, Mark, Number, Text, Word};
        for (source, tokens) in [
            ("", vec![]),
            (
                "int a_1 = b>>2; // c\nx",
                vec![
                    (Word, "int"),
                    (Word, "a_1"),
                    (Mark, "="),
                    (Word, "b"),
                    (Mark, ">"),
                    (Mark, ">"),
                    (Number, "2"),
                    (Mark, ";"),
                    (Word, "x"),
                ],
            ),
            // Numbers hold separators, signs of exponents and suffixes.
            (
                "1'000+0x1e+2 1e-3 0x1p+4f .5 a.b 7'",
                vec![
                    (Number, "1'000"),
                    (Mark, "+"),
                    (Number, "0x1e"),
                    (Mark, "+"),
                    (Number, "2"),
                    (Number, "1e-3"),
                    (Number, "0x1p+4f"),
                    (Number, ".5"),
                    (Word, "a"),
                    (Mark, "."),
                    (Word, "b"),
                    (Number, "7"),
                    (Character, "'"),
                ],
            ),
            ("1-1", vec![(Number, "1"), (Mark, "-"), (Number, "1")]),
            // Literals, whatever is in them.
            (
                r#""a\"b" L"c" u8'd' u8R"(e)" R"x(f)" )x" g"h""#,
                vec![
                    (Text, r#""a\"b""#),
                    (Text, r#"L"c""#),
                    (Character, "u8'd'"),
                    (Text, r#"u8R"(e)""#),
                    (Text, r#"R"x(f)" )x""#),
                    (Word, "g"),
                    (Text, r#""h""#),
                ],
            ),
            (
                "\"a\\\nb\" 'c",
                vec![(Text, "\"a\\\nb\""), (Character, "'c")],
            ),
            ("'a\nb", vec![(Character, "'a"), (Word, "b")]),
            ("abc'x'", vec![(Word, "abc"), (Character, "'x'")]),
            ("R\"x(y", vec![(Text, "R\"x(y")]),
            ("R\"x", vec![(Text, "R\"x")]),
            ("\"a\\", vec![(Text, "\"a\\")]),
            // A directive goes on where a `\` or a comment says so.
            (
                "#define A \"//\" \\\n b /* c\n d */ '/' // e\nf",
                vec![
                    (Directive, "#define A \"//\" \\\n b /* c\n d */ '/' // e"),
                    (Word, "f"),
                ],
            ),
            (
                " /* a */ # if b \\\r\n c\r\nd # e",
                vec![
                    (Directive, "# if b \\\r\n c\r"),
                    (Word, "d"),
                    (Mark, "#"),
                    (Word, "e"),
                ],
            ),
            (
                "#error don't\na",
                vec![(Directive, "#error don't"), (Word, "a")],
            ),
            ("#if a", vec![(Directive, "#if a")]),
            ("#", vec![(Directive, "#")]),
            (
                "L'c'0X1e+1",
                vec![
                    (Character, "L'c'"),
                    (Number, "0X1e"),
                    (Mark, "+"),
                    (Number, "1"),
                ],
            ),
            ("é$", vec![(Word, "é$")]),
            ("// a \\\n b\nc /* d", vec![(Word, "c")]),
            ("// a \\\r\n b", vec![]),
            ("a / b\\", vec![(Word, "a"), (Mark, "/"), (Word, "b")]),
        ] {
            assert_eq!(texts(&Lexed::of(source.as_bytes())), tokens, "{source}");
        }
        let body = Lexed::of_a_macro(b"#a ## b");
        assert_eq!(
            texts(&body),
            [
                (Mark, "#"),
                (Word, "a"),
                (Mark, "#"),
                (Mark, "#"),
                (Word, "b")
            ]
        );
    }

    #[test]
    fn brackets_close_where_theirs_do() {
        let lexed = Lexed::of(b"f(a[1], (b)) { c[ }");
        assert_eq!(lexed.closing(1), Some(10));
        assert_eq!(lexed.closing(3), Some(5));
        assert_eq!(lexed.closing(11), Some(14));
        assert_eq!(lexed.closing(13), None);
        assert_eq!(lexed.closing(0), None);
        assert_eq!(lexed.closing(99), None);
        assert_eq!(lexed.arguments(1), Some(10));
        assert_eq!(lexed.arguments(3), None);
        assert_eq!(lexed.before(0), b"");
        assert_eq!(lexed.before(1), b"f");
        assert!(lexed.is_word(0) && !lexed.is_word(1) && !lexed.is_word(99));
        let lines = Lexed::of(b"a\n# if b\n#\n#endif");
        let words = (0..5).map(|index| lines.directive(index));
        assert_eq!(
            words.collect::<Vec<_>>(),
            [&b""[..], b"if", b"", b"endif", b""]
        );
    }

    #[test]
    fn a_byte_is_on_its_line() {
        let lines = Lines::of(b"ab\n\ncd");
        for (at, position) in [(0, (1, 1)), (2, (1, 3)), (3, (2, 1)), (5, (3, 2))] {
            assert_eq!(lines.position(at), position);
        }
    }
}
