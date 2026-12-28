//! What a Swift file declares, for `crate::source_units`.
//!
//! Told by its brackets and by the words a declaration begins with, and not
//! by a grammar: only the toolchain has one that is up to date, and a query
//! may run where there is none. What is not understood belongs to what it
//! stands in, so that a change there is one of the whole type or of the whole
//! file.

use std::ops::Range;

use crate::source_units::{Item, Outline, universally_significant};

/// Words that may stand before a declaration's own.
const MODIFIERS: &[&str] = &[
    "__consuming",
    "borrowing",
    "consuming",
    "convenience",
    "distributed",
    "dynamic",
    "fileprivate",
    "final",
    "indirect",
    "infix",
    "internal",
    "isolated",
    "lazy",
    "mutating",
    "nonisolated",
    "nonmutating",
    "open",
    "optional",
    "override",
    "package",
    "postfix",
    "prefix",
    "private",
    "public",
    "required",
    "static",
    "unowned",
    "weak",
];

/// Words that begin one.
const DECLARATIONS: &[&str] = &[
    "actor",
    "associatedtype",
    "case",
    "class",
    "deinit",
    "enum",
    "extension",
    "func",
    "import",
    "init",
    "let",
    "macro",
    "operator",
    "precedencegroup",
    "protocol",
    "struct",
    "subscript",
    "typealias",
    "var",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A name or a keyword.
    Word,
    /// A string, a pattern or a number.
    Value,
    Mark(u8),
}

#[derive(Clone, Copy)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
    /// The first of its line.
    leads: bool,
}

fn line_end(bytes: &[u8], at: usize) -> usize {
    let end = bytes[at..].iter().position(|byte| *byte == b'\n');
    end.map_or(bytes.len(), |end| at + end)
}

/// Where the comment ends that begins at `at`: one may have others in it.
pub(crate) fn comment(bytes: &[u8], at: usize) -> Option<usize> {
    match bytes[at..] {
        [b'/', b'/', ..] => return Some(line_end(bytes, at)),
        [b'/', b'*', ..] => {}
        _ => return None,
    }
    let (mut at, mut depth) = (at + 2, 1);
    while at < bytes.len() && depth > 0 {
        let step = match bytes[at..] {
            [b'/', b'*', ..] => 1,
            [b'*', b'/', ..] => -1,
            _ => 0,
        };
        depth += step;
        at += 1 + usize::from(step != 0);
    }
    Some(at)
}

/// Where the text ends that begins at `at`: `"…"`, `"""…"""`, either between
/// `#`s, and `#/…/#`.
pub(crate) fn string(bytes: &[u8], at: usize) -> Option<usize> {
    let hashes = bytes[at..].iter().take_while(|byte| **byte == b'#').count();
    let mut at = at + hashes;
    let quote = match bytes.get(at)? {
        b'"' => b'"',
        b'/' if hashes > 0 => b'/',
        _ => return None,
    };
    let quotes = if bytes[at..].starts_with(b"\"\"\"") {
        3
    } else {
        1
    };
    let closes = [vec![quote; quotes], vec![b'#'; hashes]].concat();
    // What a backslash means something after: as many `#`s.
    let escapes = [b"\\".to_vec(), vec![b'#'; hashes]].concat();
    at += quotes;
    while at < bytes.len() {
        let rest = &bytes[at..];
        if rest.starts_with(&closes) {
            return Some(at + closes.len());
        }
        if quote == b'"' && rest.starts_with(&escapes) {
            at += escapes.len();
            at = if bytes.get(at) == Some(&b'(') {
                value(bytes, at)
            } else {
                at + 1
            };
            continue;
        }
        // It has no end, in a text that is not compiled.
        if quotes == 1 && quote == b'"' && rest[0] == b'\n' {
            return Some(at);
        }
        at += 1;
    }
    Some(bytes.len())
}

/// Where the value ends whose bracket opens at `at` within a string.
fn value(bytes: &[u8], mut at: usize) -> usize {
    let mut depth = 0;
    loop {
        if at >= bytes.len() {
            return at;
        }
        if let Some(end) = comment(bytes, at).or_else(|| string(bytes, at)) {
            at = end;
            continue;
        }
        depth += i32::from(bytes[at] == b'(') - i32::from(bytes[at] == b')');
        at += 1;
        if depth == 0 {
            return at;
        }
    }
}

/// Where the pattern `/…/` ends that may begin at `at`: on its line, and with
/// no space at either end.
fn pattern(bytes: &[u8], at: usize) -> Option<usize> {
    let line = &bytes[at + 1..line_end(bytes, at)];
    let mut end = 0;
    loop {
        match line.get(end)? {
            b'/' => break,
            b'\\' => end += 2,
            _ => end += 1,
        }
    }
    // It has something in it: `//` begins a comment.
    let spaced = line[0].is_ascii_whitespace() || line[end - 1].is_ascii_whitespace();
    (!spaced).then_some(at + end + 2)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b'`') || byte >= 0x80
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
        file.split();
        if !file.matches() {
            file.tokens.clear();
        }
        file
    }

    fn split(&mut self) {
        let bytes = self.source.as_bytes();
        let (mut at, mut leads) = (0, true);
        while at < bytes.len() {
            let start = at;
            if bytes[at].is_ascii_whitespace() {
                leads |= bytes[at] == b'\n';
                at += 1;
                continue;
            }
            if let Some(end) = comment(bytes, at) {
                if !universally_significant(&self.source[start..end]) {
                    self.comments.push((start, end));
                }
                at = end;
                continue;
            }
            // The branches of an `#if` are each whole, and stand next to each
            // other. So does `#!` at the top.
            if leads
                && ["#if", "#else", "#endif", "#!", "#sourceLocation"]
                    .iter()
                    .any(|word| bytes[at..].starts_with(word.as_bytes()))
            {
                at = line_end(bytes, at);
                continue;
            }
            let text = string(bytes, at).or_else(|| {
                let begins = bytes[at] == b'/' && self.expects();
                begins.then(|| pattern(bytes, at)).flatten()
            });
            let kind = if let Some(end) = text {
                at = end;
                self.strings.push((start, end));
                Kind::Value
            } else if is_word(bytes[at]) {
                let word = bytes[at..].iter().take_while(|byte| is_word(**byte));
                at += word.count();
                // A name of any text there is stands between two of these.
                if bytes[start] == b'`' && bytes[at - 1] != b'`' {
                    let rest = &bytes[at..line_end(bytes, at)];
                    at += rest
                        .iter()
                        .position(|byte| *byte == b'`')
                        .map_or(0, |end| end + 1);
                }
                if bytes[start].is_ascii_digit() {
                    Kind::Value
                } else {
                    Kind::Word
                }
            } else {
                at += 1;
                Kind::Mark(bytes[start])
            };
            self.tokens.push(Token {
                kind,
                start,
                end: at,
                leads: std::mem::take(&mut leads),
            });
        }
    }

    /// Whether a value comes next, and not what goes on after one.
    fn expects(&self) -> bool {
        let Some(last) = self.tokens.last() else {
            return true;
        };
        match last.kind {
            Kind::Word => matches!(
                self.word(self.tokens.len() - 1),
                "return" | "in" | "case" | "try" | "await"
            ),
            Kind::Value => false,
            Kind::Mark(mark) => !matches!(mark, b')' | b']' | b'}' | b'?' | b'!'),
        }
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
        let token = self.tokens.get(at);
        token.is_some_and(|token| token.kind == Kind::Mark(mark))
    }

    /// What comes after the token at `at`, and what it opens.
    fn after(&self, at: usize) -> usize {
        self.closed.get(at).map_or(at, |closed| *closed.max(&at)) + 1
    }

    /// The tokens from `at` on that are in no bracket, and those that open
    /// one.
    fn outer(&self, at: usize, end: usize) -> impl Iterator<Item = usize> {
        let next = |at: &usize| Some(self.after(*at));
        std::iter::successors(Some(at), next).take_while(move |at| *at < end)
    }

    /// Whether another declaration begins here, on a line of its own.
    fn begins(&self, at: usize) -> bool {
        let word = self.word(at);
        self.tokens[at].leads
            && (self.is(at, b'@') || MODIFIERS.contains(&word) || DECLARATIONS.contains(&word))
    }

    /// The body of what is declared from `at` on, where it has one.
    fn body(&self, at: usize, end: usize) -> Option<usize> {
        let mut tokens = self.outer(at, end);
        let stops = |at: &usize| self.is(*at, b'{') || self.is(*at, b';') || self.begins(*at);
        tokens.find(stops).filter(|at| self.is(*at, b'{'))
    }

    /// The names that a call gives to the values between these brackets.
    fn labels(&self, open: usize) -> String {
        let end = self.closed[open];
        let mut labels = String::new();
        let mut is_first = true;
        for at in self.outer(open + 1, end) {
            if is_first {
                labels.push_str(self.word(at));
                labels.push(':');
            }
            is_first = self.is(at, b',');
        }
        labels
    }

    fn text(&self, tokens: Range<usize>) -> String {
        let tokens = self.tokens[tokens].iter();
        tokens
            .map(|token| &self.source[token.start..token.end])
            .collect()
    }
}

struct Declarations<'a> {
    file: &'a File<'a>,
    found: Vec<Item>,
    /// The types whose members are still to be read.
    bodies: Vec<Range<usize>>,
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

    /// Where the declaration's own words are after what may stand in front.
    fn own(&self, mut at: usize, end: usize) -> usize {
        let file = self.file;
        while at < end {
            if file.is(at, b'@') {
                at += 2;
                while file.is(at, b'.') {
                    at += 2;
                }
            } else if MODIFIERS.contains(&file.word(at))
                || file.word(at) == "class" && {
                    let next = file.word(at + 1);
                    MODIFIERS.contains(&next) || ["func", "var", "let", "subscript"].contains(&next)
                }
            {
                at += 1;
            } else {
                break;
            }
            // `@available(…)` and `private(set)`.
            if file.is(at, b'(') && file.tokens[at].start == file.tokens[at - 1].end {
                at = file.after(at);
            }
        }
        at
    }

    /// Reads what begins at `first`, and says where the next begins.
    fn next(&mut self, first: usize, end: usize) -> usize {
        let file = self.file;
        let at = self.own(first, end);
        if at >= end {
            return end;
        }
        let word = file.word(at);
        // `x.init`, `x.extension`.
        let named = first == at && at > 0 && file.is(at - 1, b'.');
        match word {
            _ if named => file.after(at),
            "func" | "init" | "deinit" | "subscript" => self.function(first, at, end),
            "var" | "let" => self.variable(first, at, end),
            "class" | "struct" | "enum" | "protocol" | "extension" | "actor"
                if !file.word(at + 1).is_empty() =>
            {
                let Some(open) = file.body(at + 2, end) else {
                    return at + 2;
                };
                let last = file.closed[open];
                let named = file.outer(at + 1, open);
                let mut named = named.take_while(|at| {
                    !file.is(*at, b':') && !file.is(*at, b'<') && file.word(*at) != "where"
                });
                let name = at + 1..named.by_ref().last().unwrap_or(at) + 1;
                let kind = match word {
                    "class" => "class",
                    "struct" => "struct",
                    "enum" => "enum",
                    "protocol" => "protocol",
                    "extension" => "extension",
                    _ => "actor",
                };
                self.add(file.text(name), kind, first, last);
                self.bodies.push(open + 1..last);
                last + 1
            }
            _ => file.after(at),
        }
    }

    fn function(&mut self, first: usize, at: usize, end: usize) -> usize {
        let file = self.file;
        let word = file.word(at);
        let parameters = if word == "deinit" {
            None
        } else {
            let mut tokens = file.outer(at + 1, end);
            let Some(open) = tokens.find(|at| file.is(*at, b'(')) else {
                return at + 1;
            };
            Some(open)
        };
        let after = parameters.map_or(at + 1, |open| file.after(open));
        let Some(open) = file.body(after, end) else {
            return after;
        };
        let last = file.closed[open];
        let labels = parameters.map(|open| format!("({})", file.labels(open)));
        let labels = labels.unwrap_or_default();
        if word == "subscript" {
            self.accessors(&format!("subscript{labels}"), first, open);
            return last + 1;
        }
        let (name, kind) = match (word, parameters) {
            ("func", Some(open)) => {
                // An operator's name is all there is before its parameters.
                let long = file.word(at + 1).is_empty();
                (
                    file.text(at + 1..if long { open } else { at + 2 }),
                    "method",
                )
            }
            ("init", _) => ("init".to_owned(), "constructor"),
            _ => ("deinit".to_owned(), "method"),
        };
        self.add(format!("{name}{labels}"), kind, first, last);
        last + 1
    }

    /// A variable, of which only what it does is a declaration of its own.
    fn variable(&mut self, first: usize, at: usize, end: usize) -> usize {
        let file = self.file;
        let name = file.word(at + 1);
        let mut set = false;
        for here in file.outer(at + 2, end) {
            if file.is(here, b'{') {
                let inside = file.word(self.own(here + 1, file.closed[here]));
                if !set || matches!(inside, "didSet" | "willSet") {
                    self.accessors(name, first, here);
                    return file.after(here);
                }
                continue;
            }
            // What goes on from the line before does not begin with a word.
            let goes_on = file.word(here).is_empty() && !file.is(here, b'@');
            if file.is(here, b';') || file.tokens[here].leads && !goes_on {
                return here;
            }
            set |= file.is(here, b'=');
        }
        end
    }

    /// What the variable or the subscript does that begins at `first` and
    /// has its accessors in these braces: one that has only a body is read.
    fn accessors(&mut self, of: &str, first: usize, open: usize) {
        let file = self.file;
        let end = file.closed[open];
        let mut begin = open + 1;
        let mut any = false;
        while begin < end {
            let at = self.own(begin, end);
            let word = file.word(at);
            let kind = match word {
                "get" | "_read" | "unsafeAddress" => "get",
                "set" | "_modify" | "unsafeMutableAddress" => "set",
                "didSet" | "willSet" => "method",
                _ => break,
            };
            // `set(new) {`, `get async throws {`, or `get` alone in a protocol.
            let mut body = at + 1;
            if file.is(body, b'(') {
                body = file.after(body);
            }
            while ["async", "throws"].contains(&file.word(body)) {
                body += 1;
                if file.is(body, b'(') {
                    body = file.after(body);
                }
            }
            any = true;
            if file.is(body, b'{') {
                self.add(format!("{of}.{word}"), kind, begin, file.closed[body]);
                body = file.after(body);
            }
            begin = body;
        }
        if !any {
            self.add(format!("{of}.get"), "get", first, end);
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
    let mut left = Some(0..file.tokens.len());
    let bodies = std::iter::from_fn(|| {
        let body = left.take().or_else(|| declarations.bodies.pop())?;
        let mut at = body.start;
        while at < body.end {
            at = declarations.next(at, body.end);
        }
        Some(())
    });
    bodies.for_each(drop);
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
        code("a.swift", source).unwrap()
    }

    fn declared(source: &str) -> Vec<String> {
        let units = read(source).units.into_iter().skip(1);
        units
            .map(|unit| format!("{} {} {}", unit.kind, unit.path, unit.line))
            .collect()
    }

    #[test]
    fn everything_a_file_declares_is_named() {
        let source = r##"#!/usr/bin/env swift
import Foundation
@available(macOS 13, *) public final class Basket<Item: Hashable>: NSObject, @unchecked Sendable where Item: Codable {
    private(set) var items: [Item] = [], more = [1, 2].map { $0 + 1 }
    static let shared = Basket()
    lazy var made: Int = { 3 }()
    var count: Int { items.count }
    @objc public class var kind: String { get { "a" } }
    var both: Int {
        @inline(__always) get async throws(E) { 1 }
        nonmutating set(new) { print(new) }
    }
    var seen = 5 { willSet { } didSet { print("\(seen, default: "}")") } }
    override init() { super.init() }
    convenience init?(_ a: Int, of b: String = "x") { self.init() }
    deinit { print("gone") }
    subscript(i: Int, d: Int = 3) -> Int { i }
    subscript(name name: String) -> Int { get { 1 } set { } }
    class func make<T>(from: T) async throws -> Self
        where T: Codable { fatalError() }
    @discardableResult @MainActor.Inner public __consuming func `do it`() -> () -> Void { {} }
    enum Shape: Int { case a = 1, b; var next: Shape { self == .a ? .b : .a } }
}
protocol Priced {
    var price: Int { get set }
    func cost(of: Int) -> Int
    init(price: Int)
    associatedtype T
}
extension Priced.Inner where T == Int { func twice() -> Int { let x = T.init; func inner() {}; return 2 } }
actor Till { var taken = 0; func take() { taken += 1 } }
prefix operator <+>
func <+> <T>(a: T, b: T) -> T { a }
#if os(Linux)
func platform() -> String { "linux" }
#elseif DEBUG
func platform() -> String { "debug" }
#endif
let actor = 3
var top: Int
run { print(actor) }
"##;
        assert_eq!(
            declared(source),
            [
                "class Basket 3",
                "get Basket.count.get 7",
                "get Basket.kind.get 8",
                "get Basket.both.get 10",
                "set Basket.both.set 11",
                "method Basket.seen.willSet 13",
                "method Basket.seen.didSet 13",
                "constructor Basket.init() 14",
                "constructor Basket.init(_:of:) 15",
                "method Basket.deinit 16",
                "get Basket.subscript(i:d:).get 17",
                "get Basket.subscript(name:).get 18",
                "set Basket.subscript(name:).set 18",
                "method Basket.make(from:) 19",
                "method Basket.`do it`() 21",
                "enum Basket.Shape 22",
                "get Basket.Shape.next.get 22",
                "protocol Priced 24",
                "extension Priced.Inner 30",
                "method Priced.Inner.twice() 30",
                "actor Till 31",
                "method Till.take() 31",
                "method <+><T>(a:b:) 33",
                "method platform() 35",
                "method platform()#2 37",
            ]
        );
    }

    /// Text that looks like a bracket or a comment is neither.
    #[test]
    fn strings_patterns_and_comments_end_where_they_do() {
        for text in [
            r#""}""#,
            r#""\"}""#,
            r##"#"}\"}"#"##,
            r###"##"}"# \##("}")"##"###,
            "\"\"\"\n } \" \"\n \"\"\"",
            r#""\(f("}", { "\(2)" /* ) */ }))""#,
            "/[}]\\/}/",
            "#/ } /#",
            "4 / 2 /* } /* } */ } */",
            "x / 2 + y / 3 // }",
            "\u{e9}\"}\"",
        ] {
            let source = format!("func a() {{ _ = {text}\n}}\nfunc b() {{ return /}}/ }}\n");
            let found = declared(&source);
            assert_eq!(found.len(), 2, "{text}: {found:?}");
            assert!(found[1].starts_with("method b()"), "{found:?}");
        }
    }

    /// A `/` begins a pattern only where a value does, and only with no space
    /// at either end of it.
    #[test]
    fn a_pattern_is_told_from_a_division() {
        for text in [
            "/}/ ",
            "(1) / 2 // /}",
            "[1][0] / 2",
            "/ 2 /",
            "/2 /",
            "/\\/}/",
        ] {
            let source = format!("{text}\nfunc a() {{}}\n");
            assert_eq!(declared(&source), ["method a() 2"], "{text}");
        }
    }

    /// Where the words in front of a declaration end, and where one begins
    /// that follows another without a body.
    #[test]
    fn declarations_are_told_apart_by_their_first_words() {
        let source = r#"protocol P {
    func a(); func b()
    @objc func c()
    public func d()
    func e()
        -> Int
    var f: Int
    @objc var g: Int { get }
    var h: Int; var i: Int { get }
}
class A {
    class override func a() {}
    class let b = 1
        + 2
    @objc (c:) func c() {}
    class var d: Int { 1 }
}
"#;
        assert_eq!(
            declared(source),
            [
                "protocol P 1",
                "class A 11",
                "method A.a() 12",
                "method A.c() 15",
                "get A.d.get 16",
            ]
        );
    }

    /// A text that does not end, or whose brackets do not match, is one whole.
    #[test]
    fn what_does_not_compile_is_read_as_far_as_it_can_be() {
        for source in [
            "func a() { \"b\n}\n",
            "func a() { \"\"\" }",
            "func a() }",
            "func a(] {}",
            "func a() { \"\\(b",
            "func",
            "func a",
            "@",
            "public",
            "class A",
            "struct A: B",
            "init",
            "var a",
            "var a: Int = 3; let b",
            "extension",
            "let x = `",
            "/* a",
            "/*",
            "",
            "#",
            "let a = \"",
            "let a = \"\\(",
            "let a = /b",
            "var a: Int {}",
        ] {
            let found = declared(source);
            assert!(found.len() <= 1, "{source:?}: {found:?}");
        }
        assert_eq!(declared("func a() { \"b\n}\n"), ["method a() 1"]);
    }

    /// Comments and how it is set are no change, and Supercov's own are.
    #[test]
    fn comments_are_no_part_of_what_a_file_says() {
        let of = |source: &str| read(source).semantic;
        let plain = of("func a() { b() }\n");
        assert_eq!(of("// one\nfunc a() { b() } /* two */\n"), plain);
        assert_ne!(of("// supercov-ignore\nfunc a() { b() }\n"), plain);
        assert_ne!(of("func a() { c() }\n"), plain);
    }
}
