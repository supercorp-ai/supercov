//! Value capture (`supercov --capture-values`, `SUPERCOV_CAPTURE_VALUES=1`).
//!
//! Every call of a named first-party function records what it was given and
//! what came of it: `this` and the arguments at entry, the result (an async
//! function's once it settles) or what it threw at exit, and in order the
//! calls it made to code outside the measured sources -- imported modules
//! and globals (`fs`, `fetch`, timers, `process.env` reads). The records let
//! a translation of the code be checked against real behaviour without
//! running the tests again.
//!
//! The plan is made on the program as written, where scopes say which names
//! are imports or globals; it is applied after every probe pass, by span, so
//! no other pass sees the wrappers. With capture off nothing here runs and
//! the instrumented copy is byte for byte what it was.
//!
//! A captured function's body becomes
//!
//! ```js
//! const __scV = captureEnter(file, site, this, arguments);
//! try { BODY } catch (e) { __scV.t(e); throw e; } finally { __scV.x(); }
//! ```
//!
//! with each of its own `return E` made `return __scV.r(E)`, and in an async
//! function each `await E` made `__scV.re(await __scV.su(E))`, so the calls it
//! makes while it waits are not taken for its own. An arrow function has no
//! `arguments`: its parameters are passed instead, a destructured or
//! defaulted one renamed and bound first thing in the body, so the record
//! holds what the caller passed.

use std::cell::Cell;

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_allocator::TakeIn;
use oxc_ast::{
    AstBuilder, NONE,
    ast::{
        Argument, ArrayExpressionElement, ArrowFunctionExpression, AssignmentExpression,
        AssignmentTarget, BindingPattern, CallExpression, CatchClause, Class, ClassElement,
        Declaration, ExportDefaultDeclarationKind, Expression, ForOfStatement, FormalParameters,
        Function, FunctionBody, IdentifierReference, ImportDeclarationSpecifier,
        MethodDefinitionKind, ModuleExportName, NewExpression, ObjectExpression,
        ObjectPropertyKind, Program, PropertyKey, ReturnStatement, Statement, TryStatement,
        UnaryExpression, VariableDeclarationKind, VariableDeclarator,
    },
};
use oxc_ast_visit::{Visit, VisitMut, walk, walk_mut};
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::{GetSpan, Span};
use oxc_syntax::{
    number::NumberBase,
    operator::{BinaryOperator, UnaryOperator},
    scope::ScopeFlags,
    symbol::SymbolId,
};

type SpanKey = (u32, u32);

fn key(span: Span) -> SpanKey {
    (span.start, span.end)
}

// Not `#[cfg(test)]`: see the other switches in `js_instrumenter`.
thread_local! {
    /// In this crate's tests, on the thread that sets it: capture on or off
    /// whatever `SUPERCOV_CAPTURE_VALUES` says.
    pub(crate) static CAPTURE_FOR_TEST: Cell<Option<bool>> = const { Cell::new(None) };
}

/// The environment variable that turns capture on, for the instrumenter and
/// for every process the tests start.
pub const CAPTURE_VALUES_VARIABLE: &str = "SUPERCOV_CAPTURE_VALUES";

/// `--capture-values`, set by the command for this process.
static CAPTURE_SWITCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turns capture on for this process, as `--capture-values` asks.
pub fn set_capture(on: bool) {
    CAPTURE_SWITCH.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether this run captures values: `--capture-values`, or
/// `SUPERCOV_CAPTURE_VALUES` is `1` or `true`.
pub fn capture_enabled() -> bool {
    if let Some(on) = CAPTURE_FOR_TEST.with(Cell::get) {
        return on;
    }
    CAPTURE_SWITCH.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var(CAPTURE_VALUES_VARIABLE)
            .is_ok_and(|value| matches!(value.trim(), "1" | "true"))
}

/// Globals the Lean library implements itself (`supercov-lean`'s
/// `LIBRARY_GLOBALS`): calls of these are answered there, never from a
/// recording, so they are not recorded.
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

/// Names a call through would change what the call means (`require` resolves
/// from its module, a direct `eval` sees the caller's scope) or that are no
/// value at all.
const NEVER_WRAPPED: &[&str] = &[
    "require",
    "eval",
    "Function",
    "define",
    "undefined",
    "NaN",
    "Infinity",
    "arguments",
    "module",
    "exports",
    "__dirname",
    "__filename",
    "__webpack_require__",
];

/// Constructors whose `new` is ordinary data, not a call outside the code.
const PLAIN_CONSTRUCTORS: &[&str] = &[
    "Map",
    "Set",
    "WeakMap",
    "WeakSet",
    "WeakRef",
    "Error",
    "TypeError",
    "RangeError",
    "SyntaxError",
    "ReferenceError",
    "EvalError",
    "URIError",
    "AggregateError",
    "Promise",
    "Array",
    "Object",
    "RegExp",
    "Proxy",
    "ArrayBuffer",
    "SharedArrayBuffer",
    "DataView",
    "Uint8Array",
    "Uint8ClampedArray",
    "Uint16Array",
    "Uint32Array",
    "Int8Array",
    "Int16Array",
    "Int32Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
    "String",
    "Number",
    "Boolean",
];

/// A function the run captures: its name, where it starts, what it is
/// exported as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Site {
    pub name: String,
    pub line: usize,
    pub export: Option<String>,
    pub asynchronous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Function,
    Constructor,
    /// An arrow, and whether it passes its lexical `this`.
    Arrow {
        this: bool,
    },
}

#[derive(Debug, Clone, Copy)]
struct Planned {
    index: usize,
    kind: Kind,
}

/// What capture changes in one file, found on the program as written.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub sites: Vec<Site>,
    functions: HashMap<SpanKey, Planned>,
    /// Each call or `new` of an import or a global, by its span: the name it
    /// is recorded under.
    calls: HashMap<SpanKey, String>,
    /// Each read of `process.env`, by the member's span.
    reads: HashMap<SpanKey, String>,
    /// Each import or global read as a value (`arr.map(readFileSync)`,
    /// `const log = console.log`): the name its calls are recorded under,
    /// which a function so read carries wherever it goes.
    values: HashMap<SpanKey, String>,
    /// Each call through a binding of the code's own that may hold such a
    /// function (`f(x)` with `f` a parameter or variable).
    dynamic: HashSet<SpanKey>,
    /// Each method call on a value of the code's own (`a.b(...)`), by the
    /// call's span: its callee as written, for the error a non-function
    /// raises. Recorded where the method is no function of the measured
    /// code's or the engine's, or the receiver is a host.
    invokes: HashMap<SpanKey, String>,
    /// Each property read off a value of the code's own (`a.b`), by the
    /// member's span: recorded where the value is a host.
    host_reads: HashSet<SpanKey>,
    /// Each class, by its span: the line it starts on.
    classes: HashMap<SpanKey, usize>,
    /// Every function with a body: each is marked as the measured code's.
    marked: bool,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
            && self.calls.is_empty()
            && self.reads.is_empty()
            && self.values.is_empty()
            && self.dynamic.is_empty()
            && self.invokes.is_empty()
            && self.host_reads.is_empty()
            && self.classes.is_empty()
            && !self.marked
    }
}

fn peeled<'r, 'a>(expression: &'r Expression<'a>) -> &'r Expression<'a> {
    match expression {
        Expression::ParenthesizedExpression(inner) => peeled(&inner.expression),
        Expression::TSAsExpression(inner) => peeled(&inner.expression),
        Expression::TSSatisfiesExpression(inner) => peeled(&inner.expression),
        Expression::TSNonNullExpression(inner) => peeled(&inner.expression),
        Expression::TSTypeAssertion(inner) => peeled(&inner.expression),
        _ => expression,
    }
}

/// The span of a function or arrow an expression is, as the planner keys it.
fn function_span(expression: &Expression<'_>) -> Option<Span> {
    match peeled(expression) {
        Expression::FunctionExpression(function) => Some(function.span),
        Expression::ArrowFunctionExpression(arrow) => Some(arrow.span),
        _ => None,
    }
}

fn property_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::PrivateIdentifier(private) => Some(format!("#{}", private.name)),
        _ => key.static_name().map(|name| name.to_string()),
    }
}

fn module_export_name(name: &ModuleExportName<'_>) -> String {
    match name {
        ModuleExportName::IdentifierName(name) => name.name.to_string(),
        ModuleExportName::IdentifierReference(name) => name.name.to_string(),
        ModuleExportName::StringLiteral(name) => name.value.to_string(),
    }
}

/// `a.b.c` as written, for a member chain of static names on an identifier.
fn dotted(expression: &Expression<'_>) -> Option<String> {
    match expression {
        Expression::Identifier(identifier) => Some(identifier.name.to_string()),
        Expression::StaticMemberExpression(member) if !member.optional => Some(format!(
            "{}.{}",
            dotted(&member.object)?,
            member.property.name
        )),
        _ => None,
    }
}

fn target_dotted(target: &AssignmentTarget<'_>) -> Option<String> {
    match target {
        AssignmentTarget::AssignmentTargetIdentifier(identifier) => {
            Some(identifier.name.to_string())
        }
        AssignmentTarget::StaticMemberExpression(member) => Some(format!(
            "{}.{}",
            dotted(&member.object)?,
            member.property.name
        )),
        _ => None,
    }
}

/// `require("m")` with `require` no binding of the file's.
fn required_module(expression: &Expression<'_>, scoping: &Scoping) -> Option<String> {
    let Expression::CallExpression(call) = peeled(expression) else {
        return None;
    };
    let Expression::Identifier(callee) = &call.callee else {
        return None;
    };
    if callee.name != "require" || symbol_of(callee, scoping).is_some() {
        return None;
    }
    match call.arguments.as_slice() {
        [Argument::StringLiteral(literal)] => Some(literal.value.to_string()),
        _ => None,
    }
}

fn symbol_of(identifier: &IdentifierReference<'_>, scoping: &Scoping) -> Option<SymbolId> {
    identifier
        .reference_id
        .get()
        .and_then(|reference| scoping.get_reference(reference).symbol_id())
}

struct Planner<'s> {
    source: &'s str,
    scoping: &'s Scoping,
    /// Each import's binding: the name its value is recorded under,
    /// `<specifier>#<local>`, as the Lean translator names it.
    imports: HashMap<SymbolId, String>,
    /// Top-level bindings by local name: what each is exported as.
    exports: HashMap<String, String>,
    /// Functions named by where they are bound: their name, the offset their
    /// line is taken from, and what they are exported as.
    names: HashMap<SpanKey, (String, u32, Option<String>)>,
    /// Classes named by the binding they are assigned to.
    class_names: HashMap<SpanKey, String>,
    /// Objects named by the binding they are assigned to.
    object_names: HashMap<SpanKey, String>,
    /// Constructors, and whether their class extends another.
    constructors: HashMap<SpanKey, bool>,
    /// Inside how many functions the walk is.
    function_depth: usize,
    /// Per enclosing non-arrow function: whether it is a derived class's
    /// constructor, where `this` cannot be read before `super()`.
    derived: Vec<bool>,
    /// Expressions that are no read of `process.env`'s member though they
    /// look it: a `delete` operand, a callee.
    not_reads: HashSet<SpanKey>,
    /// Expressions that are no value of their own: a callee, a member's
    /// object, a `typeof` or `delete` operand, a tag, a shorthand property.
    not_values: HashSet<SpanKey>,
    /// Bindings that hold a function or class the code defines.
    local_functions: HashSet<SymbolId>,
    /// Members that are no read of a host's property though they look it: a
    /// callee, a tag, a `delete` operand, a `new` callee.
    not_host_reads: HashSet<SpanKey>,
    /// Inside how many optional chains the walk is, where a wrapper would
    /// change what short-circuits.
    chain_depth: usize,
    plan: Plan,
}

impl<'s> Planner<'s> {
    fn line(&self, offset: u32) -> usize {
        self.source[..(offset as usize).min(self.source.len())]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1
    }

    fn name(&mut self, span: Span, name: String, at: u32, export: Option<String>) {
        self.names.entry(key(span)).or_insert((name, at, export));
    }

    fn collect_module(&mut self, program: &Program<'_>) {
        for statement in &program.body {
            match statement {
                Statement::ImportDeclaration(import) if !import.import_kind.is_type() => {
                    let specifier = import.source.value.to_string();
                    for item in import.specifiers.iter().flatten() {
                        let (local, type_only) = match item {
                            ImportDeclarationSpecifier::ImportSpecifier(item) => {
                                (&item.local, item.import_kind.is_type())
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(item) => {
                                (&item.local, false)
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(item) => {
                                (&item.local, false)
                            }
                        };
                        if type_only || specifier.starts_with('.') || specifier.starts_with('/') {
                            continue;
                        }
                        if let Some(symbol) = local.symbol_id.get() {
                            self.imports
                                .insert(symbol, format!("{specifier}#{}", local.name));
                        }
                    }
                }
                Statement::VariableDeclaration(declaration) => {
                    self.collect_requires(&declaration.declarations);
                }
                Statement::ExpressionStatement(statement) => {
                    let Expression::AssignmentExpression(assignment) = &statement.expression else {
                        continue;
                    };
                    let Some(target) = target_dotted(&assignment.left) else {
                        continue;
                    };
                    let exported = target
                        .strip_prefix("module.exports.")
                        .or_else(|| target.strip_prefix("exports."))
                        .filter(|name| !name.contains('.'));
                    match (peeled(&assignment.right), exported) {
                        (Expression::Identifier(identifier), Some(exported)) => {
                            self.exports
                                .insert(identifier.name.to_string(), exported.to_owned());
                        }
                        (Expression::ObjectExpression(object), None)
                            if target == "module.exports" =>
                        {
                            for property in &object.properties {
                                let ObjectPropertyKind::ObjectProperty(property) = property else {
                                    continue;
                                };
                                if let (false, Some(name), Expression::Identifier(identifier)) = (
                                    property.computed,
                                    property_name(&property.key),
                                    &property.value,
                                ) {
                                    self.exports.insert(identifier.name.to_string(), name);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Statement::ExportNamedDeclaration(export) => {
                    match &export.declaration {
                        Some(Declaration::FunctionDeclaration(function)) => {
                            if let Some(id) = &function.id {
                                self.exports
                                    .insert(id.name.to_string(), id.name.to_string());
                            }
                        }
                        Some(Declaration::ClassDeclaration(class)) => {
                            if let Some(id) = &class.id {
                                self.exports
                                    .insert(id.name.to_string(), id.name.to_string());
                            }
                        }
                        Some(Declaration::VariableDeclaration(declaration)) => {
                            self.collect_requires(&declaration.declarations);
                            for declarator in &declaration.declarations {
                                if let Some(id) = declarator.id.get_binding_identifier() {
                                    self.exports
                                        .insert(id.name.to_string(), id.name.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                    if export.source.is_none() && !export.export_kind.is_type() {
                        for specifier in &export.specifiers {
                            self.exports.insert(
                                module_export_name(&specifier.local),
                                module_export_name(&specifier.exported),
                            );
                        }
                    }
                }
                Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(function) => self.name(
                        function.span,
                        function
                            .id
                            .as_ref()
                            .map_or_else(|| "default".into(), |id| id.name.to_string()),
                        export.span.start,
                        Some("default".into()),
                    ),
                    ExportDefaultDeclarationKind::Identifier(identifier) => {
                        self.exports
                            .insert(identifier.name.to_string(), "default".into());
                    }
                    ExportDefaultDeclarationKind::ArrowFunctionExpression(arrow) => self.name(
                        arrow.span,
                        "default".into(),
                        export.span.start,
                        Some("default".into()),
                    ),
                    ExportDefaultDeclarationKind::FunctionExpression(function) => self.name(
                        function.span,
                        "default".into(),
                        export.span.start,
                        Some("default".into()),
                    ),
                    _ => {}
                },
                _ => {}
            }
        }
        // Top-level functions and their bindings, exported or not.
        for statement in &program.body {
            let declaration = match statement {
                Statement::ExportNamedDeclaration(export) => export.declaration.as_ref(),
                Statement::FunctionDeclaration(_) | Statement::VariableDeclaration(_) => {
                    statement.as_declaration()
                }
                _ => None,
            };
            match declaration {
                Some(Declaration::FunctionDeclaration(function)) => {
                    if let Some(id) = &function.id {
                        let export = self.exports.get(id.name.as_str()).cloned();
                        self.name(
                            function.span,
                            id.name.to_string(),
                            statement.span().start,
                            export,
                        );
                    }
                }
                Some(Declaration::VariableDeclaration(declaration)) => {
                    for declarator in &declaration.declarations {
                        let (Some(id), Some(init)) =
                            (declarator.id.get_binding_identifier(), &declarator.init)
                        else {
                            continue;
                        };
                        if let Some(span) = function_span(init) {
                            let export = self.exports.get(id.name.as_str()).cloned();
                            self.name(span, id.name.to_string(), statement.span().start, export);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_requires(&mut self, declarators: &[VariableDeclarator<'_>]) {
        for declarator in declarators {
            let Some(module) = declarator
                .init
                .as_ref()
                .and_then(|init| required_module(init, self.scoping))
            else {
                continue;
            };
            if module.starts_with('.') || module.starts_with('/') {
                continue;
            }
            for binding in declarator.id.get_binding_identifiers() {
                if let Some(symbol) = binding.symbol_id.get() {
                    self.imports
                        .insert(symbol, format!("{module}#{}", binding.name));
                }
            }
        }
    }

    /// The name a call of `callee` is recorded under, where it is an import
    /// or a global and no call the library answers itself.
    fn callee_name(&self, callee: &Expression<'_>, construct: bool) -> Option<String> {
        let mut path = Vec::new();
        let mut current = callee;
        let root = loop {
            match current {
                Expression::Identifier(identifier) => break identifier,
                Expression::StaticMemberExpression(member) if !member.optional => {
                    path.push(member.property.name.as_str());
                    current = &member.object;
                }
                _ => return None,
            }
        };
        path.reverse();
        let rest = path
            .iter()
            .map(|part| format!(".{part}"))
            .collect::<String>();
        match symbol_of(root, self.scoping) {
            Some(symbol) => self
                .imports
                .get(&symbol)
                .map(|import| format!("{import}{rest}")),
            None => {
                let name = format!("{}{rest}", root.name);
                if NEVER_WRAPPED.contains(&root.name.as_str())
                    || LIBRARY_GLOBALS.contains(&name.as_str())
                    || (construct && PLAIN_CONSTRUCTORS.contains(&name.as_str()))
                    || (root.name == "process" && path.first() == Some(&"env"))
                {
                    return None;
                }
                Some(format!("global:{name}"))
            }
        }
    }

    /// `process.env.X` or `process.env[x]`, with `process` a global.
    fn env_read(&self, expression: &Expression<'_>) -> Option<String> {
        let (object, name) = match expression {
            Expression::StaticMemberExpression(member) if !member.optional => (
                &member.object,
                format!("global:process.env.{}", member.property.name),
            ),
            Expression::ComputedMemberExpression(member) if !member.optional => {
                (&member.object, "global:process.env".to_owned())
            }
            _ => return None,
        };
        let Expression::StaticMemberExpression(env) = object else {
            return None;
        };
        let Expression::Identifier(process) = &env.object else {
            return None;
        };
        (env.property.name == "env"
            && !env.optional
            && process.name == "process"
            && symbol_of(process, self.scoping).is_none())
        .then_some(name)
    }

    /// Whether a member chain starts at an import, a global or `arguments`:
    /// what is read off those is named, or the engine's.
    fn rooted_outside(&self, expression: &Expression<'_>) -> bool {
        match peeled(expression) {
            Expression::Identifier(identifier) => match symbol_of(identifier, self.scoping) {
                Some(symbol) => self.imports.contains_key(&symbol),
                None => true,
            },
            Expression::StaticMemberExpression(member) => self.rooted_outside(&member.object),
            Expression::ComputedMemberExpression(member) => self.rooted_outside(&member.object),
            Expression::MetaProperty(_) | Expression::Super(_) => true,
            _ => false,
        }
    }

    /// A method call on a value of the code's own, its callee as written.
    fn invoke(&self, call: &CallExpression<'_>) -> Option<String> {
        if self.function_depth == 0 || self.chain_depth > 0 || call.optional {
            return None;
        }
        let object = match &call.callee {
            Expression::StaticMemberExpression(member) if !member.optional => &member.object,
            Expression::ComputedMemberExpression(member)
                if !member.optional
                    && matches!(
                        member.expression,
                        Expression::Identifier(_)
                            | Expression::StringLiteral(_)
                            | Expression::NumericLiteral(_)
                    ) =>
            {
                &member.object
            }
            _ => return None,
        };
        if self.rooted_outside(object) {
            return None;
        }
        let span = call.callee.span();
        let text = self
            .source
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default();
        let label = if text.len() > 120 || text.contains('\n') {
            "expression".to_owned()
        } else {
            text.to_owned()
        };
        Some(label)
    }

    /// A property read off a value of the code's own.
    fn host_read(&self, expression: &Expression<'_>) -> bool {
        if self.function_depth == 0
            || self.chain_depth > 0
            || self.not_host_reads.contains(&key(expression.span()))
        {
            return false;
        }
        let object = match expression {
            Expression::StaticMemberExpression(member) if !member.optional => &member.object,
            Expression::ComputedMemberExpression(member) if !member.optional => &member.object,
            _ => return false,
        };
        !matches!(peeled(object), Expression::ThisExpression(_)) && !self.rooted_outside(object)
    }

    fn capture(&mut self, span: Span, kind: Kind, asynchronous: bool, own_name: Option<String>) {
        let named = self
            .names
            .get(&key(span))
            .cloned()
            .or_else(|| own_name.map(|name| (name, span.start, None)));
        let Some((name, at, export)) = named else {
            return;
        };
        let index = self.plan.sites.len();
        self.plan.sites.push(Site {
            name,
            line: self.line(at),
            export,
            asynchronous,
        });
        self.plan
            .functions
            .insert(key(span), Planned { index, kind });
    }
}

/// Whether an arrow's body reads `this` (its own, as an arrow has none).
fn uses_this(arrow: &ArrowFunctionExpression<'_>) -> bool {
    struct This(bool);
    impl<'a> Visit<'a> for This {
        fn visit_function(&mut self, _: &Function<'a>, _: ScopeFlags) {}
        fn visit_class(&mut self, _: &Class<'a>) {}
        fn visit_this_expression(&mut self, _: &oxc_ast::ast::ThisExpression) {
            self.0 = true;
        }
    }
    let mut this = This(false);
    this.visit_function_body(&arrow.body);
    this.0
}

impl<'a> Visit<'a> for Planner<'_> {
    fn visit_variable_declarator(&mut self, declarator: &VariableDeclarator<'a>) {
        if let (Some(id), Some(init)) = (declarator.id.get_binding_identifier(), &declarator.init) {
            match peeled(init) {
                Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_) => {
                    let span = function_span(init).expect("a function");
                    self.name(span, id.name.to_string(), declarator.span.start, None);
                }
                Expression::ClassExpression(class) => {
                    self.class_names
                        .insert(key(class.span), id.name.to_string());
                }
                Expression::ObjectExpression(object) => {
                    self.object_names
                        .insert(key(object.span), id.name.to_string());
                }
                _ => {}
            }
        }
        walk::walk_variable_declarator(self, declarator);
    }

    fn visit_assignment_expression(&mut self, assignment: &AssignmentExpression<'a>) {
        if let Some(target) = target_dotted(&assignment.left) {
            let exported = target
                .strip_prefix("module.exports.")
                .or_else(|| target.strip_prefix("exports."))
                .filter(|name| !name.contains('.'));
            match peeled(&assignment.right) {
                Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_) => {
                    let span = function_span(&assignment.right).expect("a function");
                    let name = exported.map_or(target.clone(), str::to_owned);
                    self.name(
                        span,
                        name,
                        assignment.span.start,
                        exported.map(str::to_owned),
                    );
                }
                Expression::ClassExpression(class) => {
                    self.class_names.insert(key(class.span), target.clone());
                }
                Expression::ObjectExpression(object) => {
                    self.object_names.insert(key(object.span), target.clone());
                }
                _ => {}
            }
        }
        walk::walk_assignment_expression(self, assignment);
    }

    fn visit_object_expression(&mut self, object: &ObjectExpression<'a>) {
        let owner = self.object_names.get(&key(object.span)).cloned();
        let exports_object = owner.as_deref() == Some("module.exports");
        for property in &object.properties {
            let ObjectPropertyKind::ObjectProperty(property) = property else {
                continue;
            };
            if property.computed {
                continue;
            }
            let Some(name) = property_name(&property.key) else {
                continue;
            };
            if let Some(span) = function_span(&property.value) {
                let (full, export) = match &owner {
                    Some(_) if exports_object => (name.clone(), Some(name.clone())),
                    Some(owner) => (format!("{owner}.{name}"), None),
                    None => (name.clone(), None),
                };
                self.name(span, full, property.span.start, export);
            }
        }
        walk::walk_object_expression(self, object);
    }

    fn visit_class(&mut self, class: &Class<'a>) {
        if !class.declare {
            self.plan
                .classes
                .insert(key(class.span), self.line(class.span.start));
        }
        let name = class
            .id
            .as_ref()
            .map(|id| id.name.to_string())
            .or_else(|| self.class_names.get(&key(class.span)).cloned());
        if let Some(class_name) = name {
            let derived = class.super_class.is_some();
            for element in &class.body.body {
                match element {
                    ClassElement::MethodDefinition(method) if !method.computed => {
                        let Some(member) = property_name(&method.key) else {
                            continue;
                        };
                        let separator = if method.r#static { "." } else { "#" };
                        let full = match method.kind {
                            MethodDefinitionKind::Constructor => {
                                self.constructors.insert(key(method.value.span), derived);
                                format!("{class_name}#constructor")
                            }
                            MethodDefinitionKind::Get => {
                                format!("{class_name}{separator}get {member}")
                            }
                            MethodDefinitionKind::Set => {
                                format!("{class_name}{separator}set {member}")
                            }
                            MethodDefinitionKind::Method => {
                                format!("{class_name}{separator}{member}")
                            }
                        };
                        self.name(method.value.span, full, method.span.start, None);
                    }
                    ClassElement::PropertyDefinition(property) if !property.computed => {
                        let (Some(member), Some(value)) =
                            (property_name(&property.key), &property.value)
                        else {
                            continue;
                        };
                        if let Some(span) = function_span(value) {
                            let separator = if property.r#static { "." } else { "#" };
                            self.name(
                                span,
                                format!("{class_name}{separator}{member}"),
                                property.span.start,
                                None,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        walk::walk_class(self, class);
    }

    fn visit_function(&mut self, function: &Function<'a>, flags: ScopeFlags) {
        let derived = self.constructors.get(&key(function.span)).copied();
        if function.body.is_some()
            && !function.generator
            && !function.declare
            && derived != Some(true)
        {
            let kind = if derived.is_some() {
                Kind::Constructor
            } else {
                Kind::Function
            };
            self.capture(
                function.span,
                kind,
                function.r#async,
                function.id.as_ref().map(|id| id.name.to_string()),
            );
        }
        if function.body.is_some() {
            self.plan.marked = true;
        }
        let chains = std::mem::take(&mut self.chain_depth);
        self.function_depth += 1;
        self.derived.push(derived == Some(true));
        walk::walk_function(self, function, flags);
        self.derived.pop();
        self.function_depth -= 1;
        self.chain_depth = chains;
    }

    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        // An arrow in a derived constructor may run before `super()`, when
        // reading `this` would throw.
        let this = uses_this(arrow) && self.derived.last() != Some(&true);
        self.capture(arrow.span, Kind::Arrow { this }, arrow.r#async, None);
        self.plan.marked = true;
        let chains = std::mem::take(&mut self.chain_depth);
        self.function_depth += 1;
        walk::walk_arrow_function_expression(self, arrow);
        self.function_depth -= 1;
        self.chain_depth = chains;
    }

    fn visit_chain_expression(&mut self, chain: &oxc_ast::ast::ChainExpression<'a>) {
        self.chain_depth += 1;
        walk::walk_chain_expression(self, chain);
        self.chain_depth -= 1;
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        self.not_host_reads.insert(key(call.callee.span()));
        self.not_host_reads.insert(key(peeled(&call.callee).span()));
        self.not_reads.insert(key(call.callee.span()));
        self.not_values.insert(key(call.callee.span()));
        self.not_values.insert(key(peeled(&call.callee).span()));
        if self.function_depth > 0
            && !call.optional
            && let Expression::Identifier(callee) = peeled(&call.callee)
            && let Some(symbol) = symbol_of(callee, self.scoping)
            && !self.imports.contains_key(&symbol)
            && !self.local_functions.contains(&symbol)
        {
            let flags = self.scoping.symbol_flags(symbol);
            if !flags.is_function() && !flags.is_class() {
                self.plan.dynamic.insert(key(call.span));
            }
        }
        if self.function_depth > 0
            && !call.optional
            && let Some(name) = self.callee_name(&call.callee, false)
        {
            self.plan.calls.insert(key(call.span), name);
        } else if let Some(label) = self.invoke(call) {
            self.plan.invokes.insert(key(call.span), label);
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_new_expression(&mut self, call: &NewExpression<'a>) {
        self.not_host_reads.insert(key(call.callee.span()));
        self.not_host_reads.insert(key(peeled(&call.callee).span()));
        self.not_values.insert(key(call.callee.span()));
        self.not_values.insert(key(peeled(&call.callee).span()));
        if self.function_depth > 0
            && let Some(name) = self.callee_name(&call.callee, true)
        {
            // As the translator names a construction: `new:global:URL`.
            self.plan
                .calls
                .insert(key(call.span), format!("new:{name}"));
        }
        walk::walk_new_expression(self, call);
    }

    fn visit_unary_expression(&mut self, unary: &UnaryExpression<'a>) {
        if unary.operator == UnaryOperator::Delete {
            self.not_host_reads.insert(key(unary.argument.span()));
            self.not_host_reads
                .insert(key(peeled(&unary.argument).span()));
            self.not_reads.insert(key(unary.argument.span()));
        }
        // `typeof undeclared` is no error, and a read of it would be.
        if matches!(
            unary.operator,
            UnaryOperator::Delete | UnaryOperator::Typeof
        ) {
            self.not_values.insert(key(unary.argument.span()));
            self.not_values.insert(key(peeled(&unary.argument).span()));
        }
        walk::walk_unary_expression(self, unary);
    }

    fn visit_static_member_expression(
        &mut self,
        member: &oxc_ast::ast::StaticMemberExpression<'a>,
    ) {
        self.not_values.insert(key(member.object.span()));
        walk::walk_static_member_expression(self, member);
    }

    fn visit_computed_member_expression(
        &mut self,
        member: &oxc_ast::ast::ComputedMemberExpression<'a>,
    ) {
        self.not_values.insert(key(member.object.span()));
        walk::walk_computed_member_expression(self, member);
    }

    fn visit_private_field_expression(
        &mut self,
        member: &oxc_ast::ast::PrivateFieldExpression<'a>,
    ) {
        self.not_values.insert(key(member.object.span()));
        walk::walk_private_field_expression(self, member);
    }

    fn visit_tagged_template_expression(
        &mut self,
        tagged: &oxc_ast::ast::TaggedTemplateExpression<'a>,
    ) {
        self.not_values.insert(key(tagged.tag.span()));
        self.not_host_reads.insert(key(tagged.tag.span()));
        self.not_host_reads.insert(key(peeled(&tagged.tag).span()));
        walk::walk_tagged_template_expression(self, tagged);
    }

    fn visit_object_property(&mut self, property: &oxc_ast::ast::ObjectProperty<'a>) {
        if property.shorthand {
            self.not_values.insert(key(property.value.span()));
        }
        walk::walk_object_property(self, property);
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        let span = key(expression.span());
        if self.host_read(expression) {
            self.plan.host_reads.insert(span);
        }
        if self.function_depth > 0
            && !self.not_reads.contains(&span)
            && let Some(name) = self.env_read(expression)
        {
            self.plan.reads.insert(span, name);
        } else if self.function_depth > 0
            && !self.not_values.contains(&span)
            && matches!(
                expression,
                Expression::Identifier(_) | Expression::StaticMemberExpression(_)
            )
            && let Some(name) = self.callee_name(expression, false)
        {
            self.plan.values.insert(span, name);
        }
        walk::walk_expression(self, expression);
    }
}

/// Every binding a function, arrow or class is assigned to where it is
/// declared: a call through one is a call of the code's own.
fn local_functions(program: &Program<'_>) -> HashSet<SymbolId> {
    #[derive(Default)]
    struct Bound(HashSet<SymbolId>);
    impl<'a> Visit<'a> for Bound {
        fn visit_variable_declarator(&mut self, declarator: &VariableDeclarator<'a>) {
            if let (Some(id), Some(init)) =
                (declarator.id.get_binding_identifier(), &declarator.init)
                && matches!(
                    peeled(init),
                    Expression::FunctionExpression(_)
                        | Expression::ArrowFunctionExpression(_)
                        | Expression::ClassExpression(_)
                )
                && let Some(symbol) = id.symbol_id.get()
            {
                self.0.insert(symbol);
            }
            walk::walk_variable_declarator(self, declarator);
        }
    }
    let mut bound = Bound::default();
    bound.visit_program(program);
    bound.0
}

/// The plan for one file, made on the program as written.
pub(crate) fn plan(program: &Program<'_>, source: &str) -> Plan {
    let scoping = SemanticBuilder::new()
        .build(program)
        .semantic
        .into_scoping();
    let mut planner = Planner {
        source,
        scoping: &scoping,
        imports: HashMap::default(),
        exports: HashMap::default(),
        names: HashMap::default(),
        class_names: HashMap::default(),
        object_names: HashMap::default(),
        constructors: HashMap::default(),
        function_depth: 0,
        derived: Vec::new(),
        not_reads: HashSet::default(),
        not_values: HashSet::default(),
        local_functions: local_functions(program),
        not_host_reads: HashSet::default(),
        chain_depth: 0,
        plan: Plan::default(),
    };
    planner.collect_module(program);
    planner.visit_program(program);
    planner.plan
}

/// The local names the capture code binds, made unique in the file.
pub(crate) struct Names {
    pub frame: String,
    pub file: String,
    pub enter: String,
    pub call: String,
    pub method: String,
    pub construct: String,
    pub read: String,
    pub value: String,
    pub dynamic: String,
    pub invoke: String,
    pub get: String,
    /// The module's temporary holding a method call's receiver.
    pub receiver: String,
}

/// The site table a file registers: each function's name, line, export and
/// whether it is async.
pub(crate) fn site_table(plan: &Plan) -> serde_json::Value {
    serde_json::Value::Array(
        plan.sites
            .iter()
            .map(|site| {
                serde_json::json!([
                    site.name,
                    site.line,
                    site.export,
                    u8::from(site.asynchronous)
                ])
            })
            .collect(),
    )
}

/// Which of the runtime's helpers the file now calls.
#[derive(Debug, Default)]
pub(crate) struct Used {
    pub enter: bool,
    pub call: bool,
    pub method: bool,
    pub construct: bool,
    pub read: bool,
    pub value: bool,
    pub dynamic: bool,
    pub invoke: bool,
    pub get: bool,
}

pub(crate) struct Applier<'a, 'p> {
    pub ast: AstBuilder<'a>,
    pub plan: &'p Plan,
    pub skipped: &'p HashSet<SpanKey>,
    pub names: &'p Names,
    pub used: Used,
    /// The file as registered, which each class's mark names.
    pub file: &'p str,
}

impl<'a> Applier<'a, '_> {
    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn string(&self, value: &str) -> Expression<'a> {
        self.ast
            .expression_string_literal(Span::default(), self.ast.str(value), None)
    }

    fn call(&self, callee: Expression<'a>, arguments: Vec<Argument<'a>>) -> Expression<'a> {
        self.ast.expression_call(
            Span::default(),
            callee,
            NONE,
            self.ast.vec_from_iter(arguments),
            false,
        )
    }

    fn frame_call(&self, method: &str, arguments: Vec<Argument<'a>>) -> Expression<'a> {
        let callee = Expression::from(
            self.ast.member_expression_static(
                Span::default(),
                self.identifier(&self.names.frame),
                self.ast
                    .identifier_name(Span::default(), self.ast.ident(method)),
                false,
            ),
        );
        self.call(callee, arguments)
    }

    fn void_zero(&self) -> Expression<'a> {
        self.ast.expression_unary(
            Span::default(),
            UnaryOperator::Void,
            self.ast
                .expression_numeric_literal(Span::default(), 0.0, None, NumberBase::Decimal),
        )
    }

    /// `name(callee, ...arguments)` for an import or global's call.
    fn effect(&mut self, expression: &mut Expression<'a>) {
        let span = key(expression.span());
        // An import or global read as a value: the same value, named.
        if let Some(name) = self.plan.values.get(&span)
            && matches!(
                expression,
                Expression::Identifier(_) | Expression::StaticMemberExpression(_)
            )
            && dotted(expression).is_some()
        {
            self.used.value = true;
            let name = self.string(name);
            let value = expression.take_in(self.ast.allocator);
            *expression = self.call(
                self.identifier(&self.names.value),
                vec![Argument::from(name), Argument::from(value)],
            );
            return;
        }
        // A call through a binding of the code's own: recorded where what it
        // holds is a function an import or global gave.
        if self.plan.dynamic.contains(&span)
            && let Expression::CallExpression(call) = expression
            && !call.optional
            && matches!(peeled(&call.callee), Expression::Identifier(_))
        {
            self.used.dynamic = true;
            let arguments = call.arguments.take_in(self.ast.allocator);
            let callee = call.callee.take_in(self.ast.allocator);
            let mut all = self.ast.vec_with_capacity(arguments.len() + 1);
            all.push(Argument::from(callee));
            all.extend(arguments);
            *expression = self.ast.expression_call(
                Span::default(),
                self.identifier(&self.names.dynamic),
                NONE,
                all,
                false,
            );
            return;
        }
        if let Some(label) = self.plan.invokes.get(&span)
            && let Expression::CallExpression(call) = expression
        {
            self.invoke(call, label);
            return;
        }
        if self.plan.host_reads.contains(&span) {
            let (object, property) = match expression {
                Expression::StaticMemberExpression(member) => (
                    member.object.take_in(self.ast.allocator),
                    self.string(&member.property.name),
                ),
                Expression::ComputedMemberExpression(member) => (
                    member.object.take_in(self.ast.allocator),
                    member.expression.take_in(self.ast.allocator),
                ),
                _ => return,
            };
            self.used.get = true;
            *expression = self.call(
                self.identifier(&self.names.get),
                vec![Argument::from(object), Argument::from(property)],
            );
            return;
        }
        match expression {
            Expression::CallExpression(call)
                if !call.optional && dotted(&call.callee).is_some() =>
            {
                let Some(name) = self.plan.calls.get(&span) else {
                    return;
                };
                let name = self.string(name);
                let arguments = call.arguments.take_in(self.ast.allocator);
                let callee = call.callee.take_in(self.ast.allocator);
                *expression = match callee {
                    Expression::StaticMemberExpression(member) => {
                        self.used.method = true;
                        let member = member.unbox();
                        // The method is read off its receiver before the
                        // arguments are evaluated, as it was.
                        let bound = self.call(
                            self.identifier(&self.names.method),
                            vec![
                                Argument::from(name),
                                Argument::from(member.object),
                                Argument::from(self.string(&member.property.name)),
                            ],
                        );
                        self.ast
                            .expression_call(Span::default(), bound, NONE, arguments, false)
                    }
                    callee => {
                        self.used.call = true;
                        let mut all = self.ast.vec_with_capacity(arguments.len() + 2);
                        all.push(Argument::from(name));
                        all.push(Argument::from(callee));
                        all.extend(arguments);
                        self.ast.expression_call(
                            Span::default(),
                            self.identifier(&self.names.call),
                            NONE,
                            all,
                            false,
                        )
                    }
                };
            }
            Expression::NewExpression(construct) if dotted(&construct.callee).is_some() => {
                let Some(name) = self.plan.calls.get(&span) else {
                    return;
                };
                self.used.construct = true;
                let name = self.string(name);
                let arguments = construct.arguments.take_in(self.ast.allocator);
                let callee = construct.callee.take_in(self.ast.allocator);
                let mut all = self.ast.vec_with_capacity(arguments.len() + 2);
                all.push(Argument::from(name));
                all.push(Argument::from(callee));
                all.extend(arguments);
                *expression = self.ast.expression_call(
                    Span::default(),
                    self.identifier(&self.names.construct),
                    NONE,
                    all,
                    false,
                );
            }
            Expression::StaticMemberExpression(member)
                if !member.optional && dotted(&member.object).as_deref() == Some("process.env") =>
            {
                let Some(name) = self.plan.reads.get(&span) else {
                    return;
                };
                self.used.read = true;
                let name = self.string(name);
                let property = self.string(&member.property.name);
                let object = member.object.take_in(self.ast.allocator);
                *expression = self.call(
                    self.identifier(&self.names.read),
                    vec![
                        Argument::from(name),
                        Argument::from(object),
                        Argument::from(property),
                    ],
                );
            }
            Expression::ComputedMemberExpression(member)
                if !member.optional && dotted(&member.object).as_deref() == Some("process.env") =>
            {
                let Some(name) = self.plan.reads.get(&span) else {
                    return;
                };
                self.used.read = true;
                let name = self.string(name);
                let object = member.object.take_in(self.ast.allocator);
                let property = member.expression.take_in(self.ast.allocator);
                *expression = self.call(
                    self.identifier(&self.names.read),
                    vec![
                        Argument::from(name),
                        Argument::from(object),
                        Argument::from(property),
                    ],
                );
            }
            _ => {}
        }
    }

    /// `r.k(...)` as `invoke((T = r), "k", T.k, (T = void 0, "r.k"), ...)`:
    /// the receiver and then the method read before the arguments, as the
    /// call reads them (the temporary is read back before any argument can
    /// set it again, and emptied after).
    fn invoke(&mut self, call: &mut oxc_allocator::Box<'a, CallExpression<'a>>, label: &str) {
        use oxc_allocator::CloneIn;
        let ast = self.ast;
        let temporary = || {
            ast.simple_assignment_target_assignment_target_identifier(
                Span::default(),
                ast.ident(&self.names.receiver),
            )
        };
        let (object, key, method) = match &mut call.callee {
            Expression::StaticMemberExpression(member) => {
                let name = member.property.name.as_str().to_owned();
                let object = member.object.take_in(ast.allocator);
                let method = Expression::from(ast.member_expression_static(
                    Span::default(),
                    self.identifier(&self.names.receiver),
                    ast.identifier_name(Span::default(), ast.ident(&name)),
                    false,
                ));
                (object, self.string(&name), method)
            }
            Expression::ComputedMemberExpression(member) => {
                let object = member.object.take_in(ast.allocator);
                let key = member.expression.take_in(ast.allocator);
                let method = Expression::from(ast.member_expression_computed(
                    Span::default(),
                    self.identifier(&self.names.receiver),
                    key.clone_in(ast.allocator),
                    false,
                ));
                (object, key, method)
            }
            _ => return,
        };
        self.used.invoke = true;
        let receiver = ast.expression_assignment(
            Span::default(),
            oxc_syntax::operator::AssignmentOperator::Assign,
            AssignmentTarget::from(temporary()),
            object,
        );
        let arguments = call.arguments.take_in(ast.allocator);
        let mut all = ast.vec_with_capacity(arguments.len() + 4);
        all.push(Argument::from(
            ast.expression_parenthesized(Span::default(), receiver),
        ));
        all.push(Argument::from(key));
        all.push(Argument::from(method));
        // Emptied once the method is read: a receiver the temporary held on
        // to would outlive the program's last reference to it.
        let cleared = ast.expression_assignment(
            Span::default(),
            oxc_syntax::operator::AssignmentOperator::Assign,
            AssignmentTarget::from(temporary()),
            self.void_zero(),
        );
        all.push(Argument::from(ast.expression_sequence(
            Span::default(),
            ast.vec_from_array([cleared, self.string(label)]),
        )));
        all.extend(arguments);
        call.callee = self.identifier(&self.names.invoke);
        call.arguments = all;
    }

    /// The mark that says a function is the measured code's: a directive
    /// the runtime finds in the function's source text.
    fn mark(&self, body: &mut FunctionBody<'a>) {
        let ast = self.ast;
        body.directives.push(ast.directive(
            Span::default(),
            ast.string_literal(Span::default(), ast.str("__scvfp"), None),
            ast.str("__scvfp"),
        ));
    }

    /// Wraps a planned function's body; `params` and `arrow` say how its
    /// arguments are passed.
    fn wrap(
        &mut self,
        planned: Planned,
        asynchronous: bool,
        params: &mut FormalParameters<'a>,
        body: &mut FunctionBody<'a>,
    ) {
        let (this, arguments, prologue) = match planned.kind {
            Kind::Function | Kind::Constructor => {
                if binds_arguments(params, body) {
                    return;
                }
                (
                    self.ast.expression_this(Span::default()),
                    self.identifier("arguments"),
                    Vec::new(),
                )
            }
            Kind::Arrow { this } => {
                let Some((arguments, prologue)) = self.arrow_arguments(params, body) else {
                    return;
                };
                let this = if this {
                    self.ast.expression_this(Span::default())
                } else {
                    self.void_zero()
                };
                (this, arguments, prologue)
            }
        };
        self.used.enter = true;
        OwnRewriter {
            ast: self.ast,
            frame: &self.names.frame,
            asynchronous,
        }
        .visit_function_body(body);
        let ast = self.ast;
        let enter = self.call(
            self.identifier(&self.names.enter),
            vec![
                Argument::from(self.identifier(&self.names.file)),
                Argument::from(ast.expression_numeric_literal(
                    Span::default(),
                    planned.index as f64,
                    None,
                    NumberBase::Decimal,
                )),
                Argument::from(this),
                Argument::from(arguments),
            ],
        );
        let declaration = Statement::VariableDeclaration(ast.alloc_variable_declaration(
            Span::default(),
            VariableDeclarationKind::Const,
            ast.vec1(ast.variable_declarator(
                Span::default(),
                VariableDeclarationKind::Const,
                ast.binding_pattern_binding_identifier(
                    Span::default(),
                    ast.ident(&self.names.frame),
                ),
                NONE,
                Some(enter),
                false,
            )),
            false,
        ));
        let mut inner = ast.vec_from_iter(prologue);
        inner.extend(body.statements.take_in(ast.allocator));
        let error = format!("{}e", self.names.frame);
        let catch_body = ast.vec_from_array([
            ast.statement_expression(
                Span::default(),
                self.frame_call("t", vec![Argument::from(self.identifier(&error))]),
            ),
            ast.statement_throw(Span::default(), self.identifier(&error)),
        ]);
        let handler = ast.catch_clause(
            Span::default(),
            Some(ast.catch_parameter(
                Span::default(),
                ast.binding_pattern_binding_identifier(Span::default(), ast.ident(&error)),
                NONE,
            )),
            ast.block_statement(Span::default(), catch_body),
        );
        let fallback = if planned.kind == Kind::Constructor {
            vec![Argument::from(ast.expression_this(Span::default()))]
        } else {
            Vec::new()
        };
        let finalizer = ast.block_statement(
            Span::default(),
            ast.vec1(ast.statement_expression(Span::default(), self.frame_call("x", fallback))),
        );
        let wrapped = ast.statement_try(
            Span::default(),
            ast.block_statement(Span::default(), inner),
            Some(handler),
            Some(finalizer),
        );
        body.statements = ast.vec_from_array([declaration, wrapped]);
    }

    /// An arrow's arguments as an array of its parameters, and the bindings
    /// the renamed ones need first in its body; nothing where renaming one
    /// could clash with a name the body declares.
    fn arrow_arguments(
        &self,
        params: &mut FormalParameters<'a>,
        body: &FunctionBody<'a>,
    ) -> Option<(Expression<'a>, Vec<Statement<'a>>)> {
        let ast = self.ast;
        let simple =
            |pattern: &BindingPattern<'_>| matches!(pattern, BindingPattern::BindingIdentifier(_));
        let renames = params
            .items
            .iter()
            .any(|item| !simple(&item.pattern) || item.initializer.is_some())
            || params
                .rest
                .as_ref()
                .is_some_and(|rest| !simple(&rest.rest.argument));
        if renames {
            let mut used = ParameterNames::default();
            used.visit_formal_parameters(params);
            let declared = declared_names(body);
            if used
                .0
                .iter()
                .any(|name| declared.contains(name) || name.starts_with(&self.names.frame))
            {
                return None;
            }
        }
        let mut elements = ast.vec();
        let mut prologue = Vec::new();
        for (position, item) in params.items.iter_mut().enumerate() {
            if simple(&item.pattern) && item.initializer.is_none() {
                let name = item.pattern.get_binding_identifier().expect("simple").name;
                elements.push(ArrayExpressionElement::from(self.identifier(&name)));
                continue;
            }
            let renamed = format!("{}a{position}", self.names.frame);
            let pattern = std::mem::replace(
                &mut item.pattern,
                ast.binding_pattern_binding_identifier(Span::default(), ast.ident(&renamed)),
            );
            let value = match item.initializer.take() {
                // `(p = D)` stays a parameter with a default, so the
                // function's length is what it was.
                Some(default) => {
                    item.initializer = Some(ast.alloc(self.void_zero()));
                    ast.expression_conditional(
                        Span::default(),
                        ast.expression_binary(
                            Span::default(),
                            self.identifier(&renamed),
                            BinaryOperator::StrictEquality,
                            self.void_zero(),
                        ),
                        default.unbox(),
                        self.identifier(&renamed),
                    )
                }
                None => self.identifier(&renamed),
            };
            elements.push(ArrayExpressionElement::from(self.identifier(&renamed)));
            prologue.push(let_binding(ast, pattern, value));
        }
        if let Some(rest) = params.rest.as_mut() {
            let argument = &mut rest.rest.argument;
            let name = if simple(argument) {
                argument
                    .get_binding_identifier()
                    .expect("simple")
                    .name
                    .to_string()
            } else {
                let renamed = format!("{}r", self.names.frame);
                let pattern = std::mem::replace(
                    argument,
                    ast.binding_pattern_binding_identifier(Span::default(), ast.ident(&renamed)),
                );
                prologue.push(let_binding(ast, pattern, self.identifier(&renamed)));
                renamed
            };
            elements.push(
                ast.array_expression_element_spread_element(
                    Span::default(),
                    self.identifier(&name),
                ),
            );
        }
        Some((ast.expression_array(Span::default(), elements), prologue))
    }
}

fn let_binding<'a>(
    ast: AstBuilder<'a>,
    pattern: BindingPattern<'a>,
    value: Expression<'a>,
) -> Statement<'a> {
    Statement::VariableDeclaration(ast.alloc_variable_declaration(
        Span::default(),
        VariableDeclarationKind::Let,
        ast.vec1(ast.variable_declarator(
            Span::default(),
            VariableDeclarationKind::Let,
            pattern,
            NONE,
            Some(value),
            false,
        )),
        false,
    ))
}

/// Every name a parameter list binds or reads.
#[derive(Default)]
struct ParameterNames(Vec<String>);

impl<'a> Visit<'a> for ParameterNames {
    fn visit_binding_identifier(&mut self, identifier: &oxc_ast::ast::BindingIdentifier<'a>) {
        self.0.push(identifier.name.to_string());
    }
    fn visit_identifier_reference(&mut self, identifier: &IdentifierReference<'a>) {
        self.0.push(identifier.name.to_string());
    }
}

/// Every name a body binds outside its nested functions: an over-count
/// (block-scoped names included) that only ever leaves an arrow uncaptured.
fn declared_names(body: &FunctionBody<'_>) -> HashSet<String> {
    #[derive(Default)]
    struct Declared(HashSet<String>);
    impl<'a> Visit<'a> for Declared {
        fn visit_binding_identifier(&mut self, identifier: &oxc_ast::ast::BindingIdentifier<'a>) {
            self.0.insert(identifier.name.to_string());
        }
        fn visit_function(&mut self, function: &Function<'a>, _: ScopeFlags) {
            if let Some(id) = &function.id {
                self.0.insert(id.name.to_string());
            }
        }
        fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}
        fn visit_class(&mut self, class: &Class<'a>) {
            if let Some(id) = &class.id {
                self.0.insert(id.name.to_string());
            }
        }
    }
    let mut declared = Declared::default();
    declared.visit_function_body(body);
    declared.0
}

/// Whether `arguments` names something of the function's own.
fn binds_arguments(params: &FormalParameters<'_>, body: &FunctionBody<'_>) -> bool {
    let mut names = ParameterNames::default();
    names.visit_formal_parameters(params);
    names.0.iter().any(|name| name == "arguments") || declared_names(body).contains("arguments")
}

/// The function's own returns, awaits and handlers, never a nested
/// function's.
struct OwnRewriter<'a, 'n> {
    ast: AstBuilder<'a>,
    frame: &'n str,
    asynchronous: bool,
}

impl<'a> OwnRewriter<'a, '_> {
    fn frame_call(&self, method: &str, argument: Option<Expression<'a>>) -> Expression<'a> {
        let callee = Expression::from(
            self.ast.member_expression_static(
                Span::default(),
                self.ast
                    .expression_identifier(Span::default(), self.ast.ident(self.frame)),
                self.ast
                    .identifier_name(Span::default(), self.ast.ident(method)),
                false,
            ),
        );
        self.ast.expression_call(
            Span::default(),
            callee,
            NONE,
            self.ast.vec_from_iter(argument.map(Argument::from)),
            false,
        )
    }

    fn resume(&self, argument: Option<Expression<'a>>, method: &str) -> Statement<'a> {
        self.ast
            .statement_expression(Span::default(), self.frame_call(method, argument))
    }
}

impl<'a> VisitMut<'a> for OwnRewriter<'a, '_> {
    fn visit_function(&mut self, _: &mut Function<'a>, _: ScopeFlags) {}
    fn visit_arrow_function_expression(&mut self, _: &mut ArrowFunctionExpression<'a>) {}

    fn visit_return_statement(&mut self, statement: &mut ReturnStatement<'a>) {
        walk_mut::walk_return_statement(self, statement);
        let argument = statement.argument.take();
        statement.argument = Some(self.frame_call("r", argument));
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        walk_mut::walk_expression(self, expression);
        if !self.asynchronous {
            return;
        }
        if let Expression::AwaitExpression(await_expression) = expression {
            let argument = await_expression.argument.take_in(self.ast.allocator);
            let suspended = self.frame_call("su", Some(argument));
            let awaited = self.ast.expression_await(Span::default(), suspended);
            *expression = self.frame_call("re", Some(awaited));
        }
    }

    fn visit_catch_clause(&mut self, clause: &mut CatchClause<'a>) {
        walk_mut::walk_catch_clause(self, clause);
        if !self.asynchronous {
            return;
        }
        // Where a rejected await lands: the function runs again, and the
        // reason is what the awaited call gave.
        let reason = clause
            .param
            .as_ref()
            .and_then(|param| match &param.pattern {
                BindingPattern::BindingIdentifier(identifier) => Some(identifier.name),
                _ => None,
            });
        let statement = match reason {
            Some(name) => self.resume(
                Some(
                    self.ast
                        .expression_identifier(Span::default(), self.ast.ident(&name)),
                ),
                "rj",
            ),
            None => self.resume(None, "re"),
        };
        clause.body.body.insert(0, statement);
    }

    fn visit_try_statement(&mut self, statement: &mut TryStatement<'a>) {
        walk_mut::walk_try_statement(self, statement);
        if self.asynchronous
            && let Some(finalizer) = statement.finalizer.as_mut()
        {
            finalizer.body.insert(0, self.resume(None, "re"));
        }
    }

    fn visit_for_of_statement(&mut self, statement: &mut ForOfStatement<'a>) {
        walk_mut::walk_for_of_statement(self, statement);
        if !(self.asynchronous && statement.r#await) {
            return;
        }
        let resume = self.resume(None, "re");
        match &mut statement.body {
            Statement::BlockStatement(block) => block.body.insert(0, resume),
            body => {
                let original = body.take_in(self.ast.allocator);
                *body = self
                    .ast
                    .statement_block(Span::default(), self.ast.vec_from_array([resume, original]));
            }
        }
    }
}

impl<'a> VisitMut<'a> for Applier<'a, '_> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self.skipped.contains(&key(function.span)) {
            return;
        }
        walk_mut::walk_function(self, function, flags);
        if let Some(body) = function.body.as_mut() {
            self.mark(body);
        }
        let Some(planned) = self.plan.functions.get(&key(function.span)).copied() else {
            return;
        };
        if function.generator {
            return;
        }
        let asynchronous = function.r#async;
        if let Some(body) = function.body.as_mut() {
            self.wrap(planned, asynchronous, &mut function.params, body);
        }
    }

    fn visit_arrow_function_expression(&mut self, arrow: &mut ArrowFunctionExpression<'a>) {
        if self.skipped.contains(&key(arrow.span)) {
            return;
        }
        walk_mut::walk_arrow_function_expression(self, arrow);
        // An expression body becomes a return of it, so it can be marked.
        if arrow.expression {
            if let [Statement::ExpressionStatement(statement)] =
                arrow.body.statements.as_mut_slice()
            {
                let expression = statement.expression.take_in(self.ast.allocator);
                arrow.body.statements.clear();
                arrow
                    .body
                    .statements
                    .push(self.ast.statement_return(Span::default(), Some(expression)));
                arrow.expression = false;
            } else {
                return;
            }
        }
        self.mark(&mut arrow.body);
        let Some(planned) = self.plan.functions.get(&key(arrow.span)).copied() else {
            return;
        };
        let asynchronous = arrow.r#async;
        self.wrap(planned, asynchronous, &mut arrow.params, &mut arrow.body);
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        walk_mut::walk_expression(self, expression);
        self.effect(expression);
    }

    fn visit_class(&mut self, class: &mut Class<'a>) {
        walk_mut::walk_class(self, class);
        let Some(line) = self.plan.classes.get(&key(class.span)).copied() else {
            return;
        };
        // `static { "__scvfp:class:<line>:<file>"; }`, first in the body: the
        // class's source text says where it is defined.
        let file = self
            .file
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || b"._~/-".contains(&byte) {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect::<String>();
        let mark = format!("__scvfp:class:{line}:{file}");
        let statement = self
            .ast
            .statement_expression(Span::default(), self.string(&mark));
        class.body.body.insert(
            0,
            self.ast
                .class_element_static_block(Span::default(), self.ast.vec1(statement)),
        );
    }
}

/// `const file = captureFile("src/a.ts", [[name, line, export, async], ...])`.
pub(crate) fn registration<'a>(
    ast: AstBuilder<'a>,
    kind: VariableDeclarationKind,
    names: &Names,
    register: &str,
    file: &str,
    table: Expression<'a>,
) -> Statement<'a> {
    let call = ast.expression_call(
        Span::default(),
        ast.expression_identifier(Span::default(), ast.ident(register)),
        NONE,
        ast.vec_from_array([
            Argument::from(ast.expression_string_literal(Span::default(), ast.str(file), None)),
            Argument::from(table),
        ]),
        false,
    );
    Statement::VariableDeclaration(ast.alloc_variable_declaration(
        Span::default(),
        kind,
        ast.vec1(ast.variable_declarator(
            Span::default(),
            kind,
            ast.binding_pattern_binding_identifier(Span::default(), ast.ident(&names.file)),
            NONE,
            Some(call),
            false,
        )),
        false,
    ))
}

/// Where a run keeps its records, in its evidence:
/// `server/values/<writer>.values`, or `server/shard-<n>/values/...` in a
/// merged run.
fn holds_values(path: &str) -> bool {
    path.starts_with("server/") && path.ends_with(".values") && path.contains("values/")
}

fn holds_results(path: &str) -> bool {
    path == "mcdc.json"
        || path.ends_with("/mcdc.json")
        || path == "mcdc.jsonl"
        || path.ends_with(".mcdc.jsonl")
}

/// Each test's time, from the run's results: its id and when it ran.
fn test_windows(evidence: &std::path::Path) -> Result<Vec<(String, i64, i64)>, String> {
    let mut windows = Vec::new();
    crate::evidence_archive::read_archive_each(evidence, holds_results, |entry| {
        let text = String::from_utf8_lossy(&entry.contents);
        let results = if entry.path.ends_with(".jsonl") {
            text.lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .collect::<Vec<_>>()
        } else {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Array(results)) => results,
                Ok(result) => vec![result],
                Err(_) => Vec::new(),
            }
        };
        for result in results {
            if result["role"].as_str() == Some("background") {
                continue;
            }
            let Some(id) = result["testId"].as_str() else {
                continue;
            };
            let span = result["span"]
                .as_array()
                .and_then(|span| Some((span.first()?.as_i64()?, span.get(1)?.as_i64()?)));
            let phases = result["phases"].as_array().map(|phases| {
                let starts = phases
                    .iter()
                    .filter_map(|phase| phase["startedAtMs"].as_i64());
                let ends = phases.iter().filter_map(|phase| {
                    phase["endedAtMs"]
                        .as_i64()
                        .or_else(|| phase["startedAtMs"].as_i64())
                });
                (starts.min(), ends.max())
            });
            let window = span.or(match phases {
                Some((Some(start), Some(end))) => Some((start, end)),
                _ => None,
            });
            if let Some((start, end)) = window {
                windows.push((id.to_owned(), start, end));
            }
        }
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    Ok(windows)
}

/// The records a run made with `--capture-values`, one JSON object per line,
/// each written once. A record made outside any test's scope -- in a process
/// the test started with no word of which test it was -- is credited to the
/// one test running at that moment, if exactly one was; else its test is
/// `null`. `None` where the run captured nothing.
pub fn recorded_values(evidence: &std::path::Path) -> Result<Option<Vec<String>>, String> {
    let mut lines = Vec::new();
    let mut files = 0usize;
    crate::evidence_archive::read_archive_each(evidence, holds_values, |entry| {
        files += 1;
        // A writer stopped mid-line leaves a torn last line: it is no
        // record, and is dropped.
        for line in String::from_utf8_lossy(&entry.contents).lines() {
            if serde_json::from_str::<serde::de::IgnoredAny>(line).is_ok() {
                lines.push(line.to_owned());
            }
        }
        Ok(())
    })
    .map_err(|error| error.to_string())?;
    if files == 0 {
        return Ok(None);
    }
    const UNSCOPED: &str = ",\"test\":null,\"at\":";
    if lines.iter().any(|line| line.contains(UNSCOPED)) {
        let windows = test_windows(evidence)?;
        for line in &mut lines {
            let Some(start) = line.find(UNSCOPED) else {
                continue;
            };
            let digits = start + UNSCOPED.len();
            let end = line[digits..]
                .find(|c: char| !c.is_ascii_digit())
                .map_or(line.len(), |offset| digits + offset);
            let Ok(at) = line[digits..end].parse::<i64>() else {
                continue;
            };
            let mut running = windows
                .iter()
                .filter(|(_, from, to)| *from <= at && at <= *to)
                .map(|(id, _, _)| id.as_str())
                .collect::<Vec<_>>();
            running.dedup();
            let test = match running.as_slice() {
                [only] => serde_json::to_string(only).expect("a string serializes"),
                _ => "null".to_owned(),
            };
            line.replace_range(start..end, &format!(",\"test\":{test}"));
        }
    }
    let mut seen = HashSet::default();
    lines.retain(|line| seen.insert(line.clone()));
    Ok(Some(numbered_environments(lines)))
}

const ENVIRONMENT: &str = "{\"v\":1,\"kind\":\"environment\",\"env\":";
const RECORD_ENVIRONMENT: &str = "{\"v\":1,\"env\":";

/// The `"env":"<id>"` string a line starts with, its range in the line.
fn environment_id(line: &str, prefix: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix(prefix)?.strip_prefix('"')?;
    let end = rest.find('"')?;
    let start = prefix.len();
    Some((start, start + end + 2))
}

/// Each distinct environment first, numbered from 0 in the order the run
/// met them, and each call record naming its environment by that number
/// (`null` where its process wrote none).
fn numbered_environments(lines: Vec<String>) -> Vec<String> {
    let mut numbers: HashMap<String, usize> = HashMap::default();
    let mut environments = Vec::new();
    let mut records = Vec::with_capacity(lines.len());
    for mut line in lines {
        if let Some((start, end)) = environment_id(&line, ENVIRONMENT) {
            let id = line[start..end].to_owned();
            if numbers.contains_key(&id) {
                continue;
            }
            let number = environments.len();
            numbers.insert(id, number);
            line.replace_range(start..end, &number.to_string());
            environments.push(line);
        } else {
            records.push(line);
        }
    }
    for line in &mut records {
        if let Some((start, end)) = environment_id(line, RECORD_ENVIRONMENT) {
            let number = numbers
                .get(&line[start..end])
                .map_or("null".to_owned(), ToString::to_string);
            line.replace_range(start..end, &number);
        }
    }
    environments.extend(records);
    environments
}
