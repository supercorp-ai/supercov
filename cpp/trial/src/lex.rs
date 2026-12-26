//! A C and C++ lexer that keeps byte offsets: enough to find macro names, balanced
//! parentheses and preprocessor lines without parsing.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ident,
    Number,
    Str,
    Char,
    Punct,
    Comment,
    /// A whole preprocessor line, continuations included
    Directive,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn ident_byte(b: u8) -> bool {
    ident_start(b) || b.is_ascii_digit()
}

/// End of the string or character literal that starts at `i` with its opening quote
fn quoted(src: &[u8], mut i: usize) -> usize {
    let quote = src[i];
    i += 1;
    while i < src.len() {
        match src[i] {
            b'\\' => i += 2,
            b'\n' => return i,
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    src.len()
}

fn raw_string(src: &[u8], open: usize) -> usize {
    let mut i = open + 1;
    while i < src.len() && src[i] != b'(' {
        i += 1;
    }
    let mut close = vec![b')'];
    close.extend_from_slice(&src[open + 1..i.min(src.len())]);
    close.push(b'"');
    while i < src.len() {
        if src[i..].starts_with(&close) {
            return i + close.len();
        }
        i += 1;
    }
    src.len()
}

fn comment_end(src: &[u8], i: usize) -> usize {
    if src[i + 1] == b'/' {
        let mut j = i;
        while j < src.len() {
            if src[j] == b'\n' && src[j - 1] != b'\\' {
                return j;
            }
            j += 1;
        }
        src.len()
    } else {
        let mut j = i + 2;
        while j + 1 < src.len() {
            if src[j] == b'*' && src[j + 1] == b'/' {
                return j + 2;
            }
            j += 1;
        }
        src.len()
    }
}

/// `directives` off lexes a macro body, where `#` is an operator
pub fn lex(src: &[u8], directives: bool) -> Vec<Token> {
    let mut out = Vec::with_capacity(src.len() / 4);
    let mut i = 0;
    let mut line_start = true;
    while i < src.len() {
        let b = src[i];
        if b == b'\n' {
            line_start = true;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() || b == b'\\' {
            i += 1;
            continue;
        }
        let start = i;
        if b == b'/' && i + 1 < src.len() && (src[i + 1] == b'/' || src[i + 1] == b'*') {
            i = comment_end(src, i);
            out.push(Token { kind: Kind::Comment, start, end: i });
            continue;
        }
        if b == b'#' && line_start && directives {
            // To the end of the line, over continuations and comments
            while i < src.len() {
                if src[i] == b'\n' && src[i - 1] != b'\\' && !(src[i - 1] == b'\r' && src[i - 2] == b'\\') {
                    break;
                }
                if src[i] == b'/' && i + 1 < src.len() && src[i + 1] == b'*' {
                    i = comment_end(src, i);
                } else if src[i] == b'/' && i + 1 < src.len() && src[i + 1] == b'/' {
                    i = comment_end(src, i);
                } else if src[i] == b'"' {
                    i = quoted(src, i);
                } else {
                    i += 1;
                }
            }
            out.push(Token { kind: Kind::Directive, start, end: i });
            continue;
        }
        line_start = false;
        if ident_start(b) {
            while i < src.len() && ident_byte(src[i]) {
                i += 1;
            }
            let word = &src[start..i];
            if i < src.len() && src[i] == b'"' && matches!(word, b"R" | b"LR" | b"uR" | b"UR" | b"u8R") {
                i = raw_string(src, i);
                out.push(Token { kind: Kind::Str, start, end: i });
                continue;
            }
            if i < src.len() && matches!(word, b"L" | b"u" | b"U" | b"u8") && (src[i] == b'"' || src[i] == b'\'') {
                let kind = if src[i] == b'"' { Kind::Str } else { Kind::Char };
                i = quoted(src, i);
                out.push(Token { kind, start, end: i });
                continue;
            }
            out.push(Token { kind: Kind::Ident, start, end: i });
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < src.len() && src[i + 1].is_ascii_digit()) {
            while i < src.len()
                && (ident_byte(src[i])
                    || src[i] == b'.'
                    || (src[i] == b'\'' && i + 1 < src.len() && src[i + 1].is_ascii_alphanumeric())
                    || ((src[i] == b'+' || src[i] == b'-') && matches!(src[i - 1], b'e' | b'E' | b'p' | b'P')
                        && !(src[start..i].starts_with(b"0x") && matches!(src[i - 1], b'e' | b'E'))))
            {
                i += 1;
            }
            out.push(Token { kind: Kind::Number, start, end: i });
            continue;
        }
        if b == b'"' {
            i = quoted(src, i);
            out.push(Token { kind: Kind::Str, start, end: i });
            continue;
        }
        if b == b'\'' {
            i = quoted(src, i);
            out.push(Token { kind: Kind::Char, start, end: i });
            continue;
        }
        i += 1;
        out.push(Token { kind: Kind::Punct, start, end: i });
    }
    out
}

/// Index of the token closing the bracket opened at `open`
pub fn closing(src: &[u8], tokens: &[Token], open: usize) -> Option<usize> {
    let (o, c) = match src[tokens[open].start] {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        _ => return None,
    };
    let mut depth = 0;
    for (k, t) in tokens.iter().enumerate().skip(open) {
        if t.kind == Kind::Punct {
            if src[t.start] == o {
                depth += 1;
            } else if src[t.start] == c {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
        }
    }
    None
}
