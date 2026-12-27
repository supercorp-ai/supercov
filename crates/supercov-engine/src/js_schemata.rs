//! Strong mode: every listed mutant written into the program behind a
//! switch (mutant schemata, Untch 1992), as StrykerJS 10.1.1 writes them.
//!
//! A file's mutants are the ones `js_mutants::enumerate` lists, in its
//! order, and a mutant is switched on by its index in that list. The file
//! reads a record from the runtime once (`const __supercovStrong =
//! strongSlot("src/a.ts", {})`) and each switch reads the record's `a`, the
//! active index, every time it is evaluated, so the active mutant can change
//! while a process runs:
//!
//! - an expression: `(__supercovStrong.a === 17 ? (__supercovStrong.h(),
//!   <replacement>) : __supercovStrong.a === 18 ? ... : <original>)`;
//! - a statement: `if (__supercovStrong.a === 19) { __supercovStrong.h();
//!   <replacement> } else { <original> }`, and the same inside a function
//!   body or a `case` for their statements.
//!
//! `h()` counts the active mutant's evaluations and throws the runtime's
//! timeout error past its limit. With no mutant active every switch takes
//! the original.
//!
//! # Types
//!
//! A switched TypeScript file is `@ts-nocheck`, but the types its exports
//! are inferred to have are what every other file in the program sees, and
//! a mutant's code is inferred along with the original's: on supergateway,
//! `const wholeList = (request, result) => ...` switched to `() => undefined`
//! was inferred to return `boolean | undefined | unknown`, and `tsc` failed
//! in two files that called it, in every job of a pass whose command builds.
//! So in TypeScript a switch gives the checker the original's types alone,
//! with nothing changed at run time:
//!
//! - an expression's replacement is `never`: `(... ? ((h(), <replacement>)
//!   as never) : <original>)`, and `never | T` is `T`;
//! - the record is declared `{ a: number; h(): never }`, so the code after
//!   `h();` in a statement's branch is unreachable to the checker, and a
//!   branch that falls through where the original returns adds no
//!   `undefined` to the function's return type;
//! - in a statement's branch, what the function's own `return` and `yield`
//!   give is `as never` (a bare `return;` gives `undefined as never`), as the
//!   checker reads a `return` it knows cannot be reached for the type too.
//!
//! # Placement
//!
//! StrykerJS's placers decide where a mutant's switch goes: the mutated node
//! itself where an expression placer, a statement placer or a `case` placer
//! can wrap it, or else its nearest ancestor that can be wrapped, with the
//! mutant applied to a copy of that ancestor. Their rules are kept: no
//! switch on an object literal's key, on a link of a call or member chain,
//! on a template's tag, on `delete`'s operand or an assignment's target.
//! Where wrapping would change the program, Supercov does not wrap where
//! StrykerJS would, and goes on up instead: a declaration (`let`, `const`,
//! a function or class declaration, an import or export), the body of a
//! label, a `case` that declares something lexically, a property's key
//! written without brackets, and any place that is not an expression slot
//! (an assignment target, a JSX child). A mutant with no such ancestor, or
//! one in code the instrumenter keeps as written (a function whose source
//! the program reads, a `with` body), is listed as not placeable, with the
//! reason, and gets no switch.
//!
//! A copy of an ancestor holds the switches StrykerJS's copy holds: those
//! placed before the mutated node was reached, which end before it starts.
//! The others are taken out of the copy again.
//!
//! An anonymous function or class wrapped where it would be named by its
//! place (`const f = () => 1`) keeps its name: it is written as
//! `({ "f": <it> })["f"]`, which names it the same.
//!
//! # Static mutants
//!
//! A mutant is static (StrykerJS's notion) when its switch is evaluated
//! while the module loads: no function, and no instance field's
//! initializer, is around it.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use oxc_allocator::{Address, Allocator, CloneIn, GetAddress, TakeIn};
use oxc_ast::{
    AstBuilder, AstKind, NONE,
    ast::{
        Argument, AssignmentOperator, AssignmentTarget, BinaryOperator, BindingPattern,
        ChainElement, Expression, FormalParameterKind, FunctionBody, LogicalOperator, PropertyKey,
        PropertyKind, Statement, SwitchCase, TemplateElementValue, TemplateLiteral, UnaryOperator,
        UpdateOperator, VariableDeclarationKind,
    },
};
use oxc_ast_visit::{Visit, VisitMut, walk, walk_mut};
use oxc_span::{GetSpan, Span};
use oxc_syntax::number::NumberBase;

use crate::js_mutants::LedgerMutant;

/// Why a listed mutant has no switch.
pub(crate) const NO_PLACEABLE_ANCESTOR: &str = "no-placeable-ancestor";
pub(crate) const FUNCTION_SOURCE: &str = "function-source";
pub(crate) const WITH_STATEMENT: &str = "with-statement";
pub(crate) const NODE_NOT_FOUND: &str = "node-not-found";
pub(crate) const NEXT_SEGMENT_CONFIG: &str = "next-segment-config";
pub(crate) const NEXT_LITERAL_ARGUMENT: &str = "next-literal-argument";
pub(crate) const NEXT_RUNTIME_CONDITION: &str = "next-runtime-condition";
pub(crate) const MODULE_PATH_ARGUMENT: &str = "module-path-argument";

/// Whether `read` is `process.env.NEXT_RUNTIME`, which Next.js replaces
/// with the runtime's name as it builds each runtime's bundle.
fn reads_next_runtime(read: &oxc_ast::ast::StaticMemberExpression<'_>) -> bool {
    read.property.name == "NEXT_RUNTIME"
        && matches!(
            read.object.get_inner_expression(),
            Expression::StaticMemberExpression(env)
                if env.property.name == "env"
                    && matches!(env.object.get_inner_expression(), Expression::Identifier(process) if process.name == "process")
        )
}

/// Whether `expression` is `process.env.NEXT_RUNTIME`.
fn is_next_runtime(expression: &Expression<'_>) -> bool {
    matches!(expression.get_inner_expression(), Expression::StaticMemberExpression(read) if reads_next_runtime(read))
}

/// The spans of the tests of `process.env.NEXT_RUNTIME` in a program (a
/// comparison with it, or the read alone), which Next.js decides as it
/// builds: `if (process.env.NEXT_RUNTIME === "nodejs") { await import(...) }`
/// keeps a Node.js-only module out of the edge bundle, the branch dropped
/// there. A switch in or around such a test is code the build cannot decide:
/// the edge bundle takes in the Node.js-only module, and the build fails (a
/// Turbopack internal error on a `node:http` import, on a Next.js 16 app's
/// instrumentation). Such a switch is not placed (`next-runtime-condition`).
#[derive(Default)]
struct NextRuntimeTests {
    spans: Vec<Span>,
    /// Every function's span: a switch on a function whose body holds such
    /// a test keeps the test as written in the function it keeps.
    functions: Vec<Span>,
}

impl NextRuntimeTests {
    /// Whether a switch on the expression at `span` would make a test of the
    /// runtime one the build cannot decide: the switch is in the test, or
    /// around it with no function between them.
    fn unsettled_by(&self, span: Span) -> bool {
        self.spans.iter().any(|test| {
            let overlaps = test.start < span.end && span.start < test.end;
            let around = span.start <= test.start && test.end <= span.end;
            let behind_function = self.functions.iter().any(|function| {
                span.start <= function.start
                    && function.end <= span.end
                    && function.start <= test.start
                    && test.end <= function.end
            });
            overlaps && !(around && behind_function)
        })
    }
}

impl<'a> Visit<'a> for NextRuntimeTests {
    fn visit_function(
        &mut self,
        function: &oxc_ast::ast::Function<'a>,
        flags: oxc_syntax::scope::ScopeFlags,
    ) {
        self.functions.push(function.span);
        walk::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(
        &mut self,
        arrow: &oxc_ast::ast::ArrowFunctionExpression<'a>,
    ) {
        self.functions.push(arrow.span);
        walk::walk_arrow_function_expression(self, arrow);
    }

    fn visit_binary_expression(&mut self, expression: &oxc_ast::ast::BinaryExpression<'a>) {
        if is_next_runtime(&expression.left) || is_next_runtime(&expression.right) {
            self.spans.push(expression.span);
        }
        walk::walk_binary_expression(self, expression);
    }

    fn visit_static_member_expression(
        &mut self,
        expression: &oxc_ast::ast::StaticMemberExpression<'a>,
    ) {
        if reads_next_runtime(expression) {
            self.spans.push(expression.span);
        }
        walk::walk_static_member_expression(self, expression);
    }
}

/// The modules whose calls Next.js compiles from their arguments as written:
/// a `next/font` loader (`Inter({ subsets: ["latin"] })`) and `next/dynamic`
/// (`dynamic(() => import("./a"), { ssr: false })`). A switch in such an
/// argument is code where the build wants a literal, and it refuses the
/// file ("Font loader values must be explicitly written literals", "next/dynamic
/// options must be an object literal"), so a strong pass's whole build fails.
/// Their arguments stay as written, and the mutants in them are listed as
/// unplaceable, as the segment config's are.
fn next_literal_module(source: &str) -> bool {
    source == "next/dynamic" || source.starts_with("next/font/")
}

/// Whether `callee` is `require` (CommonJS's, or a bundler's in its place).
fn is_require(callee: &Expression<'_>) -> bool {
    matches!(callee.get_inner_expression(), Expression::Identifier(identifier) if identifier.name == "require")
}

/// The names `program` imports from a module whose calls Next.js compiles
/// from their arguments as written.
fn next_literal_callees(program: &oxc_ast::ast::Program<'_>) -> HashSet<String> {
    program
        .body
        .iter()
        .filter_map(|statement| match statement {
            Statement::ImportDeclaration(declaration)
                if next_literal_module(declaration.source.value.as_str()) =>
            {
                declaration.specifiers.as_ref()
            }
            _ => None,
        })
        .flatten()
        .map(|specifier| specifier.local().name.to_string())
        .collect()
}

/// The exports Next.js reads from a route's source without running it (its
/// route segment config, and a middleware's or a Pages API route's
/// `config`): a switch there is code where Next.js wants a literal, and the
/// build refuses it ("needs to be a static string"). StrykerJS has no
/// ignorer for them; the strong pass leaves their values as written and
/// reports their mutants unplaceable.
const NEXT_SEGMENT_EXPORTS: &[&str] = &[
    "dynamic",
    "dynamicParams",
    "revalidate",
    "fetchCache",
    "runtime",
    "preferredRegion",
    "maxDuration",
    "experimental_ppr",
];

/// The static exports Next.js reads from `file`: the segment config in
/// any file (a route's, or one a route re-exports from), and `config`
/// where Next.js reads it, in middleware or a proxy and under `pages/`.
pub(crate) fn next_static_exports(file: &str) -> Vec<&'static str> {
    let mut names = NEXT_SEGMENT_EXPORTS.to_vec();
    let stem = file
        .rsplit('/')
        .next()
        .and_then(|name| name.split('.').next())
        .unwrap_or("");
    if matches!(stem, "middleware" | "proxy")
        || file.starts_with("pages/")
        || file.contains("/pages/")
    {
        names.push("config");
    }
    names
}

/// What strong mode says of one listed mutant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StrongMutant {
    /// Evaluated while the module loads.
    pub is_static: bool,
    /// Why it has no switch, when it has none.
    pub unplaceable: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaceKind {
    Expression,
    Statement,
    FunctionBody,
    SwitchCase,
}

/// The node a switch goes on: an expression or a statement by its address,
/// a function body or a `case` by its span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PlaceKey {
    Node(Address),
    Body(u32, u32),
    Case(u32, u32),
}

#[derive(Debug, Clone)]
struct Placement {
    key: PlaceKey,
    /// The mutant's switch is on the mutated node itself.
    itself: bool,
    /// The name an anonymous function or class has from its place.
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct MutantPlan {
    placement: Result<Placement, &'static str>,
    is_static: bool,
}

/// The kind of node a mutant is on, as far as telling nodes with one span
/// apart needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Binary,
    Logical,
    Assignment,
    Update,
    Unary,
    BooleanLiteral,
    StringLiteral,
    RegExp,
    Template,
    Call,
    New,
    StaticMember,
    ComputedMember,
    PrivateField,
    Arrow,
    Object,
    Array,
    OtherExpression,
    ForWithoutTest,
    ExpressionStatement,
    Throw,
    Block,
    FunctionBody,
    SwitchCase,
    Other,
}

impl NodeKind {
    fn is_expression(self) -> bool {
        !matches!(
            self,
            NodeKind::ForWithoutTest
                | NodeKind::ExpressionStatement
                | NodeKind::Throw
                | NodeKind::Block
                | NodeKind::FunctionBody
                | NodeKind::SwitchCase
                | NodeKind::Other
        )
    }
}

/// Whether a mutant of `mutant`'s mutator and descriptor is on a node of
/// `kind`.
fn accepts(mutant: &LedgerMutant, kind: NodeKind) -> bool {
    let descriptor = mutant.replacement.as_str();
    match mutant.mutator {
        "ArithmeticOperator" | "EqualityOperator" => kind == NodeKind::Binary,
        "LogicalOperator" => kind == NodeKind::Logical,
        "AssignmentOperator" => kind == NodeKind::Assignment,
        "UpdateOperator" => kind == NodeKind::Update,
        "UnaryOperator" => kind == NodeKind::Unary,
        "BooleanLiteral" => matches!(kind, NodeKind::BooleanLiteral | NodeKind::Unary),
        "ConditionalExpression" => {
            if descriptor == "empty" {
                kind == NodeKind::SwitchCase
            } else {
                kind == NodeKind::ForWithoutTest || kind.is_expression()
            }
        }
        "StringLiteral" => matches!(kind, NodeKind::StringLiteral | NodeKind::Template),
        "Regex" => matches!(kind, NodeKind::RegExp | NodeKind::StringLiteral),
        "MethodExpression" => kind == NodeKind::Call,
        "OptionalChaining" => match descriptor {
            "()" => kind == NodeKind::Call,
            "[]" => kind == NodeKind::ComputedMember,
            _ if descriptor.starts_with(".#") => kind == NodeKind::PrivateField,
            _ => kind == NodeKind::StaticMember,
        },
        "ArrowFunction" => kind == NodeKind::Arrow,
        "BlockStatement" => matches!(kind, NodeKind::Block | NodeKind::FunctionBody),
        "ObjectLiteral" => kind == NodeKind::Object,
        "ArrayDeclaration" => {
            if descriptor.starts_with('[') {
                kind == NodeKind::Array
            } else if descriptor.starts_with("new") {
                kind == NodeKind::New
            } else {
                kind == NodeKind::Call
            }
        }
        "CallExpression" => matches!(kind, NodeKind::ExpressionStatement | NodeKind::Throw),
        _ => false,
    }
}

fn ast_kind(kind: &AstKind<'_>) -> NodeKind {
    match kind {
        AstKind::BinaryExpression(_) => NodeKind::Binary,
        AstKind::LogicalExpression(_) => NodeKind::Logical,
        AstKind::AssignmentExpression(_) => NodeKind::Assignment,
        AstKind::UpdateExpression(_) => NodeKind::Update,
        AstKind::UnaryExpression(_) => NodeKind::Unary,
        AstKind::BooleanLiteral(_) => NodeKind::BooleanLiteral,
        AstKind::StringLiteral(_) => NodeKind::StringLiteral,
        AstKind::RegExpLiteral(_) => NodeKind::RegExp,
        AstKind::TemplateLiteral(_) => NodeKind::Template,
        AstKind::CallExpression(_) => NodeKind::Call,
        AstKind::NewExpression(_) => NodeKind::New,
        AstKind::StaticMemberExpression(_) => NodeKind::StaticMember,
        AstKind::ComputedMemberExpression(_) => NodeKind::ComputedMember,
        AstKind::PrivateFieldExpression(_) => NodeKind::PrivateField,
        AstKind::ArrowFunctionExpression(_) => NodeKind::Arrow,
        AstKind::ObjectExpression(_) => NodeKind::Object,
        AstKind::ArrayExpression(_) => NodeKind::Array,
        AstKind::NullLiteral(_)
        | AstKind::NumericLiteral(_)
        | AstKind::BigIntLiteral(_)
        | AstKind::IdentifierReference(_)
        | AstKind::MetaProperty(_)
        | AstKind::ThisExpression(_)
        | AstKind::AwaitExpression(_)
        | AstKind::ConditionalExpression(_)
        | AstKind::ImportExpression(_)
        | AstKind::SequenceExpression(_)
        | AstKind::TaggedTemplateExpression(_)
        | AstKind::YieldExpression(_)
        | AstKind::PrivateInExpression(_)
        | AstKind::JSXElement(_)
        | AstKind::JSXFragment(_)
        | AstKind::TSAsExpression(_)
        | AstKind::TSSatisfiesExpression(_)
        | AstKind::TSTypeAssertion(_)
        | AstKind::TSNonNullExpression(_)
        | AstKind::TSInstantiationExpression(_) => NodeKind::OtherExpression,
        AstKind::ForStatement(statement) if statement.test.is_none() => NodeKind::ForWithoutTest,
        AstKind::ExpressionStatement(_) => NodeKind::ExpressionStatement,
        AstKind::ThrowStatement(_) => NodeKind::Throw,
        AstKind::BlockStatement(_) => NodeKind::Block,
        AstKind::FunctionBody(_) => NodeKind::FunctionBody,
        AstKind::SwitchCase(_) => NodeKind::SwitchCase,
        _ => NodeKind::Other,
    }
}

fn expression_kind(expression: &Expression<'_>) -> NodeKind {
    match expression {
        Expression::BinaryExpression(_) => NodeKind::Binary,
        Expression::LogicalExpression(_) => NodeKind::Logical,
        Expression::AssignmentExpression(_) => NodeKind::Assignment,
        Expression::UpdateExpression(_) => NodeKind::Update,
        Expression::UnaryExpression(_) => NodeKind::Unary,
        Expression::BooleanLiteral(_) => NodeKind::BooleanLiteral,
        Expression::StringLiteral(_) => NodeKind::StringLiteral,
        Expression::RegExpLiteral(_) => NodeKind::RegExp,
        Expression::TemplateLiteral(_) => NodeKind::Template,
        Expression::CallExpression(_) => NodeKind::Call,
        Expression::NewExpression(_) => NodeKind::New,
        Expression::StaticMemberExpression(_) => NodeKind::StaticMember,
        Expression::ComputedMemberExpression(_) => NodeKind::ComputedMember,
        Expression::PrivateFieldExpression(_) => NodeKind::PrivateField,
        Expression::ArrowFunctionExpression(_) => NodeKind::Arrow,
        Expression::ObjectExpression(_) => NodeKind::Object,
        Expression::ArrayExpression(_) => NodeKind::Array,
        Expression::ParenthesizedExpression(_)
        | Expression::ChainExpression(_)
        | Expression::FunctionExpression(_)
        | Expression::ClassExpression(_)
        | Expression::Super(_) => NodeKind::Other,
        _ => NodeKind::OtherExpression,
    }
}

/// The node kind of a chain's last link.
fn chain_kind(element: &ChainElement<'_>) -> NodeKind {
    match element {
        ChainElement::CallExpression(_) => NodeKind::Call,
        ChainElement::TSNonNullExpression(_) => NodeKind::OtherExpression,
        ChainElement::StaticMemberExpression(_) => NodeKind::StaticMember,
        ChainElement::ComputedMemberExpression(_) => NodeKind::ComputedMember,
        ChainElement::PrivateFieldExpression(_) => NodeKind::PrivateField,
    }
}

fn statement_kind(statement: &Statement<'_>) -> NodeKind {
    match statement {
        Statement::ForStatement(statement) if statement.test.is_none() => NodeKind::ForWithoutTest,
        Statement::ExpressionStatement(_) => NodeKind::ExpressionStatement,
        Statement::ThrowStatement(_) => NodeKind::Throw,
        Statement::BlockStatement(_) => NodeKind::Block,
        _ => NodeKind::Other,
    }
}

// ---- planning ---------------------------------------------------------

/// Every expression and statement slot of the program, by the address of
/// the node in it: only a node in a slot can be swapped for a switch.
#[derive(Default)]
struct Slots {
    expressions: HashSet<Address>,
    statements: HashSet<Address>,
}

impl<'a> Visit<'a> for Slots {
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        self.expressions.insert(expression.address());
        walk::walk_expression(self, expression);
    }

    fn visit_statement(&mut self, statement: &Statement<'a>) {
        self.statements.insert(statement.address());
        walk::walk_statement(self, statement);
    }

    /// A method's or an accessor's function in an object literal is no
    /// expression to Babel (it is the `ObjectMethod` itself), and printing a
    /// switch in its place would write a plain property instead.
    fn visit_object_property(&mut self, property: &oxc_ast::ast::ObjectProperty<'a>) {
        walk::walk_object_property(self, property);
        if property.method || property.kind != PropertyKind::Init {
            self.expressions.remove(&property.value.address());
        }
    }
}

struct Planner<'p, 'a> {
    source: &'p str,
    mutants: &'p [LedgerMutant],
    pending: HashMap<(u32, u32), Vec<usize>>,
    slots: Slots,
    /// Functions the instrumenter keeps as written, by span.
    kept: &'p HashSet<(u32, u32)>,
    /// Exported names whose values Next.js reads without running them.
    static_exports: &'p [&'static str],
    /// The local names of `next/font` loaders and `next/dynamic`, and of a
    /// namespace import of either.
    literal_callees: &'p HashSet<String>,
    /// The tests of `process.env.NEXT_RUNTIME` Next.js decides as it builds.
    runtime_tests: &'p NextRuntimeTests,
    stack: Vec<AstKind<'a>>,
    plans: Vec<Option<MutantPlan>>,
}

impl<'a> Planner<'_, 'a> {
    fn concise_body(&self, index: usize) -> bool {
        index > 0
            && matches!(self.stack[index - 1], AstKind::ArrowFunctionExpression(arrow) if arrow.expression)
    }

    /// Nodes Babel has none for: parentheses, a chain wrapper, and an
    /// arrow's concise body.
    fn transparent(&self, index: usize) -> bool {
        match self.stack[index] {
            AstKind::ParenthesizedExpression(_)
            | AstKind::ChainExpression(_)
            | AstKind::FormalParameters(_) => true,
            AstKind::FunctionBody(_) => self.concise_body(index),
            // A statement has the program, at least, around it.
            AstKind::ExpressionStatement(_) => self.concise_body(index - 1),
            _ => false,
        }
    }

    fn babel_parent(&self, index: usize) -> Option<usize> {
        (0..index)
            .rev()
            .find(|candidate| !self.transparent(*candidate))
    }

    /// The node at `index`, as an expression's slot sees it: a chain's last
    /// link is in the slot of the chain.
    fn slot_address(&self, index: usize) -> Address {
        if index > 0 && matches!(self.stack[index - 1], AstKind::ChainExpression(_)) {
            self.stack[index - 1].address()
        } else {
            self.stack[index].address()
        }
    }

    fn placeable(&self, index: usize) -> Option<PlaceKind> {
        let kind = self.stack[index];
        match kind {
            AstKind::ParenthesizedExpression(_) | AstKind::ChainExpression(_) => return None,
            AstKind::FunctionBody(_) => {
                return (!self.concise_body(index)).then_some(PlaceKind::FunctionBody);
            }
            AstKind::SwitchCase(case) => {
                let lexical = case.consequent.iter().any(|statement| {
                    matches!(
                        statement,
                        Statement::VariableDeclaration(declaration)
                            if declaration.kind != VariableDeclarationKind::Var
                    ) || matches!(
                        statement,
                        Statement::FunctionDeclaration(_) | Statement::ClassDeclaration(_)
                    )
                });
                return (!lexical).then_some(PlaceKind::SwitchCase);
            }
            _ => {}
        }
        if self.slots.statements.contains(&kind.address()) {
            if self.transparent(index) {
                return None;
            }
            let declaration = match kind {
                AstKind::VariableDeclaration(declaration) => {
                    declaration.kind != VariableDeclarationKind::Var || declaration.declare
                }
                AstKind::Function(_)
                | AstKind::Class(_)
                | AstKind::ImportDeclaration(_)
                | AstKind::ExportNamedDeclaration(_)
                | AstKind::ExportDefaultDeclaration(_)
                | AstKind::ExportAllDeclaration(_)
                | AstKind::TSExportAssignment(_)
                | AstKind::TSNamespaceExportDeclaration(_)
                | AstKind::TSTypeAliasDeclaration(_)
                | AstKind::TSInterfaceDeclaration(_)
                | AstKind::TSEnumDeclaration(_)
                | AstKind::TSModuleDeclaration(_)
                | AstKind::TSGlobalDeclaration(_)
                | AstKind::TSImportEqualsDeclaration(_) => true,
                _ => false,
            };
            let labeled = matches!(self.stack[index - 1], AstKind::LabeledStatement(_));
            return (!declaration && !labeled).then_some(PlaceKind::Statement);
        }
        if !self.slots.expressions.contains(&self.slot_address(index)) {
            return None;
        }
        if matches!(kind, AstKind::Super(_) | AstKind::MetaProperty(_)) {
            return None;
        }
        self.valid_expression(index)
            .then_some(PlaceKind::Expression)
    }

    /// StrykerJS's `isValidExpression`, and a key written without brackets.
    fn valid_expression(&self, index: usize) -> bool {
        let kind = self.stack[index];
        let span = kind.span();
        let parent = self
            .babel_parent(index)
            .expect("the program is around every expression");
        let within = |outer: Span| outer.contains_inclusive(span);
        let is_key = |key: &PropertyKey<'_>| within(key.span());
        let link = matches!(
            kind,
            AstKind::StaticMemberExpression(_)
                | AstKind::ComputedMemberExpression(_)
                | AstKind::PrivateFieldExpression(_)
                | AstKind::CallExpression(_)
                | AstKind::TSNonNullExpression(_)
        );
        match self.stack[parent] {
            AstKind::ObjectProperty(property) => !is_key(&property.key),
            AstKind::BindingProperty(property) => !is_key(&property.key),
            AstKind::AssignmentTargetPropertyProperty(property) => !is_key(&property.name),
            // A method's only child in an expression slot is its key: its
            // value is a function, and a decorator has a node of its own.
            AstKind::MethodDefinition(method) => method.computed,
            AstKind::PropertyDefinition(property) => property.computed || !is_key(&property.key),
            AstKind::AccessorProperty(property) => property.computed || !is_key(&property.key),
            AstKind::TaggedTemplateExpression(_) => false,
            AstKind::UnaryExpression(unary) => unary.operator != UnaryOperator::Delete,
            AstKind::AssignmentExpression(assignment) => !within(assignment.left.span()),
            AstKind::StaticMemberExpression(_) | AstKind::PrivateFieldExpression(_) => !link,
            AstKind::ComputedMemberExpression(member) => !link || within(member.expression.span()),
            AstKind::TSNonNullExpression(_) => !link,
            AstKind::CallExpression(call) => !(link && within(call.callee.span())),
            _ => true,
        }
    }

    /// The name an anonymous function or class at `index` has from where it
    /// is written.
    fn inferred_name(&self, index: usize) -> Option<String> {
        let anonymous = match self.stack[index] {
            AstKind::ArrowFunctionExpression(_) => true,
            AstKind::Function(function) => function.id.is_none(),
            AstKind::Class(class) => class.id.is_none(),
            _ => false,
        };
        if !anonymous {
            return None;
        }
        let key_name = |key: &PropertyKey<'_>| match key {
            PropertyKey::StaticIdentifier(name) => Some(name.name.to_string()),
            PropertyKey::PrivateIdentifier(name) => Some(format!("#{}", name.name)),
            PropertyKey::StringLiteral(literal) => Some(literal.value.to_string()),
            _ => None,
        };
        let parent = self
            .babel_parent(index)
            .expect("the program is around every expression");
        // A function or class is never a key where it is placed (see
        // `valid_expression`), and none is a binding or an assignment's
        // target: under each parent below it is the value, the initializer
        // or the default.
        match self.stack[parent] {
            AstKind::VariableDeclarator(declarator) => match &declarator.id {
                BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                _ => None,
            },
            AstKind::AssignmentExpression(assignment)
                if matches!(
                    assignment.operator,
                    AssignmentOperator::Assign
                        | AssignmentOperator::LogicalAnd
                        | AssignmentOperator::LogicalOr
                        | AssignmentOperator::LogicalNullish
                ) =>
            {
                // `(f) = function () {}` names nothing: a parenthesized
                // target is not an identifier reference to the grammar.
                let before = self
                    .source
                    .get(assignment.span.start as usize..assignment.left.span().start as usize)
                    .unwrap_or_default();
                match &assignment.left {
                    AssignmentTarget::AssignmentTargetIdentifier(id) if !before.contains('(') => {
                        Some(id.name.to_string())
                    }
                    _ => None,
                }
            }
            // A method's or an accessor's function is never placed (see
            // `Slots`).
            AstKind::ObjectProperty(property) if !property.computed => key_name(&property.key),
            AstKind::PropertyDefinition(property) if !property.computed => key_name(&property.key),
            AstKind::AssignmentPattern(pattern) => match &pattern.left {
                BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                _ => None,
            },
            AstKind::FormalParameter(parameter) => match &parameter.pattern {
                BindingPattern::BindingIdentifier(id) => Some(id.name.to_string()),
                _ => None,
            },
            AstKind::AssignmentTargetWithDefault(target) => match &target.binding {
                AssignmentTarget::AssignmentTargetIdentifier(id) => Some(id.name.to_string()),
                _ => None,
            },
            AstKind::ExportDefaultDeclaration(_) => Some("default".to_owned()),
            _ => None,
        }
    }

    /// Whether the node at `index` runs only when a function is called: a
    /// function or an instance field's initializer is around it.
    fn in_function(&self, index: usize) -> bool {
        let span = self.stack[index].span();
        let within = |outer: Span| outer.contains_inclusive(span);
        self.stack[..index].iter().any(|ancestor| match ancestor {
            AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => true,
            AstKind::PropertyDefinition(property) => {
                !property.r#static
                    && property
                        .value
                        .as_ref()
                        .is_some_and(|value| within(value.span()))
            }
            AstKind::AccessorProperty(property) => {
                !property.r#static
                    && property
                        .value
                        .as_ref()
                        .is_some_and(|value| within(value.span()))
            }
            _ => false,
        })
    }

    /// Whether the node at `index` is in the value of an exported `const`
    /// Next.js reads without running it, outside any function.
    fn in_static_export(&self, index: usize) -> bool {
        (0..index).any(|at| {
            let AstKind::VariableDeclarator(declarator) = self.stack[at] else {
                return false;
            };
            let named = declarator
                .id
                .get_binding_identifier()
                .is_some_and(|id| self.static_exports.contains(&id.name.as_str()));
            // A declarator has its declaration and the program around it.
            named
                && matches!(self.stack[at - 2], AstKind::ExportNamedDeclaration(_))
                && !self.stack[at + 1..index].iter().any(|inner| {
                    matches!(
                        inner,
                        AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)
                    )
                })
        })
    }

    /// Whether the node at `index` is in an argument of a call Next.js
    /// compiles from its arguments as written (`next_literal_module`). Such
    /// a call's callee is a name or a member of one, which holds no mutant:
    /// a node within the call is within its arguments.
    fn in_literal_call(&self, index: usize) -> bool {
        if self.literal_callees.is_empty() {
            return false;
        }
        self.stack[..index].iter().any(|ancestor| {
            let AstKind::CallExpression(call) = ancestor else {
                return false;
            };
            let callee = match call.callee.get_inner_expression() {
                Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                Expression::StaticMemberExpression(member) => match &member.object {
                    Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                    _ => None,
                },
                _ => None,
            };
            callee.is_some_and(|name| self.literal_callees.contains(name))
        })
    }

    /// Whether the node at `index` is in the path an `import()` or a
    /// `require()` loads. A bundler reads that path as written: from
    /// `` import(`./locales/${language}/${namespace}.json`) `` it bundles
    /// every file the pattern can name, and a switch there leaves it a
    /// pattern it cannot read, so the build takes in no file and the import
    /// fails at run time. On a Next.js (Turbopack) app the strong copy's
    /// translations never loaded: every page showed its keys, and the
    /// tests failed without a mutant. StrykerJS's StringLiteral mutates a
    /// template there (it leaves a string alone); its mutants get no switch.
    fn in_module_path(&self, index: usize) -> bool {
        // Within an `import()` a node is in its path or in its options,
        // which follow the path; within a `require()`, in an argument (its
        // callee is the name `require`, which holds no mutant). So a node
        // is in the path when it ends by the path's end.
        let end = self.stack[index].span().end;
        self.stack[..index].iter().any(|ancestor| match ancestor {
            AstKind::ImportExpression(import) => end <= import.source.span().end,
            AstKind::CallExpression(call) => {
                is_require(&call.callee)
                    && call
                        .arguments
                        .first()
                        .is_some_and(|argument| end <= argument.span().end)
            }
            _ => false,
        })
    }

    fn plan(&self, index: usize) -> MutantPlan {
        if self.in_module_path(index) {
            return MutantPlan {
                placement: Err(MODULE_PATH_ARGUMENT),
                is_static: !self.in_function(index),
            };
        }
        if self.in_static_export(index) {
            return MutantPlan {
                placement: Err(NEXT_SEGMENT_CONFIG),
                is_static: !self.in_function(index),
            };
        }
        if self.in_literal_call(index) {
            return MutantPlan {
                placement: Err(NEXT_LITERAL_ARGUMENT),
                is_static: !self.in_function(index),
            };
        }
        let kept = self.stack[..index]
            .iter()
            .find_map(|ancestor| match ancestor {
                AstKind::WithStatement(_) => Some(WITH_STATEMENT),
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)
                    if self
                        .kept
                        .contains(&(ancestor.span().start, ancestor.span().end)) =>
                {
                    Some(FUNCTION_SOURCE)
                }
                _ => None,
            });
        if let Some(reason) = kept {
            return MutantPlan {
                placement: Err(reason),
                is_static: !self.in_function(index),
            };
        }
        let found = (0..=index)
            .rev()
            .find_map(|candidate| self.placeable(candidate).map(|kind| (candidate, kind)));
        // An expression's switch in or around a test of the Next.js
        // runtime: the build could not decide it.
        if let Some((at, PlaceKind::Expression)) = found {
            let span = self.stack[at].span();
            if self.runtime_tests.unsettled_by(span) {
                return MutantPlan {
                    placement: Err(NEXT_RUNTIME_CONDITION),
                    is_static: !self.in_function(at),
                };
            }
        }
        match found {
            Some((at, kind)) => {
                let span = self.stack[at].span();
                let key = match kind {
                    PlaceKind::Expression => PlaceKey::Node(self.slot_address(at)),
                    PlaceKind::Statement => PlaceKey::Node(self.stack[at].address()),
                    PlaceKind::FunctionBody => PlaceKey::Body(span.start, span.end),
                    PlaceKind::SwitchCase => PlaceKey::Case(span.start, span.end),
                };
                MutantPlan {
                    placement: Ok(Placement {
                        key,
                        itself: at == index,
                        name: (kind == PlaceKind::Expression)
                            .then(|| self.inferred_name(at))
                            .flatten(),
                    }),
                    is_static: !self.in_function(at),
                }
            }
            None => MutantPlan {
                placement: Err(NO_PLACEABLE_ANCESTOR),
                is_static: !self.in_function(index),
            },
        }
    }
}

impl<'a> Visit<'a> for Planner<'_, 'a> {
    fn enter_node(&mut self, kind: AstKind<'a>) {
        self.stack.push(kind);
        let span = kind.span();
        let node_kind = ast_kind(&kind);
        if node_kind == NodeKind::Other {
            return;
        }
        let Some(waiting) = self.pending.get_mut(&(span.start, span.end)) else {
            return;
        };
        let mutants = self.mutants;
        let (matched, rest): (Vec<usize>, Vec<usize>) = waiting
            .iter()
            .partition(|index| accepts(&mutants[**index], node_kind));
        *waiting = rest;
        let index = self.stack.len() - 1;
        for mutant in matched {
            self.plans[mutant] = Some(self.plan(index));
        }
    }

    fn leave_node(&mut self, _kind: AstKind<'a>) {
        self.stack.pop();
    }
}

fn plans<'a>(
    program: &oxc_ast::ast::Program<'a>,
    source: &str,
    file: &str,
    mutants: &[LedgerMutant],
    kept: &HashSet<(u32, u32)>,
) -> Vec<MutantPlan> {
    let static_exports = next_static_exports(file);
    let literal_callees = next_literal_callees(program);
    let mut runtime_tests = NextRuntimeTests::default();
    runtime_tests.visit_program(program);
    let mut slots = Slots::default();
    slots.visit_program(program);
    let mut pending = HashMap::<(u32, u32), Vec<usize>>::default();
    for (index, mutant) in mutants.iter().enumerate() {
        pending
            .entry((mutant.span.start, mutant.span.end))
            .or_default()
            .push(index);
    }
    let mut planner = Planner {
        source,
        mutants,
        pending,
        slots,
        kept,
        static_exports: &static_exports,
        literal_callees: &literal_callees,
        runtime_tests: &runtime_tests,
        stack: Vec::new(),
        plans: vec![None; mutants.len()],
    };
    planner.visit_program(program);
    planner
        .plans
        .into_iter()
        .map(|plan| {
            plan.unwrap_or(MutantPlan {
                placement: Err(NODE_NOT_FOUND),
                is_static: false,
            })
        })
        .collect()
}

// ---- replacements -----------------------------------------------------

/// A mutant's replacement for the node it is on.
#[cfg(test)]
pub(crate) enum Replacement<'a> {
    Expression(Expression<'a>),
    Statement(Statement<'a>),
    /// A function body emptied.
    EmptyBody,
    /// A `case` without its statements.
    Case(SwitchCase<'a>),
    /// A tagged template's template.
    Quasi(TemplateLiteral<'a>),
}

fn binary_operator(text: &str) -> Option<BinaryOperator> {
    Some(match text {
        "+" => BinaryOperator::Addition,
        "-" => BinaryOperator::Subtraction,
        "*" => BinaryOperator::Multiplication,
        "/" => BinaryOperator::Division,
        "<" => BinaryOperator::LessThan,
        "<=" => BinaryOperator::LessEqualThan,
        ">" => BinaryOperator::GreaterThan,
        ">=" => BinaryOperator::GreaterEqualThan,
        "==" => BinaryOperator::Equality,
        "!=" => BinaryOperator::Inequality,
        "===" => BinaryOperator::StrictEquality,
        "!==" => BinaryOperator::StrictInequality,
        _ => return None,
    })
}

fn assignment_operator(text: &str) -> Option<AssignmentOperator> {
    Some(match text {
        "+=" => AssignmentOperator::Addition,
        "-=" => AssignmentOperator::Subtraction,
        "*=" => AssignmentOperator::Multiplication,
        "/=" => AssignmentOperator::Division,
        "<<=" => AssignmentOperator::ShiftLeft,
        ">>=" => AssignmentOperator::ShiftRight,
        "&=" => AssignmentOperator::BitwiseAnd,
        "|=" => AssignmentOperator::BitwiseOR,
        "&&=" => AssignmentOperator::LogicalAnd,
        "||=" => AssignmentOperator::LogicalOr,
        _ => return None,
    })
}

fn template<'a>(ast: AstBuilder<'a>, span: Span, raw: &str) -> TemplateLiteral<'a> {
    let value = TemplateElementValue {
        raw: ast.str(raw),
        cooked: Some(ast.str(raw)),
    };
    ast.template_literal(
        span,
        ast.vec1(ast.template_element(span, value, true, false)),
        ast.vec(),
    )
}

fn unparenthesized<'r, 'a>(expression: &'r Expression<'a>) -> &'r Expression<'a> {
    match expression {
        Expression::ParenthesizedExpression(inner) => unparenthesized(&inner.expression),
        expression => expression,
    }
}

/// `mutant`'s replacement for `expression`, the node it is on (a chain when
/// the node is the chain's last link), as StrykerJS's mutator builds it.
fn expression_replacement<'a>(
    ast: AstBuilder<'a>,
    expression: &Expression<'a>,
    mutant: &LedgerMutant,
) -> Option<Expression<'a>> {
    let allocator = ast.allocator;
    let span = expression.span();
    let descriptor = mutant.replacement.as_str();
    if let Expression::ChainExpression(chain) = expression {
        return chain_replacement(ast, chain.span, &chain.expression, mutant);
    }
    let replacement = match (mutant.mutator, expression) {
        ("ArithmeticOperator" | "EqualityOperator", Expression::BinaryExpression(binary)) => {
            let mut clone = binary.clone_in(allocator);
            clone.operator = binary_operator(descriptor)?;
            Expression::BinaryExpression(clone)
        }
        ("LogicalOperator", Expression::LogicalExpression(logical)) => {
            let mut clone = logical.clone_in(allocator);
            clone.operator = match descriptor {
                "&&" => LogicalOperator::And,
                _ => LogicalOperator::Or,
            };
            Expression::LogicalExpression(clone)
        }
        ("AssignmentOperator", Expression::AssignmentExpression(assignment)) => {
            let mut clone = assignment.clone_in(allocator);
            clone.operator = assignment_operator(descriptor)?;
            Expression::AssignmentExpression(clone)
        }
        ("UpdateOperator", Expression::UpdateExpression(update)) => {
            let mut clone = update.clone_in(allocator);
            clone.operator = if descriptor == "++" {
                UpdateOperator::Increment
            } else {
                UpdateOperator::Decrement
            };
            Expression::UpdateExpression(clone)
        }
        ("UnaryOperator", Expression::UnaryExpression(unary)) => {
            let argument = unary.argument.clone_in(allocator);
            match descriptor {
                "+" => ast.expression_unary(span, UnaryOperator::UnaryPlus, argument),
                "-" => ast.expression_unary(span, UnaryOperator::UnaryNegation, argument),
                _ => argument,
            }
        }
        ("BooleanLiteral", Expression::BooleanLiteral(literal)) => {
            ast.expression_boolean_literal(span, !literal.value)
        }
        ("BooleanLiteral", Expression::UnaryExpression(unary)) => {
            unary.argument.clone_in(allocator)
        }
        ("ConditionalExpression", _) => ast.expression_boolean_literal(span, descriptor == "true"),
        ("StringLiteral", Expression::TemplateLiteral(_)) => {
            let raw = if descriptor == "empty" {
                ""
            } else {
                "Stryker was here!"
            };
            Expression::TemplateLiteral(ast.alloc(template(ast, span, raw)))
        }
        ("StringLiteral", Expression::StringLiteral(_)) => {
            let value = if descriptor == "empty" {
                ""
            } else {
                "Stryker was here!"
            };
            ast.expression_string_literal(span, ast.str(value), None)
        }
        // The pattern weapon-regex made, with the literal's own flags, or
        // the string `new RegExp` is given.
        ("Regex", Expression::RegExpLiteral(literal)) => {
            let mut clone = literal.clone_in(allocator);
            clone.regex.pattern.text = ast.str(descriptor);
            clone.regex.pattern.pattern = None;
            clone.raw = None;
            Expression::RegExpLiteral(clone)
        }
        ("Regex", Expression::StringLiteral(_)) => {
            ast.expression_string_literal(span, ast.str(descriptor), None)
        }
        ("MethodExpression", Expression::CallExpression(call)) => {
            method_replacement(ast, span, call, descriptor)?
        }
        ("OptionalChaining", expression) => {
            let mut clone = expression.clone_in(allocator);
            match &mut clone {
                Expression::StaticMemberExpression(member) => member.optional = false,
                Expression::ComputedMemberExpression(member) => member.optional = false,
                Expression::PrivateFieldExpression(member) => member.optional = false,
                Expression::CallExpression(call) => call.optional = false,
                _ => return None,
            }
            clone
        }
        ("ArrowFunction", Expression::ArrowFunctionExpression(_)) => {
            let parameters = ast.alloc_formal_parameters(
                span,
                FormalParameterKind::ArrowFormalParameters,
                ast.vec(),
                NONE,
            );
            let body = ast.alloc_function_body(
                span,
                ast.vec(),
                ast.vec1(ast.statement_expression(
                    span,
                    ast.expression_identifier(span, ast.ident("undefined")),
                )),
            );
            ast.expression_arrow_function(span, true, false, NONE, parameters, NONE, body)
        }
        ("ObjectLiteral", Expression::ObjectExpression(_)) => {
            ast.expression_object(span, ast.vec())
        }
        ("ArrayDeclaration", Expression::ArrayExpression(_)) => {
            let elements = if descriptor == "[]" {
                ast.vec()
            } else {
                ast.vec1(
                    ast.expression_string_literal(span, ast.str("Stryker was here"), None)
                        .into(),
                )
            };
            ast.expression_array(span, elements)
        }
        ("ArrayDeclaration", Expression::CallExpression(call)) => {
            let arguments = array_arguments(ast, span, descriptor);
            let callee = unparenthesized(&call.callee).clone_in(allocator);
            ast.expression_call(span, callee, NONE, arguments, false)
        }
        ("ArrayDeclaration", Expression::NewExpression(new)) => {
            let arguments = array_arguments(ast, span, descriptor);
            let callee = unparenthesized(&new.callee).clone_in(allocator);
            ast.expression_new(span, callee, NONE, arguments)
        }
        _ => return None,
    };
    Some(replacement)
}

fn array_arguments<'a>(
    ast: AstBuilder<'a>,
    span: Span,
    descriptor: &str,
) -> oxc_allocator::Vec<'a, Argument<'a>> {
    if descriptor.ends_with("([])") {
        ast.vec1(Argument::from(ast.expression_array(span, ast.vec())))
    } else {
        ast.vec()
    }
}

/// `x.trim()` to `x`, or `x.toLowerCase()` to `x.toUpperCase()`.
fn method_replacement<'a>(
    ast: AstBuilder<'a>,
    span: Span,
    call: &oxc_ast::ast::CallExpression<'a>,
    descriptor: &str,
) -> Option<Expression<'a>> {
    let allocator = ast.allocator;
    let (object, optional) = match unparenthesized(&call.callee) {
        Expression::StaticMemberExpression(member) => (&member.object, member.optional),
        Expression::ComputedMemberExpression(member) => (&member.object, member.optional),
        _ => return None,
    };
    if descriptor == "removed" {
        return Some(unparenthesized(object).clone_in(allocator));
    }
    let callee = Expression::StaticMemberExpression(ast.alloc_static_member_expression(
        span,
        object.clone_in(allocator),
        ast.identifier_name(span, ast.ident(descriptor)),
        optional,
    ));
    Some(ast.expression_call(
        span,
        callee,
        NONE,
        call.arguments.clone_in(allocator),
        call.optional,
    ))
}

/// The replacement of a chain's last link: a chain whose last link it is,
/// or, where it is no link (`text?.trim()` to `text`, or `true`), itself.
fn chain_replacement<'a>(
    ast: AstBuilder<'a>,
    span: Span,
    element: &ChainElement<'a>,
    mutant: &LedgerMutant,
) -> Option<Expression<'a>> {
    let allocator = ast.allocator;
    let expression = match element {
        ChainElement::CallExpression(call) => Expression::CallExpression(call.clone_in(allocator)),
        ChainElement::StaticMemberExpression(member) => {
            Expression::StaticMemberExpression(member.clone_in(allocator))
        }
        ChainElement::ComputedMemberExpression(member) => {
            Expression::ComputedMemberExpression(member.clone_in(allocator))
        }
        ChainElement::PrivateFieldExpression(member) => {
            Expression::PrivateFieldExpression(member.clone_in(allocator))
        }
        ChainElement::TSNonNullExpression(non_null) => {
            Expression::TSNonNullExpression(non_null.clone_in(allocator))
        }
    };
    let replaced = expression_replacement(ast, &expression, mutant)?;
    let element = match replaced {
        Expression::CallExpression(call) => ChainElement::CallExpression(call),
        Expression::StaticMemberExpression(member) => ChainElement::StaticMemberExpression(member),
        Expression::ComputedMemberExpression(member) => {
            ChainElement::ComputedMemberExpression(member)
        }
        Expression::PrivateFieldExpression(member) => ChainElement::PrivateFieldExpression(member),
        Expression::TSNonNullExpression(non_null) => ChainElement::TSNonNullExpression(non_null),
        other => return Some(other),
    };
    Some(ast.expression_chain(span, element))
}

/// Whether `expression`, a chain's last link, is the mutant's node.
fn expression_matches(expression: &Expression<'_>, mutant: &LedgerMutant) -> bool {
    let span = expression.span();
    if span != mutant.span {
        return false;
    }
    match expression {
        Expression::ChainExpression(chain) => accepts(mutant, chain_kind(&chain.expression)),
        expression => accepts(mutant, expression_kind(expression)),
    }
}

fn statement_matches(statement: &Statement<'_>, mutant: &LedgerMutant) -> bool {
    statement.span() == mutant.span && accepts(mutant, statement_kind(statement))
}

/// `mutant`'s replacement for `statement`, a statement it is on
/// (`statement_matches`). Each kind of statement has one mutator that
/// mutates it: a `for` without a test is ConditionalExpression's, a block
/// BlockStatement's, and an expression statement or a `throw`
/// CallExpression's.
fn statement_replacement<'a>(ast: AstBuilder<'a>, statement: &Statement<'a>) -> Statement<'a> {
    let span = statement.span();
    match statement {
        Statement::ForStatement(for_statement) => {
            let mut clone = for_statement.clone_in(ast.allocator);
            clone.test = Some(ast.expression_boolean_literal(span, false));
            Statement::ForStatement(clone)
        }
        Statement::BlockStatement(_) => ast.statement_block(span, ast.vec()),
        _ => ast.statement_empty(span),
    }
}

// ---- finding a mutant's node ----------------------------------------------

/// Builds each mutant's replacement on the program as written, in order.
#[cfg(test)]
struct Builder<'p, 'a> {
    ast: AstBuilder<'a>,
    mutants: &'p [LedgerMutant],
    pending: HashMap<(u32, u32), Vec<usize>>,
    built: Vec<Option<Replacement<'a>>>,
}

#[cfg(test)]
impl<'a> Builder<'_, 'a> {
    fn waiting(&mut self, span: Span) -> Vec<usize> {
        self.pending
            .get(&(span.start, span.end))
            .cloned()
            .unwrap_or_default()
    }

    fn done(&mut self, span: Span, index: usize) {
        if let Some(list) = self.pending.get_mut(&(span.start, span.end)) {
            list.retain(|candidate| *candidate != index);
        }
    }
}

#[cfg(test)]
impl<'a> Visit<'a> for Builder<'_, 'a> {
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        for index in self.waiting(expression.span()) {
            let mutant = &self.mutants[index];
            if expression_matches(expression, mutant) {
                self.built[index] = expression_replacement(self.ast, expression, mutant)
                    .map(Replacement::Expression);
                self.done(expression.span(), index);
            }
        }
        walk::walk_expression(self, expression);
    }

    fn visit_statement(&mut self, statement: &Statement<'a>) {
        for index in self.waiting(statement.span()) {
            let mutant = &self.mutants[index];
            if statement_matches(statement, mutant) {
                self.built[index] = Some(Replacement::Statement(statement_replacement(
                    self.ast, statement,
                )));
                self.done(statement.span(), index);
            }
        }
        walk::walk_statement(self, statement);
    }

    fn visit_block_statement(&mut self, block: &oxc_ast::ast::BlockStatement<'a>) {
        for index in self.waiting(block.span) {
            if accepts(&self.mutants[index], NodeKind::Block) {
                self.built[index] = Some(Replacement::Statement(
                    self.ast.statement_block(block.span, self.ast.vec()),
                ));
                self.done(block.span, index);
            }
        }
        walk::walk_block_statement(self, block);
    }

    fn visit_function_body(&mut self, body: &FunctionBody<'a>) {
        for index in self.waiting(body.span) {
            if accepts(&self.mutants[index], NodeKind::FunctionBody) {
                self.built[index] = Some(Replacement::EmptyBody);
                self.done(body.span, index);
            }
        }
        walk::walk_function_body(self, body);
    }

    fn visit_switch_case(&mut self, case: &SwitchCase<'a>) {
        for index in self.waiting(case.span) {
            if accepts(&self.mutants[index], NodeKind::SwitchCase) {
                let mut clone = case.clone_in(self.ast.allocator);
                clone.consequent.clear();
                self.built[index] = Some(Replacement::Case(clone));
                self.done(case.span, index);
            }
        }
        walk::walk_switch_case(self, case);
    }

    fn visit_tagged_template_expression(
        &mut self,
        tagged: &oxc_ast::ast::TaggedTemplateExpression<'a>,
    ) {
        let span = tagged.quasi.span;
        for index in self.waiting(span) {
            let mutant = &self.mutants[index];
            if mutant.mutator == "StringLiteral" {
                let raw = if mutant.replacement == "empty" {
                    ""
                } else {
                    "Stryker was here!"
                };
                self.built[index] = Some(Replacement::Quasi(template(self.ast, span, raw)));
                self.done(span, index);
            }
        }
        walk::walk_tagged_template_expression(self, tagged);
    }
}

#[cfg(test)]
fn replacements<'a>(
    allocator: &'a Allocator,
    program: &oxc_ast::ast::Program<'a>,
    mutants: &[LedgerMutant],
) -> Vec<Option<Replacement<'a>>> {
    let mut pending = HashMap::<(u32, u32), Vec<usize>>::default();
    for (index, mutant) in mutants.iter().enumerate() {
        pending
            .entry((mutant.span.start, mutant.span.end))
            .or_default()
            .push(index);
    }
    let mut builder = Builder {
        ast: AstBuilder::new(allocator),
        mutants,
        pending,
        built: (0..mutants.len()).map(|_| None).collect(),
    };
    builder.visit_program(program);
    builder.built
}

/// Each mutant's replacement code as StrykerJS prints it (`text` in the
/// parity goldens), on the program as written. `None` where Supercov builds
/// no replacement.
#[cfg(test)]
pub(crate) fn replacement_texts(
    allocator: &Allocator,
    program: &oxc_ast::ast::Program<'_>,
    source: &str,
    mutants: &[LedgerMutant],
) -> Vec<Option<String>> {
    // The replacements borrow the program's allocator; a copy of the
    // program in `allocator` gives them one to live in.
    let program = program.clone_in(allocator);
    replacements(allocator, &program, mutants)
        .into_iter()
        .map(|replacement| {
            replacement.map(|replacement| match replacement {
                Replacement::Expression(expression) => {
                    crate::js_babel_print::expression(source, &expression)
                }
                Replacement::Statement(statement) => {
                    crate::js_babel_print::statement(source, &statement)
                }
                Replacement::EmptyBody => "{}".to_owned(),
                Replacement::Case(case) => crate::js_babel_print::switch_case(source, &case),
                Replacement::Quasi(quasi) => crate::js_babel_print::expression(
                    source,
                    &Expression::TemplateLiteral(oxc_allocator::Box::new_in(quasi, allocator)),
                ),
            })
        })
        .collect()
}

// ---- writing the switches ------------------------------------------------

/// The test of mutant `index`'s switch: `record.a === index`.
fn switch_test<'a>(ast: AstBuilder<'a>, record: &str, index: usize) -> Expression<'a> {
    let active = Expression::StaticMemberExpression(ast.alloc_static_member_expression(
        Span::default(),
        ast.expression_identifier(Span::default(), ast.ident(record)),
        ast.identifier_name(Span::default(), ast.ident("a")),
        false,
    ));
    ast.expression_binary(
        Span::default(),
        active,
        BinaryOperator::StrictEquality,
        ast.expression_numeric_literal(
            Span::default(),
            index as f64,
            Some(ast.str(&index.to_string())),
            NumberBase::Decimal,
        ),
    )
}

/// `record.h()`, which counts an evaluation of the active mutant.
fn count<'a>(ast: AstBuilder<'a>, record: &str) -> Expression<'a> {
    let callee = Expression::StaticMemberExpression(ast.alloc_static_member_expression(
        Span::default(),
        ast.expression_identifier(Span::default(), ast.ident(record)),
        ast.identifier_name(Span::default(), ast.ident("h")),
        false,
    ));
    ast.expression_call(Span::default(), callee, NONE, ast.vec(), false)
}

/// Whether `test` is a switch's test.
fn is_switch_test(test: &Expression<'_>, record: &str) -> bool {
    let Expression::BinaryExpression(binary) = test else {
        return false;
    };
    binary.operator == BinaryOperator::StrictEquality
        && matches!(&binary.right, Expression::NumericLiteral(_))
        && matches!(
            &binary.left,
            Expression::StaticMemberExpression(member)
                if member.property.name == "a"
                    && matches!(&member.object, Expression::Identifier(object) if object.name == record)
        )
}

fn is_switch_if(statement: &Statement<'_>, record: &str) -> bool {
    matches!(statement, Statement::IfStatement(statement) if is_switch_test(&statement.test, record))
}

/// The original statements at the end of a switch's `else` chain, taken
/// out of it. Every `if` of the chain is the switch's own, with an `else`,
/// and the last `else` is the block of the original statements
/// (`switch_if`).
fn final_else<'a>(
    statement: &mut Statement<'a>,
    ast: AstBuilder<'a>,
) -> oxc_allocator::Vec<'a, Statement<'a>> {
    let mut last = FinalElse {
        ast,
        original: None,
    };
    last.visit_statement(statement);
    last.original.expect("a switch's chain ends in a block")
}

/// Follows a switch's chain of `else`s to its last, and takes the block's
/// statements.
struct FinalElse<'a> {
    ast: AstBuilder<'a>,
    original: Option<oxc_allocator::Vec<'a, Statement<'a>>>,
}

impl<'a> VisitMut<'a> for FinalElse<'a> {
    fn visit_if_statement(&mut self, statement: &mut oxc_ast::ast::IfStatement<'a>) {
        let alternate = statement
            .alternate
            .as_mut()
            .expect("a switch's `if` has an `else`");
        self.visit_statement(alternate);
    }

    fn visit_block_statement(&mut self, block: &mut oxc_ast::ast::BlockStatement<'a>) {
        self.original = Some(block.body.take_in(self.ast.allocator));
    }
}

/// Takes the switches out of a copy: each placed on a node that does not
/// end before `cutoff` becomes its original again.
struct Unplace<'a, 'r> {
    ast: AstBuilder<'a>,
    record: &'r str,
    cutoff: u32,
}

impl<'a> VisitMut<'a> for Unplace<'a, '_> {
    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        while let Expression::ConditionalExpression(conditional) = expression {
            if conditional.span.end <= self.cutoff
                || !is_switch_test(&conditional.test, self.record)
            {
                break;
            }
            let original = conditional.alternate.take_in(self.ast.allocator);
            *expression = original;
        }
        walk_mut::walk_expression(self, expression);
    }

    fn visit_statement(&mut self, statement: &mut Statement<'a>) {
        loop {
            let span = statement.span();
            if span.end <= self.cutoff {
                break;
            }
            match statement {
                Statement::BlockStatement(block)
                    if block.body.len() == 1
                        && is_switch_if(&block.body[0], self.record)
                        && block.body[0].span() == block.span =>
                {
                    // A statement's switch keeps the one statement it was
                    // placed on (`place_statement`).
                    let mut inner = block.body.pop().expect("one statement");
                    *statement = final_else(&mut inner, self.ast)
                        .pop()
                        .expect("one statement");
                }
                Statement::IfStatement(_) if is_switch_if(statement, self.record) => {
                    *statement = final_else(statement, self.ast)
                        .pop()
                        .expect("one statement");
                }
                _ => break,
            }
        }
        walk_mut::walk_statement(self, statement);
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        if body.span.end > self.cutoff
            && body.statements.len() == 1
            && is_switch_if(&body.statements[0], self.record)
            && body.statements[0].span() == body.span
        {
            let mut inner = body.statements.pop().expect("one statement");
            body.statements = final_else(&mut inner, self.ast);
        } else if body.span.end > self.cutoff
            && body.statements.len() > 1
            && is_switch_if(&body.statements[0], self.record)
            && body.statements[0].span() == body.span
        {
            // A switch ahead of the body's own statements
            // (`place_ahead_of_body`).
            body.statements.remove(0);
        }
        walk_mut::walk_function_body(self, body);
    }

    fn visit_switch_case(&mut self, case: &mut SwitchCase<'a>) {
        if case.span.end > self.cutoff
            && case.consequent.len() == 1
            && is_switch_if(&case.consequent[0], self.record)
            && case.consequent[0].span() == case.span
        {
            let mut inner = case.consequent.pop().expect("one statement");
            case.consequent = final_else(&mut inner, self.ast);
        }
        walk_mut::walk_switch_case(self, case);
    }
}

/// Puts a mutant's replacement in place of its node, in a copy of the
/// ancestor its switch is on.
struct Apply<'p, 'a> {
    ast: AstBuilder<'a>,
    mutant: &'p LedgerMutant,
    applied: bool,
}

impl<'a> VisitMut<'a> for Apply<'_, 'a> {
    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        if self.applied {
            return;
        }
        if expression_matches(expression, self.mutant)
            && let Some(replacement) = expression_replacement(self.ast, expression, self.mutant)
        {
            *expression = replacement;
            self.applied = true;
            return;
        }
        walk_mut::walk_expression(self, expression);
    }

    fn visit_statement(&mut self, statement: &mut Statement<'a>) {
        if self.applied {
            return;
        }
        if statement_matches(statement, self.mutant) {
            *statement = statement_replacement(self.ast, statement);
            self.applied = true;
            return;
        }
        walk_mut::walk_statement(self, statement);
    }

    fn visit_block_statement(&mut self, block: &mut oxc_ast::ast::BlockStatement<'a>) {
        if self.applied {
            return;
        }
        // Only the block has its span: a mutant with it is on the block.
        if block.span == self.mutant.span {
            block.body.clear();
            self.applied = true;
            return;
        }
        walk_mut::walk_block_statement(self, block);
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        if self.applied {
            return;
        }
        if body.span == self.mutant.span && accepts(self.mutant, NodeKind::FunctionBody) {
            body.statements.clear();
            body.directives.clear();
            self.applied = true;
            return;
        }
        walk_mut::walk_function_body(self, body);
    }

    fn visit_switch_case(&mut self, case: &mut SwitchCase<'a>) {
        if self.applied {
            return;
        }
        // Only the `case` has its span: a mutant with it is on the `case`.
        if case.span == self.mutant.span {
            case.consequent.clear();
            self.applied = true;
            return;
        }
        walk_mut::walk_switch_case(self, case);
    }

    fn visit_tagged_template_expression(
        &mut self,
        tagged: &mut oxc_ast::ast::TaggedTemplateExpression<'a>,
    ) {
        // Reached from `visit_expression`, which stops once applied.
        if tagged.quasi.span == self.mutant.span && self.mutant.mutator == "StringLiteral" {
            let raw = if self.mutant.replacement == "empty" {
                ""
            } else {
                "Stryker was here!"
            };
            tagged.quasi = template(self.ast, tagged.quasi.span, raw);
            self.applied = true;
            return;
        }
        walk_mut::walk_tagged_template_expression(self, tagged);
    }
}

/// `program` with `mutant` applied in place, as StrykerJS's mutated program
/// is: its node replaced, with no switch. Whether the node was found and
/// replaced.
pub(crate) fn apply_in_place<'a>(
    allocator: &'a Allocator,
    program: &mut oxc_ast::ast::Program<'a>,
    mutant: &LedgerMutant,
) -> bool {
    let mut apply = Apply {
        ast: AstBuilder::new(allocator),
        mutant,
        applied: false,
    };
    apply.visit_program(program);
    apply.applied
}

/// `({ "name": value })["name"]`: `value`, named as its place names it.
fn named<'a>(ast: AstBuilder<'a>, value: Expression<'a>, name: &str) -> Expression<'a> {
    let span = value.span();
    let key = || ast.expression_string_literal(Span::default(), ast.str(name), None);
    let property = ast.object_property_kind_object_property(
        Span::default(),
        PropertyKind::Init,
        PropertyKey::from(key()),
        value,
        false,
        false,
        false,
    );
    let object = ast.expression_parenthesized(
        Span::default(),
        ast.expression_object(Span::default(), ast.vec1(property)),
    );
    Expression::ComputedMemberExpression(ast.alloc_computed_member_expression(
        span,
        object,
        key(),
        false,
    ))
}

fn anonymous(expression: &Expression<'_>) -> bool {
    match unparenthesized(expression) {
        Expression::ArrowFunctionExpression(_) => true,
        Expression::FunctionExpression(function) => function.id.is_none(),
        Expression::ClassExpression(class) => class.id.is_none(),
        _ => false,
    }
}

/// A node a switch can go on, visited from itself.
trait Visitable<'a>: CloneIn<'a, Cloned = Self> + Sized {
    fn accept<V: VisitMut<'a>>(&mut self, visitor: &mut V);
}

impl<'a> Visitable<'a> for Expression<'a> {
    fn accept<V: VisitMut<'a>>(&mut self, visitor: &mut V) {
        visitor.visit_expression(self);
    }
}

impl<'a> Visitable<'a> for Statement<'a> {
    fn accept<V: VisitMut<'a>>(&mut self, visitor: &mut V) {
        visitor.visit_statement(self);
    }
}

impl<'a> Visitable<'a> for FunctionBody<'a> {
    fn accept<V: VisitMut<'a>>(&mut self, visitor: &mut V) {
        visitor.visit_function_body(self);
    }
}

impl<'a> Visitable<'a> for SwitchCase<'a> {
    fn accept<V: VisitMut<'a>>(&mut self, visitor: &mut V) {
        visitor.visit_switch_case(self);
    }
}

/// `<value> as never`.
fn untyped<'a>(ast: AstBuilder<'a>, value: Expression<'a>) -> Expression<'a> {
    ast.expression_ts_as(
        Span::default(),
        ast.expression_parenthesized(Span::default(), value),
        ast.ts_type_never_keyword(Span::default()),
    )
}

/// In a TypeScript switch's branch, what the function's own `return` and
/// `yield` give, `as never`: the checker infers the function's types from
/// the original's alone (the module's `# Types`). A function or class
/// inside the branch keeps its own.
struct UntypedExits<'a> {
    ast: AstBuilder<'a>,
}

impl<'a> VisitMut<'a> for UntypedExits<'a> {
    fn visit_return_statement(&mut self, statement: &mut oxc_ast::ast::ReturnStatement<'a>) {
        walk_mut::walk_return_statement(self, statement);
        let value = statement
            .argument
            .take()
            .unwrap_or_else(|| self.ast.void_0(Span::default()));
        statement.argument = Some(untyped(self.ast, value));
    }

    fn visit_yield_expression(&mut self, expression: &mut oxc_ast::ast::YieldExpression<'a>) {
        walk_mut::walk_yield_expression(self, expression);
        // A bare `yield` gives `undefined`; `yield*` always names what it
        // hands on.
        let value = expression
            .argument
            .take()
            .unwrap_or_else(|| self.ast.void_0(Span::default()));
        expression.argument = Some(untyped(self.ast, value));
    }

    fn visit_function(
        &mut self,
        _function: &mut oxc_ast::ast::Function<'a>,
        _flags: oxc_syntax::scope::ScopeFlags,
    ) {
    }

    fn visit_arrow_function_expression(
        &mut self,
        _function: &mut oxc_ast::ast::ArrowFunctionExpression<'a>,
    ) {
    }

    fn visit_class(&mut self, _class: &mut oxc_ast::ast::Class<'a>) {}
}

/// The record's type in a TypeScript file, `{ a: number; h(): never }`:
/// written where the record is declared, as the checker takes a call for
/// one that never returns only through a declaration that names its type.
pub(crate) fn record_type<'a>(ast: AstBuilder<'a>) -> oxc_ast::ast::TSType<'a> {
    let key = |name: &str| {
        PropertyKey::StaticIdentifier(ast.alloc_identifier_name(Span::default(), ast.ident(name)))
    };
    let active = ast.ts_signature_property_signature(
        Span::default(),
        false,
        false,
        false,
        key("a"),
        Some(ast.ts_type_annotation(Span::default(), ast.ts_type_number_keyword(Span::default()))),
    );
    let count = ast.ts_signature_method_signature(
        Span::default(),
        key("h"),
        false,
        false,
        oxc_ast::ast::TSMethodSignatureKind::Method,
        NONE,
        NONE,
        ast.alloc_formal_parameters(
            Span::default(),
            FormalParameterKind::Signature,
            ast.vec(),
            NONE,
        ),
        Some(ast.ts_type_annotation(Span::default(), ast.ts_type_never_keyword(Span::default()))),
    );
    ast.ts_type_type_literal(Span::default(), ast.vec_from_array([active, count]))
}

struct Switches<'p, 'a> {
    ast: AstBuilder<'a>,
    record: &'p str,
    mutants: &'p [LedgerMutant],
    plans: &'p [MutantPlan],
    /// By the node a switch goes on: the mutants, in order.
    places: HashMap<PlaceKey, Vec<usize>>,
    /// Whether the file is TypeScript, whose switches keep the original's
    /// types (the module's `# Types`).
    typescript: bool,
    /// Each switch as text around the author's node.
    edits: std::cell::RefCell<crate::js_edits::Edits>,
    /// The switches on a body's or a `case`'s statements.
    bodies: std::cell::RefCell<crate::js_edits::Edits>,
    /// The source, for where a statement leaves its `;` out.
    source: &'a str,
    /// By where a statement starts: the end of the author's statement before
    /// it, which leaves its `;` out. A switch that opens there, with `(`,
    /// puts that `;` in, or the two would read as one call.
    unterminated_before: HashMap<u32, u32>,
}

/// Where the author's node goes in a switch printed to split its text.
const ORIGINAL: &str = "__supercovStrongOriginal";

/// Takes the author's spans off a copy: a mutant's branch is Supercov's
/// text, printed, not a second copy of the author's.
struct ClearSpans;

impl<'a> VisitMut<'a> for ClearSpans {
    fn visit_span(&mut self, span: &mut Span) {
        *span = Span::default();
    }
}

/// `text` around the placeholder `ORIGINAL`: what goes before the author's
/// node and what after it.
fn split(text: &str) -> (String, String) {
    let at = text
        .find(ORIGINAL)
        .expect("a switch printed around its placeholder");
    let after = &text[at + ORIGINAL.len()..];
    // A statement placeholder prints its own `;`.
    let after = after.strip_prefix(';').unwrap_or(after);
    (text[..at].to_owned(), after.to_owned())
}

impl<'a> Switches<'_, 'a> {
    /// A copy of `node`, a switch's place, with mutant `index` applied as
    /// StrykerJS applies it.
    fn applied<T: Visitable<'a>>(&self, node: &T, index: usize) -> Option<T> {
        let mutant = &self.mutants[index];
        let plan = &self.plans[index];
        let mut copy = node.clone_in(self.ast.allocator);
        let itself = plan
            .placement
            .as_ref()
            .is_ok_and(|placement| placement.itself);
        let mut unplace = Unplace {
            ast: self.ast,
            record: self.record,
            cutoff: if itself { 0 } else { mutant.span.start },
        };
        copy.accept(&mut unplace);
        let mut apply = Apply {
            ast: self.ast,
            mutant,
            applied: false,
        };
        copy.accept(&mut apply);
        if !apply.applied {
            return None;
        }
        copy.accept(&mut ClearSpans);
        Some(copy)
    }

    fn placeholder(&self) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(ORIGINAL))
    }

    fn placeholder_statements(&self) -> oxc_allocator::Vec<'a, Statement<'a>> {
        self.ast.vec1(
            self.ast
                .statement_expression(Span::default(), self.placeholder()),
        )
    }

    /// Records a statement switch around the author's statements from
    /// `start` to `end`.
    fn record_statements(
        &self,
        edits: &std::cell::RefCell<crate::js_edits::Edits>,
        switch: &Statement<'a>,
        (start, end): (u32, u32),
    ) {
        let (open, close) = split(&crate::js_copy::print_any_statement(switch));
        let mut edits = edits.borrow_mut();
        edits.open_statement(start, end, &open);
        edits.close_statement(end, start, &close);
    }

    fn place_expression(&self, expression: &mut Expression<'a>, mutants: &[usize]) {
        let span = expression.span();
        let name = mutants
            .first()
            .and_then(|index| self.plans[*index].placement.as_ref().ok())
            .and_then(|placement| placement.name.clone());
        let branches = mutants
            .iter()
            .filter_map(|index| {
                self.applied(expression, *index)
                    .map(|applied| (*index, applied))
            })
            .collect::<Vec<_>>();
        let printed = self.switch_expression(
            span,
            branches
                .iter()
                .map(|(index, applied)| (*index, applied.clone_in(self.ast.allocator)))
                .collect(),
            self.placeholder(),
            name.as_deref(),
        );
        let (open, close) = split(&crate::js_copy::print_expression(&printed));
        if let Some(&end) = self.unterminated_before.get(&span.start) {
            self.edits.borrow_mut().terminate(end);
        }
        // The switch keeps its place whatever is around it, and the
        // author's node its own whatever its precedence (`a, b`).
        let sequence = matches!(expression, Expression::SequenceExpression(_));
        let (open, close) = if sequence {
            (format!("({open}("), format!("){close})"))
        } else {
            (format!("({open}"), format!("{close})"))
        };
        self.edits
            .borrow_mut()
            .wrap(span.start, span.end, &open, &close, false);
        let original = expression.take_in(self.ast.allocator);
        *expression = self.switch_expression(span, branches, original, name.as_deref());
    }

    /// `a === i ? (h(), <applied>) : ... : <original>`.
    fn switch_expression(
        &self,
        span: Span,
        branches: Vec<(usize, Expression<'a>)>,
        original: Expression<'a>,
        name: Option<&str>,
    ) -> Expression<'a> {
        // A name is the place's only where the node is an anonymous
        // function or class (`inferred_name`).
        let mut result = original;
        if let Some(name) = name {
            result = named(self.ast, result, name);
        }
        for (index, mut applied) in branches.into_iter().rev() {
            if let Some(name) = name
                && anonymous(&applied)
            {
                applied = named(self.ast, applied, name);
            }
            let counted = self.ast.expression_sequence(
                Span::default(),
                self.ast
                    .vec_from_array([count(self.ast, self.record), applied]),
            );
            let mut consequent = self.ast.expression_parenthesized(Span::default(), counted);
            if self.typescript {
                consequent = self.ast.expression_parenthesized(
                    Span::default(),
                    self.ast.expression_ts_as(
                        Span::default(),
                        consequent,
                        self.ast.ts_type_never_keyword(Span::default()),
                    ),
                );
            }
            result = self.ast.expression_conditional(
                span,
                switch_test(self.ast, self.record, index),
                consequent,
                result,
            );
        }
        result
    }

    /// `if (a === i) { h(); <applied> } else if ... else { <original> }`.
    fn switch_if(
        &self,
        span: Span,
        branches: Vec<(usize, oxc_allocator::Vec<'a, Statement<'a>>)>,
        original: oxc_allocator::Vec<'a, Statement<'a>>,
    ) -> Statement<'a> {
        let ast = self.ast;
        let mut result = ast.statement_block(Span::default(), original);
        for (index, mut applied) in branches.into_iter().rev() {
            if self.typescript {
                let mut untyped = UntypedExits { ast };
                for statement in applied.iter_mut() {
                    untyped.visit_statement(statement);
                }
            }
            let mut body =
                ast.vec1(ast.statement_expression(Span::default(), count(ast, self.record)));
            body.extend(applied);
            result = ast.statement_if(
                span,
                switch_test(ast, self.record, index),
                ast.statement_block(Span::default(), body),
                Some(result),
            );
        }
        result
    }

    fn clone_branches(
        &self,
        branches: &[(usize, oxc_allocator::Vec<'a, Statement<'a>>)],
    ) -> Vec<(usize, oxc_allocator::Vec<'a, Statement<'a>>)> {
        branches
            .iter()
            .map(|(index, applied)| (*index, applied.clone_in(self.ast.allocator)))
            .collect()
    }

    fn place_statement(&self, statement: &mut Statement<'a>, mutants: &[usize]) {
        let span = statement.span();
        let branches = mutants
            .iter()
            .filter_map(|index| {
                self.applied(statement, *index)
                    .map(|applied| (*index, self.ast.vec1(applied)))
            })
            .collect::<Vec<_>>();
        let block = matches!(statement, Statement::BlockStatement(_));
        let wrapped = |switch: Statement<'a>| {
            if block {
                self.ast.statement_block(span, self.ast.vec1(switch))
            } else {
                switch
            }
        };
        let printed = wrapped(self.switch_if(
            span,
            self.clone_branches(&branches),
            self.placeholder_statements(),
        ));
        self.record_statements(&self.edits, &printed, (span.start, span.end));
        let original = statement.take_in(self.ast.allocator);
        *statement = wrapped(self.switch_if(span, branches, self.ast.vec1(original)));
    }

    fn place_body(&self, body: &mut FunctionBody<'a>, mutants: &[usize]) {
        // A function declared at the top of a body is the function's: inside
        // the switch's block it would be the block's, and clash with a `var`
        // of its name. Such a body keeps its statements where they are, and
        // the switch goes ahead of them, each branch returning once its body
        // ends, as the function would.
        if body
            .statements
            .iter()
            .any(|statement| matches!(statement, Statement::FunctionDeclaration(_)))
        {
            return self.place_ahead_of_body(body, mutants);
        }
        let branches = mutants
            .iter()
            .filter_map(|index| {
                self.applied(body, *index).map(|applied| {
                    let applied = applied.statements;
                    (
                        *index,
                        self.ast
                            .vec1(self.ast.statement_block(Span::default(), applied)),
                    )
                })
            })
            .collect::<Vec<_>>();
        let printed = self.switch_if(
            body.span,
            self.clone_branches(&branches),
            self.placeholder_statements(),
        );
        self.record_statements(&self.bodies, &printed, statements_bounds(&body.statements));
        let original = body.statements.take_in(self.ast.allocator);
        body.statements = self.ast.vec1(self.switch_if(body.span, branches, original));
    }

    /// `if (a === i) { h(); { <applied> } return } else {}` ahead of the
    /// body's own statements, which stay as they are.
    fn place_ahead_of_body(&self, body: &mut FunctionBody<'a>, mutants: &[usize]) {
        let ast = self.ast;
        let branches = mutants
            .iter()
            .filter_map(|index| {
                self.applied(body, *index).map(|applied| {
                    let mut branch =
                        ast.vec1(ast.statement_block(Span::default(), applied.statements));
                    branch.push(ast.statement_return(Span::default(), None));
                    (*index, branch)
                })
            })
            .collect::<Vec<_>>();
        let switch = self.switch_if(body.span, branches, ast.vec());
        let printed = crate::js_copy::print_any_statement(&switch);
        let (start, end) = statements_bounds(&body.statements);
        let mut edits = self.bodies.borrow_mut();
        edits.open_statement(start, end, &printed);
        edits.close_statement(end, start, "");
        drop(edits);
        body.statements.insert(0, switch);
    }

    fn place_case(&self, case: &mut SwitchCase<'a>, mutants: &[usize]) {
        let branches = mutants
            .iter()
            .filter_map(|index| {
                self.applied(case, *index)
                    .map(|applied| (*index, applied.consequent))
            })
            .collect::<Vec<_>>();
        let printed = self.switch_if(
            case.span,
            self.clone_branches(&branches),
            self.placeholder_statements(),
        );
        self.record_statements(&self.bodies, &printed, statements_bounds(&case.consequent));
        let original = case.consequent.take_in(self.ast.allocator);
        case.consequent = self.ast.vec1(self.switch_if(case.span, branches, original));
    }
}

/// Where the first of `statements` starts and the last ends: a body or case
/// is mutated only when it holds some.
fn statements_bounds(statements: &[Statement<'_>]) -> (u32, u32) {
    let first = statements.first().expect("a mutated body holds statements");
    let last = statements.last().expect("a mutated body holds statements");
    (first.span().start, last.span().end)
}

impl<'a> VisitMut<'a> for Switches<'_, 'a> {
    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        for pair in statements.windows(2) {
            if crate::js_edits::unterminated(&pair[0], self.source) {
                self.unterminated_before
                    .insert(pair[1].span().start, pair[0].span().end);
            }
        }
        walk_mut::walk_statements(self, statements);
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        let key = PlaceKey::Node(expression.address());
        walk_mut::walk_expression(self, expression);
        if let Some(mutants) = self.places.remove(&key) {
            self.place_expression(expression, &mutants);
        }
    }

    fn visit_statement(&mut self, statement: &mut Statement<'a>) {
        let key = PlaceKey::Node(statement.address());
        walk_mut::walk_statement(self, statement);
        if let Some(mutants) = self.places.remove(&key) {
            self.place_statement(statement, &mutants);
        }
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        let key = PlaceKey::Body(body.span.start, body.span.end);
        walk_mut::walk_function_body(self, body);
        if let Some(mutants) = self.places.remove(&key) {
            self.place_body(body, &mutants);
        }
    }

    fn visit_switch_case(&mut self, case: &mut SwitchCase<'a>) {
        let key = PlaceKey::Case(case.span.start, case.span.end);
        walk_mut::walk_switch_case(self, case);
        if let Some(mutants) = self.places.remove(&key) {
            self.place_case(case, &mutants);
        }
    }
}

/// Writes `mutants`, the file's listed mutants, into `program` behind
/// switches that read `record`, and says of each whether it is static and
/// why it has no switch where it has none. `kept` are the spans of the
/// functions the instrumenter writes as they were.
pub(crate) fn place<'a>(
    allocator: &'a Allocator,
    program: &mut oxc_ast::ast::Program<'a>,
    file: &str,
    mutants: &[LedgerMutant],
    record: &str,
    kept: &HashSet<(u32, u32)>,
) -> (Vec<StrongMutant>, [crate::js_edits::Edits; 2]) {
    let plans = plans(program, program.source_text, file, mutants, kept);
    let mut places = HashMap::<PlaceKey, Vec<usize>>::default();
    for (index, plan) in plans.iter().enumerate() {
        if let Ok(placement) = &plan.placement {
            places.entry(placement.key).or_default().push(index);
        }
    }
    let mut switches = Switches {
        ast: AstBuilder::new(allocator),
        record,
        mutants,
        plans: &plans,
        places,
        typescript: program.source_type.is_typescript(),
        edits: std::cell::RefCell::new(crate::js_edits::Edits::new(crate::js_edits::Stage::Strong)),
        bodies: std::cell::RefCell::new(crate::js_edits::Edits::new(
            crate::js_edits::Stage::StrongBody,
        )),
        source: program.source_text,
        unterminated_before: HashMap::default(),
    };
    switches.visit_program(program);
    let mutants = plans
        .iter()
        .map(|plan| StrongMutant {
            is_static: plan.is_static,
            unplaceable: plan.placement.as_ref().err().copied(),
        })
        .collect();
    (
        mutants,
        [switches.bodies.into_inner(), switches.edits.into_inner()],
    )
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use oxc_parser::Parser;
    use serde_json::Value;

    use super::*;
    use crate::js_instrumenter::{
        CandidateOutput, STRONG_FOR_TEST, instrument_candidate, project_source_type,
    };

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/stryker-parity");

    fn golden(name: &str) -> Vec<Value> {
        let path = Path::new(FIXTURES).join(format!("{name}.stryker.json"));
        let golden: Value =
            serde_json::from_str(&fs::read_to_string(path).expect("a golden")).expect("JSON");
        golden["mutants"].as_array().expect("mutants").clone()
    }

    fn pair(value: &Value) -> (u32, u32) {
        (
            value[0].as_u64().expect("a line") as u32,
            value[1].as_u64().expect("a column") as u32,
        )
    }

    fn fixtures() -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(FIXTURES)
            .expect("the parity fixtures")
            .map(|entry| {
                entry
                    .expect("a fixture")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| {
                Path::new(name).extension().is_some_and(|extension| {
                    ["ts", "tsx", "js", "mjs"].contains(&extension.to_str().unwrap_or(""))
                })
            })
            .collect();
        names.sort();
        names
    }

    fn strong(source: &str, file: &str) -> CandidateOutput {
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        let output =
            crate::js_instrumenter::tests::reprinted(instrument_candidate(source, file), file);
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        output.unwrap_or_else(|error| panic!("{file}: {error}"))
    }

    fn reparses(output: &CandidateOutput, file: &str) {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new(file)).unwrap();
        let parsed = Parser::new(&allocator, &output.code, source_type).parse();
        assert!(
            parsed.errors.is_empty(),
            "{file}: {:?}\n{}",
            parsed.errors,
            output.code
        );
    }

    /// The strong copy laid out from the edits: it parses, and it is the
    /// program the code generator prints for the switched program (the
    /// check every copy passes in tests).
    fn edited_is_the_generators(source: &str, file: &str) -> String {
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        let output = instrument_candidate(source, file);
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        let edited = output
            .unwrap_or_else(|error| panic!("{file}: {error:?}"))
            .code;
        assert!(
            edited.contains("__supercovStrong.a==="),
            "{file}: no switch"
        );
        edited
    }

    /// A switch on an `if`'s conditional test keeps its `?` and `:`.
    #[test]
    fn a_switched_conditional_test_keeps_its_branches() {
        let edited = edited_is_the_generators(
            "export function f(options) {\n  if (options == null ? void 0 : options.actionResult) {\n    return 1;\n  }\n  return 2;\n}\n",
            "src/oc.js",
        );
        assert!(!edited.contains(")(__supercovStrong.h()"), "{edited}");
    }

    /// A statement switch after a bare `return`, and after a statement
    /// with no `;`, stays a statement of its own.
    #[test]
    fn a_statement_switch_after_an_unterminated_statement_stands_alone() {
        edited_is_the_generators(
            "export function g(meta: boolean, data: number) {\n  if (!meta) return\n  add(data)\n  const x = data\n  return x\n}\nfunction add(n: number) { return n }\n",
            "src/asi.ts",
        );
        edited_is_the_generators(
            "export function h(a, b) {\n  let c = a\n  if (a > b) c = b\n  return c\n}\n",
            "src/asi.js",
        );
    }

    /// An expression switch opens with `(`: after a statement that ends
    /// with a body of one statement and no `;` (`} else f(x)`, `if (c)
    /// return x`, a loop's, a label's), the `(` would call what the body
    /// ends with, in the switched build with no mutant on as well. The
    /// statement before is closed first.
    #[test]
    fn an_expression_switch_after_a_bodied_statement_with_no_semicolon_stands_alone() {
        for source in [
            "export function f(verbose, command, names, line) {\n  if (verbose) {\n    line('all')\n  } else line(`stdio: ${command}`)\n  names?.describe().forEach(line)\n}\n",
            "export function f(fresh, last, probe) {\n  if (fresh) return Promise.resolve(last.health)\n  this.probing ??= probe()\n}\n",
            "export function f(c, g) {\n  while (c()) g()\n  g?.(c)\n}\n",
            "export function f(a, b, g, x) {\n  if (a) if (b) g(x)\n  g?.(x)\n}\n",
            "export function f(xs, g) {\n  for (const x of xs) g(x)\n  g?.(xs)\n}\n",
            "export function f(xs, g) {\n  outer: for (let i = 0; i < xs; i++) g(i)\n  g?.(xs)\n}\n",
        ] {
            let edited = edited_is_the_generators(source, "src/asi.js");
            let mut opened = 0;
            for (at, _) in edited.match_indices("\n  (") {
                opened += 1;
                let before = edited[..at].trim_end().chars().last();
                assert!(
                    matches!(before, Some(';' | '{' | '}')),
                    "the statement before a switch is closed:\n{edited}"
                );
            }
            assert!(opened > 0, "an expression switch opens a line:\n{edited}");
        }
    }

    /// Every mutant of every parity fixture gets the replacement code
    /// StrykerJS prints for it, byte for byte.
    #[test]
    fn replacements_are_strykers_on_every_parity_fixture() {
        let mut compared = 0;
        let mut mismatches = Vec::new();
        for name in fixtures() {
            let source = fs::read_to_string(Path::new(FIXTURES).join(&name)).unwrap();
            let allocator = Allocator::default();
            let source_type = project_source_type(Path::new(&name)).unwrap();
            let parsed = Parser::new(&allocator, &source, source_type).parse();
            let mutants = crate::js_mutants::enumerate(&parsed.program, &source);
            let golden = golden(&name);
            assert_eq!(
                mutants.len(),
                golden.len(),
                "{name}: the enumeration's parity"
            );
            let texts = replacement_texts(&allocator, &parsed.program, &source, &mutants);
            for (index, ((mutant, text), entry)) in
                mutants.iter().zip(&texts).zip(&golden).enumerate()
            {
                assert_eq!(
                    (
                        mutant.mutator,
                        mutant.start,
                        mutant.end,
                        mutant.replacement.as_str()
                    ),
                    (
                        entry["mutator"].as_str().unwrap(),
                        pair(&entry["start"]),
                        pair(&entry["end"]),
                        entry["replacement"].as_str().unwrap()
                    ),
                    "{name} #{index}"
                );
                compared += 1;
                let expected = entry["text"].as_str().unwrap();
                if text.as_deref() != Some(expected) {
                    mismatches.push(format!(
                        "{name} #{index} {}:{}:{} {}: StrykerJS {expected:?}, Supercov {text:?}",
                        mutant.start.0, mutant.start.1, mutant.mutator, mutant.replacement
                    ));
                }
            }
        }
        assert!(compared >= 600, "{compared} mutants compared");
        assert!(
            mismatches.is_empty(),
            "{} of {compared} replacements differ from StrykerJS's:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    /// Every parity fixture instrumented in strong mode parses, lists the
    /// weak enumeration's mutants in its order, and places all of them.
    #[test]
    fn every_parity_fixture_is_switched_into_code_that_parses() {
        for name in fixtures() {
            let source = fs::read_to_string(Path::new(FIXTURES).join(&name)).unwrap();
            let output = strong(&source, &name);
            reparses(&output, &name);
            let golden = golden(&name);
            assert_eq!(output.mutants.len(), golden.len(), "{name}");
            let unplaced = output
                .mutants
                .iter()
                .filter(|mutant| mutant.unplaceable.is_some())
                .map(|mutant| format!("{} {:?}", mutant.id, mutant.unplaceable))
                .collect::<Vec<_>>();
            assert!(unplaced.is_empty(), "{name}: {unplaced:#?}");
            assert!(output.points.is_empty() && output.decisions.is_empty());
            // The file's name, in whichever quotes the copy was written with.
            assert!(
                ['"', '\'', '`']
                    .iter()
                    .any(|quote| output.code.contains(&format!(
                        "__supercovStrongSlot1({quote}{name}{quote}, {{}})"
                    ))),
                "{name}"
            );
            for index in 0..golden.len() {
                let test = format!("__supercovStrong.a === {index}");
                let switched = output.code.match_indices(&test).any(|(at, _)| {
                    !output.code[at + test.len()..].starts_with(|next: char| next.is_ascii_digit())
                });
                assert!(switched, "{name}: no switch for #{index}");
            }
        }
    }

    #[test]
    fn switches_take_the_documented_forms() {
        let output = strong(
            "export function f(a, b) {\n  if (a > b) g();\n  return a + b;\n}\nexport const h = (x) => x * 2;\n",
            "src/a.js",
        );
        reparses(&output, "src/a.js");
        let code = &output.code;
        assert!(
            code.contains("strongSlot as __supercovStrongSlot1"),
            "{code}"
        );
        assert!(
            code.contains("const __supercovStrong = __supercovStrongSlot1(\"src/a.js\", {});"),
            "{code}"
        );
        let index = |mutator: &str, descriptor: &str| {
            output
                .mutants
                .iter()
                .position(|mutant| mutant.mutator == mutator && mutant.replacement == descriptor)
                .unwrap_or_else(|| panic!("{mutator} {descriptor}: {:#?}", output.mutants))
        };
        let plus = index("ArithmeticOperator", "-");
        assert!(
            code.contains(&format!(
                "__supercovStrong.a === {plus} ? (__supercovStrong.h(), a - b) :"
            )),
            "{code}"
        );
        let call = index("CallExpression", "empty");
        assert!(
            code.contains(&format!("if (__supercovStrong.a === {call}) {{\n")),
            "{code}"
        );
        // The arrow keeps its name with its switch around it.
        let arrow = index("ArrowFunction", "undefined");
        assert!(code.contains("[\"h\"]"), "{code}");
        let mutant = |index: usize| &output.mutants[index];
        assert!(mutant(arrow).is_static);
        assert!(!mutant(plus).is_static);
        assert!(!mutant(index("ArithmeticOperator", "/")).is_static);
        assert!(
            output
                .mutants
                .iter()
                .all(|mutant| mutant.unplaceable.is_none())
        );
        let serialized = serde_json::to_value(mutant(arrow)).unwrap();
        assert_eq!(serialized["static"], true, "{serialized}");
        assert!(serialized.get("unplaceable").is_none());
    }

    /// A wrapped anonymous function keeps the name its place gives it, and
    /// gets none where its place gives none.
    #[test]
    fn a_wrapped_function_is_named_only_where_its_place_names_it() {
        let output = strong(
            "let f, g;\nf = (x) => x + 1;\n(g) = (x) => x - 1;\n",
            "src/d.js",
        );
        reparses(&output, "src/d.js");
        assert!(output.code.contains("[\"f\"]"), "{}", output.code);
        assert!(!output.code.contains("[\"g\"]"), "{}", output.code);
    }

    /// A body that declares a function at its top is not wrapped: the
    /// function would become its block's. Its switch goes ahead of its
    /// statements, which stay as they are.
    #[test]
    fn a_body_declaring_a_function_is_switched_ahead_of_its_statements() {
        let output = strong(
            "export function f() {\n  var g = 1;\n  function g() {}\n  return g + 1;\n}\n(h) = function () {};\n",
            "src/e.js",
        );
        reparses(&output, "src/e.js");
        let body = output
            .mutants
            .iter()
            .find(|mutant| mutant.mutator == "BlockStatement" && mutant.original.contains("var g"))
            .unwrap();
        assert!(body.unplaceable.is_none(), "{body:#?}");
        // The author's statements stay the body's own.
        assert!(
            output
                .code
                .contains("\t\treturn;\n\t} else {}\n\tvar g = 1;\n\tfunction g() {}\n"),
            "{}",
            output.code
        );
        assert!(
            output.code.contains("parenthesizedAssignmentValue"),
            "{}",
            output.code
        );
    }

    /// Where no ancestor can be wrapped without changing the program, the
    /// mutant is listed with the reason and gets no switch.
    #[test]
    fn a_mutant_with_no_placeable_ancestor_is_listed_as_such() {
        let output = strong(
            "const { [k + 1]: v } = o;\nfunction g() { const { [k - 1]: w } = o; return w; }\nwith (o) { p(1 + 2); }\nouter: for (;;) { break outer; }\n",
            "src/b.cjs",
        );
        reparses(&output, "src/b.cjs");
        let reason = |original: &str| {
            output
                .mutants
                .iter()
                .find(|mutant| mutant.original == original)
                .unwrap_or_else(|| panic!("{original}: {:#?}", output.mutants))
                .unplaceable
                .clone()
        };
        assert_eq!(reason("k + 1").as_deref(), Some(NO_PLACEABLE_ANCESTOR));
        // In a function, the body takes it.
        assert_eq!(reason("k - 1"), None);
        assert_eq!(reason("1 + 2").as_deref(), Some(WITH_STATEMENT));
        // A labelled loop is wrapped with its label.
        assert_eq!(reason("for (;;) { break outer; }"), None);
        assert!(
            output.code.contains("outer: for (; false;)"),
            "{}",
            output.code
        );
    }

    /// Next.js reads a route's segment config, and a middleware's `config`,
    /// without running them: their values stay literals, and their mutants
    /// are listed as unplaceable. A function's body there is code Next.js
    /// runs, and keeps its switches.
    #[test]
    fn next_static_exports_keep_their_values() {
        let reason = |output: &CandidateOutput, original: &str| {
            output
                .mutants
                .iter()
                .find(|mutant| mutant.original == original)
                .unwrap_or_else(|| panic!("{original}: {:#?}", output.mutants))
                .unplaceable
                .clone()
        };
        let page = strong(
            "export const dynamic = \"force-dynamic\";\nexport const revalidate = 60 > 1 ? 60 : 0;\nexport const config = { matcher: [\"/a\"] };\nexport const generateStaticParams = () => [\"x\"];\nconst runtime = \"edge\";\n",
            "app/page.ts",
        );
        reparses(&page, "app/page.ts");
        assert!(
            page.code
                .contains("export const dynamic = \"force-dynamic\""),
            "{}",
            page.code
        );
        assert_eq!(
            reason(&page, "\"force-dynamic\"").as_deref(),
            Some(NEXT_SEGMENT_CONFIG)
        );
        assert_eq!(
            reason(&page, "60 > 1").as_deref(),
            Some(NEXT_SEGMENT_CONFIG)
        );
        // `config` is read only from middleware, a proxy and `pages/`.
        assert_eq!(reason(&page, "[\"/a\"]"), None);
        assert_eq!(reason(&page, "[\"x\"]"), None);
        // Not exported: the module's own.
        assert_eq!(reason(&page, "\"edge\""), None);
        let proxy = strong(
            "export const config = { matcher: [\"/a\"] };\n",
            "src/proxy.ts",
        );
        assert_eq!(
            reason(&proxy, "[\"/a\"]").as_deref(),
            Some(NEXT_SEGMENT_CONFIG)
        );
        assert!(proxy.code.contains("matcher: [\"/a\"]"), "{}", proxy.code);
    }

    /// The arguments of a `next/font` loader's call and of `next/dynamic`'s
    /// stay as written: Next.js compiles those calls from their literals and
    /// refuses a switch there, failing the whole build. Their mutants are
    /// unplaceable; the same values elsewhere keep their switches.
    #[test]
    fn next_literal_arguments_keep_their_values() {
        let reason = |output: &CandidateOutput, original: &str| {
            output
                .mutants
                .iter()
                .find(|mutant| mutant.original == original)
                .unwrap_or_else(|| panic!("{original}: {:#?}", output.mutants))
                .unplaceable
                .clone()
        };
        let layout = strong(
            "import { Inter } from \"next/font/google\";\nimport localFont from \"next/font/local\";\nimport * as fonts from \"next/font/google\";\nimport dynamic from \"next/dynamic\";\nconst inter = Inter({ subsets: [\"latin\"], display: \"swap\" });\nconst brand = localFont({ src: \"./brand.woff2\" });\nconst mono = fonts.Roboto_Mono({ weight: \"400\" });\nconst Admin = dynamic(() => import(\"./admin\"), { ssr: false });\nconst other = make({ display: \"block\" });\n",
            "app/layout.tsx",
        );
        reparses(&layout, "app/layout.tsx");
        assert!(
            layout.code.contains("display: \"swap\"")
                && layout.code.contains("src: \"./brand.woff2\"")
                && layout.code.contains("weight: \"400\"")
                && layout.code.contains("ssr: false"),
            "{}",
            layout.code
        );
        for original in [
            "\"swap\"",
            "[\"latin\"]",
            "\"./brand.woff2\"",
            "\"400\"",
            "false",
        ] {
            assert_eq!(
                reason(&layout, original).as_deref(),
                Some(NEXT_LITERAL_ARGUMENT),
                "{original}"
            );
        }
        // A call of something else keeps its switches.
        assert_eq!(reason(&layout, "\"block\""), None);
        // Without the imports, the same calls are the module's own.
        let plain = strong(
            "const inter = Inter({ display: \"swap\" });\nconst Admin = dynamic(() => load(), { ssr: false });\n",
            "app/layout.tsx",
        );
        assert_eq!(reason(&plain, "\"swap\""), None);
        assert_eq!(reason(&plain, "false"), None);
    }

    /// The path an `import()` or a `require()` loads stays as written, so a
    /// bundler can read it: a template there keeps its text and its
    /// mutants get no switch. The call around it, and the code around the
    /// call, keep their switches.
    #[test]
    fn module_paths_stay_as_written() {
        let reason = |output: &CandidateOutput, original: &str| {
            output
                .mutants
                .iter()
                .find(|mutant| mutant.original == original)
                .unwrap_or_else(|| panic!("{original}: {:#?}", output.mutants))
                .unplaceable
                .clone()
        };
        let source = "export const load = (language, namespace) =>\n  import(`../locales/${language}/${namespace}.json`, { with: { type: \"json\" } });\nexport const legacy = (name) => require(`./legacy/${name}.js`, `second ${name}`);\nexport const label = (name) => `label ${name}`;\n";
        let loader = strong(source, "src/i18n.ts");
        reparses(&loader, "src/i18n.ts");
        assert!(
            loader
                .code
                .contains("import(`../locales/${language}/${namespace}.json`,")
                && loader.code.contains("require(`./legacy/${name}.js`,"),
            "{}",
            loader.code
        );
        for original in [
            "`../locales/${language}/${namespace}.json`",
            "`./legacy/${name}.js`",
        ] {
            assert_eq!(
                reason(&loader, original).as_deref(),
                Some(MODULE_PATH_ARGUMENT),
                "{original}"
            );
        }
        // A template that names no module, the import's options and a
        // require's later argument, and the function around the call, keep
        // their switches.
        assert_eq!(reason(&loader, "`label ${name}`"), None);
        assert_eq!(reason(&loader, "\"json\""), None);
        assert_eq!(reason(&loader, "`second ${name}`"), None);
        let around = loader
            .mutants
            .iter()
            .filter(|mutant| mutant.mutator == "ArrowFunction")
            .collect::<Vec<_>>();
        assert_eq!(around.len(), 3, "{:#?}", loader.mutants);
        assert!(
            around.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{around:#?}"
        );
    }

    /// A test of `process.env.NEXT_RUNTIME` stays as Next.js decides it at
    /// build time: no switch in it or around it in its function, so the
    /// edge bundle still drops the branch that imports a Node.js-only
    /// module. The branch's own code, and a function around it switched
    /// whole, keep their switches.
    #[test]
    fn next_runtime_tests_stay_decidable() {
        let reason = |output: &CandidateOutput, original: &str| {
            output
                .mutants
                .iter()
                .find(|mutant| mutant.original == original)
                .unwrap_or_else(|| panic!("{original}: {:#?}", output.mutants))
                .unplaceable
                .clone()
        };
        let instrumentation = strong(
            "export async function register() {\n  if (process.env.NEXT_RUNTIME === \"nodejs\") {\n    await import(\"./node-only\");\n    track(1 + 2);\n  }\n}\nexport const onEdge = () => process.env.NEXT_RUNTIME !== \"edge\" && ready();\nconst mode = process.env.MODE === \"x\";\n",
            "src/instrumentation.ts",
        );
        reparses(&instrumentation, "src/instrumentation.ts");
        assert!(
            instrumentation
                .code
                .contains("if (process.env.NEXT_RUNTIME === \"nodejs\")"),
            "{}",
            instrumentation.code
        );
        for original in [
            "\"nodejs\"",
            "process.env.NEXT_RUNTIME === \"nodejs\"",
            "\"edge\"",
            "process.env.NEXT_RUNTIME !== \"edge\" && ready()",
        ] {
            assert_eq!(
                reason(&instrumentation, original).as_deref(),
                Some(NEXT_RUNTIME_CONDITION),
                "{original}"
            );
        }
        // The branch's own code, a function around a test switched whole,
        // and another variable's test keep their switches.
        assert_eq!(reason(&instrumentation, "1 + 2"), None);
        assert_eq!(
            reason(
                &instrumentation,
                "() => process.env.NEXT_RUNTIME !== \"edge\" && ready()"
            ),
            None
        );
        assert_eq!(reason(&instrumentation, "\"x\""), None);
    }

    /// What is and is not such a call or such a test: a side-effect import
    /// of a `next/font` module names nothing; a loader reached through a
    /// member of a member, or a callee that is itself a call, is not one;
    /// the runtime compared from the right is a test, one read alone (here
    /// negated) is a test, and `NEXT_RUNTIME` read off anything but `process.env` is not;
    /// and a function inside a switched expression that does not hold the
    /// test does not keep it as written.
    #[test]
    fn next_rules_tell_their_cases_apart() {
        let reason = |output: &CandidateOutput, original: &str| {
            output
                .mutants
                .iter()
                .find(|mutant| mutant.original == original)
                .unwrap_or_else(|| panic!("{original}: {:#?}", output.mutants))
                .unplaceable
                .clone()
        };
        let calls = strong(
            "import \"next/font/google\";\nimport { pick } from \"lodash\";\nimport { Inter } from \"next/font/google\";\nconst inter = Inter({ display: \"swap\" });\nconst deep = config.fonts.Inter({ display: \"fallback\" });\nconst made = build()({ display: \"auto\" });\nconst picked = pick({ display: \"block\" });\n",
            "app/layout.tsx",
        );
        reparses(&calls, "app/layout.tsx");
        assert_eq!(
            reason(&calls, "\"swap\"").as_deref(),
            Some(NEXT_LITERAL_ARGUMENT)
        );
        for original in ["\"fallback\"", "\"auto\"", "\"block\""] {
            assert_eq!(reason(&calls, original), None, "{original}");
        }
        let tests = strong(
            "export const a = \"web\" === process.env.NEXT_RUNTIME;\nexport const b = env.NEXT_RUNTIME === \"a1\";\nexport const c = process.config.NEXT_RUNTIME === \"a2\";\nexport const d = other.env.NEXT_RUNTIME === \"a3\";\nexport const e = !process.env.NEXT_RUNTIME ? \"a6\" : \"a7\";\nexport const f = [() => 1, process.env.NEXT_RUNTIME === \"a8\"];\n",
            "src/instrumentation.ts",
        );
        reparses(&tests, "src/instrumentation.ts");
        for original in [
            "\"web\"",
            "!process.env.NEXT_RUNTIME",
            "[() => 1, process.env.NEXT_RUNTIME === \"a8\"]",
        ] {
            assert_eq!(
                reason(&tests, original).as_deref(),
                Some(NEXT_RUNTIME_CONDITION),
                "{original}"
            );
        }
        for original in ["\"a1\"", "\"a2\"", "\"a3\"", "\"a6\"", "\"a7\""] {
            assert_eq!(reason(&tests, original), None, "{original}");
        }
    }

    /// Strong mode instruments in place of the probes, and only when asked.
    #[test]
    fn strong_mode_is_off_unless_switched_on() {
        let source = "export const f = (a) => a + 1;\n";
        let measured = instrument_candidate(source, "src/c.js").unwrap();
        assert!(!measured.code.contains("__supercovStrong"));
        assert!(!measured.points.is_empty());
        let switched = strong(source, "src/c.js");
        assert!(switched.code.contains("__supercovStrong"));
        assert!(!switched.code.contains("registerProbeV2"));
    }

    /// A mutant of `mutator` and `descriptor` on the first `text` of
    /// `source`, as the enumeration would list one there.
    fn on(source: &str, text: &str, mutator: &'static str, descriptor: &str) -> LedgerMutant {
        let start = source
            .find(text)
            .unwrap_or_else(|| panic!("{text:?} in {source:?}")) as u32;
        LedgerMutant {
            span: Span::new(start, start + text.len() as u32),
            start: (1, 1),
            end: (1, 1),
            mutator,
            replacement: descriptor.to_owned(),
        }
    }

    /// `source` with `mutants` written in behind switches that read `r`,
    /// printed, and what strong mode says of each mutant.
    fn switched(
        source: &str,
        file: &str,
        mutants: &[LedgerMutant],
        kept: &HashSet<(u32, u32)>,
    ) -> (String, Vec<StrongMutant>) {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new(file)).unwrap();
        let mut program = Parser::new(&allocator, source, source_type).parse().program;
        let (placed, _) = place(&allocator, &mut program, file, mutants, "r", kept);
        let code = oxc_codegen::Codegen::new().build(&program).code;
        (code, placed)
    }

    fn parses(code: &str, file: &str) {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new(file)).unwrap();
        let parsed = Parser::new(&allocator, code, source_type).parse();
        assert!(parsed.errors.is_empty(), "{:?}\n{code}", parsed.errors);
    }

    /// Each mutant's replacement code, on `source` as written.
    fn texts(source: &str, file: &str, mutants: &[LedgerMutant]) -> Vec<Option<String>> {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new(file)).unwrap();
        let parsed = Parser::new(&allocator, source, source_type).parse();
        replacement_texts(&allocator, &parsed.program, source, mutants)
    }

    /// A mutator mutates only its own kinds of node: a node with the
    /// mutant's span but of another kind is not the mutant's.
    #[test]
    fn a_mutator_is_on_only_the_kinds_of_node_it_mutates() {
        let mutant = |mutator: &'static str, descriptor: &str| LedgerMutant {
            span: Span::default(),
            start: (1, 1),
            end: (1, 1),
            mutator,
            replacement: descriptor.to_owned(),
        };
        assert!(!accepts(
            &mutant("BooleanLiteral", "removed"),
            NodeKind::Binary
        ));
        assert!(!accepts(&mutant("StringLiteral", "empty"), NodeKind::Call));
        assert!(!accepts(
            &mutant("BlockStatement", "empty"),
            NodeKind::ExpressionStatement
        ));
        assert!(!accepts(
            &mutant("CallExpression", "empty"),
            NodeKind::Block
        ));
        // A private field's optional link is told from a property's by the
        // `#` its descriptor starts with.
        assert!(accepts(
            &mutant("OptionalChaining", ".#p"),
            NodeKind::PrivateField
        ));
        assert!(!accepts(
            &mutant("OptionalChaining", ".#p"),
            NodeKind::StaticMember
        ));
        // A Regex mutant is written where its pattern is.
        assert!(accepts(&mutant("Regex", "a"), NodeKind::RegExp));
        assert!(accepts(&mutant("Regex", "a"), NodeKind::StringLiteral));
        assert!(!accepts(&mutant("Regex", "a"), NodeKind::Call));
        // A mutator the schemata do not know is written nowhere.
        assert!(!accepts(&mutant("Unknown", "a"), NodeKind::Call));
    }

    /// Next.js reads `config` from every file under a `pages` directory,
    /// at the root of the project or below it, and from no other route.
    #[test]
    fn next_reads_config_from_every_file_under_pages() {
        assert!(next_static_exports("pages/api/a.ts").contains(&"config"));
        assert!(next_static_exports("src/pages/b.tsx").contains(&"config"));
        assert!(next_static_exports("src/middleware.ts").contains(&"config"));
        assert!(!next_static_exports("app/page.ts").contains(&"config"));
        assert!(next_static_exports("app/page.ts").contains(&"dynamic"));
    }

    /// A chain's last link is replaced inside its chain: a private field's
    /// link loses its `?`, a test is replaced whole, and a removed method
    /// leaves the chain that was its object, non-null assertion and all.
    #[test]
    fn a_chain_s_last_link_is_replaced_within_its_chain() {
        let source = "class A { #p = 1; read(o) { return o?.#p; } }\nif (a?.b!) f();\nconst t = a?.b!.trim();\ng?.();\n";
        let mutants = [
            on(source, "o?.#p", "OptionalChaining", ".#p"),
            on(source, "a?.b!", "ConditionalExpression", "true"),
            on(source, "a?.b!.trim()", "MethodExpression", "removed"),
            // A call of no method has no method to remove.
            on(source, "g?.()", "MethodExpression", "removed"),
        ];
        assert_eq!(
            texts(source, "src/c.ts", &mutants),
            [
                Some("o.#p".to_owned()),
                Some("true".to_owned()),
                Some("a?.b!".to_owned()),
                None
            ]
        );
    }

    /// Supercov writes the replacement of every mutant StrykerJS lists, and
    /// none for a descriptor no StrykerJS mutant has or a node that is not
    /// the mutant's kind: a parenthesized test is Babel's test without its
    /// parentheses, and a `for` with a test is not ConditionalExpression's.
    #[test]
    fn a_replacement_is_written_only_for_a_mutant_strykerjs_could_list() {
        let source = "x = a + b;\ny += 1;\nz = trim();\nw = s[\"toLowerCase\"]();\nv = s[\"trim\"]();\nif (e[0]) f();\nif ((h)) f();\nfor (; i;) {}\nclass K { #q; m() { if (this.#q) f(); } }\n";
        let mutants = [
            on(source, "a + b", "ArithmeticOperator", "%"),
            on(source, "y += 1", "AssignmentOperator", "**="),
            on(source, "trim()", "MethodExpression", "removed"),
            on(
                source,
                "s[\"toLowerCase\"]()",
                "MethodExpression",
                "toUpperCase",
            ),
            on(source, "s[\"trim\"]()", "MethodExpression", "removed"),
            on(source, "e[0]", "ConditionalExpression", "true"),
            on(source, "(h)", "ConditionalExpression", "true"),
            on(source, "for (; i;) {}", "ConditionalExpression", "false"),
            on(source, "this.#q", "ConditionalExpression", "false"),
        ];
        let text = |value: &str| Some(value.to_owned());
        assert_eq!(
            texts(source, "src/d.js", &mutants),
            [
                None,
                None,
                None,
                text("s.toUpperCase()"),
                text("s"),
                text("true"),
                None,
                None,
                text("false"),
            ]
        );
    }

    /// A mutator's replacement of a node of a kind it does not mutate is
    /// nothing, whatever the node.
    #[test]
    fn a_mutator_replaces_no_node_of_another_kind() {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new("src/x.js")).unwrap();
        let program = Parser::new(&allocator, "x;\n", source_type).parse().program;
        let Statement::ExpressionStatement(statement) = &program.body[0] else {
            panic!("an expression statement");
        };
        let ast = AstBuilder::new(&allocator);
        for (mutator, descriptor) in [("CallExpression", "empty"), ("OptionalChaining", ".x")] {
            let mutant = LedgerMutant {
                span: statement.expression.span(),
                start: (1, 1),
                end: (1, 1),
                mutator,
                replacement: descriptor.to_owned(),
            };
            assert!(
                expression_replacement(ast, &statement.expression, &mutant).is_none(),
                "{mutator}"
            );
        }
    }

    /// A parenthesized expression statement at the top of the program has
    /// nothing Babel sees between its expression and the program, and the
    /// expression takes the switch.
    #[test]
    fn a_top_level_parenthesized_expression_takes_its_own_switch() {
        let source = "(a + b);\n";
        let (code, placed) = switched(
            source,
            "src/p.js",
            &[on(source, "a + b", "ArithmeticOperator", "-")],
            &HashSet::default(),
        );
        assert_eq!(placed[0].unplaceable, None);
        assert!(placed[0].is_static);
        assert!(
            code.contains("r.a === 0 ? (r.h(), a - b) : a + b"),
            "{code}"
        );
    }

    /// A `case` that declares a lexical binding or a class is not wrapped,
    /// and its mutant goes on the `switch`. The `switch`'s copy holds only
    /// the switches that end before the mutated `case` starts: a later
    /// `case`'s switch, and a later statement's, become their originals.
    #[test]
    fn a_lexical_case_s_mutant_goes_on_its_switch() {
        let source = "switch (x) {\n  case 0: f(); break;\n  case 1: let y = 1; g(y); break;\n  case 2: class C {} h(C);\n  case 3: var z = 1;\n  case 4: i();\n}\n";
        let mutants = [
            on(
                source,
                "case 1: let y = 1; g(y); break;",
                "ConditionalExpression",
                "empty",
            ),
            on(
                source,
                "case 2: class C {} h(C);",
                "ConditionalExpression",
                "empty",
            ),
            on(
                source,
                "case 3: var z = 1;",
                "ConditionalExpression",
                "empty",
            ),
            on(source, "i();", "CallExpression", "empty"),
        ];
        let (code, placed) = switched(source, "src/s.js", &mutants, &HashSet::default());
        parses(&code, "src/s.js");
        assert!(
            placed.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{placed:?}"
        );
        // The `switch` is written three times: in the two copies and as
        // written. Only the original holds the later switches.
        assert_eq!(code.matches("switch (x)").count(), 3, "{code}");
        for index in 0..4 {
            let test = format!("r.a === {index}");
            assert_eq!(code.matches(&test).count(), 1, "{test}: {code}");
        }
    }

    /// In TypeScript a switch gives the checker the original's types alone:
    /// a replacement expression is `never`, and in a statement's copy what
    /// the function's own `return` and `yield` give is `never` too; a
    /// function or class in the copy keeps its own. JavaScript is written
    /// as before.
    #[test]
    fn a_typescript_switch_keeps_the_original_s_types() {
        let source = "export function f(x: number) {\n  switch (x) {\n    case 0: return \"zero\";\n    case 1: let y = x; return y;\n    default: return;\n  }\n}\nexport function* g(n: number) {\n  switch (n) {\n    case 0: yield n; yield; yield* [n]; const inner = () => { return n; }; function named() { return n; } class K { m() { return 1; } } break;\n    case 1: let q = n; h(q);\n  }\n}\nexport const s = (a: number, b: number) => a + b;\n";
        let mutants = [
            on(
                source,
                "case 1: let y = x; return y;",
                "ConditionalExpression",
                "empty",
            ),
            on(
                source,
                "case 1: let q = n; h(q);",
                "ConditionalExpression",
                "empty",
            ),
            on(source, "a + b", "ArithmeticOperator", "-"),
        ];
        let (code, placed) = switched(source, "src/t.ts", &mutants, &HashSet::default());
        parses(&code, "src/t.ts");
        assert!(
            placed.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{placed:?}"
        );
        for written in [
            "r.a === 2 ? (r.h(), a - b) as never : a + b",
            "return \"zero\" as never;",
            "return void 0 as never;",
            "yield n as never;",
            "yield void 0 as never;",
            "yield* [n] as never;",
        ] {
            assert!(code.contains(written), "{written}: {code}");
        }
        // Once in each copy, and as written.
        assert_eq!(code.matches("return \"zero\";").count(), 1, "{code}");
        assert_eq!(code.matches("return n;").count(), 4, "{code}");
        assert_eq!(code.matches("return 1;").count(), 2, "{code}");
        assert_eq!(code.matches("as never").count(), 6, "{code}");

        let script = source.replace(": number", "").replace("export ", "");
        let mutants = [
            on(
                &script,
                "case 1: let y = x; return y;",
                "ConditionalExpression",
                "empty",
            ),
            on(&script, "a + b", "ArithmeticOperator", "-"),
        ];
        let (code, _) = switched(&script, "src/t.js", &mutants, &HashSet::default());
        parses(&code, "src/t.js");
        assert!(!code.contains("never"), "{code}");
        assert!(
            code.contains("r.a === 1 ? (r.h(), a - b) : a + b"),
            "{code}"
        );
    }

    /// A `var` is wrapped where a lexical declaration is not, and a `declare
    /// var` is not: it declares what is defined elsewhere. A copy of a
    /// statement keeps the conditionals that are no switch, and a mutant
    /// with no replacement leaves its switch without a branch.
    #[test]
    fn a_var_takes_the_switch_its_binding_key_cannot() {
        let source = "var { [k + 1]: v } = [c !== 1 ? 1 : 2, c === d ? 3 : 4, c === 5 ? 5 : 6, c.a === 7 ? 7 : 8];\nvar { [k * 2]: u } = o;\nq = a + b;\n({ [k + 6]: t } = o);\nx = e[s.trim()];\nf(s.toLowerCase());\n";
        let mutants = [
            on(source, "k + 1", "ArithmeticOperator", "-"),
            on(source, "k * 2", "ArithmeticOperator", "%"),
            on(source, "a + b", "ArithmeticOperator", "%"),
            on(source, "k + 6", "ArithmeticOperator", "-"),
            on(source, "s.trim()", "MethodExpression", "removed"),
            on(source, "s.toLowerCase()", "MethodExpression", "toUpperCase"),
        ];
        let (code, placed) = switched(source, "src/v.js", &mutants, &HashSet::default());
        parses(&code, "src/v.js");
        assert!(
            placed.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{placed:?}"
        );
        assert!(code.contains("[k - 1]: v"), "{code}");
        for conditional in [
            "c !== 1 ? 1 : 2",
            "c === d ? 3 : 4",
            "c === 5 ? 5 : 6",
            "c.a === 7 ? 7 : 8",
        ] {
            assert_eq!(
                code.matches(conditional).count(),
                2,
                "{conditional}: {code}"
            );
        }
        assert!(!code.contains('%'), "{code}");
        assert!(
            !code.contains("r.a === 1") && !code.contains("r.a === 2"),
            "{code}"
        );
        assert!(code.contains("[k - 6]: t"), "{code}");
        // A link inside a computed member's property, or in an argument, is
        // no link of the chain it is in, and takes its own switch.
        assert!(
            code.contains("e[r.a === 4 ? (r.h(), s) : s.trim()]"),
            "{code}"
        );
        assert!(
            code.contains("f(r.a === 5 ? (r.h(), s.toUpperCase()) : s.toLowerCase())"),
            "{code}"
        );

        let ambient = "declare var { [k - 1]: w }: any;\n";
        let (_, placed) = switched(
            ambient,
            "src/w.ts",
            &[on(ambient, "k - 1", "ArithmeticOperator", "+")],
            &HashSet::default(),
        );
        assert_eq!(placed[0].unplaceable, Some(NO_PLACEABLE_ANCESTOR));
    }

    /// `new.target` cannot be swapped for a switch, and its statement takes
    /// the switch instead.
    #[test]
    fn a_meta_property_s_mutant_goes_on_its_statement() {
        let source = "function f() {\n  if (new.target) g();\n}\n";
        let (code, placed) = switched(
            source,
            "src/m.js",
            &[on(source, "new.target", "ConditionalExpression", "true")],
            &HashSet::default(),
        );
        parses(&code, "src/m.js");
        assert_eq!(placed[0].unplaceable, None);
        assert!(!placed[0].is_static);
        assert!(code.contains("if (true) g()"), "{code}");
    }

    /// An arrow's concise body is no statement and no body to Babel: a
    /// mutant on it goes on the arrow, which keeps its name.
    #[test]
    fn a_concise_body_s_mutant_goes_on_its_arrow() {
        let source = "const f = () => g();\n";
        let (code, placed) = switched(
            source,
            "src/f.js",
            &[on(source, "g()", "CallExpression", "empty")],
            &HashSet::default(),
        );
        assert_eq!(placed[0].unplaceable, None);
        assert!(placed[0].is_static);
        assert!(code.contains("r.a === 0"), "{code}");
        assert!(code.contains("}[\"f\"]"), "{code}");
    }

    /// Every place that names an anonymous function or class names it in
    /// its switch, and the places that name nothing leave it unnamed. A
    /// replacement that is no function is not named.
    #[test]
    fn a_wrapped_function_keeps_every_name_its_place_gives_it() {
        let source = concat!(
            "const a = function ({ [k + 1]: v }) { return v; };\n",
            "const B = class extends Base { m({ [k + 2]: w }) { return w; } };\n",
            "const o = { p: () => \"p\", \"q\": () => \"q\", 3: () => \"3\", [\"s\"]: () => \"s\" };\n",
            "class D { e = () => \"e\"; #g = () => \"g\"; static [\"h\"] = () => \"h\"; }\n",
            "const { i } = () => \"i\";\n",
            "let j; j += () => \"j\";\n",
            "const { l = () => \"l\" } = {};\n",
            "const [{ y2 } = () => \"y2\"] = [];\n",
            "function m(n = () => \"n\", { x } = () => \"x\") {}\n",
            "let p2; [p2 = () => \"p2\"] = [];\n",
            "[o.t = () => \"t\"] = [];\n",
            "const u = () => \"u\";\n",
            "export default () => \"default\";\n",
        );
        let mut mutants = vec![
            on(source, "k + 1", "ArithmeticOperator", "-"),
            on(source, "k + 2", "ArithmeticOperator", "-"),
            on(source, "() => \"u\"", "ConditionalExpression", "true"),
        ];
        for name in [
            "p", "q", "3", "s", "e", "g", "h", "i", "j", "l", "y2", "n", "x", "p2", "t", "default",
        ] {
            mutants.push(on(
                source,
                &format!("() => \"{name}\""),
                "ArrowFunction",
                "undefined",
            ));
        }
        let (code, placed) = switched(source, "src/n.js", &mutants, &HashSet::default());
        parses(&code, "src/n.js");
        assert!(
            placed.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{placed:?}"
        );
        for name in [
            "a", "B", "p", "q", "e", "#g", "l", "n", "p2", "u", "default",
        ] {
            assert!(code.contains(&format!("}}[\"{name}\"]")), "{name}: {code}");
        }
        for name in ["3", "s", "h", "i", "j", "y2", "x", "t"] {
            assert!(!code.contains(&format!("}}[\"{name}\"]")), "{name}: {code}");
        }
        assert!(code.contains("(r.h(), true)"), "{code}");
    }

    /// An object literal's method, accessor, async method or generator is
    /// no expression to Babel: a mutant in its parameters, or in a body
    /// that cannot be wrapped, goes on the object literal, which keeps every
    /// member's form. Switched off, the program runs as written; switched
    /// on, each member is still what it was.
    #[test]
    fn an_object_method_s_mutant_goes_on_its_object_literal() {
        let source = concat!(
            "const k = 1;\n",
            "const store = [];\n",
            "const o = {\n",
            "  m({ [k + 3]: v }) { return v; },\n",
            "  get g() { const { [k + 5]: w } = { 6: \"got\" }; function h() {} return h && w; },\n",
            "  set s({ [k + 4]: v }) { store.push(v); },\n",
            "  async a({ [k + 6]: v }) { return v; },\n",
            "  *gen({ [k + 7]: v }) { yield v; },\n",
            "};\n",
        );
        let mutants = [3, 5, 4, 6, 7]
            .map(|offset| on(source, &format!("k + {offset}"), "ArithmeticOperator", "-"));
        let (code, placed) = switched(source, "src/o.js", &mutants, &HashSet::default());
        parses(&code, "src/o.js");
        assert!(
            placed.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{placed:?}"
        );
        assert!(code.contains("const o = r.a === 0 ? (r.h(), {"), "{code}");
        // `k + 5` is in the getter's body, not its parameters: its switch
        // goes ahead of the body's statements (it declares `h`), so the
        // literal is copied for the other four.
        for form in ["m({", "get g()", "set s({", "async a({", "*gen({"] {
            assert_eq!(code.matches(form).count(), 5, "{form}: {code}");
        }
        assert!(code.contains("get g() {\n\t\tif (r.a === 1) {"), "{code}");
        assert!(!code.contains("m: ") && !code.contains("s: "), "{code}");

        let driver = concat!(
            "const kinds = Object.entries(Object.getOwnPropertyDescriptors(o)).map(([name, d]) =>",
            " name + \":\" + (d.get ? \"get\" : \"\") + (d.set ? \"set\" : \"\") + (d.value ? typeof d.value : \"\"));\n",
            "o.s = { 5: \"set\" };\n",
            "console.log(JSON.stringify({ kinds, m: o.m({ 4: \"m\" }), g: o.g, store,",
            " gen: [...o.gen({ 8: \"gen\" })], a: o.a({ 7: \"a\" }) instanceof Promise }));\n",
        );
        let run = |program: &str| {
            let output = std::process::Command::new("node")
                .arg("-e")
                .arg(format!("{program}{driver}"))
                .output()
                .expect("Node.js");
            assert!(
                output.status.success(),
                "{}\n{program}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<Value>(&output.stdout).expect("JSON")
        };
        let original = run(source);
        assert_eq!(
            original["kinds"],
            serde_json::json!(["m:function", "g:get", "s:set", "a:function", "gen:function"])
        );
        assert_eq!(original["store"], serde_json::json!(["set"]));
        let active = |index: i32| run(&format!("const r = {{ a: {index}, h() {{}} }};\n{code}"));
        assert_eq!(active(-1), original);
        for index in 0..5 {
            let switched_on = active(index);
            assert_eq!(switched_on["kinds"], original["kinds"], "#{index}");
            // The async method's value is a promise either way.
            if index != 3 {
                assert_ne!(switched_on, original, "#{index}");
            }
        }
    }

    /// A class member's key written without brackets takes no switch, and
    /// one in brackets does. A mutant in an instance accessor's value runs
    /// when an instance is made; in a static accessor's, or in a key, when
    /// the class is. A template's tag is no place for a switch.
    #[test]
    fn a_class_member_s_key_takes_a_switch_only_in_brackets() {
        let source = "class E {\n  \"x\"() {}\n  [k + 1]() {}\n  \"y\" = 1;\n  [k + 2] = 2;\n  accessor \"z\" = 3;\n  accessor [k + 3] = 4;\n  accessor w = k + 4;\n  static accessor v = k + 5;\n}\n(a || b)`t`;\n";
        let mut mutants = vec![
            on(source, "\"x\"", "StringLiteral", "empty"),
            on(source, "\"y\"", "StringLiteral", "empty"),
            on(source, "\"z\"", "StringLiteral", "empty"),
        ];
        for index in 1..=5 {
            mutants.push(on(
                source,
                &format!("k + {index}"),
                "ArithmeticOperator",
                "-",
            ));
        }
        mutants.push(on(source, "a || b", "LogicalOperator", "&&"));
        let (code, placed) = switched(source, "src/e.ts", &mutants, &HashSet::default());
        parses(&code, "src/e.ts");
        let reasons = placed
            .iter()
            .map(|mutant| mutant.unplaceable)
            .collect::<Vec<_>>();
        assert_eq!(
            reasons,
            [
                Some(NO_PLACEABLE_ANCESTOR),
                Some(NO_PLACEABLE_ANCESTOR),
                Some(NO_PLACEABLE_ANCESTOR),
                None,
                None,
                None,
                None,
                None,
                None,
            ]
        );
        let statics = placed[3..8]
            .iter()
            .map(|mutant| mutant.is_static)
            .collect::<Vec<_>>();
        assert_eq!(statics, [true, true, true, false, true]);
        assert!(code.contains("(r.h(), (a && b)`t`)"), "{code}");
    }

    /// A function whose source the program reads keeps its code, and its
    /// mutants are listed as such; a file with no mutants is left as it is;
    /// and a function in a Next.js static export is code Next.js runs.
    #[test]
    fn kept_functions_and_static_exports_keep_their_code() {
        let source = "export function f(a) {\n  return a + 1;\n}\n";
        let start = source.find("function").unwrap() as u32;
        let end = source.rfind('}').unwrap() as u32 + 1;
        let kept = [(start, end)].into_iter().collect::<HashSet<_>>();
        let (code, placed) = switched(
            source,
            "src/k.js",
            &[on(source, "a + 1", "ArithmeticOperator", "-")],
            &kept,
        );
        assert_eq!(placed[0].unplaceable, Some(FUNCTION_SOURCE));
        assert!(!placed[0].is_static);
        assert!(!code.contains("r.a"), "{code}");

        let (code, placed) = switched(source, "src/k.js", &[], &HashSet::default());
        assert!(placed.is_empty());
        assert!(code.contains("return a + 1;"), "{code}");

        let page = "export const revalidate = (() => 1 + 2)();\nexport const dynamic = \"auto\";\n";
        let (_, placed) = switched(
            page,
            "app/page.ts",
            &[
                on(page, "1 + 2", "ArithmeticOperator", "-"),
                on(page, "\"auto\"", "StringLiteral", "empty"),
            ],
            &HashSet::default(),
        );
        let reasons = placed
            .iter()
            .map(|mutant| mutant.unplaceable)
            .collect::<Vec<_>>();
        assert_eq!(reasons, [None, Some(NEXT_SEGMENT_CONFIG)]);
    }

    /// A tagged template's template is no expression slot: its mutants go
    /// on the tagged template, and only StringLiteral's replace it.
    #[test]
    fn a_tagged_template_s_template_is_replaced_on_its_tagged_template() {
        let source = "f(tag``, tag`x`);\n";
        let mutants = [
            on(source, "``", "StringLiteral", "Stryker was here!"),
            on(source, "`x`", "ConditionalExpression", "true"),
        ];
        let (code, placed) = switched(source, "src/t.js", &mutants, &HashSet::default());
        parses(&code, "src/t.js");
        assert!(
            placed.iter().all(|mutant| mutant.unplaceable.is_none()),
            "{placed:?}"
        );
        assert!(code.contains("(r.h(), tag`Stryker was here!`)"), "{code}");
        assert!(!code.contains("r.a === 1"), "{code}");
    }

    /// The behaviour check: on the parity fixtures Node runs as they are,
    /// running the strong copy with mutant `i` switched on gives what
    /// running StrykerJS's mutated program (its replacement code spliced
    /// into the source) gives, for every mutant, and with no mutant on it
    /// gives what the source gives.
    #[test]
    fn a_switched_on_mutant_behaves_as_strykers_mutated_program() {
        let directory = std::env::temp_dir().join(format!(
            "supercov-strong-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("runtime.mjs"),
            include_str!("../runtime-assets/javascript/runtime.mjs"),
        )
        .unwrap();
        fs::write(directory.join("harness.mjs"), HARNESS).unwrap();
        let mut expected = 0;
        let mut cases = Vec::new();
        for (name, driver) in [
            ("operators.ts", OPERATORS_DRIVER),
            ("module.mjs", MODULE_DRIVER),
        ] {
            let source = fs::read_to_string(Path::new(FIXTURES).join(name)).unwrap();
            let output = strong(&source, name);
            let allocator = Allocator::default();
            let source_type = project_source_type(Path::new(name)).unwrap();
            let parsed = Parser::new(&allocator, &source, source_type).parse();
            let ledger = crate::js_mutants::enumerate(&parsed.program, &source);
            let golden = golden(name);
            assert_eq!(ledger.len(), golden.len());
            let mutants = ledger
                .iter()
                .zip(&golden)
                .enumerate()
                .map(|(index, (mutant, entry))| {
                    let text = entry["text"].as_str().unwrap();
                    let mutated = format!(
                        "{}{text}{}",
                        &source[..mutant.span.start as usize],
                        &source[mutant.span.end as usize..]
                    );
                    serde_json::json!({
                        "index": index,
                        "id": output.mutants[index].id,
                        "source": mutated,
                    })
                })
                .collect::<Vec<_>>();
            expected += mutants.len();
            cases.push(serde_json::json!({
                "file": name,
                "typescript": name.ends_with(".ts"),
                "original": source,
                "strong": output.code,
                "driver": driver,
                "mutants": mutants,
            }));
        }
        let input = directory.join("input.json");
        fs::write(&input, serde_json::to_vec(&cases).unwrap()).unwrap();
        let result = std::process::Command::new("node")
            .arg("--experimental-vm-modules")
            .arg("--no-warnings")
            .arg(directory.join("harness.mjs"))
            .arg(&input)
            .output()
            .expect("Node.js for the behaviour check");
        let _ = fs::remove_dir_all(&directory);
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let report: Value = serde_json::from_slice(&result.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&result.stdout)));
        let mismatches = report["mismatches"].as_array().unwrap();
        assert!(
            mismatches.is_empty(),
            "{} of {} mutants behave otherwise than StrykerJS's program:\n{}",
            mismatches.len(),
            report["compared"],
            serde_json::to_string_pretty(mismatches).unwrap()
        );
        assert_eq!(report["compared"].as_u64(), Some(expected as u64));
        // Some mutants change what the drivers see, and some loop forever.
        assert!(report["killed"].as_u64().unwrap() > 100, "{report}");
        assert!(report["timeouts"].as_u64().unwrap() > 0, "{report}");
    }

    /// Runs each case's original, its strong copy with no mutant on, and for
    /// each mutant StrykerJS's mutated program beside the strong copy with
    /// that mutant on, each as a fresh module in a fresh context, and prints
    /// what differs.
    const HARNESS: &str = r#"
import vm from "node:vm";
import { readFileSync } from "node:fs";
import * as nodeModule from "node:module";
const runtime = await import(new URL("./runtime.mjs", import.meta.url).href);
runtime.setMutantHitLimit(1e6);
const cases = JSON.parse(readFileSync(process.argv[2], "utf8"));
const strip = (typescript, code) => typescript ? nodeModule.stripTypeScriptTypes(code, { mode: "strip" }) : code;
function classify(error) {
  if (runtime.isMutantTimeout(error) || /timed out/.test(String(error?.message))) return "timeout";
  return `error:${error?.name ?? typeof error}`;
}
async function run(item, code) {
  const context = vm.createContext({});
  // Three Counter/range mutants yield forever. Spreading them into an
  // array can exhaust V8 before the VM deadline. Past a million yields
  // keep running the same generator under that deadline without growing
  // the array. A finite iterator must never have a truncated comparison.
  vm.runInContext(`
    globalThis.__logs = [];
    {
      const proto = Object.getPrototypeOf(Object.getPrototypeOf(function* () {}()));
      const next = proto.next;
      let yields = 0;
      proto.next = function (...args) {
        const step = next.apply(this, args);
        if (!step.done && ++yields > 1e6) {
          while (!next.call(this).done) {}
          globalThis.__truncated = true;
        }
        return step;
      };
    }
  `, context);
  context.console = { log: (...args) => context.__logs.push(args.map(String).join(" ")), error: (...args) => context.__logs.push("error " + args.map(String).join(" ")) };
  const synthetic = (values) => new vm.SyntheticModule(Object.keys(values), function () {
    for (const [key, value] of Object.entries(values)) this.setExport(key, value);
  }, { context });
  const fixture = new vm.SourceTextModule(code, {
    context,
    identifier: item.file,
    initializeImportMeta(meta) { meta.url = `file:///project/${item.file}`; },
  });
  const driver = new vm.SourceTextModule(`import * as m from "fixture";\n${item.driver}`, { context });
  const link = async (specifier) => {
    if (specifier === "fixture") return fixture;
    if (specifier === "virtual:supercov-runtime") return synthetic({ mcdcBegin: runtime.mcdcBegin, strongSlot: runtime.strongSlot });
    if (specifier === "node:process") return synthetic({ argv: ["node", item.file, "2", "--verbose"] });
    throw new Error(`unexpected import ${specifier}`);
  };
  try {
    await driver.link(link);
    await driver.evaluate({ timeout: 1500 });
  } catch (error) {
    return classify(error);
  } finally {
    if (context.__truncated) throw new Error("finite generator exceeded the parity fixture's yield budget");
  }
  return context.__outcome;
}
const mismatches = [];
let compared = 0, killed = 0, timeouts = 0;
for (const item of cases) {
  const strong = strip(item.typescript, item.strong);
  runtime.clearActiveMutant();
  const original = await run(item, strip(item.typescript, item.original));
  const unswitched = await run(item, strong);
  if (typeof original !== "string" || original.startsWith("error") || original === "timeout")
    mismatches.push({ file: item.file, original });
  if (unswitched !== original) mismatches.push({ file: item.file, mutant: null, original, strong: unswitched });
  for (const mutant of item.mutants) {
    runtime.clearActiveMutant();
    let stryker;
    try {
      stryker = await run(item, strip(item.typescript, mutant.source));
    } catch (error) {
      stryker = `error:${error?.name}`;
    }
    runtime.setActiveMutant(item.file, mutant.index);
    const switched = await run(item, strong);
    runtime.clearActiveMutant();
    compared++;
    if (stryker !== original) killed++;
    if (stryker === "timeout") timeouts++;
    if (stryker !== switched) mismatches.push({ file: item.file, index: mutant.index, id: mutant.id, stryker, strong: switched });
  }
}
process.stdout.write(JSON.stringify({ compared, killed, timeouts, mismatches }));
"#;

    const OPERATORS_DRIVER: &str = r#"
const out = [];
const run = (label, call) => {
  try {
    out.push([label, "ok", call()]);
  } catch (error) {
    if (error && error.code === "SUPERCOV_MUTANT_TIMEOUT") throw error;
    out.push([label, "error", error && error.name]);
  }
};
const replacer = (key, value) => {
  if (value === undefined) return "<undefined>";
  if (typeof value === "function") return `<function ${value.name}>`;
  if (typeof value === "bigint") return `${value}n`;
  if (typeof value === "number" && !Number.isFinite(value)) return String(value);
  if (typeof value === "symbol") return value.toString();
  return value;
};
for (const [a, b] of [[0, 0], [1, 2], [3, 4], [-2, 5], [10, 1], [2, 2]]) {
  run("arithmetic", () => m.arithmetic(a, b, "lbl"));
  for (const other of [null, undefined, a, String(a), new Date(0)]) run("equality", () => m.equality(a, other));
}
for (const a of [true, false, 0, 1, 3]) for (const b of [true, false, null]) for (const c of [undefined, "x", "y"]) run("logical", () => m.logical(a, b, c));
for (const [input, name] of [[0, "a"], [7, "bb"], [-3, ""], [100, "x"]]) run("assignment", () => m.assignment(input, name));
for (const values of [[], [0], [1, 2], [5, 0, 3]]) run("unary", () => m.unaryAndUpdate([...values]));
for (const flag of [true, false]) run("booleans", () => m.booleans(flag));
for (const [items, limit] of [[[], 0], [[], 11], [[1], 0], [[1, 2, 3], 5], [[4], 1], [[2, 2], 2], [[0, 5], -1], [[3], 20], [[1], 3]]) run("conditions", () => m.conditions([...items], limit));
for (const kind of ["a", "b", "c", "d", "e", "", "xyz"]) run("switches", () => m.switches(kind));
globalThis.__outcome = JSON.stringify({ out, logs: globalThis.__logs }, replacer);
"#;

    const MODULE_DRIVER: &str = r#"
const out = [];
const run = (label, call) => {
  try {
    out.push([label, "ok", call()]);
  } catch (error) {
    if (error && error.code === "SUPERCOV_MUTANT_TIMEOUT") throw error;
    out.push([label, "error", error && error.name]);
  }
};
const replacer = (key, value) => {
  if (value === undefined) return "<undefined>";
  if (typeof value === "function") return `<function ${value.name}>`;
  if (typeof value === "bigint") return `${value}n`;
  if (typeof value === "number" && !Number.isFinite(value)) return String(value);
  if (typeof value === "symbol") return value.toString();
  return value;
};
run("counter", () => { const counter = new m.Counter(2); const bumped = counter.increment(); return [bumped, counter.count, [...counter], m.Counter.instances]; });
run("counter from zero", () => { const counter = new m.Counter(); return [counter.count, [...counter], counter.increment()]; });
run("exports", () => [m.meta, m.total, m.spread, m.sequence, m.voided, m.deleted, m.typeOf, m.bigint, m.regex]);
run("names", () => [m.lazy.name, typeof m.lazy, m.load.name, m.Counter.name]);
globalThis.__outcome = JSON.stringify({ out, logs: globalThis.__logs }, replacer);
"#;
}
