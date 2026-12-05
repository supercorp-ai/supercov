//! Mechanical translation of Python modules into Lean 4.
//!
//! Every function becomes a Lean definition in the `PyLean.PY` monad that takes the package's
//! call table (`Dispatch`) as an argument, so no definition is recursive and modules elaborate
//! independently; one generated `Package` file ties the table together with fuel. The
//! semantics live in the `PyLean` library; this crate only maps syntax to library calls,
//! deterministically, in one pass. A construct it does not map refuses the function it is in
//! (with the reason), never the whole module; at module level, an unmapped statement becomes
//! `unsup` where it stands, so code that never runs it (`if TYPE_CHECKING:`) is unaffected.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use ruff_python_ast::{
    self as ast, BoolOp, CmpOp, ConversionFlag, Expr, FStringPart, InterpolatedStringElement,
    Number, Operator, Stmt, UnaryOp,
};
use ruff_text_size::{Ranged, TextRange};

/// One translated or refused function.
#[derive(Debug, Clone)]
pub struct FunctionReport {
    pub name: String,
    pub line: usize,
    pub lines: usize,
    pub translated: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ModuleReport {
    pub lean: String,
    pub functions: Vec<FunctionReport>,
    /// Module-level statements that became `unsup` where they stand, with reasons.
    pub init_unsup: Vec<String>,
    pub parse_error: Option<String>,
}

/// The modules translated together: dotted names, by index.
#[derive(Debug, Clone, Default)]
pub struct Package {
    pub modules: Vec<String>,
    /// Which of them are packages (`__init__.py`).
    pub is_package: Vec<bool>,
}

impl Package {
    pub fn index_of(&self, dotted: &str) -> Option<usize> {
        self.modules.iter().position(|m| m == dotted)
    }
}

/// `pkg/sub/mod.py` → `pkg.sub.mod`; `pkg/__init__.py` → `pkg`.
pub fn dotted_name(rel: &str) -> (String, bool) {
    let rel = rel.trim_end_matches(".py");
    let parts: Vec<&str> = rel.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.last() == Some(&"__init__") {
        (parts[..parts.len() - 1].join("."), true)
    } else {
        (parts.join("."), false)
    }
}

/// The Lean namespace of a module.
pub fn lean_module_name(dotted: &str) -> String {
    let mut s = String::from("M_");
    for c in dotted.chars() {
        match c {
            '.' => s.push_str("_o_"),
            c if c.is_ascii_alphanumeric() || c == '_' => s.push(c),
            c => {
                let _ = write!(s, "_u{:x}_", c as u32);
            }
        }
    }
    s
}

type R<T> = Result<T, String>;

fn refuse<T>(why: impl Into<String>) -> R<T> {
    Err(why.into())
}

fn lean_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if (0x80..0x100).contains(&(c as u32)) => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn bytes_str(b: &[u8]) -> String {
    let s: String = b.iter().map(|&u| u as char).collect();
    lean_str(&s)
}

fn ident(name: &str) -> String {
    let mut s = String::from("x_");
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            s.push(c)
        } else {
            let _ = write!(s, "_u{:x}_", c as u32);
        }
    }
    s
}

/// Names of the standard library modules the model implements, as `import` targets.
fn modelled_import(module: &str, name: &str) -> Option<String> {
    match (module, name) {
        ("typing", "TYPE_CHECKING") | ("typing_extensions", "TYPE_CHECKING") => {
            Some("(Val.bool false)".into())
        }
        ("typing", n) | ("typing_extensions", n) => Some(format!("(Val.bi \"typing.{n}\")")),
        ("dataclasses", "dataclass") => Some("(Val.bi \"dataclasses.dataclass\")".into()),
        ("dataclasses", "FrozenInstanceError") => {
            Some("(Val.bi \"dataclasses.FrozenInstanceError\")".into())
        }
        ("abc", "ABC") => Some("(Val.bi \"abc.ABC\")".into()),
        ("collections.abc", "Sequence") => Some("(Val.bi \"collections.abc.Sequence\")".into()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Scope analysis (Python's rules: a name assigned anywhere in a function is local to it unless
// declared `global`/`nonlocal`; class bodies are not enclosing scopes for the functions in them;
// comprehensions have their own scope).

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SK {
    Module,
    Function,
    Class,
    Comp,
}

#[derive(Debug)]
struct Scope {
    kind: SK,
    parent: Option<usize>,
    locals: BTreeSet<String>,
    globals: BTreeSet<String>,
    nonlocals: BTreeSet<String>,
    uses: BTreeSet<String>,
    cells: BTreeSet<String>,
    /// Captured from enclosing functions, in a fixed order (`cap[i]`).
    free: Vec<String>,
    is_gen: bool,
    /// A class whose methods use `super()` or `__class__`.
    needs_class_cell: bool,
    errors: Vec<String>,
}

impl Scope {
    fn new(kind: SK, parent: Option<usize>) -> Self {
        Scope {
            kind,
            parent,
            locals: BTreeSet::new(),
            globals: BTreeSet::new(),
            nonlocals: BTreeSet::new(),
            uses: BTreeSet::new(),
            cells: BTreeSet::new(),
            free: vec![],
            is_gen: false,
            needs_class_cell: false,
            errors: vec![],
        }
    }
}

#[derive(Default)]
struct Scopes {
    all: Vec<Scope>,
    by_range: HashMap<(u32, u32), usize>,
}

fn key(r: TextRange) -> (u32, u32) {
    (r.start().to_u32(), r.end().to_u32())
}

impl Scopes {
    fn push(&mut self, kind: SK, parent: Option<usize>, r: Option<TextRange>) -> usize {
        let id = self.all.len();
        self.all.push(Scope::new(kind, parent));
        if let Some(r) = r {
            self.by_range.insert(key(r), id);
        }
        id
    }

    fn bind(&mut self, s: usize, name: &str) {
        self.all[s].locals.insert(name.to_string());
    }

    fn bind_target(&mut self, s: usize, t: &Expr) {
        match t {
            Expr::Name(n) => self.bind(s, n.id.as_str()),
            Expr::Tuple(t) => t.elts.iter().for_each(|e| self.bind_target(s, e)),
            Expr::List(t) => t.elts.iter().for_each(|e| self.bind_target(s, e)),
            Expr::Starred(st) => self.bind_target(s, &st.value),
            other => self.expr(s, other),
        }
    }

    fn params(&mut self, s: usize, outer: usize, p: &ast::Parameters) {
        for a in p.posonlyargs.iter().chain(&p.args).chain(&p.kwonlyargs) {
            self.bind(s, a.parameter.name.as_str());
            if let Some(d) = &a.default {
                self.expr(outer, d);
            }
        }
        if let Some(v) = &p.vararg {
            self.bind(s, v.name.as_str());
        }
        if let Some(v) = &p.kwarg {
            self.bind(s, v.name.as_str());
        }
    }

    fn stmts(&mut self, s: usize, body: &[Stmt]) {
        for st in body {
            self.stmt(s, st);
        }
    }

    fn stmt(&mut self, s: usize, st: &Stmt) {
        match st {
            Stmt::FunctionDef(f) => {
                for d in &f.decorator_list {
                    self.expr(s, &d.expression);
                }
                self.bind(s, f.name.as_str());
                let c = self.push(SK::Function, Some(s), Some(f.range()));
                self.params(c, s, &f.parameters);
                self.stmts(c, &f.body);
            }
            Stmt::ClassDef(cd) => {
                for d in &cd.decorator_list {
                    self.expr(s, &d.expression);
                }
                if let Some(a) = &cd.arguments {
                    a.args.iter().for_each(|e| self.expr(s, e));
                    a.keywords.iter().for_each(|k| self.expr(s, &k.value));
                }
                self.bind(s, cd.name.as_str());
                let c = self.push(SK::Class, Some(s), Some(cd.range()));
                self.stmts(c, &cd.body);
            }
            Stmt::Return(r) => {
                if let Some(v) = &r.value {
                    self.expr(s, v)
                }
            }
            Stmt::Delete(d) => d.targets.iter().for_each(|t| self.bind_target(s, t)),
            Stmt::Assign(a) => {
                self.expr(s, &a.value);
                a.targets.iter().for_each(|t| self.bind_target(s, t));
            }
            Stmt::AugAssign(a) => {
                self.expr(s, &a.value);
                if let Expr::Name(n) = &*a.target {
                    self.all[s].uses.insert(n.id.to_string());
                }
                self.bind_target(s, &a.target);
            }
            Stmt::AnnAssign(a) => {
                if let Some(v) = &a.value {
                    self.expr(s, v);
                }
                self.bind_target(s, &a.target);
            }
            Stmt::For(f) => {
                self.expr(s, &f.iter);
                self.bind_target(s, &f.target);
                self.stmts(s, &f.body);
                self.stmts(s, &f.orelse);
            }
            Stmt::While(w) => {
                self.expr(s, &w.test);
                self.stmts(s, &w.body);
                self.stmts(s, &w.orelse);
            }
            Stmt::If(i) => {
                self.expr(s, &i.test);
                self.stmts(s, &i.body);
                for c in &i.elif_else_clauses {
                    if let Some(t) = &c.test {
                        self.expr(s, t);
                    }
                    self.stmts(s, &c.body);
                }
            }
            Stmt::With(w) => {
                for it in &w.items {
                    self.expr(s, &it.context_expr);
                    if let Some(v) = &it.optional_vars {
                        self.bind_target(s, v);
                    }
                }
                self.stmts(s, &w.body);
            }
            Stmt::Match(_) => self.all[s].errors.push("match statement".into()),
            Stmt::Raise(r) => {
                if let Some(e) = &r.exc {
                    self.expr(s, e)
                }
                if let Some(e) = &r.cause {
                    self.expr(s, e)
                }
            }
            Stmt::Try(t) => {
                self.stmts(s, &t.body);
                for h in &t.handlers {
                    let ast::ExceptHandler::ExceptHandler(h) = h;
                    if let Some(e) = &h.type_ {
                        self.expr(s, e);
                    }
                    if let Some(n) = &h.name {
                        self.bind(s, n.as_str());
                    }
                    self.stmts(s, &h.body);
                }
                self.stmts(s, &t.orelse);
                self.stmts(s, &t.finalbody);
            }
            Stmt::Assert(a) => {
                self.expr(s, &a.test);
                if let Some(m) = &a.msg {
                    self.expr(s, m);
                }
            }
            Stmt::Import(i) => {
                for a in &i.names {
                    let bound = match &a.asname {
                        Some(n) => n.to_string(),
                        None => a.name.as_str().split('.').next().unwrap_or("").to_string(),
                    };
                    self.bind(s, &bound);
                }
            }
            Stmt::ImportFrom(i) => {
                for a in &i.names {
                    let bound = a.asname.as_ref().unwrap_or(&a.name).to_string();
                    if bound != "*" {
                        self.bind(s, &bound);
                    }
                }
            }
            Stmt::Global(g) => {
                for n in &g.names {
                    self.all[s].globals.insert(n.to_string());
                }
            }
            Stmt::Nonlocal(g) => {
                for n in &g.names {
                    self.all[s].nonlocals.insert(n.to_string());
                    self.all[s].uses.insert(n.to_string());
                }
            }
            Stmt::Expr(e) => self.expr(s, &e.value),
            Stmt::Pass(_) | Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::TypeAlias(_) => self.all[s].errors.push("type alias statement".into()),
            Stmt::IpyEscapeCommand(_) => self.all[s].errors.push("IPython escape".into()),
        }
    }

    fn comp(
        &mut self,
        s: usize,
        r: TextRange,
        gens: &[ast::Comprehension],
        elts: &[&Expr],
        kind: SK,
    ) {
        let Some(first) = gens.first() else { return };
        self.expr(s, &first.iter);
        let c = self.push(kind, Some(s), Some(r));
        if kind == SK::Function {
            self.all[c].is_gen = true;
        }
        for (i, g) in gens.iter().enumerate() {
            if i > 0 {
                self.expr(c, &g.iter);
            }
            self.bind_target(c, &g.target);
            for cond in &g.ifs {
                self.expr(c, cond);
            }
        }
        for e in elts {
            self.expr(c, e);
        }
    }

    fn expr(&mut self, s: usize, e: &Expr) {
        match e {
            Expr::Name(n) => {
                self.all[s].uses.insert(n.id.to_string());
            }
            Expr::Lambda(l) => {
                let c = self.push(SK::Function, Some(s), Some(l.range()));
                if let Some(p) = &l.parameters {
                    self.params(c, s, p);
                }
                self.expr(c, &l.body);
            }
            Expr::ListComp(c) => self.comp(s, c.range(), &c.generators, &[&c.elt], SK::Comp),
            Expr::SetComp(c) => self.comp(s, c.range(), &c.generators, &[&c.elt], SK::Comp),
            Expr::DictComp(c) => {
                let mut elts: Vec<&Expr> = vec![&c.value];
                if let Some(k) = &c.key {
                    elts.insert(0, k);
                }
                self.comp(s, c.range(), &c.generators, &elts, SK::Comp)
            }
            Expr::Generator(c) => self.comp(s, c.range(), &c.generators, &[&c.elt], SK::Function),
            Expr::Yield(y) => {
                self.all[s].is_gen = true;
                if let Some(v) = &y.value {
                    self.expr(s, v)
                }
            }
            Expr::YieldFrom(y) => {
                self.all[s].is_gen = true;
                self.expr(s, &y.value)
            }
            Expr::Named(n) => {
                self.expr(s, &n.value);
                if self.all[s].kind == SK::Comp {
                    self.all[s]
                        .errors
                        .push("assignment expression in a comprehension".into());
                }
                self.bind_target(s, &n.target);
            }
            Expr::Call(c) => {
                if let Expr::Name(n) = &*c.func
                    && n.id.as_str() == "super"
                    && c.arguments.args.is_empty()
                {
                    self.all[s].uses.insert("__class__".into());
                }
                self.expr(s, &c.func);
                c.arguments.args.iter().for_each(|a| self.expr(s, a));
                c.arguments
                    .keywords
                    .iter()
                    .for_each(|k| self.expr(s, &k.value));
            }
            _ => {
                // Generic walk over sub-expressions.
                for sub in sub_exprs(e) {
                    self.expr(s, sub);
                }
            }
        }
    }

    /// Resolve every scope's names: which names are cells, which are captured from where.
    fn resolve(&mut self) {
        for s in 0..self.all.len() {
            let sc = &mut self.all[s];
            let decl: Vec<String> = sc.globals.iter().chain(&sc.nonlocals).cloned().collect();
            for n in decl {
                sc.locals.remove(&n);
            }
        }
        for s in 0..self.all.len() {
            let names: Vec<String> = self.all[s].uses.iter().cloned().collect();
            for n in names {
                self.resolve_name(s, &n);
            }
        }
    }

    fn frame_of(&self, mut s: usize) -> usize {
        loop {
            match self.all[s].kind {
                SK::Function | SK::Module => return s,
                _ => s = self.all[s].parent.expect("comp/class has a parent"),
            }
        }
    }

    fn resolve_name(&mut self, s: usize, n: &str) {
        let sc = &self.all[s];
        if sc.globals.contains(n) {
            return;
        }
        if sc.locals.contains(n) && sc.kind != SK::Module {
            return;
        }
        if sc.kind == SK::Module {
            return;
        }
        // Inline scopes between `s` and its frame: comprehension variables of enclosing
        // comprehensions are plain Lean names there.
        let f = self.frame_of(s);
        let mut p = self.all[s].parent;
        if s != f {
            while let Some(q) = p {
                if q == f {
                    break;
                }
                if self.all[q].kind == SK::Comp && self.all[q].locals.contains(n) {
                    return;
                }
                p = self.all[q].parent;
            }
            if self.all[f].kind == SK::Module {
                return;
            }
            if self.all[f].locals.contains(n) || self.all[f].globals.contains(n) {
                return;
            }
        }
        // Captured from an enclosing function.
        let mut path = vec![f];
        let mut p = self.all[f].parent;
        while let Some(q) = p {
            match self.all[q].kind {
                SK::Module => return,
                SK::Class => {
                    if n == "__class__" {
                        self.all[q].needs_class_cell = true;
                        for &fr in &path {
                            if !self.all[fr].free.iter().any(|x| x == n) {
                                self.all[fr].free.push(n.to_string());
                            }
                        }
                        return;
                    }
                }
                SK::Comp => {
                    if self.all[q].locals.contains(n) {
                        self.all[f]
                            .errors
                            .push(format!("a closure captures comprehension variable {n}"));
                        return;
                    }
                }
                SK::Function => {
                    if self.all[q].globals.contains(n) {
                        return;
                    }
                    if self.all[q].locals.contains(n) {
                        self.all[q].cells.insert(n.to_string());
                        for &fr in &path {
                            if !self.all[fr].free.iter().any(|x| x == n) {
                                self.all[fr].free.push(n.to_string());
                            }
                        }
                        return;
                    }
                    path.push(q);
                }
            }
            p = self.all[q].parent;
        }
    }
}

/// Direct sub-expressions of an expression (for the generic scope walk).
fn sub_exprs(e: &Expr) -> Vec<&Expr> {
    let mut v: Vec<&Expr> = vec![];
    match e {
        Expr::BoolOp(b) => v.extend(b.values.iter()),
        Expr::BinOp(b) => {
            v.push(&b.left);
            v.push(&b.right)
        }
        Expr::UnaryOp(u) => v.push(&u.operand),
        Expr::If(i) => {
            v.push(&i.test);
            v.push(&i.body);
            v.push(&i.orelse)
        }
        Expr::Dict(d) => {
            for it in &d.items {
                if let Some(k) = &it.key {
                    v.push(k);
                }
                v.push(&it.value);
            }
        }
        Expr::Set(s) => v.extend(s.elts.iter()),
        Expr::List(s) => v.extend(s.elts.iter()),
        Expr::Tuple(s) => v.extend(s.elts.iter()),
        Expr::Compare(c) => {
            v.push(&c.left);
            v.extend(c.comparators.iter())
        }
        Expr::Attribute(a) => v.push(&a.value),
        Expr::Subscript(s) => {
            v.push(&s.value);
            v.push(&s.slice)
        }
        Expr::Starred(s) => v.push(&s.value),
        Expr::Slice(s) => {
            if let Some(x) = &s.lower {
                v.push(x)
            }
            if let Some(x) = &s.upper {
                v.push(x)
            }
            if let Some(x) = &s.step {
                v.push(x)
            }
        }
        Expr::FString(f) => {
            for part in f.value.iter() {
                if let FStringPart::FString(fs) = part {
                    for el in fs.elements.iter() {
                        if let InterpolatedStringElement::Interpolation(i) = el {
                            v.push(&i.expression);
                            if let Some(spec) = &i.format_spec {
                                for el2 in spec.elements.iter() {
                                    if let InterpolatedStringElement::Interpolation(i2) = el2 {
                                        v.push(&i2.expression);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Expr::Await(a) => v.push(&a.value),
        _ => {}
    }
    v
}

// ---------------------------------------------------------------------------------------------
// Emission

#[derive(Clone)]
enum Bind {
    /// A Lean `let mut` local; `true` when it is a parameter (always bound).
    Local(bool),
    Cell,
    Cap(usize),
    Global,
}

struct ClassCtx {
    qual: String,
    ns: String,
    ann: String,
    locals: BTreeSet<String>,
}

struct Frame {
    scope: usize,
    is_module: bool,
    params: BTreeSet<String>,
    /// Comprehension variables in scope: Python name → Lean name (innermost last).
    comp_vars: Vec<(String, String)>,
    /// Inline class bodies being emitted (innermost last).
    classes: Vec<ClassCtx>,
    /// Lean names of cells made by inline class bodies (`__class__`).
    extra_cells: Vec<(String, String)>,
    /// The exception values of the `except` clauses we are in (innermost last).
    handlers: Vec<String>,
    /// `break` flags of the loops we are in.
    loops: Vec<String>,
    is_gen: bool,
    first_param: Option<String>,
    qualname: String,
}

struct Ctx<'s> {
    src: &'s str,
    line_starts: Vec<usize>,
    module: usize,
    dotted: String,
    is_package: bool,
    pkg: &'s Package,
    scopes: Scopes,
    defs: Vec<Option<String>>,
    refused: Vec<Option<String>>,
    reports: Vec<FunctionReport>,
    frames: Vec<Frame>,
    tmp: usize,
    /// Evaluation steps of the statement being emitted (see `atom`).
    pend: Vec<String>,
}

const IND: &str = "  ";

impl<'s> Ctx<'s> {
    fn fresh(&mut self, base: &str) -> String {
        self.tmp += 1;
        format!("t_{base}{}", self.tmp)
    }

    fn line_of(&self, pos: u32) -> usize {
        match self.line_starts.binary_search(&(pos as usize)) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }

    fn frame(&self) -> &Frame {
        self.frames.last().expect("frame")
    }

    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("frame")
    }

    fn scope(&self) -> &Scope {
        &self.scopes.all[self.frame().scope]
    }

    /// How `n` is held in the current function, ignoring class bodies and comprehensions.
    fn bind_of(&self, n: &str) -> Bind {
        let f = self.frame();
        if let Some((_, _)) = f.extra_cells.iter().rev().find(|(p, _)| p == n) {
            return Bind::Cell;
        }
        let sc = self.scope();
        if f.is_module || sc.globals.contains(n) {
            return Bind::Global;
        }
        if sc.cells.contains(n) {
            return Bind::Cell;
        }
        if sc.locals.contains(n) {
            return Bind::Local(f.params.contains(n));
        }
        if let Some(i) = sc.free.iter().position(|x| x == n) {
            return Bind::Cap(i);
        }
        Bind::Global
    }

    fn cell_var(&self, n: &str) -> String {
        if let Some((_, v)) = self.frame().extra_cells.iter().rev().find(|(p, _)| p == n) {
            return v.clone();
        }
        ident(n)
    }

    fn read_outer(&self, n: &str) -> String {
        match self.bind_of(n) {
            Bind::Local(true) => format!("(pure {})", ident(n)),
            Bind::Local(false) => format!("(rd {} {})", ident(n), lean_str(n)),
            Bind::Cell => format!("(cellGet {} {})", self.cell_var(n), lean_str(n)),
            Bind::Cap(i) => format!("(cellGet cap[{i}]! {})", lean_str(n)),
            Bind::Global => format!("(gGet {} {})", self.module, lean_str(n)),
        }
    }

    fn read_name(&self, n: &str) -> R<String> {
        let f = self.frame();
        if let Some((_, v)) = f.comp_vars.iter().rev().find(|(p, _)| p == n) {
            return Ok(format!("(pure {v})"));
        }
        if let Some(c) = f.classes.last()
            && c.locals.contains(n)
        {
            return Ok(format!(
                "(nsGet {} {} {})",
                c.ns,
                lean_str(n),
                self.read_outer(n)
            ));
        }
        Ok(self.read_outer(n))
    }

    /// A statement storing Lean value `v` into name `n`.
    fn write_name(&self, n: &str, v: &str) -> R<String> {
        let f = self.frame();
        if f.comp_vars.iter().any(|(p, _)| p == n) {
            return refuse("assignment to a comprehension variable");
        }
        if let Some(c) = f.classes.last()
            && c.locals.contains(n)
        {
            return Ok(format!("{} := setStr {} {} {v}", c.ns, c.ns, lean_str(n)));
        }
        Ok(match self.bind_of(n) {
            Bind::Local(_) if !f.classes.is_empty() => {
                return refuse("a class body assigns a local of the enclosing function");
            }
            Bind::Local(_) => format!("{} := {v}", ident(n)),
            Bind::Cell => format!("cellSet {} {v}", self.cell_var(n)),
            Bind::Cap(i) => format!("cellSet cap[{i}]! {v}"),
            Bind::Global => format!("gSet {} {} {v}", self.module, lean_str(n)),
        })
    }

    fn del_name(&self, n: &str, out: &mut String, ind: &str) -> R<()> {
        let f = self.frame();
        if let Some(c) = f.classes.last()
            && c.locals.contains(n)
        {
            return refuse("del in a class body");
        }
        match self.bind_of(n) {
            Bind::Local(_) => {
                let _ = writeln!(out, "{ind}discard <| {}", self.read_name(n)?);
                let _ = writeln!(out, "{ind}{} := Val.unbound", ident(n));
            }
            Bind::Cell => {
                let _ = writeln!(out, "{ind}discard <| {}", self.read_name(n)?);
                let _ = writeln!(out, "{ind}cellSet {} Val.unbound", self.cell_var(n));
            }
            Bind::Cap(_) => return refuse("del of a captured variable"),
            Bind::Global => {
                let _ = writeln!(out, "{ind}gDel {} {}", self.module, lean_str(n));
            }
        }
        Ok(())
    }

    // -- expressions, in A-normal form ---------------------------------------------------------
    //
    // `atom` evaluates an expression: it appends `let t ← …` steps (in Python's evaluation
    // order) to `pend` and returns an effect-free Lean `Val` term. Statements flush `pend` before
    // the line that uses the atoms. Where Python delays evaluation (`and`/`or`, conditional
    // expressions, comprehension bodies) the steps go into a nested block. Flat steps keep
    // elaboration linear in the size of the code.

    fn bind(&mut self, base: &str, action: String) -> String {
        let t = self.fresh(base);
        self.pend.push(format!("let {t} ← {action}"));
        t
    }

    /// An action as an atom: `(pure x)` is `x` itself.
    fn act(&mut self, action: String) -> String {
        if let Some(x) = action.strip_prefix("(pure ")
            && matching(action.as_bytes(), 0) == Some(action.len() - 1)
        {
            return x[..x.len() - 1].to_string();
        }
        self.bind("n", action)
    }

    fn flush(&mut self, out: &mut String, ind: &str) {
        for l in self.pend.drain(..) {
            for part in l.split('\n') {
                let _ = writeln!(out, "{ind}{part}");
            }
        }
    }

    /// Write a statement line after the steps it uses.
    fn line(&mut self, out: &mut String, ind: &str, text: &str) {
        self.flush(out, ind);
        let _ = writeln!(out, "{ind}{text}");
    }

    /// Run `f` with its steps collected apart (for a nested block).
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> R<T>) -> R<(Vec<String>, T)> {
        let saved = std::mem::take(&mut self.pend);
        let r = f(self);
        let lines = std::mem::replace(&mut self.pend, saved);
        Ok((lines, r?))
    }

    fn atom(&mut self, e: &Expr) -> R<String> {
        Ok(match e {
            Expr::NoneLiteral(_) => "Val.none".into(),
            Expr::BooleanLiteral(b) => format!("(Val.bool {})", b.value),
            Expr::EllipsisLiteral(_) => "(Val.bi \"Ellipsis\")".into(),
            Expr::NumberLiteral(n) => match &n.value {
                Number::Int(i) => {
                    if let Some(v) = i.as_i64() {
                        format!("(Val.int {v})")
                    } else {
                        let t = i.to_string().replace('_', "");
                        let v = if let Some(h) =
                            t.strip_prefix("0x").or_else(|| t.strip_prefix("0X"))
                        {
                            u128::from_str_radix(h, 16).map_err(|_| "large int literal")?
                        } else {
                            t.parse::<u128>().map_err(|_| "large int literal")?
                        };
                        format!("(Val.int {v})")
                    }
                }
                Number::Float(f) => format!("(Val.float (Float.ofBits {}))", f.to_bits()),
                Number::Complex { .. } => return refuse("complex literal"),
            },
            Expr::StringLiteral(s) => format!("(Val.str {})", lean_str(s.value.to_str())),
            Expr::BytesLiteral(b) => {
                let bs: Vec<u8> = b.value.bytes().collect();
                format!("(bytesLit {})", bytes_str(&bs))
            }
            Expr::FString(f) => self.fstring(f)?,
            Expr::Name(n) => {
                let a = self.read_name(n.id.as_str())?;
                self.act(a)
            }
            Expr::Attribute(a) => {
                let o = self.atom(&a.value)?;
                self.bind("a", format!("getAttr d {o} {}", lean_str(a.attr.as_str())))
            }
            Expr::Subscript(s) => {
                let v = self.atom(&s.value)?;
                let k = self.atom(&s.slice)?;
                self.bind("s", format!("getItem d {v} {k}"))
            }
            Expr::Slice(s) => {
                let part = |cx: &mut Self, x: &Option<Box<Expr>>| -> R<String> {
                    match x {
                        Some(x) => cx.atom(x),
                        None => Ok("Val.none".into()),
                    }
                };
                let lo = part(self, &s.lower)?;
                let hi = part(self, &s.upper)?;
                let st = part(self, &s.step)?;
                self.bind("sl", format!("newSlice {lo} {hi} {st}"))
            }
            Expr::Tuple(t) => format!("(Val.tuple {})", self.elts(&t.elts)?),
            Expr::List(t) => {
                let xs = self.elts(&t.elts)?;
                self.bind("l", format!("newList {xs}"))
            }
            Expr::Set(t) => {
                let xs = self.elts(&t.elts)?;
                self.bind("st", format!("newSet {xs}"))
            }
            Expr::Dict(dct) if dct.items.iter().all(|it| it.key.is_some()) => {
                // CPython evaluates every key and value, then builds the dict.
                let mut parts = vec![];
                for it in &dct.items {
                    let k = self.atom(it.key.as_ref().ok_or("key")?)?;
                    let v = self.atom(&it.value)?;
                    parts.push(format!("({k}, {v})"));
                }
                self.bind("dc", format!("newDict #[{}]", parts.join(", ")))
            }
            Expr::Dict(dct) => {
                let t = self.bind("dc", "newDict #[]".into());
                for it in &dct.items {
                    match &it.key {
                        Some(k) => {
                            let k = self.atom(k)?;
                            let v = self.atom(&it.value)?;
                            self.pend.push(format!("dictSet {t} {k} {v}"));
                        }
                        None => {
                            let m = self.atom(&it.value)?;
                            self.pend.push(format!("dictMerge d {t} {m}"));
                        }
                    }
                }
                t
            }
            Expr::BinOp(b) => {
                let l = self.atom(&b.left)?;
                let r = self.atom(&b.right)?;
                self.bind(
                    "o",
                    format!("binop d {} {l} {r}", lean_str(binop_str(b.op)?)),
                )
            }
            Expr::UnaryOp(u) => {
                let x = self.atom(&u.operand)?;
                match u.op {
                    UnaryOp::Not => {
                        let t = self.bind("tb", format!("truthy d {x}"));
                        format!("(Val.bool !{t})")
                    }
                    UnaryOp::USub => self.bind("o", format!("unop d \"-\" {x}")),
                    UnaryOp::UAdd => self.bind("o", format!("unop d \"+\" {x}")),
                    UnaryOp::Invert => self.bind("o", format!("unop d \"~\" {x}")),
                }
            }
            Expr::BoolOp(b) => self.boolop(b.op, &b.values)?,
            Expr::If(i) => {
                let c = self.atom(&i.test)?;
                let tb = self.bind("tb", format!("truthy d {c}"));
                let (l1, a1) = self.nested(|cx| cx.atom(&i.body))?;
                let (l2, a2) = self.nested(|cx| cx.atom(&i.orelse))?;
                self.bind(
                    "if",
                    format!(
                        "if {tb} then {} else {}",
                        do_term(&l1, &format!("pure {a1}")),
                        do_term(&l2, &format!("pure {a2}"))
                    ),
                )
            }
            Expr::Compare(c) => {
                let a = self.atom(&c.left)?;
                self.compare(c, 0, a)?
            }
            Expr::Call(c) => self.call(c)?,
            Expr::Lambda(l) => {
                let fid = self.lambda(l)?;
                self.closure_value(fid, l.range(), "<lambda>", false)?
            }
            Expr::Named(_) => return refuse("assignment expression"),
            Expr::ListComp(c) => {
                let r = self.comp(c.range(), &c.generators, |cx| {
                    let e = cx.atom(&c.elt)?;
                    Ok(format!("return #[{e}]"))
                })?;
                let xs = self.bind("cx", r);
                self.bind("l", format!("newList {xs}"))
            }
            Expr::SetComp(c) => {
                let t = self.bind("st", "newSet #[]".into());
                let tc = t.clone();
                let r = self.comp(c.range(), &c.generators, move |cx| {
                    let e = cx.atom(&c.elt)?;
                    cx.pend.push(format!("setAdd {tc} {e}"));
                    Ok("return #[]".into())
                })?;
                self.pend.push(format!("discard <| {r}"));
                t
            }
            Expr::DictComp(c) => {
                let t = self.bind("dc", "newDict #[]".into());
                let tc = t.clone();
                let key = c.key.as_ref().ok_or("dict comprehension without a key")?;
                let r = self.comp(c.range(), &c.generators, move |cx| {
                    let k = cx.atom(key)?;
                    let v = cx.atom(&c.value)?;
                    cx.pend.push(format!("dictSet {tc} {k} {v}"));
                    Ok("return #[]".into())
                })?;
                self.pend.push(format!("discard <| {r}"));
                t
            }
            Expr::Generator(g) => self.genexpr(g)?,
            Expr::Yield(y) => {
                if !self.frame().is_gen {
                    return refuse("yield outside a generator");
                }
                let v = match &y.value {
                    Some(v) => self.atom(v)?,
                    None => "Val.none".into(),
                };
                self.bind("y", format!("genYield {v}"))
            }
            Expr::YieldFrom(_) => return refuse("yield from"),
            Expr::Await(_) => return refuse("await"),
            Expr::Starred(_) => return refuse("starred expression here"),
            Expr::TString(_) => return refuse("template string"),
            Expr::IpyEscapeCommand(_) => return refuse("IPython escape"),
        })
    }

    fn boolop(&mut self, op: BoolOp, values: &[Expr]) -> R<String> {
        let (first, rest) = values.split_first().ok_or("empty bool op")?;
        let a = self.atom(first)?;
        if rest.is_empty() {
            return Ok(a);
        }
        let tb = self.bind("tb", format!("truthy d {a}"));
        let (lines, b) = self.nested(|cx| cx.boolop(op, rest))?;
        let later = do_term(&lines, &format!("pure {b}"));
        Ok(match op {
            BoolOp::And => self.bind("and", format!("if {tb} then {later} else pure {a}")),
            BoolOp::Or => self.bind("or", format!("if {tb} then pure {a} else {later}")),
        })
    }

    /// Elements of a display, with `*x` unpacking: an `Array Val` term.
    fn elts(&mut self, elts: &[Expr]) -> R<String> {
        let mut parts: Vec<String> = vec![];
        let mut cur: Vec<String> = vec![];
        for e in elts {
            match e {
                Expr::Starred(s) => {
                    let v = self.atom(&s.value)?;
                    let xs = self.bind("xs", format!("starArgs d {v}"));
                    if !cur.is_empty() {
                        parts.push(format!("#[{}]", cur.join(", ")));
                        cur.clear();
                    }
                    parts.push(xs);
                }
                e => cur.push(self.atom(e)?),
            }
        }
        if !cur.is_empty() || parts.is_empty() {
            parts.push(format!("#[{}]", cur.join(", ")));
        }
        Ok(if parts.len() == 1 {
            parts.pop().unwrap_or_default()
        } else {
            format!("({})", parts.join(" ++ "))
        })
    }

    fn fstring(&mut self, f: &ast::ExprFString) -> R<String> {
        let mut parts: Vec<String> = vec![];
        for part in f.value.iter() {
            match part {
                FStringPart::Literal(l) => parts.push(lean_str(l.as_str())),
                FStringPart::FString(fs) => {
                    for el in fs.elements.iter() {
                        match el {
                            InterpolatedStringElement::Literal(l) => parts.push(lean_str(&l.value)),
                            InterpolatedStringElement::Interpolation(i) => {
                                if i.debug_text.is_some() {
                                    return refuse("f-string = specifier");
                                }
                                let v = self.atom(&i.expression)?;
                                let conv = match i.conversion {
                                    ConversionFlag::None => "none".to_string(),
                                    ConversionFlag::Str => "(some 's')".into(),
                                    ConversionFlag::Repr => "(some 'r')".into(),
                                    ConversionFlag::Ascii => "(some 'a')".into(),
                                };
                                let mut spec = String::new();
                                if let Some(s) = &i.format_spec {
                                    for el2 in s.elements.iter() {
                                        match el2 {
                                            InterpolatedStringElement::Literal(l) => {
                                                spec.push_str(&l.value)
                                            }
                                            _ => return refuse("nested f-string format spec"),
                                        }
                                    }
                                }
                                let s = self.bind(
                                    "fs",
                                    format!("fmtField d {v} {conv} {}", lean_str(&spec)),
                                );
                                parts.push(s);
                            }
                        }
                    }
                }
            }
        }
        Ok(format!("(Val.str (String.join [{}]))", parts.join(", ")))
    }

    /// The comparison `ops[i]` of a chain, its left operand `a` already evaluated.
    fn compare(&mut self, c: &ast::ExprCompare, i: usize, a: String) -> R<String> {
        let b = self.atom(&c.comparators[i])?;
        let r = match c.ops[i] {
            CmpOp::Eq => self.bind("cm", format!("richCmp d \"==\" {a} {b}")),
            CmpOp::NotEq => self.bind("cm", format!("richCmp d \"!=\" {a} {b}")),
            CmpOp::Lt => self.bind("cm", format!("richCmp d \"<\" {a} {b}")),
            CmpOp::LtE => self.bind("cm", format!("richCmp d \"<=\" {a} {b}")),
            CmpOp::Gt => self.bind("cm", format!("richCmp d \">\" {a} {b}")),
            CmpOp::GtE => self.bind("cm", format!("richCmp d \">=\" {a} {b}")),
            CmpOp::Is => format!("(Val.bool {})", self.bind("cb", format!("isSame {a} {b}"))),
            CmpOp::IsNot => format!("(Val.bool !{})", self.bind("cb", format!("isSame {a} {b}"))),
            CmpOp::In => format!(
                "(Val.bool {})",
                self.bind("cb", format!("containsV d {b} {a}"))
            ),
            CmpOp::NotIn => {
                format!(
                    "(Val.bool !{})",
                    self.bind("cb", format!("containsV d {b} {a}"))
                )
            }
        };
        if i + 1 == c.ops.len() {
            return Ok(r);
        }
        let tb = self.bind("tb", format!("truthy d {r}"));
        let (lines, rest) = self.nested(|cx| cx.compare(c, i + 1, b))?;
        Ok(self.bind(
            "ch",
            format!(
                "if {tb} then {} else pure {r}",
                do_term(&lines, &format!("pure {rest}"))
            ),
        ))
    }

    fn call_args(&mut self, a: &ast::Arguments) -> R<(String, String)> {
        let args = self.elts(&a.args)?;
        let mut kws: Vec<String> = vec![];
        let mut cur: Vec<String> = vec![];
        for k in a.keywords.iter() {
            match &k.arg {
                Some(n) => {
                    let v = self.atom(&k.value)?;
                    cur.push(format!("({}, {v})", lean_str(n.as_str())));
                }
                None => {
                    if !cur.is_empty() {
                        kws.push(format!("#[{}]", cur.join(", ")));
                        cur.clear();
                    }
                    if let Expr::Call(c) = &k.value
                        && let Expr::Name(n) = &*c.func
                        && n.id.as_str() == "globals"
                        && c.arguments.args.is_empty()
                        && matches!(self.bind_of("globals"), Bind::Global)
                    {
                        let g = self.bind("kw", format!("globalsKw {}", self.module));
                        kws.push(g);
                    } else {
                        let m = self.atom(&k.value)?;
                        let g = self.bind("kw", format!("starKw d {m}"));
                        kws.push(g);
                    }
                }
            }
        }
        if !cur.is_empty() || kws.is_empty() {
            kws.push(format!("#[{}]", cur.join(", ")));
        }
        let kw = if kws.len() == 1 {
            kws.pop().unwrap_or_default()
        } else {
            format!("({})", kws.join(" ++ "))
        };
        Ok((args, kw))
    }

    fn call(&mut self, c: &ast::ExprCall) -> R<String> {
        if let Expr::Name(n) = &*c.func {
            let name = n.id.as_str();
            let unshadowed = matches!(self.bind_of(name), Bind::Global)
                && !self.frame().comp_vars.iter().any(|(p, _)| p == name)
                && !self
                    .frame()
                    .classes
                    .last()
                    .is_some_and(|cl| cl.locals.contains(name));
            if unshadowed && name == "super" && c.arguments.args.is_empty() {
                let first = self
                    .frame()
                    .first_param
                    .clone()
                    .ok_or("super() without arguments outside a method")?;
                let cls = self.read_outer("__class__");
                let cls = self.act(cls);
                let obj = self.read_outer(&first);
                let obj = self.act(obj);
                return Ok(self.bind("sup", format!("superOf {cls} {obj}")));
            }
            if unshadowed && ["globals", "locals", "vars", "eval", "exec"].contains(&name) {
                return refuse(format!("{name}()"));
            }
        }
        if let Expr::Attribute(a) = &*c.func {
            let o = self.atom(&a.value)?;
            let (args, kw) = self.call_args(&c.arguments)?;
            return Ok(self.bind(
                "r",
                format!("callMethod d {o} {} {args} {kw}", lean_str(a.attr.as_str())),
            ));
        }
        let f = self.atom(&c.func)?;
        let (args, kw) = self.call_args(&c.arguments)?;
        Ok(self.bind("r", format!("callV d {f} {args} {kw}")))
    }

    /// The loops of a comprehension as nested `compFlat` calls (an action returning
    /// `Array Val`); `inner` emits the innermost body's steps and returns its last line.
    fn comp(
        &mut self,
        r: TextRange,
        gens: &[ast::Comprehension],
        inner: impl FnOnce(&mut Self) -> R<String>,
    ) -> R<String> {
        let sid = *self
            .scopes
            .by_range
            .get(&key(r))
            .ok_or("comprehension scope")?;
        if let Some(e) = self.scopes.all[sid].errors.first() {
            return refuse(e.clone());
        }
        let depth = self.frame().comp_vars.len();
        let first = self.atom(&gens[0].iter)?;
        let res = self.comp_level(gens, 0, first, inner);
        self.frame_mut().comp_vars.truncate(depth);
        res
    }

    fn comp_level(
        &mut self,
        gens: &[ast::Comprehension],
        i: usize,
        it: String,
        inner: impl FnOnce(&mut Self) -> R<String>,
    ) -> R<String> {
        let g = &gens[i];
        if g.is_async {
            return refuse("async comprehension");
        }
        let v = self.fresh("v");
        let (lines, tail) = self.nested(|cx| {
            cx.comp_target(&g.target, &v)?;
            for cond in &g.ifs {
                let c = cx.atom(cond)?;
                let tb = cx.bind("tb", format!("truthy d {c}"));
                cx.pend.push(format!("if !{tb} then return #[]"));
            }
            if i + 1 < gens.len() {
                let next_it = cx.atom(&gens[i + 1].iter)?;
                cx.comp_level(gens, i + 1, next_it, inner)
            } else {
                inner(cx)
            }
        })?;
        let mut body = String::new();
        for l in lines.iter().chain(std::iter::once(&tail)) {
            for part in l.split('\n') {
                let _ = write!(body, "\n    {part}");
            }
        }
        Ok(format!("compFlat d {it} (fun {v} => do{body})"))
    }

    fn comp_target(&mut self, t: &Expr, v: &str) -> R<()> {
        match t {
            Expr::Name(n) => {
                let lean = self.fresh(&format!("{}_", sanitize(n.id.as_str())));
                self.pend.push(format!("let {lean} := {v}"));
                self.frame_mut().comp_vars.push((n.id.to_string(), lean));
            }
            Expr::Tuple(_) | Expr::List(_) => {
                let elts = match t {
                    Expr::Tuple(t) => &t.elts,
                    Expr::List(t) => &t.elts,
                    _ => return refuse("comprehension target"),
                };
                if elts.iter().any(|e| matches!(e, Expr::Starred(_))) {
                    return refuse("starred comprehension target");
                }
                let u = self.bind("u", format!("unpack d {v} {}", elts.len()));
                for (i, e) in elts.iter().enumerate() {
                    self.comp_target(e, &format!("{u}[{i}]!"))?;
                }
            }
            _ => return refuse("comprehension target"),
        }
        Ok(())
    }

    fn genexpr(&mut self, g: &ast::ExprGenerator) -> R<String> {
        let sid = *self
            .scopes
            .by_range
            .get(&key(g.range()))
            .ok_or("generator scope")?;
        let first = self.atom(&g.generators[0].iter)?;
        let qual = format!("{}.<genexpr>", self.frame().qualname);
        let qual = qual.trim_start_matches('.').to_string();
        let line = self.line_of(g.range().start().to_u32());
        let fid = self.emit_function(sid, "<genexpr>", &qual, line, 1, None, |cx| {
            let mut out = String::new();
            let depth = cx.frame().comp_vars.len();
            cx.pend.push("let x__0 := args[0]!".into());
            let r = cx.comp_level(&g.generators, 0, "x__0".into(), |cx| {
                let e = cx.atom(&g.elt)?;
                cx.pend.push(format!("discard <| genYield {e}"));
                Ok("return #[]".into())
            });
            cx.frame_mut().comp_vars.truncate(depth);
            let r = r?;
            cx.line(&mut out, "    ", &format!("discard <| {r}"));
            Ok(out)
        })?;
        let f = self.closure_value(fid, g.range(), "<genexpr>", true)?;
        let it = self.bind("it", format!("iterV d {first}"));
        Ok(self.bind("g", format!("callV d {f} #[{it}] #[]")))
    }

    /// A function value for function `fid` (scope keyed by range `r`): captures, no defaults.
    fn closure_value(&mut self, fid: usize, r: TextRange, name: &str, is_gen: bool) -> R<String> {
        let caps = self.captures(r)?;
        let qual = format!("{}.{}", self.frame().qualname, name);
        let qual = qual.trim_start_matches('.').to_string();
        Ok(self.bind(
            "fn",
            format!(
                "newFunc {} {fid} {} {} {caps} #[] {is_gen}",
                self.module,
                lean_str(name),
                lean_str(&qual)
            ),
        ))
    }

    /// The capture array for the function whose scope is keyed by `r`.
    fn captures(&self, r: TextRange) -> R<String> {
        let sid = *self.scopes.by_range.get(&key(r)).ok_or("scope")?;
        let mut parts = vec![];
        for n in &self.scopes.all[sid].free {
            if self.frame().comp_vars.iter().any(|(p, _)| p == n) {
                return refuse(format!("a closure captures comprehension variable {n}"));
            }
            parts.push(match self.bind_of(n) {
                Bind::Cell => self.cell_var(n),
                Bind::Cap(i) => format!("cap[{i}]!"),
                _ => return refuse(format!("capture of {n}")),
            });
        }
        Ok(format!("#[{}]", parts.join(", ")))
    }

    fn lambda(&mut self, l: &ast::ExprLambda) -> R<usize> {
        let sid = *self
            .scopes
            .by_range
            .get(&key(l.range()))
            .ok_or("lambda scope")?;
        let qual = format!("{}.<lambda>", self.frame().qualname);
        let qual = qual.trim_start_matches('.').to_string();
        let line = self.line_of(l.range().start().to_u32());
        let empty = ast::Parameters {
            range: TextRange::default(),
            node_index: Default::default(),
            posonlyargs: Default::default(),
            args: Default::default(),
            vararg: None,
            kwonlyargs: Default::default(),
            kwarg: None,
        };
        let params = l.parameters.as_deref().unwrap_or(&empty);
        self.emit_function(sid, "<lambda>", &qual, line, 1, Some(params), |cx| {
            let a = cx.atom(&l.body)?;
            let mut out = String::new();
            cx.line(&mut out, "    ", &format!("return {a}"));
            Ok(out)
        })
    }

    /// Defaults of a parameter list, evaluated now: an `Array (Option Val)` term.
    fn defaults(&mut self, p: &ast::Parameters) -> R<String> {
        let mut parts = vec![];
        for a in p.posonlyargs.iter().chain(&p.args).chain(&p.kwonlyargs) {
            parts.push(match &a.default {
                Some(e) => format!("some {}", self.atom(e)?),
                None => "none".into(),
            });
        }
        Ok(format!("#[{}]", parts.join(", ")))
    }

    /// Emit a function definition in a new frame for scope `sid`; refusals are recorded, not
    /// returned.
    #[allow(clippy::too_many_arguments)]
    fn emit_function(
        &mut self,
        sid: usize,
        name: &str,
        qualname: &str,
        line: usize,
        lines: usize,
        params: Option<&ast::Parameters>,
        body: impl FnOnce(&mut Self) -> R<String>,
    ) -> R<usize> {
        let fid = self.defs.len();
        self.defs.push(None);
        self.refused.push(None);
        let saved_pend = std::mem::take(&mut self.pend);
        let mut pnames: Vec<String> = vec![];
        let (mut npos, mut nposonly, mut has_var, mut has_kw) = (0, 0, false, false);
        let mut slot_names: Vec<String> = vec![];
        if let Some(p) = params {
            nposonly = p.posonlyargs.len();
            for a in p.posonlyargs.iter().chain(&p.args) {
                pnames.push(a.parameter.name.to_string());
            }
            npos = pnames.len();
            slot_names = pnames.clone();
            if let Some(v) = &p.vararg {
                has_var = true;
                slot_names.push(v.name.to_string());
            }
            for a in p.kwonlyargs.iter() {
                pnames.push(a.parameter.name.to_string());
                slot_names.push(a.parameter.name.to_string());
            }
            if let Some(v) = &p.kwarg {
                has_kw = true;
                slot_names.push(v.name.to_string());
            }
        }
        let is_gen = self.scopes.all[sid].is_gen;
        self.frames.push(Frame {
            scope: sid,
            is_module: false,
            params: slot_names.iter().cloned().collect(),
            comp_vars: vec![],
            classes: vec![],
            extra_cells: vec![],
            handlers: vec![],
            loops: vec![],
            is_gen,
            first_param: pnames.first().cloned(),
            qualname: qualname.to_string(),
        });
        let result: R<String> = (|| {
            if let Some(e) = self.scopes.all[sid].errors.first() {
                return refuse(e.clone());
            }
            let mut out = String::new();
            let i2 = format!("{IND}{IND}");
            if params.is_some() {
                let names: Vec<String> = pnames.iter().map(|n| lean_str(n)).collect();
                let _ = writeln!(
                    out,
                    "{i2}let ps ← bindArgs {} #[{}] {nposonly} {npos} {has_var} {has_kw} defs args kw",
                    lean_str(qualname),
                    names.join(", ")
                );
            }
            let sc = &self.scopes.all[sid];
            for (i, n) in slot_names.iter().enumerate() {
                if sc.cells.contains(n) {
                    let _ = writeln!(out, "{i2}let {} ← cellNew ps[{i}]!", ident(n));
                } else {
                    let _ = writeln!(out, "{i2}let mut {} := ps[{i}]!", ident(n));
                }
            }
            for n in &sc.locals {
                if slot_names.contains(n) {
                    continue;
                }
                if sc.cells.contains(n) {
                    let _ = writeln!(out, "{i2}let {} ← cellNew Val.unbound", ident(n));
                } else {
                    let _ = writeln!(out, "{i2}let mut {} : Val := Val.unbound", ident(n));
                }
            }
            out.push_str(&body(self)?);
            Ok(out)
        })();
        self.frames.pop();
        self.pend = saved_pend;
        match result {
            Ok(text) => {
                let ends_in_return = text
                    .lines()
                    .last()
                    .is_some_and(|l| l.starts_with("    return "));
                let tail = if ends_in_return {
                    ""
                } else {
                    "    return Val.none\n"
                };
                self.defs[fid] = Some(format!(
                    "def f{fid} (d : Dispatch) (cap : Array Val) (defs : Array (Option Val)) (args : Array Val) (kw : Array (String × Val)) : PY Val := do\n  let _ := cap; let _ := defs; let _ := args; let _ := kw\n  do\n{text}{tail}"
                ));
                if !name.starts_with('<') {
                    self.reports.push(FunctionReport {
                        name: qualname.into(),
                        line,
                        lines,
                        translated: true,
                        reason: None,
                    });
                }
            }
            Err(why) => {
                self.refused[fid] = Some(why.clone());
                if !name.starts_with('<') {
                    self.reports.push(FunctionReport {
                        name: qualname.into(),
                        line,
                        lines,
                        translated: false,
                        reason: Some(why),
                    });
                }
            }
        }
        Ok(fid)
    }

    // -- statements --------------------------------------------------------------------------

    fn block(&mut self, stmts: &[Stmt], out: &mut String, ind: &str) -> R<()> {
        let start = out.len();
        for s in stmts {
            self.stmt(s, out, ind)?;
        }
        if out.len() == start {
            let _ = writeln!(out, "{ind}pure ()");
        }
        Ok(())
    }

    /// Store atom `v` into an assignment target.
    fn assign(&mut self, t: &Expr, v: &str, out: &mut String, ind: &str) -> R<()> {
        match t {
            Expr::Name(n) => {
                let w = self.write_name(n.id.as_str(), v)?;
                self.line(out, ind, &w);
            }
            Expr::Attribute(a) => {
                let o = self.atom(&a.value)?;
                self.line(
                    out,
                    ind,
                    &format!("setAttr d {o} {} {v}", lean_str(a.attr.as_str())),
                );
            }
            Expr::Subscript(s) => {
                let o = self.atom(&s.value)?;
                let k = self.atom(&s.slice)?;
                self.line(out, ind, &format!("setItem d {o} {k} {v}"));
            }
            Expr::Tuple(_) | Expr::List(_) => {
                let elts = match t {
                    Expr::Tuple(t) => &t.elts,
                    Expr::List(t) => &t.elts,
                    _ => return refuse("assignment target"),
                };
                let star = elts.iter().position(|e| matches!(e, Expr::Starred(_)));
                let u = match star {
                    None => self.bind("u", format!("unpack d {v} {}", elts.len())),
                    Some(si) => {
                        let after = elts.len() - si - 1;
                        self.bind("u", format!("unpackStar d {v} {si} {after}"))
                    }
                };
                for (i, e) in elts.iter().enumerate() {
                    let e = match e {
                        Expr::Starred(s) => &*s.value,
                        e => e,
                    };
                    self.assign(e, &format!("{u}[{i}]!"), out, ind)?;
                }
            }
            _ => return refuse("assignment target"),
        }
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt, out: &mut String, ind: &str) -> R<()> {
        let r = self.stmt_inner(s, out, ind);
        if r.is_err() {
            self.pend.clear();
        } else {
            self.flush(out, ind);
        }
        r
    }

    fn stmt_inner(&mut self, s: &Stmt, out: &mut String, ind: &str) -> R<()> {
        let inner = format!("{ind}{IND}");
        match s {
            Stmt::Pass(_) => {}
            Stmt::Expr(e) => {
                // Docstrings and other constants evaluate to nothing observable.
                if matches!(
                    &*e.value,
                    Expr::StringLiteral(_) | Expr::NumberLiteral(_) | Expr::EllipsisLiteral(_)
                ) {
                    return Ok(());
                }
                let _ = self.atom(&e.value)?;
                self.flush(out, ind);
            }
            Stmt::Assign(a) => {
                let v = self.atom(&a.value)?;
                for target in &a.targets {
                    self.assign(target, &v, out, ind)?;
                }
            }
            Stmt::AnnAssign(a) => {
                if let Some(cl) = self.frame().classes.last()
                    && let Expr::Name(n) = &*a.target
                {
                    let ann = cl.ann.clone();
                    self.line(
                        out,
                        ind,
                        &format!("{ann} := {ann}.push {}", lean_str(n.id.as_str())),
                    );
                }
                if let Some(v) = &a.value {
                    let v = self.atom(v)?;
                    self.assign(&a.target, &v, out, ind)?;
                }
            }
            Stmt::AugAssign(a) => {
                let op = lean_str(binop_str(a.op)?);
                match &*a.target {
                    Expr::Name(n) => {
                        let cur = self.read_name(n.id.as_str())?;
                        let cur = self.act(cur);
                        let v = self.atom(&a.value)?;
                        let t = self.bind("ia", format!("inplace d {op} {cur} {v}"));
                        let w = self.write_name(n.id.as_str(), &t)?;
                        self.line(out, ind, &w);
                    }
                    Expr::Attribute(at) => {
                        let o = self.atom(&at.value)?;
                        let name = lean_str(at.attr.as_str());
                        let cur = self.bind("a", format!("getAttr d {o} {name}"));
                        let v = self.atom(&a.value)?;
                        let t = self.bind("ia", format!("inplace d {op} {cur} {v}"));
                        self.line(out, ind, &format!("setAttr d {o} {name} {t}"));
                    }
                    Expr::Subscript(sb) => {
                        let o = self.atom(&sb.value)?;
                        let k = self.atom(&sb.slice)?;
                        let cur = self.bind("s", format!("getItem d {o} {k}"));
                        let v = self.atom(&a.value)?;
                        let t = self.bind("ia", format!("inplace d {op} {cur} {v}"));
                        self.line(out, ind, &format!("setItem d {o} {k} {t}"));
                    }
                    _ => return refuse("augmented assignment target"),
                }
            }
            Stmt::Delete(dl) => {
                for t in &dl.targets {
                    match t {
                        Expr::Name(n) => self.del_name(n.id.as_str(), out, ind)?,
                        Expr::Attribute(a) => {
                            let o = self.atom(&a.value)?;
                            self.line(
                                out,
                                ind,
                                &format!("delAttr d {o} {}", lean_str(a.attr.as_str())),
                            );
                        }
                        Expr::Subscript(sb) => {
                            let o = self.atom(&sb.value)?;
                            let k = self.atom(&sb.slice)?;
                            self.line(out, ind, &format!("delItem d {o} {k}"));
                        }
                        _ => return refuse("del target"),
                    }
                }
            }
            Stmt::Return(r) => {
                if self.frame().is_module {
                    return refuse("return at module level");
                }
                if !self.frame().classes.is_empty() {
                    return refuse("return in a class body");
                }
                match &r.value {
                    Some(v) => {
                        if self.frame().is_gen {
                            return refuse("return with a value in a generator");
                        }
                        let a = self.atom(v)?;
                        self.line(out, ind, &format!("return {a}"));
                    }
                    None => self.line(out, ind, "return Val.none"),
                }
            }
            Stmt::If(i) => {
                let c = self.atom(&i.test)?;
                self.line(out, ind, &format!("if (← truthy d {c}) then"));
                self.block(&i.body, out, &inner)?;
                self.elifs(&i.elif_else_clauses, out, ind)?;
            }
            Stmt::While(w) => {
                // A nested block, so the loop's flags do not outlive it.
                let _ = writeln!(out, "{ind}do");
                let ind = &inner;
                let inner = format!("{ind}{IND}");
                let end = self.fresh("end");
                let brk = self.fresh("brk");
                let _ = writeln!(out, "{ind}let mut {end} := false");
                let _ = writeln!(out, "{ind}let mut {brk} := false");
                let _ = writeln!(out, "{ind}for _ in [0:loopBound] do");
                let t = self.atom(&w.test)?;
                self.line(out, &inner, &format!("if !(← truthy d {t}) then"));
                let _ = writeln!(out, "{inner}{IND}{end} := true");
                let _ = writeln!(out, "{inner}{IND}break");
                self.frame_mut().loops.push(brk.clone());
                let r = self.block(&w.body, out, &inner);
                self.frame_mut().loops.pop();
                r?;
                let _ = writeln!(out, "{ind}if !{end} && !{brk} then throw .fuel");
                if !w.orelse.is_empty() {
                    let _ = writeln!(out, "{ind}if {end} then");
                    self.block(&w.orelse, out, &inner)?;
                }
            }
            Stmt::For(f) => {
                if f.is_async {
                    return refuse("async for");
                }
                let src = self.atom(&f.iter)?;
                let _ = self.line(out, ind, "do");
                let ind = &inner;
                let inner = format!("{ind}{IND}");
                let it = self.fresh("it");
                let end = self.fresh("end");
                let brk = self.fresh("brk");
                let v = self.fresh("v");
                let _ = writeln!(out, "{ind}let {it} ← iterV d {src}");
                let _ = writeln!(out, "{ind}let mut {end} := false");
                let _ = writeln!(out, "{ind}let mut {brk} := false");
                let _ = writeln!(out, "{ind}for _ in [0:loopBound] do");
                let _ = writeln!(out, "{inner}match (← nextV d {it}) with");
                let _ = writeln!(out, "{inner}| none =>");
                let _ = writeln!(out, "{inner}{IND}{end} := true");
                let _ = writeln!(out, "{inner}{IND}break");
                let _ = writeln!(out, "{inner}| some {v} =>");
                let body_ind = format!("{inner}{IND}");
                self.assign(&f.target, &v, out, &body_ind)?;
                self.frame_mut().loops.push(brk.clone());
                let r = self.block(&f.body, out, &body_ind);
                self.frame_mut().loops.pop();
                r?;
                let _ = writeln!(out, "{ind}if !{end} && !{brk} then throw .fuel");
                if !f.orelse.is_empty() {
                    let _ = writeln!(out, "{ind}if {end} then");
                    self.block(&f.orelse, out, &inner)?;
                }
            }
            Stmt::Break(_) => {
                let brk = self
                    .frame()
                    .loops
                    .last()
                    .cloned()
                    .ok_or("break outside a loop")?;
                let _ = writeln!(out, "{ind}{brk} := true");
                let _ = writeln!(out, "{ind}break");
            }
            Stmt::Continue(_) => {
                if self.frame().loops.is_empty() {
                    return refuse("continue outside a loop");
                }
                let _ = writeln!(out, "{ind}continue");
            }
            Stmt::Raise(r) => match &r.exc {
                None => {
                    let h = self
                        .frame()
                        .handlers
                        .last()
                        .cloned()
                        .ok_or("bare raise outside an except clause")?;
                    let _ = writeln!(out, "{ind}throw (.raise {h})");
                }
                Some(e) => {
                    let a = self.atom(e)?;
                    let t = self.bind("x", format!("mkRaise d {a}"));
                    if let Some(c) = &r.cause {
                        let c = self.atom(c)?;
                        self.pend.push(format!("raiseCause d {c}"));
                    }
                    self.line(out, ind, &format!("throw (.raise {t})"));
                }
            },
            Stmt::Assert(a) => {
                let t = self.atom(&a.test)?;
                self.line(out, ind, &format!("if !(← truthy d {t}) then"));
                match &a.msg {
                    Some(m) => {
                        let m = self.atom(m)?;
                        self.line(out, &inner, &format!("assertFail d (some {m})"));
                    }
                    None => {
                        let _ = writeln!(out, "{inner}assertFail d none");
                    }
                }
            }
            Stmt::Try(t) => self.try_stmt(t, out, ind)?,
            Stmt::With(w) => self.with_stmt(w, 0, out, ind)?,
            Stmt::FunctionDef(f) => self.def_stmt(f, out, ind)?,
            Stmt::ClassDef(c) => self.class_stmt(c, out, ind)?,
            Stmt::Import(i) => {
                for a in &i.names {
                    let full = a.name.as_str();
                    let top = full.split('.').next().unwrap_or(full);
                    if self.pkg.index_of(top).is_some() {
                        // `import a.b` imports `a`, then `a.b` (set on `a`), and binds `a`.
                        let vals = self.import_chain(full)?;
                        let v = match &a.asname {
                            Some(_) => vals.last().cloned().unwrap_or_default(),
                            None => vals[0].clone(),
                        };
                        let bound = a.asname.as_ref().map(|n| n.as_str()).unwrap_or(top);
                        let w = self.write_name(bound, &v)?;
                        self.line(out, ind, &w);
                    } else {
                        let (bound, val) = match &a.asname {
                            Some(n) => (n.to_string(), full.to_string()),
                            None => (top.to_string(), top.to_string()),
                        };
                        let w =
                            self.write_name(&bound, &format!("(Val.ext {})", lean_str(&val)))?;
                        self.line(out, ind, &w);
                    }
                }
            }
            Stmt::ImportFrom(i) => {
                let base = self.resolve_from(i)?;
                let in_pkg = self.pkg.index_of(&base);
                if in_pkg.is_some() {
                    self.import_chain(&base)?;
                }
                for a in &i.names {
                    let name = a.name.as_str();
                    let bound = a.asname.as_ref().map(|n| n.as_str()).unwrap_or(name);
                    if name == "*" {
                        if !self.frame().is_module {
                            return refuse("import * in a function");
                        }
                        let idx = in_pkg.ok_or("import * from outside the package")?;
                        let kvs =
                            self.bind("kvs", format!("importStar d {idx} {}", lean_str(&base)));
                        self.line(
                            out,
                            ind,
                            &format!("for kv in {kvs} do gSet {} kv.1 kv.2", self.module),
                        );
                        continue;
                    }
                    let sub = format!("{base}.{name}");
                    let val = if let Some(idx) = in_pkg {
                        if self.pkg.index_of(&sub).is_some() {
                            let vals = self.import_chain(&sub)?;
                            vals.last().cloned().unwrap_or_default()
                        } else {
                            self.bind(
                                "i",
                                format!(
                                    "importFrom d {idx} {} {}",
                                    lean_str(&base),
                                    lean_str(name)
                                ),
                            )
                        }
                    } else if let Some(v) = modelled_import(&base, name) {
                        v
                    } else {
                        format!("(Val.ext {})", lean_str(&sub))
                    };
                    let w = self.write_name(bound, &val)?;
                    self.line(out, ind, &w);
                }
            }
            Stmt::Global(_) | Stmt::Nonlocal(_) => {}
            Stmt::Match(_) => return refuse("match statement"),
            Stmt::TypeAlias(_) => return refuse("type alias statement"),
            Stmt::IpyEscapeCommand(_) => return refuse("IPython escape"),
        }
        Ok(())
    }

    /// Import package module `dotted` as Python does: each enclosing package first, each
    /// submodule set as an attribute of its parent. The module values, outermost first.
    fn import_chain(&mut self, dotted: &str) -> R<Vec<String>> {
        let mut prefix = String::new();
        let mut vals: Vec<String> = vec![];
        for part in dotted.split('.') {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(part);
            let pi = self
                .pkg
                .index_of(&prefix)
                .ok_or("import of a module outside the package")?;
            let pv = self.bind("m", format!("ensureModule d {pi} {}", lean_str(&prefix)));
            if let Some(p) = vals.last() {
                self.pend
                    .push(format!("setAttr d {p} {} {pv}", lean_str(part)));
            }
            vals.push(pv);
        }
        Ok(vals)
    }

    fn elifs(&mut self, clauses: &[ast::ElifElseClause], out: &mut String, ind: &str) -> R<()> {
        let Some((first, rest)) = clauses.split_first() else {
            return Ok(());
        };
        let inner = format!("{ind}{IND}");
        let _ = writeln!(out, "{ind}else");
        match &first.test {
            None => self.block(&first.body, out, &inner)?,
            Some(t) => {
                let t = self.atom(t)?;
                self.line(out, &inner, &format!("if (← truthy d {t}) then"));
                self.block(&first.body, out, &format!("{inner}{IND}"))?;
                self.elifs(rest, out, &inner)?;
            }
        }
        Ok(())
    }

    fn resolve_from(&self, i: &ast::StmtImportFrom) -> R<String> {
        let module = i.module.as_ref().map(|m| m.as_str().to_string());
        if i.level == 0 {
            return module.ok_or_else(|| "import from nothing".into());
        }
        let mut parts: Vec<&str> = self.dotted.split('.').collect();
        if !self.is_package {
            parts.pop();
        }
        for _ in 1..i.level {
            if parts.pop().is_none() {
                return refuse("relative import beyond the top package");
            }
        }
        let mut base = parts.join(".");
        if let Some(m) = module {
            if !base.is_empty() {
                base.push('.');
            }
            base.push_str(&m);
        }
        Ok(base)
    }

    fn try_stmt(&mut self, t: &ast::StmtTry, out: &mut String, ind: &str) -> R<()> {
        if t.is_star {
            return refuse("except*");
        }
        let has_fin = !t.finalbody.is_empty();
        let has_else = !t.orelse.is_empty();
        let wrapped;
        let ind = if has_else {
            let _ = writeln!(out, "{ind}do");
            wrapped = format!("{ind}{IND}");
            &wrapped
        } else {
            ind
        };
        let inner = format!("{ind}{IND}");
        let ok = self.fresh("ok");
        if has_else {
            let _ = writeln!(out, "{ind}let mut {ok} := false");
        }
        let (body_ind, outer) = if has_fin {
            let _ = writeln!(out, "{ind}try");
            (format!("{inner}{IND}"), inner.clone())
        } else {
            (inner.clone(), ind.to_string())
        };
        if !t.handlers.is_empty() {
            let _ = writeln!(out, "{outer}try");
            self.block(&t.body, out, &body_ind)?;
            if has_else {
                let _ = writeln!(out, "{body_ind}{ok} := true");
            }
            let e = self.fresh("e");
            let ev = self.fresh("ev");
            let _ = writeln!(out, "{outer}catch {e} =>");
            let _ = writeln!(out, "{outer}{IND}match {e} with");
            let _ = writeln!(out, "{outer}{IND}| .raise {ev} =>");
            let hind = format!("{outer}{IND}{IND}");
            self.handlers(&t.handlers, &e, &ev, out, &hind)?;
            let _ = writeln!(out, "{outer}{IND}| {e}o => throw {e}o");
            if has_else {
                let _ = writeln!(out, "{outer}if {ok} then");
                self.block(&t.orelse, out, &format!("{outer}{IND}"))?;
            }
        } else {
            self.block(&t.body, out, &outer)?;
            if has_else {
                self.block(&t.orelse, out, &outer)?;
            }
        }
        if has_fin {
            let _ = writeln!(out, "{ind}finally");
            let mut fb = String::new();
            self.block(&t.finalbody, &mut fb, &inner)?;
            if fb.contains("return ") || fb.contains("break") || fb.contains("continue") {
                return refuse("return/break/continue in a finally block");
            }
            out.push_str(&fb);
        }
        Ok(())
    }

    fn handlers(
        &mut self,
        hs: &[ast::ExceptHandler],
        e: &str,
        ev: &str,
        out: &mut String,
        ind: &str,
    ) -> R<()> {
        let Some((first, rest)) = hs.split_first() else {
            let _ = writeln!(out, "{ind}throw {e}");
            return Ok(());
        };
        let ast::ExceptHandler::ExceptHandler(h) = first;
        let inner = format!("{ind}{IND}");
        let mut body = String::new();
        if let Some(n) = &h.name {
            let w = self.write_name(n.as_str(), ev)?;
            let _ = writeln!(body, "{inner}{w}");
        }
        self.frame_mut().handlers.push(ev.to_string());
        let r = self.block(&h.body, &mut body, &inner);
        self.frame_mut().handlers.pop();
        r?;
        if let Some(n) = &h.name {
            // `except E as n` deletes `n` at the end of the clause.
            let last = body.lines().last().unwrap_or("").trim_start().to_string();
            if !(last.starts_with("return")
                || last.starts_with("throw")
                || last == "break"
                || last == "continue")
            {
                let w = self.write_name(n.as_str(), "Val.unbound")?;
                let _ = writeln!(body, "{inner}{w}");
            }
        }
        match &h.type_ {
            None => {
                let _ = writeln!(out, "{ind}if true then");
                out.push_str(&body);
                let _ = writeln!(out, "{ind}else");
                let _ = writeln!(out, "{inner}throw {e}");
            }
            Some(ty) => {
                let t = self.atom(ty)?;
                self.line(out, ind, &format!("if (← excMatches d {ev} {t}) then"));
                out.push_str(&body);
                let _ = writeln!(out, "{ind}else");
                self.handlers(rest, e, ev, out, &inner)?;
            }
        }
        Ok(())
    }

    fn with_stmt(&mut self, w: &ast::StmtWith, i: usize, out: &mut String, ind: &str) -> R<()> {
        if w.is_async {
            return refuse("async with");
        }
        if i == w.items.len() {
            return self.block(&w.body, out, ind);
        }
        let item = &w.items[i];
        let ex = self.fresh("ex");
        let en = self.fresh("en");
        let raised = self.fresh("raised");
        let cm = self.atom(&item.context_expr)?;
        // A nested block for the flag that says whether `__exit__` already ran.
        self.line(out, ind, "do");
        let ind = &format!("{ind}{IND}");
        let _ = writeln!(out, "{ind}let ({ex}, {en}) ← withEnter d {cm}");
        let _ = writeln!(out, "{ind}let mut {raised} := false");
        let inner = format!("{ind}{IND}");
        let _ = writeln!(out, "{ind}try");
        let mut body = String::new();
        if let Some(v) = &item.optional_vars {
            self.assign(v, &en, &mut body, &inner)?;
        }
        self.with_stmt(w, i + 1, &mut body, &inner)?;
        if body.contains("return ") || body.contains("break") || body.contains("continue") {
            return refuse("return/break/continue inside with");
        }
        out.push_str(&body);
        let e = self.fresh("e");
        let _ = writeln!(out, "{ind}catch {e} =>");
        let _ = writeln!(out, "{inner}match {e} with");
        let _ = writeln!(out, "{inner}| .raise {e}v =>");
        let _ = writeln!(out, "{inner}{IND}{raised} := true");
        let _ = writeln!(
            out,
            "{inner}{IND}if !(← withExit d {ex} (some {e}v)) then throw {e}"
        );
        let _ = writeln!(out, "{inner}| {e}o => throw {e}o");
        // The normal exit runs after the try, so an exception from `__exit__(None, None, None)`
        // is not fed back to `__exit__`.
        let _ = writeln!(
            out,
            "{ind}if !{raised} then discard <| withExit d {ex} none"
        );
        Ok(())
    }

    fn def_stmt(&mut self, f: &ast::StmtFunctionDef, out: &mut String, ind: &str) -> R<()> {
        let name = f.name.as_str();
        let line = self.line_of(f.range().start().to_u32());
        let lines = self.line_of(f.range().end().to_u32()) + 1 - line;
        if f.is_async {
            self.reports.push(FunctionReport {
                name: name.into(),
                line,
                lines,
                translated: false,
                reason: Some("async function".into()),
            });
            return refuse("async function");
        }
        let mut decs = vec![];
        for d in &f.decorator_list {
            decs.push(self.atom(&d.expression)?);
        }
        let defs = self.defaults(&f.parameters)?;
        let sid = *self
            .scopes
            .by_range
            .get(&key(f.range()))
            .ok_or("function scope")?;
        let qual = if self.frame().is_module && self.frame().classes.is_empty() {
            name.to_string()
        } else if !self.frame().classes.is_empty() {
            format!("{}{name}", self.class_qual_prefix())
        } else {
            format!("{}.<locals>.{name}", self.frame().qualname)
        };
        let fid = self.emit_function(sid, name, &qual, line, lines, Some(&f.parameters), |cx| {
            let mut out = String::new();
            cx.block(&f.body, &mut out, &format!("{IND}{IND}"))?;
            Ok(out)
        })?;
        let caps = self.captures(f.range())?;
        let is_gen = self.scopes.all[sid].is_gen;
        let mut cur = self.bind(
            "f",
            format!(
                "newFunc {} {fid} {} {} {caps} {defs} {is_gen}",
                self.module,
                lean_str(name),
                lean_str(&qual)
            ),
        );
        for dec in decs.iter().rev() {
            cur = self.bind("f", format!("callV d {dec} #[{cur}] #[]"));
        }
        let w = self.write_name(name, &cur)?;
        self.line(out, ind, &w);
        Ok(())
    }

    fn class_qual_prefix(&self) -> String {
        let f = self.frame();
        if let Some(c) = f.classes.last() {
            return format!("{}.", c.qual);
        }
        if f.is_module {
            String::new()
        } else {
            format!("{}.<locals>.", f.qualname)
        }
    }

    fn class_stmt(&mut self, c: &ast::StmtClassDef, out: &mut String, ind: &str) -> R<()> {
        let name = c.name.as_str();
        let sid = *self
            .scopes
            .by_range
            .get(&key(c.range()))
            .ok_or("class scope")?;
        if let Some(e) = self.scopes.all[sid].errors.first() {
            return refuse(e.clone());
        }
        if c.type_params.is_some() {
            return refuse("class type parameters");
        }
        let mut decs = vec![];
        for d in &c.decorator_list {
            decs.push(self.atom(&d.expression)?);
        }
        let mut bases = vec![];
        let mut kws = vec![];
        if let Some(a) = &c.arguments {
            for b in a.args.iter() {
                if matches!(b, Expr::Starred(_)) {
                    return refuse("starred base");
                }
                bases.push(self.atom(b)?);
            }
            for k in a.keywords.iter() {
                let n = k.arg.as_ref().ok_or("** in class keywords")?;
                let v = self.atom(&k.value)?;
                kws.push(format!("({}, {v})", lean_str(n.as_str())));
            }
        }
        let qual = format!("{}{name}", self.class_qual_prefix());
        let id = self.tmp + 1;
        self.tmp += 1;
        let ns = format!("t_ns{id}");
        let ann = format!("t_ann{id}");
        // The class body runs in a nested statement block, so its namespace does not outlive
        // it. (A `let mut` inside a `let x ← do …` term makes Lean's elaboration exponential in
        // the number of such terms; statement blocks are linear.)
        self.line(out, ind, "do");
        let bind = format!("{ind}{IND}");
        let cc = if self.scopes.all[sid].needs_class_cell {
            let v = self.fresh("cc");
            let _ = writeln!(out, "{bind}let {v} ← cellNew Val.unbound");
            Some(v)
        } else {
            None
        };
        let _ = writeln!(out, "{bind}let mut {ns} : Array (String × Val) := #[]");
        let _ = writeln!(out, "{bind}let mut {ann} : Array String := #[]");
        if let Some(Stmt::Expr(e)) = c.body.first()
            && let Expr::StringLiteral(s) = &*e.value
        {
            let _ = writeln!(
                out,
                "{bind}{ns} := setStr {ns} \"__doc__\" (Val.str {})",
                lean_str(s.value.to_str())
            );
        }
        let locals = self.scopes.all[sid].locals.clone();
        self.frame_mut().classes.push(ClassCtx {
            qual: qual.clone(),
            ns: ns.clone(),
            ann: ann.clone(),
            locals,
        });
        if let Some(v) = &cc {
            self.frame_mut()
                .extra_cells
                .push(("__class__".into(), v.clone()));
        }
        let r = self.block(&c.body, out, &bind);
        self.frame_mut().classes.pop();
        if cc.is_some() {
            self.frame_mut().extra_cells.pop();
        }
        r?;
        let made = self.fresh("cls");
        let _ = writeln!(
            out,
            "{bind}let {made} ← makeClass d {} {} {} #[{}] {ns} {ann} #[{}]",
            lean_str(name),
            lean_str(&qual),
            lean_str(&self.dotted),
            bases.join(", "),
            kws.join(", ")
        );
        if let Some(v) = &cc {
            let _ = writeln!(out, "{bind}cellSet {v} {made}");
        }
        let mut cur = made;
        for dec in decs.iter().rev() {
            cur = self.bind("cls", format!("callV d {dec} #[{cur}] #[]"));
        }
        let w = self.write_name(name, &cur)?;
        self.line(out, &bind, &w);
        Ok(())
    }
}

/// A nested `do` term: the steps, then `tail`, inside parentheses.
fn do_term(lines: &[String], tail: &str) -> String {
    if lines.is_empty() {
        return format!("({tail})");
    }
    let mut s = String::from("(do");
    for l in lines
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(tail))
    {
        for part in l.split('\n') {
            let _ = write!(s, "\n    {part}");
        }
    }
    s.push(')');
    s
}

fn sanitize(n: &str) -> String {
    n.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn binop_str(op: Operator) -> R<&'static str> {
    Ok(match op {
        Operator::Add => "+",
        Operator::Sub => "-",
        Operator::Mult => "*",
        Operator::MatMult => "@",
        Operator::Div => "/",
        Operator::Mod => "%",
        Operator::Pow => "**",
        Operator::LShift => "<<",
        Operator::RShift => ">>",
        Operator::BitOr => "|",
        Operator::BitXor => "^",
        Operator::BitAnd => "&",
        Operator::FloorDiv => "//",
    })
}

/// Translate one module of `pkg` (`index` is its position there).
pub fn translate(rel_path: &str, source: &str, pkg: &Package, index: usize) -> ModuleReport {
    let parsed = match ruff_python_parser::parse_module(source) {
        Ok(p) => p,
        Err(e) => {
            return ModuleReport {
                lean: String::new(),
                functions: vec![],
                init_unsup: vec![],
                parse_error: Some(e.to_string()),
            };
        }
    };
    let module = parsed.into_syntax();
    let dotted = pkg.modules[index].clone();
    let is_package = pkg.is_package.get(index).copied().unwrap_or(false);
    let lean_name = lean_module_name(&dotted);

    let mut scopes = Scopes::default();
    let top = scopes.push(SK::Module, None, None);
    scopes.stmts(top, &module.body);
    scopes.resolve();

    let mut line_starts = vec![0usize];
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let mut cx = Ctx {
        src: source,
        line_starts,
        module: index,
        dotted: dotted.clone(),
        is_package,
        pkg,
        scopes,
        defs: vec![None],
        refused: vec![None],
        reports: vec![],
        frames: vec![],
        tmp: 0,
        pend: vec![],
    };
    let _ = cx.src;
    cx.frames.push(Frame {
        scope: top,
        is_module: true,
        params: BTreeSet::new(),
        comp_vars: vec![],
        classes: vec![],
        extra_cells: vec![],
        handlers: vec![],
        loops: vec![],
        is_gen: false,
        first_param: None,
        qualname: String::new(),
    });
    // Each top-level statement is its own definition: module code keeps its state in the
    // module's globals, so the statements share no Lean variables, and small definitions keep
    // elaboration fast.
    let mut steps: Vec<String> = vec![];
    let mut init_unsup = vec![];
    for s in &module.body {
        let mut piece = String::new();
        let k = steps.len();
        match cx.stmt(s, &mut piece, "    ") {
            Ok(()) => {
                if !piece.is_empty() {
                    steps.push(format!(
                        "def s{k} (d : Dispatch) : PY Unit := do\n  let _ := d\n  do\n{piece}    pure ()\n"
                    ));
                }
            }
            Err(why) => {
                let line = cx.line_of(s.range().start().to_u32());
                steps.push(format!(
                    "def s{k} (_d : Dispatch) : PY Unit :=\n  unsup {}\n",
                    lean_str(&format!("{rel_path}:{line}: {why}"))
                ));
                init_unsup.push(format!("line {line}: {why}"));
            }
        }
    }
    let mut init = String::new();
    for k in 0..steps.len() {
        let _ = writeln!(init, "  s{k} d");
    }
    cx.frames.pop();

    let mut lean = String::new();
    let _ = writeln!(
        lean,
        "-- Generated by supercov-lean-py from {rel_path}. Do not edit.\nimport PyLean\nopen PyLean\n\nset_option maxRecDepth 8192\nset_option maxHeartbeats 4000000\nset_option linter.unusedVariables false\n\nnamespace {lean_name}\n"
    );
    for d in cx.defs.iter().flatten() {
        let _ = writeln!(lean, "{d}");
    }
    for st in &steps {
        let _ = writeln!(lean, "{st}");
    }
    let _ = writeln!(
        lean,
        "/-- The module's top-level code, statement by statement. -/\ndef init (d : Dispatch) : PY Val := do\n{init}  return Val.none\n"
    );
    let _ = writeln!(
        lean,
        "def call (d : Dispatch) (fid : Nat) (cap : Array Val) (defs : Array (Option Val)) (args : Array Val) (kw : Array (String × Val)) : PY Val :=\n  match fid with"
    );
    for (i, d) in cx.defs.iter().enumerate() {
        if d.is_some() {
            let _ = writeln!(lean, "  | {i} => f{i} d cap defs args kw");
        } else if let Some(Some(why)) = cx.refused.get(i) {
            let _ = writeln!(
                lean,
                "  | {i} => unsup {}",
                lean_str(&format!("untranslated function: {why}"))
            );
        }
    }
    let _ = writeln!(
        lean,
        "  | _ => unsup \"untranslated function\"\n\nend {lean_name}"
    );
    let _ = BTreeMap::<u8, u8>::new();
    ModuleReport {
        lean: simplify(&lean),
        functions: cx.reports,
        init_unsup,
        parse_error: None,
    }
}

/// The index of the parenthesis closing the one at `open` (string literals skipped).
fn matching(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whether `body` has a top-level `;` (a do-sequence of several steps).
fn has_top_semicolon(b: &[u8]) -> bool {
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b';' if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Flatten generated terms without changing evaluation order: `(← (pure x))` is `x`, and
/// `(← (do f …))` (one step) is `(← f …)`; nested actions are lifted in the same
/// left-to-right, inner-first order either way. Deep `do` nesting is what makes elaboration slow.
fn simplify(text: &str) -> String {
    let mut s = text.to_string();
    loop {
        let b = s.as_bytes();
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        let mut changed = false;
        let mut last = 0;
        while i + 4 < b.len() {
            if b[i] == b'"' {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
                continue;
            }
            if s[i..].starts_with("(← (") {
                let inner_open = i + "(← ".len();
                if let (Some(close), Some(inner_close)) = (matching(b, i), matching(b, inner_open))
                    && inner_close + 1 == close
                {
                    let inner = &s[inner_open..=inner_close];
                    if let Some(x) = inner.strip_prefix("(pure ") {
                        out.push_str(&s[last..i]);
                        out.push_str(&x[..x.len() - 1]);
                        last = close + 1;
                        i = close + 1;
                        changed = true;
                        continue;
                    }
                    if !inner.starts_with("(do ")
                        && !inner.starts_with("(fun")
                        && !inner.contains('\n')
                        && !has_top_semicolon(inner[1..inner.len() - 1].as_bytes())
                    {
                        out.push_str(&s[last..i]);
                        out.push_str("(← ");
                        out.push_str(&inner[1..inner.len() - 1]);
                        out.push(')');
                        last = close + 1;
                        i = close + 1;
                        changed = true;
                        continue;
                    }
                    if let Some(body) = inner.strip_prefix("(do ") {
                        let body = &body[..body.len() - 1];
                        if !has_top_semicolon(body.as_bytes())
                            && !body.starts_with("let ")
                            && !body.starts_with("if ")
                            && !body.starts_with("match ")
                            && !body.contains('\n')
                        {
                            out.push_str(&s[last..i]);
                            out.push_str("(← ");
                            out.push_str(body);
                            out.push(')');
                            last = close + 1;
                            i = close + 1;
                            changed = true;
                            continue;
                        }
                    }
                }
            }
            i += s[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
        out.push_str(&s[last..]);
        if !changed {
            return out;
        }
        s = out;
    }
}

/// The package file: the call table over all modules, with fuel.
pub fn package_file(pkg: &Package) -> String {
    let mut s = String::from("-- Generated by supercov-lean-py. Do not edit.\nimport PyLean\n");
    for m in &pkg.modules {
        let _ = writeln!(s, "import Generated.{}", lean_module_name(m));
    }
    s.push_str("open PyLean\n\nnamespace Package\n\n/-- The package's call table: built-ins, translated functions, module code. -/\ndef dispatch : Nat → Dispatch\n  | 0 => fun _ _ _ => throw .fuel\n  | n + 1 => fun c args kw =>\n    match c with\n    | .builtin name => runBuiltin (dispatch n) name args kw\n    | .user m fid cap defs =>\n      match m with\n");
    for (i, m) in pkg.modules.iter().enumerate() {
        let _ = writeln!(
            s,
            "      | {i} => {}.call (dispatch n) fid cap defs args kw",
            lean_module_name(m)
        );
    }
    s.push_str("      | _ => unsup \"no such module\"\n    | .init m =>\n      match m with\n");
    for (i, m) in pkg.modules.iter().enumerate() {
        let _ = writeln!(
            s,
            "      | {i} => {}.init (dispatch n)",
            lean_module_name(m)
        );
    }
    s.push_str("      | _ => unsup \"no such module\"\n\n/-- Module names by index. -/\ndef modules : Array String := #[");
    let names: Vec<String> = pkg.modules.iter().map(|m| lean_str(m)).collect();
    s.push_str(&names.join(", "));
    s.push_str("]\n\n/-- `import <name>`. -/\ndef importModule (fuel : Nat) (name : String) : PY Val :=\n  match modules.findIdx? (· == name) with\n  | some i => ensureModule (dispatch fuel) i name\n  | none => unsup s!\"no module {name}\"\n\nend Package\n");
    s
}
