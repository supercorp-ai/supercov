//! Makes C and C++ full of macros readable to a grammar that knows none.
//!
//! What a macro stands for is in the project's own `#define`s. One that adds
//! specifiers, attributes or a namespace's braces reads as blanks, `FMT_TRY`
//! as `try`, and so on, before the file is parsed. What is put in is as long
//! as what it is put over, so a place in the parse is the same place in the
//! file, and nothing written here ever reaches a compiler.
//!
//! The same is done with the few things the grammar takes for something else:
//! `a < b && c > d` is as good a template as it is a comparison.

use std::collections::{BTreeMap, BTreeSet};

use memchr::memchr;
use sha2::{Digest as _, Sha256};

use crate::cpp_lex::{Lexed, Token, TokenKind, closing, is_of_a_word};

/// What a macro reads as that catches and says what it then does.
const CAUGHT: &[u8] = b"catch(...){}";

/// What a macro's name reads as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// Specifiers, attributes, a namespace's braces: nothing that runs.
    Blank,
    /// This word.
    Word(&'static [u8]),
    /// Its argument, between what is blank: `CJSON_PUBLIC(type)`.
    Argument,
    /// `for (...)`, a loop whose head is not in the file.
    Loop,
    /// A whole template parameter: `FMT_ENABLE_IF(...)`.
    Parameter,
    /// Something that runs, or that nothing is known of.
    Code,
}

#[derive(Debug, Clone)]
struct Definition {
    /// The parameters of a macro that takes arguments.
    parameters: Option<Vec<Vec<u8>>>,
    body: Vec<u8>,
    tokens: Vec<Token>,
}

impl Definition {
    /// The name and the definition a `#define` line gives.
    fn of(line: &[u8]) -> Option<(Vec<u8>, Self)> {
        let rest = line[1..].trim_ascii_start().strip_prefix(b"define")?;
        let name = rest.trim_ascii_start();
        if name.len() == rest.len() {
            return None;
        }
        let length = name.iter().take_while(|byte| is_of_a_word(**byte)).count();
        let (name, tail) = name.split_at(length);
        let (parameters, body) = match tail.strip_prefix(b"(") {
            Some(tail) => {
                let close = memchr(b')', tail)?;
                let named = tail[..close].split(|byte| *byte == b',');
                let named = named
                    .map(<[u8]>::trim_ascii)
                    .filter(|name| !name.is_empty());
                (Some(named.map(parameter).collect()), &tail[close + 1..])
            }
            None => (None, tail),
        };
        let tokens = Lexed::of_a_macro(body).tokens;
        let body = body.to_vec();
        let definition = Self {
            parameters,
            body,
            tokens,
        };
        Some((name.to_vec(), definition))
    }

    fn text(&self, index: usize) -> &[u8] {
        let token = self.tokens.get(index);
        token.map_or(b"", |token| &self.body[token.start..token.end])
    }

    fn texts(&self) -> impl Iterator<Item = &[u8]> {
        let tokens = self.tokens.iter();
        tokens.map(|token| &self.body[token.start..token.end])
    }

    fn is_a_parameter(&self, name: &[u8]) -> bool {
        let mut parameters = self.parameters.iter().flatten();
        parameters.any(|parameter| parameter == name)
    }

    /// Which token closes the bracket token `open` opens, if it is `mark`.
    fn closing(&self, open: usize, mark: &[u8]) -> Option<usize> {
        let close = closing(|index| self.text(index), self.tokens.len(), open);
        close.filter(|_| self.text(open) == mark)
    }

    /// Whether an argument is in the size of an array it declares, as in
    /// `static const char failed[(x) ? 1 : -1]`.
    fn sizes_an_array(&self) -> bool {
        (2..self.tokens.len()).any(|open| {
            let word = |index: usize| {
                let text = self.text(index);
                self.tokens[index].kind == TokenKind::Word && !NOT_TYPES.contains(&text)
            };
            let close = self.closing(open, b"[");
            word(open - 1)
                && word(open - 2)
                && close.is_some_and(|close| {
                    (open..close).any(|index| self.is_a_parameter(self.text(index)))
                })
        })
    }

    /// Whether it makes a string of an argument: `#x`, not `a##x`.
    fn keeps_text(&self) -> bool {
        let texts = self.texts().collect::<Vec<_>>();
        let named = |after: &[&[u8]]| after[0] == b"#" && self.is_a_parameter(after[1]);
        texts.get(..2).is_some_and(named)
            || texts
                .windows(3)
                .any(|texts| texts[0] != b"#" && named(&texts[1..]))
    }
}

/// A parameter's name, as the macro's body has it: `...` is `__VA_ARGS__`,
/// and `args...` is `args`.
fn parameter(name: &[u8]) -> Vec<u8> {
    match name.strip_suffix(b"...") {
        Some(b"") => b"__VA_ARGS__".to_vec(),
        Some(name) => name.trim_ascii_end().to_vec(),
        None => name.to_vec(),
    }
}

/// The macros of a project.
#[derive(Default)]
pub(crate) struct Macros {
    definitions: BTreeMap<Vec<u8>, Vec<Definition>>,
    /// What each reads as, and whether it takes arguments.
    classes: BTreeMap<Vec<u8>, (Class, bool)>,
    /// `#define KB *(1 << 10)`, for `128 KB`: of the operand before it.
    trailing: BTreeSet<Vec<u8>>,
    /// Those that stand for an operand and an operator no tighter than `&&`,
    /// with no parentheses around them: a condition can end in the middle of
    /// one.
    weak: BTreeSet<Vec<u8>>,
    /// Those with a `case` or a `default` in them.
    labeling: BTreeSet<Vec<u8>>,
    /// Those that call something, which may never return.
    calling: BTreeSet<Vec<u8>>,
    /// `#define FAIL_IF(x) if (x) return -1`: what follows it may not run.
    leaving: BTreeSet<Vec<u8>>,
    /// Those that make what they are before a `constexpr`.
    constant: BTreeSet<Vec<u8>>,
    /// Those that keep an argument's text, as `assert` does to print it.
    keeping: BTreeSet<Vec<u8>>,
}

/// What a file is parsed as.
pub(crate) struct Masked {
    /// As long as the file, each token where it is in the file.
    pub(crate) text: Vec<u8>,
    /// Ranges no condition may begin or end in.
    pub(crate) whole: Vec<(usize, usize)>,
    /// What an `#if` leaves unread where its branches are no whole
    /// statements: every branch but the first.
    pub(crate) unread: Vec<(usize, usize)>,
}

impl Masked {
    /// Only a brace put in place of a newline ends a group of range bodies.
    pub(crate) fn closes_range(&self, source: &[u8], end: usize) -> bool {
        end > 0 && source[end - 1] == b'\n' && self.text[end - 1] == b'}'
    }
}

/// Words that leave a statement before its end.
const JUMPS: &[&[u8]] = &[
    b"return",
    b"goto",
    b"break",
    b"continue",
    b"throw",
    b"co_return",
];

const OPERATORS: &[&[u8]] = &[
    b"+", b"-", b"*", b"/", b"%", b"&", b"|", b"^", b"<", b">", b"=", b"!", b"?", b".",
];

/// Words of a declaration that say nothing of what runs.
const SPECIFIERS: &[&[u8]] = &[
    b"_Nullable",
    b"_Nonnull",
    b"_Null_unspecified",
    b"constexpr",
    b"inline",
    b"static",
    b"virtual",
    b"explicit",
    b"friend",
    b"extern",
    b"const",
    b"volatile",
    b"noexcept",
    b"consteval",
    b"constinit",
    b"_NOEXCEPT",
    b"thread_local",
    b"_Thread_local",
    b"register",
    b"restrict",
    b"__restrict",
    b"__restrict__",
    b"_Restrict",
    b"__inline",
    b"__inline__",
    b"__forceinline",
    b"_Noreturn",
    b"mutable",
    b"final",
    b"override",
    b"__extension__",
    b"far",
    b"_far",
    b"__far",
    b"near",
    b"_near",
    b"__near",
    b"huge",
    b"_huge",
    b"pascal",
    b"_pascal",
    b"_cdecl",
    b"_export",
    b"__export",
    b"CDECL",
    b"_Cdecl",
    b"WINAPIV",
    b"CALLBACK",
    b"APIENTRY",
    b"PASCAL",
    b"FAR",
    b"__cdecl",
    b"__stdcall",
    b"__fastcall",
    b"__vectorcall",
    b"__thiscall",
    b"WINAPI",
    b"export",
    b"__host__",
    b"__device__",
];

/// The same with an argument.
const ATTRIBUTES: &[&[u8]] = &[
    b"__attribute__",
    b"__attribute",
    b"__declspec",
    b"_Pragma",
    b"__pragma",
    b"alignas",
    b"_Alignas",
    b"throw",
    b"noexcept",
    b"asm",
    b"__asm__",
];

/// Words that begin a statement a macro is made of.
const STATEMENTS: &[&[u8]] = &[
    b"do", b"if", b"for", b"while", b"switch", b"{", b"(", b"return", b"throw",
];

const CASES: &[&[u8]] = &[b"case", b"default"];

/// Words of a macro that wants constants: `#define CHECK(x) typedef char a[x]`.
const CONSTANTS_ONLY: &[&[u8]] = &[
    b"case",
    b"static_assert",
    b"_Static_assert",
    b"typedef",
    b"enum",
];

/// Words before a `(` that is no call's.
const NOT_CALLED: &[&[u8]] = &[
    b"if",
    b"while",
    b"for",
    b"switch",
    b"return",
    b"sizeof",
    b"defined",
    b"alignof",
    b"_Alignof",
    b"__typeof__",
    b"typeof",
    b"decltype",
    b"__attribute__",
    b"_Pragma",
    b"__pragma",
];

/// Words before a `<` that is no type's or variable's.
const NOT_TYPES: &[&[u8]] = &[
    b"return",
    b"else",
    b"case",
    b"goto",
    b"new",
    b"delete",
    b"throw",
    b"class",
    b"struct",
    b"enum",
    b"union",
    b"namespace",
    b"using",
    b"typename",
    b"operator",
    b"template",
    b"co_return",
    b"co_yield",
    b"co_await",
    b"sizeof",
    b"do",
    b"and",
    b"or",
    b"not",
];

/// Macros made of others settle within as many rounds as they are deep.
const DEEPEST: usize = 16;

/// Whether a name looks like a macro's: capitals, and an `_` among them.
fn reads_as_a_macro(name: &[u8]) -> bool {
    let capital = |byte: &u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_';
    // `UINT64_C(1)` is a number.
    name.len() > 3 && name.contains(&b'_') && !name.ends_with(b"_C") && name.iter().all(capital)
}

impl Macros {
    /// Takes in the macros a file defines.
    pub(crate) fn collect(&mut self, source: &[u8]) {
        let lexed = Lexed::of(source);
        let lines = lexed.tokens.iter();
        let lines = lines.filter(|token| token.kind == TokenKind::Directive);
        for (name, definition) in
            lines.filter_map(|line| Definition::of(&joined(&source[line.start..line.end])))
        {
            self.definitions.entry(name).or_default().push(definition);
        }
    }

    /// Tells these macros from any others.
    pub(crate) fn digest(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        let mut say = |text: &[u8]| {
            digest.update(text.len().to_le_bytes());
            digest.update(text);
        };
        for (name, definitions) in &self.definitions {
            say(name);
            say(&definitions.len().to_le_bytes());
            definitions.iter().for_each(|definition| {
                let parameters = definition.parameters.as_ref();
                let count = parameters.map_or(0, |all| all.len() + 1);
                say(&count.to_le_bytes());
                parameters.into_iter().flatten().for_each(|one| say(one));
                say(&definition.body);
            });
        }
        digest.finalize().into()
    }

    /// Works out what each macro is, once all are known.
    pub(crate) fn classify(&mut self) {
        for _ in 0..DEEPEST {
            let classes = self.definitions.iter().map(|(name, definitions)| {
                let function = definitions.iter().any(|one| one.parameters.is_some());
                (name.clone(), (self.class_of_all(definitions), function))
            });
            let classes = classes.collect();
            if self.classes == classes {
                break;
            }
            self.classes = classes;
        }
        self.trailing = self.names(|definition| self.trails(definition));
        self.weak = self.names(|definition| self.is_weak(definition));
        self.calling = self.spread(|definition| {
            definition
                .tokens
                .windows(2)
                .enumerate()
                .any(|(index, pair)| {
                    let word = pair[0].kind == TokenKind::Word;
                    let name = definition.text(index);
                    word && definition.text(index + 1) == b"(" && !NOT_CALLED.contains(&name)
                })
        });
        self.leaving =
            self.spread(|definition| definition.texts().any(|word| JUMPS.contains(&word)));
        self.keeping = self.spread(|definition| {
            definition.keeps_text()
                || definition.parameters.is_some()
                    && definition
                        .texts()
                        .any(|word| CONSTANTS_ONLY.contains(&word))
                || definition.sizes_an_array()
        });
        self.labeling =
            self.spread(|definition| definition.texts().any(|word| CASES.contains(&word)));
        self.constant =
            self.spread(|definition| definition.texts().any(|word| word == b"constexpr"));
        let classes = &self.classes;
        self.constant.retain(|name| classes[name].0 == Class::Blank);
    }

    fn names(&self, is: impl Fn(&Definition) -> bool) -> BTreeSet<Vec<u8>> {
        let named = self.definitions.iter();
        let named = named.filter(|(_, definitions)| definitions.iter().any(&is));
        named.map(|(name, _)| name.clone()).collect()
    }

    /// The macros something holds of, and those made of them.
    fn spread(&self, holds: impl Fn(&Definition) -> bool) -> BTreeSet<Vec<u8>> {
        let mut found = self.names(holds);
        loop {
            let known = found.len();
            found.extend(self.names(|one| one.texts().any(|word| found.contains(word))));
            if found.len() == known {
                return found;
            }
        }
    }

    fn class(&self, name: &[u8]) -> Option<(Class, bool)> {
        self.classes.get(name).copied()
    }

    fn is_blank(&self, name: &[u8]) -> bool {
        self.class(name)
            .is_some_and(|(class, _)| class == Class::Blank)
    }

    /// What is left of a macro's body without specifiers and attributes.
    fn residue<'d>(&self, body: &'d Definition) -> Vec<&'d [u8]> {
        let mut left = Vec::new();
        let mut passed = BTreeSet::new();
        let mut at = 0;
        while at < body.tokens.len() {
            let text = body.text(at);
            let next = at + 1;
            let close = body.closing(next, b"(");
            let class = self.class(text);
            // `extern "C"`.
            let language = left.is_empty()
                && body.tokens[at].kind == TokenKind::Text
                && at
                    .checked_sub(1)
                    .is_some_and(|before| body.text(before) == b"extern");
            at = if passed.contains(&at) || language || SPECIFIERS.contains(&text) {
                next
            } else if let Some(close) = close.filter(|_| ATTRIBUTES.contains(&text)) {
                close + 1
            } else if let (Some((Class::Argument, _)), Some(close)) = (class, close) {
                passed.extend([next, close]);
                next
            } else if let Some((Class::Blank, function)) = class {
                close.filter(|_| function).unwrap_or(at) + 1
            } else if let Some(close) = body.closing(at, b"[").filter(|_| body.text(next) == b"[") {
                close + 1
            } else {
                left.push(text);
                next
            };
        }
        left
    }

    fn class_of_all(&self, definitions: &[Definition]) -> Class {
        let classes = definitions
            .iter()
            .map(|definition| self.class_of(definition));
        let classes = classes.collect::<Vec<_>>();
        let keyword = |class: &&Class| matches!(class, Class::Word(b"try" | b"catch" | CAUGHT));
        if let Some(keyword) = classes.iter().find(keyword) {
            return *keyword;
        }
        // One that is defined as nothing somewhere is what it is elsewhere.
        let said = classes.iter().zip(definitions);
        let said = said.filter(|(_, definition)| !definition.tokens.is_empty());
        let said = said.map(|(class, _)| *class).collect::<Vec<_>>();
        match said.split_first() {
            None => Class::Blank,
            Some((first, rest)) if rest.iter().all(|class| class == first) => *first,
            Some(_)
                if said
                    .iter()
                    .all(|class| matches!(class, Class::Blank | Class::Argument)) =>
            {
                Class::Argument
            }
            Some(_) => Class::Code,
        }
    }

    fn class_of(&self, definition: &Definition) -> Class {
        let words = definition.texts().collect::<Vec<_>>();
        let function = definition.parameters.is_some();
        match words.as_slice() {
            // `#define IF_CONSTEXPR if constexpr`, or a whole condition the
            // compiler decides.
            [b"if"] | [b"if", b"constexpr"] if !function => return Class::Word(b"if constexpr"),
            [b"if", ..] if !function => return Class::Word(b"if constexpr(0)"),
            // What `#define IF_CONSTEXPR(x) if constexpr (x)` is given stays
            // the condition.
            [b"if", b"constexpr", b"(", name, b")"] | [b"if", b"(", name, b")"]
                if definition.is_a_parameter(name) =>
            {
                return Class::Word(b"if constexpr");
            }
            _ => {}
        }
        let words = self.residue(definition);
        let holds = |word: &[u8]| words.contains(&word);
        let count = |word: &[u8]| words.iter().filter(|other| **other == word).count();
        let braces = |word: &&[u8]| matches!(*word, b"{" | b"}" | b";");
        let opens_a_namespace = holds(b"namespace") && count(b"{") > count(b"}") && !holds(b";");
        if words.iter().all(braces) || opens_a_namespace {
            return Class::Blank;
        }
        match words.as_slice() {
            [b"try"] => return Class::Word(b"try"),
            [b"else"] => return Class::Word(b"else"),
            [b"private" | b"public" | b"protected"] => return Class::Word(b"private"),
            // With what it does when it catches.
            [b"catch", .., b"}"] => return Class::Word(CAUGHT),
            [b"catch", ..] if function => return Class::Word(b"catch"),
            [b",", ..] if !function => return Class::Blank,
            // `int &get() REF_QUALIFIER {`
            [b"&"] | [b"&", b"&"] if !function => return Class::Word(b"&"),
            [b"template", b"<", .., b">"] if !function => return Class::Word(b"template<>"),
            [name] if definition.is_a_parameter(name) => return Class::Argument,
            _ if !function => return Class::Code,
            [b"for", ..] => return Class::Loop,
            [b"while", ..] if !holds(b"{") => return Class::Loop,
            [_, .., b"=", _] if !holds(b";") => return Class::Parameter,
            _ => {}
        }
        // A declaration. A statement begins with a word of its own.
        if (holds(b";") || holds(b"{")) && !STATEMENTS.contains(&self.first_word(words[0])) {
            return Class::Blank;
        }
        Class::Code
    }

    /// The word that `name` begins with, whichever macros it is made of.
    fn first_word<'d>(&'d self, mut name: &'d [u8]) -> &'d [u8] {
        // One may name itself.
        for _ in 0..8 {
            let definitions = self.definitions.get(name).into_iter().flatten();
            let mut filled = definitions.filter(|definition| !definition.tokens.is_empty());
            let Some(definition) = filled.next() else {
                break;
            };
            name = definition.text(0);
        }
        name
    }

    /// Whether a macro has a label for `goto`, or is given one that may:
    /// `REPEAT(CASE)`.
    pub(crate) fn may_hold_a_label(&self, text: &[u8]) -> bool {
        let lexed = Lexed::of(text);
        let labels = |definition: &Definition| {
            let asks = [&b"?"[..], b"case", b"default", b"for"];
            !definition.texts().any(|word| asks.contains(&word))
                && (1..definition.tokens.len()).any(|index| {
                    definition.text(index) == b":"
                        && !matches!(definition.text(index - 1), b":" | b")")
                        && definition.text(index + 1) != b":"
                })
        };
        (0..lexed.tokens.len()).any(|index| {
            let definitions = self.definitions.get(lexed.text(index));
            definitions.is_some_and(|definitions| definitions.iter().any(labels))
        })
    }

    /// Whether a macro is an operator with what it is applied to.
    fn trails(&self, definition: &Definition) -> bool {
        let words = self.residue(definition);
        let whole = words.iter().any(|word| matches!(*word, b";" | b"{"));
        definition.parameters.is_none()
            && !whole
            && words.len() > 1
            && OPERATORS.contains(&words[0])
    }

    /// Whether a macro is an expression with an operator outside of brackets.
    fn is_loose(&self, definition: &Definition) -> bool {
        let words = self.residue(definition);
        if words.iter().any(|word| matches!(*word, b";" | b"{")) {
            return false;
        }
        let sign = |word: &&&[u8]| matches!(**word, b"+" | b"-" | b"*" | b"&" | b"!" | b"~");
        let signs = words.iter().take_while(sign).count();
        let mut depth = 0;
        words[signs..].iter().any(|word| {
            depth += i32::from(matches!(*word, b"(" | b"["));
            depth -= i32::from(matches!(*word, b")" | b"]"));
            depth == 0 && *word != b"." && OPERATORS.contains(word)
        })
    }

    /// Whether a macro is an expression with an operator outside of brackets
    /// that binds no tighter than `&&`.
    fn is_weak(&self, definition: &Definition) -> bool {
        let mut depth = 0;
        let texts = definition.texts().collect::<Vec<_>>();
        let joined = |index: usize| {
            let (one, next) = (definition.tokens[index], definition.tokens.get(index + 1));
            next.is_some_and(|next| next.start == one.end) && texts[index + 1] == texts[index]
        };
        self.is_loose(definition)
            && (0..texts.len()).any(|index| {
                depth += i32::from(matches!(texts[index], b"(" | b"["));
                depth -= i32::from(matches!(texts[index], b")" | b"]"));
                let before = index
                    .checked_sub(1)
                    .map_or(&b""[..], |before| texts[before]);
                depth == 0
                    && match texts[index] {
                        b"?" | b"," => true,
                        b"&" | b"|" => joined(index),
                        b"=" => !joined(index) && !matches!(before, b"=" | b"!" | b"<" | b">"),
                        _ => false,
                    }
            })
    }

    /// Where a macro that calls something is.
    pub(crate) fn calling(&self, lexed: &Lexed) -> Vec<usize> {
        let calls = |index: &usize| self.calling.contains(lexed.text(*index));
        let found = (0..lexed.tokens.len()).filter(calls);
        found.map(|index| lexed.tokens[index].start).collect()
    }

    /// What is given to macros that may leave it out of the program:
    /// `DEBUG_ONLY(x = 1;)`.
    pub(crate) fn left_out(&self, lexed: &Lexed) -> Vec<(usize, usize)> {
        let drops = |definition: &Definition| {
            definition.parameters.is_some()
                && !definition
                    .texts()
                    .any(|word| definition.is_a_parameter(word))
        };
        let given = |index: usize| {
            let (class, _) = self.class(lexed.text(index))?;
            let definitions = self.definitions.get(lexed.text(index));
            let close = lexed.arguments(index + 1)?;
            (class == Class::Argument && definitions.into_iter().flatten().any(drops))
                .then(|| (lexed.tokens[index + 1].end, lexed.tokens[close].start))
        };
        (0..lexed.tokens.len()).filter_map(given).collect()
    }

    /// Whether `name` is a macro's, as far as can be told.
    pub(crate) fn is_a_macro(&self, name: &[u8]) -> bool {
        self.definitions.contains_key(name) || reads_as_a_macro(name)
    }

    /// Whether a macro called `name` holds a `case`.
    pub(crate) fn has_a_case(&self, name: &[u8]) -> bool {
        self.labeling.contains(name)
    }

    /// Whether `name` says that a `case` runs into the next, or stands for
    /// what does.
    pub(crate) fn falls_through(&self, name: &[u8]) -> bool {
        let says = |name: &[u8]| {
            let letters = name.iter().filter(|byte| byte.is_ascii_alphabetic());
            let letters = letters.map(u8::to_ascii_lowercase).collect::<Vec<_>>();
            [&b"fallthrough"[..], b"fallthru"]
                .iter()
                .any(|word| memchr::memmem::find(&letters, word).is_some())
        };
        let definitions = self.definitions.get(name).into_iter().flatten();
        says(name) || definitions.flat_map(Definition::texts).any(says)
    }

    /// Where a macro is that may leave the statement it is in: one that does,
    /// or one the project does not define and nothing is known of.
    pub(crate) fn leaving(&self, lexed: &Lexed) -> Vec<usize> {
        let leaves = |index: &usize| {
            let name = lexed.text(*index);
            if self.definitions.contains_key(name) {
                return self.leaving.contains(name);
            }
            lexed.text(index + 1) == b"(" && reads_as_a_macro(name)
        };
        let found = (0..lexed.tokens.len()).filter(leaves);
        found.map(|index| lexed.tokens[index].start).collect()
    }

    /// Whether the last macro of `text` ends a statement by itself.
    pub(crate) fn ends_a_statement(&self, text: &[u8]) -> bool {
        let lexed = Lexed::of_a_macro(text);
        let mut depth = 0;
        let mut last: &[u8] = b"";
        for index in 0..lexed.tokens.len() {
            match lexed.text(index) {
                b"(" => depth += 1,
                b")" => depth -= 1,
                text if depth == 0 => last = text,
                _ => {}
            }
        }
        let definitions = self.definitions.get(last);
        definitions.is_some_and(|definitions| {
            definitions.iter().all(|definition| {
                let last = definition.texts().last();
                last.is_some_and(|last| matches!(last, b";" | b"}"))
            })
        })
    }

    /// Whether what `name` is given stays a text of the program: a value
    /// written otherwise would show in what the program prints.
    pub(crate) fn keeps_text(&self, name: &[u8]) -> bool {
        self.keeping.contains(name)
            || !self.definitions.contains_key(name)
                && (matches!(name, b"assert" | b"static_assert") || reads_as_a_macro(name))
    }

    /// Whether `constexpr`, or a macro for it, is among the words of `text`.
    pub(crate) fn is_constant(&self, text: &[u8]) -> bool {
        let lexed = Lexed::of(text);
        (0..lexed.tokens.len()).any(|index| {
            let word = lexed.text(index);
            word == b"constexpr" || self.constant.contains(word)
        })
    }

    /// What `source` is parsed as.
    pub(crate) fn mask(&self, source: &[u8]) -> Masked {
        let mut out = source.to_vec();
        let mut whole = Vec::new();
        let unread = self.conditionals(source, &mut out);
        let kept = out.clone();
        let lexed = Lexed::of(&kept);
        let mut index = 0;
        while index < lexed.tokens.len() {
            index = self.put_over(&lexed, index, &mut out, &mut whole);
        }
        for pass in [types, comparisons, sizes] {
            let kept = out.clone();
            pass(&Lexed::of(&kept), &mut out);
        }
        whole.sort_unstable();
        Masked {
            text: out,
            whole,
            unread,
        }
    }

    /// Puts what the macro at token `index` reads as over it, if it is one,
    /// and says which token to go on with.
    fn put_over(
        &self,
        lexed: &Lexed,
        index: usize,
        out: &mut [u8],
        whole: &mut Vec<(usize, usize)>,
    ) -> usize {
        let name = lexed.text(index);
        let Token { start, end, .. } = lexed.tokens[index];
        // `if likely(x) {`: the macro puts the parentheses there.
        if lexed.is_word(index)
            && matches!(lexed.before(index), b"if" | b"while" | b"switch")
            && lexed.text(index + 1) == b"("
            && !matches!(name, b"constexpr" | b"consteval" | b"not")
        {
            fill(&mut out[start..end], b' ');
            return index + 1;
        }
        // `_Atomic(int) *p` declares as `int *p` does.
        if name == b"_Atomic"
            && let Some(close) = lexed.arguments(index + 1)
        {
            let (open, close) = (lexed.tokens[index + 1], lexed.tokens[close]);
            fill(&mut out[start..open.end], b' ');
            fill(&mut out[close.start..close.end], b' ');
            whole.push((start, close.end));
            return index + 2;
        }
        let Some((class, function)) = self.class(name) else {
            return index + 1;
        };
        let close = lexed.arguments(index + 1).filter(|_| function);
        // One that takes arguments and has none here is not used.
        if function && close.is_none() {
            return index + 1;
        }
        let last = close.unwrap_or(index);
        let past = lexed.tokens[last].end;
        let class = if self.falls_through(name) {
            Class::Blank
        } else {
            class
        };
        match class {
            Class::Code => {
                let before = lexed.before(index);
                if self.trailing.contains(name) && is_an_operand(lexed, index) {
                    let from = lexed.tokens[index - 1].end;
                    let number =
                        |byte: &u8| byte.is_ascii_hexdigit() || matches!(byte, b'x' | b'X' | b'.');
                    let filler = if before.iter().all(number) {
                        b'0'
                    } else {
                        b'_'
                    };
                    fill(&mut out[from..end], filler);
                } else if self.weak.contains(name) {
                    whole.push((start, past));
                }
            }
            Class::Blank => {
                fill(&mut out[start..past], b' ');
                return last + 1;
            }
            // As something else than an access label it is no `private`.
            Class::Word(b"private") if lexed.text(index + 1) != b":" => {}
            Class::Word(CAUGHT) => {
                if CAUGHT.len() <= past - start {
                    fill(&mut out[start..past], b' ');
                    out[start..start + CAUGHT.len()].copy_from_slice(CAUGHT);
                    whole.push((start, past));
                }
                return last + 1;
            }
            Class::Word(word) if word.len() <= end - start => {
                fill(&mut out[start..end], b' ');
                out[start..start + word.len()].copy_from_slice(word);
            }
            Class::Word(_) => {}
            Class::Argument => {
                let open = lexed.tokens[index + 1].end;
                let closing = lexed.tokens[last].start;
                fill(&mut out[start..open], b' ');
                fill(&mut out[closing..past], b' ');
                // Nothing written may take in one of the brackets only.
                whole.extend([(start, open), (closing, past)]);
            }
            Class::Loop => {
                if end - start >= 5 {
                    let open = lexed.tokens[index + 1].end;
                    fill(&mut out[start..end], b' ');
                    out[start..start + 5].copy_from_slice(b"while");
                    fill(&mut out[open..lexed.tokens[last].start], b' ');
                    if open < lexed.tokens[last].start {
                        out[open] = b'1';
                    }
                    whole.push((start, past));
                }
                return last + 1;
            }
            Class::Parameter => {
                fill(&mut out[start..past], b' ');
                out[start..start + 3].copy_from_slice(b"int");
                return last + 1;
            }
        }
        index + 1
    }

    /// Blanks the preprocessor's lines. The branches of an `#if` all stay
    /// where each is whole statements or declarations; where they split one,
    /// only the first does. Says what was left out.
    fn conditionals(&self, source: &[u8], out: &mut [u8]) -> Vec<(usize, usize)> {
        let lexed = Lexed::of(source);
        let mut unread = Vec::new();
        // A group's inner ones come before it, so what is left out of it may
        // take in what was left out of them.
        for group in groups(&lexed) {
            let first = group[0];
            let splits = !self.is_between_statements(&lexed, first);
            let whole = group
                .windows(2)
                .all(|pair| is_whole(&lexed, pair[0], pair[1]));
            if splits && whole && self.range_body(&lexed, &group, out) {
                continue;
            }
            if group.len() > 2 && (splits || !whole) {
                let from = lexed.tokens[group[1]].start;
                let to = lexed.tokens[group[group.len() - 1]].end;
                fill(&mut out[from..to], b' ');
                unread.push((from, to));
            }
        }
        let lines = lexed.tokens.iter();
        for line in lines.filter(|token| token.kind == TokenKind::Directive) {
            fill(&mut out[line.start..line.end], b' ');
        }
        unread.sort_unstable();
        unread
    }

    /// A range-for can take its one statement from either branch. Parse
    /// the alternatives as a block, using whitespace outside the directives
    /// so all original tokens keep their positions.
    fn range_body(&self, lexed: &Lexed, group: &[usize], out: &mut [u8]) -> bool {
        let &[first, other, last] = group else {
            return false;
        };
        if lexed.directive(other) != b"else" || lexed.before(first) != b")" {
            return false;
        }
        let close = first - 1;
        let Some(open) = opening(lexed, close) else {
            return false;
        };
        if lexed.before(open) != b"for"
            || !(open..close).any(|i| lexed.text(i) == b":")
            || (open..close).any(|i| lexed.text(i) == b";")
        {
            return false;
        }
        let single = |from: usize, to: usize| {
            let begin = from + 1;
            begin + 1 < to
                && lexed.before(to) == b";"
                && lexed.is_word(begin)
                && !(begin..to - 1).any(|i| {
                    lexed.tokens[i].kind == TokenKind::Directive
                        || matches!(
                            lexed.text(i),
                            b";" | b"{" | b"}" | b":" | b"if" | b"for" | b"while" | b"switch"
                        )
                        || (lexed.is_word(i) && self.is_a_macro(lexed.text(i)))
                })
        };
        let start = lexed.tokens[close].end;
        let end = lexed.tokens[last].end;
        if !out[start].is_ascii_whitespace()
            || out.get(end) != Some(&b'\n')
            || !single(first, other)
            || !single(other, last)
        {
            return false;
        }
        out[start] = b'{';
        out[end] = b'}';
        true
    }

    /// Whether what is before token `index` ends a statement, so that one may
    /// be put there. `if (x)` before an `#if` does not: what comes next is
    /// what it holds.
    fn is_between_statements(&self, lexed: &Lexed, index: usize) -> bool {
        let mut at = index;
        while let Some(before) = at.checked_sub(1) {
            at = before;
            let text = lexed.text(at);
            if lexed.tokens[at].kind == TokenKind::Directive || self.is_blank(text) {
                continue;
            }
            if matches!(text, b";" | b"{" | b"}" | b":") {
                return true;
            }
            if text == b")" {
                match opening(lexed, at).filter(|open| self.is_blank(lexed.before(*open))) {
                    Some(open) => at = open - 1,
                    None => return false,
                }
                continue;
            }
            return is_in_brackets(lexed, at);
        }
        true
    }
}

/// Makes one line of the lines a `\` joins.
fn joined(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len());
    let mut at = 0;
    while let Some(byte) = line.get(at) {
        let rest = &line[at..];
        let length = [&b"\\\r\n"[..], b"\\\n"]
            .iter()
            .find(|ending| rest.starts_with(ending))
            .map(|ending| ending.len());
        out.push(if length.is_some() { b' ' } else { *byte });
        at += length.unwrap_or(1);
    }
    out
}

/// Fills `out` with `filler`, its line breaks apart.
fn fill(out: &mut [u8], filler: u8) {
    let bytes = out.iter_mut();
    bytes
        .filter(|byte| !matches!(byte, b'\n' | b'\r'))
        .for_each(|byte| *byte = filler);
}

/// The `#if`s of a file with their `#else`s and `#endif`s, by token, the
/// inner ones first.
pub(crate) fn groups(lexed: &Lexed) -> Vec<Vec<usize>> {
    let mut open = Vec::<Vec<usize>>::new();
    let mut groups = Vec::new();
    for index in 0..lexed.tokens.len() {
        match lexed.directive(index) {
            b"if" | b"ifdef" | b"ifndef" => open.push(vec![index]),
            b"elif" | b"else" | b"elifdef" | b"elifndef" => {
                open.last_mut()
                    .into_iter()
                    .for_each(|group| group.push(index));
            }
            b"endif" => {
                if let Some(mut group) = open.pop() {
                    group.push(index);
                    groups.push(group);
                }
            }
            _ => {}
        }
    }
    groups
}

/// Whether what is between two tokens is whole statements or declarations.
fn is_whole(lexed: &Lexed, from: usize, to: usize) -> bool {
    let mut depth = 0;
    let mut last: &[u8] = b";";
    for index in from + 1..to {
        let text = lexed.text(index);
        if lexed.tokens[index].kind == TokenKind::Directive {
            continue;
        }
        last = text;
        depth += i32::from(matches!(text, b"(" | b"[" | b"{"));
        depth -= i32::from(matches!(text, b")" | b"]" | b"}"));
        if depth < 0 {
            return false;
        }
    }
    depth == 0 && matches!(last, b";" | b"}")
}

/// Which token opens the parenthesis token `close` closes.
fn opening(lexed: &Lexed, close: usize) -> Option<usize> {
    let mut depth = 0;
    (0..=close).rev().find(|index| {
        let text = lexed.text(*index);
        depth += i32::from(text == b")") - i32::from(text == b"(");
        depth == 0
    })
}

/// Whether token `index` is inside parentheses, such as an argument list,
/// where no statement is at stake.
fn is_in_brackets(lexed: &Lexed, index: usize) -> bool {
    let mut depth = 0;
    let bracket = (0..=index)
        .rev()
        .map(|index| lexed.text(index))
        .find(|text| {
            if depth == 0 && matches!(*text, b"(" | b"[" | b";" | b"{" | b"}") {
                return true;
            }
            depth += i32::from(matches!(*text, b")" | b"]"));
            depth -= i32::from(matches!(*text, b"(" | b"["));
            false
        });
    bracket.is_some_and(|text| matches!(text, b"(" | b"["))
}

/// Whether the token before `index` is what an operator may be applied to.
fn is_an_operand(lexed: &Lexed, index: usize) -> bool {
    let word = !matches!(
        lexed.before(index),
        b"return"
            | b"case"
            | b"else"
            | b"sizeof"
            | b"throw"
            | b"co_return"
            | b"co_yield"
            | b"and"
            | b"or"
            | b"not"
    );
    index.checked_sub(1).is_some_and(|before| {
        lexed.tokens[before].kind == TokenKind::Number || lexed.is_word(before) && word
    })
}

/// Which token closes the angle bracket token `open` opens.
fn closing_angle(lexed: &Lexed, open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut index = open;
    while let Some(token) = lexed.tokens.get(index) {
        let after = lexed.bytes[token.end..].iter().take(2);
        let after = after.copied().collect::<Vec<_>>();
        match lexed.text(index) {
            b"(" | b"[" | b"{" => index = lexed.closing(index)?,
            b"<" if after.first() != Some(&b'=') => depth += 1,
            // Not of `->`, nor of a `>=` that is not `> =` written close.
            b">" if lexed.bytes[token.start - 1] != b'-'
                && (after.first() != Some(&b'=') || after.get(1) == Some(&b' ')) =>
            {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            b";" => return None,
            _ => {}
        }
        index += 1;
    }
    None
}

/// Blanks what only the type system reads.
fn types(lexed: &Lexed, out: &mut [u8]) {
    let mut index = 0;
    while index < lexed.tokens.len() {
        index = type_at(lexed, index, out).unwrap_or(index) + 1;
    }
}

/// Blanks what token `index` begins, if only the type system reads it, and
/// says which token ends it.
fn type_at(lexed: &Lexed, index: usize, out: &mut [u8]) -> Option<usize> {
    let Token { start, end, .. } = lexed.tokens[index];
    let before = lexed.before(index);
    let next = lexed.text(index + 1);
    let ends = |last: usize| lexed.tokens[last].end;
    let of_a_name = index > 0 && matches!(before, b":" | b"." | b">");
    match lexed.text(index) {
        b"template" if next == b"<" => {
            let close = closing_angle(lexed, index + 1)?;
            fill(&mut out[ends(index + 1)..lexed.tokens[close].start], b' ');
            Some(close)
        }
        b"template" if of_a_name => {
            fill(&mut out[start..end], b' ');
            None
        }
        b"template" => {
            // `template class Foo<int>;` has nothing to measure.
            let mut rest = index..lexed.tokens.len();
            let last = rest.find(|index| matches!(lexed.text(*index), b";" | b"{" | b"}"))?;
            if lexed.text(last) != b";" {
                return None;
            }
            let from = if before == b"extern" {
                index - 1
            } else {
                index
            };
            let to = lexed.tokens[last].start;
            fill(&mut out[lexed.tokens[from].start..to], b' ');
            Some(last)
        }
        b"decltype" | b"__typeof__" | b"typeof" => {
            let close = lexed.arguments(index + 1)?;
            fill(&mut out[start..ends(close)], b' ');
            out[start..start + 5].copy_from_slice(b"Dcl_t");
            Some(close)
        }
        b"alignas" | b"__attribute__" | b"__declspec" => {
            let close = lexed.arguments(index + 1)?;
            fill(&mut out[start..ends(close)], b' ');
            Some(close)
        }
        b"noexcept"
            if matches!(
                before,
                b")" | b"const" | b"&" | b"override" | b"final" | b"volatile" | b"mutable"
            ) =>
        {
            let close = lexed.arguments(index + 1).unwrap_or(index);
            fill(&mut out[start..ends(close)], b' ');
            Some(close)
        }
        b"typename" => {
            // One word with the name after it, so that an expression begins
            // where it does.
            let gap = lexed.tokens.get(index + 1).map_or(end, |next| next.start);
            let named = lexed.is_word(index + 1) || next == b":";
            let blank = lexed.bytes[end..gap].iter().all(|byte| *byte == b' ');
            if named && gap > end && blank {
                fill(&mut out[end..gap], b'_');
            } else {
                fill(&mut out[start..end], b' ');
            }
            None
        }
        word @ (b"unsigned" | b"signed" | b"int" | b"char" | b"bool" | b"long" | b"short"
        | b"double" | b"float") => {
            // `int(x)` is a call to the grammar once `int` is a name.
            let of_a_value = index > 0
                && next == b"("
                && !matches!(lexed.text(index + 2), b"*" | b"&")
                && before != b"<"
                && (before == b"return" || !lexed.is_word(index - 1));
            if of_a_value {
                out[start] = word[0].to_ascii_uppercase();
            }
            None
        }
        b"operator" if matches!(before, b"." | b">" | b"return" | b"=" | b"(" | b"," | b"!") => {
            // An operator called by its name.
            let from = index + if next == b"(" { 3 } else { 1 };
            let mark = |index: &usize| {
                let token = lexed.tokens.get(*index);
                token.is_some_and(|token| token.kind == TokenKind::Mark)
                    && !matches!(lexed.text(*index), b"(")
            };
            let open = (from..index + 6)
                .find(|index| !mark(index))
                .unwrap_or(index + 6);
            if !matches!(lexed.text(open), b"(" | b"<") {
                return None;
            }
            fill(&mut out[end..lexed.tokens[open].start], b'_');
            Some(open)
        }
        b"enum" => {
            let name = (index + 1..)
                .take_while(|index| lexed.is_word(*index))
                .count();
            let colon = index + 1 + name;
            if lexed.text(colon) != b":" || lexed.text(colon + 1) == b":" {
                return None;
            }
            let mut rest = colon..lexed.tokens.len();
            let body = rest.find(|index| matches!(lexed.text(*index), b"{" | b";"))?;
            let to = lexed.tokens[body].start;
            fill(&mut out[lexed.tokens[colon].start..to], b' ');
            None
        }
        b"max" | b"min" if next == b")" && lexed.text(index + 2) == b"(" => {
            // `(std::numeric_limits<T>::max)()` reads as `(xxxxx)()`.
            let open = opening(lexed, index + 1)?;
            fill(&mut out[lexed.tokens[open + 1].start..end], b'x');
            None
        }
        b"new" => {
            // The grammar knows no array of pointers: `new T*[n]`.
            let of_the_name = |index: &usize| lexed.is_word(*index) || lexed.text(*index) == b":";
            let stars = index + 1 + (index + 1..).take_while(of_the_name).count();
            let count = (stars..)
                .take_while(|index| lexed.text(*index) == b"*")
                .count();
            if count > 0 && lexed.text(stars + count) == b"[" {
                let last = stars + count - 1;
                fill(&mut out[lexed.tokens[stars].start..ends(last)], b' ');
            }
            None
        }
        b"=" if next == b"{"
            && lexed.text(index + 2) == b"}"
            && matches!(lexed.text(index + 3), b")" | b",") =>
        {
            // A default argument the grammar does not know.
            fill(&mut out[start..ends(index + 2)], b' ');
            Some(index + 2)
        }
        // An attribute: `[[nodiscard]]`, not a lambda in an index.
        b"[" if next == b"["
            && lexed.tokens[index + 1].start == end
            && lexed.is_word(index + 2) =>
        {
            let close = lexed.closing(index)?;
            let last = lexed.tokens[close];
            let inner = lexed.tokens[close - 1];
            if lexed.text(close - 1) != b"]" || inner.end != last.start {
                return None;
            }
            fill(&mut out[start..last.end], b' ');
            Some(close)
        }
        _ => None,
    }
}

/// `a < b && c > d` reads as well as the template `a<b && c>` and then `d`,
/// and a grammar cannot tell. Where the names or what follows show that it is
/// a comparison, its `>` becomes a second `<`, which reads one way only.
fn comparisons(lexed: &Lexed, out: &mut [u8]) {
    let (templates, variables) = declared(lexed);
    for index in 0..lexed.tokens.len() {
        let name = lexed.text(index);
        if !lexed.is_word(index)
            || lexed.text(index + 1) != b"<"
            || matches!(name, b"template" | b"operator")
            || templates.contains(name)
        {
            continue;
        }
        let after = |index: usize| lexed.bytes.get(lexed.tokens[index].end);
        // `<=` and `<<`.
        if matches!(after(index + 1), Some(b'=' | b'<')) {
            continue;
        }
        let Some(close) = closing_angle(lexed, index + 1) else {
            continue;
        };
        if matches!(after(close), Some(b'=' | b'>')) || !is_logical(lexed, index + 2, close) {
            continue;
        }
        let member = lexed.before(index) == b"."
            || lexed.before(index) == b">" && lexed.text(index.wrapping_sub(2)) == b"-";
        let next = lexed.tokens.get(close + 1).map(|token| token.kind);
        let operand = matches!(
            next,
            Some(TokenKind::Number | TokenKind::Text | TokenKind::Character)
        ) || matches!(lexed.text(close + 1), b"-" | b"+" | b"!" | b"~");
        if member || operand || lexed.text(close - 1) == name || variables.contains(name) {
            out[lexed.tokens[close].start] = b'<';
        }
    }
}

/// Whether `&&` or `||` is between two tokens, outside of brackets.
fn is_logical(lexed: &Lexed, from: usize, to: usize) -> bool {
    let mut depth = 0;
    (from..to).any(|index| {
        let text = lexed.text(index);
        depth += i32::from(matches!(text, b"(" | b"[" | b"{"));
        depth -= i32::from(matches!(text, b")" | b"]" | b"}"));
        depth == 0
            && matches!(text, b"&" | b"|")
            && lexed.text(index + 1) == text
            && lexed.tokens[index].end == lexed.tokens[index + 1].start
    })
}

/// The templates and the variables a file declares, by name.
fn declared<'a>(lexed: &Lexed<'a>) -> (BTreeSet<&'a [u8]>, BTreeSet<&'a [u8]>) {
    let mut templates = BTreeSet::new();
    let mut variables = BTreeSet::new();
    for index in 0..lexed.tokens.len() {
        let next = lexed.text(index + 1);
        let before = lexed.before(index);
        if lexed.text(index) == b"template" && next == b"<" {
            let Some(close) = closing_angle(lexed, index + 1) else {
                continue;
            };
            // Its name is after `class`, or else right before one of these.
            let class = matches!(lexed.text(close + 1), b"class" | b"struct" | b"union");
            let ends = |index: &usize| match lexed.text(*index) {
                b"(" | b";" | b"{" | b"=" => true,
                b":" | b"<" => class,
                _ => false,
            };
            let end = (close + 1..lexed.tokens.len()).find(ends);
            let end = end.unwrap_or(lexed.tokens.len());
            let name = (close + 1..end).rfind(|index| lexed.is_word(*index));
            templates.extend(name.map(|name| lexed.text(name)));
        } else if lexed.is_word(index)
            && matches!(next, b"=" | b";" | b"," | b")" | b"[")
            && index > 0
            && (matches!(before, b"*" | b"&" | b">")
                || lexed.is_word(index - 1) && !NOT_TYPES.contains(&before))
        {
            variables.insert(lexed.text(index));
        }
    }
    (templates, variables)
}

/// `sizeof(T) - 1` also reads as the size of `(T)-1`: the call becomes one
/// word.
fn sizes(lexed: &Lexed, out: &mut [u8]) {
    for index in 0..lexed.tokens.len() {
        if lexed.text(index) != b"sizeof" || lexed.text(index + 1) != b"(" {
            continue;
        }
        let of_a_type =
            |index: &usize| lexed.is_word(*index) || matches!(lexed.text(*index), b":" | b"*");
        let close = index + 2 + (index + 2..).take_while(of_a_type).count();
        if close > index + 2
            && lexed.text(close) == b")"
            && matches!(lexed.text(close + 1), b"-" | b"+" | b"*" | b"&")
        {
            let call = &mut out[lexed.tokens[index].end..lexed.tokens[close].end];
            let marks = call.iter_mut().filter(|byte| !is_of_a_word(**byte));
            marks
                .filter(|byte| !matches!(byte, b'\n' | b'\r'))
                .for_each(|byte| *byte = b'_');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn macros(source: &str) -> Macros {
        let mut macros = Macros::default();
        macros.collect(source.as_bytes());
        macros.classify();
        macros
    }

    fn masked(definitions: &str, source: &str) -> Masked {
        macros(definitions).mask(source.as_bytes())
    }

    fn text(definitions: &str, source: &str) -> String {
        String::from_utf8(masked(definitions, source).text).unwrap()
    }

    #[test]
    fn a_macro_reads_as_what_it_stands_for() {
        use Class::{Argument, Blank, Code, Loop, Parameter, Word};
        for (definition, class) in [
            ("#define A", Blank),
            ("#define A /* nothing */", Blank),
            ("#define A(x)", Blank),
            ("#define A inline const", Blank),
            ("#define A __attribute__((unused)) static", Blank),
            ("#define A [[nodiscard]] inline", Blank),
            ("#define A [[", Code),
            ("#define A extern \"C\"", Blank),
            ("#define A \"C\"", Code),
            ("#define A x \"C\"", Code),
            ("#define A extern \"C\" {", Blank),
            ("#define A }", Blank),
            ("#define A namespace a { inline namespace b {", Blank),
            ("#define A namespace a { int b; }", Code),
            ("#define A namespace a { int b;", Code),
            ("#define A , int", Blank),
            ("#define A(x) , int", Code),
            ("#define A try", Word(b"try")),
            ("#define A else", Word(b"else")),
            ("#define A public", Word(b"private")),
            ("#define A(x) catch (x)", Word(b"catch")),
            ("#define A catch (x)", Code),
            ("#define A catch (...) { b(); }", Word(CAUGHT)),
            (
                "#define A(x) catch (T &) { b(x); } catch (...) {}",
                Word(CAUGHT),
            ),
            ("#define A &", Word(b"&")),
            ("#define A &&", Word(b"&")),
            ("#define A(x) &&", Code),
            ("#define A template <class T>", Word(b"template<>")),
            ("#define A(x) template <class x>", Code),
            ("#define A if constexpr", Word(b"if constexpr")),
            ("#define A if", Word(b"if constexpr")),
            ("#define A if constexpr (x)", Word(b"if constexpr(0)")),
            ("#define A(x) if (x)", Word(b"if constexpr")),
            (
                "#define A(...) if constexpr (__VA_ARGS__)",
                Word(b"if constexpr"),
            ),
            ("#define A(x) if (y)", Code),
            ("#define A(x) if", Code),
            ("#define A(x) const x", Argument),
            ("#define A(x...) __declspec(dllexport) x", Argument),
            ("#define A(x) (x)", Code),
            ("#define A(x) for (x : y)", Loop),
            ("#define A(x) while (x)", Loop),
            ("#define A(x) while (x) { y(); }", Code),
            ("#define A(x) class = enable<x>", Code),
            ("#define A(x) enable<x> = 0", Parameter),
            ("#define A(x) x = 0;", Blank),
            ("#define A(x) int x; y = 0", Blank),
            ("#define A(x) int x() { }", Blank),
            ("#define A(x) do { x(); } while (0)", Code),
            ("#define A(x) { x(); }", Code),
            ("#define A(x) return x;", Code),
            ("#define A 1", Code),
        ] {
            let macros = macros(definition);
            let function = definition.starts_with("#define A(");
            assert_eq!(macros.class(b"A"), Some((class, function)), "{definition}");
        }
        for neither in ["#define", "#definex A", "#undef A", "#define A(x", "#if A"] {
            assert!(macros(neither).definitions.is_empty(), "{neither}");
        }
    }

    #[test]
    fn a_macro_made_of_others_is_what_they_are() {
        let macros = macros(
            "#define DLL __declspec(dllexport)\n#define API DLL inline\n#define KEEP(x) x\n\
             #define TYPE(x) API KEEP(const x)\n#define NOTHING(x)\n#define BOTH NOTHING(1) DLL\n\
             #define BARE NOTHING DLL\n#define BEGIN do {\n#define END } while (0)\n\
             #define ERR(x) BEGIN bad(x); return; END\n#define SELF SELF\n",
        );
        for (name, class) in [
            (&b"ERR"[..], Class::Code),
            (b"SELF", Class::Code),
            (b"DLL", Class::Blank),
            (b"API", Class::Blank),
            (b"KEEP", Class::Argument),
            (b"TYPE", Class::Argument),
            (b"BOTH", Class::Blank),
            (b"BARE", Class::Blank),
        ] {
            assert_eq!(macros.class(name).unwrap().0, class);
        }
    }

    #[test]
    fn a_macro_defined_twice_is_what_both_are() {
        for (definitions, class) in [
            ("#define A\n#define A inline", Class::Blank),
            ("#define A\n#define A 1", Class::Code),
            ("#define A inline\n#define A 1", Class::Code),
            ("#define A(x) x\n#define A(x) inline", Class::Argument),
            ("#define A if (true)\n#define A try", Class::Word(b"try")),
        ] {
            let macros = macros(definitions);
            assert_eq!(macros.class(b"A").unwrap().0, class, "{definitions}");
        }
    }

    #[test]
    fn macros_are_put_over_where_they_are_used() {
        for (definitions, source, masked) in [
            ("#define API inline", "API int f();", "    int f();"),
            (
                "#define OPT(x)",
                "int f() OPT(noexcept) {}",
                "int f()               {}",
            ),
            // One that takes arguments and has none is not used.
            ("#define OPT(x)", "int OPT = 1;", "int OPT = 1;"),
            ("#define OPT(x)", "int OPT(", "int OPT("),
            (
                "#define PUBLIC(t) const t",
                "PUBLIC(int) f();",
                "       int  f();",
            ),
            ("#define MY_TRY try", "MY_TRY {}", "try    {}"),
            // Too short to read as anything.
            ("#define T try", "T {}", "T {}"),
            ("#define PUBLIC public", "PUBLIC: int a;", "PUBLIC: int a;"),
            (
                "#define MY_PUBLIC public",
                "MY_PUBLIC: int a;",
                "private  : int a;",
            ),
            (
                "#define MY_PUBLIC public",
                "class A : MY_PUBLIC B {};",
                "class A : MY_PUBLIC B {};",
            ),
            (
                "#define EACH(x, l) for (x : l)",
                "EACH(x, l) f(x);",
                "EACH(x, l) f(x);",
            ),
            (
                "#define FOR_EACH(x, l) for (x : l)",
                "FOR_EACH(x, l) f(x);",
                "while   (1   ) f(x);",
            ),
            (
                "#define FOREVER() while (1)",
                "FOREVER() f(x);",
                "while  () f(x);",
            ),
            (
                "#define ENABLE_IF(x) enable<x> = 0",
                "template <class T, ENABLE_IF(a < b)>",
                "template <                         >",
            ),
            ("#define KB *(1 << 10)", "x = 128 KB;", "x = 128000;"),
            ("#define KB *(1 << 10)", "x = n\n KB;", "x = n\n___;"),
            ("#define KB *(1 << 10)", "return KB;", "return KB;"),
            ("#define KB *(1 << 10)", "(KB);", "(KB);"),
            ("#define KB *(1 << 10)", "KB;", "KB;"),
            ("#define SUM a + b", "x = SUM;", "x = SUM;"),
            ("#define KB *(1 << 10)", "x = 0x1F KB;", "x = 0x1F000;"),
            ("#define KB *(1 << 10)", "x = 0X1F KB;", "x = 0X1F000;"),
            ("#define KB *(1 << 10)", "x = 1.5 KB;", "x = 1.5000;"),
            (
                "#define FALLTHROUGH (void)0",
                "a; FALLTHROUGH;",
                "a;            ;",
            ),
            ("", "if likely(x) {}", "if       (x) {}"),
            ("", "while likely(x) {}", "while       (x) {}"),
            ("", "if constexpr (x) {}", "if constexpr (x) {}"),
            ("", "if (x) {}", "if (x) {}"),
            ("", "if likely {}", "if likely {}"),
            ("", "likely(x) {}", "likely(x) {}"),
            ("", "_Atomic(int) *p;", "        int  *p;"),
            ("", "_Atomic int p;", "_Atomic int p;"),
            (
                "#define CATCH_ALL_OF_THEM catch (...) { b(); }",
                "try {} CATCH_ALL_OF_THEM",
                "try {} catch(...){}     ",
            ),
            (
                "#define ALL catch (...) { b(); }",
                "try {} ALL",
                "try {} ALL",
            ),
        ] {
            assert_eq!(text(definitions, source), masked, "{source}");
        }
        let frozen = |definitions, source| masked(definitions, source).whole;
        assert_eq!(frozen("#define ANY a || b", "x = ANY;"), [(4, 7)]);
        assert_eq!(frozen("#define ANY(a) -a || 1", "x = ANY(2);"), [(4, 10)]);
        assert_eq!(frozen("#define SUM a + b", "x = SUM;"), []);
        assert_eq!(frozen("#define ANY (a || b)[c || d]", "x = ANY;"), []);
        assert_eq!(frozen("#define ANY a || b;", "x = ANY;"), []);
        assert_eq!(
            frozen("#define P(t) const t", "P(int) f();"),
            [(0, 2), (5, 6)]
        );
        assert_eq!(
            frozen("#define FOR_EACH(x) for (x)", "FOR_EACH(x) f();"),
            [(0, 11)]
        );
    }

    #[test]
    fn the_preprocessors_lines_are_blank_and_its_branches_stay_where_whole() {
        for (source, masked, unread) in [
            ("#include <a>\nint b;", "            \nint b;", 0),
            (
                "#if A\nint a;\n#else\nint b;\n#endif\n",
                "     \nint a;\n     \nint b;\n      \n",
                0,
            ),
            // The second would open the function's body again.
            (
                "#ifdef A\nint f() {\n#else\nint g() {\n#endif\n}",
                "        \nint f() {\n     \n         \n      \n}",
                1,
            ),
            (
                "#ifdef A\n}\n#elif B\n}\n#endif\n",
                "        \n}\n       \n \n      \n",
                1,
            ),
            // What an `if` holds.
            (
                "if (a)\n#if A\nb();\n#else\nc();\n#endif",
                "if (a)\n     \nb();\n     \n    \n      ",
                1,
            ),
            (
                "if (a)\n#if A\nb();\n#endif",
                "if (a)\n     \nb();\n      ",
                0,
            ),
            (
                "f(a,\n#if A\nb,\n#endif\nc);",
                "f(a,\n     \nb,\n      \nc);",
                0,
            ),
            (
                "a = b[c,\n#if A\nd\n#endif\n];",
                "a = b[c,\n     \nd\n      \n];",
                0,
            ),
            (
                "f(a)[b] +\n#if A\nc\n#endif\n;",
                "f(a)[b] +\n     \nc\n      \n;",
                0,
            ),
            ("a +\n#if A\nb\n#endif\n;", "a +\n     \nb\n      \n;", 0),
            // A macro that is nothing ends nothing.
            ("a; API\n#if A\nb;\n#endif", "a;    \n     \nb;\n      ", 0),
            (
                "a; OPT(1)\n#if A\nb;\n#endif",
                "a;       \n     \nb;\n      ",
                0,
            ),
            (") \n#if A\nb;\n#endif", ") \n     \nb;\n      ", 0),
            (
                "a\n#endif\n#else\n#elifdef A",
                "a\n      \n     \n          ",
                0,
            ),
            (
                "#pragma once\n#if A\n#if B\n#endif\n#endif",
                "            \n     \n     \n      \n      ",
                0,
            ),
        ] {
            let read = super::tests::masked("#define API inline\n#define OPT(x)", source);
            let text = String::from_utf8(read.text).unwrap();
            assert_eq!(text, masked, "{source}");
            assert_eq!(read.unread.len(), unread, "{source}");
        }
    }

    #[test]
    fn only_the_newline_after_the_choice_closes_the_range() {
        let source = "for (int a : b)\n#if A\ng();\n#else\nh();\n#endif\n}\n";
        let read = masked("", source);
        let stops = (0..=source.len())
            .filter(|&end| read.closes_range(source.as_bytes(), end))
            .collect::<Vec<_>>();
        assert_eq!(stops, [source.len() - 2]);
        assert!(read.unread.is_empty());
    }

    #[test]
    fn only_a_complete_choice_of_single_range_bodies_can_be_grouped() {
        for source in [
            ")\n#if A\ng();\n#else\nh();\n#endif\n",
            "for (int n = x ? 1 : 0; n; --n)\n#if A\ng();\n#else\nh();\n#endif\n",
            "for (int a : b)/* next */\n#if A\ng();\n#else\nh();\n#endif\n",
            "for (int a : b)\n#if A\n{ g(); }\n#else\nh();\n#endif\n",
            "for (int a : b)\n#if A\n(*a)();\n#else\nh();\n#endif\n",
            "for (int a : b)\n#if A\ng(\n#if X\na\n#endif\n);\n#else\nh();\n#endif\n",
            "for (;;)\n#if A\ng();\n#else\nh();\n#endif\n",
            "for (int a : b)\n#if A\ng(); k();\n#else\nh();\n#endif\n",
            "for (int a : b)\n#if A\ng();\n#else\n#endif\n",
            "for (int a : b)\n#if A\ng();\n#elif B\nh();\n#endif\n",
            "for (int a : b)\n#if A\ng();\n#else\nDO_MORE(a);\n#endif\n",
            "for (int a : b)\n#if A\ng();\n#else\nif (a) h();\n#endif\n",
            "for (int a : b)\n#if A\ng();\n#else\nh();\n#endif",
        ] {
            let read = masked("", source);
            assert_eq!(read.unread.len(), 1, "{source}");
            for (at, &byte) in read.text.iter().enumerate() {
                if byte == b'{' {
                    assert_eq!(source.as_bytes()[at], byte, "{source}");
                }
            }
        }
    }

    #[test]
    fn what_only_the_type_system_reads_is_blank() {
        for (source, masked) in [
            (
                "template <class T, int N> f();",
                "template <              > f();",
            ),
            ("template <a = (b > c)> f();", "template <           > f();"),
            ("template <a->b> f();", "template <    > f();"),
            ("template <a>=b> f();", "template <    > f();"),
            ("template <a >= b> f();", "template <  >= b> f();"),
            ("template <a <= b> f();", "template <      > f();"),
            ("template <a; b>", "template <a; b>"),
            ("template <(a", "template <(a"),
            ("template <a", "template <a"),
            ("a.template f<b>();", "a.         f<b>();"),
            ("template class A<int>;", "                     ;"),
            (
                "extern template class A<int>;",
                "                            ;",
            ),
            ("template class A {}", "template class A {}"),
            ("template class A", "template class A"),
            ("decltype(a + b) c;", "Dcl_t           c;"),
            ("decltype", "decltype"),
            ("alignas(8) int a;", "           int a;"),
            ("alignas", "alignas"),
            ("f() noexcept(true) {}", "f()                {}"),
            ("f() const noexcept {}", "f() const          {}"),
            ("a = noexcept(b);", "a = noexcept(b);"),
            ("typename T::a b;", "typename_T::a b;"),
            ("typename ::a b;", "typename_::a b;"),
            ("typename\nT::a b;", "        \nT::a b;"),
            ("typename ...", "         ..."),
            ("typename", "        "),
            ("typename::a b;", "        ::a b;"),
            ("template <a<b> > f();", "template <     > f();"),
            ("(max);", "(max);"),
            ("(a::max) + 1;", "(a::max) + 1;"),
            ("min)(", "min)("),
            ("a = int(b);", "a = Int(b);"),
            ("return int(b);", "return Int(b);"),
            ("int(b);", "int(b);"),
            ("a = int(*b)(c);", "a = int(*b)(c);"),
            ("f<int(b)>", "f<int(b)>"),
            ("unsigned int(b);", "unsigned int(b);"),
            ("a = int;", "a = int;"),
            ("a.operator()(b);", "a.operator__(b);"),
            ("a.operator+(b);", "a.operator_(b);"),
            ("a.operator bool();", "a.operator bool();"),
            ("a.operator+ + + + + + b;", "a.operator+ + + + + + b;"),
            ("enum class a : int { b };", "enum class a       { b };"),
            ("enum a::b c;", "enum a::b c;"),
            ("enum a { b };", "enum a { b };"),
            ("enum a : int", "enum a : int"),
            ("(limits<T>::max)();", "(xxxxxxxxxxxxxx)();"),
            ("max)(", "max)("),
            ("max();", "max();"),
            ("new T*[n];", "new T [n];"),
            ("new a::T**[n];", "new a::T  [n];"),
            ("new T[n];", "new T[n];"),
            ("new T*(n);", "new T*(n);"),
            ("f(int a = {}, b);", "f(int a     , b);"),
            ("f(int a = {});", "f(int a     );"),
            ("a = {};", "a = {};"),
            ("a = {b};", "a = {b};"),
            ("[[nodiscard]] int f();", "              int f();"),
            ("a[[b] { }];", "a[[b] { }];"),
            ("a[[] { }];", "a[[] { }];"),
            ("a[ [b] ];", "a[ [b] ];"),
            ("[[a", "[[a"),
            ("[[a] ]", "[[a] ]"),
            ("sizeof(T) - 1", "sizeof_T_ - 1"),
            ("sizeof(a::T *) * 2", "sizeof_a__T___ * 2"),
            ("sizeof(T\n) * 2", "sizeof_T\n_ * 2"),
            ("sizeof(T) / 2", "sizeof(T) / 2"),
            ("sizeof() + 2", "sizeof() + 2"),
            ("sizeof(a + b) + 2", "sizeof(a + b) + 2"),
            ("sizeof a", "sizeof a"),
        ] {
            assert_eq!(text("", source), masked, "{source}");
        }
    }

    #[test]
    fn a_comparison_is_no_template() {
        for (source, compares) in [
            ("a < b && c > 1", true),
            ("a < b && c > \"d\"", true),
            ("a < b || c > -d", true),
            ("x.a < b && c > d", true),
            ("x->a < b && c > d", true),
            ("x > a < b && c > d", false),
            ("a < b && a > d", true),
            ("int a; a < b && c > d", true),
            ("T *a = 1; a < b && c > d", true),
            ("return a; a < b && c > d", false),
            ("a < b && c > d", false),
            ("a < b & & c > 1", false),
            ("a < (b && c) > 1", false),
            ("a < b, c > 1", false),
            ("a <= b && c > 1", false),
            ("a << b && c > 1", false),
            ("a < b && c >= 1", false),
            ("a < b && c >> 1", false),
            ("a < b && c", false),
            ("1 < b && c > 1", false),
            ("a + b && c > 1", false),
            ("template <class T> struct a; a < b && c > 1", false),
            ("template <class T> T a(T b); a < b && c > 1", false),
            (
                "template <class T> struct a<T> : c {}; a < b && c > 1",
                false,
            ),
            ("template <class T", false),
            ("template <class T> a", false),
        ] {
            let masked = text("", source);
            let changed = masked
                .bytes()
                .zip(source.bytes())
                .filter(|(now, was)| (*now, *was) == (b'<', b'>'));
            assert_eq!(changed.count(), usize::from(compares), "{source}: {masked}");
        }
    }

    #[test]
    fn a_macro_may_leave_what_it_is_in() {
        let macros = macros(
            "#define FAIL return -1;\n#define CHECK(x) if (x) FAIL\n#define ADD(x) (x + 1)\n\
             #define ONCE(x) do { x; } while (0)\n#define SEMI(x) x;\n#define SEMI(x) { x }\n\
             #define NONE(x)\n",
        );
        for (text, leaves) in [
            ("CHECK(a)", true),
            ("a = FAIL", true),
            ("ADD(a)", false),
            ("f(a)", false),
            ("MY_ASSERT(a)", true),
            ("MY_ASSERT", false),
            ("UINT64_C(1)", false),
            ("ABCD(1)", false),
            ("My_ASSERT(1)", false),
        ] {
            assert_eq!(
                !macros.leaving(&Lexed::of(text.as_bytes())).is_empty(),
                leaves,
                "{text}"
            );
        }
        for (text, ends) in [
            ("SEMI(a)", true),
            ("f(); SEMI((a))", true),
            ("SEMI(a) f", false),
            ("ADD(SEMI(a))", false),
            ("ONCE(a)", false),
            ("NONE(a)", false),
            ("", false),
        ] {
            assert_eq!(macros.ends_a_statement(text.as_bytes()), ends, "{text}");
        }
    }

    #[test]
    fn a_condition_may_end_in_a_macro() {
        for (definition, weak) in [
            ("#define A a && b", true),
            ("#define A a || b", true),
            ("#define A a ? b : c", true),
            ("#define A a = b", true),
            ("#define A a == b", false),
            ("#define A a != b", false),
            ("#define A a & b", false),
            ("#define A a & & b", false),
            ("#define A (a && b)", false),
            ("#define A (a && b) + c[1 || 0]", false),
            ("#define A a &b", false),
            ("#define A a.b", false),
            ("#define A a + b &", false),
        ] {
            let read = masked(definition, "x = A;");
            assert_eq!(!read.whole.is_empty(), weak, "{definition}");
        }
    }

    #[test]
    fn a_macro_calls_and_falls_through() {
        let macros = macros(
            "#define DONE do { if (x) exit(1); } while (0)\n#define ALL DONE\n#define SIZE sizeof(x)\n\
             #define NEXT __attribute__((fallthrough))\n",
        );
        assert!(
            !macros.calling(&Lexed::of(b"a = DONE")).is_empty()
                && !macros.calling(&Lexed::of(b"ALL")).is_empty()
        );
        assert!(macros.calling(&Lexed::of(b"SIZE + exit(1)")).is_empty());
        for (name, falls) in [
            (&b"NEXT"[..], true),
            (b"Q_FALL_THROUGH", true),
            (b"fallthrough", true),
            (b"DONE", false),
        ] {
            assert_eq!(macros.falls_through(name), falls);
        }
        assert!(
            macros.is_a_macro(b"DONE") && macros.is_a_macro(b"MY_X") && !macros.is_a_macro(b"f")
        );
    }

    #[test]
    fn a_macro_may_hold_a_label() {
        let macros = macros(
            "#define SEP(i) at_##i: if (a) goto end;\n#define TWICE(x) x(1) x(2)\n\
             #define PICK(a) ((a) ? 1 : 2)\n#define SCOPED(a) A::B(a)\n#define FAIL() assert(0)\n",
        );
        for (text, expected) in [
            ("SEP(1)", true),
            ("TWICE(SEP);", true),
            ("PICK(1);", false),
            ("SCOPED(1);", false),
            ("FAIL();", false),
            ("other(1);", false),
        ] {
            assert_eq!(macros.may_hold_a_label(text.as_bytes()), expected, "{text}");
        }
    }

    #[test]
    fn a_macro_keeps_the_text_it_is_given() {
        let macros = macros(
            "#define SHOW(x) print(#x, x)\n#define TELL(x) SHOW(x)\n#define JOIN(x) a##x\n\
             #define EMPTY(x)\n#define STRING(x) #x\n#define NAMED(x) #y\n\
             #define SIZED(x) static const char failed[(x) ? 1 : -1]\n\
             #define TAKEN(x) y = a[x]\n#define RETURNED(x) return a[x]\n\
             #define CALLED(x) a b()[x]\n#define FIXED(x) char a[1]\n#define CUT(x) char a[x\n\
             #define ONLY(x) static_assert(x, a)\n\
             #define IS_CONST constexpr inline\n#define VALUE constexpr int a = 1;\n",
        );
        for (name, keeps) in [
            (&b"SHOW"[..], true),
            (b"TELL", true),
            (b"JOIN", false),
            (b"EMPTY", false),
            (b"STRING", true),
            (b"NAMED", false),
            (b"SIZED", true),
            (b"TAKEN", false),
            (b"RETURNED", false),
            (b"CALLED", false),
            (b"FIXED", false),
            (b"CUT", false),
            (b"assert", true),
            (b"static_assert", true),
            (b"MY_CHECK", true),
            (b"MY_CHECK_2", true),
            (b"ONLY", true),
            (b"check", false),
        ] {
            assert_eq!(macros.keeps_text(name), keeps);
        }
        for (text, constant) in [
            ("constexpr int a", true),
            ("IS_CONST int a", true),
            ("VALUE int a", false),
            ("const int a", false),
        ] {
            assert_eq!(macros.is_constant(text.as_bytes()), constant, "{text}");
        }
    }

    #[test]
    fn a_macro_may_leave_out_what_it_is_given() {
        let macros = macros(
            "#define DEBUG_ONLY(x)\n#define DEBUG_ONLY(x) x\n#define KEEP(x) x\n#define KEEP x\n\
             #define NONE(x)\n#define CODE(x) (x)\n#define BARE\n#define BARE(x) x\n",
        );
        for (text, left) in [
            ("DEBUG_ONLY(a = 1;)", vec![(11, 17)]),
            ("DEBUG_ONLY", vec![]),
            ("KEEP(a)", vec![]),
            ("BARE(a)", vec![]),
            ("NONE(a) CODE(a) other(a)", vec![]),
        ] {
            assert_eq!(macros.left_out(&Lexed::of(text.as_bytes())), left, "{text}");
        }
    }

    #[test]
    fn brackets_are_found_from_inside_and_out() {
        assert_eq!(joined(b""), b"");
        assert_eq!(joined(b"a\\\nb\\\r\nc"), b"a b c");
        assert_eq!(closing_angle(&Lexed::of(b""), 0), None);
        for (text, inside) in [
            ("f(a", true),
            ("a[(b) c", true),
            ("f(a); b", false),
            ("a", false),
            ("{ a", false),
        ] {
            let lexed = Lexed::of(text.as_bytes());
            assert_eq!(
                is_in_brackets(&lexed, lexed.tokens.len() - 1),
                inside,
                "{text}"
            );
        }
    }
}
