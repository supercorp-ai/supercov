//! Mechanical translation of JavaScript and TypeScript modules into Lean 4.
//!
//! Every function becomes a Lean definition in the `JsLean.JS` monad, inside one `mutual` block
//! per module with a fuel-bounded dispatch table, so calls between functions, closures and
//! callbacks all go through `dispatch`. The semantics live in the `JsLean` library; this crate
//! only maps syntax to library calls, deterministically, in one pass. A construct it does not map
//! refuses the function it is in (with the reason), never the whole module.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use oxc_syntax::operator::{
    AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator, UpdateOperator,
};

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
    pub init_translated: bool,
    pub init_reason: Option<String>,
    pub parse_error: Option<String>,
}

type R<T> = Result<T, String>;

fn refuse<T>(why: impl Into<String>) -> R<T> {
    Err(why.into())
}

/// Names the library implements as globals; anything else unresolved becomes an import-like
/// `.ext "global:<name>"` value supplied by the caller.
const LIBRARY_GLOBALS: &[&str] = &[
    "Object.keys",
    "Object.values",
    "Object.entries",
    "Array.isArray",
    "Math.max",
    "Math.min",
    "Math.floor",
    "Math.ceil",
    "Math.abs",
    "Number",
    "String",
    "Boolean",
    "Number.isInteger",
    "Number.isFinite",
    "Number.isNaN",
];

const NEW_BUILTINS: &[&str] = &[
    "Map",
    "Set",
    "Error",
    "TypeError",
    "RangeError",
    "SyntaxError",
];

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
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A JS string literal as a `Val`.
fn js_str(s: &str) -> String {
    format!("(Val.str (Str.ofString {}))", lean_str(s))
}

fn js_num(f: f64) -> String {
    if f.is_nan() {
        "(Val.num (0.0/0.0))".into()
    } else if f.is_infinite() {
        if f > 0.0 {
            "(Val.num (1.0/0.0))".into()
        } else {
            "(Val.num (-1.0/0.0))".into()
        }
    } else if f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 {
        if f < 0.0 {
            format!("(Val.num (-{}.0))", -f as i64)
        } else {
            format!("(Val.num {}.0)", f as i64)
        }
    } else {
        // Exact binary64 bits, so the Lean value is the JS value.
        format!("(Val.num (Float.ofBits {}))", f.to_bits())
    }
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

// ---------------------------------------------------------------------------------------------
// Scope analysis: which names each function declares, which it uses from outside, and which of
// its own names an inner function uses (those become cells). Name-based, so it over-approximates
// captures under shadowing, which only turns a plain local into a cell: same behaviour.

#[derive(Default, Debug, Clone)]
struct FnInfo {
    #[allow(dead_code)]
    declared: BTreeSet<String>,
    free: BTreeSet<String>,
    cells: BTreeSet<String>,
}

#[derive(Default)]
struct Collector {
    declared: BTreeSet<String>,
    used: BTreeSet<String>,
    child_free: BTreeSet<String>,
    infos: HashMap<u32, FnInfo>,
}

impl Collector {
    fn finish(self) -> (FnInfo, HashMap<u32, FnInfo>) {
        let mut free: BTreeSet<String> = self.used.difference(&self.declared).cloned().collect();
        for n in self.child_free.difference(&self.declared) {
            free.insert(n.clone());
        }
        let cells = self
            .child_free
            .intersection(&self.declared)
            .cloned()
            .collect();
        (
            FnInfo {
                declared: self.declared,
                free,
                cells,
            },
            self.infos,
        )
    }

    fn nested(&mut self, span_start: u32, f: impl FnOnce(&mut Collector)) {
        let mut c = Collector::default();
        f(&mut c);
        let (info, infos) = c.finish();
        self.child_free.extend(info.free.iter().cloned());
        self.infos.extend(infos);
        self.infos.insert(span_start, info);
    }
}

impl<'a> Visit<'a> for Collector {
    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        self.declared.insert(it.name.to_string());
    }
    fn visit_identifier_reference(&mut self, it: &IdentifierReference<'a>) {
        self.used.insert(it.name.to_string());
    }
    fn visit_function(&mut self, it: &Function<'a>, _flags: oxc_syntax::scope::ScopeFlags) {
        if let Some(id) = &it.id {
            // A declaration's name belongs to the enclosing scope.
            self.declared.insert(id.name.to_string());
        }
        self.nested(it.span.start, |c| {
            if let Some(id) = &it.id {
                c.declared.insert(id.name.to_string());
            }
            c.visit_formal_parameters(&it.params);
            if let Some(b) = &it.body {
                c.visit_function_body(b);
            }
        });
    }
    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.nested(it.span.start, |c| {
            c.visit_formal_parameters(&it.params);
            c.visit_function_body(&it.body);
        });
    }
    fn visit_ts_type_annotation(&mut self, _it: &TSTypeAnnotation<'a>) {}
    fn visit_ts_type_parameter_instantiation(&mut self, _it: &TSTypeParameterInstantiation<'a>) {}
    fn visit_ts_type_parameter_declaration(&mut self, _it: &TSTypeParameterDeclaration<'a>) {}
    fn visit_ts_type_alias_declaration(&mut self, _it: &TSTypeAliasDeclaration<'a>) {}
    fn visit_ts_interface_declaration(&mut self, _it: &TSInterfaceDeclaration<'a>) {}
    fn visit_ts_as_expression(&mut self, it: &TSAsExpression<'a>) {
        self.visit_expression(&it.expression);
    }
    fn visit_ts_satisfies_expression(&mut self, it: &TSSatisfiesExpression<'a>) {
        self.visit_expression(&it.expression);
    }
    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if it.computed {
            walk::walk_object_property(self, it);
        } else {
            self.visit_expression(&it.value);
        }
    }
    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        self.visit_expression(&it.object);
    }
}

// ---------------------------------------------------------------------------------------------
// Emission

/// Where a name lives inside the function being emitted.
#[derive(Clone)]
enum Binding {
    Local,
    Cell,
    Captured(usize),
    Module(usize),
    ModuleFn(usize),
    Import(String),
}

struct Frame {
    info: FnInfo,
    cap: Vec<String>,
    /// Names declared so far in this function, with how they are held.
    scope: Vec<BTreeMap<String, Binding>>,
    uses_this: bool,
    is_arrow: bool,
}

struct Ctx<'s> {
    src: &'s str,
    infos: HashMap<u32, FnInfo>,
    module_vars: BTreeMap<String, usize>,
    module_fns: BTreeMap<String, usize>,
    imports: BTreeMap<String, String>,
    /// Emitted function definitions by id; `None` when refused.
    defs: Vec<Option<String>>,
    reports: Vec<FunctionReport>,
    pending: Vec<usize>,
    frames: Vec<Frame>,
    tmp: usize,
    loop_flags: Vec<String>,
    in_switch: usize,
}

impl<'s> Ctx<'s> {
    fn fresh(&mut self, base: &str) -> String {
        self.tmp += 1;
        format!("t_{base}{}", self.tmp)
    }

    fn line_of(&self, pos: u32) -> usize {
        self.src[..pos as usize].matches('\n').count() + 1
    }

    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("inside a function")
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        if let Some(f) = self.frames.last() {
            for s in f.scope.iter().rev() {
                if let Some(b) = s.get(name) {
                    return Some(b.clone());
                }
            }
            if let Some(i) = f.cap.iter().position(|c| c == name) {
                return Some(Binding::Captured(i));
            }
        }
        if let Some(i) = self.module_fns.get(name) {
            return Some(Binding::ModuleFn(*i));
        }
        if let Some(i) = self.module_vars.get(name) {
            return Some(Binding::Module(*i));
        }
        self.imports.get(name).map(|m| Binding::Import(m.clone()))
    }

    fn declare(&mut self, name: &str) -> Binding {
        let cell = self
            .frames
            .last()
            .is_some_and(|f| f.info.cells.contains(name));
        let b = if cell { Binding::Cell } else { Binding::Local };
        self.frame()
            .scope
            .last_mut()
            .unwrap()
            .insert(name.to_string(), b.clone());
        b
    }

    // -- expressions: each becomes a Lean term of type `JS Val` -------------------------------

    fn read_name(&mut self, name: &str) -> R<String> {
        Ok(match self.lookup(name) {
            Some(Binding::Local) => format!("(pure {})", ident(name)),
            Some(Binding::Cell) => format!("(cellGet {})", ident(name)),
            Some(Binding::Captured(i)) => format!("(cellGet (cap[{i}]!))"),
            Some(Binding::Module(i)) => format!("(cellGet (mod[{i}]!))"),
            Some(Binding::ModuleFn(fid)) => format!("(newClosure {fid} #[])"),
            Some(Binding::Import(m)) => {
                format!("(pure (Val.ext {}))", lean_str(&format!("{m}#{name}")))
            }
            None => match name {
                "undefined" => "(pure Val.undef)".into(),
                "NaN" => "(pure (Val.num (0.0/0.0)))".into(),
                "Infinity" => "(pure (Val.num (1.0/0.0)))".into(),
                _ => format!("(pure (Val.ext {}))", lean_str(&format!("global:{name}"))),
            },
        })
    }

    /// Statement-level write of a name.
    fn write_name(&mut self, name: &str, value: &str) -> R<String> {
        Ok(match self.lookup(name) {
            Some(Binding::Local) => format!("{} := {}", ident(name), value),
            Some(Binding::Cell) => format!("cellSet {} {}", ident(name), value),
            Some(Binding::Captured(i)) => format!("cellSet (cap[{i}]!) {value}"),
            Some(Binding::Module(i)) => format!("cellSet (mod[{i}]!) {value}"),
            _ => return refuse(format!("assignment to {name}")),
        })
    }

    fn args(&mut self, args: &[Argument]) -> R<String> {
        let mut parts = Vec::new();
        let mut spread = false;
        for a in args {
            match a {
                Argument::SpreadElement(s) => {
                    spread = true;
                    parts.push(format!("(← iterate (← {}))", self.expr(&s.argument)?));
                }
                _ => {
                    let e = a.as_expression().ok_or("argument")?;
                    parts.push(format!("#[← {}]", self.expr(e)?));
                }
            }
        }
        if parts.is_empty() {
            return Ok("#[]".into());
        }
        let _ = spread;
        Ok(format!("({})", parts.join(" ++ ")))
    }

    /// `a.b.c` as a dotted global name, when it is one (`Object.keys`, `console.log`).
    fn dotted_global(&self, e: &Expression) -> Option<String> {
        match e {
            Expression::Identifier(id) if self.lookup(&id.name).is_none() => {
                Some(id.name.to_string())
            }
            Expression::StaticMemberExpression(m) if !m.optional => Some(format!(
                "{}.{}",
                self.dotted_global(&m.object)?,
                m.property.name
            )),
            _ => None,
        }
    }

    fn expr(&mut self, e: &Expression) -> R<String> {
        Ok(match e {
            Expression::BooleanLiteral(b) => format!("(pure (Val.bool {}))", b.value),
            Expression::NullLiteral(_) => "(pure Val.null)".into(),
            Expression::NumericLiteral(n) => format!("(pure {})", js_num(n.value)),
            Expression::StringLiteral(s) => format!("(pure {})", js_str(&s.value)),
            Expression::TemplateLiteral(t) => {
                let mut parts = Vec::new();
                for (i, q) in t.quasis.iter().enumerate() {
                    let cooked = q
                        .value
                        .cooked
                        .as_ref()
                        .ok_or("template without a cooked string")?;
                    if !cooked.is_empty() {
                        parts.push(format!("(Str.ofString {})", lean_str(cooked)));
                    }
                    if let Some(x) = t.expressions.get(i) {
                        parts.push(format!("(← toStr (← {}))", self.expr(x)?));
                    }
                }
                if parts.is_empty() {
                    "(pure (Val.str #[]))".into()
                } else {
                    format!("(do pure (Val.str ({})))", parts.join(" ++ "))
                }
            }
            Expression::Identifier(id) => self.read_name(&id.name)?,
            Expression::ParenthesizedExpression(p) => self.expr(&p.expression)?,
            Expression::TSAsExpression(x) => self.expr(&x.expression)?,
            Expression::TSSatisfiesExpression(x) => self.expr(&x.expression)?,
            Expression::TSNonNullExpression(x) => self.expr(&x.expression)?,
            Expression::TSTypeAssertion(x) => self.expr(&x.expression)?,
            Expression::TSInstantiationExpression(x) => self.expr(&x.expression)?,
            Expression::ThisExpression(_) => {
                let f = self.frame();
                if f.is_arrow {
                    return refuse("`this` in an arrow function");
                }
                f.uses_this = true;
                "(pure this)".into()
            }
            Expression::ArrayExpression(a) => {
                let mut parts = Vec::new();
                for el in &a.elements {
                    match el {
                        ArrayExpressionElement::SpreadElement(s) => {
                            parts.push(format!("(← iterate (← {}))", self.expr(&s.argument)?))
                        }
                        ArrayExpressionElement::Elision(_) => return refuse("array hole"),
                        _ => {
                            let x = el.as_expression().ok_or("array element")?;
                            parts.push(format!("#[← {}]", self.expr(x)?));
                        }
                    }
                }
                if parts.is_empty() {
                    "(newArray #[])".into()
                } else {
                    format!("(do newArray ({}))", parts.join(" ++ "))
                }
            }
            Expression::ObjectExpression(o) => {
                let t = self.fresh("obj");
                let mut s = format!("(do let {t} ← newObject #[]");
                for p in &o.properties {
                    match p {
                        ObjectPropertyKind::ObjectProperty(p) => {
                            if p.kind != PropertyKind::Init {
                                return refuse("getter or setter in an object literal");
                            }
                            let key = if p.computed {
                                let k = p.key.as_expression().ok_or("computed key")?;
                                format!("(← {})", self.expr(k)?)
                            } else {
                                match &p.key {
                                    PropertyKey::StaticIdentifier(id) => js_str(&id.name),
                                    PropertyKey::StringLiteral(s) => js_str(&s.value),
                                    PropertyKey::NumericLiteral(n) => js_num(n.value),
                                    _ => return refuse("object key"),
                                }
                            };
                            let v = self.expr(&p.value)?;
                            let _ = write!(s, "; putV {t} {key} (← {v})");
                        }
                        ObjectPropertyKind::SpreadProperty(sp) => {
                            let v = self.expr(&sp.argument)?;
                            let _ = write!(s, "; spreadInto {t} (← {v})");
                        }
                    }
                }
                let _ = write!(s, "; pure {t})");
                s
            }
            Expression::UnaryExpression(u) => {
                let a = self.expr(&u.argument)?;
                match u.operator {
                    UnaryOperator::LogicalNot => format!("(do pure (Val.bool !(truthy (← {a}))))"),
                    UnaryOperator::UnaryNegation => {
                        format!("(do pure (Val.num (-(← toNum (← {a})))))")
                    }
                    UnaryOperator::UnaryPlus => format!("(do pure (Val.num (← toNum (← {a}))))"),
                    UnaryOperator::Typeof => match &u.argument {
                        Expression::Identifier(id) if self.lookup(&id.name).is_none() => {
                            format!("(typeOfGlobal {})", lean_str(&id.name))
                        }
                        _ => format!("(do typeOf (← {a}))"),
                    },
                    UnaryOperator::Void => format!("(do discard {a}; pure Val.undef)"),
                    _ => return refuse(format!("unary {}", u.operator.as_str())),
                }
            }
            Expression::BinaryExpression(b) => {
                let l = self.expr(&b.left)?;
                let r = self.expr(&b.right)?;
                let f = match b.operator {
                    BinaryOperator::Addition => "add",
                    BinaryOperator::Subtraction => "sub",
                    BinaryOperator::Multiplication => "mul",
                    BinaryOperator::Division => "div",
                    BinaryOperator::Remainder => "rem",
                    BinaryOperator::LessThan => "lt",
                    BinaryOperator::LessEqualThan => "le",
                    BinaryOperator::GreaterThan => "gt",
                    BinaryOperator::GreaterEqualThan => "ge",
                    BinaryOperator::StrictEquality => "seq",
                    BinaryOperator::StrictInequality => "sne",
                    BinaryOperator::Equality => "leq",
                    BinaryOperator::Inequality => "lne",
                    BinaryOperator::In => "hasIn",
                    BinaryOperator::Instanceof => "instanceOf",
                    op => return refuse(format!("operator {}", op.as_str())),
                };
                format!("(do {f} (← {l}) (← {r}))")
            }
            Expression::LogicalExpression(l) => {
                let a = self.expr(&l.left)?;
                let b = self.expr(&l.right)?;
                let t = self.fresh("l");
                match l.operator {
                    LogicalOperator::And => {
                        format!("(do let {t} ← {a}; if truthy {t} then {b} else pure {t})")
                    }
                    LogicalOperator::Or => {
                        format!("(do let {t} ← {a}; if truthy {t} then pure {t} else {b})")
                    }
                    LogicalOperator::Coalesce => {
                        format!("(do let {t} ← {a}; if isNullish {t} then {b} else pure {t})")
                    }
                }
            }
            Expression::ConditionalExpression(c) => {
                let t = self.expr(&c.test)?;
                let a = self.expr(&c.consequent)?;
                let b = self.expr(&c.alternate)?;
                format!("(do if truthy (← {t}) then {a} else {b})")
            }
            Expression::SequenceExpression(s) => {
                let mut parts = Vec::new();
                for x in &s.expressions {
                    parts.push(self.expr(x)?);
                }
                let last = parts.pop().ok_or("empty sequence")?;
                let mut out = String::from("(do ");
                for p in parts {
                    let _ = write!(out, "discard {p}; ");
                }
                let _ = write!(out, "{last})");
                out
            }
            Expression::StaticMemberExpression(m) => {
                if let Some(g) = self.dotted_global(e) {
                    return Ok(format!(
                        "(pure (Val.ext {}))",
                        lean_str(&format!("global:{g}"))
                    ));
                }
                let o = self.expr(&m.object)?;
                let k = lean_str(&m.property.name);
                if m.optional {
                    let t = self.fresh("o");
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else builtinGet {t} {k})"
                    )
                } else {
                    format!("(do builtinGet (← {o}) {k})")
                }
            }
            Expression::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let k = self.expr(&m.expression)?;
                if m.optional {
                    let t = self.fresh("o");
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else getV {t} (← {k}))"
                    )
                } else {
                    format!("(do getV (← {o}) (← {k}))")
                }
            }
            Expression::ChainExpression(c) => match &c.expression {
                ChainElement::CallExpression(call) => self.call(call)?,
                ChainElement::TSNonNullExpression(x) => self.expr(&x.expression)?,
                other => {
                    let m = other.as_member_expression().ok_or("chain")?;
                    self.member_expr(m)?
                }
            },
            Expression::CallExpression(call) => self.call(call)?,
            Expression::NewExpression(n) => {
                let args = self.args(&n.arguments)?;
                match &n.callee {
                    Expression::Identifier(id) if self.lookup(&id.name).is_none() => {
                        if NEW_BUILTINS.contains(&id.name.as_str()) {
                            format!("(do newBuiltin {} {args})", lean_str(&id.name))
                        } else {
                            format!(
                                "(do callVal d (Val.ext {}) Val.undef {args})",
                                lean_str(&format!("new:{}", id.name))
                            )
                        }
                    }
                    _ => return refuse("new of a non-global constructor"),
                }
            }
            Expression::ArrowFunctionExpression(a) => {
                if a.r#async {
                    return refuse("async arrow function");
                }
                let name = self.fresh("arrow");
                let fid = self.function(
                    &name,
                    a.span.start,
                    &a.params,
                    &a.body,
                    if a.expression { 2 } else { 1 },
                    a.span.end,
                )?;
                self.closure(fid, a.span.start)?
            }
            Expression::FunctionExpression(f) => {
                if f.r#async || f.generator {
                    return refuse("async or generator function");
                }
                let body = f.body.as_ref().ok_or("function without a body")?;
                let name =
                    f.id.as_ref()
                        .map(|i| i.name.to_string())
                        .unwrap_or_else(|| self.fresh("fn"));
                let fid = self.function(&name, f.span.start, &f.params, body, 0, f.span.end)?;
                self.closure(fid, f.span.start)?
            }
            Expression::AssignmentExpression(a) => {
                // In expression position only property writes are mechanical (locals are `let mut`).
                let v = self.assign_value(a)?;
                let t = self.fresh("a");
                match &a.left {
                    AssignmentTarget::StaticMemberExpression(m) => {
                        let o = self.expr(&m.object)?;
                        format!(
                            "(do let {t} ← {v}; putV (← {o}) {} {t}; pure {t})",
                            js_str(&m.property.name)
                        )
                    }
                    AssignmentTarget::ComputedMemberExpression(m) => {
                        let o = self.expr(&m.object)?;
                        let k = self.expr(&m.expression)?;
                        format!("(do let {t} ← {v}; putV (← {o}) (← {k}) {t}; pure {t})")
                    }
                    _ => return refuse("assignment to a variable inside an expression"),
                }
            }
            Expression::AwaitExpression(_) => return refuse("await"),
            Expression::RegExpLiteral(r) => format!(
                "(regexNew {} {})",
                lean_str(r.regex.pattern.text.as_str()),
                lean_str(&r.regex.flags.to_string())
            ),
            Expression::ClassExpression(_) => return refuse("class"),
            Expression::UpdateExpression(_) => return refuse("++/-- inside an expression"),
            Expression::TaggedTemplateExpression(_) => return refuse("tagged template"),
            Expression::BigIntLiteral(_) => return refuse("bigint"),
            Expression::ImportExpression(_) => return refuse("dynamic import"),
            Expression::YieldExpression(_) => return refuse("yield"),
            Expression::MetaProperty(_) => return refuse("import.meta / new.target"),
            other => {
                return refuse(format!(
                    "expression at {}",
                    self.line_of(other.span().start)
                ));
            }
        })
    }

    fn member_expr(&mut self, m: &MemberExpression) -> R<String> {
        match m {
            MemberExpression::StaticMemberExpression(s) => {
                let o = self.expr(&s.object)?;
                let k = lean_str(&s.property.name);
                let t = self.fresh("o");
                Ok(if s.optional {
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else builtinGet {t} {k})"
                    )
                } else {
                    format!("(do builtinGet (← {o}) {k})")
                })
            }
            MemberExpression::ComputedMemberExpression(c) => {
                let o = self.expr(&c.object)?;
                let k = self.expr(&c.expression)?;
                let t = self.fresh("o");
                Ok(if c.optional {
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else getV {t} (← {k}))"
                    )
                } else {
                    format!("(do getV (← {o}) (← {k}))")
                })
            }
            _ => refuse("private field"),
        }
    }

    fn call(&mut self, c: &CallExpression) -> R<String> {
        let args = self.args(&c.arguments)?;
        let callee = c.callee.without_parentheses();
        // Globals the library implements, or any other global (`console.log`) as an import.
        if let Some(g) = self.dotted_global(callee) {
            if c.optional {
                return refuse("optional call of a global");
            }
            return Ok(if LIBRARY_GLOBALS.contains(&g.as_str()) {
                format!("(do globalCall d {} {args})", lean_str(&g))
            } else {
                format!(
                    "(do callVal d (Val.ext {}) Val.undef {args})",
                    lean_str(&format!("global:{g}"))
                )
            });
        }
        match callee {
            Expression::StaticMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let name = lean_str(&m.property.name);
                let t = self.fresh("r");
                if m.optional || c.optional {
                    Ok(format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else callMethod d {t} {name} {args})"
                    ))
                } else {
                    Ok(format!("(do callMethod d (← {o}) {name} {args})"))
                }
            }
            Expression::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let k = self.expr(&m.expression)?;
                let t = self.fresh("r");
                Ok(format!(
                    "(do let {t} ← {o}; callVal d (← getV {t} (← {k})) {t} {args})"
                ))
            }
            _ => {
                let f = self.expr(callee)?;
                if c.optional {
                    let t = self.fresh("f");
                    Ok(format!(
                        "(do let {t} ← {f}; if isNullish {t} then pure Val.undef else callVal d {t} Val.undef {args})"
                    ))
                } else {
                    Ok(format!("(do callVal d (← {f}) Val.undef {args})"))
                }
            }
        }
    }

    /// The value an assignment stores (for compound operators, combined with the old value).
    fn assign_value(&mut self, a: &AssignmentExpression) -> R<String> {
        let rhs = self.expr(&a.right)?;
        if a.operator == AssignmentOperator::Assign {
            return Ok(rhs);
        }
        let old = match &a.left {
            AssignmentTarget::AssignmentTargetIdentifier(id) => self.read_name(&id.name)?,
            AssignmentTarget::StaticMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                format!("(do builtinGet (← {o}) {})", lean_str(&m.property.name))
            }
            AssignmentTarget::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let k = self.expr(&m.expression)?;
                format!("(do getV (← {o}) (← {k}))")
            }
            _ => return refuse("compound assignment target"),
        };
        let t = self.fresh("old");
        Ok(match a.operator {
            AssignmentOperator::Addition => format!("(do add (← {old}) (← {rhs}))"),
            AssignmentOperator::Subtraction => format!("(do sub (← {old}) (← {rhs}))"),
            AssignmentOperator::Multiplication => format!("(do mul (← {old}) (← {rhs}))"),
            AssignmentOperator::LogicalOr => {
                format!("(do let {t} ← {old}; if truthy {t} then pure {t} else {rhs})")
            }
            AssignmentOperator::LogicalAnd => {
                format!("(do let {t} ← {old}; if truthy {t} then {rhs} else pure {t})")
            }
            AssignmentOperator::LogicalNullish => {
                format!("(do let {t} ← {old}; if isNullish {t} then {rhs} else pure {t})")
            }
            op => return refuse(format!("assignment operator {}", op.as_str())),
        })
    }

    fn closure(&mut self, fid: usize, start: u32) -> R<String> {
        let info = self.infos.get(&start).cloned().unwrap_or_default();
        let mut caps = Vec::new();
        for name in &info.free {
            match self.lookup(name) {
                Some(Binding::Cell) => caps.push(ident(name)),
                Some(Binding::Captured(i)) => caps.push(format!("cap[{i}]!")),
                Some(Binding::Local) => return refuse(format!("captured non-cell {name}")),
                _ => {}
            }
        }
        Ok(format!("(newClosure {fid} #[{}])", caps.join(", ")))
    }

    // -- functions ------------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn function(
        &mut self,
        name: &str,
        start: u32,
        params: &FormalParameters,
        body: &FunctionBody,
        // 0: function, 1: arrow with a block body, 2: arrow with an expression body.
        arrow: u8,
        end: u32,
    ) -> R<usize> {
        let is_arrow = arrow > 0;
        let fid = self.defs.len();
        self.defs.push(None);
        let info = self.infos.get(&start).cloned().unwrap_or_default();
        // Captured: free names the enclosing function holds (cells or its own captures).
        let mut cap = Vec::new();
        for n in &info.free {
            if matches!(
                self.lookup(n),
                Some(Binding::Cell) | Some(Binding::Captured(_))
            ) {
                cap.push(n.clone());
            }
        }
        self.frames.push(Frame {
            info,
            cap,
            scope: vec![BTreeMap::new()],
            uses_this: false,
            is_arrow,
        });
        let saved_flags = std::mem::take(&mut self.loop_flags);
        let saved_switch = std::mem::replace(&mut self.in_switch, 0);
        let result = self.function_body(params, body, arrow == 2);
        self.loop_flags = saved_flags;
        self.in_switch = saved_switch;
        self.frames.pop();
        let line = self.line_of(start);
        let lines = self.line_of(end) - line + 1;
        match result {
            Ok(text) => {
                self.defs[fid] = Some(format!(
                    "def f{fid} (fuel : Nat) (mod : Array Val) (this : Val) (cap : Array Val) (args : Array Val) : JS Val :=\n  let _ := this; let _ := cap\n  match fuel with\n  | 0 => throw .fuel\n  | fuel + 1 => do\n    let d : Dispatch := dispatch fuel mod\n    let _ := d\n{text}    return Val.undef\n"
                ));
                self.reports.push(FunctionReport {
                    name: name.into(),
                    line,
                    lines,
                    translated: true,
                    reason: None,
                });
            }
            Err(why) => {
                self.reports.push(FunctionReport {
                    name: name.into(),
                    line,
                    lines,
                    translated: false,
                    reason: Some(why),
                });
            }
        }
        Ok(fid)
    }

    fn function_body(
        &mut self,
        params: &FormalParameters,
        body: &FunctionBody,
        expr_body: bool,
    ) -> R<String> {
        let mut out = String::new();
        let ind = "    ";
        for (i, p) in params.items.iter().enumerate() {
            let mut v = format!("(arg args {i})");
            if let Some(init) = &p.initializer {
                let d = self.expr(init)?;
                let t = self.fresh("p");
                let _ = writeln!(out, "{ind}let {t} := {v}");
                v = format!("(← if {t} matches .undef then {d} else pure {t})");
            }
            self.bind_pattern(&p.pattern, &v, &mut out, ind, true)?;
        }
        if let Some(rest) = &params.rest {
            let n = params.items.len();
            let v = format!("(← newArray (args.extract {n} args.size))");
            self.bind_pattern(&rest.rest.argument, &v, &mut out, ind, true)?;
        }
        if expr_body {
            // `x => expr` arrives as a one-statement body.
            if let Some(Statement::ExpressionStatement(es)) = body.statements.first() {
                let e = self.expr(&es.expression)?;
                let _ = writeln!(out, "{ind}return (← {e})");
                return Ok(out);
            }
        }
        self.hoist_functions(&body.statements, &mut out, ind)?;
        for s in &body.statements {
            self.stmt(s, &mut out, ind)?;
        }
        Ok(out)
    }

    /// Function declarations are visible before their statement: bind them first.
    fn hoist_functions(&mut self, stmts: &[Statement], out: &mut String, ind: &str) -> R<()> {
        for s in stmts {
            if let Statement::FunctionDeclaration(f) = s {
                if f.r#async || f.generator {
                    return refuse("async or generator function");
                }
                let name = f.id.as_ref().ok_or("function name")?.name.to_string();
                let body = f.body.as_ref().ok_or("function body")?;
                let b = self.declare(&name);
                let fid = self.function(&name, f.span.start, &f.params, body, 0, f.span.end)?;
                let clo = self.closure(fid, f.span.start)?;
                match b {
                    Binding::Cell => {
                        let _ = writeln!(out, "{ind}let {} ← cellNew Val.undef", ident(&name));
                        let _ = writeln!(out, "{ind}cellSet {} (← {clo})", ident(&name));
                    }
                    _ => {
                        let _ = writeln!(out, "{ind}let {} ← {clo}", ident(&name));
                    }
                }
            }
        }
        Ok(())
    }

    /// Bind a pattern to a value (a Lean term of type `Val`, possibly with `(← …)` actions).
    fn bind_pattern(
        &mut self,
        p: &BindingPattern,
        v: &str,
        out: &mut String,
        ind: &str,
        mutable: bool,
    ) -> R<()> {
        match p {
            BindingPattern::BindingIdentifier(id) => {
                let name = id.name.to_string();
                match self.declare(&name) {
                    Binding::Cell => {
                        let _ = writeln!(out, "{ind}let {} ← cellNew {v}", ident(&name));
                    }
                    _ => {
                        let m = if mutable { "let mut" } else { "let" };
                        let _ = writeln!(out, "{ind}{m} {} := {v}", ident(&name));
                    }
                }
            }
            BindingPattern::ObjectPattern(o) => {
                if o.rest.is_some() {
                    return refuse("object rest pattern");
                }
                let t = self.fresh("d");
                let _ = writeln!(out, "{ind}let {t} := {v}");
                for prop in &o.properties {
                    if prop.computed {
                        return refuse("computed key in a pattern");
                    }
                    let key = prop.key.static_name().ok_or("pattern key")?.to_string();
                    let get = format!("(← builtinGet {t} {})", lean_str(&key));
                    self.bind_pattern(&prop.value, &get, out, ind, mutable)?;
                }
            }
            BindingPattern::ArrayPattern(a) => {
                let t = self.fresh("d");
                let _ = writeln!(out, "{ind}let {t} ← iterate {v}");
                for (i, el) in a.elements.iter().enumerate() {
                    if let Some(el) = el {
                        self.bind_pattern(
                            el,
                            &format!("(({t}[{i}]?).getD Val.undef)"),
                            out,
                            ind,
                            mutable,
                        )?;
                    }
                }
                if let Some(rest) = &a.rest {
                    let n = a.elements.len();
                    let r = format!("(← newArray ({t}.extract {n} {t}.size))");
                    self.bind_pattern(&rest.argument, &r, out, ind, mutable)?;
                }
            }
            BindingPattern::AssignmentPattern(ap) => {
                let d = self.expr(&ap.right)?;
                let t = self.fresh("dv");
                let _ = writeln!(out, "{ind}let {t} := {v}");
                let w = format!("(← if {t} matches .undef then {d} else pure {t})");
                self.bind_pattern(&ap.left, &w, out, ind, mutable)?;
            }
        }
        Ok(())
    }

    // -- statements -----------------------------------------------------------------------------

    fn block(&mut self, stmts: &[Statement], out: &mut String, ind: &str) -> R<()> {
        self.frame().scope.push(BTreeMap::new());
        let r: R<()> = (|| {
            self.hoist_functions(stmts, out, ind)?;
            for s in stmts {
                self.stmt(s, out, ind)?;
            }
            Ok(())
        })();
        self.frame().scope.pop();
        r
    }

    /// A nested block as a `do` with at least one element.
    fn sub(&mut self, s: &Statement, ind: &str) -> R<String> {
        let inner = format!("{ind}  ");
        let mut out = String::new();
        match s {
            Statement::BlockStatement(b) => self.block(&b.body, &mut out, &inner)?,
            other => {
                self.frame().scope.push(BTreeMap::new());
                let r = self.stmt(other, &mut out, &inner);
                self.frame().scope.pop();
                r?
            }
        }
        if out.is_empty() {
            let _ = writeln!(out, "{inner}pure ()");
        }
        Ok(out)
    }

    fn stmt(&mut self, s: &Statement, out: &mut String, ind: &str) -> R<()> {
        match s {
            Statement::EmptyStatement(_) | Statement::DebuggerStatement(_) => {}
            Statement::FunctionDeclaration(_) => {} // hoisted
            Statement::TSTypeAliasDeclaration(_)
            | Statement::TSInterfaceDeclaration(_)
            | Statement::TSModuleDeclaration(_) => {}
            Statement::BlockStatement(b) => {
                let _ = writeln!(out, "{ind}do");
                let mut inner = String::new();
                self.block(&b.body, &mut inner, &format!("{ind}  "))?;
                if inner.is_empty() {
                    let _ = writeln!(inner, "{ind}  pure ()");
                }
                out.push_str(&inner);
            }
            Statement::VariableDeclaration(v) => {
                let mutable = v.kind != VariableDeclarationKind::Const;
                for d in &v.declarations {
                    let val = match &d.init {
                        Some(e) => format!("(← {})", self.expr(e)?),
                        None => "Val.undef".into(),
                    };
                    self.bind_pattern(&d.id, &val, out, ind, mutable)?;
                }
            }
            Statement::ExpressionStatement(es) => self.expr_stmt(&es.expression, out, ind)?,
            Statement::ReturnStatement(r) => match &r.argument {
                Some(e) => {
                    let _ = writeln!(out, "{ind}return (← {})", self.expr(e)?);
                }
                None => {
                    let _ = writeln!(out, "{ind}return Val.undef");
                }
            },
            Statement::IfStatement(i) => {
                let t = self.expr(&i.test)?;
                let a = self.sub(&i.consequent, ind)?;
                let _ = writeln!(out, "{ind}if truthy (← {t}) then");
                out.push_str(&a);
                if let Some(alt) = &i.alternate {
                    let b = self.sub(alt, ind)?;
                    let _ = writeln!(out, "{ind}else");
                    out.push_str(&b);
                }
            }
            Statement::ThrowStatement(t) => {
                let _ = writeln!(out, "{ind}throwVal (← {})", self.expr(&t.argument)?);
            }
            Statement::WhileStatement(w) => {
                self.looped(None, Some(&w.test), None, &w.body, out, ind, false)?
            }
            Statement::DoWhileStatement(w) => {
                self.looped(None, Some(&w.test), None, &w.body, out, ind, true)?
            }
            Statement::ForStatement(f) => {
                self.frame().scope.push(BTreeMap::new());
                let r: R<()> = (|| {
                    if let Some(init) = &f.init {
                        match init {
                            ForStatementInit::VariableDeclaration(v) => {
                                if v.kind != VariableDeclarationKind::Let
                                    && v.kind != VariableDeclarationKind::Var
                                {
                                    return refuse("const in a for loop head");
                                }
                                for d in &v.declarations {
                                    if self.frames.last().unwrap().info.cells.iter().any(|c| {
                                        matches!(&d.id, BindingPattern::BindingIdentifier(id) if id.name == c.as_str())
                                    }) {
                                        return refuse("for-loop variable captured by a closure (per-iteration binding)");
                                    }
                                    let val = match &d.init {
                                        Some(e) => format!("(← {})", self.expr(e)?),
                                        None => "Val.undef".into(),
                                    };
                                    self.bind_pattern(&d.id, &val, out, ind, true)?;
                                }
                            }
                            other => {
                                let e = other.as_expression().ok_or("for init")?;
                                self.expr_stmt(e, out, ind)?;
                            }
                        }
                    }
                    self.looped(
                        None,
                        f.test.as_ref(),
                        f.update.as_ref(),
                        &f.body,
                        out,
                        ind,
                        false,
                    )
                })();
                self.frame().scope.pop();
                r?
            }
            Statement::ForOfStatement(f) => {
                if f.r#await {
                    return refuse("for await");
                }
                let it = self.expr(&f.right)?;
                let x = self.fresh("it");
                let _ = writeln!(out, "{ind}for {x} in (← iterate (← {it})) do");
                self.frame().scope.push(BTreeMap::new());
                self.loop_flags.push(String::new());
                let r: R<()> = (|| {
                    let inner = format!("{ind}  ");
                    match &f.left {
                        ForStatementLeft::VariableDeclaration(v) => {
                            let d = v.declarations.first().ok_or("for-of binding")?;
                            self.bind_pattern(
                                &d.id,
                                &x,
                                out,
                                &inner,
                                v.kind != VariableDeclarationKind::Const,
                            )?;
                        }
                        ForStatementLeft::AssignmentTargetIdentifier(id) => {
                            let w = self.write_name(&id.name, &x)?;
                            let _ = writeln!(out, "{inner}{w}");
                        }
                        _ => return refuse("for-of target"),
                    }
                    let body = self.sub(&f.body, ind)?;
                    out.push_str(&body);
                    Ok(())
                })();
                self.loop_flags.pop();
                self.frame().scope.pop();
                r?
            }
            Statement::ForInStatement(f) => {
                let obj = self.expr(&f.right)?;
                let x = self.fresh("k");
                let _ = writeln!(out, "{ind}for {x} in (← forInKeys (← {obj})) do");
                self.frame().scope.push(BTreeMap::new());
                self.loop_flags.push(String::new());
                let r: R<()> = (|| {
                    let inner = format!("{ind}  ");
                    match &f.left {
                        ForStatementLeft::VariableDeclaration(v) => {
                            let d = v.declarations.first().ok_or("for-in binding")?;
                            self.bind_pattern(&d.id, &x, out, &inner, true)?;
                        }
                        _ => return refuse("for-in target"),
                    }
                    let body = self.sub(&f.body, ind)?;
                    out.push_str(&body);
                    Ok(())
                })();
                self.loop_flags.pop();
                self.frame().scope.pop();
                r?
            }
            Statement::BreakStatement(b) => {
                if b.label.is_some() {
                    return refuse("labelled break");
                }
                match self.loop_flags.last() {
                    Some(flag) if !flag.is_empty() => {
                        let _ = writeln!(out, "{ind}{flag} := true");
                        let _ = writeln!(out, "{ind}break");
                    }
                    Some(_) => {
                        let _ = writeln!(out, "{ind}break");
                    }
                    None => return refuse("break outside a loop"),
                }
            }
            Statement::ContinueStatement(c) => {
                if c.label.is_some() {
                    return refuse("labelled continue");
                }
                if self.in_switch > 0 {
                    return refuse("continue inside switch");
                }
                let _ = writeln!(out, "{ind}continue");
            }
            Statement::TryStatement(t) => {
                let _ = writeln!(out, "{ind}try");
                let mut body = String::new();
                self.block(&t.block.body, &mut body, &format!("{ind}  "))?;
                if body.is_empty() {
                    let _ = writeln!(body, "{ind}  pure ()");
                }
                out.push_str(&body);
                if let Some(h) = &t.handler {
                    let e = self.fresh("e");
                    let _ = writeln!(out, "{ind}catch {e} =>");
                    let _ = writeln!(out, "{ind}  match {e} with");
                    let _ = writeln!(out, "{ind}  | .throw {e}v => do");
                    let inner = format!("{ind}      ");
                    self.frame().scope.push(BTreeMap::new());
                    let r: R<()> = (|| {
                        let mut hb = String::new();
                        if let Some(p) = &h.param {
                            self.bind_pattern(&p.pattern, &format!("{e}v"), &mut hb, &inner, true)?;
                        }
                        self.block(&h.body.body, &mut hb, &inner)?;
                        if hb.is_empty() {
                            let _ = writeln!(hb, "{inner}pure ()");
                        }
                        out.push_str(&hb);
                        Ok(())
                    })();
                    self.frame().scope.pop();
                    r?;
                    let _ = writeln!(out, "{ind}  | other => throw other");
                }
                if let Some(f) = &t.finalizer {
                    let _ = writeln!(out, "{ind}finally");
                    let mut fb = String::new();
                    self.block(&f.body, &mut fb, &format!("{ind}  "))?;
                    if fb.is_empty() {
                        let _ = writeln!(fb, "{ind}  pure ()");
                    }
                    out.push_str(&fb);
                }
            }
            Statement::SwitchStatement(sw) => {
                let dv = self.fresh("sw");
                let m = self.fresh("matched");
                let _ = writeln!(out, "{ind}let {dv} ← {}", self.expr(&sw.discriminant)?);
                let _ = writeln!(out, "{ind}let mut {m} := false");
                if sw
                    .cases
                    .iter()
                    .position(|c| c.test.is_none())
                    .is_some_and(|i| i + 1 != sw.cases.len())
                {
                    return refuse("default case not last");
                }
                let _ = writeln!(out, "{ind}for _ in [0:1] do");
                self.in_switch += 1;
                self.loop_flags.push(String::new());
                let r: R<()> = (|| {
                    let inner = format!("{ind}  ");
                    for case in &sw.cases {
                        match &case.test {
                            Some(t) => {
                                let tv = self.expr(t)?;
                                let _ = writeln!(
                                    out,
                                    "{inner}if !{m} then {m} ← strictEq {dv} (← {tv})"
                                );
                            }
                            None => {
                                let _ = writeln!(out, "{inner}{m} := true");
                            }
                        }
                        let _ = writeln!(out, "{inner}if {m} then");
                        let mut cb = String::new();
                        self.frame().scope.push(BTreeMap::new());
                        let r = self.block(&case.consequent, &mut cb, &format!("{inner}  "));
                        self.frame().scope.pop();
                        r?;
                        if cb.is_empty() {
                            let _ = writeln!(cb, "{inner}  pure ()");
                        }
                        out.push_str(&cb);
                    }
                    Ok(())
                })();
                self.loop_flags.pop();
                self.in_switch -= 1;
                r?
            }
            Statement::LabeledStatement(_) => return refuse("label"),
            Statement::ClassDeclaration(_) => return refuse("class"),
            Statement::TSEnumDeclaration(_) => return refuse("enum"),
            other => {
                return refuse(format!(
                    "statement at line {}",
                    self.line_of(other.span().start)
                ));
            }
        }
        Ok(())
    }

    fn expr_stmt(&mut self, e: &Expression, out: &mut String, ind: &str) -> R<()> {
        match e.without_parentheses() {
            Expression::AssignmentExpression(a) => {
                let v = self.assign_value(a)?;
                match &a.left {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => {
                        let w = self.write_name(&id.name, &format!("(← {v})"))?;
                        let _ = writeln!(out, "{ind}{w}");
                    }
                    AssignmentTarget::StaticMemberExpression(m) => {
                        let o = self.expr(&m.object)?;
                        let _ = writeln!(
                            out,
                            "{ind}putV (← {o}) {} (← {v})",
                            js_str(&m.property.name)
                        );
                    }
                    AssignmentTarget::ComputedMemberExpression(m) => {
                        let o = self.expr(&m.object)?;
                        let k = self.expr(&m.expression)?;
                        let _ = writeln!(out, "{ind}putV (← {o}) (← {k}) (← {v})");
                    }
                    _ => return refuse("destructuring assignment"),
                }
            }
            Expression::UpdateExpression(u) => {
                let op = if u.operator == UpdateOperator::Increment {
                    "add"
                } else {
                    "sub"
                };
                match &u.argument {
                    SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                        let cur = self.read_name(&id.name)?;
                        let w = self
                            .write_name(&id.name, &format!("(← {op} (← {cur}) (Val.num 1.0))"))?;
                        let _ = writeln!(out, "{ind}{w}");
                    }
                    SimpleAssignmentTarget::StaticMemberExpression(m) => {
                        let o = self.expr(&m.object)?;
                        let t = self.fresh("u");
                        let k = js_str(&m.property.name);
                        let _ = writeln!(out, "{ind}let {t} ← {o}");
                        let _ = writeln!(
                            out,
                            "{ind}putV {t} {k} (← {op} (← getV {t} {k}) (Val.num 1.0))"
                        );
                    }
                    _ => return refuse("update target"),
                }
            }
            other => {
                let x = self.expr(other)?;
                let _ = writeln!(out, "{ind}discard {x}");
            }
        }
        Ok(())
    }

    /// `while`, `do … while` and `for (;;)` as a bounded `for` over a range: break when the
    /// condition fails, and a loop that runs out of iterations ends the run as `fuel`.
    #[allow(clippy::too_many_arguments)]
    fn looped(
        &mut self,
        _init: Option<()>,
        test: Option<&Expression>,
        update: Option<&Expression>,
        body: &Statement,
        out: &mut String,
        ind: &str,
        do_while: bool,
    ) -> R<()> {
        let flag = self.fresh("done");
        let first = self.fresh("first");
        let inner = format!("{ind}  ");
        let _ = writeln!(out, "{ind}let mut {flag} := false");
        let _ = writeln!(out, "{ind}let mut {first} := true");
        let _ = writeln!(out, "{ind}for _ in [0:loopBound] do");
        if let Some(u) = update {
            let mut us = String::new();
            self.expr_stmt(u, &mut us, &format!("{inner}  "))?;
            let _ = writeln!(out, "{inner}if !{first} then");
            out.push_str(&us);
        }
        if let Some(t) = test {
            let tv = self.expr(t)?;
            if do_while {
                let _ = writeln!(out, "{inner}if !{first} && !(truthy (← {tv})) then");
            } else {
                let _ = writeln!(out, "{inner}if !(truthy (← {tv})) then");
            }
            let _ = writeln!(out, "{inner}  {flag} := true");
            let _ = writeln!(out, "{inner}  break");
        }
        let _ = writeln!(out, "{inner}{first} := false");
        self.loop_flags.push(flag.clone());
        let saved = std::mem::replace(&mut self.in_switch, 0);
        let b = self.sub(body, ind);
        self.in_switch = saved;
        self.loop_flags.pop();
        out.push_str(&b?);
        let _ = writeln!(out, "{ind}if !{flag} then throw .fuel");
        Ok(())
    }
}

/// Translate one module. `module_name` becomes the Lean namespace.
pub fn translate(path: &str, source: &str, module_name: &str) -> ModuleReport {
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(path).unwrap_or_else(|_| SourceType::ts());
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.errors.is_empty() || parsed.panicked {
        return ModuleReport {
            lean: String::new(),
            functions: vec![],
            init_translated: false,
            init_reason: None,
            parse_error: Some(format!("{} parse errors", parsed.errors.len())),
        };
    }
    let program = parsed.program;

    // Scope analysis of the whole module (the module acts as the outermost function).
    let mut top = Collector::default();
    top.visit_program(&program);
    let infos = top.infos.clone();

    let mut cx = Ctx {
        src: source,
        infos,
        module_vars: BTreeMap::new(),
        module_fns: BTreeMap::new(),
        imports: BTreeMap::new(),
        defs: vec![],
        reports: vec![],
        pending: vec![],
        frames: vec![],
        tmp: 0,
        loop_flags: vec![],
        in_switch: 0,
    };
    let _ = &cx.pending;

    // Module bindings: imports, top-level function declarations (closures with fixed ids, ids
    // assigned in order before translation so forward references work), and variables (cells).
    let mut exports: Vec<(String, String)> = vec![];
    let mut top_fns: Vec<&Function> = vec![];
    let mut top_stmts: Vec<&Statement> = vec![];
    for s in &program.body {
        match s {
            Statement::ImportDeclaration(i) => {
                if let Some(specs) = &i.specifiers {
                    for sp in specs {
                        let (local, imported) = match sp {
                            ImportDeclarationSpecifier::ImportSpecifier(x) => {
                                (x.local.name.to_string(), x.imported.name().to_string())
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(x) => {
                                (x.local.name.to_string(), "default".into())
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(x) => {
                                (x.local.name.to_string(), "*".into())
                            }
                        };
                        let _ = imported;
                        cx.imports.insert(local, i.source.value.to_string());
                    }
                }
            }
            Statement::FunctionDeclaration(f) => top_fns.push(f),
            Statement::ExportNamedDeclaration(e) => match &e.declaration {
                Some(Declaration::FunctionDeclaration(f)) => {
                    top_fns.push(f);
                    if let Some(id) = &f.id {
                        exports.push((id.name.to_string(), id.name.to_string()));
                    }
                }
                Some(Declaration::VariableDeclaration(v)) => {
                    for d in &v.declarations {
                        if let BindingPattern::BindingIdentifier(id) = &d.id {
                            exports.push((id.name.to_string(), id.name.to_string()));
                        }
                    }
                    top_stmts.push(s);
                }
                Some(_) => top_stmts.push(s),
                None => {
                    for sp in &e.specifiers {
                        exports.push((sp.exported.name().to_string(), sp.local.name().to_string()));
                    }
                }
            },
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    top_fns.push(f);
                    if let Some(id) = &f.id {
                        exports.push(("default".into(), id.name.to_string()));
                    }
                }
                _ => top_stmts.push(s),
            },
            other => top_stmts.push(other),
        }
    }
    // Reserve ids for top-level functions, in order.
    for f in &top_fns {
        if let Some(id) = &f.id {
            let fid = cx.defs.len();
            cx.defs.push(None);
            cx.module_fns.insert(id.name.to_string(), fid);
        }
    }
    // Module variables.
    for s in &top_stmts {
        let decl = match s {
            Statement::VariableDeclaration(v) => Some(v),
            Statement::ExportNamedDeclaration(e) => match &e.declaration {
                Some(Declaration::VariableDeclaration(v)) => Some(v),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = decl {
            for d in &v.declarations {
                let mut names = vec![];
                collect_binding_names(&d.id, &mut names);
                for n in names {
                    let i = cx.module_vars.len();
                    cx.module_vars.entry(n).or_insert(i);
                }
            }
        }
    }

    // Translate top-level functions into their reserved ids.
    for f in &top_fns {
        let Some(id) = &f.id else { continue };
        let name = id.name.to_string();
        let fid = cx.module_fns[&name];
        let start = f.span.start;
        let line = cx.line_of(start);
        let lines = cx.line_of(f.span.end) - line + 1;
        if f.r#async || f.generator {
            cx.reports.push(FunctionReport {
                name,
                line,
                lines,
                translated: false,
                reason: Some("async or generator function".into()),
            });
            continue;
        }
        let Some(body) = &f.body else { continue };
        // Translate into a fresh slot, then move it to the reserved id.
        let tmp_fid = match cx.function(&name, start, &f.params, body, 0, f.span.end) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let def = cx.defs[tmp_fid].take();
        if let Some(text) = def {
            cx.defs[fid] =
                Some(text.replacen(&format!("def f{tmp_fid} "), &format!("def f{fid} "), 1));
        }
    }

    // Module initialisation: the top-level statements in order, as function `init`.
    let init_start = cx.defs.len();
    cx.frames.push(Frame {
        info: FnInfo::default(),
        cap: vec![],
        scope: vec![BTreeMap::new()],
        uses_this: false,
        is_arrow: true,
    });
    let mut init_body = String::new();
    let init_result: R<()> = (|| {
        for s in &top_stmts {
            match s {
                Statement::VariableDeclaration(v) => cx.module_decl(v, &mut init_body)?,
                Statement::ExportNamedDeclaration(e) => match &e.declaration {
                    Some(Declaration::VariableDeclaration(v)) => {
                        cx.module_decl(v, &mut init_body)?
                    }
                    Some(Declaration::ClassDeclaration(_)) => return refuse("class"),
                    _ => {}
                },
                Statement::ExportDefaultDeclaration(e) => {
                    if let Some(x) = e.declaration.as_expression() {
                        let v = cx.expr(x)?;
                        let _ = writeln!(init_body, "    discard {v}");
                    } else {
                        return refuse("default export");
                    }
                }
                other => cx.stmt(other, &mut init_body, "    ")?,
            }
        }
        Ok(())
    })();
    cx.frames.pop();
    let _ = init_start;

    // Assemble the Lean module.
    let mut lean = String::new();
    let _ = writeln!(
        lean,
        "-- Generated by supercov-lean from {path}. Do not edit."
    );
    let _ = writeln!(
        lean,
        "import JsLean\nopen JsLean\n\nset_option maxRecDepth 4096\nset_option linter.unusedVariables false\n"
    );
    let _ = writeln!(lean, "namespace {module_name}\n");
    let _ = writeln!(lean, "def loopBound : Nat := 1000000\n");
    let _ = writeln!(lean, "mutual\n");
    for d in cx.defs.iter().flatten() {
        let _ = writeln!(lean, "{d}");
    }
    let _ = writeln!(
        lean,
        "def dispatch (fuel : Nat) (mod : Array Val) (fid : Nat) (this : Val) (cap : Array Val) (args : Array Val) : JS Val :=\n  match fuel with\n  | 0 => throw .fuel\n  | fuel + 1 =>\n    match fid with"
    );
    for (i, d) in cx.defs.iter().enumerate() {
        if d.is_some() {
            let _ = writeln!(lean, "    | {i} => f{i} fuel mod this cap args");
        }
    }
    let _ = writeln!(lean, "    | _ => unsup \"untranslated function\"\n\nend\n");
    let nvars = cx.module_vars.len();
    match &init_result {
        Ok(()) => {
            let _ = writeln!(
                lean,
                "/-- Runs the module's top-level code; returns its variables' cells. -/\ndef init (fuel : Nat) : JS (Array Val) := do\n    let mut mod : Array Val := #[]\n    for _ in [0:{nvars}] do mod := mod.push (← cellNew Val.undef)\n    let d : Dispatch := dispatch fuel mod\n    let _ := d\n    let this := Val.undef\n    let _ := this\n    let cap : Array Val := #[]\n    let _ := cap\n{init_body}    return mod\n"
            );
        }
        Err(why) => {
            let _ = writeln!(
                lean,
                "-- Module initialisation outside the translated subset: {why}\ndef init (_fuel : Nat) : JS (Array Val) := unsup {}\n",
                lean_str(why)
            );
        }
    }
    let _ = writeln!(
        lean,
        "/-- Exported names and the module function ids or variable slots they denote. -/"
    );
    let mut ex = Vec::new();
    for (exported, local) in &exports {
        if let Some(fid) = cx.module_fns.get(local) {
            ex.push(format!("({}, .inl {fid})", lean_str(exported)));
        } else if let Some(i) = cx.module_vars.get(local) {
            ex.push(format!("({}, .inr {i})", lean_str(exported)));
        }
    }
    let _ = writeln!(
        lean,
        "def exports : List (String × (Nat ⊕ Nat)) := [{}]\n",
        ex.join(", ")
    );
    let _ = writeln!(lean, "end {module_name}");

    ModuleReport {
        lean,
        functions: cx.reports,
        init_translated: init_result.is_ok(),
        init_reason: init_result.err(),
        parse_error: None,
    }
}

impl Ctx<'_> {
    fn module_decl(&mut self, v: &VariableDeclaration, out: &mut String) -> R<()> {
        for d in &v.declarations {
            let val = match &d.init {
                Some(e) => format!("(← {})", self.expr(e)?),
                None => "Val.undef".into(),
            };
            self.bind_module(&d.id, &val, out)?;
        }
        Ok(())
    }

    fn bind_module(&mut self, p: &BindingPattern, v: &str, out: &mut String) -> R<()> {
        match p {
            BindingPattern::BindingIdentifier(id) => {
                let i = *self
                    .module_vars
                    .get(id.name.as_str())
                    .ok_or("module variable")?;
                let _ = writeln!(out, "    cellSet (mod[{i}]!) {v}");
                Ok(())
            }
            _ => refuse("destructuring at module level"),
        }
    }
}

fn collect_binding_names(p: &BindingPattern, out: &mut Vec<String>) {
    match p {
        BindingPattern::BindingIdentifier(id) => out.push(id.name.to_string()),
        BindingPattern::ObjectPattern(o) => {
            for prop in &o.properties {
                collect_binding_names(&prop.value, out);
            }
            if let Some(r) = &o.rest {
                collect_binding_names(&r.argument, out);
            }
        }
        BindingPattern::ArrayPattern(a) => {
            for el in a.elements.iter().flatten() {
                collect_binding_names(el, out);
            }
            if let Some(r) = &a.rest {
                collect_binding_names(&r.argument, out);
            }
        }
        BindingPattern::AssignmentPattern(ap) => collect_binding_names(&ap.left, out),
    }
}
