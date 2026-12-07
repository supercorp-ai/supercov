//! Mechanical translation of JavaScript and TypeScript modules into Lean 4.
//!
//! Every function becomes a Lean definition in the `JsLean.JS` monad, inside one `mutual` block
//! per module with a fuel-bounded dispatch table, so calls between functions, closures and
//! callbacks all go through `dispatch`. The semantics live in the `JsLean` library; this crate
//! only maps syntax to library calls, deterministically, in one pass. A construct it does not map
//! refuses the function it is in (with the reason), never the whole module.

pub mod deep_ir;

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
#[derive(Debug, Clone, Default)]
pub struct FunctionReport {
    pub name: String,
    pub line: usize,
    pub lines: usize,
    pub translated: bool,
    pub reason: Option<String>,
    /// Fingerprint of the function's generated Lean, normalised: temporaries renumbered, module
    /// slots and captured cells by name, nested functions by their own fingerprint. Equal
    /// fingerprints mean the same Lean, whatever moved around it.
    pub hash: String,
    /// What it (or a function nested in it) can call or read: `("", name)` a binding of its own
    /// module, `(specifier, name)` an import (`*` the namespace), `("*", m)` any method `m`.
    pub calls: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct ModuleReport {
    pub lean: String,
    pub functions: Vec<FunctionReport>,
    pub init_translated: bool,
    pub init_reason: Option<String>,
    pub parse_error: Option<String>,
    /// What linking needs: the module's bindings, imports and exports.
    pub link: ModuleLink,
    /// Fingerprint and calls of the module's top-level code (as for functions).
    pub init_hash: String,
    /// `init_hash` with functions opaque (`(fn:?)`): a change inside a function leaves it alone.
    pub init_shape_hash: String,
    /// Fingerprint of each function id's generated Lean (as `FunctionReport::hash`), by id.
    pub fid_hashes: Vec<String>,
    pub init_calls: Vec<(String, String)>,
}

/// A module's interface to the linker (ECMA-262 §16.2.1.6 Source Text Module Records).
#[derive(Debug, Clone, Default)]
pub struct ModuleLink {
    /// Own binding slots (variables, functions, classes, the default export); imports follow.
    pub own_slots: usize,
    /// Import bindings in slot order (slot `own_slots + i`), re-exported names included.
    pub imports: Vec<ImportEntry>,
    /// Exported name → slot (an own slot, or an import slot for indirect exports).
    pub exports: Vec<(String, usize)>,
    /// `export * from <specifier>`.
    pub star_exports: Vec<String>,
    /// Modules requested, in source order, without repeats.
    pub requests: Vec<String>,
    /// Number of function ids (closures hold `base + fid` in a linked program).
    pub functions: usize,
}

#[derive(Debug, Clone)]
pub struct ImportEntry {
    pub specifier: String,
    /// The exporter's name, `default`, or `*` for the namespace.
    pub imported: String,
    /// The local name (what an unlinked module calls the import: `<specifier>#<local>`).
    pub local: String,
    /// Whether the module reads it as a value. TypeScript elides imports only types use, and a
    /// declaration whose imports are all elided requests nothing.
    pub used: bool,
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
    /// Own names an inner function uses (a subset of `cells`).
    captured: BTreeSet<String>,
}

#[derive(Default)]
struct Collector {
    declared: BTreeSet<String>,
    used: BTreeSet<String>,
    child_free: BTreeSet<String>,
    infos: HashMap<u32, FnInfo>,
    /// Names assigned inside an expression (`f(x = 1)`, `a[i++]`): they live in cells, since a
    /// Lean `let mut` can only be reassigned at statement level.
    expr_assigned: BTreeSet<String>,
    /// Span starts of assignments and updates that are whole statements.
    stmt_level: BTreeSet<u32>,
}

impl Collector {
    fn finish(self) -> (FnInfo, HashMap<u32, FnInfo>) {
        let mut free: BTreeSet<String> = self.used.difference(&self.declared).cloned().collect();
        for n in self.child_free.difference(&self.declared) {
            free.insert(n.clone());
        }
        let captured = self
            .child_free
            .intersection(&self.declared)
            .cloned()
            .collect();
        let cells = self
            .child_free
            .union(&self.expr_assigned)
            .filter(|n| self.declared.contains(*n))
            .cloned()
            .collect();
        (
            FnInfo {
                declared: self.declared,
                free,
                cells,
                captured,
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

impl Collector {
    /// An expression statement (or `for` update) runs at statement level, and so do the parts
    /// of a comma sequence there.
    fn mark_stmt_level(&mut self, e: &Expression) {
        match e.without_parentheses() {
            Expression::SequenceExpression(s) => {
                for x in &s.expressions {
                    self.mark_stmt_level(x);
                }
            }
            x => {
                self.stmt_level.insert(x.span().start);
            }
        }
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
            c.declared.insert(THIS.into());
            // A function expression's name is its own; a declaration's (its recursive calls)
            // is the enclosing scope's binding, captured.
            if let Some(id) = &it.id
                && !it.is_declaration()
            {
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
            // `(x) => (y = f(x), y)`: the body is an expression (the translator emits it as one),
            // not the statement oxc wraps it in.
            match (it.expression, it.body.statements.first()) {
                (true, Some(Statement::ExpressionStatement(e))) => {
                    c.visit_expression(&e.expression)
                }
                _ => c.visit_function_body(&it.body),
            }
        });
    }
    fn visit_expression_statement(&mut self, it: &ExpressionStatement<'a>) {
        self.mark_stmt_level(&it.expression);
        self.visit_expression(&it.expression);
    }
    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        if let Some(u) = &it.update {
            self.mark_stmt_level(u);
        }
        walk::walk_for_statement(self, it);
    }
    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if let AssignmentTarget::AssignmentTargetIdentifier(id) = &it.left
            && !self.stmt_level.contains(&it.span.start)
        {
            self.expr_assigned.insert(id.name.to_string());
        }
        walk::walk_assignment_expression(self, it);
    }
    fn visit_update_expression(&mut self, it: &UpdateExpression<'a>) {
        if let SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = &it.argument
            && !self.stmt_level.contains(&it.span.start)
        {
            self.expr_assigned.insert(id.name.to_string());
        }
        walk::walk_update_expression(self, it);
    }
    fn visit_this_expression(&mut self, _it: &ThisExpression) {
        self.used.insert(THIS.into());
    }
    fn visit_super(&mut self, _it: &Super) {
        self.used.insert(HOME.into());
        self.used.insert(THIS.into());
    }
    fn visit_private_field_expression(&mut self, it: &PrivateFieldExpression<'a>) {
        self.used.insert(HOME.into());
        self.visit_expression(&it.object);
    }
    fn visit_private_in_expression(&mut self, it: &PrivateInExpression<'a>) {
        self.used.insert(HOME.into());
        self.visit_expression(&it.right);
    }
    /// A class: its constructor, field initialisers (one function for instance fields and the
    /// instance private methods, one for static fields) and methods are functions; the class
    /// value itself is held in a `%home` variable of the enclosing scope, which `super` and
    /// private names read.
    fn visit_class(&mut self, it: &Class<'a>) {
        if let Some(id) = &it.id {
            self.declared.insert(id.name.to_string());
        }
        self.declared.insert(HOME.into());
        if let Some(s) = &it.super_class {
            self.visit_expression(s);
        }
        let mut has_ctor = false;
        for el in &it.body.body {
            match el {
                ClassElement::MethodDefinition(m) => {
                    if m.computed
                        && let Some(e) = m.key.as_expression()
                    {
                        self.visit_expression(e);
                    }
                    if m.kind == MethodDefinitionKind::Constructor {
                        has_ctor = true;
                        let f = &m.value;
                        self.nested(f.span.start, |c| {
                            c.declared.insert(THIS.into());
                            c.used.insert(HOME.into());
                            c.visit_formal_parameters(&f.params);
                            if let Some(b) = &f.body {
                                c.visit_function_body(b);
                            }
                        });
                    } else if is_instance_private_method(m) {
                        // Created by the instance field initialiser.
                    } else {
                        self.visit_function(&m.value, oxc_syntax::scope::ScopeFlags::Function);
                    }
                }
                ClassElement::PropertyDefinition(p) => {
                    if p.computed
                        && let Some(e) = p.key.as_expression()
                    {
                        self.visit_expression(e);
                    }
                }
                _ => {}
            }
        }
        if !has_ctor {
            self.nested(it.span.start, |c| {
                c.declared.insert(THIS.into());
                c.used.insert(HOME.into());
            });
        }
        for is_static in [false, true] {
            self.nested(fields_key(it, is_static), |c| {
                c.declared.insert(THIS.into());
                c.used.insert(HOME.into());
                for el in &it.body.body {
                    match el {
                        ClassElement::PropertyDefinition(p) if p.r#static == is_static => {
                            if let Some(v) = &p.value {
                                c.visit_expression(v);
                            }
                        }
                        // `static { … }`: its statements run in the static initialiser.
                        ClassElement::StaticBlock(b) if is_static => {
                            for st in &b.body {
                                c.visit_statement(st);
                            }
                        }
                        ClassElement::MethodDefinition(m)
                            if !is_static && is_instance_private_method(m) =>
                        {
                            c.visit_function(&m.value, oxc_syntax::scope::ScopeFlags::Function);
                        }
                        _ => {}
                    }
                }
            });
        }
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

/// The name under which a function's `this` is captured by the arrows inside it.
const THIS: &str = "%this";
/// The name of the variable holding the class whose members are being defined: the start of a
/// `super` lookup and the identity of its private names.
const HOME: &str = "%home";

/// What a class's field initialiser runs, in source order.
enum StaticItem<'b, 'a> {
    Field(&'b PropertyDefinition<'a>),
    Block(&'b StaticBlock<'a>),
}

impl StaticItem<'_, '_> {
    fn span(&self) -> Span {
        match self {
            StaticItem::Field(p) => p.span,
            StaticItem::Block(b) => b.span,
        }
    }
}

fn is_instance_private_method(m: &MethodDefinition) -> bool {
    !m.r#static
        && matches!(m.key, PropertyKey::PrivateIdentifier(_))
        && m.kind == MethodDefinitionKind::Method
}

/// Scope-analysis key of a class's field initialiser function: the body's `{` (instance) or `}`
/// (static), offsets no other node starts at.
fn fields_key(c: &Class, is_static: bool) -> u32 {
    if is_static {
        c.body.span.end.saturating_sub(1)
    } else {
        c.body.span.start
    }
}

// ---------------------------------------------------------------------------------------------
// Emission

/// An evaluated assignment target: a name, an object and key (variables holding them), or an
/// object, its class and a private name.
enum Place {
    Name(String),
    Member(String, String),
    Private(String, String, String),
}

/// Where a name lives inside the function being emitted.
#[derive(Clone)]
enum Binding {
    Local,
    Cell,
    Captured(usize),
    Module(usize),
}

struct Frame {
    info: FnInfo,
    cap: Vec<String>,
    /// Names declared so far in this function, with how they are held.
    scope: Vec<BTreeMap<String, Binding>>,
    is_arrow: bool,
    is_async: bool,
    /// An async generator body (`yield` suspends it; its state is the local `agS`).
    agen: bool,
    /// A sync generator body (`yield` parks it for its `for … of`; its state is `sgS`).
    sgen: bool,
    /// A class constructor: whether derived, its new.target variable, and the TypeScript
    /// parameter properties it assigns after `super(...)` (derived) or the parameters (base).
    ctor: Option<CtorFrame>,
    /// A class member (`Some(is_static)`): where `super.x` looks.
    home: Option<bool>,
}

#[derive(Clone)]
struct CtorFrame {
    derived: bool,
    new_target: String,
    param_props: Vec<String>,
}

/// How a function is emitted.
#[derive(Clone, Default)]
struct FnOpts {
    /// 0: function, 1: arrow with a block body, 2: arrow with an expression body.
    arrow: u8,
    is_async: bool,
    /// An `async function*`: `is_async` too.
    agen: bool,
    /// A `function*`: its body is emitted as an async body (`is_async` too), run by `sgenRun`.
    sgen: bool,
    ctor: Option<bool>,
    home: Option<bool>,
    /// Whether it is a function of the source (a synthetic default constructor is not).
    unreported: bool,
}

struct Ctx<'s> {
    src: &'s str,
    /// The module's path (names its `import.meta`).
    path: String,
    infos: HashMap<u32, FnInfo>,
    /// Module bindings (own variables, functions, classes, then imports) and their slots.
    module_vars: BTreeMap<String, usize>,
    /// Emitted function definitions by id; `None` when refused.
    defs: Vec<Option<String>>,
    /// Each function's `length`: its parameters before the first default or rest.
    arities: BTreeMap<usize, usize>,
    /// Each function's `name` where the source decides it (declarations, named expressions,
    /// the binding or key an anonymous one is defined at, call arguments). Others are unknown.
    js_names: BTreeMap<usize, String>,
    /// The name the anonymous function or class about to be translated takes (NamedEvaluation).
    name_hint: Option<String>,
    /// The `name` of the class expression being translated (declarations use their binding).
    class_name: Option<String>,
    /// The start of a function expression that is an object literal's method or accessor (not
    /// a constructor: no `prototype`).
    method_value: Option<u32>,
    reports: Vec<FunctionReport>,
    pending: Vec<usize>,
    frames: Vec<Frame>,
    tmp: usize,
    loop_flags: Vec<String>,
    /// The switches being emitted inside the innermost loop, innermost last: each one's flag
    /// for a `continue` of that loop from inside it (a switch is a one-pass loop).
    switch_conts: Vec<String>,
    /// Private names of the classes being emitted, innermost last.
    class_privs: Vec<BTreeSet<String>>,
    /// Inside an `async` body, emitting an await-free expression as one `JS` action.
    in_js: bool,
    /// Lean names of declarations that shadow a local of an enclosing block, by (function
    /// depth, block depth, name): Lean does not let a `let mut` shadow another.
    shadow_names: BTreeMap<(usize, usize, String), String>,
    /// Cells created before their declaration (frame depth, scope depth, name), because a
    /// hoisted function declaration captures them.
    precreated: BTreeSet<(usize, usize, String)>,
    /// Inside an optional chain: the steps before its tail; a nullish optional link ends the
    /// whole chain with `undefined` (ECMA-262 OptionalChain).
    chain: Option<Vec<String>>,
    /// Module slots below this are the module's own; the rest are imports (read-only).
    own_slots: usize,
    /// Per module slot: the binding's name, and for imports `(specifier, imported)`.
    slot_names: Vec<String>,
    slot_imports: Vec<Option<(String, String)>>,
    /// Fingerprint of each function id.
    fid_hash: Vec<String>,
    /// Calls recorded by the functions being emitted, innermost last.
    calls: Vec<BTreeSet<(String, String)>>,
    /// Module-level functions callable on their own: name (as value capture records it), line,
    /// function id, and a `JS Val` term reading the function from the module's cells.
    callable: Vec<(String, usize, usize, String)>,
    /// A module-level class declaration being defined: its slot and name.
    module_class: Option<(usize, String)>,
}

/// Whether a loop body leaves the loop by `return`, or by a `break` aimed at it.
/// Specifiers of `import("literal")` anywhere in a module, in source order.
fn dynamic_imports(program: &Program) -> Vec<String> {
    #[derive(Default)]
    struct Finder {
        specs: Vec<String>,
    }
    impl<'a> Visit<'a> for Finder {
        fn visit_import_expression(&mut self, it: &ImportExpression<'a>) {
            if let Expression::StringLiteral(s) = &it.source
                && !self.specs.iter().any(|x| x == s.value.as_str())
            {
                self.specs.push(s.value.to_string());
            }
            walk::walk_import_expression(self, it);
        }
    }
    let mut f = Finder::default();
    f.visit_program(program);
    f.specs
}

/// The module slot name of a dynamic import's namespace.
fn dynamic_import_local(spec: &str) -> String {
    format!("%dyn:{spec}")
}

/// Whether a loop body leaves the function or an outer statement: a `return` (not in a nested
/// function), a labelled `break`, or with `breaks` an unlabelled `break` of the loop itself.
fn leaves(body: &Statement, breaks: bool) -> bool {
    struct Finder {
        found: bool,
        depth: usize,
        breaks: bool,
    }
    impl<'a> Visit<'a> for Finder {
        fn visit_return_statement(&mut self, _it: &ReturnStatement<'a>) {
            self.found = true;
        }
        fn visit_break_statement(&mut self, it: &BreakStatement<'a>) {
            if (self.breaks && self.depth == 0) || it.label.is_some() {
                self.found = true;
            }
        }
        fn visit_function(&mut self, _it: &Function<'a>, _f: oxc_syntax::scope::ScopeFlags) {}
        fn visit_arrow_function_expression(&mut self, _it: &ArrowFunctionExpression<'a>) {}
        fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
            self.depth += 1;
            walk::walk_for_statement(self, it);
            self.depth -= 1;
        }
        fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
            self.depth += 1;
            walk::walk_for_of_statement(self, it);
            self.depth -= 1;
        }
        fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
            self.depth += 1;
            walk::walk_for_in_statement(self, it);
            self.depth -= 1;
        }
        fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
            self.depth += 1;
            walk::walk_while_statement(self, it);
            self.depth -= 1;
        }
        fn visit_do_while_statement(&mut self, it: &DoWhileStatement<'a>) {
            self.depth += 1;
            walk::walk_do_while_statement(self, it);
            self.depth -= 1;
        }
        fn visit_switch_statement(&mut self, it: &SwitchStatement<'a>) {
            self.depth += 1;
            walk::walk_switch_statement(self, it);
            self.depth -= 1;
        }
    }
    let mut f = Finder {
        found: false,
        depth: 0,
        breaks,
    };
    f.visit_statement(body);
    f.found
}

/// Whether an expression awaits (not counting functions inside it).
/// Whether an expression suspends its function: an `await`, or a `yield` (async generators).
fn contains_await(e: &Expression) -> bool {
    #[derive(Default)]
    struct Finder(bool);
    impl<'a> Visit<'a> for Finder {
        fn visit_await_expression(&mut self, _it: &AwaitExpression<'a>) {
            self.0 = true;
        }
        fn visit_yield_expression(&mut self, _it: &YieldExpression<'a>) {
            self.0 = true;
        }
        fn visit_function(&mut self, _it: &Function<'a>, _f: oxc_syntax::scope::ScopeFlags) {}
        fn visit_arrow_function_expression(&mut self, _it: &ArrowFunctionExpression<'a>) {}
        fn visit_class_body(&mut self, _it: &ClassBody<'a>) {}
    }
    let mut f = Finder::default();
    f.visit_expression(e);
    f.0
}

/// The size of Lean text after which a module's top-level code continues in a new part.
const BODY_PART_BYTES: usize = 6000;

/// Whether module code awaits at its top level (not in functions), other than `await import("m")`
/// of a static specifier, which reads the namespace at once.
fn top_level_awaits(s: &Statement) -> bool {
    #[derive(Default)]
    struct Finder(bool);
    impl<'a> Visit<'a> for Finder {
        fn visit_await_expression(&mut self, it: &AwaitExpression<'a>) {
            let static_import = matches!(
                it.argument.without_parentheses(),
                Expression::ImportExpression(ie)
                    if matches!(ie.source, Expression::StringLiteral(_)) && ie.options.is_none()
            );
            if !static_import {
                self.0 = true;
            }
            walk::walk_await_expression(self, it);
        }
        fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
            if it.r#await {
                self.0 = true;
            }
            walk::walk_for_of_statement(self, it);
        }
        fn visit_function(&mut self, _it: &Function<'a>, _f: oxc_syntax::scope::ScopeFlags) {}
        fn visit_arrow_function_expression(&mut self, _it: &ArrowFunctionExpression<'a>) {}
        fn visit_class_body(&mut self, _it: &ClassBody<'a>) {}
    }
    let mut f = Finder::default();
    f.visit_statement(s);
    f.0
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
        self.module_vars.get(name).map(|i| Binding::Module(*i))
    }

    /// The Lean name of a local of the current function (`shadow_names` for a shadowing one).
    fn lname(&self, name: &str) -> String {
        if let Some(f) = self.frames.last()
            && let Some(i) = f
                .scope
                .iter()
                .rposition(|m| matches!(m.get(name), Some(Binding::Local | Binding::Cell)))
            && let Some(n) = self
                .shadow_names
                .get(&(self.frames.len(), i, name.to_string()))
        {
            return n.clone();
        }
        ident(name)
    }

    fn declare(&mut self, name: &str) -> Binding {
        let cell = self
            .frames
            .last()
            .is_some_and(|f| f.info.cells.contains(name));
        let b = if cell { Binding::Cell } else { Binding::Local };
        let depth = self.frames.len();
        let f = self.frame();
        let at = f.scope.len() - 1;
        // Internal names (`%home`, `%this`) keep their one Lean name.
        let shadows = !name.starts_with('%')
            && f.scope[..at]
                .iter()
                .any(|m| matches!(m.get(name), Some(Binding::Local | Binding::Cell)));
        f.scope[at].insert(name.to_string(), b.clone());
        let key = (depth, at, name.to_string());
        if shadows {
            self.tmp += 1;
            let n = format!("{}_s{}", ident(name), self.tmp);
            self.shadow_names.insert(key, n);
        } else {
            self.shadow_names.remove(&key);
        }
        b
    }

    // -- expressions: each becomes a Lean term of type `JS Val` -------------------------------

    fn read_name(&mut self, name: &str) -> R<String> {
        Ok(match self.lookup(name) {
            Some(Binding::Local) => format!("(pure {})", self.lname(name)),
            Some(Binding::Cell) => format!("(cellGet {})", self.lname(name)),
            Some(Binding::Captured(i)) => format!("(cellGet (cap[{i}]!))"),
            Some(Binding::Module(i)) => {
                self.record_slot(i);
                format!("(cellGet (mod[{i}]!))")
            }
            None => match name {
                // Module-level `this` (ESM) and names of scopes that are not there.
                _ if name.starts_with('%') => "(pure Val.undef)".into(),
                "undefined" => "(pure Val.undef)".into(),
                "NaN" => "(pure (Val.num (0.0/0.0)))".into(),
                "Infinity" => "(pure (Val.num (1.0/0.0)))".into(),
                // A function's `arguments`: a fresh array of the arguments it was called with
                // (writes to it do not reach the parameters, as in strict mode).
                "arguments" => {
                    if self.frames.last().is_none_or(|f| f.is_arrow) {
                        return refuse("arguments outside a non-arrow function");
                    }
                    "(newArray args)".into()
                }
                // Resolved on read: a global the platform shims define (`process`), else an
                // untranslated value.
                _ => format!(
                    "(resolveExt (Val.ext {}))",
                    lean_str(&format!("global:{name}"))
                ),
            },
        })
    }

    /// Statement-level write of a name.
    fn write_name(&mut self, name: &str, value: &str) -> R<String> {
        Ok(match self.lookup(name) {
            Some(Binding::Local) => format!("{} := {}", self.lname(name), value),
            Some(Binding::Cell) => format!("cellSet {} {}", self.lname(name), value),
            Some(Binding::Captured(i)) => format!("cellSet (cap[{i}]!) {value}"),
            Some(Binding::Module(i)) if i < self.own_slots => {
                format!("cellSet (mod[{i}]!) {value}")
            }
            _ => return refuse(format!("assignment to {name}")),
        })
    }

    /// `e` as the value a binding or key named `name` is given: an anonymous function defined
    /// right there takes that name (the spec's NamedEvaluation); anything else is `expr`.
    fn named_expr(&mut self, e: &Expression, name: &str) -> R<String> {
        let anonymous = match e.without_parentheses() {
            Expression::ArrowFunctionExpression(_) => true,
            Expression::FunctionExpression(f) => f.id.is_none(),
            Expression::ClassExpression(c) => c.id.is_none(),
            _ => false,
        };
        if anonymous {
            self.name_hint = Some(name.to_string());
        }
        let r = self.expr(e);
        self.name_hint = None;
        r
    }

    fn args(&mut self, args: &[Argument]) -> R<String> {
        let mut parts = Vec::new();
        let mut spread = false;
        for a in args {
            match a {
                Argument::SpreadElement(s) => {
                    spread = true;
                    parts.push(format!(
                        "(← iterate (← iterableOf d (← {})))",
                        self.expr(&s.argument)?
                    ));
                }
                _ => {
                    let e = a.as_expression().ok_or("argument")?;
                    // An anonymous function passed as an argument has the empty name.
                    parts.push(format!("#[← {}]", self.named_expr(e, "")?));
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
            // `arguments` is the function's own, not a global.
            Expression::Identifier(id)
                if self.lookup(&id.name).is_none() && id.name != "arguments" =>
            {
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

    /// An expression as a Lean term of the function's monad. In an `async` body, an expression
    /// without `await` is one `JS` action (`liftJS`), so the continuation monad only sees the
    /// steps that can suspend.
    fn expr(&mut self, e: &Expression) -> R<String> {
        if !self.in_js && self.frames.last().is_some_and(|f| f.is_async) && !contains_await(e) {
            self.in_js = true;
            let r = self.expr_inner(e);
            self.in_js = false;
            return Ok(format!("(liftJS {})", r?));
        }
        self.expr_inner(e)
    }

    fn expr_inner(&mut self, e: &Expression) -> R<String> {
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
                        parts.push(format!("(← toStrP (← {}))", self.expr(x)?));
                    }
                }
                if parts.is_empty() {
                    "(pure (Val.str (Str.ofString \"\")))".into()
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
            Expression::ThisExpression(_) => self.read_this()?,
            Expression::ArrayExpression(a) => {
                let mut parts = Vec::new();
                for el in &a.elements {
                    match el {
                        ArrayExpressionElement::SpreadElement(s) => parts.push(format!(
                            "(← iterate (← iterableOf d (← {})))",
                            self.expr(&s.argument)?
                        )),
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
                            // A static key names an anonymous function defined as its value
                            // (`get k` / `set k` for accessors); a computed one is unknown here.
                            let key_name = match (&p.key, p.computed) {
                                (PropertyKey::StaticIdentifier(id), false) => {
                                    Some(id.name.to_string())
                                }
                                (PropertyKey::StringLiteral(s), false) => Some(s.value.to_string()),
                                _ => None,
                            };
                            if p.method || p.kind != PropertyKind::Init {
                                if let Expression::FunctionExpression(f) = &p.value {
                                    self.method_value = Some(f.span.start);
                                }
                            }
                            let v = match key_name {
                                Some(k) => {
                                    let n = match p.kind {
                                        PropertyKind::Init => k,
                                        PropertyKind::Get => format!("get {k}"),
                                        PropertyKind::Set => format!("set {k}"),
                                    };
                                    self.named_expr(&p.value, &n)?
                                }
                                None => self.expr(&p.value)?,
                            };
                            match p.kind {
                                PropertyKind::Init => {
                                    let _ = write!(s, "; putV {t} {key} (← {v})");
                                }
                                PropertyKind::Get => {
                                    let _ = write!(
                                        s,
                                        "; defineLiteralAccessor {t} {key} (← {v}) Val.undef"
                                    );
                                }
                                PropertyKind::Set => {
                                    let _ = write!(
                                        s,
                                        "; defineLiteralAccessor {t} {key} Val.undef (← {v})"
                                    );
                                }
                            }
                        }
                        ObjectPropertyKind::SpreadProperty(sp) => {
                            let v = self.expr(&sp.argument)?;
                            let _ = write!(s, "; spreadIntoP d {t} (← {v})");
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
                        format!("(do negate (← {a}))")
                    }
                    UnaryOperator::UnaryPlus => format!("(do pure (Val.num (← toNum (← {a}))))"),
                    UnaryOperator::Typeof => match &u.argument {
                        Expression::Identifier(id) if self.lookup(&id.name).is_none() => {
                            format!("(typeOfGlobalP {})", lean_str(&id.name))
                        }
                        _ => format!("(do typeOfP (← {a}))"),
                    },
                    UnaryOperator::Void => format!("(do discard {a}; pure Val.undef)"),
                    UnaryOperator::BitwiseNot => format!("(do bitNot (← {a}))"),
                    UnaryOperator::Delete => match u.argument.without_parentheses() {
                        Expression::StaticMemberExpression(m) => {
                            let o = self.expr(&m.object)?;
                            format!("(do deleteProp (← {o}) {})", js_str(&m.property.name))
                        }
                        Expression::ComputedMemberExpression(m) => {
                            let o = self.expr(&m.object)?;
                            let k = self.expr(&m.expression)?;
                            format!("(do deleteProp (← {o}) (← {k}))")
                        }
                        _ => return refuse("delete of a non-property"),
                    },
                }
            }
            Expression::BinaryExpression(b) => {
                let l = self.expr(&b.left)?;
                let r = self.expr(&b.right)?;
                let f = match b.operator {
                    BinaryOperator::Addition => "addP",
                    BinaryOperator::Subtraction => "sub",
                    BinaryOperator::Multiplication => "mul",
                    BinaryOperator::Division => "div",
                    BinaryOperator::Remainder => "rem",
                    BinaryOperator::LessThan => "lt",
                    BinaryOperator::LessEqualThan => "le",
                    BinaryOperator::GreaterThan => "gt",
                    BinaryOperator::GreaterEqualThan => "ge",
                    BinaryOperator::StrictEquality => "seqP",
                    BinaryOperator::StrictInequality => "sneP",
                    BinaryOperator::Equality => "leqP",
                    BinaryOperator::Inequality => "lneP",
                    BinaryOperator::In => "hasIn",
                    BinaryOperator::Instanceof => "instanceOfP d",
                    BinaryOperator::Exponential => "expo",
                    BinaryOperator::ShiftLeft => "shl",
                    BinaryOperator::ShiftRight => "sar",
                    BinaryOperator::ShiftRightZeroFill => "shr",
                    BinaryOperator::BitwiseOR => "bitOr",
                    BinaryOperator::BitwiseXOR => "bitXor",
                    BinaryOperator::BitwiseAnd => "bitAnd",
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
            Expression::StaticMemberExpression(m) if matches!(m.object, Expression::Super(_)) => {
                self.super_get(&js_str(&m.property.name))?
            }
            Expression::ComputedMemberExpression(m) if matches!(m.object, Expression::Super(_)) => {
                let k = self.expr(&m.expression)?;
                self.super_get(&format!("(← {k})"))?
            }
            Expression::PrivateFieldExpression(m) => self.private_get(m)?,
            Expression::PrivateInExpression(p) => {
                let name = self.private_name(&p.left.name)?;
                let o = self.expr(&p.right)?;
                let home = self.read_home()?;
                format!("(do privHas (← {o}) (← {home}) {name})")
            }
            Expression::StaticMemberExpression(m) => {
                if let Some(g) = self.dotted_global(e) {
                    // Environment facts and values the platform models resolve on read.
                    return Ok(format!(
                        "(resolveExt (Val.ext {}))",
                        lean_str(&format!("global:{g}"))
                    ));
                }
                let o = self.expr(&m.object)?;
                let k = lean_str(&m.property.name);
                if m.optional
                    && let Some(g) = self.chain_guard(&o)
                {
                    format!("(do builtinGetP d (← {g}) {k})")
                } else if m.optional {
                    let t = self.fresh("o");
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else builtinGetP d {t} {k})"
                    )
                } else {
                    format!("(do builtinGetP d (← {o}) {k})")
                }
            }
            Expression::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let k = self.expr(&m.expression)?;
                if m.optional
                    && let Some(g) = self.chain_guard(&o)
                {
                    format!("(do getVP d (← {g}) (← {k}))")
                } else if m.optional {
                    let t = self.fresh("o");
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else getVP d {t} (← {k}))"
                    )
                } else {
                    format!("(do getVP d (← {o}) (← {k}))")
                }
            }
            Expression::ChainExpression(c) => {
                let saved = self.chain.replace(vec![]);
                let tail = match &c.expression {
                    ChainElement::CallExpression(call) => self.call(call),
                    ChainElement::TSNonNullExpression(x) => self.expr(&x.expression),
                    other => match other.as_member_expression() {
                        Some(m) => self.member_expr(m),
                        None => Err("chain".into()),
                    },
                };
                let steps = std::mem::replace(&mut self.chain, saved).unwrap_or_default();
                let tail = tail?;
                if steps.is_empty() {
                    tail
                } else {
                    format!("(do {}; {tail})", steps.join("; "))
                }
            }
            Expression::CallExpression(call) => self.call(call)?,
            Expression::NewExpression(n) => {
                // Translated classes construct in Lean; imports and untranslated globals become
                // `new:<module>#<name>` / `new:global:<name>` calls (see `construct`).
                let callee = self.expr(&n.callee)?;
                let args = self.args(&n.arguments)?;
                format!("(do constructP d (← {callee}) {args})")
            }
            Expression::ArrowFunctionExpression(a) => {
                let js_name = self.name_hint.take();
                let name = self.fresh("arrow");
                let fid = self.function(
                    &name,
                    a.span.start,
                    &a.params,
                    &a.body,
                    if a.expression { 2 } else { 1 },
                    a.span.end,
                    a.r#async,
                )?;
                if let Some(n) = js_name {
                    self.js_names.insert(fid, n);
                }
                self.closure(fid, a.span.start)?
            }
            Expression::FunctionExpression(f) => {
                let js_name = match &f.id {
                    Some(id) => {
                        self.name_hint = None;
                        Some(id.name.to_string())
                    }
                    None => self.name_hint.take(),
                };
                let name =
                    f.id.as_ref()
                        .map(|i| i.name.to_string())
                        .unwrap_or_else(|| self.fresh("fn"));
                let fid = self.function_of(&name, f)?;
                if f.generator && !f.r#async {
                    return self.closure(fid, f.span.start);
                }
                if let Some(n) = js_name {
                    self.js_names.insert(fid, n);
                }
                if self.method_value == Some(f.span.start) {
                    self.method_value = None;
                    self.closure(fid, f.span.start)?
                } else {
                    self.function_closure(fid, f)?
                }
            }
            Expression::AssignmentExpression(a) => {
                let (lines, v) = self.assignment(a, true)?;
                format!("(do {}; pure {v})", lines.join("; "))
            }
            Expression::UpdateExpression(u) => {
                let (lines, v) = self.update(u, true)?;
                format!("(do {}; pure {v})", lines.join("; "))
            }
            Expression::AwaitExpression(a) => {
                if !self.frames.last().is_some_and(|f| f.is_async) {
                    // Module-level `await import("m")`: the namespace, read at once. The module
                    // was requested and evaluated first; only the turn TLA yields is not modelled.
                    if let Expression::ImportExpression(ie) = a.argument.without_parentheses()
                        && let Expression::StringLiteral(lit) = &ie.source
                        && ie.options.is_none()
                    {
                        return self.read_name(&dynamic_import_local(&lit.value));
                    }
                    return refuse("await outside an async function");
                }
                let v = self.expr(&a.argument)?;
                format!("(do awaitV (← {v}))")
            }
            Expression::RegExpLiteral(r) => format!(
                "(regexNew {} {})",
                lean_str(r.regex.pattern.text.as_str()),
                lean_str(&r.regex.flags.to_string())
            ),
            Expression::ClassExpression(c) => {
                let name =
                    c.id.as_ref()
                        .map(|i| i.name.to_string())
                        .unwrap_or_else(|| "(anonymous class)".into());
                // The constructor's `name`: its own, the binding's (NamedEvaluation), or "".
                let hint = self.name_hint.take();
                self.class_name = Some(match &c.id {
                    Some(id) => id.name.to_string(),
                    None => hint.unwrap_or_default(),
                });
                self.frame().scope.push(BTreeMap::new());
                let r = self.class_expr(c, &name);
                self.frame().scope.pop();
                r?
            }
            // `String.raw` (the global's) only: the raw strings with the substitutions between,
            // each as `String(x)`. Other tags need template objects (frozen, one per site).
            Expression::TaggedTemplateExpression(t) => {
                let is_raw = matches!(&t.tag, Expression::StaticMemberExpression(m)
                    if m.property.name == "raw"
                        && matches!(&m.object, Expression::Identifier(o) if o.name == "String")
                        && self.lookup("String").is_none());
                if !is_raw || t.type_arguments.is_some() {
                    return refuse("tagged template");
                }
                let mut parts = Vec::new();
                for (i, q) in t.quasi.quasis.iter().enumerate() {
                    let raw = q.value.raw.as_str();
                    if !raw.is_empty() {
                        parts.push(format!("(Str.ofString {})", lean_str(raw)));
                    }
                    if let Some(x) = t.quasi.expressions.get(i) {
                        parts.push(format!("(← toStrP (← {}))", self.expr(x)?));
                    }
                }
                if parts.is_empty() {
                    "(pure (Val.str (Str.ofString \"\")))".into()
                } else {
                    format!("(do pure (Val.str ({})))", parts.join(" ++ "))
                }
            }
            // An opaque value (`bigintLit`): only arithmetic on it leaves the model, so a
            // module-level constant or a branch that never runs (`win32` only) costs nothing.
            Expression::BigIntLiteral(b) => format!(
                "(bigintLit {})",
                lean_str(b.raw.as_ref().map_or("0", |r| r.trim_end_matches('n')))
            ),
            // `import("m")` of a module linked into the program: its namespace, as a resolved
            // promise (the module was requested statically, so it has been evaluated).
            Expression::ImportExpression(ie) => match &ie.source {
                Expression::StringLiteral(lit) if ie.options.is_none() => {
                    let read = self.read_name(&dynamic_import_local(&lit.value))?;
                    format!("(do let v ← {read}; return Val.ref (← promiseResolve v))")
                }
                _ => return refuse("dynamic import of a computed specifier"),
            },
            Expression::YieldExpression(y) => {
                let sgen = self.frames.last().is_some_and(|f| f.sgen);
                if !self.frames.last().is_some_and(|f| f.agen || f.sgen) {
                    return refuse("yield");
                }
                if y.delegate {
                    return refuse("yield*");
                }
                let v = match &y.argument {
                    Some(a) => self.expr(a)?,
                    None => "(pure Val.undef)".into(),
                };
                if sgen {
                    format!("(sgenYield sgS (← {v}))")
                } else {
                    format!("(agenYield agS (← {v}))")
                }
            }
            Expression::MetaProperty(m) if m.meta.name == "import" => format!(
                "(pure (Val.ext {}))",
                lean_str(&format!("{}#import.meta", self.path))
            ),
            // `new.target` in a class constructor's own body: the constructor `new` was applied to.
            Expression::MetaProperty(_) => {
                let f = self.frames.last().ok_or("frame")?;
                match (&f.ctor, f.is_arrow) {
                    (Some(c), false) if !c.new_target.is_empty() => {
                        format!("(pure {})", c.new_target)
                    }
                    _ => return refuse("new.target outside a class constructor's own body"),
                }
            }
            other => {
                return refuse(format!(
                    "expression at {}",
                    self.line_of(other.span().start)
                ));
            }
        })
    }

    /// In a chain, evaluate `v` as a step; the term reads its value.
    fn chain_step(&mut self, v: &str) -> Option<String> {
        let t = self.fresh("c");
        let steps = self.chain.as_mut()?;
        steps.push(format!("let {t} ← {v}"));
        Some(format!("(pure {t})"))
    }

    /// In a chain, evaluate `v` as a step that ends the chain with `undefined` when nullish.
    fn chain_guard(&mut self, v: &str) -> Option<String> {
        let t = self.fresh("c");
        let steps = self.chain.as_mut()?;
        steps.push(format!("let {t} ← {v}"));
        steps.push(format!(
            "if isNullish {t} then return Val.undef else pure ()"
        ));
        Some(format!("(pure {t})"))
    }

    fn member_expr(&mut self, m: &MemberExpression) -> R<String> {
        match m {
            MemberExpression::StaticMemberExpression(s) => {
                let o = self.expr(&s.object)?;
                let k = lean_str(&s.property.name);
                if s.optional
                    && let Some(g) = self.chain_guard(&o)
                {
                    return Ok(format!("(do builtinGetP d (← {g}) {k})"));
                }
                let t = self.fresh("o");
                Ok(if s.optional {
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else builtinGetP d {t} {k})"
                    )
                } else {
                    format!("(do builtinGetP d (← {o}) {k})")
                })
            }
            MemberExpression::ComputedMemberExpression(c) => {
                let o = self.expr(&c.object)?;
                let k = self.expr(&c.expression)?;
                if c.optional
                    && let Some(g) = self.chain_guard(&o)
                {
                    return Ok(format!("(do getVP d (← {g}) (← {k}))"));
                }
                let t = self.fresh("o");
                Ok(if c.optional {
                    format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else getVP d {t} (← {k}))"
                    )
                } else {
                    format!("(do getVP d (← {o}) (← {k}))")
                })
            }
            MemberExpression::PrivateFieldExpression(p) => self.private_get(p),
        }
    }

    /// `#name` of the innermost class being emitted, as a Lean string.
    fn private_name(&self, name: &str) -> R<String> {
        match self.class_privs.last() {
            Some(set) if set.contains(name) => Ok(lean_str(&format!("#{name}"))),
            _ => refuse("a private name of an enclosing class"),
        }
    }

    fn private_get(&mut self, m: &PrivateFieldExpression) -> R<String> {
        let o = self.expr(&m.object)?;
        let name = self.private_name(&m.field.name)?;
        let home = self.read_home()?;
        if m.optional
            && let Some(g) = self.chain_guard(&o)
        {
            return Ok(format!("(do privGet (← {g}) (← {home}) {name})"));
        }
        Ok(if m.optional {
            let t = self.fresh("o");
            format!(
                "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else privGet {t} (← {home}) {name})"
            )
        } else {
            format!("(do privGet (← {o}) (← {home}) {name})")
        })
    }

    /// `super[key]` (a Lean `Val` term) read with this function's `this`.
    fn super_get(&mut self, key: &str) -> R<String> {
        let st = self.super_is_static()?;
        let home = self.read_home()?;
        let this = self.read_this()?;
        Ok(format!("(do superGet d (← {home}) {st} {key} (← {this}))"))
    }

    fn call(&mut self, c: &CallExpression) -> R<String> {
        let args = self.args(&c.arguments)?;
        let callee = c.callee.without_parentheses();
        // Globals the library implements, or any other global (`console.log`) as an import.
        if let Some(g) = self.dotted_global(callee) {
            // `g?.()` on a global: called unless it resolves to undefined or null (an untranslated
            // global resolves to itself, and the caller's `Ext` answers the call).
            return Ok(if LIBRARY_GLOBALS.contains(&g.as_str()) {
                format!("(do globalCallP d {} {args})", lean_str(&g))
            } else if c.optional {
                // `process.stderr.hasColors?.()`: a global the shims define may be absent.
                let ext = lean_str(&format!("global:{g}"));
                format!(
                    "(do if isNullish (← resolveExt (Val.ext {ext})) then pure Val.undef else callValP d (Val.ext {ext}) Val.undef {args})"
                )
            } else {
                format!(
                    "(do callValP d (Val.ext {}) Val.undef {args})",
                    lean_str(&format!("global:{g}"))
                )
            });
        }
        match callee {
            Expression::Super(_) => refuse("super(...) inside an expression"),
            Expression::StaticMemberExpression(m) if matches!(m.object, Expression::Super(_)) => {
                let f = self.super_get(&js_str(&m.property.name))?;
                let this = self.read_this()?;
                Ok(format!("(do callValP d (← {f}) (← {this}) {args})"))
            }
            Expression::ComputedMemberExpression(m) if matches!(m.object, Expression::Super(_)) => {
                let k = self.expr(&m.expression)?;
                let f = self.super_get(&format!("(← {k})"))?;
                let this = self.read_this()?;
                Ok(format!("(do callValP d (← {f}) (← {this}) {args})"))
            }
            Expression::PrivateFieldExpression(m) => {
                let o = self.expr(&m.object)?;
                let name = self.private_name(&m.field.name)?;
                let home = self.read_home()?;
                let t = self.fresh("r");
                if m.optional || c.optional {
                    Ok(format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else callValP d (← privGet {t} (← {home}) {name}) {t} {args})"
                    ))
                } else {
                    Ok(format!(
                        "(do let {t} ← {o}; callValP d (← privGet {t} (← {home}) {name}) {t} {args})"
                    ))
                }
            }
            Expression::StaticMemberExpression(m)
                if self.chain.is_some() && (m.optional || c.optional) =>
            {
                let o = self.expr(&m.object)?;
                let name = lean_str(&m.property.name);
                let o = if m.optional {
                    self.chain_guard(&o)
                } else {
                    self.chain_step(&o)
                }
                .ok_or("chain")?;
                if c.optional {
                    let f = self
                        .chain_guard(&format!("(do builtinGetP d (← {o}) {name})"))
                        .ok_or("chain")?;
                    Ok(format!("(do callValP d (← {f}) (← {o}) {args})"))
                } else {
                    Ok(format!("(do callMethodP d (← {o}) {name} {args})"))
                }
            }
            Expression::ComputedMemberExpression(m)
                if self.chain.is_some() && (m.optional || c.optional) =>
            {
                let o = self.expr(&m.object)?;
                let o = if m.optional {
                    self.chain_guard(&o)
                } else {
                    self.chain_step(&o)
                }
                .ok_or("chain")?;
                let k = self.expr(&m.expression)?;
                let f = format!("(do getVP d (← {o}) (← {k}))");
                let f = if c.optional {
                    self.chain_guard(&f)
                } else {
                    self.chain_step(&f)
                }
                .ok_or("chain")?;
                Ok(format!("(do callValP d (← {f}) (← {o}) {args})"))
            }
            Expression::StaticMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let name = lean_str(&m.property.name);
                let t = self.fresh("r");
                if m.optional || c.optional {
                    Ok(format!(
                        "(do let {t} ← {o}; if isNullish {t} then pure Val.undef else callMethodP d {t} {name} {args})"
                    ))
                } else {
                    self.record(("*".into(), m.property.name.to_string()));
                    Ok(format!("(do callMethodP d (← {o}) {name} {args})"))
                }
            }
            Expression::ComputedMemberExpression(m) => {
                let o = self.expr(&m.object)?;
                let k = self.expr(&m.expression)?;
                let t = self.fresh("r");
                Ok(format!(
                    "(do let {t} ← {o}; callValP d (← getVP d {t} (← {k})) {t} {args})"
                ))
            }
            _ => {
                let f = self.expr(callee)?;
                if c.optional
                    && let Some(g) = self.chain_guard(&f)
                {
                    return Ok(format!("(do callValP d (← {g}) Val.undef {args})"));
                }
                if c.optional {
                    let t = self.fresh("f");
                    Ok(format!(
                        "(do let {t} ← {f}; if isNullish {t} then pure Val.undef else callValP d {t} Val.undef {args})"
                    ))
                } else {
                    Ok(format!("(do callValP d (← {f}) Val.undef {args})"))
                }
            }
        }
    }

    /// An assignment target with its object and key evaluated (into `pre`), so the target is
    /// evaluated once, before the right-hand side, as in JavaScript.
    fn place_simple(&mut self, t: &SimpleAssignmentTarget, pre: &mut Vec<String>) -> R<Place> {
        match t {
            SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                Ok(Place::Name(id.name.to_string()))
            }
            SimpleAssignmentTarget::TSAsExpression(x) => self.place_expr(&x.expression, pre),
            SimpleAssignmentTarget::TSSatisfiesExpression(x) => self.place_expr(&x.expression, pre),
            SimpleAssignmentTarget::TSNonNullExpression(x) => self.place_expr(&x.expression, pre),
            SimpleAssignmentTarget::TSTypeAssertion(x) => self.place_expr(&x.expression, pre),
            other => match other.as_member_expression() {
                Some(m) => self.place_member(m, pre),
                None => refuse("assignment target"),
            },
        }
    }

    fn place_expr(&mut self, e: &Expression, pre: &mut Vec<String>) -> R<Place> {
        match e.without_parentheses() {
            Expression::Identifier(id) => Ok(Place::Name(id.name.to_string())),
            Expression::TSNonNullExpression(x) => self.place_expr(&x.expression, pre),
            Expression::TSAsExpression(x) => self.place_expr(&x.expression, pre),
            other => match other.as_member_expression() {
                Some(m) => self.place_member(m, pre),
                None => refuse("assignment target"),
            },
        }
    }

    fn place_member(&mut self, m: &MemberExpression, pre: &mut Vec<String>) -> R<Place> {
        let o = self.fresh("po");
        match m {
            MemberExpression::StaticMemberExpression(s) => {
                if matches!(s.object, Expression::Super(_)) {
                    return refuse("assignment to a super property");
                }
                pre.push(format!("let {o} ← {}", self.expr(&s.object)?));
                Ok(Place::Member(o, js_str(&s.property.name)))
            }
            MemberExpression::ComputedMemberExpression(c) => {
                if matches!(c.object, Expression::Super(_)) {
                    return refuse("assignment to a super property");
                }
                pre.push(format!("let {o} ← {}", self.expr(&c.object)?));
                let k = self.fresh("pk");
                pre.push(format!("let {k} ← {}", self.expr(&c.expression)?));
                Ok(Place::Member(o, k))
            }
            MemberExpression::PrivateFieldExpression(p) => {
                pre.push(format!("let {o} ← {}", self.expr(&p.object)?));
                let name = self.private_name(&p.field.name)?;
                let h = self.fresh("ph");
                let home = self.read_home()?;
                pre.push(format!("let {h} ← {home}"));
                Ok(Place::Private(o, h, name))
            }
        }
    }

    fn place_read(&mut self, p: &Place) -> R<String> {
        Ok(match p {
            Place::Name(n) => self.read_name(n)?,
            Place::Member(o, k) => format!("(getVP d {o} {k})"),
            Place::Private(o, h, n) => format!("(privGet {o} {h} {n})"),
        })
    }

    /// The write as a `do` element; `in_expr` rules out a plain `let mut` local (those that are
    /// assigned inside expressions are cells, see `Collector::expr_assigned`).
    fn place_write(&mut self, p: &Place, v: &str, in_expr: bool) -> R<String> {
        Ok(match p {
            Place::Name(n) => {
                if in_expr && matches!(self.lookup(n), Some(Binding::Local)) {
                    return refuse("assignment to a local inside an expression");
                }
                self.write_name(n, v)?
            }
            Place::Member(o, k) => format!("putVP d {o} {k} {v}"),
            Place::Private(o, h, n) => format!("privSet {o} {h} {n} {v}"),
        })
    }

    /// An assignment as `do` elements, and the variable holding its value. `in_expr`: the
    /// elements go in a nested `do` (an expression), not the function's own block.
    fn assignment(&mut self, a: &AssignmentExpression, in_expr: bool) -> R<(Vec<String>, String)> {
        let mut pre = Vec::new();
        let place = match a.left.as_simple_assignment_target() {
            Some(t) => self.place_simple(t, &mut pre)?,
            None => {
                // `[a, b] = xs`, `({ k: this.x } = o)`: the right side once, then each target in
                // order; the expression's value is the right side.
                if a.operator != AssignmentOperator::Assign {
                    return refuse("compound destructuring assignment");
                }
                let v = self.fresh("av");
                pre.push(format!("let {v} ← {}", self.expr(&a.right)?));
                self.assign_target(&a.left, &v, &mut pre, in_expr)?;
                return Ok((pre, v));
            }
        };
        let v = self.fresh("av");
        let op = match a.operator {
            AssignmentOperator::Assign => None,
            AssignmentOperator::Addition => Some("addP"),
            AssignmentOperator::Subtraction => Some("sub"),
            AssignmentOperator::Multiplication => Some("mul"),
            AssignmentOperator::Division => Some("div"),
            AssignmentOperator::Remainder => Some("rem"),
            AssignmentOperator::Exponential => Some("expo"),
            AssignmentOperator::ShiftLeft => Some("shl"),
            AssignmentOperator::ShiftRight => Some("sar"),
            AssignmentOperator::ShiftRightZeroFill => Some("shr"),
            AssignmentOperator::BitwiseOR => Some("bitOr"),
            AssignmentOperator::BitwiseXOR => Some("bitXor"),
            AssignmentOperator::BitwiseAnd => Some("bitAnd"),
            AssignmentOperator::LogicalOr
            | AssignmentOperator::LogicalAnd
            | AssignmentOperator::LogicalNullish => {
                // Short-circuit: the right side runs, and the target is written, only when
                // the old value calls for it.
                let o = self.fresh("ao");
                pre.push(format!("let {o} ← {}", self.place_read(&place)?));
                let cond = match a.operator {
                    AssignmentOperator::LogicalOr => format!("!(truthy {o})"),
                    AssignmentOperator::LogicalAnd => format!("truthy {o}"),
                    _ => format!("isNullish {o}"),
                };
                let rhs = match &place {
                    Place::Name(n) => {
                        let n = n.clone();
                        self.named_expr(&a.right, &n)?
                    }
                    _ => self.expr(&a.right)?,
                };
                let n = self.fresh("an");
                let w = self.place_write(&place, &n, true);
                match w {
                    Ok(w) => pre.push(format!(
                        "let {v} ← (if {cond} then (do let {n} ← {rhs}; {w}; pure {n}) else pure {o})"
                    )),
                    Err(e) if in_expr => return Err(e),
                    Err(_) => {
                        // A `let mut` local at statement level: a `do`-level `if`.
                        let w = self.place_write(&place, &format!("(← {rhs})"), false)?;
                        pre.push(format!("if {cond} then\n  {w}"));
                        pre.push(format!("let {v} := Val.undef"));
                    }
                }
                return Ok((pre, v));
            }
        };
        match op {
            None => {
                // `x = () => …` names the function `x` (not `o.x = …`).
                let rhs = match &place {
                    Place::Name(n) => {
                        let n = n.clone();
                        self.named_expr(&a.right, &n)?
                    }
                    _ => self.expr(&a.right)?,
                };
                pre.push(format!("let {v} ← {rhs}"))
            }
            Some(f) => {
                let old = self.place_read(&place)?;
                let o = self.fresh("ao");
                pre.push(format!("let {o} ← {old}"));
                let rhs = self.expr(&a.right)?;
                pre.push(format!("let {v} ← {f} {o} (← {rhs})"));
            }
        }
        pre.push(self.place_write(&place, &v, in_expr)?);
        Ok((pre, v))
    }

    /// Destructuring assignment of the value `v` (a pure Lean term or `(← …)`) to a target.
    fn assign_target(
        &mut self,
        t: &AssignmentTarget,
        v: &str,
        pre: &mut Vec<String>,
        in_expr: bool,
    ) -> R<()> {
        if let Some(st) = t.as_simple_assignment_target() {
            let place = self.place_simple(st, pre)?;
            let x = self.fresh("dv");
            pre.push(format!("let {x} := {v}"));
            pre.push(self.place_write(&place, &x, in_expr)?);
            return Ok(());
        }
        match t {
            AssignmentTarget::ArrayAssignmentTarget(a) => {
                let it = self.fresh("d");
                pre.push(format!("let {it} ← iterate (← iterableOf d {v})"));
                for (i, el) in a.elements.iter().enumerate() {
                    if let Some(el) = el {
                        let x = format!("(({it}[{i}]?).getD Val.undef)");
                        self.assign_maybe_default(el, &x, pre, in_expr)?;
                    }
                }
                if let Some(rest) = &a.rest {
                    let n = a.elements.len();
                    let r = format!("(← newArray ({it}.extract {n} {it}.size))");
                    self.assign_target(&rest.target, &r, pre, in_expr)?;
                }
            }
            AssignmentTarget::ObjectAssignmentTarget(o) => {
                let src = self.fresh("d");
                pre.push(format!("let {src} := {v}"));
                // Destructuring null or undefined throws, even with no properties.
                pre.push(format!(
                    "(if {src} matches .undef | .null then (typeError \"Cannot destructure undefined or null\" : JS Unit) else pure ())"
                ));
                let mut keys = Vec::new();
                for prop in &o.properties {
                    match prop {
                        AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                            let name = p.binding.name.to_string();
                            keys.push(format!("(Str.ofString {})", lean_str(&name)));
                            let get = format!("(← builtinGetP d {src} {})", lean_str(&name));
                            let x = self.fresh("dv");
                            pre.push(format!("let {x} := {get}"));
                            let val = match &p.init {
                                Some(init) => {
                                    let dflt = self.named_expr(init, &name)?;
                                    format!("(← if {x} matches .undef then {dflt} else pure {x})")
                                }
                                None => x,
                            };
                            let y = self.fresh("dv");
                            pre.push(format!("let {y} := {val}"));
                            pre.push(self.place_write(&Place::Name(name), &y, in_expr)?);
                        }
                        AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                            let get = if p.computed {
                                let ke = p.name.as_expression().ok_or("computed key")?;
                                let k = self.fresh("dk");
                                pre.push(format!("let {k} ← toKey (← {})", self.expr(ke)?));
                                keys.push(k.clone());
                                format!("(← getPropP d {src} {k})")
                            } else {
                                let key = p.name.static_name().ok_or("pattern key")?.to_string();
                                keys.push(format!("(Str.ofString {})", lean_str(&key)));
                                format!("(← builtinGetP d {src} {})", lean_str(&key))
                            };
                            self.assign_maybe_default(&p.binding, &get, pre, in_expr)?;
                        }
                    }
                }
                if let Some(rest) = &o.rest {
                    let r = format!("(← objectRestP d {src} #[{}])", keys.join(", "));
                    self.assign_target(&rest.target, &r, pre, in_expr)?;
                }
            }
            _ => return refuse("assignment target"),
        }
        Ok(())
    }

    fn assign_maybe_default(
        &mut self,
        t: &AssignmentTargetMaybeDefault,
        v: &str,
        pre: &mut Vec<String>,
        in_expr: bool,
    ) -> R<()> {
        match t {
            AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                let x = self.fresh("dv");
                pre.push(format!("let {x} := {v}"));
                let dflt = self.expr(&d.init)?;
                let w = format!("(← if {x} matches .undef then {dflt} else pure {x})");
                self.assign_target(&d.binding, &w, pre, in_expr)
            }
            other => {
                let t = other.as_assignment_target().ok_or("assignment target")?;
                self.assign_target(t, v, pre, in_expr)
            }
        }
    }

    /// `++x` / `x--`: ToNumeric of the old value, the new value written; the expression's value
    /// is the new value (prefix) or the old number (postfix).
    fn update(&mut self, u: &UpdateExpression, in_expr: bool) -> R<(Vec<String>, String)> {
        let mut pre = Vec::new();
        let place = self.place_simple(&u.argument, &mut pre)?;
        let o = self.fresh("uo");
        pre.push(format!("let {o} ← toNum (← {})", self.place_read(&place)?));
        let n = self.fresh("un");
        let op = if u.operator == UpdateOperator::Increment {
            "+"
        } else {
            "-"
        };
        pre.push(format!("let {n} := Val.num ({o} {op} 1.0)"));
        pre.push(self.place_write(&place, &n, in_expr)?);
        Ok((
            pre,
            if u.prefix {
                n
            } else {
                format!("(Val.num {o})")
            },
        ))
    }

    fn closure(&mut self, fid: usize, start: u32) -> R<String> {
        Ok(format!(
            "(newClosure (lk.base + {fid}) {})",
            self.captures(start)?
        ))
    }

    /// A `function` declaration's or expression's closure: an ordinary function (neither async
    /// nor a generator) has its own `prototype` and is a constructor (`newFunction`).
    fn function_closure(&mut self, fid: usize, f: &Function) -> R<String> {
        if f.r#async || f.generator {
            return self.closure(fid, f.span.start);
        }
        Ok(format!(
            "(newFunction (lk.base + {fid}) {})",
            self.captures(f.span.start)?
        ))
    }

    /// The captured cells of the function keyed by `start`, as a Lean array.
    fn captures(&mut self, start: u32) -> R<String> {
        let info = self.infos.get(&start).cloned().unwrap_or_default();
        let mut caps = Vec::new();
        for name in &info.free {
            match self.lookup(name) {
                Some(Binding::Cell) => caps.push(self.lname(name)),
                Some(Binding::Captured(i)) => caps.push(format!("cap[{i}]!")),
                Some(Binding::Local) => return refuse(format!("captured non-cell {name}")),
                _ => {}
            }
        }
        Ok(format!("#[{}]", caps.join(", ")))
    }

    // -- classes --------------------------------------------------------------------------------

    /// A class declaration: its binding, then the class, then its static fields (which may name
    /// the class).
    fn class_decl(&mut self, c: &Class, out: &mut String, ind: &str) -> R<()> {
        let name = class_binding_name(c);
        if let Some(i) = self.module_vars.get(&name).copied()
            && self.frames.len() == 1
        {
            self.module_class = Some((i, name.clone()));
            let r = self.class_def(c, &name);
            self.module_class = None;
            let (lines, f, statics) = r?;
            for l in lines {
                let _ = writeln!(out, "{ind}{l}");
            }
            let _ = writeln!(out, "{ind}cellSet (mod[{i}]!) {f}");
            for l in statics {
                let _ = writeln!(out, "{ind}{l}");
            }
            return Ok(());
        }
        let b = if self.take_precreated(&name) {
            Binding::Cell
        } else {
            let b = self.declare(&name);
            if matches!(b, Binding::Cell) {
                let _ = writeln!(out, "{ind}let {} ← cellNew Val.undef", self.lname(&name));
            }
            b
        };
        let (lines, f, statics) = self.class_def(c, &name)?;
        for l in lines {
            let _ = writeln!(out, "{ind}{l}");
        }
        match b {
            Binding::Cell => {
                let _ = writeln!(out, "{ind}cellSet {} {f}", self.lname(&name));
            }
            _ => {
                let _ = writeln!(out, "{ind}let mut {} := {f}", self.lname(&name));
            }
        }
        for l in statics {
            let _ = writeln!(out, "{ind}{l}");
        }
        Ok(())
    }

    /// A class expression as one `do` term; a named one binds its name for its members.
    fn class_expr(&mut self, c: &Class, name: &str) -> R<String> {
        let mut pre = Vec::new();
        let named = c.id.is_some();
        let b = if named {
            Some(self.declare(name))
        } else {
            None
        };
        if matches!(b, Some(Binding::Cell)) {
            pre.push(format!("let {} ← cellNew Val.undef", self.lname(name)));
        }
        let (lines, f, statics) = self.class_def(c, name)?;
        pre.extend(lines);
        if matches!(b, Some(Binding::Cell)) {
            pre.push(format!("cellSet {} {f}", self.lname(name)));
        }
        pre.extend(statics);
        pre.push(format!("pure {f}"));
        Ok(format!("(do {})", pre.join("; ")))
    }

    /// ClassDefinitionEvaluation as `do` lines: returns the lines, the variable holding the
    /// class, and the lines running its static field initialisers.
    fn class_def(&mut self, c: &Class, cname: &str) -> R<(Vec<String>, String, Vec<String>)> {
        // A declaration is named by its binding (`export default class {}`: "default").
        let js_name = self.class_name.take().unwrap_or_else(|| match cname {
            "%default" => "default".into(),
            n => n.into(),
        });
        if !c.decorators.is_empty() {
            return refuse("decorator");
        }
        let mut privs = BTreeSet::new();
        for el in &c.body.body {
            let key = match el {
                ClassElement::MethodDefinition(m) => &m.key,
                ClassElement::PropertyDefinition(p) => &p.key,
                _ => continue,
            };
            if let PropertyKey::PrivateIdentifier(id) = key {
                privs.insert(id.name.to_string());
            }
        }
        self.class_privs.push(privs);
        let r = self.class_def_inner(c, cname, &js_name);
        self.class_privs.pop();
        r
    }

    fn class_def_inner(
        &mut self,
        c: &Class,
        cname: &str,
        js_name: &str,
    ) -> R<(Vec<String>, String, Vec<String>)> {
        // Only the declaration itself, not classes inside it, is reachable from a module slot.
        let module_class = self.module_class.take();
        let mut lines = Vec::new();
        let derived = c.super_class.is_some();
        let par = match &c.super_class {
            Some(e) => {
                let t = self.fresh("par");
                lines.push(format!("let {t} ← {}", self.expr(e)?));
                t
            }
            None => "Val.undef".into(),
        };
        if !matches!(self.declare(HOME), Binding::Cell) {
            return refuse("class without a constructor scope");
        }
        let home = ident(HOME);
        lines.push(format!("let {home} ← cellNew Val.undef"));
        // Instance field initialiser (with the instance private methods).
        let fields = match self.fields_fn(c, cname, false)? {
            Some(fid) => {
                let t = self.fresh("fields");
                lines.push(format!(
                    "let {t} ← {}",
                    self.closure(fid, fields_key(c, false))?
                ));
                t
            }
            None => "Val.undef".into(),
        };
        // Constructor.
        let ctor = c.body.body.iter().find_map(|el| match el {
            ClassElement::MethodDefinition(m) if m.kind == MethodDefinitionKind::Constructor => {
                Some(m)
            }
            _ => None,
        });
        let (ctor_fid, ctor_key) = match ctor {
            Some(m) => {
                let f = &m.value;
                let body = f.body.as_ref().ok_or("constructor without a body")?;
                let opts = FnOpts {
                    ctor: Some(derived),
                    home: Some(false),
                    ..FnOpts::default()
                };
                let fid = self.emit_fn(
                    &format!("{cname}.constructor"),
                    f.span.start,
                    f.span.end,
                    opts,
                    |cx| cx.ctor_body(Some((&f.params, body)), derived),
                )?;
                if let Some((slot, n)) = &module_class {
                    let line = self.line_of(f.span.start);
                    self.callable.push((
                        format!("{n}#constructor"),
                        line,
                        fid,
                        format!("cellGet (mod[{slot}]!)"),
                    ));
                }
                (fid, f.span.start)
            }
            None => {
                let opts = FnOpts {
                    ctor: Some(derived),
                    home: Some(false),
                    unreported: true,
                    ..FnOpts::default()
                };
                let fid = self.emit_fn(
                    &format!("{cname}.constructor"),
                    c.span.start,
                    c.span.end,
                    opts,
                    |cx| cx.ctor_body(None, derived),
                )?;
                (fid, c.span.start)
            }
        };
        let caps = self.captures(ctor_key)?;
        let f = self.fresh("cls");
        lines.push(format!(
            "let {f} ← classDefine (lk.base + {ctor_fid}) {caps} {derived} {par} {fields}"
        ));
        // `name`, an own non-enumerable data property; a static `name` member replaces it.
        lines.push(format!(
            "defineMethod {f} {} {}",
            js_str("name"),
            js_str(js_name)
        ));
        lines.push(format!("cellSet {home} {f}"));
        let proto = self.fresh("proto");
        lines.push(format!("let {proto} ← classProto {f}"));
        // Methods and accessors, in order.
        for el in &c.body.body {
            match el {
                ClassElement::MethodDefinition(m) => {
                    if m.kind == MethodDefinitionKind::Constructor
                        || m.value.body.is_none()
                        || m.r#type == MethodDefinitionType::TSAbstractMethodDefinition
                        || is_instance_private_method(m)
                    {
                        continue;
                    }
                    if !m.decorators.is_empty() {
                        return refuse("decorator");
                    }
                    let target = if m.r#static { &f } else { &proto };
                    let (key, kname) = self.member_key(&m.key, m.computed)?;
                    let fid = self.method_fn(m, &format!("{cname}.{kname}"))?;
                    if !m.computed && !matches!(m.key, PropertyKey::NumericLiteral(_)) {
                        let n = match m.kind {
                            MethodDefinitionKind::Get => format!("get {kname}"),
                            MethodDefinitionKind::Set => format!("set {kname}"),
                            _ => kname.clone(),
                        };
                        self.js_names.insert(fid, n);
                    }
                    if let Some((slot, n)) = &module_class
                        && !m.computed
                        && !matches!(m.key, PropertyKey::PrivateIdentifier(_))
                    {
                        let sep = if m.r#static { "." } else { "#" };
                        let (label, part) = match m.kind {
                            MethodDefinitionKind::Get => (format!("get {kname}"), 1),
                            MethodDefinitionKind::Set => (format!("set {kname}"), 2),
                            _ => (kname.clone(), 0),
                        };
                        let line = self.line_of(m.value.span.start);
                        self.callable.push((
                            format!("{n}{sep}{label}"),
                            line,
                            fid,
                            format!(
                                "do classMember (← cellGet (mod[{slot}]!)) {} {} {part}",
                                m.r#static,
                                lean_str(&kname)
                            ),
                        ));
                    }
                    let clo = self.closure(fid, m.value.span.start)?;
                    let line = match (&m.key, m.kind) {
                        // A static private method: the class is both the object and the home.
                        (PropertyKey::PrivateIdentifier(id), MethodDefinitionKind::Method) => {
                            format!(
                                "privDefine {f} {f} {} (← {clo})",
                                lean_str(&format!("#{}", id.name))
                            )
                        }
                        (PropertyKey::PrivateIdentifier(_), _) => {
                            return refuse("private accessor");
                        }
                        (_, MethodDefinitionKind::Get) => {
                            format!("defineAccessor {target} {key} (← {clo}) Val.undef")
                        }
                        (_, MethodDefinitionKind::Set) => {
                            format!("defineAccessor {target} {key} Val.undef (← {clo})")
                        }
                        _ => format!("defineMethod {target} {key} (← {clo})"),
                    };
                    lines.push(line);
                }
                ClassElement::PropertyDefinition(p) => {
                    if !p.decorators.is_empty() {
                        return refuse("decorator");
                    }
                    if p.computed && !p.declare {
                        return refuse("computed field name");
                    }
                }
                // run, with the static fields, by the static initialiser (`fields_fn`)
                ClassElement::StaticBlock(_) => {}
                ClassElement::AccessorProperty(_) => return refuse("accessor field"),
                ClassElement::TSIndexSignature(_) => {}
            }
        }
        let mut statics = Vec::new();
        if let Some(fid) = self.fields_fn(c, cname, true)? {
            let clo = self.closure(fid, fields_key(c, true))?;
            statics.push(format!("discard (callValP d (← {clo}) {f} #[])"));
        }
        Ok((lines, f, statics))
    }

    /// A member name: the key as a `Val` term, and a readable name for reports.
    fn member_key(&mut self, key: &PropertyKey, computed: bool) -> R<(String, String)> {
        if computed {
            let e = key.as_expression().ok_or("computed key")?;
            return Ok((format!("(← {})", self.expr(e)?), "[computed]".into()));
        }
        Ok(match key {
            PropertyKey::StaticIdentifier(id) => (js_str(&id.name), id.name.to_string()),
            PropertyKey::StringLiteral(s) => (js_str(&s.value), s.value.to_string()),
            PropertyKey::NumericLiteral(n) => (js_num(n.value), n.value.to_string()),
            PropertyKey::PrivateIdentifier(id) => {
                (js_str(&format!("#{}", id.name)), format!("#{}", id.name))
            }
            _ => return refuse("member key"),
        })
    }

    fn method_fn(&mut self, m: &MethodDefinition, name: &str) -> R<usize> {
        let f = &m.value;
        let body = f.body.as_ref().ok_or("method without a body")?;
        let opts = FnOpts {
            is_async: f.r#async || f.generator,
            agen: f.generator && f.r#async,
            sgen: f.generator && !f.r#async,
            home: Some(m.r#static),
            ..FnOpts::default()
        };
        let fid = self.emit_fn(name, f.span.start, f.span.end, opts, |cx| {
            let mut out = cx.prologue()?;
            out.push_str(&cx.function_body(&f.params, body, false)?);
            Ok(out)
        })?;
        self.arities.insert(fid, arity(&f.params));
        Ok(fid)
    }

    /// The function that initialises a new instance's fields (`this` = the instance), or the
    /// class's static fields (`this` = the class). `None` when there are none.
    fn fields_fn(&mut self, c: &Class, cname: &str, is_static: bool) -> R<Option<usize>> {
        // TypeScript parameter properties are fields declared before the others (useDefine).
        let mut param_props = Vec::new();
        if !is_static {
            for el in &c.body.body {
                if let ClassElement::MethodDefinition(m) = el
                    && m.kind == MethodDefinitionKind::Constructor
                {
                    for p in &m.value.params.items {
                        if p.accessibility.is_some() || p.readonly || p.r#override {
                            match &p.pattern {
                                BindingPattern::BindingIdentifier(id) => {
                                    param_props.push(id.name.to_string())
                                }
                                _ => return refuse("destructured parameter property"),
                            }
                        }
                    }
                }
            }
        }
        // Fields and (static) `static { … }` blocks, in source order.
        let fields: Vec<StaticItem> = c
            .body
            .body
            .iter()
            .filter_map(|el| match el {
                ClassElement::PropertyDefinition(p)
                    if p.r#static == is_static
                        && !p.declare
                        && p.r#type == PropertyDefinitionType::PropertyDefinition =>
                {
                    Some(StaticItem::Field(p))
                }
                ClassElement::StaticBlock(b) if is_static => Some(StaticItem::Block(b)),
                _ => None,
            })
            .collect();
        let private_methods: Vec<&MethodDefinition> = if is_static {
            vec![]
        } else {
            c.body
                .body
                .iter()
                .filter_map(|el| match el {
                    ClassElement::MethodDefinition(m) if is_instance_private_method(m) => {
                        Some(&**m)
                    }
                    _ => None,
                })
                .collect()
        };
        if fields.is_empty() && param_props.is_empty() && private_methods.is_empty() {
            return Ok(None);
        }
        let key = fields_key(c, is_static);
        let label = if is_static { "<static>" } else { "<fields>" };
        let (start, end) = match (fields.first(), fields.last()) {
            (Some(a), Some(b)) => (a.span().start, b.span().end),
            _ => (c.span.start, c.span.start),
        };
        let opts = FnOpts {
            home: Some(is_static),
            ..FnOpts::default()
        };
        let line_start = self.line_of(start);
        let fid = self.emit_fn(&format!("{cname}.{label}"), key, end, opts, |cx| {
            let mut out = cx.prologue()?;
            let ind = "    ";
            let home = cx.read_home()?;
            for m in &private_methods {
                let PropertyKey::PrivateIdentifier(id) = &m.key else {
                    continue;
                };
                let fid = cx.method_fn(m, &format!("{cname}.#{}", id.name))?;
                cx.js_names.insert(fid, format!("#{}", id.name));
                let clo = cx.closure(fid, m.value.span.start)?;
                let _ = writeln!(
                    out,
                    "{ind}privDefine this (← {home}) {} (← {clo})",
                    lean_str(&format!("#{}", id.name))
                );
            }
            for n in &param_props {
                let _ = writeln!(out, "{ind}defineField this {} Val.undef", js_str(n));
            }
            for item in &fields {
                let p = match item {
                    StaticItem::Field(p) => p,
                    StaticItem::Block(b) => {
                        let _ = writeln!(out, "{ind}do");
                        let mut inner = String::new();
                        cx.block(&b.body, &mut inner, &format!("{ind}  "))?;
                        if inner.is_empty() {
                            let _ = writeln!(inner, "{ind}  pure ()");
                        }
                        out.push_str(&inner);
                        continue;
                    }
                };
                // A field's key names an anonymous function defined as its value.
                let field_name = match (&p.key, p.computed) {
                    (PropertyKey::StaticIdentifier(id), false) => Some(id.name.to_string()),
                    (PropertyKey::StringLiteral(s), false) => Some(s.value.to_string()),
                    (PropertyKey::PrivateIdentifier(id), _) => Some(format!("#{}", id.name)),
                    _ => None,
                };
                let v = match (&p.value, field_name) {
                    (Some(e), Some(n)) => format!("(← {})", cx.named_expr(e, &n)?),
                    (Some(e), None) => format!("(← {})", cx.expr(e)?),
                    (None, _) => "Val.undef".into(),
                };
                match &p.key {
                    PropertyKey::PrivateIdentifier(id) => {
                        let _ = writeln!(
                            out,
                            "{ind}privDefine this (← {home}) {} {v}",
                            lean_str(&format!("#{}", id.name))
                        );
                    }
                    k => {
                        let (key, _) = cx.member_key(k, false)?;
                        let _ = writeln!(out, "{ind}defineField this {key} {v}");
                    }
                }
            }
            Ok(out)
        })?;
        // Report the initialiser at its first field's line.
        let line_end = self.line_of(end);
        if let Some(r) = self.reports.last_mut()
            && r.name.ends_with(label)
        {
            r.line = line_start;
            r.lines = (line_end + 1).saturating_sub(line_start).max(1);
        }
        Ok(Some(fid))
    }

    /// A constructor: new.target is the incoming `this`; a base class allocates the instance and
    /// runs the field initialiser before the parameters (§10.2.2 [[Construct]]), a derived class
    /// gets the instance from `super(...)`.
    fn ctor_body(
        &mut self,
        f: Option<(&FormalParameters, &FunctionBody)>,
        derived: bool,
    ) -> R<String> {
        let mut out = String::new();
        let ind = "    ";
        let nt = self.fresh("nt");
        let _ = writeln!(out, "{ind}let {nt} := this");
        let param_props: Vec<String> = f
            .map(|(params, _)| {
                params
                    .items
                    .iter()
                    .filter(|p| p.accessibility.is_some() || p.readonly || p.r#override)
                    .filter_map(|p| match &p.pattern {
                        BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(c) = self.frame().ctor.as_mut() {
            c.new_target = nt.clone();
            c.param_props = param_props.clone();
        }
        if derived {
            let _ = writeln!(out, "{ind}let mut this := Val.undef");
        } else {
            let _ = writeln!(out, "{ind}let this ← allocThis {nt}");
        }
        out.push_str(&self.prologue()?);
        let home = self.read_home()?;
        if !derived {
            let _ = writeln!(out, "{ind}runFields d (← {home}) this");
        }
        match f {
            Some((params, body)) => {
                out.push_str(&self.params(params)?);
                if !derived {
                    for n in &param_props {
                        let v = self.read_name(n)?;
                        let _ = writeln!(out, "{ind}putVD d this {} (← {v})", js_str(n));
                    }
                }
                self.hoist_functions(&body.statements, &mut out, ind)?;
                for s in &body.statements {
                    self.stmt(s, &mut out, ind)?;
                }
            }
            None => {
                if derived {
                    self.super_call("args", &mut out, ind)?;
                }
            }
        }
        Ok(out)
    }

    /// `super(...args)` as a statement of a derived constructor; `args` is a Lean array term.
    fn super_call(&mut self, args: &str, out: &mut String, ind: &str) -> R<()> {
        let f = self.frames.last().ok_or("frame")?;
        let Some(c) = f.ctor.clone().filter(|c| c.derived) else {
            return refuse("super(...) outside a derived constructor's own body");
        };
        if f.is_arrow {
            return refuse("super(...) in an arrow function");
        }
        let home = self.read_home()?;
        let _ = writeln!(
            out,
            "{ind}this ← superCall d (← {home}) {} this {args}",
            c.new_target
        );
        if matches!(self.lookup(THIS), Some(Binding::Cell)) {
            let _ = writeln!(out, "{ind}cellSet {} this", ident(THIS));
        }
        for n in &c.param_props {
            let v = self.read_name(n)?;
            let _ = writeln!(out, "{ind}putVD d this {} (← {v})", js_str(n));
        }
        Ok(())
    }

    // -- functions ------------------------------------------------------------------------------

    /// `this`: the function's own, an arrow's captured one, or (in a derived constructor) the one
    /// `super(...)` set.
    fn read_this(&mut self) -> R<String> {
        let f = self.frames.last().ok_or("this outside a function")?;
        if f.is_arrow {
            return self.read_name(THIS);
        }
        if f.ctor.as_ref().is_some_and(|c| c.derived) {
            return Ok("(checkThis this)".into());
        }
        Ok("(pure this)".into())
    }

    /// The class whose member is being emitted (`%home`), for `super` and private names.
    fn read_home(&mut self) -> R<String> {
        match self.lookup(HOME) {
            Some(Binding::Captured(_)) | Some(Binding::Cell) => self.read_name(HOME),
            _ => refuse("super or a private name outside a class"),
        }
    }

    /// Whether `super.x` in the current function looks at static members.
    fn super_is_static(&self) -> R<bool> {
        for f in self.frames.iter().rev() {
            if !f.is_arrow {
                return f
                    .home
                    .ok_or_else(|| "super outside a class member".to_string());
            }
        }
        refuse("super outside a class member")
    }

    /// A function expression, declaration, arrow or method.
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
        is_async: bool,
    ) -> R<usize> {
        let opts = FnOpts {
            arrow,
            is_async,
            ..FnOpts::default()
        };
        let fid = self.emit_fn(name, start, end, opts, |cx| {
            let mut out = cx.prologue()?;
            out.push_str(&cx.function_body(params, body, arrow == 2)?);
            Ok(out)
        })?;
        self.arities.insert(fid, arity(params));
        Ok(fid)
    }

    /// A function declaration or expression: a sync generator is refused.
    fn function_of(&mut self, name: &str, f: &Function) -> R<usize> {
        let body = f.body.as_ref().ok_or("function without a body")?;
        if !f.generator {
            return self.function(
                name,
                f.span.start,
                &f.params,
                body,
                0,
                f.span.end,
                f.r#async,
            );
        }
        let opts = FnOpts {
            is_async: true,
            agen: f.r#async,
            sgen: !f.r#async,
            ..FnOpts::default()
        };
        let fid = self.emit_fn(name, f.span.start, f.span.end, opts, |cx| {
            let mut out = cx.prologue()?;
            out.push_str(&cx.function_body(&f.params, body, false)?);
            Ok(out)
        })?;
        self.arities.insert(fid, arity(&f.params));
        Ok(fid)
    }

    /// Emit a function definition whose body `body` produces, in a new frame keyed by `start`
    /// (the scope-analysis key). Refusals are recorded, not returned.
    fn record(&mut self, c: (String, String)) {
        if let Some(set) = self.calls.last_mut() {
            set.insert(c);
        }
    }

    fn record_slot(&mut self, i: usize) {
        let c = match self.slot_imports.get(i).cloned().flatten() {
            Some(imp) => imp,
            None => (
                String::new(),
                self.slot_names.get(i).cloned().unwrap_or_default(),
            ),
        };
        self.record(c);
    }

    fn emit_fn(
        &mut self,
        name: &str,
        start: u32,
        end: u32,
        opts: FnOpts,
        body: impl FnOnce(&mut Self) -> R<String>,
    ) -> R<usize> {
        let fid = self.defs.len();
        self.defs.push(None);
        self.calls.push(BTreeSet::new());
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
        let derived = opts.ctor.unwrap_or(false);
        self.frames.push(Frame {
            info,
            cap,
            scope: vec![BTreeMap::new()],
            is_arrow: opts.arrow > 0,
            is_async: opts.is_async,
            agen: opts.agen,
            sgen: opts.sgen,
            ctor: opts.ctor.map(|derived| CtorFrame {
                derived,
                new_target: String::new(),
                param_props: vec![],
            }),
            home: opts.home,
        });
        let saved_flags = std::mem::take(&mut self.loop_flags);
        let saved_switch = std::mem::take(&mut self.switch_conts);
        let saved_js = std::mem::replace(&mut self.in_js, false);
        let result = body(self);
        self.loop_flags = saved_flags;
        self.switch_conts = saved_switch;
        self.in_js = saved_js;
        let frame = self.frames.pop().expect("frame");
        let calls = self.calls.pop().unwrap_or_default();
        // A nested function's calls are its enclosing function's too.
        if let Some(parent) = self.calls.last_mut() {
            parent.extend(calls.iter().cloned());
        }
        let calls: Vec<(String, String)> = calls.into_iter().collect();
        let line = self.line_of(start);
        let lines = (self.line_of(end) + 1).saturating_sub(line).max(1);
        let tail = match opts.ctor {
            Some(false) => "this",
            Some(true) => "(← checkThis this)",
            None => "Val.undef",
        };
        let _ = derived;
        let run = if opts.is_async && !opts.agen && !opts.sgen {
            "asyncRun do"
        } else {
            "do"
        };
        let tail = if opts.agen {
            "(← agenObject agS)"
        } else {
            tail
        };
        // An async generator: its state, then its body run to its start (the first request).
        // A sync generator: called by the program, its generator object (the body not started);
        // called with its state as one more argument (by the `for … of` running it), its body.
        let result = result.map(|text| {
            if opts.sgen {
                let mut out = format!(
                    "    let sgS ← sgenBodyState args\n    if isNullish sgS then return (← sgenNew (lk.base + {fid}) cap this args)\n    let args := sgenArgs args\n    let _ := args\n    sgenRun sgS do\n"
                );
                for line in text.lines() {
                    if !line.is_empty() {
                        out.push_str("  ");
                    }
                    out.push_str(line);
                    out.push('\n');
                }
                out.push_str("      return Val.undef\n");
                return out;
            }
            if !opts.agen {
                return text;
            }
            let mut out = String::from(
                "    let agS ← agenNew\n    agenRun agS do\n      discard (← agenStart agS)\n",
            );
            for line in text.lines() {
                if !line.is_empty() {
                    out.push_str("  ");
                }
                out.push_str(line);
                out.push('\n');
            }
            out.push_str("      return Val.undef\n");
            out
        });
        if self.fid_hash.len() <= fid {
            self.fid_hash.resize(fid + 1, String::new());
        }
        match result {
            Ok(text) => {
                let def = format!(
                    "def f{fid} (lk : Link) (this : Val) (cap : Array Val) (args : Array Val) : JS Val :=\n  let _ := this; let _ := cap\n  {run}\n    let d : Dispatch := lk.d\n    let mod := lk.mod\n    let _ := d; let _ := mod\n{text}    return {tail}\n"
                );
                let hash = fingerprint(&normalize_lean(
                    &def,
                    &self.slot_names,
                    &frame.cap,
                    &self.fid_hash,
                ));
                self.fid_hash[fid] = hash.clone();
                // Named for diagnostics (`functionAt`); not part of the fingerprint.
                let label = name.replace("-/", "- /");
                self.defs[fid] = Some(format!("/-- fn `{label}` line {line} -/\n{def}"));
                if !opts.unreported {
                    self.reports.push(FunctionReport {
                        name: name.into(),
                        line,
                        lines,
                        translated: true,
                        reason: None,
                        hash,
                        calls,
                    });
                }
            }
            Err(why) => {
                let hash = fingerprint(&format!("refused: {why}"));
                self.fid_hash[fid] = hash.clone();
                self.reports.push(FunctionReport {
                    name: name.into(),
                    line,
                    lines,
                    translated: false,
                    reason: Some(why),
                    hash,
                    calls,
                });
            }
        }
        Ok(fid)
    }

    /// The start of every non-arrow function: its `this` as a cell when inner arrows capture it.
    fn prologue(&mut self) -> R<String> {
        let mut out = String::new();
        let f = self.frames.last().ok_or("frame")?;
        if !f.is_arrow && f.info.cells.contains(THIS) {
            self.declare(THIS);
            let _ = writeln!(out, "    let {} ← cellNew this", ident(THIS));
        }
        Ok(out)
    }

    /// Parameters, then the body.
    fn function_body(
        &mut self,
        params: &FormalParameters,
        body: &FunctionBody,
        expr_body: bool,
    ) -> R<String> {
        let mut out = self.params(params)?;
        let ind = "    ";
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

    fn params(&mut self, params: &FormalParameters) -> R<String> {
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
        Ok(out)
    }

    /// Function declarations are visible before their statement: bind them first. The block's
    /// variables they capture get their cells first too, so the closures share them.
    fn hoist_functions(&mut self, stmts: &[Statement], out: &mut String, ind: &str) -> R<()> {
        // A captured `let`, `const` or class is in scope (in its dead zone) from the start of its
        // block, so a closure made earlier in the block reaches it; with function declarations,
        // a captured `var` of the block gets its cell first too.
        let has_fns = stmts
            .iter()
            .any(|s| matches!(s, Statement::FunctionDeclaration(_)));
        let mut names = Vec::new();
        for s in stmts {
            match s {
                Statement::VariableDeclaration(v) => {
                    let lexical = v.kind != VariableDeclarationKind::Var;
                    if lexical || has_fns {
                        let mut ns = Vec::new();
                        for d in &v.declarations {
                            collect_binding_names(&d.id, &mut ns);
                        }
                        names.extend(ns.into_iter().map(|n| (n, lexical)));
                    }
                }
                Statement::ClassDeclaration(c) => names.push((class_binding_name(c), true)),
                _ => {}
            }
        }
        let depth = self.frames.len();
        for (n, lexical) in names {
            let f = self.frames.last().ok_or("frame")?;
            let scope_depth = f.scope.len();
            if !f.info.cells.contains(&n) || f.scope.last().is_some_and(|m| m.contains_key(&n)) {
                continue;
            }
            self.declare(&n);
            let make = if lexical {
                "cellNewTDZ"
            } else {
                "cellNew Val.undef"
            };
            let _ = writeln!(out, "{ind}let {} ← {make}", self.lname(&n));
            self.precreated.insert((depth, scope_depth, n));
        }
        // Every declaration's cell exists before any closure is made, so declarations can
        // capture each other.
        let mut fns = Vec::new();
        for s in stmts {
            if let Statement::FunctionDeclaration(f) = s {
                let name = f.id.as_ref().ok_or("function name")?.name.to_string();
                let b = self.declare(&name);
                if matches!(b, Binding::Cell) {
                    let _ = writeln!(out, "{ind}let {} ← cellNew Val.undef", self.lname(&name));
                }
                fns.push((f, name, b));
            }
        }
        for (f, name, b) in fns {
            let fid = self.function_of(&name, f)?;
            self.js_names.insert(fid, name.clone());
            let clo = self.function_closure(fid, f)?;
            match b {
                Binding::Cell => {
                    let _ = writeln!(out, "{ind}cellSet {} (← {clo})", self.lname(&name));
                }
                _ => {
                    let _ = writeln!(out, "{ind}let {} ← {clo}", self.lname(&name));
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
                if self.take_precreated(&name) {
                    let _ = writeln!(out, "{ind}cellSet {} {v}", self.lname(&name));
                    return Ok(());
                }
                match self.declare(&name) {
                    Binding::Cell => {
                        let _ = writeln!(out, "{ind}let {} ← cellNew {v}", self.lname(&name));
                    }
                    _ => {
                        let m = if mutable { "let mut" } else { "let" };
                        let _ = writeln!(out, "{ind}{m} {} := {v}", self.lname(&name));
                    }
                }
            }
            BindingPattern::ObjectPattern(o) => {
                let t = self.fresh("d");
                let _ = writeln!(out, "{ind}let {t} := {v}");
                let mut keys = Vec::new();
                for prop in &o.properties {
                    if prop.computed {
                        // The key is evaluated once, in order, and excluded from a rest.
                        let ke = prop.key.as_expression().ok_or("computed key")?;
                        let k = self.fresh("dk");
                        let _ = writeln!(out, "{ind}let {k} ← toKey (← {})", self.expr(ke)?);
                        let get = format!("(← getPropP d {t} {k})");
                        keys.push(k);
                        self.bind_pattern(&prop.value, &get, out, ind, mutable)?;
                        continue;
                    }
                    let key = prop.key.static_name().ok_or("pattern key")?.to_string();
                    let get = format!("(← builtinGetP d {t} {})", lean_str(&key));
                    keys.push(format!("(Str.ofString {})", lean_str(&key)));
                    self.bind_pattern(&prop.value, &get, out, ind, mutable)?;
                }
                if let Some(rest) = &o.rest {
                    let r = format!("(← objectRestP d {t} #[{}])", keys.join(", "));
                    self.bind_pattern(&rest.argument, &r, out, ind, mutable)?;
                }
            }
            BindingPattern::ArrayPattern(a) => {
                let t = self.fresh("d");
                let _ = writeln!(out, "{ind}let {t} ← iterate (← iterableOf d {v})");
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
                let d = match &ap.left {
                    BindingPattern::BindingIdentifier(id) => {
                        self.named_expr(&ap.right, &id.name)?
                    }
                    _ => self.expr(&ap.right)?,
                };
                let t = self.fresh("dv");
                let _ = writeln!(out, "{ind}let {t} := {v}");
                let w = format!("(← if {t} matches .undef then {d} else pure {t})");
                self.bind_pattern(&ap.left, &w, out, ind, mutable)?;
            }
        }
        Ok(())
    }

    /// Whether `name` was pre-created in the current scope (and is now declared there).
    fn take_precreated(&mut self, name: &str) -> bool {
        let key = (
            self.frames.len(),
            self.frames.last().map_or(0, |f| f.scope.len()),
            name.to_string(),
        );
        self.precreated.remove(&key)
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
                    // A captured `let`/`const` is in scope (in its dead zone) while its own
                    // initialiser runs: `const t = setInterval(() => clearInterval(t), 10)`.
                    if let (BindingPattern::BindingIdentifier(id), Some(_)) = (&d.id, &d.init) {
                        let n = id.name.to_string();
                        let depth = self.frames.len();
                        let f = self.frames.last().ok_or("frame")?;
                        let scope_depth = f.scope.len();
                        if f.info.cells.contains(&n)
                            && !f.scope.last().is_some_and(|m| m.contains_key(&n))
                        {
                            self.declare(&n);
                            let _ = writeln!(out, "{ind}let {} ← cellNewTDZ", self.lname(&n));
                            self.precreated.insert((depth, scope_depth, n));
                        }
                    }
                    let val = match (&d.init, &d.id) {
                        (Some(e), BindingPattern::BindingIdentifier(id)) => {
                            format!("(← {})", self.named_expr(e, &id.name)?)
                        }
                        (Some(e), _) => format!("(← {})", self.expr(e)?),
                        (None, _) => "Val.undef".into(),
                    };
                    self.bind_pattern(&d.id, &val, out, ind, mutable)?;
                }
            }
            Statement::ExpressionStatement(es) => self.expr_stmt(&es.expression, out, ind)?,
            Statement::ReturnStatement(r) => {
                let ctor = self
                    .frames
                    .last()
                    .and_then(|f| f.ctor.as_ref().map(|c| c.derived));
                let agen = self.frames.last().is_some_and(|f| f.agen);
                match (&r.argument, ctor) {
                    // An async generator's `return x` awaits `x`.
                    (Some(e), None) if agen => {
                        let _ = writeln!(out, "{ind}return (← awaitV (← {}))", self.expr(e)?);
                    }
                    (Some(e), None) => {
                        let _ = writeln!(out, "{ind}return (← {})", self.expr(e)?);
                    }
                    (None, None) => {
                        let _ = writeln!(out, "{ind}return Val.undef");
                    }
                    (Some(e), Some(derived)) => {
                        let v = self.expr(e)?;
                        let _ = writeln!(out, "{ind}return (← ctorResult {derived} (← {v}) this)");
                    }
                    (None, Some(derived)) => {
                        let this = if derived {
                            "(← checkThis this)"
                        } else {
                            "this"
                        };
                        let _ = writeln!(out, "{ind}return {this}");
                    }
                }
            }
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
                self.looped(&[], Some(&w.test), None, &w.body, out, ind, false)?
            }
            Statement::DoWhileStatement(w) => {
                self.looped(&[], Some(&w.test), None, &w.body, out, ind, true)?
            }
            Statement::ForStatement(f) => {
                self.frame().scope.push(BTreeMap::new());
                // `let` variables a closure captures: one cell per iteration, copied forward
                // before the update (CreatePerIterationEnvironment).
                let mut per_iter: Vec<String> = Vec::new();
                let r: R<()> = (|| {
                    if let Some(init) = &f.init {
                        match init {
                            ForStatementInit::VariableDeclaration(v) => {
                                // A `const` is a `let` the loop never assigns.
                                let lexical = v.kind != VariableDeclarationKind::Var;
                                if lexical
                                    && v.kind != VariableDeclarationKind::Let
                                    && v.kind != VariableDeclarationKind::Const
                                {
                                    return refuse("using declaration in a for loop head");
                                }
                                for d in &v.declarations {
                                    let captured = match &d.id {
                                        BindingPattern::BindingIdentifier(id) => self
                                            .frames
                                            .last()
                                            .unwrap()
                                            .info
                                            .captured
                                            .iter()
                                            .any(|c| id.name == c.as_str())
                                            .then(|| id.name.to_string()),
                                        _ => None,
                                    };
                                    let val = match (&d.init, &d.id) {
                                        (Some(e), BindingPattern::BindingIdentifier(id)) => {
                                            format!("(← {})", self.named_expr(e, &id.name)?)
                                        }
                                        (Some(e), _) => format!("(← {})", self.expr(e)?),
                                        (None, _) => "Val.undef".into(),
                                    };
                                    match captured {
                                        Some(name) if lexical => {
                                            if !matches!(self.declare(&name), Binding::Cell) {
                                                return refuse(
                                                    "for-loop variable captured by a closure (per-iteration binding)",
                                                );
                                            }
                                            // Its own Lean name: the loop rebinds it, and a
                                            // sibling loop's variable of the same name is another.
                                            self.tmp += 1;
                                            let l = format!("{}_s{}", ident(&name), self.tmp);
                                            let depth = self.frames.len();
                                            let at = self.frame().scope.len() - 1;
                                            self.shadow_names
                                                .insert((depth, at, name.clone()), l.clone());
                                            let _ =
                                                writeln!(out, "{ind}let mut {l} ← cellNew {val}");
                                            per_iter.push(l);
                                        }
                                        Some(_) => {
                                            return refuse("for-loop var captured by a closure");
                                        }
                                        None => match &d.id {
                                            // Its own Lean name: a sibling loop's variable of the
                                            // same name is another `let mut`.
                                            BindingPattern::BindingIdentifier(id) if lexical => {
                                                let name = id.name.to_string();
                                                let b = self.declare(&name);
                                                self.tmp += 1;
                                                let l = format!("{}_s{}", ident(&name), self.tmp);
                                                let depth = self.frames.len();
                                                let at = self.frame().scope.len() - 1;
                                                self.shadow_names
                                                    .insert((depth, at, name.clone()), l.clone());
                                                if matches!(b, Binding::Cell) {
                                                    let _ = writeln!(
                                                        out,
                                                        "{ind}let {l} ← cellNew {val}"
                                                    );
                                                } else {
                                                    let _ =
                                                        writeln!(out, "{ind}let mut {l} := {val}");
                                                }
                                            }
                                            _ => self.bind_pattern(&d.id, &val, out, ind, true)?,
                                        },
                                    }
                                }
                            }
                            other => {
                                let e = other.as_expression().ok_or("for init")?;
                                self.expr_stmt(e, out, ind)?;
                            }
                        }
                    }
                    self.looped(
                        &per_iter,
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
            Statement::ForOfStatement(f) if f.r#await => self.for_await(f, out, ind)?,
            Statement::ForOfStatement(f) => {
                let it = self.expr(&f.right)?;
                let x = self.fresh("it");
                let _ = writeln!(out, "{ind}for {x} in (← forOfIter d (← {it})) do");
                let _ = writeln!(out, "{ind}  tick");
                self.frame().scope.push(BTreeMap::new());
                self.loop_flags.push(String::new());
                let saved_switch = std::mem::take(&mut self.switch_conts);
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
                self.switch_conts = saved_switch;
                self.loop_flags.pop();
                self.frame().scope.pop();
                r?
            }
            Statement::ForInStatement(f) => {
                let obj = self.expr(&f.right)?;
                let x = self.fresh("k");
                let _ = writeln!(out, "{ind}for {x} in (← forInKeys (← {obj})) do");
                let _ = writeln!(out, "{ind}  tick");
                self.frame().scope.push(BTreeMap::new());
                self.loop_flags.push(String::new());
                let saved_switch = std::mem::take(&mut self.switch_conts);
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
                self.switch_conts = saved_switch;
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
                match self.switch_conts.last() {
                    // out of the switch's one-pass loop, then on with the enclosing loop
                    Some(cont) => {
                        let _ = writeln!(out, "{ind}{cont} := true");
                        let _ = writeln!(out, "{ind}break");
                    }
                    None => {
                        let _ = writeln!(out, "{ind}continue");
                    }
                }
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
                    // A generator's `return()` passes its `catch` clauses (to its `finally`s).
                    if self.frames.last().is_some_and(|f| f.agen || f.sgen) {
                        let _ = writeln!(
                            out,
                            "{inner}if (← agenIsReturn {e}v) then throw (.throw {e}v)"
                        );
                    }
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
                let cont = self.fresh("cont");
                let cont_decl = format!("{ind}let mut {cont} := false\n");
                let cont_at = out.len();
                out.push_str(&cont_decl);
                let _ = writeln!(out, "{ind}for _ in [0:1] do");
                self.switch_conts.push(cont.clone());
                self.loop_flags.push(String::new());
                let r: R<()> = (|| {
                    let inner = format!("{ind}  ");
                    for case in &sw.cases {
                        match &case.test {
                            Some(t) => {
                                let tv = self.expr(t)?;
                                let _ = writeln!(
                                    out,
                                    "{inner}if !{m} then {m} ← strictEqP {dv} (← {tv})"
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
                self.switch_conts.pop();
                r?;
                if !out[cont_at + cont_decl.len()..].contains(&format!("{cont} := true")) {
                    out.replace_range(cont_at..cont_at + cont_decl.len(), "");
                    return Ok(());
                }
                // a `continue` inside it: of the enclosing loop (through an enclosing switch)
                let _ = writeln!(out, "{ind}if {cont} then");
                match self.switch_conts.last() {
                    Some(outer) => {
                        let _ = writeln!(out, "{ind}  {outer} := true");
                        let _ = writeln!(out, "{ind}  break");
                    }
                    None => {
                        let _ = writeln!(out, "{ind}  continue");
                    }
                }
            }
            Statement::LabeledStatement(_) => return refuse("label"),
            Statement::ClassDeclaration(c) => self.class_decl(c, out, ind)?,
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

    /// `for await (x of xs)`: `xs[Symbol.asyncIterator]()` stepped lazily, each `next()` result
    /// awaited, or a sync iterable's values (CreateAsyncFromSyncIterator: each step settles after
    /// the value's own promise). A throw from the body or a `break` closes the iterator (its
    /// `return()` awaited). Leaving the loop with `return` (another close) is not modelled.
    fn for_await(&mut self, f: &ForOfStatement, out: &mut String, ind: &str) -> R<()> {
        if !self.frames.last().is_some_and(|f| f.is_async) {
            return refuse("for await outside an async function");
        }
        if leaves(&f.body, false) {
            return refuse("return or a labelled break inside for await");
        }
        let it = self.expr(&f.right)?;
        let iter = self.fresh("iter");
        let flag = self.fresh("done");
        let brk = self.fresh("broke");
        let r = self.fresh("ir");
        let _ = writeln!(out, "{ind}let {iter} ← forAwaitOpen d (← {it})");
        let _ = writeln!(out, "{ind}let mut {flag} := false");
        let _ = writeln!(out, "{ind}let mut {brk} := false");
        let _ = writeln!(out, "{ind}for _ in [0:loopBound] do");
        let inner = format!("{ind}  ");
        let _ = writeln!(out, "{inner}tick");
        let _ = writeln!(out, "{inner}let {r} ← awaitV (← forAwaitStep d {iter})");
        let _ = writeln!(out, "{inner}if truthy (← builtinGetP d {r} \"done\") then");
        let _ = writeln!(out, "{inner}  {flag} := true");
        let _ = writeln!(out, "{inner}  break");
        let xv = format!("(← builtinGetP d {r} \"value\")");
        self.frame().scope.push(BTreeMap::new());
        // a `break` in the body leaves through `brk`: the iterator is closed after the loop
        self.loop_flags.push(brk.clone());
        let res: R<()> = (|| {
            match &f.left {
                ForStatementLeft::VariableDeclaration(v) => {
                    let decl = v.declarations.first().ok_or("for-await binding")?;
                    self.bind_pattern(
                        &decl.id,
                        &xv,
                        out,
                        &inner,
                        v.kind != VariableDeclarationKind::Const,
                    )?;
                }
                _ => return refuse("for-await target"),
            }
            let e = self.fresh("fe");
            let _ = writeln!(out, "{inner}try");
            let saved = std::mem::take(&mut self.switch_conts);
            let body = self.sub(&f.body, &inner);
            self.switch_conts = saved;
            out.push_str(&body?);
            let _ = writeln!(out, "{inner}catch {e} =>");
            let _ = writeln!(out, "{inner}  match {e} with");
            let _ = writeln!(
                out,
                "{inner}  | .throw {e}v => do discard (awaitV (← forAwaitClose d {iter})); throw (.throw {e}v)"
            );
            let _ = writeln!(out, "{inner}  | other => throw other");
            Ok(())
        })();
        self.loop_flags.pop();
        self.frame().scope.pop();
        res?;
        let _ = writeln!(out, "{ind}if !{flag} && !{brk} then throw .fuel");
        let _ = writeln!(out, "{ind}if {brk} then");
        let _ = writeln!(out, "{ind}  discard (awaitV (← forAwaitClose d {iter}))");
        Ok(())
    }

    fn expr_stmt(&mut self, e: &Expression, out: &mut String, ind: &str) -> R<()> {
        match e.without_parentheses() {
            Expression::CallExpression(c) if matches!(c.callee, Expression::Super(_)) => {
                let args = self.args(&c.arguments)?;
                self.super_call(&args, out, ind)?;
            }
            Expression::AssignmentExpression(a) => {
                let (lines, _) = self.assignment(a, false)?;
                for l in lines {
                    for part in l.split('\n') {
                        let _ = writeln!(out, "{ind}{part}");
                    }
                }
            }
            Expression::SequenceExpression(seq) => {
                for x in &seq.expressions {
                    self.expr_stmt(x, out, ind)?;
                }
            }
            Expression::UpdateExpression(u) => {
                let (lines, _) = self.update(u, false)?;
                for l in lines {
                    let _ = writeln!(out, "{ind}{l}");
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
        per_iter: &[String],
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
        let _ = writeln!(out, "{inner}tick");
        if update.is_some() || !per_iter.is_empty() {
            let mut us = String::new();
            for l in per_iter {
                let _ = writeln!(out, "{inner}if !{first} then");
                let _ = writeln!(out, "{inner}  {l} ← cellNew (← cellGet {l})");
            }
            if let Some(u) = update {
                self.expr_stmt(u, &mut us, &format!("{inner}  "))?;
                let _ = writeln!(out, "{inner}if !{first} then");
                out.push_str(&us);
            }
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
        let saved = std::mem::take(&mut self.switch_conts);
        let b = self.sub(body, ind);
        self.switch_conts = saved;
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
            link: ModuleLink::default(),
            init_hash: String::new(),
            init_shape_hash: String::new(),
            fid_hashes: vec![],
            init_calls: vec![],
        };
    }
    let program = parsed.program;

    // Scope analysis of the whole module (the module acts as the outermost function).
    let mut top = Collector::default();
    top.visit_program(&program);
    // Names the module reads anywhere (as values; type positions are not visited).
    let referenced: BTreeSet<String> = top.used.union(&top.child_free).cloned().collect();
    let (top_info, infos) = top.finish();

    let mut cx = Ctx {
        src: source,
        path: path.to_string(),
        infos,
        module_vars: BTreeMap::new(),
        defs: vec![],
        arities: BTreeMap::new(),
        js_names: BTreeMap::new(),
        name_hint: None,
        class_name: None,
        method_value: None,
        reports: vec![],
        pending: vec![],
        frames: vec![],
        tmp: 0,
        loop_flags: vec![],
        switch_conts: vec![],
        class_privs: vec![],
        in_js: false,
        shadow_names: BTreeMap::new(),
        precreated: BTreeSet::new(),
        chain: None,
        own_slots: 0,
        slot_names: vec![],
        slot_imports: vec![],
        fid_hash: vec![],
        calls: vec![BTreeSet::new()],
        callable: vec![],
        module_class: None,
    };
    let _ = &cx.pending;

    // Module bindings (ECMA-262 §16.2.1.6.4 InitializeEnvironment): own slots for variables,
    // classes, function declarations and the default export, then one slot per import.
    // Function declarations get their ids first so forward references work.
    let mut own: Vec<(String, bool)> = vec![];
    let add_own = |own: &mut Vec<(String, bool)>, name: String, tdz: bool| {
        if !own.iter().any(|(n, _)| *n == name) {
            own.push((name, tdz));
        }
    };
    let mut link = ModuleLink::default();
    let request = |link: &mut ModuleLink, spec: &str| {
        if !link.requests.iter().any(|r| r == spec) {
            link.requests.push(spec.to_string());
        }
    };
    // (exported name, local binding name)
    let mut exports: Vec<(String, String)> = vec![];
    let mut top_fns: Vec<(String, &Function)> = vec![];
    let mut top_stmts: Vec<&Statement> = vec![];
    for s in &program.body {
        match s {
            Statement::ImportDeclaration(i) => {
                if i.import_kind.is_type() {
                    continue;
                }
                let spec = i.source.value.to_string();
                let mut entries = vec![];
                for sp in i.specifiers.iter().flatten() {
                    let (local, imported) = match sp {
                        ImportDeclarationSpecifier::ImportSpecifier(x) => {
                            if x.import_kind.is_type() {
                                continue;
                            }
                            (x.local.name.to_string(), x.imported.name().to_string())
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(x) => {
                            (x.local.name.to_string(), "default".into())
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(x) => {
                            (x.local.name.to_string(), "*".into())
                        }
                    };
                    let used = referenced.contains(&local);
                    entries.push(ImportEntry {
                        specifier: spec.clone(),
                        imported,
                        local,
                        used,
                    });
                }
                // A side-effect import, or one with an import read as a value, is requested.
                if i.specifiers.as_ref().is_none_or(|sp| sp.is_empty())
                    || entries.iter().any(|e| e.used)
                {
                    request(&mut link, &spec);
                }
                link.imports.extend(entries);
            }
            Statement::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    add_own(&mut own, id.name.to_string(), false);
                    top_fns.push((id.name.to_string(), f));
                }
            }
            Statement::ExportNamedDeclaration(e) => {
                if e.export_kind.is_type() {
                    continue;
                }
                if let Some(src) = &e.source {
                    // `export { a as b } from "m"`: an import binding no local name reaches.
                    let spec = src.value.to_string();
                    request(&mut link, &spec);
                    for sp in &e.specifiers {
                        if sp.export_kind.is_type() {
                            continue;
                        }
                        let exported = sp.exported.name().to_string();
                        let local = format!("%re:{exported}");
                        link.imports.push(ImportEntry {
                            specifier: spec.clone(),
                            imported: sp.local.name().to_string(),
                            local: local.clone(),
                            used: true,
                        });
                        exports.push((exported, local));
                    }
                    continue;
                }
                match &e.declaration {
                    Some(Declaration::FunctionDeclaration(f)) => {
                        if let Some(id) = &f.id {
                            add_own(&mut own, id.name.to_string(), false);
                            top_fns.push((id.name.to_string(), f));
                            exports.push((id.name.to_string(), id.name.to_string()));
                        }
                    }
                    Some(Declaration::VariableDeclaration(v)) => {
                        let mut names = vec![];
                        for d in &v.declarations {
                            collect_binding_names(&d.id, &mut names);
                        }
                        for n in names {
                            exports.push((n.clone(), n));
                        }
                        top_stmts.push(s);
                    }
                    Some(Declaration::ClassDeclaration(c)) => {
                        if let Some(id) = &c.id {
                            exports.push((id.name.to_string(), id.name.to_string()));
                        }
                        top_stmts.push(s);
                    }
                    Some(_) => top_stmts.push(s),
                    None => {
                        for sp in &e.specifiers {
                            if sp.export_kind.is_type() {
                                continue;
                            }
                            exports.push((
                                sp.exported.name().to_string(),
                                sp.local.name().to_string(),
                            ));
                        }
                    }
                }
            }
            Statement::ExportAllDeclaration(e) => {
                if e.export_kind.is_type() {
                    continue;
                }
                let spec = e.source.value.to_string();
                request(&mut link, &spec);
                match &e.exported {
                    Some(name) => {
                        let exported = name.name().to_string();
                        let local = format!("%re:{exported}");
                        link.imports.push(ImportEntry {
                            specifier: spec,
                            imported: "*".into(),
                            local: local.clone(),
                            used: true,
                        });
                        exports.push((exported, local));
                    }
                    None => link.star_exports.push(spec),
                }
            }
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    let name =
                        f.id.as_ref()
                            .map(|i| i.name.to_string())
                            .unwrap_or_else(|| "%default".into());
                    add_own(&mut own, name.clone(), false);
                    top_fns.push((name.clone(), f));
                    exports.push(("default".into(), name));
                }
                ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                    exports.push(("default".into(), class_binding_name(c)));
                    top_stmts.push(s);
                }
                _ => {
                    add_own(&mut own, "%default".into(), true);
                    exports.push(("default".into(), "%default".into()));
                    top_stmts.push(s);
                }
            },
            other => top_stmts.push(other),
        }
    }
    // `import("m")`: a namespace import the expression reads.
    for spec in dynamic_imports(&program) {
        request(&mut link, &spec);
        link.imports.push(ImportEntry {
            specifier: spec.clone(),
            imported: "*".into(),
            local: dynamic_import_local(&spec),
            used: true,
        });
    }
    // Variables and classes.
    for s in &top_stmts {
        let class = match s {
            Statement::ClassDeclaration(c) => Some(c),
            Statement::ExportNamedDeclaration(e) => match &e.declaration {
                Some(Declaration::ClassDeclaration(c)) => Some(c),
                _ => None,
            },
            Statement::ExportDefaultDeclaration(e) => match &e.declaration {
                ExportDefaultDeclarationKind::ClassDeclaration(c) => Some(c),
                _ => None,
            },
            _ => None,
        };
        if let Some(c) = class {
            add_own(&mut own, class_binding_name(c), true);
        }
        let decl = match s {
            Statement::VariableDeclaration(v) => Some(v),
            Statement::ExportNamedDeclaration(e) => match &e.declaration {
                Some(Declaration::VariableDeclaration(v)) => Some(v),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = decl {
            let tdz = v.kind != VariableDeclarationKind::Var;
            for d in &v.declarations {
                let mut names = vec![];
                collect_binding_names(&d.id, &mut names);
                for n in names {
                    add_own(&mut own, n, tdz);
                }
            }
        }
    }
    for (i, (n, _)) in own.iter().enumerate() {
        cx.module_vars.insert(n.clone(), i);
    }
    cx.own_slots = own.len();
    link.own_slots = own.len();
    for (i, imp) in link.imports.iter().enumerate() {
        cx.module_vars.insert(imp.local.clone(), own.len() + i);
    }
    cx.slot_names = own.iter().map(|(n, _)| n.clone()).collect();
    cx.slot_imports = vec![None; own.len()];
    for imp in &link.imports {
        cx.slot_names.push(imp.local.clone());
        cx.slot_imports
            .push(Some((imp.specifier.clone(), imp.imported.clone())));
    }
    for (exported, local) in &exports {
        if let Some(slot) = cx.module_vars.get(local) {
            link.exports.push((exported.clone(), *slot));
        }
    }
    // Reserve ids for top-level functions, in order.
    let mut top_fids = vec![];
    for _ in &top_fns {
        top_fids.push(cx.defs.len());
        cx.defs.push(None);
        cx.fid_hash.push(String::new());
    }

    // Translate top-level functions into their reserved ids.
    let mut instantiate = String::new();
    for ((name, f), fid) in top_fns.iter().zip(&top_fids) {
        let name = name.clone();
        let fid = *fid;
        let slot = cx.module_vars[&name];
        let _ = writeln!(
            instantiate,
            "    cellSet (mod[{slot}]!) (← {} (lk.base + {fid}) #[])",
            if f.r#async || f.generator {
                "newClosure"
            } else {
                "newFunction"
            }
        );
        let start = f.span.start;
        let line = cx.line_of(start);
        cx.callable
            .push((name.clone(), line, fid, format!("cellGet (mod[{slot}]!)")));
        if f.body.is_none() {
            continue;
        }
        // Translate into a fresh slot, then move it to the reserved id.
        let tmp_fid = match cx.function_of(&name, f) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let def = cx.defs[tmp_fid].take();
        if let Some(text) = def {
            // (a generator function names itself: its generator object runs it)
            cx.defs[fid] = Some(
                text.replacen(&format!("def f{tmp_fid} "), &format!("def f{fid} "), 1)
                    .replacen(
                        &format!("sgenNew (lk.base + {tmp_fid}) "),
                        &format!("sgenNew (lk.base + {fid}) "),
                        1,
                    ),
            );
        }
        // A declaration's name; `export default function () {}` is named `default`.
        cx.js_names.insert(
            fid,
            if name == "%default" {
                "default".into()
            } else {
                name.clone()
            },
        );
        cx.fid_hash[fid] = cx.fid_hash[tmp_fid].clone();
        if let Some(n) = cx.arities.get(&tmp_fid).copied() {
            cx.arities.insert(fid, n);
        }
        if let Some(n) = cx.js_names.get(&tmp_fid).cloned() {
            cx.js_names.insert(fid, n);
        }
    }
    // The module's own calls are those of its top-level code (functions were reported).
    cx.calls = vec![BTreeSet::new()];

    // Module evaluation: the top-level statements in order, as `body`. Module code that awaits
    // runs as an async body: its first `await` ends `body`, the rest runs as continuations, and
    // the body's promise is recorded (`moduleAwaits`) for the runner to wait on.
    let tla = top_stmts.iter().any(|s| top_level_awaits(s));
    cx.frames.push(Frame {
        info: top_info,
        cap: vec![],
        scope: vec![BTreeMap::new()],
        // Module code has no `this` of its own (ESM: undefined).
        is_arrow: true,
        is_async: tla,
        agen: false,
        sgen: false,
        ctor: None,
        home: None,
    });
    let mut init_body = String::new();
    // Where the body splits into separately compiled parts (a sync body only): Lean's compiler
    // is superlinear in one definition's size, and module code that builds many values at its
    // top level (schemas, tables) is long.
    let mut cuts: Vec<usize> = vec![];
    let mut part_start = 0usize;
    let init_result: R<()> = (|| {
        for s in &top_stmts {
            if !tla && init_body.len() - part_start > BODY_PART_BYTES {
                cuts.push(init_body.len());
                part_start = init_body.len();
            }
            match s {
                Statement::VariableDeclaration(v) => cx.module_decl(v, &mut init_body)?,
                Statement::ExportNamedDeclaration(e) => match &e.declaration {
                    Some(Declaration::VariableDeclaration(v)) => {
                        cx.module_decl(v, &mut init_body)?
                    }
                    Some(Declaration::ClassDeclaration(c)) => {
                        cx.class_decl(c, &mut init_body, "    ")?
                    }
                    Some(other) => {
                        if !other.is_typescript_syntax() {
                            return refuse("export declaration");
                        }
                        if let Declaration::TSEnumDeclaration(_) = other {
                            return refuse("enum");
                        }
                    }
                    None => {}
                },
                Statement::ClassDeclaration(c) => cx.class_decl(c, &mut init_body, "    ")?,
                Statement::ExportDefaultDeclaration(e) => {
                    if let ExportDefaultDeclarationKind::ClassDeclaration(c) = &e.declaration {
                        cx.class_decl(c, &mut init_body, "    ")?;
                    } else if let Some(x) = e.declaration.as_expression() {
                        let v = cx.named_expr(x, "default")?;
                        let slot = cx.module_vars["%default"];
                        let _ = writeln!(init_body, "    cellSet (mod[{slot}]!) (← {v})");
                    } else if !matches!(
                        e.declaration,
                        ExportDefaultDeclarationKind::TSInterfaceDeclaration(_)
                    ) {
                        return refuse("default export");
                    }
                }
                other => cx.stmt(other, &mut init_body, "    ")?,
            }
        }
        Ok(())
    })();
    cx.frames.pop();
    link.functions = cx.defs.len();
    let init_hash = fingerprint(&match &init_result {
        Ok(()) => normalize_lean(&init_body, &cx.slot_names, &[], &cx.fid_hash),
        Err(why) => format!("refused: {why}"),
    });
    // The same with every function opaque: what evaluating the module does, apart from what its
    // functions do when called (their own fingerprints).
    let init_shape_hash = fingerprint(&match &init_result {
        Ok(()) => normalize_lean(&init_body, &cx.slot_names, &[], &[]),
        Err(why) => format!("refused: {why}"),
    });
    let init_calls: Vec<(String, String)> =
        cx.calls.pop().unwrap_or_default().into_iter().collect();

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
    for d in cx.defs.iter().flatten() {
        let _ = writeln!(lean, "{d}");
    }
    let _ = writeln!(
        lean,
        "/-- The module's functions by id. -/\ndef dispatchL (lk : Link) (fid : Nat) (this : Val) (cap : Array Val) (args : Array Val) : JS Val :=\n  match fid with"
    );
    for (i, d) in cx.defs.iter().enumerate() {
        if d.is_some() {
            let _ = writeln!(lean, "  | {i} => f{i} lk this cap args");
        }
    }
    let _ = writeln!(lean, "  | _ => unsup \"untranslated function\"\n");
    let arities: Vec<String> = (0..cx.defs.len())
        .map(|i| cx.arities.get(&i).copied().unwrap_or(0).to_string())
        .collect();
    let _ = writeln!(
        lean,
        "/-- Each function's `length` by id. -/\ndef arities : Array Nat := #[{}]\n",
        arities.join(", ")
    );
    // `?` marks a name the source does not decide (a real `?` name is recorded as unknown too).
    let names: Vec<String> = (0..cx.defs.len())
        .map(|i| match cx.js_names.get(&i) {
            Some(n) if n != "?" => lean_str(n),
            _ => "\"?\"".to_string(),
        })
        .collect();
    let _ = writeln!(
        lean,
        "/-- Each function's `name` by id (`?`: not decided by the source). -/\ndef names : Array String := #[{}]\n",
        names.join(", ")
    );
    let _ = writeln!(
        lean,
        "/-- The module run on its own: its functions call each other with one unit of fuel per call. -/\ndef localDispatch : Nat → Array Val → Dispatch\n  | 0, _ => fun _ _ _ _ => throw .fuel\n  | fuel + 1, mod => fun fid this cap args => do\n    tick\n    if fid == arityFid then return .num (Float.ofNat ((arities[fidArg args]?).getD 0))\n    if fid == nameFid then\n      let n := (names[fidArg args]?).getD \"?\"\n      if n == \"?\" then unsup \"the name of a function the source does not name statically\"\n      return .str (Str.ofString n)\n    withCallDepth (dispatchL ⟨localDispatch fuel mod, mod, 0⟩ fid this cap args)\n\ndef dispatch (fuel : Nat) (mod : Array Val) : Dispatch := localDispatch fuel mod\n"
    );
    let tdz: Vec<&str> = own
        .iter()
        .map(|(_, t)| if *t { "true" } else { "false" })
        .collect();
    let _ = writeln!(
        lean,
        "/-- Own slots that start in the temporal dead zone (`let`, `const`, `class`). -/\ndef tdz : Array Bool := #[{}]\n",
        tdz.join(", ")
    );
    let names: Vec<String> = link
        .imports
        .iter()
        .map(|i| lean_str(&format!("{}#{}", i.specifier, i.local)))
        .collect();
    let _ = writeln!(
        lean,
        "/-- Import slots, as untranslated values when the module runs on its own. -/\ndef importNames : Array String := #[{}]\n",
        names.join(", ")
    );
    let canon: Vec<String> = link
        .imports
        .iter()
        .map(|i| lean_str(&format!("{}#{}", i.specifier, i.imported)))
        .collect();
    let _ = writeln!(
        lean,
        "/-- The same imports as the platform models name them: `<specifier>#<imported>`, `#*` for a\nnamespace, `#default`. -/\ndef importCanon : Array String := #[{}]\n",
        canon.join(", ")
    );
    let _ = writeln!(
        lean,
        "/-- Function declarations are initialised before any module code runs. -/\ndef instantiate (lk : Link) : JS Unit := do\n    let mod := lk.mod\n    let _ := mod\n{instantiate}    pure ()\n"
    );
    match &init_result {
        Ok(()) if tla => {
            let _ = writeln!(
                lean,
                "/-- The module's top-level code, which awaits: its promise is recorded. -/\ndef body (lk : Link) : JS Unit := do\n  let p ← asyncRun do\n    let d : Dispatch := lk.d\n    let mod := lk.mod\n    let this := Val.undef\n    let cap : Array Val := #[]\n    let _ := d; let _ := mod; let _ := this; let _ := cap\n{init_body}    return Val.undef\n  moduleAwaits p\n"
            );
        }
        Ok(()) => {
            let mut bounds = vec![0];
            bounds.extend(cuts.iter().copied());
            bounds.push(init_body.len());
            let parts: Vec<&str> = bounds.windows(2).map(|w| &init_body[w[0]..w[1]]).collect();
            for (k, part) in parts.iter().enumerate() {
                let _ = writeln!(
                    lean,
                    "/-- The module's top-level code, part {k}. -/\ndef body{k} (lk : Link) : JS Unit := do\n    let d : Dispatch := lk.d\n    let mod := lk.mod\n    let this := Val.undef\n    let cap : Array Val := #[]\n    let _ := d; let _ := mod; let _ := this; let _ := cap\n{part}    pure ()\n"
                );
            }
            let calls: Vec<String> = (0..parts.len())
                .map(|k| format!("  body{k} lk\n"))
                .collect();
            let _ = writeln!(
                lean,
                "/-- The module's top-level code. -/\ndef body (lk : Link) : JS Unit := do\n{}",
                calls.concat()
            );
        }
        Err(why) => {
            let _ = writeln!(
                lean,
                "-- Module code outside the translated subset: {why}\ndef body (_lk : Link) : JS Unit := unsup {}\n",
                lean_str(why)
            );
        }
    }
    let _ = writeln!(
        lean,
        "/-- The module run on its own: cells, function declarations, top-level code. -/\ndef init (fuel : Nat) : JS (Array Val) := do\n  let mod ← standaloneCells tdz importNames importCanon Node.platformValue?\n  let lk : Link := ⟨localDispatch fuel mod, mod, 0⟩\n  instantiate lk\n  body lk\n  return mod\n"
    );
    cx.callable.sort_by_key(|c| c.2);
    let table: Vec<String> = cx
        .callable
        .iter()
        .map(|(n, line, fid, _)| format!("({}, {line}, {fid})", lean_str(n)))
        .collect();
    let _ = writeln!(
        lean,
        "/-- Module-level functions callable on their own: (name as value capture records it, line,\nfunction id). Get one with `functionValue` once the module ran (`init`, or a linked program's\n`evaluate`); `C#constructor` is the class itself, to construct. -/\ndef functions : List (String × Nat × Nat) := [{}]\n",
        table.join(", ")
    );
    let _ = writeln!(
        lean,
        "/-- The function value of a `functions` entry, read from the module's cells. -/\ndef functionValue (mod : Array Val) (fid : Nat) : JS Val :=\n  match fid with"
    );
    for (_, _, fid, term) in &cx.callable {
        let _ = writeln!(lean, "  | {fid} => {term}");
    }
    let _ = writeln!(lean, "  | _ => unsup \"not a module-level function\"\n");
    let ex: Vec<String> = link
        .exports
        .iter()
        .map(|(n, slot)| format!("({}, .inr {slot})", lean_str(n)))
        .collect();
    let _ = writeln!(
        lean,
        "/-- Exported names and the slots they denote. -/\ndef exports : List (String × (Nat ⊕ Nat)) := [{}]\n",
        ex.join(", ")
    );
    let _ = writeln!(lean, "end {module_name}");

    ModuleReport {
        lean,
        functions: cx.reports,
        init_translated: init_result.is_ok(),
        init_reason: init_result.err(),
        parse_error: None,
        link,
        init_hash,
        init_shape_hash,
        fid_hashes: cx.fid_hash,
        init_calls,
    }
}

/// FNV-1a, 64 bits, as 16 hex digits: a stable fingerprint (not a security hash).
/// A function's `length`: its parameters before the first one with a default (a rest
/// parameter is not counted).
fn arity(params: &FormalParameters) -> usize {
    params
        .items
        .iter()
        .take_while(|p| {
            p.initializer.is_none() && !matches!(p.pattern, BindingPattern::AssignmentPattern(_))
        })
        .count()
}

fn fingerprint(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Generated Lean with what changes when unrelated code moves taken out: the function's id,
/// temporaries (renumbered in order of appearance), module slots and captured cells (by name),
/// nested functions (by fingerprint).
fn normalize_lean(text: &str, slots: &[String], caps: &[String], fid_hash: &[String]) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut temps: HashMap<String, usize> = HashMap::new();
    let mut i = 0;
    let digits = |from: usize| -> (usize, usize) {
        let mut j = from;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        (text[from..j].parse().unwrap_or(0), j)
    };
    let ident_char = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    if let Some(rest) = text.strip_prefix("def f") {
        let (_, j) = digits(5);
        if j > 5 && rest.as_bytes().get(j - 5) == Some(&b' ') {
            out.push_str("def _");
            i = j;
        }
    }
    while i < b.len() {
        let at = &text[i..];
        if at.starts_with("(lk.base + ") {
            let (n, j) = digits(i + 11);
            if j > i + 11 && b.get(j) == Some(&b')') {
                let _ = write!(out, "(fn:{})", fid_hash.get(n).map_or("?", String::as_str));
                i = j + 1;
                continue;
            }
        }
        let mut moved = false;
        for (pre, names) in [("mod[", slots), ("cap[", caps)] {
            if at.starts_with(pre) {
                let (n, j) = digits(i + 4);
                if j > i + 4 && text[j..].starts_with("]!") {
                    let _ = write!(out, "{pre}{}]", names.get(n).map_or("?", String::as_str));
                    i = j + 2;
                    moved = true;
                    break;
                }
            }
        }
        if moved {
            continue;
        }
        if at.starts_with("t_") && (i == 0 || !ident_char(b[i - 1])) {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_alphabetic() {
                j += 1;
            }
            let (_, k) = digits(j);
            if k > j {
                // A temporary and names derived from it (`t_e24v`) share its number.
                let key = text[i..k].to_string();
                let next = temps.len();
                let n = *temps.entry(key).or_insert(next);
                let _ = write!(out, "{}#{n}", &text[i..j]);
                i = k;
                continue;
            }
        }
        let c = text[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

impl Ctx<'_> {
    fn module_decl(&mut self, v: &VariableDeclaration, out: &mut String) -> R<()> {
        for d in &v.declarations {
            // `const f = (…) => …` / `= function …`: a callable module-level function.
            let fn_init = match (&d.id, d.init.as_ref().map(|e| e.without_parentheses())) {
                (
                    BindingPattern::BindingIdentifier(id),
                    Some(
                        e @ (Expression::ArrowFunctionExpression(_)
                        | Expression::FunctionExpression(_)),
                    ),
                ) => Some((id.name.to_string(), e.span().start, self.defs.len())),
                _ => None,
            };
            let val = match (&d.init, &d.id) {
                (Some(e), BindingPattern::BindingIdentifier(id)) => {
                    format!("(← {})", self.named_expr(e, &id.name)?)
                }
                (Some(e), _) => format!("(← {})", self.expr(e)?),
                (None, _) => "Val.undef".into(),
            };
            self.bind_module(&d.id, &val, out)?;
            if let Some((name, start, fid)) = fn_init {
                // Its report (the last one made, after any functions inside it) by its binding.
                if let Some(r) = self.reports.last_mut()
                    && r.name.starts_with("t_")
                {
                    r.name = name.clone();
                }
                let slot = self.module_vars[&name];
                let line = self.line_of(start);
                self.callable
                    .push((name, line, fid, format!("cellGet (mod[{slot}]!)")));
            }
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
            // Patterns as in `bind_pattern`, each name bound to its module cell.
            BindingPattern::ObjectPattern(o) => {
                let t = self.fresh("d");
                let _ = writeln!(out, "    let {t} := {v}");
                let mut keys = Vec::new();
                for prop in &o.properties {
                    if prop.computed {
                        let ke = prop.key.as_expression().ok_or("computed key")?;
                        let k = self.fresh("dk");
                        let _ = writeln!(out, "    let {k} ← toKey (← {})", self.expr(ke)?);
                        let get = format!("(← getPropP d {t} {k})");
                        keys.push(k);
                        self.bind_module(&prop.value, &get, out)?;
                        continue;
                    }
                    let key = prop.key.static_name().ok_or("pattern key")?.to_string();
                    let get = format!("(← builtinGetP d {t} {})", lean_str(&key));
                    keys.push(format!("(Str.ofString {})", lean_str(&key)));
                    self.bind_module(&prop.value, &get, out)?;
                }
                if let Some(rest) = &o.rest {
                    let r = format!("(← objectRestP d {t} #[{}])", keys.join(", "));
                    self.bind_module(&rest.argument, &r, out)?;
                }
                Ok(())
            }
            BindingPattern::ArrayPattern(a) => {
                let t = self.fresh("d");
                let _ = writeln!(out, "    let {t} ← iterate (← iterableOf d {v})");
                for (i, el) in a.elements.iter().enumerate() {
                    if let Some(el) = el {
                        self.bind_module(el, &format!("(({t}[{i}]?).getD Val.undef)"), out)?;
                    }
                }
                if let Some(rest) = &a.rest {
                    let n = a.elements.len();
                    let r = format!("(← newArray ({t}.extract {n} {t}.size))");
                    self.bind_module(&rest.argument, &r, out)?;
                }
                Ok(())
            }
            BindingPattern::AssignmentPattern(ap) => {
                let d = match &ap.left {
                    BindingPattern::BindingIdentifier(id) => {
                        self.named_expr(&ap.right, &id.name)?
                    }
                    _ => self.expr(&ap.right)?,
                };
                let t = self.fresh("dv");
                let _ = writeln!(out, "    let {t} := {v}");
                let w = format!("(← if {t} matches .undef then {d} else pure {t})");
                self.bind_module(&ap.left, &w, out)
            }
        }
    }
}

/// A class declaration's binding; `export default class {}` binds an internal name.
fn class_binding_name(c: &Class) -> String {
    c.id.as_ref()
        .map(|i| i.name.to_string())
        .unwrap_or_else(|| "%default".into())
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

// ---------------------------------------------------------------------------------------------
// Linking: a project's modules as one program (ECMA-262 §16.2.1.5–16.2.1.6)

/// A translated module, as the linker sees it.
pub struct LinkInput {
    /// Path relative to the project root (`src/lib/a.ts`), as specifiers resolve against it.
    pub path: String,
    /// Its Lean namespace.
    pub module: String,
    pub link: ModuleLink,
}

/// The linked program and what linking found.
pub struct LinkedProgram {
    pub lean: String,
    /// Evaluation order when every module is evaluated in path order (indices into the inputs).
    pub order: Vec<usize>,
    /// Imports bound to another module's cell or namespace.
    pub linked_imports: usize,
    /// Imports left untranslated (packages, `node:`, unresolved files).
    pub external_imports: usize,
    /// `<module>: <specifier>#<name>` imports that name nothing the target exports.
    pub unresolved: Vec<String>,
}

/// The file a relative specifier names among the inputs (TypeScript NodeNext: `./a.js` is
/// `./a.ts`); `None` for packages and `node:` modules.
fn resolve_specifier(from: &str, spec: &str, index: &HashMap<String, usize>) -> Option<usize> {
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let p = parts.join("/");
    let mut cands = vec![p.clone()];
    for (js, ts) in [
        (".js", ".ts"),
        (".js", ".tsx"),
        (".mjs", ".mts"),
        (".cjs", ".cts"),
        (".jsx", ".tsx"),
    ] {
        if let Some(stem) = p.strip_suffix(js) {
            cands.push(format!("{stem}{ts}"));
        }
    }
    for ext in [
        ".ts",
        ".tsx",
        ".mts",
        ".js",
        ".mjs",
        "/index.ts",
        "/index.js",
    ] {
        cands.push(format!("{p}{ext}"));
    }
    cands.iter().find_map(|c| index.get(c).copied())
}

/// The module a specifier written in `from` names among `paths` (relative specifiers only), as
/// the linker resolves it: for reading the call graph (`FunctionReport::calls`) across modules.
pub fn resolve_module<'p>(from: &str, spec: &str, paths: &'p [String]) -> Option<&'p str> {
    let index: HashMap<String, usize> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.clone(), i))
        .collect();
    resolve_specifier(from, spec, &index).map(|i| paths[i].as_str())
}

#[derive(Clone, PartialEq, Debug)]
enum Res {
    /// Module `k`'s slot `s` (its namespace has slot `ns_slot(k)`).
    Cell(usize, usize),
    Ambiguous,
}

struct Linker<'a> {
    mods: &'a [LinkInput],
    index: HashMap<String, usize>,
    /// Bare specifiers bound to input modules (`node:events` to a platform shim).
    aliases: HashMap<String, usize>,
}

impl Linker<'_> {
    fn target(&self, m: usize, spec: &str) -> Option<usize> {
        resolve_specifier(&self.mods[m].path, spec, &self.index)
            .or_else(|| self.aliases.get(spec).copied())
    }

    /// The slot after a module's own and import slots: its namespace object's cell.
    fn ns_slot(&self, k: usize) -> usize {
        self.mods[k].link.own_slots + self.mods[k].link.imports.len()
    }

    /// What import slot `i` of module `m` is bound to; `None` if the target lacks the name.
    fn resolve_import(
        &self,
        m: usize,
        i: usize,
        seen: &mut BTreeSet<(usize, String)>,
    ) -> Option<Res> {
        let imp = &self.mods[m].link.imports[i];
        let own = self.mods[m].link.own_slots;
        match self.target(m, &imp.specifier) {
            None => Some(Res::Cell(m, own + i)),
            Some(k) if imp.imported == "*" => Some(Res::Cell(k, self.ns_slot(k))),
            Some(k) => self.resolve_export(k, &imp.imported, seen),
        }
    }

    /// ResolveExport: own and indirect exports first, then `export *` (never `default`); two
    /// different star bindings make the name ambiguous.
    fn resolve_export(
        &self,
        m: usize,
        name: &str,
        seen: &mut BTreeSet<(usize, String)>,
    ) -> Option<Res> {
        if !seen.insert((m, name.to_string())) {
            return None;
        }
        let link = &self.mods[m].link;
        if let Some((_, slot)) = link.exports.iter().find(|(n, _)| n == name) {
            return if *slot < link.own_slots {
                Some(Res::Cell(m, *slot))
            } else {
                self.resolve_import(m, slot - link.own_slots, seen)
            };
        }
        if name == "default" {
            return None;
        }
        let mut found: Option<Res> = None;
        for spec in &link.star_exports {
            let Some(k) = self.target(m, spec) else {
                continue;
            };
            match self.resolve_export(k, name, &mut seen.clone()) {
                Some(Res::Ambiguous) => return Some(Res::Ambiguous),
                Some(r) => match &found {
                    Some(f) if *f != r => return Some(Res::Ambiguous),
                    _ => found = Some(r),
                },
                None => {}
            }
        }
        found
    }

    /// GetExportedNames.
    fn export_names(&self, m: usize, seen: &mut BTreeSet<usize>) -> Vec<String> {
        if !seen.insert(m) {
            return vec![];
        }
        let link = &self.mods[m].link;
        let mut names: Vec<String> = link.exports.iter().map(|(n, _)| n.clone()).collect();
        for spec in &link.star_exports {
            let Some(k) = self.target(m, spec) else {
                continue;
            };
            for n in self.export_names(k, seen) {
                if n != "default" && !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        names
    }

    /// Exported names and the cells they resolve to (ambiguous and unresolvable names dropped).
    fn export_table(&self, m: usize) -> Vec<(String, usize, usize)> {
        let mut out = vec![];
        for n in self.export_names(m, &mut BTreeSet::new()) {
            if let Some(Res::Cell(k, s)) = self.resolve_export(m, &n, &mut BTreeSet::new()) {
                out.push((n, k, s));
            }
        }
        out
    }
}

/// Link translated modules into one program, namespace `ns`, importing each module as
/// `<import_prefix>.<module>`. Each module keeps its own cells; an import slot is the exporter's
/// cell (a live binding, in its dead zone until the exporter's declaration runs), a namespace
/// import a namespace object over the exporter's cells, and an import of a package stays an
/// untranslated value. Closures hold program-wide function ids (`base + fid`), and one dispatch
/// over all modules spends one unit of fuel per call.
pub fn link_program(ns: &str, import_prefix: &str, mods: &[LinkInput]) -> LinkedProgram {
    link_program_aliased(ns, import_prefix, mods, &[])
}

/// `link_program` with bare specifiers bound to input modules: `(specifier, module path)`, as
/// `("node:events", "shims/node/events.mjs")`. A `node:` specifier also binds its bare form
/// (`events`), as Node resolves both to the same built-in.
pub fn link_program_aliased(
    ns: &str,
    import_prefix: &str,
    mods: &[LinkInput],
    aliases: &[(String, String)],
) -> LinkedProgram {
    let index: HashMap<String, usize> = mods
        .iter()
        .enumerate()
        .map(|(i, m)| (m.path.clone(), i))
        .collect();
    let mut bound = HashMap::new();
    for (spec, path) in aliases {
        if let Some(&k) = index.get(path) {
            bound.insert(spec.clone(), k);
            if let Some(bare) = spec.strip_prefix("node:") {
                bound.insert(bare.to_string(), k);
            }
        }
    }
    let lk = Linker {
        mods,
        index,
        aliases: bound,
    };
    let mut bases = vec![];
    let mut next = 0;
    for m in mods {
        bases.push(next);
        next += m.link.functions;
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "-- Generated by supercov-lean: the linked program. Do not edit.\nimport JsLean"
    );
    for m in mods {
        let _ = writeln!(out, "import {import_prefix}.{}", m.module);
    }
    let _ = writeln!(
        out,
        "open JsLean\n\nset_option maxRecDepth 8192\n\nnamespace {ns}\n"
    );
    // The dispatch over all modules, by program-wide function id.
    // A module every instance shares: the platform shims (the OS and runtime of each process).
    let shared = |m: &LinkInput| m.path.starts_with("__shims/");
    fn tree(out: &mut String, mods: &[LinkInput], bases: &[usize], ids: &[usize], ind: &str) {
        match ids {
            [] => {
                let _ = writeln!(out, "{ind}unsup \"untranslated function\"");
            }
            [k] => {
                let b = bases[*k];
                if mods[*k].path.starts_with("__shims/") {
                    let _ = writeln!(
                        out,
                        "{ind}{}.dispatchL ⟨progDispatch fuel, mods[{k}]!, {b}⟩ (g - {b}) this cap args",
                        mods[*k].module
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{ind}do\n{ind}  modify fun h => {{ h with inst := inst }}\n{ind}  {}.dispatchL ⟨progDispatch fuel, mods[inst * moduleCount + {k}]!, inst * progSize + {b}⟩ (g - {b}) this cap args",
                        mods[*k].module
                    );
                }
            }
            _ => {
                let mid = ids.len() / 2;
                let _ = writeln!(out, "{ind}if g < {} then", bases[ids[mid]]);
                tree(out, mods, bases, &ids[..mid], &format!("{ind}  "));
                let _ = writeln!(out, "{ind}else");
                tree(out, mods, bases, &ids[mid..], &format!("{ind}  "));
            }
        }
    }
    let with_fns: Vec<usize> = (0..mods.len())
        .filter(|&k| mods[k].link.functions > 0)
        .collect();
    let _ = writeln!(
        out,
        "/-- The program's function count: instance `i`'s functions have ids `i * progSize + g`. -/\ndef progSize : Nat := {}\n\n/-- The program's module count: instance `i`'s copy of module `k` is `i * moduleCount + k`. -/\ndef moduleCount : Nat := {}\n\n/-- Per module: whether every instance shares it (the platform shims). -/\ndef shared : Array Bool := #[{}]\n",
        next,
        mods.len(),
        mods.iter()
            .map(|m| if shared(m) { "true" } else { "false" })
            .collect::<Vec<_>>()
            .join(", ")
    );
    // Function lengths (`f.length`), found by the same search over module bases.
    fn arity_tree(out: &mut String, mods: &[LinkInput], bases: &[usize], ids: &[usize], ind: &str) {
        match ids {
            [] => {
                let _ = writeln!(out, "{ind}0");
            }
            [k] => {
                let b = bases[*k];
                let _ = writeln!(out, "{ind}{}.arities[g - {b}]!", mods[*k].module);
            }
            _ => {
                let mid = ids.len() / 2;
                let _ = writeln!(out, "{ind}if g < {} then", bases[ids[mid]]);
                arity_tree(out, mods, bases, &ids[..mid], &format!("{ind}  "));
                let _ = writeln!(out, "{ind}else");
                arity_tree(out, mods, bases, &ids[mid..], &format!("{ind}  "));
            }
        }
    }
    let _ = writeln!(
        out,
        "/-- A function's `length` by program-wide id (any instance). -/\ndef arityOf (gfid : Nat) : Nat :=\n  let g := gfid % progSize"
    );
    arity_tree(&mut out, mods, &bases, &with_fns, "  ");
    let _ = writeln!(out);
    // The dispatch is emitted after the definitions it uses (instantiation, for `spawn`).
    let mut pd = String::new();
    let _ = writeln!(
        pd,
        "/-- Every module's functions by program-wide id; one unit of fuel per call. The running\nfunction is kept in `Heap.running` (left at the innermost one when an error escapes), and its\ninstance in `Heap.inst` (a shared module's function keeps the caller's). `spawnFid` starts a\nfresh instance (`spawnD`); `arityFid` answers a function's `length`. -/\ndef progDispatch : Nat → Dispatch\n  | 0 => fun _ _ _ _ => throw .fuel\n  | fuel + 1 => fun gfid this cap args => do\n    tick\n    traceCall gfid\n    if gfid == spawnFid then return ← spawnD (progDispatch fuel) args\n    if gfid == arityFid then return .num (Float.ofNat (arityOf (fidArg args)))\n    if gfid == nameFid then unsup \"a function's name in the compiled program\"\n    let mods := (← get).modules\n    let outer := (← get).running\n    let outerInst := (← get).inst\n    let inst := gfid / progSize\n    let g := gfid % progSize\n    -- an instance that exited runs nothing more: its own code stops, and a call into it from\n    -- elsewhere does nothing\n    checkHalted outerInst\n    if inst > 0 && (← get).halted.contains inst then return .undef\n    modify fun h => {{ h with running := gfid }}\n    let r ← tryCatch (withCallDepth do"
    );
    tree(&mut pd, mods, &bases, &with_fns, "      ");
    let _ = writeln!(
        pd,
        "      ) fun e => do\n        -- A JavaScript throw may be caught outside: the caller runs again.\n        if e matches .throw _ then modify fun h => {{ h with running := outer, inst := outerInst }}\n        -- `process.exit` in an instance this call entered from another: the caller goes on\n        if inst > 0 && inst != outerInst && isHalt e then\n          modify fun h => {{ h with running := outer, inst := outerInst }}\n          return .undef\n        throw e\n    modify fun h => {{ h with running := outer, inst := outerInst }}\n    return r"
    );
    // Instantiation, as data for `linkModules`: own cells, namespaces, bound imports.
    let mut linked = 0;
    let mut external = 0;
    let mut unresolved = vec![];
    let tdzs: Vec<String> = mods.iter().map(|m| format!("{}.tdz", m.module)).collect();
    let _ = writeln!(
        out,
        "\ndef tdzs : Array (Array Bool) := #[{}]\n",
        tdzs.join(", ")
    );
    let mut nss = vec![];
    for k in 0..mods.len() {
        let entries: Vec<String> = lk
            .export_table(k)
            .into_iter()
            .map(|(name, j, s)| format!("({}, {})", lean_str(&name), bound_term(&lk, j, s)))
            .collect();
        nss.push(format!("#[{}]", entries.join(", ")));
    }
    let _ = writeln!(
        out,
        "/-- Per module: its namespace object's entries. -/\ndef namespaces : Array (Array (String × Bound)) := #[\n  {}]\n",
        nss.join(",\n  ")
    );
    let mut binds = vec![];
    for (k, m) in mods.iter().enumerate() {
        let mut imps = vec![];
        for (i, imp) in m.link.imports.iter().enumerate() {
            if !imp.used {
                imps.push("Bound.ext \"elided\"".to_string());
                continue;
            }
            match lk.resolve_import(k, i, &mut BTreeSet::new()) {
                Some(Res::Cell(j, s)) if j == k && s == m.link.own_slots + i => {
                    external += 1;
                    imps.push(bound_term(&lk, j, s));
                }
                Some(Res::Cell(j, s)) => {
                    linked += 1;
                    imps.push(bound_term(&lk, j, s));
                }
                _ => {
                    unresolved.push(format!("{}: {}#{}", m.path, imp.specifier, imp.imported));
                    imps.push(format!(
                        "Bound.ext {}",
                        lean_str(&format!("unresolved:{}#{}", imp.specifier, imp.imported))
                    ));
                }
            }
        }
        binds.push(format!("#[{}]", imps.join(", ")));
    }
    let _ = writeln!(
        out,
        "/-- Per module: what each import slot is bound to. -/\ndef bindings : Array (Array Bound) := #[\n  {}]\n",
        binds.join(",\n  ")
    );
    let _ = writeln!(
        out,
        "/-- Instantiate module copy `v` (module `v % moduleCount` of instance `v / moduleCount`). -/\ndef instantiateOneD (pd : Dispatch) (v : Nat) : JS Unit := do\n  let mods := (← get).modules\n  let inst := v / moduleCount\n  let _ := inst\n  match v % moduleCount with"
    );
    for (k, m) in mods.iter().enumerate() {
        let _ = writeln!(
            out,
            "  | {k} => {}.instantiate ⟨pd, mods[v]!, inst * progSize + {}⟩",
            m.module, bases[k]
        );
    }
    let _ = writeln!(out, "  | _ => pure ()\n");
    // Requests and module bodies.
    let mut reqs = vec![];
    for (k, m) in mods.iter().enumerate() {
        let r: Vec<String> = m
            .link
            .requests
            .iter()
            .filter_map(|s| lk.target(k, s))
            .map(|t| t.to_string())
            .collect();
        reqs.push(format!("#[{}]", r.join(", ")));
    }
    let _ = writeln!(
        out,
        "\n/-- Modules each module requests, in source order (translated modules only). -/\ndef requests : Array (Array Nat) := #[{}]\n",
        reqs.join(", ")
    );
    let _ = writeln!(
        out,
        "def runBodyD (pd : Dispatch) (v : Nat) : JS Unit := do\n  let mods := (← get).modules\n  let inst := v / moduleCount\n  let _ := inst\n  match v % moduleCount with"
    );
    for (k, m) in mods.iter().enumerate() {
        let _ = writeln!(
            out,
            "  | {k} => {}.body ⟨pd, mods[v]!, inst * progSize + {}⟩",
            m.module, bases[k]
        );
    }
    let paths: Vec<String> = mods.iter().map(|m| lean_str(&m.path)).collect();
    let _ = writeln!(
        out,
        "  | _ => unsup \"no such module\"\n\ndef paths : Array String := #[{}]\n\ndef moduleIndex (path : String) : Option Nat := paths.findIdx? (· == path)\n",
        paths.join(", ")
    );
    let _ = writeln!(
        out,
        r#"/-- Start a fresh instance of the program at the module `args[0]` names (what a spawned child
process runs): its own copy of every module but the shared platform, `args[1]` as its `process`.
Returns the instance number. -/
def spawnD (pd : Dispatch) (args : Array Val) : JS Val := do
  let path := (← toStr (arg args 0)).toString
  -- With no `process`: whether the module is in the program.
  if args.size < 2 then return .bool (moduleIndex path).isSome
  let some mi := moduleIndex path | unsup s!"spawn of a module not in the program: {{path}}"
  let n := moduleCount
  let inst := max 1 (((← get).modules.size + n - 1) / n)
  let vmap := fun k => if shared[k]?.getD true then k else inst * n + k
  modify fun h => {{ h with globals := h.globals.push (s!"process@{{inst}}", arg args 1) }}
  let outer := (← get).inst
  modify fun h => {{ h with inst := inst }}
  for v in ← linkModules tdzs bindings namespaces requests (vmap mi) Node.platformValue? vmap do
    instantiateOneD pd v
  evaluateModules requests (runBodyD pd) (vmap mi) vmap
  modify fun h => {{ h with inst := outer }}
  return .num inst.toFloat
"#
    );
    out.push_str(&pd);
    let _ = writeln!(
        out,
        "\ndef instantiateOne (fuel : Nat) (v : Nat) : JS Unit := instantiateOneD (progDispatch fuel) v\n\ndef runBody (fuel : Nat) (v : Nat) : JS Unit := runBodyD (progDispatch fuel) v\n\n/-- Link module `mi` and what it imports (those not linked yet: environments, then function\ndeclarations). -/\ndef link (fuel : Nat) (mi : Nat) : JS Unit := do\n  for k in ← linkModules tdzs bindings namespaces requests mi Node.platformValue? do instantiateOne fuel k\n\n/-- Link and evaluate module `mi` with what it imports. -/\ndef evaluate (fuel : Nat) (mi : Nat) : JS Unit := do\n  link fuel mi\n  evaluateModules requests (runBody fuel) mi\n"
    );
    let _ = writeln!(
        out,
        "def functionValueOf (mi : Nat) (mod : Array Val) (fid : Nat) : JS Val :=\n  match mi with"
    );
    for (k, m) in mods.iter().enumerate() {
        let _ = writeln!(out, "  | {k} => {}.functionValue mod fid", m.module);
    }
    let _ = writeln!(out, "  | _ => unsup \"no such module\"\n");
    let mut tables = vec![];
    for k in 0..mods.len() {
        let t: Vec<String> = lk
            .export_table(k)
            .iter()
            .map(|(n, j, s)| format!("({}, {j}, {s})", lean_str(n)))
            .collect();
        tables.push(format!("[{}]", t.join(", ")));
    }
    let _ = writeln!(
        out,
        "/-- Per module: exported name ↦ (module, slot) of the cell it resolves to. -/\ndef exportTable : Array (List (String × Nat × Nat)) := #[\n  {}]\n",
        tables.join(",\n  ")
    );
    let _ = writeln!(
        out,
        r#"/-- The cells of module `mi`'s exports, in `exportTable` order, after evaluating it. -/
def exportCells (fuel : Nat) (mi : Nat) : JS (Array Val) := do
  evaluate fuel mi
  let mods := (← get).modules
  return ((exportTable[mi]?).getD []).toArray.map fun (_, k, s) => (mods[k]!)[s]!

/-- Call an export of the module at `path` with the program linked and that module evaluated. -/
def callExport (fuel : Nat) (path name : String) (this : Val) (args : Array Val) : JS Val := do
  let some mi := moduleIndex path | unsup s!"no module {{path}}"
  evaluate fuel mi
  let some (k, s) := ((exportTable[mi]?).getD []).lookup name | unsup s!"no export {{name}} in {{path}}"
  callVal (progDispatch fuel) (← cellGet (((← get).modules[k]!)[s]!)) this args

/-- A module-level function of the module at `path` (an entry of its `functions` table, by
function id), with the program linked and that module evaluated. Call it with
`callVal (progDispatch fuel) f this args`; a `C#constructor` entry is the class, for `construct`. -/
def functionValue (fuel : Nat) (path : String) (fid : Nat) : JS Val := do
  let some mi := moduleIndex path | unsup s!"no module {{path}}"
  evaluate fuel mi
  functionValueOf mi (((← get).modules[mi]?).getD #[]) fid

/-- A module of the linked program in the checker's shape: `init` evaluates it and returns its
export cells, `dispatch` is the program's. -/
def moduleFns (path : String) : Option ModuleFns := do
  let mi ← moduleIndex path
  let names := ((exportTable[mi]?).getD []).mapIdx fun i (n, _, _) => (n, (Sum.inr i : Nat ⊕ Nat))
  return {{ init := fun fuel => exportCells fuel mi, dispatch := fun fuel _ => progDispatch fuel, exports := names }}

end {ns}"#
    );
    // Evaluation order with every module evaluated, in path order.
    let mut order = vec![];
    let mut state = vec![0u8; mods.len()];
    fn visit(k: usize, lk: &Linker, state: &mut [u8], order: &mut Vec<usize>) {
        if state[k] != 0 {
            return;
        }
        state[k] = 1;
        for s in &lk.mods[k].link.requests {
            if let Some(t) = lk.target(k, s) {
                visit(t, lk, state, order);
            }
        }
        order.push(k);
    }
    for k in 0..mods.len() {
        visit(k, &lk, &mut state, &mut order);
    }
    LinkedProgram {
        lean: out,
        order,
        linked_imports: linked,
        external_imports: external,
        unresolved,
    }
}

/// A module's cell as a `Bound`: own and namespace cells by slot; an import slot of `k` is
/// one of `k`'s untranslated imports (what it re-exports of a package).
fn bound_term(lk: &Linker, k: usize, s: usize) -> String {
    let link = &lk.mods[k].link;
    if s < link.own_slots || s == lk.ns_slot(k) {
        format!("Bound.cell {k} {s}")
    } else {
        let imp = &link.imports[s - link.own_slots];
        format!(
            "Bound.ext {} {}",
            lean_str(&format!("{}#{}", imp.specifier, imp.local)),
            lean_str(&format!("{}#{}", imp.specifier, imp.imported))
        )
    }
}
