//! Makes macro-heavy C and C++ parse with a syntax-only grammar.
//!
//! The project's own `#define` lines say what each macro stands for. Macros that only add
//! specifiers, attributes or braces are blanked, `FMT_TRY` reads as `try`, and so on. Every
//! replacement keeps the byte length, so positions in the parse are positions in the source.

use crate::lex::{closing, lex, Kind, Token};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// Specifiers, attributes, namespace braces: nothing an expression needs
    Blank,
    /// Reads as this keyword
    Word(&'static str),
    /// The argument with specifiers around it: `CJSON_PUBLIC(type)`
    Argument,
    /// `for (...)` written as a macro: a loop whose header must not change
    Loop,
    /// A whole template parameter: `FMT_ENABLE_IF(...)`
    Parameter,
    Code,
}

#[derive(Clone, Debug)]
struct Definition {
    params: Option<Vec<String>>,
    body: String,
}

#[derive(Default)]
pub struct Macros {
    definitions: HashMap<String, Vec<Definition>>,
    classes: HashMap<String, (Class, bool)>,
}

const SPECIFIERS: &[&str] = &[
    "constexpr", "inline", "static", "virtual", "explicit", "friend", "extern", "const", "volatile", "noexcept",
    "consteval", "constinit", "_NOEXCEPT", "thread_local", "_Thread_local", "register", "restrict", "__restrict", "__restrict__",
    "__inline", "__inline__", "__forceinline", "_Noreturn", "mutable", "final", "override", "__extension__",
    "__cdecl", "__stdcall", "__fastcall", "__vectorcall", "__thiscall", "WINAPI", "export", "__host__", "__device__",
];

/// Attribute-like names that take an argument list
const ATTRIBUTES: &[&str] = &["__attribute__", "__attribute", "__declspec", "_Pragma", "__pragma", "alignas", "_Alignas", "throw", "noexcept", "asm", "__asm__"];

impl Macros {
    /// Collects the definitions of one file
    pub fn collect(&mut self, src: &[u8]) {
        for token in lex(src, true) {
            if token.kind != Kind::Directive {
                continue;
            }
            let text = String::from_utf8_lossy(&src[token.start..token.end]).replace("\\\r\n", " ").replace("\\\n", " ");
            let Some(rest) = text[1..].trim_start().strip_prefix("define") else { continue };
            if !rest.starts_with(|c: char| c.is_whitespace()) {
                continue;
            }
            let rest = rest.trim_start();
            let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
            let (name, tail) = rest.split_at(end);
            let (params, body) = if let Some(tail) = tail.strip_prefix('(') {
                let Some(close) = tail.find(')') else { continue };
                let params = tail[..close].split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
                (Some(params), &tail[close + 1..])
            } else {
                (None, tail)
            };
            self.definitions.entry(name.to_string()).or_default().push(Definition { params, body: body.to_string() });
        }
    }

    pub fn classify(&mut self) {
        // Macros made of other macros settle in a few rounds
        for _ in 0..6 {
            let mut changed = false;
            let names: Vec<String> = self.definitions.keys().cloned().collect();
            for name in names {
                let classes: Vec<Class> = self.definitions[&name].iter().map(|d| self.class_of(d)).collect();
                let keyword = classes.iter().find(|c| matches!(c, Class::Word("try" | "catch"))).copied();
                let strong = classes.iter().zip(&self.definitions[&name]).find(|(_, d)| !d.body.trim().is_empty()).map(|(c, _)| *c);
                let class = match strong {
                    _ if keyword.is_some() => keyword.unwrap(),
                    None => Class::Blank,
                    Some(first) => {
                        let agree = classes.iter().zip(&self.definitions[&name]).all(|(c, d)| {
                            *c == first || d.body.trim().is_empty()
                        });
                        if agree { first } else if classes.iter().all(|c| matches!(c, Class::Blank | Class::Argument)) { Class::Argument } else { Class::Code }
                    }
                };
                let function = self.definitions[&name].iter().any(|d| d.params.is_some());
                if self.classes.get(&name) != Some(&(class, function)) {
                    self.classes.insert(name, (class, function));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// What is left of a body once specifiers and attributes are gone
    fn residue(&self, body: &[u8]) -> Vec<(Kind, String)> {
        let tokens: Vec<Token> = lex(body, false).into_iter().filter(|t| t.kind != Kind::Comment).collect();
        let mut left = Vec::new();
        let mut transparent = Vec::new();
        let mut i = 0;
        while i < tokens.len() {
            if transparent.contains(&i) {
                i += 1;
                continue;
            }
            let text = std::str::from_utf8(&body[tokens[i].start..tokens[i].end]).unwrap_or("");
            let call = tokens.get(i + 1).filter(|t| body[t.start] == b'(').and_then(|_| closing(body, &tokens, i + 1));
            if tokens[i].kind == Kind::Ident {
                if ATTRIBUTES.contains(&text) {
                    if let Some(close) = call {
                        i = close + 1;
                        continue;
                    }
                }
                if SPECIFIERS.contains(&text) {
                    i += 1;
                    continue;
                }
                if let (Some((Class::Argument, _)), Some(close)) = (self.classes.get(text), call) {
                    transparent.push(i + 1);
                    transparent.push(close);
                    i += 1;
                    continue;
                }
                if let Some((Class::Blank, function)) = self.classes.get(text) {
                    i = match call {
                        Some(close) if *function => close + 1,
                        _ => i + 1,
                    };
                    continue;
                }
            }
            if text == "[" && tokens.get(i + 1).is_some_and(|t| body[t.start] == b'[') {
                if let Some(close) = closing(body, &tokens, i) {
                    i = close + 1;
                    continue;
                }
            }
            if tokens[i].kind == Kind::Str && left.is_empty() && i > 0 && &body[tokens[i - 1].start..tokens[i - 1].end] == b"extern" {
                i += 1;
                continue;
            }
            left.push((tokens[i].kind, text.to_string()));
            i += 1;
        }
        left
    }

    fn class_of(&self, definition: &Definition) -> Class {
        // `#define IF_CONSTEXPR if constexpr`, or a whole condition the compiler decides
        let plain: Vec<String> = lex(definition.body.as_bytes(), false)
            .iter()
            .filter(|t| t.kind != Kind::Comment)
            .map(|t| definition.body[t.start..t.end].to_string())
            .collect();
        if definition.params.is_none() && plain.first().is_some_and(|w| w == "if") {
            return Class::Word(if plain.len() == 1 || plain[1..] == ["constexpr"] { "if constexpr" } else { "if constexpr(0)" });
        }
        let left = self.residue(definition.body.as_bytes());
        let words: Vec<&str> = left.iter().map(|(_, t)| t.as_str()).collect();
        if words.is_empty() || (words[0] == "," && definition.params.is_none()) {
            return Class::Blank;
        }
        let opens = words.iter().filter(|w| **w == "{").count();
        let closes = words.iter().filter(|w| **w == "}").count();
        if words.contains(&"namespace") && opens > closes && !words.contains(&";") {
            return Class::Blank;
        }
        if words.iter().all(|w| matches!(*w, "{" | "}" | ";")) {
            return Class::Blank;
        }
        match words.as_slice() {
            ["try"] => return Class::Word("try"),
            ["private"] | ["public"] | ["protected"] => return Class::Word("private"),
            ["catch", ..] if definition.params.is_some() => return Class::Word("catch"),
            ["else"] => return Class::Word("else"),
            ["template", "<", .., ">"] if definition.params.is_none() => return Class::Word("template<>"),
            _ => {}
        }
        if let Some(params) = &definition.params {
            if words.len() == 1 && params.iter().any(|p| p == words[0] || (p == "..." && words[0] == "__VA_ARGS__")) {
                return Class::Argument;
            }
            if words[0] == "for" || (words[0] == "while" && !words.contains(&"{")) {
                return Class::Loop;
            }
            if words.len() > 2 && words[words.len() - 2] == "=" && !words.contains(&";") {
                return Class::Parameter;
            }
            // Declarations written as a macro; statement macros start with a keyword or a bracket
            if (words.contains(&";") || words.contains(&"{"))
                && !matches!(words[0], "do" | "if" | "for" | "while" | "switch" | "{" | "(" | "return" | "throw")
            {
                return Class::Blank;
            }
        }
        Class::Code
    }

    /// Macros that stand for a word anywhere in one of their definitions, other macros followed
    pub fn with_word(&self, word: &str) -> HashSet<String> {
        let mut found = HashSet::from([word.to_string()]);
        for _ in 0..6 {
            let before = found.len();
            for (name, definitions) in &self.definitions {
                let uses = definitions.iter().any(|d| {
                    lex(d.body.as_bytes(), false).iter().any(|t| t.kind == Kind::Ident && found.contains(&d.body[t.start..t.end]))
                });
                if uses && matches!(self.classes.get(name), Some((Class::Blank, _))) {
                    found.insert(name.clone());
                }
            }
            if found.len() == before {
                break;
            }
        }
        found
    }

    /// The text to parse, the byte ranges that must not be edited, and where a conditional
    /// stands inside a statement
    pub fn mask(&self, src: &[u8]) -> (Vec<u8>, Vec<(usize, usize)>, Vec<usize>) {
        let mut out = src.to_vec();
        let mut frozen = Vec::new();
        let fragile = conditionals(src, &mut out, &|name| matches!(self.classes.get(name), Some((Class::Blank, _))));
        let kept = out.clone();
        let src = kept.as_slice();
        let tokens: Vec<Token> = lex(src, true).into_iter().filter(|t| t.kind != Kind::Comment).collect();
        let mut i = 0;
        while i < tokens.len() {
            let token = tokens[i];
            i += 1;
            if token.kind != Kind::Ident {
                continue;
            }
            let Ok(name) = std::str::from_utf8(&src[token.start..token.end]) else { continue };
            let Some((class, function)) = self.classes.get(name).copied() else { continue };
            let open = tokens.get(i).filter(|t| function && src[t.start] == b'(').map(|_| i);
            let close = open.and_then(|o| closing(src, &tokens, o));
            if function && close.is_none() {
                continue;
            }
            match class {
                Class::Code => {}
                Class::Blank => {
                    let end = close.map_or(token.end, |c| tokens[c].end);
                    blank(&mut out, token.start, end);
                    if let Some(c) = close {
                        i = c + 1;
                    }
                }
                Class::Word(word) => {
                    if word.len() <= token.end - token.start {
                        blank(&mut out, token.start, token.end);
                        out[token.start..token.start + word.len()].copy_from_slice(word.as_bytes());
                        if word == "private" && tokens.get(i).is_none_or(|t| src[t.start] != b':') {
                            // Used as something else than an access label
                            out[token.start..token.end].copy_from_slice(&src[token.start..token.end]);
                        }
                    }
                }
                Class::Argument => {
                    let (o, c) = (open.unwrap(), close.unwrap());
                    blank(&mut out, token.start, tokens[o].end);
                    blank(&mut out, tokens[c].start, tokens[c].end);
                    // No edit may take in one of the brackets
                    frozen.push((token.start, tokens[o].end));
                    frozen.push((tokens[c].start, tokens[c].end));
                }
                Class::Loop => {
                    let (o, c) = (open.unwrap(), close.unwrap());
                    if token.end - token.start >= 5 {
                        blank(&mut out, token.start, token.end);
                        out[token.start..token.start + 5].copy_from_slice(b"while");
                        blank(&mut out, tokens[o].end, tokens[c].start);
                        out[tokens[o].end] = b'1';
                        frozen.push((token.start, tokens[c].end));
                    }
                    i = c + 1;
                }
                Class::Parameter => {
                    let c = close.unwrap();
                    blank(&mut out, token.start, tokens[c].end);
                    out[token.start..token.start + 3].copy_from_slice(b"int");
                    i = c + 1;
                }
            }
        }
        let kept = out.clone();
        types(&kept, &mut out);
        let kept = out.clone();
        comparisons(&kept, &mut out);
        frozen.sort_unstable();
        (out, frozen, fragile)
    }
}

fn blank(out: &mut [u8], start: usize, end: usize) {
    for b in &mut out[start..end] {
        if *b != b'\n' && *b != b'\r' {
            *b = b' ';
        }
    }
}

fn directive_word(src: &[u8], token: &Token) -> String {
    let text = String::from_utf8_lossy(&src[token.start + 1..token.end]).trim_start().to_string();
    text.chars().take_while(|c| c.is_alphabetic() || *c == '_').collect()
}

/// Whether the text before token `i` ends a statement, so that something may be put there.
/// `if (x)` followed by `#if` does not: what comes next is its body.
fn between_statements(src: &[u8], tokens: &[Token], i: usize, blank: &dyn Fn(&str) -> bool) -> bool {
    let text = |k: usize| std::str::from_utf8(&src[tokens[k].start..tokens[k].end]).unwrap_or("");
    let mut k = i;
    while k > 0 {
        k -= 1;
        if tokens[k].kind == Kind::Directive {
            continue;
        }
        match text(k) {
            ";" | "{" | "}" | ":" => return true,
            ")" => {
                let (mut depth, mut open) = (0, k);
                loop {
                    match text(open) {
                        ")" => depth += 1,
                        "(" => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 || open == 0 {
                        break;
                    }
                    open -= 1;
                }
                if open > 0 && blank(text(open - 1)) {
                    k = open - 1;
                    continue;
                }
                return false;
            }
            word if blank(word) => continue,
            _ => {
                // Inside parentheses, such as an argument list, statements are not at stake
                let mut depth = 0;
                for j in (0..=k).rev() {
                    match text(j) {
                        ")" | "]" => depth += 1,
                        "(" | "[" if depth == 0 => return true,
                        "(" | "[" => depth -= 1,
                        ";" | "{" | "}" => break,
                        _ => {}
                    }
                }
                return false;
            }
        }
    }
    true
}

/// Blanks the preprocessor lines. All branches of a conditional stay when each is whole
/// statements or declarations; when they split a statement, only the first stays.
/// Returns the places where a statement goes on after a conditional.
fn conditionals(src: &[u8], out: &mut [u8], blank_macro: &dyn Fn(&str) -> bool) -> Vec<usize> {
    let tokens: Vec<Token> = lex(src, true).into_iter().filter(|t| t.kind != Kind::Comment).collect();
    // Each open group: the directive tokens of its branches so far
    let mut open: Vec<Vec<usize>> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Directive {
            continue;
        }
        match directive_word(src, token).as_str() {
            "if" | "ifdef" | "ifndef" => open.push(vec![i]),
            "elif" | "else" | "elifdef" | "elifndef" => {
                if let Some(group) = open.last_mut() {
                    group.push(i);
                }
            }
            "endif" => {
                if let Some(mut group) = open.pop() {
                    group.push(i);
                    groups.push(group);
                }
            }
            _ => {}
        }
    }
    let whole = |from: usize, to: usize| {
        let mut depth = 0i64;
        let mut last = b';';
        for token in &tokens[from + 1..to] {
            if token.kind == Kind::Directive {
                continue;
            }
            last = src[token.end - 1];
            if token.kind == Kind::Punct {
                match src[token.start] {
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => {
                        depth -= 1;
                        if depth < 0 {
                            return false;
                        }
                    }
                    _ => {}
                }
            }
        }
        depth == 0 && matches!(last, b';' | b'}')
    };
    let mut fragile = Vec::new();
    // Outer groups last, so that an outer branch dropped covers its inner ones
    for group in &groups {
        let split = !between_statements(src, &tokens, group[0], blank_macro);
        if split {
            fragile.push(tokens[group[0]].start);
        }
        if group.len() > 2 && (split || !group.windows(2).all(|w| whole(w[0], w[1]))) {
            blank(out, tokens[group[1]].start, tokens[group[group.len() - 1]].end);
        }
    }
    for token in &tokens {
        if token.kind == Kind::Directive {
            blank(out, token.start, token.end);
        }
    }
    fragile.sort_unstable();
    fragile
}

/// Index of the token closing the angle bracket opened at `open`
fn closing_angle(src: &[u8], tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0i64;
    let mut i = open;
    while i < tokens.len() {
        let token = tokens[i];
        if token.kind == Kind::Punct {
            let next = src.get(token.end).copied().unwrap_or(0);
            match src[token.start] {
                b'(' | b'[' | b'{' => i = closing(src, tokens, i)?,
                b'<' if next != b'=' => depth += 1,
                b'>' if src[token.start - 1] != b'-' && !(next == b'=' && src.get(token.end + 1) != Some(&b' ')) => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                b';' => return None,
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Blanks what only the type system reads: template parameters, `decltype`, attributes
fn types(src: &[u8], out: &mut [u8]) {
    let tokens: Vec<Token> = lex(src, true).into_iter().filter(|t| t.kind != Kind::Comment).collect();
    let text = |i: usize| tokens.get(i).map_or(&b""[..], |t| &src[t.start..t.end]);
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        let word = &src[token.start..token.end];
        if token.kind == Kind::Ident {
            match word {
                b"template" if text(i + 1) == b"<" => {
                    if let Some(close) = closing_angle(src, &tokens, i + 1) {
                        blank(out, tokens[i + 1].end, tokens[close].start);
                        i = close + 1;
                        continue;
                    }
                }
                b"decltype" | b"__typeof__" | b"typeof" if text(i + 1) == b"(" => {
                    if let Some(close) = closing(src, &tokens, i + 1) {
                        blank(out, token.end, tokens[close].end);
                        out[token.start..token.start + 5].copy_from_slice(b"Dcl_t");
                        blank(out, token.start + 5, token.end);
                        i = close + 1;
                        continue;
                    }
                }
                b"alignas" | b"__attribute__" | b"__declspec" if text(i + 1) == b"(" => {
                    if let Some(close) = closing(src, &tokens, i + 1) {
                        blank(out, token.start, tokens[close].end);
                        i = close + 1;
                        continue;
                    }
                }
                b"noexcept" => {
                    let after = i > 0 && matches!(text(i - 1), b")" | b"const" | b"&" | b"override" | b"final" | b"volatile" | b"mutable");
                    if after {
                        let close = if text(i + 1) == b"(" { closing(src, &tokens, i + 1) } else { None };
                        blank(out, token.start, close.map_or(token.end, |c| tokens[c].end));
                        i = close.map_or(i, |c| c) + 1;
                        continue;
                    }
                }
                b"typename" => {
                    // One word with the name it stands before, so that an expression starts at it
                    let gap = tokens.get(i + 1).map_or(token.end, |t| t.start);
                    let named = tokens.get(i + 1).is_some_and(|t| t.kind == Kind::Ident || src[t.start] == b':');
                    if named && gap > token.end && src[token.end..gap].iter().all(|b| *b == b' ') {
                        out[token.end..gap].fill(b'_');
                    } else {
                        blank(out, token.start, token.end);
                    }
                }
                b"template" if text(i + 1) != b"<" && (i == 0 || !matches!(text(i - 1), b":" | b"." | b">")) => {
                    // `template class Foo<int>;` has nothing to measure
                    let from = if i > 0 && text(i - 1) == b"extern" { tokens[i - 1].start } else { token.start };
                    if let Some(end) = (i..tokens.len()).find(|j| matches!(text(*j), b";" | b"{" | b"}")).filter(|j| text(*j) == b";") {
                        blank(out, from, tokens[end].start);
                        i = end;
                        continue;
                    }
                }
                b"template" if i > 0 && matches!(text(i - 1), b":" | b"." | b">") && text(i + 1) != b"<" => blank(out, token.start, token.end),
                b"unsigned" | b"signed" | b"int" | b"char" | b"bool" | b"long" | b"short" | b"double" | b"float"
                    if text(i + 1) == b"(" && i > 0 && !matches!(text(i - 1), b"<" | b"operator" | b"const" | b"unsigned" | b"long")
                        && (matches!(tokens[i - 1].kind, Kind::Punct) || text(i - 1) == b"return") && !matches!(text(i + 2), b"*" | b"&") =>
                {
                    out[token.start] = word[0].to_ascii_uppercase();
                }
                b"operator" if i > 0 && matches!(text(i - 1), b"." | b">" | b"return" | b"=" | b"(" | b"," | b"!") => {
                    // An operator called by name
                    let mut j = i + 1;
                    if text(j) == b"(" {
                        j += 2;
                    }
                    while j < tokens.len() && j < i + 6 && text(j) != b"(" && tokens[j].kind == Kind::Punct {
                        j += 1;
                    }
                    if text(j) == b"(" || text(j) == b"<" {
                        for b in &mut out[token.end..tokens[j].start] {
                            *b = b'_';
                        }
                        i = j;
                        continue;
                    }
                }
                b"enum" => {
                    let mut j = i + 1;
                    while tokens.get(j).is_some_and(|t| t.kind == Kind::Ident) {
                        j += 1;
                    }
                    if text(j) == b":" && text(j + 1) != b":" {
                        let mut k = j;
                        while k < tokens.len() && !matches!(text(k), b"{" | b";") {
                            k += 1;
                        }
                        if k < tokens.len() {
                            blank(out, tokens[j].start, tokens[k].start);
                        }
                    }
                }
                b"max" | b"min" if text(i + 1) == b")" && text(i + 2) == b"(" => {
                    // `(std::numeric_limits<T>::max)()` reads as `(xxxxx)()`
                    let mut j = i;
                    while j > 0 && text(j) != b"(" {
                        j -= 1;
                    }
                    if j + 1 < i {
                        for b in &mut out[tokens[j + 1].start..tokens[i].end] {
                            *b = if *b == b'\n' { b'\n' } else { b'x' };
                        }
                    }
                }
                b"new" => {
                    // `new T*[n]`: the grammar has no pointer elements
                    let mut j = i + 1;
                    while tokens.get(j).is_some_and(|t| t.kind == Kind::Ident) || text(j) == b":" {
                        j += 1;
                    }
                    let stars = j;
                    while text(j) == b"*" {
                        j += 1;
                    }
                    if j > stars && text(j) == b"[" {
                        blank(out, tokens[stars].start, tokens[j - 1].end);
                    }
                }
                _ => {}
            }
        } else if word == b"=" && text(i + 1) == b"{" && text(i + 2) == b"}" && matches!(text(i + 3), b")" | b",") {
            // A default argument the grammar does not know
            blank(out, token.start, tokens[i + 2].end);
        } else if word == b"[" && text(i + 1) == b"[" && tokens[i + 1].start == token.end {
            let inner = tokens.get(i + 2).is_some_and(|t| t.kind == Kind::Ident);
            if let Some(close) = closing(src, &tokens, i).filter(|_| inner) {
                if text(close - 1) == b"]" && tokens[close - 1].end == tokens[close].start {
                    blank(out, token.start, tokens[close].end);
                    i = close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
}

const NOT_TYPES: &[&[u8]] = &[
    b"return", b"else", b"case", b"goto", b"new", b"delete", b"throw", b"class", b"struct", b"enum", b"union", b"namespace", b"using",
    b"typename", b"operator", b"template", b"co_return", b"co_yield", b"co_await", b"sizeof", b"do", b"and", b"or", b"not",
];

/// `a < b && c > d` reads as well as the template `a<b && c>` followed by `d`, and a grammar
/// cannot tell. When names or what follows show a comparison, its `>` becomes a second `<` in
/// the text to parse, which reads only one way.
fn comparisons(src: &[u8], out: &mut [u8]) {
    let tokens: Vec<Token> = lex(src, true).into_iter().filter(|t| !matches!(t.kind, Kind::Comment | Kind::Directive)).collect();
    let text = |i: usize| tokens.get(i).map_or(&b""[..], |t| &src[t.start..t.end]);
    let mut templates: HashSet<&[u8]> = HashSet::new();
    let mut variables: HashSet<&[u8]> = HashSet::new();
    for i in 0..tokens.len() {
        if text(i) == b"template" && text(i + 1) == b"<" {
            let Some(close) = closing_angle(src, &tokens, i + 1) else { continue };
            let end = (close + 1..tokens.len()).find(|j| matches!(text(*j), b"(" | b";" | b"{" | b"=")).unwrap_or(tokens.len());
            templates.extend((close + 1..end).filter(|j| tokens[*j].kind == Kind::Ident).map(text));
        } else if tokens[i].kind == Kind::Ident && i > 0 && matches!(text(i + 1), b"=" | b";" | b"," | b")" | b"[") {
            let before = text(i - 1);
            if matches!(before, b"*" | b"&" | b">") || (tokens[i - 1].kind == Kind::Ident && !NOT_TYPES.contains(&before)) {
                variables.insert(text(i));
            }
        }
    }
    for i in 0..tokens.len() {
        if tokens[i].kind != Kind::Ident || text(i + 1) != b"<" || matches!(text(i), b"template" | b"operator") {
            continue;
        }
        let (open, after) = (tokens[i + 1], src.get(tokens[i + 1].end).copied().unwrap_or(0));
        if matches!(after, b'=' | b'<') || src[open.start - 1] == b'<' {
            continue;
        }
        let Some(close) = closing_angle(src, &tokens, i + 1) else { continue };
        if matches!(src.get(tokens[close].end), Some(b'=' | b'>')) {
            continue;
        }
        // `&&` or `||` between the two, outside of brackets
        let (mut depth, mut logical) = (0i64, false);
        for j in i + 2..close {
            match text(j) {
                b"(" | b"[" | b"{" => depth += 1,
                b")" | b"]" | b"}" => depth -= 1,
                b"&" | b"|" if depth == 0 && text(j) == text(j + 1) && tokens[j].end == tokens[j + 1].start => logical = true,
                _ => {}
            }
        }
        if !logical || templates.contains(text(i)) {
            continue;
        }
        let name = text(i);
        let member = i > 0 && (text(i - 1) == b"." || (text(i - 1) == b">" && i > 1 && text(i - 2) == b"-"));
        let next = tokens.get(close + 1);
        let operand = next.is_some_and(|t| matches!(t.kind, Kind::Number | Kind::Str | Kind::Char)) || matches!(text(close + 1), b"-" | b"+" | b"!" | b"~");
        if member || operand || text(close - 1) == name || variables.contains(name) {
            out[tokens[close].start] = b'<';
        }
    }
}
