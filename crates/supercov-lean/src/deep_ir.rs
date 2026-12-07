//! The deep IR of a generated module (`lean/JsLean/Deep/IR.lean`'s `Module` in its binary
//! encoding), read from the module's generated Lean.
//!
//! The generated text is parsed by the rules Lean's own parser applies to the subset the
//! translator emits (precedences, `do` layout by column, nested actions), and each definition is
//! turned into IR the way the evaluator gives it the meaning Lean elaborates: locals become slots
//! numbered per definition, library calls become `Op`s (folded on literals), calls of the
//! module's own definitions become `call`s, and the `functions`/`exports`/`tdz`/… tables become
//! the module's tables. `module_lean` prints the same IR as a Lean term (for proofs, which read a
//! term rather than a file).

use std::collections::HashMap;
use std::fmt::Write as _;

/// The library functions generated code calls, in `Op.all` order (the index is the encoding).
const OPS: &[&str] = &[
    "cellGet",
    "cellSet",
    "cellNew",
    "cellNewTDZ",
    "resolveExt",
    "newObject",
    "newArray",
    "newClosure",
    "regexNew",
    "bigintLit",
    "arg",
    "truthy",
    "isNullish",
    "toNum",
    "toStrP",
    "toStr",
    "toKey",
    "strOfString",
    "valStr",
    "valNum",
    "valBool",
    "valExt",
    "valRef",
    "floatOfBits",
    "floatOfNat",
    "builtinGetP",
    "getVP",
    "getPropP",
    "putV",
    "putVP",
    "putVD",
    "callMethodP",
    "callValP",
    "globalCallP",
    "constructP",
    "deleteProp",
    "hasIn",
    "spreadIntoP",
    "objectRestP",
    "iterate",
    "forInKeys",
    "addP",
    "sub",
    "mul",
    "div",
    "rem",
    "expo",
    "bitOr",
    "bitAnd",
    "bitXor",
    "bitNot",
    "shl",
    "sar",
    "shr",
    "seqP",
    "sneP",
    "leqP",
    "lneP",
    "strictEqP",
    "lt",
    "gt",
    "le",
    "ge",
    "typeOfP",
    "typeOfGlobalP",
    "instanceOfP",
    "classDefine",
    "classProto",
    "classMember",
    "defineMethod",
    "defineField",
    "defineAccessor",
    "defineLiteralAccessor",
    "checkThis",
    "allocThis",
    "runFields",
    "superCall",
    "superGet",
    "tick",
    "throwVal",
    "unsup",
    "typeError",
    "throwAbrupt",
    "discard",
    "awaitV",
    "promiseResolve",
    "forAwaitNext",
    "forAwaitItems",
    "moduleAwaits",
    "pureUnit",
    "nadd",
    "nsub",
    "nmul",
    "append",
    "not",
    "neg",
    "beq",
    "bne",
    "idxBang",
    "idxOpt",
    "getD",
    "size",
    "extract",
    "linkD",
    "linkMod",
    "linkBase",
    "push",
    "toFloat",
    "ndiv",
    "mkThrow",
    "privGet",
    "privSet",
    "privDefine",
    "privHas",
    "ctorResult",
    "callVal",
    "globalCall",
    "forAwaitOpen",
    "forAwaitStep",
    "forAwaitClose",
    "iterableOf",
    "agenNew",
    "agenObject",
    "agenIsReturn",
    "agenStart",
    "agenYield",
    "sgenNew",
    "sgenBodyState",
    "sgenArgs",
    "sgenYield",
    "forOfIter",
    "newFunction",
    "negate",
];

/// An `Op` by its index in `OPS`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Op(usize);

fn op(name: &str) -> Op {
    Op(OPS.iter().position(|o| *o == name).expect("an op of OPS"))
}

/// The op a generated-code identifier calls (`Op.ofName`).
fn op_of_name(n: &str) -> Option<Op> {
    let name = match n {
        "Str.ofString" => "strOfString",
        "Val.str" => "valStr",
        "Val.num" => "valNum",
        "Val.bool" => "valBool",
        "Val.ext" => "valExt",
        "Val.ref" => "valRef",
        "Float.ofBits" => "floatOfBits",
        "Float.ofNat" => "floatOfNat",
        "throw" => "throwAbrupt",
        "Array.size" => "size",
        "Array.extract" => "extract",
        "Array.push" => "push",
        "Option.getD" => "getD",
        "cellGet"
        | "cellSet"
        | "cellNew"
        | "cellNewTDZ"
        | "resolveExt"
        | "newObject"
        | "newArray"
        | "newClosure"
        | "regexNew"
        | "bigintLit"
        | "arg"
        | "truthy"
        | "isNullish"
        | "toNum"
        | "toStrP"
        | "toStr"
        | "toKey"
        | "builtinGetP"
        | "getVP"
        | "getPropP"
        | "putV"
        | "putVP"
        | "putVD"
        | "callMethodP"
        | "callValP"
        | "globalCallP"
        | "constructP"
        | "deleteProp"
        | "hasIn"
        | "spreadIntoP"
        | "objectRestP"
        | "iterate"
        | "forInKeys"
        | "addP"
        | "sub"
        | "mul"
        | "div"
        | "rem"
        | "expo"
        | "bitOr"
        | "bitAnd"
        | "bitXor"
        | "bitNot"
        | "shl"
        | "sar"
        | "shr"
        | "seqP"
        | "sneP"
        | "leqP"
        | "lneP"
        | "strictEqP"
        | "lt"
        | "gt"
        | "le"
        | "ge"
        | "typeOfP"
        | "typeOfGlobalP"
        | "instanceOfP"
        | "classDefine"
        | "classProto"
        | "classMember"
        | "defineMethod"
        | "defineField"
        | "defineAccessor"
        | "defineLiteralAccessor"
        | "checkThis"
        | "allocThis"
        | "runFields"
        | "superCall"
        | "superGet"
        | "tick"
        | "throwVal"
        | "unsup"
        | "typeError"
        | "discard"
        | "awaitV"
        | "promiseResolve"
        | "forAwaitNext"
        | "forAwaitItems"
        | "moduleAwaits"
        | "privGet"
        | "privSet"
        | "privDefine"
        | "privHas"
        | "ctorResult"
        | "callVal"
        | "globalCall"
        | "forAwaitOpen"
        | "forAwaitStep"
        | "forAwaitClose"
        | "iterableOf"
        | "agenNew"
        | "agenObject"
        | "agenIsReturn"
        | "agenStart"
        | "agenYield"
        | "sgenNew"
        | "sgenBodyState"
        | "sgenArgs"
        | "sgenYield"
        | "forOfIter"
        | "newFunction"
        | "negate" => n,
        _ => return None,
    };
    Some(op(name))
}

// ---------------------------------------------------------------------------------------------
// The IR

#[derive(Clone, Debug)]
pub enum Val {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Ext(String),
}

#[derive(Clone, Debug)]
pub enum DV {
    Unit,
    Val(Val),
    Bool(bool),
    Num(f64),
    Nat(u64),
    Str(String),
    JStr(String),
    Fuel,
    Arr(Vec<DV>),
    Tup(Box<DV>, Box<DV>),
    Opt(Option<Box<DV>>),
}

#[derive(Clone, Debug)]
pub enum Pat {
    Wild,
    Var(usize),
    Ctor(String, Vec<Pat>),
    Nat(u64),
    Str(String),
}

#[derive(Clone, Debug)]
pub enum Expr {
    Lit(DV),
    Var(usize),
    Op(Op, Vec<Expr>),
    Call(usize, Vec<Expr>),
    Arr(Vec<Expr>),
    Tup(Box<Expr>, Box<Expr>),
    Block(Vec<Stmt>),
    Ite(Box<Expr>, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Matches(Box<Expr>, Pat),
    Mtch(Box<Expr>, Vec<(Pat, Expr)>),
    LiftJS(Box<Expr>),
    Range(Box<Expr>, Box<Expr>),
    LetE(usize, Box<Expr>, Box<Expr>),
    Async(Box<Expr>),
    Agen(Box<Expr>, Box<Expr>),
    Sgen(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Expr(Expr),
    Bind(Option<usize>, Expr),
    Ite(Expr, Vec<Stmt>, Vec<Stmt>),
    ForIn(Option<usize>, Expr, Vec<Stmt>),
    Ret(Expr),
    Brk,
    Cont,
    TryC(Vec<Stmt>, Option<(usize, Vec<Stmt>)>, Option<Vec<Stmt>>),
    Mtch(Expr, Vec<(Pat, Vec<Stmt>)>),
}

pub struct Def {
    pub name: String,
    pub params: usize,
    pub slots: usize,
    pub body: Expr,
}

pub struct Module {
    pub name: String,
    pub defs: Vec<Def>,
    pub fns: Vec<usize>,
    pub arities: Vec<u64>,
    pub tdz: Vec<bool>,
    pub import_names: Vec<String>,
    pub import_canon: Vec<String>,
    pub instantiate: Option<usize>,
    pub body: Option<usize>,
    pub function_value: Vec<(u64, Expr)>,
    pub exports: Vec<(String, bool, u64)>,
    pub functions: Vec<(String, u64, u64)>,
    pub names: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// Tokens

#[derive(Clone, Debug, PartialEq)]
enum Tk {
    Ident(String),
    Num(u64),
    Sci(f64),
    Str(String),
    /// A keyword or symbol.
    Sym(String),
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    tk: Tk,
    line: usize,
    col: usize,
    ws_before: bool,
    /// First token on its line.
    first: bool,
}

const KEYWORDS: &[&str] = &[
    "do",
    "let",
    "mut",
    "if",
    "then",
    "else",
    "for",
    "in",
    "try",
    "catch",
    "finally",
    "match",
    "with",
    "return",
    "break",
    "continue",
    "matches",
    "fun",
    "def",
    "end",
    "namespace",
    "open",
    "import",
    "set_option",
    "theorem",
    "abbrev",
    "instance",
    "structure",
    "partial",
    "private",
    "unsafe",
    "where",
    "deriving",
    "have",
    "unless",
];

const SYMBOLS: &[&str] = &[
    ":=", "<-", "=>", "#[", "++", "&&", "||", "==", "!=", "@[", "←", "⟨", "⟩", "(", ")", "[", "]",
    "{", "}", ",", ";", ":", "+", "-", "*", "/", "!", ".", "|", "<", ">", "=",
];

fn is_id_first(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_id_rest(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\'' || c == '!' || c == '?'
}

fn lex(text: &str) -> Result<Vec<Token>, String> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let (mut i, mut line, mut col) = (0usize, 0usize, 0usize);
    let mut ws = true;
    let mut first = true;
    let adv = |i: &mut usize, line: &mut usize, col: &mut usize, cs: &[char]| {
        if cs[*i] == '\n' {
            *line += 1;
            *col = 0;
        } else {
            *col += 1;
        }
        *i += 1;
    };
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            if c == '\n' {
                first = true;
            }
            ws = true;
            adv(&mut i, &mut line, &mut col, &cs);
            continue;
        }
        if c == '-' && cs.get(i + 1) == Some(&'-') {
            while i < cs.len() && cs[i] != '\n' {
                adv(&mut i, &mut line, &mut col, &cs);
            }
            ws = true;
            continue;
        }
        if c == '/' && cs.get(i + 1) == Some(&'-') {
            let mut depth = 0;
            loop {
                if i >= cs.len() {
                    return Err("unterminated comment".into());
                }
                if cs[i] == '/' && cs.get(i + 1) == Some(&'-') {
                    depth += 1;
                    adv(&mut i, &mut line, &mut col, &cs);
                    adv(&mut i, &mut line, &mut col, &cs);
                } else if cs[i] == '-' && cs.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    adv(&mut i, &mut line, &mut col, &cs);
                    adv(&mut i, &mut line, &mut col, &cs);
                    if depth == 0 {
                        break;
                    }
                } else {
                    adv(&mut i, &mut line, &mut col, &cs);
                }
            }
            ws = true;
            continue;
        }
        let (tl, tc) = (line, col);
        let tk = if is_id_first(c) && (c != '_' || cs.get(i + 1).is_some_and(|&d| is_id_rest(d))) {
            let mut s = String::new();
            loop {
                while i < cs.len() && is_id_rest(cs[i]) {
                    s.push(cs[i]);
                    adv(&mut i, &mut line, &mut col, &cs);
                }
                if i + 1 < cs.len() && cs[i] == '.' && is_id_first(cs[i + 1]) {
                    s.push('.');
                    adv(&mut i, &mut line, &mut col, &cs);
                    continue;
                }
                break;
            }
            if KEYWORDS.contains(&s.as_str()) {
                Tk::Sym(s)
            } else {
                Tk::Ident(s)
            }
        } else if c.is_ascii_digit() {
            let mut s = String::new();
            while i < cs.len() && cs[i].is_ascii_digit() {
                s.push(cs[i]);
                adv(&mut i, &mut line, &mut col, &cs);
            }
            let mut sci = false;
            if i + 1 < cs.len() && cs[i] == '.' && cs[i + 1].is_ascii_digit() {
                sci = true;
                s.push('.');
                adv(&mut i, &mut line, &mut col, &cs);
                while i < cs.len() && cs[i].is_ascii_digit() {
                    s.push(cs[i]);
                    adv(&mut i, &mut line, &mut col, &cs);
                }
            }
            if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
                let mut j = i + 1;
                if j < cs.len() && (cs[j] == '-' || cs[j] == '+') {
                    j += 1;
                }
                if j < cs.len() && cs[j].is_ascii_digit() {
                    sci = true;
                    while i < j {
                        s.push(cs[i]);
                        adv(&mut i, &mut line, &mut col, &cs);
                    }
                    while i < cs.len() && cs[i].is_ascii_digit() {
                        s.push(cs[i]);
                        adv(&mut i, &mut line, &mut col, &cs);
                    }
                }
            }
            if sci {
                Tk::Sci(s.parse().map_err(|_| format!("number {s}"))?)
            } else {
                Tk::Num(s.parse().map_err(|_| format!("number {s} out of range"))?)
            }
        } else if c == '"' {
            adv(&mut i, &mut line, &mut col, &cs);
            let mut s = String::new();
            loop {
                if i >= cs.len() {
                    return Err("unterminated string".into());
                }
                let d = cs[i];
                adv(&mut i, &mut line, &mut col, &cs);
                match d {
                    '"' => break,
                    '\\' => {
                        let e = *cs.get(i).ok_or("unterminated string")?;
                        adv(&mut i, &mut line, &mut col, &cs);
                        match e {
                            '\\' => s.push('\\'),
                            '"' => s.push('"'),
                            '\'' => s.push('\''),
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            'x' | 'u' => {
                                let n = if e == 'x' { 2 } else { 4 };
                                let mut v = 0u32;
                                for _ in 0..n {
                                    let h = cs.get(i).and_then(|h| h.to_digit(16));
                                    let h = h.ok_or("bad escape in a string")?;
                                    v = v * 16 + h;
                                    adv(&mut i, &mut line, &mut col, &cs);
                                }
                                s.push(char::from_u32(v).ok_or("bad escape in a string")?);
                            }
                            '\n' => {
                                // a line continuation: the line break and the next line's indent
                                while i < cs.len() && cs[i].is_whitespace() {
                                    adv(&mut i, &mut line, &mut col, &cs);
                                }
                            }
                            other => return Err(format!("escape \\{other}")),
                        }
                    }
                    d => s.push(d),
                }
            }
            Tk::Str(s)
        } else {
            let rest: String = cs[i..(i + 2).min(cs.len())].iter().collect();
            let sym = SYMBOLS
                .iter()
                .find(|s| rest.starts_with(**s))
                .map(|s| s.to_string())
                .unwrap_or_else(|| c.to_string());
            for _ in 0..sym.chars().count() {
                adv(&mut i, &mut line, &mut col, &cs);
            }
            Tk::Sym(sym)
        };
        out.push(Token {
            tk,
            line: tl,
            col: tc,
            ws_before: ws,
            first,
        });
        ws = false;
        first = false;
    }
    out.push(Token {
        tk: Tk::Eof,
        line,
        col: 0,
        ws_before: true,
        first: true,
    });
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Lean syntax (the subset generated code uses)

#[derive(Clone, Debug)]
enum T {
    Ident(String),
    Num(u64),
    Sci(f64),
    Str(String),
    Hole,
    /// `(a, b, …)`; empty for `()`.
    Tuple(Vec<T>),
    ArrLit(Vec<T>),
    ListLit(Vec<T>),
    Range(Box<T>, Box<T>),
    App(Box<T>, Vec<T>),
    Proj(Box<T>, String),
    DotIdent(String),
    Bin(&'static str, Box<T>, Box<T>),
    Not(Box<T>),
    Neg(Box<T>),
    IdxBang(Box<T>, Box<T>),
    IdxOpt(Box<T>, Box<T>),
    Matches(Box<T>, Vec<T>),
    Ite(Box<T>, Box<T>, Box<T>),
    /// `let x := v; b` (`None` for `_`).
    Let(Option<String>, Box<T>, Box<T>),
    Match(Box<T>, Vec<(Vec<Vec<T>>, T)>),
    Do(Vec<D>),
    Nested(Box<D>),
}

#[derive(Clone, Debug)]
enum D {
    Expr(T),
    Let(Option<String>, T),
    LetArrow(String, Box<D>),
    Reassign(String, T),
    ReassignArrow(String, Box<D>),
    Return(Option<T>),
    Break,
    Continue,
    Nested(Vec<D>),
    If(T, Vec<D>, Option<Vec<D>>),
    For(Option<String>, T, Vec<D>),
    Try(Vec<D>, Option<(String, Vec<D>)>, Option<Vec<D>>),
    Match(T, Vec<(Vec<Vec<T>>, Vec<D>)>),
}

const MAX: u32 = 1024;
const ARG: u32 = 1023;
const LEAD: u32 = 1022;
const MIN: u32 = 10;

struct P<'a> {
    toks: &'a [Token],
    i: usize,
    /// The column `withPosition` saved (`None` inside brackets).
    pos: Option<usize>,
    /// The line `withPosition` saved.
    pos_line: usize,
    no_do: bool,
}

type R<X> = Result<X, String>;

impl<'a> P<'a> {
    fn peek(&self) -> &Token {
        &self.toks[self.i]
    }
    fn peek_at(&self, k: usize) -> &Token {
        &self.toks[(self.i + k).min(self.toks.len() - 1)]
    }
    fn is(&self, s: &str) -> bool {
        matches!(&self.peek().tk, Tk::Sym(x) if x == s)
    }
    fn is_at(&self, k: usize, s: &str) -> bool {
        matches!(&self.peek_at(k).tk, Tk::Sym(x) if x == s)
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.i].clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }
    fn err<X>(&self, what: &str) -> R<X> {
        let t = self.peek();
        Err(format!("{what} at {}:{} ({:?})", t.line + 1, t.col, t.tk))
    }
    fn expect(&mut self, s: &str) -> R<()> {
        if self.is(s) {
            self.bump();
            Ok(())
        } else {
            self.err(&format!("expected `{s}`"))
        }
    }
    fn col_ge(&self) -> bool {
        self.pos.is_none_or(|p| self.peek().col >= p)
    }
    fn col_gt(&self) -> bool {
        self.pos.is_none_or(|p| self.peek().col > p)
    }
    /// `withPosition p`
    fn with_pos<X>(&mut self, f: impl FnOnce(&mut Self) -> R<X>) -> R<X> {
        let saved = (self.pos, self.pos_line);
        self.pos = Some(self.peek().col);
        self.pos_line = self.peek().line;
        let r = f(self);
        (self.pos, self.pos_line) = saved;
        r
    }
    /// `withoutPosition (withoutForbidden p)`, as brackets parse their contents.
    fn bracketed<X>(&mut self, f: impl FnOnce(&mut Self) -> R<X>) -> R<X> {
        let saved = (self.pos, self.no_do);
        self.pos = None;
        self.no_do = false;
        let r = f(self);
        (self.pos, self.no_do) = saved;
        r
    }

    /// Can the next token start a term (of precedence at least `min`)?
    fn starts_term(&self, min: u32) -> bool {
        match &self.peek().tk {
            Tk::Ident(_) | Tk::Num(_) | Tk::Sci(_) | Tk::Str(_) => true,
            Tk::Sym(s) => match s.as_str() {
                "(" | "#[" | "[" | "!" | "_" | "⟨" => true,
                "." => matches!(self.peek_at(1).tk, Tk::Ident(_)) && !self.peek_at(1).ws_before,
                "-" => min <= 75,
                "do" => min <= ARG && !self.no_do,
                "if" => true,
                "match" | "let" => min <= LEAD,
                "←" | "<-" => min <= MIN,
                _ => false,
            },
            Tk::Eof => false,
        }
    }

    fn term(&mut self, min: u32) -> R<T> {
        let (mut lhs, mut lp) = self.leading(min)?;
        loop {
            let t = self.peek().clone();
            let sym = match &t.tk {
                Tk::Sym(s) => s.clone(),
                _ => String::new(),
            };
            if sym == "[" && !t.ws_before && lp >= MAX {
                self.bump();
                let ix = self.bracketed(|p| p.term(0))?;
                self.expect("]")?;
                let bang = self.peek().clone();
                if bang.ws_before {
                    return self.err("an index without `!` or `?`");
                }
                match &bang.tk {
                    Tk::Sym(s) if s == "!" => lhs = T::IdxBang(Box::new(lhs), Box::new(ix)),
                    Tk::Ident(s) if s == "?" => lhs = T::IdxOpt(Box::new(lhs), Box::new(ix)),
                    Tk::Sym(s) if s == "?" => lhs = T::IdxOpt(Box::new(lhs), Box::new(ix)),
                    _ => return self.err("an index without `!` or `?`"),
                }
                self.bump();
                lp = MAX;
                continue;
            }
            if sym == "."
                && !t.ws_before
                && lp >= MAX
                && let Tk::Ident(f) = &self.peek_at(1).tk
                && !self.peek_at(1).ws_before
            {
                let f = f.clone();
                self.bump();
                self.bump();
                lhs = T::Proj(Box::new(lhs), f);
                lp = MAX;
                continue;
            }
            let bin: Option<(&'static str, u32, u32, u32)> = match sym.as_str() {
                // (op, precedence, lhs at least, rhs precedence)
                "++" => Some(("++", 65, 65, 66)),
                "+" => Some(("+", 65, 65, 66)),
                "-" => Some(("-", 65, 65, 66)),
                "*" => Some(("*", 70, 70, 71)),
                "/" => Some(("/", 70, 70, 71)),
                "==" => Some(("==", 50, 51, 51)),
                "!=" => Some(("!=", 50, 51, 51)),
                "&&" => Some(("&&", 35, 35, 36)),
                "||" => Some(("||", 30, 30, 31)),
                _ => None,
            };
            if let Some((o, p, l, r)) = bin {
                if p >= min && lp >= l {
                    self.bump();
                    let rhs = self.term(r)?;
                    lhs = T::Bin(o, Box::new(lhs), Box::new(rhs));
                    lp = p;
                    continue;
                }
                break;
            }
            if sym == "matches" {
                if 50 >= min && lp >= 51 {
                    self.bump();
                    let mut pats = vec![self.term(51)?];
                    while self.is("|") {
                        self.bump();
                        pats.push(self.term(51)?);
                    }
                    lhs = T::Matches(Box::new(lhs), pats);
                    lp = 50;
                    continue;
                }
                break;
            }
            // application
            if lp >= MAX && LEAD >= min && t.ws_before && self.col_gt() && self.starts_term(ARG) {
                let mut args = vec![];
                while self.peek().ws_before && self.col_gt() && self.starts_term(ARG) {
                    args.push(self.term(ARG)?);
                }
                lhs = T::App(Box::new(lhs), args);
                lp = LEAD;
                continue;
            }
            break;
        }
        Ok(lhs)
    }

    fn leading(&mut self, min: u32) -> R<(T, u32)> {
        if !self.starts_term(min) {
            return self.err("expected a term");
        }
        let t = self.bump();
        match t.tk {
            Tk::Ident(s) => Ok((T::Ident(s), MAX)),
            Tk::Num(n) => Ok((T::Num(n), MAX)),
            Tk::Sci(f) => Ok((T::Sci(f), MAX)),
            Tk::Str(s) => Ok((T::Str(s), MAX)),
            Tk::Eof => self.err("expected a term"),
            Tk::Sym(s) => match s.as_str() {
                "_" => Ok((T::Hole, MAX)),
                "." => match self.bump().tk {
                    Tk::Ident(n) => Ok((T::DotIdent(n), MAX)),
                    _ => self.err("expected a name"),
                },
                "!" => Ok((T::Not(Box::new(self.term(40)?)), MAX)),
                "-" => Ok((T::Neg(Box::new(self.term(75)?)), 75)),
                "←" | "<-" => Ok((T::Nested(Box::new(self.do_elem()?)), MIN)),
                "(" => {
                    let r = self.bracketed(|p| {
                        if p.is(")") {
                            return Ok(T::Tuple(vec![]));
                        }
                        let first = p.term(0)?;
                        if p.is(",") {
                            let mut xs = vec![first];
                            while p.is(",") {
                                p.bump();
                                if p.is(")") {
                                    break;
                                }
                                xs.push(p.term(0)?);
                            }
                            return Ok(T::Tuple(xs));
                        }
                        if p.is(":") {
                            // a type ascription: the term is what it ascribes
                            p.bump();
                            p.skip_to(&[")"])?;
                        }
                        Ok(first)
                    })?;
                    self.expect(")")?;
                    Ok((r, MAX))
                }
                "#[" => {
                    let xs = self.bracketed(|p| p.sep_terms("]"))?;
                    self.expect("]")?;
                    Ok((T::ArrLit(xs), MAX))
                }
                "[" => {
                    let r = self.bracketed(|p| {
                        if p.is("]") {
                            return Ok(T::ListLit(vec![]));
                        }
                        let first = p.term(0)?;
                        if p.is(":") {
                            p.bump();
                            let hi = p.term(0)?;
                            return Ok(T::Range(Box::new(first), Box::new(hi)));
                        }
                        let mut xs = vec![first];
                        while p.is(",") {
                            p.bump();
                            xs.push(p.term(0)?);
                        }
                        Ok(T::ListLit(xs))
                    })?;
                    self.expect("]")?;
                    Ok((r, MAX))
                }
                "if" => {
                    let c = self.term(0)?;
                    self.expect("then")?;
                    let a = self.term(0)?;
                    self.expect("else")?;
                    let b = self.term(0)?;
                    Ok((T::Ite(Box::new(c), Box::new(a), Box::new(b)), MAX))
                }
                "do" => Ok((T::Do(self.do_seq()?), ARG)),
                "let" => {
                    self.i -= 1;
                    let (id, v) = self.with_pos(|p| {
                        p.bump();
                        let id = p.let_id()?;
                        if p.is(":") {
                            p.skip_to(&[":="])?;
                        }
                        p.expect(":=")?;
                        Ok((id, p.term(0)?))
                    })?;
                    if self.is(";") {
                        self.bump();
                    } else if !self.peek().first {
                        return self.err("expected `;` or a line break");
                    }
                    let b = self.term(0)?;
                    Ok((T::Let(id, Box::new(v), Box::new(b)), LEAD))
                }
                "match" => {
                    let e = self.discr()?;
                    self.expect("with")?;
                    let alts = self.match_alts(|p| p.term(0))?;
                    Ok((T::Match(Box::new(e), alts), LEAD))
                }
                _ => self.err("unsupported term"),
            },
        }
    }

    fn sep_terms(&mut self, close: &str) -> R<Vec<T>> {
        let mut xs = vec![];
        if self.is(close) {
            return Ok(xs);
        }
        xs.push(self.term(0)?);
        while self.is(",") {
            self.bump();
            xs.push(self.term(0)?);
        }
        Ok(xs)
    }

    /// Skip a type: tokens up to one of `stops` outside brackets.
    fn skip_to(&mut self, stops: &[&str]) -> R<()> {
        let mut depth = 0i32;
        loop {
            match &self.peek().tk {
                Tk::Eof => return self.err("unexpected end"),
                Tk::Sym(s) => {
                    if depth == 0 && stops.contains(&s.as_str()) {
                        return Ok(());
                    }
                    match s.as_str() {
                        "(" | "[" | "#[" | "{" | "⟨" => depth += 1,
                        ")" | "]" | "}" | "⟩" => depth -= 1,
                        _ => {}
                    }
                }
                _ => {}
            }
            self.bump();
        }
    }

    /// `x` or `_` after `let`.
    fn let_id(&mut self) -> R<Option<String>> {
        if self.is("mut") {
            self.bump();
        }
        match self.bump().tk {
            Tk::Ident(n) => Ok(Some(n)),
            Tk::Sym(s) if s == "_" => Ok(None),
            _ => self.err("a pattern after `let`"),
        }
    }

    /// One match discriminant (`match e with`).
    fn discr(&mut self) -> R<T> {
        if matches!(self.peek().tk, Tk::Ident(_)) && self.is_at(1, ":") {
            return self.err("a named match discriminant");
        }
        let e = self.term(0)?;
        if self.is(",") {
            return self.err("match on several values");
        }
        Ok(e)
    }

    fn match_alts<X>(
        &mut self,
        mut rhs: impl FnMut(&mut Self) -> R<X>,
    ) -> R<Vec<(Vec<Vec<T>>, X)>> {
        self.with_pos(|p| {
            let mut alts = vec![];
            while p.is("|") && p.col_ge() {
                p.bump();
                let mut groups = vec![];
                loop {
                    let mut g = vec![p.term(0)?];
                    while p.is(",") {
                        p.bump();
                        g.push(p.term(0)?);
                    }
                    groups.push(g);
                    if p.is("|") {
                        p.bump();
                        continue;
                    }
                    break;
                }
                p.expect("=>")?;
                if !p.col_ge() {
                    return p.err("a match alternative's right-hand side");
                }
                alts.push((groups, rhs(p)?));
            }
            if alts.is_empty() {
                return p.err("expected `|`");
            }
            Ok(alts)
        })
    }

    fn starts_do_elem(&self) -> bool {
        self.starts_term(0)
            || matches!(&self.peek().tk, Tk::Sym(s) if matches!(s.as_str(),
                "let" | "if" | "for" | "try" | "match" | "return" | "break" | "continue" | "do"))
    }

    fn do_seq(&mut self) -> R<Vec<D>> {
        if self.is("{") {
            return self.err("a bracketed do block");
        }
        self.with_pos(|p| {
            let mut items = vec![];
            loop {
                if !(p.col_ge() && p.starts_do_elem()) {
                    break;
                }
                items.push(p.do_elem()?);
                if p.is(";") {
                    p.bump();
                }
            }
            if items.is_empty() {
                return p.err("expected a do element");
            }
            Ok(items)
        })
    }

    fn do_elem(&mut self) -> R<D> {
        let t = self.peek().clone();
        if let Tk::Ident(n) = &t.tk {
            if self.is_at(1, ":=") {
                let n = n.clone();
                self.bump();
                self.bump();
                return Ok(D::Reassign(n, self.term(0)?));
            }
            if self.is_at(1, "←") || self.is_at(1, "<-") {
                let n = n.clone();
                self.bump();
                self.bump();
                return Ok(D::ReassignArrow(n, Box::new(self.do_elem()?)));
            }
        }
        let kw = match &t.tk {
            Tk::Sym(s) => s.clone(),
            _ => String::new(),
        };
        match kw.as_str() {
            "let" => {
                // `let x ← e` or `let x := v`
                let mut k = 1;
                if self.is_at(k, "mut") {
                    k += 1;
                }
                k += 1;
                let mut arrow = self.is_at(k, "←") || self.is_at(k, "<-");
                if self.is_at(k, ":") {
                    let save = self.i;
                    self.i += k;
                    self.skip_to(&[":=", "←", "<-"])?;
                    arrow = !self.is(":=");
                    self.i = save;
                }
                if arrow {
                    self.with_pos(|p| {
                        p.bump();
                        let id = p.let_id()?;
                        let Some(id) = id else {
                            return p.err("let ← pattern");
                        };
                        if p.is(":") {
                            p.skip_to(&["←", "<-"])?;
                        }
                        p.bump();
                        Ok(D::LetArrow(id, Box::new(p.do_elem()?)))
                    })
                } else {
                    self.bump();
                    let id = self.let_id()?;
                    if self.is(":") {
                        self.skip_to(&[":="])?;
                    }
                    self.expect(":=")?;
                    Ok(D::Let(id, self.term(0)?))
                }
            }
            "if" => {
                let saved = (self.pos, self.pos_line);
                if t.first {
                    self.pos = Some(t.col);
                    self.pos_line = t.line;
                }
                let r = (|| {
                    self.bump();
                    if self.is("let")
                        || (matches!(self.peek().tk, Tk::Ident(_)) && self.is_at(1, ":"))
                    {
                        return self.err("if");
                    }
                    let c = self.term(0)?;
                    self.expect("then")?;
                    let a = self.do_seq()?;
                    let mut b = None;
                    if self.is("else") && self.col_ge() {
                        if self.is_at(1, "if") && self.peek_at(1).line == self.peek().line {
                            return self.err("else if");
                        }
                        self.bump();
                        b = Some(self.do_seq()?);
                    }
                    Ok(D::If(c, a, b))
                })();
                (self.pos, self.pos_line) = saved;
                r
            }
            "for" => {
                self.bump();
                if matches!(self.peek().tk, Tk::Ident(_)) && self.is_at(1, ":") {
                    return self.err("for with a membership proof");
                }
                let x = match self.term(0)? {
                    T::Ident(n) => Some(n),
                    T::Hole => None,
                    _ => return self.err("for pattern"),
                };
                self.expect("in")?;
                let saved = self.no_do;
                self.no_do = true;
                let coll = self.term(0);
                self.no_do = saved;
                let coll = coll?;
                if self.is(",") {
                    return self.err("for over several collections");
                }
                self.expect("do")?;
                Ok(D::For(x, coll, self.do_seq()?))
            }
            "try" => {
                self.bump();
                let body = self.do_seq()?;
                let mut catch = None;
                while self.is("catch") {
                    if catch.is_some() {
                        return self.err("several catch blocks");
                    }
                    self.bump();
                    let x = match self.bump().tk {
                        Tk::Ident(n) => n,
                        Tk::Sym(s) if s == "_" => "_".to_string(),
                        _ => return self.err("catch"),
                    };
                    if self.is(":") {
                        self.skip_to(&["=>"])?;
                    }
                    self.expect("=>")?;
                    catch = Some((x, self.do_seq()?));
                }
                let mut fin = None;
                if self.is("finally") {
                    self.bump();
                    fin = Some(self.do_seq()?);
                }
                Ok(D::Try(body, catch, fin))
            }
            "match" => {
                self.bump();
                let e = self.discr()?;
                self.expect("with")?;
                Ok(D::Match(e, self.match_alts(|p| p.do_seq())?))
            }
            "return" => self.with_pos(|p| {
                p.bump();
                if p.peek().line == p.pos_line && p.starts_term(0) {
                    Ok(D::Return(Some(p.term(0)?)))
                } else {
                    Ok(D::Return(None))
                }
            }),
            "break" => {
                self.bump();
                Ok(D::Break)
            }
            "continue" => {
                self.bump();
                Ok(D::Continue)
            }
            "do" => {
                self.bump();
                Ok(D::Nested(self.do_seq()?))
            }
            _ => {
                let e = self.term(0)?;
                if self.is(":=") || self.is("←") || self.is("<-") {
                    return self.err("unexpected token after a do expression");
                }
                Ok(D::Expr(e))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Commands

/// A definition: name, explicit parameters and the parsed body (`None` for the definitions the IR
/// does not read).
type DefSyn = (String, Vec<String>, Option<T>);

/// The module's definitions.
fn defs_of(toks: &[Token], parse: impl Fn(&str) -> bool) -> R<Vec<DefSyn>> {
    let mut out = vec![];
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        let is_def = matches!(&t.tk, Tk::Sym(s) if s == "def") && t.col == 0;
        if !is_def {
            i += 1;
            continue;
        }
        // The definition runs to the next token at column 0.
        let mut end = i + 1;
        while end < toks.len() && !(toks[end].col == 0 && toks[end].first) {
            end += 1;
        }
        let mut seg: Vec<Token> = toks[i..end].to_vec();
        let last = toks[end.min(toks.len() - 1)].clone();
        seg.push(Token {
            tk: Tk::Eof,
            ..last
        });
        let name = match &seg[1].tk {
            Tk::Ident(n) => n.clone(),
            _ => return Err("a definition without a name".into()),
        };
        // binders up to `:` or `:=`
        let mut j = 2;
        let mut params = vec![];
        loop {
            match &seg[j].tk {
                Tk::Sym(s) if s == "(" => {
                    let mut k = j + 1;
                    let mut names = vec![];
                    while let Tk::Ident(n) = &seg[k].tk {
                        names.push(n.clone());
                        k += 1;
                    }
                    let mut depth = 0;
                    loop {
                        match &seg[j].tk {
                            Tk::Sym(s) if s == "(" => depth += 1,
                            Tk::Sym(s) if s == ")" => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Tk::Eof => return Err(format!("{name}: binders")),
                            _ => {}
                        }
                        j += 1;
                    }
                    j += 1;
                    params.extend(names);
                }
                Tk::Sym(s) if s == "{" || s == "[" => {
                    let close = if s == "{" { "}" } else { "]" };
                    while !matches!(&seg[j].tk, Tk::Sym(c) if c == close) {
                        if seg[j].tk == Tk::Eof {
                            return Err(format!("{name}: binders"));
                        }
                        j += 1;
                    }
                    j += 1;
                }
                _ => break,
            }
        }
        let mut p = P {
            toks: &seg,
            i: j,
            pos: None,
            pos_line: 0,
            no_do: false,
        };
        if p.is(":") {
            p.skip_to(&[":=", "|"])
                .map_err(|e| format!("{name}: {e}"))?;
        }
        if !p.is(":=") {
            // not a simple definition (`def f … | pat => …`, `where`): not read
            out.push((name, params, None));
            i = end;
            continue;
        }
        p.bump();
        let body = if parse(&name) {
            let b = p.term(0).map_err(|e| format!("{name}: {e}"))?;
            if p.peek().tk != Tk::Eof {
                return Err(format!(
                    "{name}: {}",
                    p.err::<()>("unexpected token").unwrap_err()
                ));
            }
            Some(b)
        } else {
            None
        };
        out.push((name, params, body));
        i = end;
    }
    Ok(out)
}

const SKIPPED: &[&str] = &[
    "dispatchL",
    "localDispatch",
    "dispatch",
    "init",
    "functionValue",
    "arities",
    "tdz",
    "importNames",
    "importCanon",
    "functions",
    "exports",
    "loopBound",
    "names",
];

const TABLES: &[&str] = &[
    "functionValue",
    "arities",
    "tdz",
    "importNames",
    "importCanon",
    "functions",
    "exports",
    "loopBound",
    "names",
];

// ---------------------------------------------------------------------------------------------
// Conversion

struct St<'a> {
    /// Names in scope, innermost last: name ↦ slot.
    scope: Vec<(String, usize)>,
    next: usize,
    defs: &'a HashMap<String, usize>,
    consts: &'a HashMap<String, DV>,
}

fn nan() -> f64 {
    std::hint::black_box(0.0f64) / std::hint::black_box(0.0f64)
}

fn ctor_lit(n: &str) -> Option<DV> {
    Some(match n {
        "Val.undef" | "undef" => DV::Val(Val::Undef),
        "Val.null" | "null" => DV::Val(Val::Null),
        "true" | "Bool.true" => DV::Bool(true),
        "false" | "Bool.false" => DV::Bool(false),
        "fuel" | "Abrupt.fuel" => DV::Fuel,
        "none" | "Option.none" => DV::Opt(None),
        _ => return None,
    })
}

/// Constant folding of library calls on literals (`Val.str (Str.ofString "x")`).
fn fold(o: Op, mut args: Vec<Expr>) -> Expr {
    let name = OPS[o.0];
    if name == "pureUnit" {
        return Expr::Lit(DV::Unit);
    }
    if args.len() == 1
        && let Expr::Lit(v) = &args[0]
    {
        let r = match (name, v) {
            ("strOfString", DV::Str(s)) => Some(DV::JStr(s.clone())),
            ("valStr", DV::JStr(s)) => Some(DV::Val(Val::Str(s.clone()))),
            ("valNum", DV::Num(f)) => Some(DV::Val(Val::Num(*f))),
            ("valNum", DV::Nat(n)) => Some(DV::Val(Val::Num(*n as f64))),
            ("valBool", DV::Bool(b)) => Some(DV::Val(Val::Bool(*b))),
            ("valExt", DV::Str(s)) => Some(DV::Val(Val::Ext(s.clone()))),
            ("neg", DV::Num(f)) => Some(DV::Num(-*f)),
            ("neg", DV::Nat(n)) => Some(DV::Num(-(*n as f64))),
            _ => None,
        };
        if let Some(r) = r {
            return Expr::Lit(r);
        }
    }
    Expr::Op(o, std::mem::take(&mut args))
}

fn last_component(n: &str) -> String {
    n.rsplit('.').next().unwrap_or(n).to_string()
}

impl St<'_> {
    fn fresh(&mut self, name: &str) -> usize {
        self.scope.push((name.to_string(), self.next));
        self.next += 1;
        self.next - 1
    }
    fn lookup(&self, name: &str) -> Option<usize> {
        self.scope
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, s)| *s)
    }
    fn in_scope<X>(&mut self, f: impl FnOnce(&mut Self) -> R<X>) -> R<X> {
        let saved = self.scope.len();
        let r = f(self);
        self.scope.truncate(saved);
        r
    }

    fn terms(&mut self, ts: &[T]) -> R<Vec<Expr>> {
        ts.iter().map(|t| self.term(t)).collect()
    }

    fn term(&mut self, s: &T) -> R<Expr> {
        let bin = |o: &str, a: Expr, b: Expr| Expr::Op(op(o), vec![a, b]);
        Ok(match s {
            T::Ident(n) => self.ident(n)?,
            T::Num(n) => Expr::Lit(DV::Nat(*n)),
            T::Str(s) => Expr::Lit(DV::Str(s.clone())),
            T::Sci(f) => Expr::Lit(DV::Num(*f)),
            T::App(f, args) => self.app(f, args)?,
            T::Nested(d) => self.do_elem_term(d)?,
            T::Do(seq) => Expr::Block(self.in_scope(|st| st.do_seq(seq))?),
            T::DotIdent(n) => match ctor_lit(n) {
                Some(v) => Expr::Lit(v),
                None => return Err(format!("constructor .{n}")),
            },
            T::Tuple(xs) => {
                if xs.is_empty() {
                    Expr::Lit(DV::Unit)
                } else {
                    let es = self.terms(xs)?;
                    tuple_of(es)
                }
            }
            T::ArrLit(xs) | T::ListLit(xs) => Expr::Arr(self.terms(xs)?),
            T::Bin(o, a, b) => {
                let a = self.term(a)?;
                let b = self.term(b)?;
                match *o {
                    "++" => bin("append", a, b),
                    "+" => bin("nadd", a, b),
                    "-" => bin("nsub", a, b),
                    "*" => bin("nmul", a, b),
                    "/" => match (&a, &b) {
                        (Expr::Lit(DV::Num(x)), Expr::Lit(DV::Num(y))) => {
                            let q = std::hint::black_box(*x) / std::hint::black_box(*y);
                            let q = if q.is_nan() { nan() } else { q };
                            Expr::Lit(DV::Num(q))
                        }
                        _ => bin("ndiv", a, b),
                    },
                    "&&" => Expr::And(Box::new(a), Box::new(b)),
                    "||" => Expr::Or(Box::new(a), Box::new(b)),
                    "==" => bin("beq", a, b),
                    "!=" => bin("bne", a, b),
                    _ => unreachable!(),
                }
            }
            T::Not(a) => Expr::Op(op("not"), vec![self.term(a)?]),
            T::Neg(a) => {
                let a = self.term(a)?;
                fold(op("neg"), vec![a])
            }
            T::IdxBang(a, i) => {
                let a = self.term(a)?;
                Expr::Op(op("idxBang"), vec![a, self.term(i)?])
            }
            T::IdxOpt(a, i) => {
                let a = self.term(a)?;
                Expr::Op(op("idxOpt"), vec![a, self.term(i)?])
            }
            T::Matches(e, pats) => {
                let e = self.term(e)?;
                if pats.len() == 1 {
                    let p = self.in_scope(|st| st.pat(&pats[0]))?;
                    Expr::Matches(Box::new(e), p)
                } else {
                    let mut ms = vec![];
                    for p in pats {
                        let p = self.in_scope(|st| st.pat(p))?;
                        ms.push(Expr::Matches(Box::new(e.clone()), p));
                    }
                    let mut acc = ms.pop().unwrap();
                    while let Some(m) = ms.pop() {
                        acc = Expr::Or(Box::new(m), Box::new(acc));
                    }
                    acc
                }
            }
            T::Proj(x, f) => {
                let x = self.term(x)?;
                match f.as_str() {
                    "size" => Expr::Op(op("size"), vec![x]),
                    _ => return Err(format!("projection .{f}")),
                }
            }
            T::Ite(c, a, b) => {
                let c = self.term(c)?;
                let a = self.term(a)?;
                let b = self.term(b)?;
                Expr::Ite(Box::new(c), Box::new(a), Box::new(b))
            }
            T::Let(id, v, b) => {
                let v = self.term(v)?;
                match id {
                    None => self.term(b)?,
                    Some(id) => self.in_scope(|st| {
                        let slot = st.fresh(id);
                        Ok(Expr::LetE(slot, Box::new(v), Box::new(st.term(b)?)))
                    })?,
                }
            }
            T::Match(e, alts) => {
                let e = self.term(e)?;
                let mut out = vec![];
                for (groups, rhs) in alts {
                    out.push(self.in_scope(|st| {
                        if groups[0].len() != 1 {
                            return Err("match pattern".to_string());
                        }
                        let p = st.pat(&groups[0][0])?;
                        Ok((p, st.term(rhs)?))
                    })?);
                }
                Expr::Mtch(Box::new(e), out)
            }
            T::Range(a, b) => {
                let a = self.term(a)?;
                Expr::Range(Box::new(a), Box::new(self.term(b)?))
            }
            T::Hole => return Err("term _".into()),
        })
    }

    fn ident(&mut self, n: &str) -> R<Expr> {
        if let Some(slot) = self.lookup(n) {
            return Ok(Expr::Var(slot));
        }
        if let Some(v) = ctor_lit(n) {
            return Ok(Expr::Lit(v));
        }
        if let Some(v) = self.consts.get(n) {
            return Ok(Expr::Lit(v.clone()));
        }
        let parts: Vec<&str> = n.split('.').collect();
        if parts.len() == 2
            && let Some(slot) = self.lookup(parts[0])
        {
            let o = match parts[1] {
                "d" => "linkD",
                "mod" => "linkMod",
                "base" => "linkBase",
                "size" => "size",
                _ => return Err(format!("field {n}")),
            };
            return Ok(Expr::Op(op(o), vec![Expr::Var(slot)]));
        }
        if let Some(o) = op_of_name(n) {
            return Ok(fold(o, vec![]));
        }
        if let Some(i) = self.defs.get(n) {
            return Ok(Expr::Call(*i, vec![]));
        }
        // A name the generated Lean does not bind (it would not elaborate): fails when run.
        Ok(Expr::Op(
            op("unsup"),
            vec![Expr::Lit(DV::Str(format!(
                "unbound identifier {n} in the generated Lean"
            )))],
        ))
    }

    fn app(&mut self, f: &T, args: &[T]) -> R<Expr> {
        if let T::Proj(x, m) = f {
            let x = self.term(x)?;
            let o = match m.as_str() {
                "getD" => "getD",
                "extract" => "extract",
                "push" => "push",
                _ => return Err(format!("method {m}")),
            };
            let mut es = vec![x];
            es.extend(self.terms(args)?);
            return Ok(Expr::Op(op(o), es));
        }
        if let T::DotIdent(c) = f {
            if c == "throw" && args.len() == 1 {
                return Ok(Expr::Op(op("mkThrow"), vec![self.term(&args[0])?]));
            }
            return Err(format!("constructor application .{c}"));
        }
        let T::Ident(n) = f else {
            return Err("application head".into());
        };
        let parts: Vec<&str> = n.split('.').collect();
        if parts.len() == 2
            && let Some(slot) = self.lookup(parts[0])
        {
            let o = match parts[1] {
                "extract" => "extract",
                "push" => "push",
                _ => return Err(format!("method of a local {n}")),
            };
            let mut es = vec![Expr::Var(slot)];
            es.extend(self.terms(args)?);
            return Ok(Expr::Op(op(o), es));
        }
        match (n.as_str(), args) {
            ("pure", [a]) => return self.term(a),
            ("liftJS", [a]) => return Ok(Expr::LiftJS(Box::new(self.term(a)?))),
            ("asyncRun", [a]) => return Ok(Expr::Async(Box::new(self.term(a)?))),
            ("agenRun", [st, a]) => {
                return Ok(Expr::Agen(
                    Box::new(self.term(st)?),
                    Box::new(self.term(a)?),
                ));
            }
            ("sgenRun", [st, a]) => {
                return Ok(Expr::Sgen(
                    Box::new(self.term(st)?),
                    Box::new(self.term(a)?),
                ));
            }
            _ => {}
        }
        if let Some(o) = op_of_name(n) {
            let es = self.terms(args)?;
            return Ok(fold(o, es));
        }
        if let Some(i) = self.defs.get(n) {
            let i = *i;
            return Ok(Expr::Call(i, self.terms(args)?));
        }
        Err(format!("function {n}"))
    }

    /// A do element used as a term (`(← e)`, `(← if …)`).
    fn do_elem_term(&mut self, d: &D) -> R<Expr> {
        if let D::Expr(t) = d {
            return self.term(t);
        }
        Ok(Expr::Block(self.in_scope(|st| st.do_elem(d))?))
    }

    fn do_seq(&mut self, seq: &[D]) -> R<Vec<Stmt>> {
        let mut out = vec![];
        for d in seq {
            out.extend(self.do_elem(d)?);
        }
        Ok(out)
    }

    fn do_elem(&mut self, d: &D) -> R<Vec<Stmt>> {
        Ok(match d {
            D::Expr(t) => vec![Stmt::Expr(self.term(t)?)],
            D::Let(id, v) => match id {
                None => vec![],
                Some(id) => {
                    let v = self.term(v)?;
                    vec![Stmt::Bind(Some(self.fresh(id)), v)]
                }
            },
            D::LetArrow(id, v) => {
                let v = self.do_elem_term(v)?;
                vec![Stmt::Bind(Some(self.fresh(id)), v)]
            }
            D::Reassign(n, v) => {
                let v = self.term(v)?;
                match self.lookup(n) {
                    Some(slot) => vec![Stmt::Bind(Some(slot), v)],
                    None => return Err(format!("reassignment of an unknown variable {n}")),
                }
            }
            D::ReassignArrow(n, v) => {
                let v = self.do_elem_term(v)?;
                match self.lookup(n) {
                    Some(slot) => vec![Stmt::Bind(Some(slot), v)],
                    None => return Err(format!("reassignment of an unknown variable {n}")),
                }
            }
            D::Return(None) => vec![Stmt::Ret(Expr::Lit(DV::Unit))],
            D::Return(Some(t)) => vec![Stmt::Ret(self.term(t)?)],
            D::Break => vec![Stmt::Brk],
            D::Continue => vec![Stmt::Cont],
            D::Nested(seq) => self.do_seq(seq)?,
            D::If(c, a, b) => {
                let c = self.term(c)?;
                let a = self.in_scope(|st| st.do_seq(a))?;
                let b = match b {
                    None => vec![],
                    Some(b) => self.in_scope(|st| st.do_seq(b))?,
                };
                vec![Stmt::Ite(c, a, b)]
            }
            D::For(x, coll, body) => {
                let coll = self.term(coll)?;
                self.in_scope(|st| {
                    let slot = x.as_ref().map(|x| st.fresh(x));
                    Ok(vec![Stmt::ForIn(slot, coll, st.do_seq(body)?)])
                })?
            }
            D::Try(body, catch, fin) => {
                let body = self.in_scope(|st| st.do_seq(body))?;
                let c = match catch {
                    None => None,
                    Some((x, h)) => Some(self.in_scope(|st| {
                        let slot = st.fresh(x);
                        Ok((slot, st.do_seq(h)?))
                    })?),
                };
                let f = match fin {
                    None => None,
                    Some(f) => Some(self.in_scope(|st| st.do_seq(f))?),
                };
                vec![Stmt::TryC(body, c, f)]
            }
            D::Match(e, alts) => {
                let e = self.term(e)?;
                let mut out = vec![];
                for (groups, seq) in alts {
                    out.push(self.in_scope(|st| {
                        if groups.len() != 1 {
                            return Err("alternative patterns".to_string());
                        }
                        if groups[0].len() != 1 {
                            return Err("match pattern".to_string());
                        }
                        let p = st.pat(&groups[0][0])?;
                        Ok((p, st.do_seq(seq)?))
                    })?);
                }
                vec![Stmt::Mtch(e, out)]
            }
        })
    }

    fn pat(&mut self, s: &T) -> R<Pat> {
        Ok(match s {
            T::Hole => Pat::Wild,
            T::Num(n) => Pat::Nat(*n),
            T::Str(s) => Pat::Str(s.clone()),
            T::DotIdent(n) => Pat::Ctor(n.clone(), vec![]),
            T::Ident(n) => {
                if ctor_lit(n).is_some() {
                    Pat::Ctor(last_component(n), vec![])
                } else {
                    Pat::Var(self.fresh(n))
                }
            }
            T::App(f, args) => {
                let c = match &**f {
                    T::DotIdent(n) => n.clone(),
                    T::Ident(n) => last_component(n),
                    _ => return Err("pattern head".into()),
                };
                let mut ps = vec![];
                for a in args {
                    ps.push(self.pat(a)?);
                }
                Pat::Ctor(c, ps)
            }
            _ => return Err("pattern".into()),
        })
    }
}

fn tuple_of(mut xs: Vec<Expr>) -> Expr {
    if xs.len() == 1 {
        return xs.pop().unwrap();
    }
    let first = xs.remove(0);
    Expr::Tup(Box::new(first), Box::new(tuple_of(xs)))
}

/// A literal table entry: numbers, strings, Booleans, arrays and lists, tuples, constructor
/// applications (`Bound.cell 0 1`, `.inr 3`) as `[name, args…]`, other names as strings.
fn lit(s: &T) -> R<DV> {
    Ok(match s {
        T::Num(n) => DV::Nat(*n),
        T::Str(s) => DV::Str(s.clone()),
        T::Ident(n) => match n.as_str() {
            "true" => DV::Bool(true),
            "false" => DV::Bool(false),
            _ => DV::Str(n.clone()),
        },
        T::ArrLit(xs) | T::ListLit(xs) => DV::Arr(xs.iter().map(lit).collect::<R<_>>()?),
        T::Tuple(xs) => {
            if xs.is_empty() {
                DV::Unit
            } else {
                let mut vs: Vec<DV> = xs.iter().map(lit).collect::<R<_>>()?;
                let mut acc = vs.pop().unwrap();
                while let Some(v) = vs.pop() {
                    acc = DV::Tup(Box::new(v), Box::new(acc));
                }
                acc
            }
        }
        T::DotIdent(n) => DV::Arr(vec![DV::Str(n.clone())]),
        T::App(f, args) => {
            let c = match &**f {
                T::DotIdent(n) | T::Ident(n) => last_component(n),
                _ => return Err("table literal".into()),
            };
            let mut xs = vec![DV::Str(c)];
            for a in args {
                xs.push(lit(a)?);
            }
            DV::Arr(xs)
        }
        _ => return Err("table literal".into()),
    })
}

fn arr(v: DV) -> Vec<DV> {
    match v {
        DV::Arr(xs) => xs,
        _ => vec![],
    }
}

/// The module `name` from its generated Lean.
pub fn convert(name: &str, text: &str) -> R<Module> {
    let toks = lex(text)?;
    let ds = defs_of(&toks, |n| !SKIPPED.contains(&n) || TABLES.contains(&n))?;
    let table = |n: &str| -> R<DV> {
        match ds.iter().find(|d| d.0 == n) {
            Some((_, _, Some(b))) => lit(b),
            _ => Ok(DV::Arr(vec![])),
        }
    };
    let mut consts = HashMap::new();
    if let Some((_, _, Some(b))) = ds.iter().find(|d| d.0 == "loopBound")
        && let Ok(v) = lit(b)
    {
        consts.insert("loopBound".to_string(), v);
    }
    let code: Vec<&DefSyn> = ds
        .iter()
        .filter(|d| !SKIPPED.contains(&d.0.as_str()))
        .collect();
    let mut def_idx = HashMap::new();
    for d in &code {
        let k = def_idx.len();
        def_idx.insert(d.0.clone(), k);
    }
    let mut defs = vec![];
    for (dname, params, body) in &code {
        let Some(body) = body else {
            return Err(format!("{name}.{dname}: not a simple definition"));
        };
        let mut st = St {
            scope: vec![],
            next: 0,
            defs: &def_idx,
            consts: &consts,
        };
        for p in params {
            st.fresh(p);
        }
        let b = st.term(body).map_err(|e| format!("{name}.{dname}: {e}"))?;
        defs.push(Def {
            name: dname.clone(),
            params: params.len(),
            slots: st.next,
            body: b,
        });
    }
    let arities: Vec<u64> = arr(table("arities")?)
        .into_iter()
        .map(|x| if let DV::Nat(n) = x { n } else { 0 })
        .collect();
    let fn_id = |n: &str| -> Option<usize> {
        let r = n.strip_prefix('f')?;
        if r.is_empty() || !r.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        r.parse().ok()
    };
    let top = code
        .iter()
        .filter_map(|d| fn_id(&d.0))
        .map(|n| n + 1)
        .max()
        .unwrap_or(0);
    let mut fns = vec![0; arities.len().max(top)];
    for (i, d) in code.iter().enumerate() {
        if let Some(n) = fn_id(&d.0)
            && n < fns.len()
        {
            fns[n] = i + 1;
        }
    }
    let mut function_value = vec![];
    if let Some((_, _, Some(T::Match(_, alts)))) = ds.iter().find(|d| d.0 == "functionValue") {
        for (groups, rhs) in alts {
            if let Some(T::Num(k)) = groups.first().and_then(|g| g.first()) {
                let mut st = St {
                    scope: vec![],
                    next: 0,
                    defs: &def_idx,
                    consts: &consts,
                };
                st.fresh("mod");
                let e = st
                    .term(rhs)
                    .map_err(|e| format!("{name}.functionValue: {e}"))?;
                function_value.push((*k, e));
            }
        }
    }
    let strs = |v: DV| -> Vec<String> {
        arr(v)
            .into_iter()
            .map(|x| if let DV::Str(s) = x { s } else { String::new() })
            .collect()
    };
    let exports = arr(table("exports")?)
        .into_iter()
        .map(|x| match x {
            DV::Tup(n, k) => match (*n, *k) {
                (DV::Str(n), DV::Arr(c)) => match c.as_slice() {
                    [DV::Str(c), DV::Nat(k)] => (n, c == "inr", *k),
                    _ => ("?".to_string(), false, 0),
                },
                _ => ("?".to_string(), false, 0),
            },
            _ => ("?".to_string(), false, 0),
        })
        .collect();
    let functions = arr(table("functions")?)
        .into_iter()
        .map(|x| match x {
            DV::Tup(n, r) => match (*n, *r) {
                (DV::Str(n), DV::Tup(l, f)) => match (*l, *f) {
                    (DV::Nat(l), DV::Nat(f)) => (n, l, f),
                    _ => ("?".to_string(), 0, 0),
                },
                _ => ("?".to_string(), 0, 0),
            },
            _ => ("?".to_string(), 0, 0),
        })
        .collect();
    Ok(Module {
        name: name.to_string(),
        defs,
        fns,
        arities,
        tdz: arr(table("tdz")?)
            .into_iter()
            .map(|x| matches!(x, DV::Bool(true)))
            .collect(),
        import_names: strs(table("importNames")?),
        import_canon: strs(table("importCanon")?),
        instantiate: def_idx.get("instantiate").copied(),
        body: def_idx.get("body").copied(),
        function_value,
        exports,
        functions,
        names: strs(table("names")?),
    })
}

// ---------------------------------------------------------------------------------------------
// Binary encoding (`Writer` in IR.lean)

struct W(Vec<u8>);

impl W {
    fn byte(&mut self, b: u8) {
        self.0.push(b);
    }
    fn nat(&mut self, mut n: u64) {
        while n >= 128 {
            self.0.push((n % 128 + 128) as u8);
            n /= 128;
        }
        self.0.push(n as u8);
    }
    fn bool(&mut self, b: bool) {
        self.byte(b as u8);
    }
    fn str(&mut self, s: &str) {
        self.nat(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    fn opt_nat(&mut self, o: Option<usize>) {
        match o {
            None => self.byte(0),
            Some(n) => {
                self.byte(1);
                self.nat(n as u64);
            }
        }
    }
    fn val(&mut self, v: &Val) {
        match v {
            Val::Undef => self.byte(0),
            Val::Null => self.byte(1),
            Val::Bool(b) => {
                self.byte(2);
                self.bool(*b)
            }
            Val::Num(f) => {
                self.byte(3);
                self.u64(f.to_bits())
            }
            Val::Str(s) => {
                self.byte(4);
                self.str(s)
            }
            Val::Ext(s) => {
                self.byte(6);
                self.str(s)
            }
        }
    }
    fn dv(&mut self, v: &DV) {
        match v {
            DV::Unit => self.byte(0),
            DV::Val(v) => {
                self.byte(1);
                self.val(v)
            }
            DV::Bool(b) => {
                self.byte(2);
                self.bool(*b)
            }
            DV::Num(f) => {
                self.byte(3);
                self.u64(f.to_bits())
            }
            DV::Nat(n) => {
                self.byte(4);
                self.nat(*n)
            }
            DV::Str(s) => {
                self.byte(5);
                self.str(s)
            }
            DV::JStr(s) => {
                self.byte(6);
                self.str(s)
            }
            DV::Fuel => self.byte(7),
            DV::Arr(xs) => {
                self.byte(10);
                self.nat(xs.len() as u64);
                for x in xs {
                    self.dv(x);
                }
            }
            DV::Tup(a, b) => {
                self.byte(11);
                self.dv(a);
                self.dv(b)
            }
            DV::Opt(None) => self.byte(12),
            DV::Opt(Some(x)) => {
                self.byte(13);
                self.dv(x)
            }
        }
    }
    fn pat(&mut self, p: &Pat) {
        match p {
            Pat::Wild => self.byte(0),
            Pat::Var(s) => {
                self.byte(1);
                self.nat(*s as u64)
            }
            Pat::Ctor(n, args) => {
                self.byte(2);
                self.str(n);
                self.nat(args.len() as u64);
                for a in args {
                    self.pat(a);
                }
            }
            Pat::Nat(n) => {
                self.byte(3);
                self.nat(*n)
            }
            Pat::Str(s) => {
                self.byte(4);
                self.str(s)
            }
        }
    }
    fn exprs(&mut self, xs: &[Expr]) {
        self.nat(xs.len() as u64);
        for x in xs {
            self.expr(x);
        }
    }
    fn stmts(&mut self, xs: &[Stmt]) {
        self.nat(xs.len() as u64);
        for x in xs {
            self.stmt(x);
        }
    }
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Lit(v) => {
                self.byte(0);
                self.dv(v)
            }
            Expr::Var(s) => {
                self.byte(1);
                self.nat(*s as u64)
            }
            Expr::Op(o, args) => {
                self.byte(2);
                self.nat(o.0 as u64);
                self.exprs(args)
            }
            Expr::Call(i, args) => {
                self.byte(3);
                self.nat(*i as u64);
                self.exprs(args)
            }
            Expr::Arr(xs) => {
                self.byte(4);
                self.exprs(xs)
            }
            Expr::Tup(a, b) => {
                self.byte(5);
                self.expr(a);
                self.expr(b)
            }
            Expr::Block(b) => {
                self.byte(6);
                self.stmts(b)
            }
            Expr::Ite(c, t, f) => {
                self.byte(7);
                self.expr(c);
                self.expr(t);
                self.expr(f)
            }
            Expr::And(a, b) => {
                self.byte(8);
                self.expr(a);
                self.expr(b)
            }
            Expr::Or(a, b) => {
                self.byte(9);
                self.expr(a);
                self.expr(b)
            }
            Expr::Matches(e, p) => {
                self.byte(10);
                self.expr(e);
                self.pat(p)
            }
            Expr::Mtch(e, alts) => {
                self.byte(11);
                self.expr(e);
                self.nat(alts.len() as u64);
                for (p, x) in alts {
                    self.pat(p);
                    self.expr(x);
                }
            }
            Expr::LiftJS(e) => {
                self.byte(12);
                self.expr(e)
            }
            Expr::Range(a, b) => {
                self.byte(13);
                self.expr(a);
                self.expr(b)
            }
            Expr::LetE(s, v, b) => {
                self.byte(14);
                self.nat(*s as u64);
                self.expr(v);
                self.expr(b)
            }
            Expr::Async(b) => {
                self.byte(15);
                self.expr(b)
            }
            Expr::Agen(st, b) => {
                self.byte(16);
                self.expr(st);
                self.expr(b)
            }
            Expr::Sgen(st, b) => {
                self.byte(17);
                self.expr(st);
                self.expr(b)
            }
        }
    }
    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Expr(e) => {
                self.byte(0);
                self.expr(e)
            }
            Stmt::Bind(s, e) => {
                self.byte(1);
                self.opt_nat(*s);
                self.expr(e)
            }
            Stmt::Ite(c, t, e) => {
                self.byte(2);
                self.expr(c);
                self.stmts(t);
                self.stmts(e)
            }
            Stmt::ForIn(s, c, b) => {
                self.byte(3);
                self.opt_nat(*s);
                self.expr(c);
                self.stmts(b)
            }
            Stmt::Ret(e) => {
                self.byte(4);
                self.expr(e)
            }
            Stmt::Brk => self.byte(5),
            Stmt::Cont => self.byte(6),
            Stmt::TryC(b, c, f) => {
                self.byte(7);
                self.stmts(b);
                match c {
                    None => self.byte(0),
                    Some((s, h)) => {
                        self.byte(1);
                        self.nat(*s as u64);
                        self.stmts(h)
                    }
                }
                match f {
                    None => self.byte(0),
                    Some(f) => {
                        self.byte(1);
                        self.stmts(f)
                    }
                }
            }
            Stmt::Mtch(e, alts) => {
                self.byte(8);
                self.expr(e);
                self.nat(alts.len() as u64);
                for (p, x) in alts {
                    self.pat(p);
                    self.stmts(x);
                }
            }
        }
    }
}

/// The module's IR in the binary encoding `Deep.Reader.module` reads.
pub fn encode(m: &Module) -> Vec<u8> {
    let mut w = W(vec![]);
    w.str(&m.name);
    w.nat(m.defs.len() as u64);
    for d in &m.defs {
        w.str(&d.name);
        w.nat(d.params as u64);
        w.nat(d.slots as u64);
        w.bool(false);
        w.expr(&d.body);
    }
    w.nat(m.fns.len() as u64);
    for f in &m.fns {
        w.nat(*f as u64);
    }
    w.nat(m.arities.len() as u64);
    for a in &m.arities {
        w.nat(*a);
    }
    w.nat(m.tdz.len() as u64);
    for b in &m.tdz {
        w.bool(*b);
    }
    for xs in [&m.import_names, &m.import_canon] {
        w.nat(xs.len() as u64);
        for x in xs {
            w.str(x);
        }
    }
    w.opt_nat(m.instantiate);
    w.opt_nat(m.body);
    w.nat(m.function_value.len() as u64);
    for (n, e) in &m.function_value {
        w.nat(*n);
        w.expr(e);
    }
    w.nat(m.exports.len() as u64);
    for (n, b, k) in &m.exports {
        w.str(n);
        w.bool(*b);
        w.nat(*k);
    }
    w.nat(m.functions.len() as u64);
    for (n, l, f) in &m.functions {
        w.str(n);
        w.nat(*l);
        w.nat(*f);
    }
    w.nat(m.names.len() as u64);
    for n in &m.names {
        w.str(n);
    }
    w.0
}

/// The IR of a generated module, encoded: what the IR evaluator loads as `<name>.ir`.
pub fn module_ir(name: &str, text: &str) -> R<Vec<u8>> {
    Ok(encode(&convert(name, text)?))
}

// ---------------------------------------------------------------------------------------------
// The IR as Lean text (for proofs: the kernel reads a term, not a file)

fn q(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn float_text(f: f64) -> String {
    let n = f.abs() as u64;
    if f.abs() == n as f64 && n < 1_000_000_000 {
        if f < 0.0 {
            format!("(-(Float.ofNat {n}))")
        } else {
            format!("(Float.ofNat {n})")
        }
    } else {
        format!("(Float.ofBits {})", f.to_bits())
    }
}

fn val_text(v: &Val) -> String {
    match v {
        Val::Undef => "Val.undef".into(),
        Val::Null => "Val.null".into(),
        Val::Bool(b) => format!("(Val.bool {b})"),
        Val::Num(f) => format!("(Val.num {})", float_text(*f)),
        Val::Str(s) => format!("(Val.str (Str.ofString {}))", q(s)),
        Val::Ext(n) => format!("(Val.ext {})", q(n)),
    }
}

fn arr_text<X>(xs: &[X], f: impl Fn(&X) -> String) -> String {
    format!("#[{}]", xs.iter().map(f).collect::<Vec<_>>().join(", "))
}

fn dv_text(v: &DV) -> String {
    match v {
        DV::Unit => "DV.unit".into(),
        DV::Val(v) => format!("(DV.val {})", val_text(v)),
        DV::Bool(b) => format!("(DV.bool {b})"),
        DV::Num(f) => format!("(DV.num {})", float_text(*f)),
        DV::Nat(n) => format!("(DV.nat {n})"),
        DV::Str(s) => format!("(DV.str {})", q(s)),
        DV::JStr(s) => format!("(DV.jstr (Str.ofString {}))", q(s)),
        DV::Fuel => "(DV.abrupt Abrupt.fuel)".into(),
        DV::Arr(xs) => format!("(DV.arr {})", arr_text(xs, dv_text)),
        DV::Tup(a, b) => format!("(DV.tup {} {})", dv_text(a), dv_text(b)),
        DV::Opt(None) => "(DV.opt none)".into(),
        DV::Opt(Some(x)) => format!("(DV.opt (some {}))", dv_text(x)),
    }
}

fn pat_text(p: &Pat) -> String {
    match p {
        Pat::Wild => "Pat.wild".into(),
        Pat::Var(s) => format!("(Pat.var {s})"),
        Pat::Ctor(n, args) => format!("(Pat.ctor {} {})", q(n), arr_text(args, pat_text)),
        Pat::Nat(n) => format!("(Pat.nat {n})"),
        Pat::Str(s) => format!("(Pat.str {})", q(s)),
    }
}

fn opt_text(o: Option<usize>) -> String {
    match o {
        None => "none".into(),
        Some(n) => format!("(some {n})"),
    }
}

fn expr_text(e: &Expr) -> String {
    match e {
        Expr::Lit(v) => format!("(Expr.lit {})", dv_text(v)),
        Expr::Var(s) => format!("(Expr.var {s})"),
        Expr::Op(o, args) => format!("(Expr.op Op.{} {})", OPS[o.0], arr_text(args, expr_text)),
        Expr::Call(i, args) => format!("(Expr.call {i} {})", arr_text(args, expr_text)),
        Expr::Arr(xs) => format!("(Expr.arr {})", arr_text(xs, expr_text)),
        Expr::Tup(a, b) => format!("(Expr.tup {} {})", expr_text(a), expr_text(b)),
        Expr::Block(b) => format!("(Expr.block {})", arr_text(b, stmt_text)),
        Expr::Ite(c, t, f) => {
            format!(
                "(Expr.ite {} {} {})",
                expr_text(c),
                expr_text(t),
                expr_text(f)
            )
        }
        Expr::And(a, b) => format!("(Expr.and {} {})", expr_text(a), expr_text(b)),
        Expr::Or(a, b) => format!("(Expr.or {} {})", expr_text(a), expr_text(b)),
        Expr::Matches(e, p) => format!("(Expr.matches {} {})", expr_text(e), pat_text(p)),
        Expr::Mtch(e, alts) => format!(
            "(Expr.mtch {} {})",
            expr_text(e),
            arr_text(alts, |(p, x)| format!(
                "({}, {})",
                pat_text(p),
                expr_text(x)
            ))
        ),
        Expr::LiftJS(e) => format!("(Expr.liftJS {})", expr_text(e)),
        Expr::Range(a, b) => format!("(Expr.range {} {})", expr_text(a), expr_text(b)),
        Expr::LetE(s, v, b) => format!("(Expr.letE {s} {} {})", expr_text(v), expr_text(b)),
        Expr::Async(b) => format!("(Expr.async {})", expr_text(b)),
        Expr::Agen(st, b) => format!("(Expr.agen {} {})", expr_text(st), expr_text(b)),
        Expr::Sgen(st, b) => format!("(Expr.sgen {} {})", expr_text(st), expr_text(b)),
    }
}

fn stmt_text(s: &Stmt) -> String {
    match s {
        Stmt::Expr(e) => format!("(Stmt.expr {})", expr_text(e)),
        Stmt::Bind(s, e) => format!("(Stmt.bind {} {})", opt_text(*s), expr_text(e)),
        Stmt::Ite(c, t, e) => format!(
            "(Stmt.ite {} {} {})",
            expr_text(c),
            arr_text(t, stmt_text),
            arr_text(e, stmt_text)
        ),
        Stmt::ForIn(s, c, b) => format!(
            "(Stmt.forIn {} {} {})",
            opt_text(*s),
            expr_text(c),
            arr_text(b, stmt_text)
        ),
        Stmt::Ret(e) => format!("(Stmt.ret {})", expr_text(e)),
        Stmt::Brk => "Stmt.brk".into(),
        Stmt::Cont => "Stmt.cont".into(),
        Stmt::TryC(b, c, f) => {
            let ct = match c {
                None => "none".to_string(),
                Some((s, h)) => format!("(some ({s}, {}))", arr_text(h, stmt_text)),
            };
            let ft = match f {
                None => "none".to_string(),
                Some(f) => format!("(some {})", arr_text(f, stmt_text)),
            };
            format!("(Stmt.tryC {} {ct} {ft})", arr_text(b, stmt_text))
        }
        Stmt::Mtch(e, alts) => format!(
            "(Stmt.mtch {} {})",
            expr_text(e),
            arr_text(alts, |(p, x)| format!(
                "({}, {})",
                pat_text(p),
                arr_text(x, stmt_text)
            ))
        ),
    }
}

/// The module's IR as a Lean definition `def <def_name> : Deep.Module := …`.
pub fn module_lean(def_name: &str, name: &str, text: &str) -> R<String> {
    let m = convert(name, text)?;
    let defs = arr_text(&m.defs, |d| {
        format!(
            "{{ name := {}, params := {}, slots := {}, body := {} }}",
            q(&d.name),
            d.params,
            d.slots,
            expr_text(&d.body)
        )
    });
    Ok(format!(
        "def {def_name} : Deep.Module := {{
  name := {}
  defs := {defs}
  fns := {}
  arities := {}
  tdz := {}
  importNames := {}
  importCanon := {}
  instantiate := {}
  body := {}
  functionValue := {}
  exports := {}
  functions := {}
  names := {} }}",
        q(&m.name),
        arr_text(&m.fns, |x| x.to_string()),
        arr_text(&m.arities, |x| x.to_string()),
        arr_text(&m.tdz, |x| x.to_string()),
        arr_text(&m.import_names, |x| q(x)),
        arr_text(&m.import_canon, |x| q(x)),
        opt_text(m.instantiate),
        opt_text(m.body),
        arr_text(&m.function_value, |(n, e)| format!(
            "({n}, {})",
            expr_text(e)
        )),
        arr_text(&m.exports, |(n, b, k)| format!("({}, {b}, {k})", q(n))),
        arr_text(&m.functions, |(n, l, f)| format!("({}, {l}, {f})", q(n))),
        arr_text(&m.names, |x| q(x)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_translated_module_converts() {
        let src = "export function f(x) { let s = 0; for (const y of x) { if (y > 1) s += y; else continue } try { s = g(s) } catch (e) { s = -1 } return s }\nfunction g(v) { return v ?? 2 }";
        let report = crate::translate("m.mjs", src, "M_m");
        let m = convert("M_m", &report.lean).expect("converts");
        assert_eq!(m.name, "M_m");
        assert!(m.fns[0] > 0 && m.fns[1] > 0);
        assert_eq!(m.exports, vec![("f".to_string(), true, 0)]);
        let bytes = encode(&m);
        assert_eq!(&bytes[..4], b"\x03M_m");
    }

    #[test]
    fn layout_and_precedence_follow_lean() {
        // `else` with `if` on the next line is an `else` block, not `else if`; `-1.0/0.0` is
        // `(-1.0)/0.0`; `a ++ b ++ c` nests to the left.
        let text = "def f0 (x : Val) : JS Val := do\n  if truthy x then\n    return x\n  else\n    if truthy x then\n      return (Val.num (-1.0/0.0))\n  return (#[x] ++ #[x] ++ #[x])\n";
        let m = convert("M", text).expect("converts");
        let body = format!("{:?}", m.defs[0].body);
        assert!(body.contains("Num(-inf)"), "{body}");
        assert!(
            body.contains(
                "Op(Op(93), [Op(Op(93), [Arr([Var(0)]), Arr([Var(0)])]), Arr([Var(0)])])"
            ),
            "{body}"
        );
        assert!(convert("M", "def f0 (x : Val) : JS Val := do\n  if truthy x then\n    return x\n  else if truthy x then\n    return x\n  return x\n").is_err());
    }
}
