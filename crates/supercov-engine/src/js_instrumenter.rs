//! First oxc-backed vertical slice of the Rust JavaScript instrumenter.
//!
//! This candidate reports and instruments the complete frozen JavaScript
//! denominator, including semantic-safety boundaries and exact wide-decision
//! fallback. It remains private until its generated runtime import, evidence
//! transport, and attribution behavior are defined by Supercov's frozen contracts.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use oxc_allocator::{Allocator, CloneIn, TakeIn};
use oxc_ast::{
    AstBuilder, AstKind, NONE,
    ast::{
        Argument, ArrayExpressionElement, ArrowFunctionExpression, AssignmentExpression,
        AssignmentPattern, AssignmentTarget, BindingPattern, BlockStatement, CallExpression,
        CatchClause, ChainElement, ChainExpression, Class, ComputedMemberExpression,
        ConditionalExpression, Declaration, DoWhileStatement, ExportDefaultDeclarationKind,
        Expression, ExpressionStatement, ForInStatement, ForOfStatement, ForStatement,
        ForStatementLeft, FormalParameter, FormalParameterKind, FormalParameters, Function,
        FunctionBody, IfStatement, ImportDeclarationSpecifier, ImportOrExportKind, JSXExpression,
        JSXExpressionContainer, LabeledStatement, LogicalExpression, NewExpression,
        PrivateFieldExpression, Program, PropertyKey, PropertyKind, Statement, StaticBlock,
        StaticMemberExpression, SwitchCase, SwitchStatement, TSGlobalDeclaration,
        TSModuleDeclaration, TryStatement, VariableDeclaration, VariableDeclarationKind,
        VariableDeclarator, WhileStatement, WithStatement,
    },
};
use oxc_ast_visit::{Visit, VisitMut, walk, walk_mut};
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, GetSpanMut, SourceType, Span};
use oxc_syntax::{
    number::NumberBase,
    operator::{AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator},
    scope::ScopeFlags,
    symbol::SymbolId,
};
use oxc_traverse::{Ancestor, Traverse, TraverseCtx, traverse_mut};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateDecision {
    pub id: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub conditions: Vec<String>,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidatePoint {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateBranchAlternative {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateBranch {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub alternatives: Vec<CandidateBranchAlternative>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateOutput {
    pub engine: String,
    pub complete: bool,
    pub supported_surface: String,
    pub code: String,
    pub map: Option<serde_json::Value>,
    pub decisions: Vec<CandidateDecision>,
    pub points: Vec<CandidatePoint>,
    /// Source statements erased by the selected TypeScript import policy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_statements: Vec<CandidatePoint>,
    pub branches: Vec<CandidateBranch>,
    /// The ids the module's probes are numbered by, which the module itself
    /// does not carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_table: Option<ProbeTable>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<CandidateRuntime>,
    pub coverage_limitations: Vec<CandidateLimitation>,
    pub limitations: Vec<String>,
    /// StrykerJS's mutants of the file, each linked to the points, decisions,
    /// branches and probes that decide it; only while `mutants_enabled`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutants: Vec<crate::js_mutant_links::CandidateMutant>,
    /// What the copy is made of, for a pass over it
    /// ([`track_measured_assertions`]).
    #[serde(skip)]
    pub(crate) pieces: Vec<crate::js_copy::Piece>,
}

/// A module's points and decisions in the order its probes number them.
/// Evidence names a probe `~p<key>.<place>` or `~d<key>.<place>`, and the
/// report reads the id at that place: the module ships the key alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProbeTable {
    pub key: String,
    pub points: Vec<String>,
    pub decisions: Vec<String>,
    /// Places whose probe was dropped for the one right before it, as
    /// `[place, leader]`: the leader's hit is the place's as well.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follows: Vec<[usize; 2]>,
}

impl ProbeTable {
    /// The key is a digest of the file and both lists, so a module built
    /// again from the same source -- a bundler's cache -- names the same
    /// table, and two different tables never share a key.
    pub fn new(
        file: &str,
        points: Vec<String>,
        decisions: Vec<String>,
        follows: Vec<[usize; 2]>,
    ) -> Self {
        // SipHash, not SHA-256: the key only tells one run's tables apart,
        // as a 64-bit digest of either would, and on a CPU without SHA
        // instructions hashing every id a second time with SHA-256 cost
        // instrumentation time. The ids themselves stay SHA-256 digests.
        use std::hash::Hasher as _;
        let mut digest = siphasher::sip::SipHasher13::new();
        for part in [file]
            .into_iter()
            .chain(points.iter().map(String::as_str))
            .chain(["\0"])
            .chain(decisions.iter().map(String::as_str))
        {
            digest.write_u64(part.len() as u64);
            digest.write(part.as_bytes());
        }
        // Which probes were dropped is part of the table: one module built
        // with them and one without must not share a key.
        for [place, leader] in &follows {
            digest.write_u64(*place as u64);
            digest.write_u64(*leader as u64);
        }
        let key = format!("{:016x}", digest.finish());
        Self {
            key,
            points,
            decisions,
            follows,
        }
    }
}

/// Drops each statement probe that comes after another statement probe in
/// the same list with nothing between them but statements that always run
/// to their end (`completes_normally`), and returns the dropped places beside
/// the probe that stays. Nothing between them can throw, jump or wait, and
/// nothing can jump in between them, so the second runs exactly when the
/// first does, in the same phase: a function's entry and its first
/// statement, a statement and the next, the probes around `const n = 0;` or
/// `export const f = () => …;`. The report gives the first's hits to both;
/// the module carries a probe fewer, which a bundler handles and the browser
/// parses, compiles and runs on every load.
///
/// Both probes must be statement points, each named by that one call in the
/// module and by an id no other place has: a place another call names can
/// be hit without its neighbour, and one whose id repeats is recorded under
/// the first place with that id.
///
/// The merge is made on the last walk over the program,
/// `AssertedTargetTransformer`'s, rather than on a walk of its own; this
/// sets it up.
fn adjacent_probe_merger(
    hit: &str,
    named: &PlacesNamed,
    repeated: &[usize],
) -> AdjacentProbeMerger {
    let mut mergeable = named
        .counts
        .iter()
        .map(|count| *count == 1)
        .collect::<Vec<_>>();
    for place in repeated {
        if let Some(entry) = mergeable.get_mut(*place) {
            *entry = false;
        }
    }
    AdjacentProbeMerger {
        hit: hit.to_owned(),
        mergeable,
        follows: Vec::new(),
    }
}

/// By place, how many calls name each statement point: `(file, place)` to a
/// runtime helper, or `place` to the file's own bound hit. Counted on the
/// request-phase walk, after which nothing adds a probe, rather than on a
/// walk of its own.
struct PlacesNamed {
    file: String,
    hit: String,
    /// Helpers called with the file and a number that is no point: a
    /// decision, a selection tree or a default's slot. Counted as naming the
    /// point of that number, they kept a statement probe from merging with
    /// the probe before it in every module with a decision.
    others: Vec<String>,
    counts: Vec<u32>,
}

impl PlacesNamed {
    fn count(&mut self, call: &CallExpression<'_>) {
        if matches!(&call.callee, Expression::Identifier(callee) if self.others.iter().any(|other| callee.name == other.as_str()))
        {
            return;
        }
        let bound = matches!(&call.callee, Expression::Identifier(callee) if callee.name == self.hit.as_str());
        let place = if bound {
            bound_place_argument(call)
        } else {
            place_argument(call, &self.file)
        };
        if let Some(count) = place.and_then(|place| self.counts.get_mut(place)) {
            *count += 1;
        }
    }
}

// For the parts the request-phase walk leaves alone.
impl<'a> Visit<'a> for PlacesNamed {
    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        self.count(call);
        walk::walk_call_expression(self, call);
    }
}

/// The place a call names after the file, as in `hit(file, place)`.
fn place_argument(call: &CallExpression<'_>, file: &str) -> Option<usize> {
    let [first, second, ..] = call.arguments.as_slice() else {
        return None;
    };
    let Argument::Identifier(identifier) = first else {
        return None;
    };
    if identifier.name != file {
        return None;
    }
    let Argument::NumericLiteral(number) = second else {
        return None;
    };
    // A numeric literal is never negative: `-1` is a negation of one.
    (number.value.fract() == 0.0).then_some(number.value as usize)
}

/// The place of a statement probe, `hit(place);` or, in a loop,
/// `hits[place] === clock.e || hit(place);`.
fn statement_probe_place(statement: &Statement<'_>, hit: &str) -> Option<usize> {
    let Statement::ExpressionStatement(statement) = statement else {
        return None;
    };
    let call = match &statement.expression {
        Expression::CallExpression(call) => call,
        Expression::LogicalExpression(logical) => {
            if logical.operator != LogicalOperator::Or {
                return None;
            }
            let Expression::BinaryExpression(seen) = &logical.left else {
                return None;
            };
            if seen.operator != BinaryOperator::StrictEquality {
                return None;
            }
            let Expression::CallExpression(call) = &logical.right else {
                return None;
            };
            call
        }
        _ => return None,
    };
    let Expression::Identifier(callee) = &call.callee else {
        return None;
    };
    if callee.name != hit {
        return None;
    }
    bound_place_argument(call)
}

/// The place `hit(place)` names, its only argument.
fn bound_place_argument(call: &CallExpression<'_>) -> Option<usize> {
    let [Argument::NumericLiteral(number)] = call.arguments.as_slice() else {
        return None;
    };
    // A numeric literal is never negative: `-1` is a negation of one.
    (number.value.fract() == 0.0).then_some(number.value as usize)
}

struct AdjacentProbeMerger {
    hit: String,
    /// By place: a statement point named once, by an id no other place has.
    mergeable: Vec<bool>,
    follows: Vec<[usize; 2]>,
}

impl AdjacentProbeMerger {
    /// Merges one list whose own lists are merged already.
    fn merge<'a>(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let mergeable = |place: usize| self.mergeable.get(place) == Some(&true);
        let mut leader = None;
        let mut keep = Vec::new();
        // The names earlier statements of this list declared: by the time a
        // later statement of the list runs, each is initialized.
        let mut declared = Vec::new();
        for (index, statement) in statements.iter().enumerate() {
            let place = statement_probe_place(statement, &self.hit);
            match (leader, place) {
                (Some(first), Some(place)) if mergeable(first) && mergeable(place) => {
                    if keep.is_empty() {
                        keep = vec![true; statements.len()];
                    }
                    keep[index] = false;
                    self.follows.push([place, first]);
                }
                (_, Some(_)) => leader = place,
                // A statement that cannot throw or jump runs to its end
                // whenever it starts: the probe after it runs exactly when
                // the one before it does.
                (_, None) if completes_normally(statement, &declared) => {}
                (_, None) => leader = None,
            }
            declared_names(statement, &mut declared);
        }
        if keep.is_empty() {
            return;
        }
        let mut index = 0;
        statements.retain(|_| {
            index += 1;
            keep[index - 1]
        });
    }
}

/// Whether a statement can only end by leaving: a `return`, `throw`,
/// `break` or `continue`, alone or last in its block. Whatever follows it in
/// its list then runs only where it did not.
fn never_completes(statement: &Statement<'_>) -> bool {
    match statement {
        Statement::ReturnStatement(_)
        | Statement::ThrowStatement(_)
        | Statement::BreakStatement(_)
        | Statement::ContinueStatement(_) => true,
        Statement::BlockStatement(block) => block.body.last().is_some_and(never_completes),
        _ => false,
    }
}

/// Whether a statement, once started, always runs to its end without
/// running anything of the program's: nothing in it can throw, jump, wait or
/// call. A binding of plain names to literals, functions and names declared
/// earlier in the same list; a function's or a type's declaration, which
/// does nothing where it stands; an export of names; an empty statement.
/// `var` with a value is left out: at a script's top level it assigns to the
/// global object, which can refuse it. Imports are left out of `declared`:
/// an imported binding can be uninitialized in a cycle.
fn completes_normally(statement: &Statement<'_>, declared: &[&str]) -> bool {
    match statement {
        Statement::EmptyStatement(_)
        | Statement::FunctionDeclaration(_)
        | Statement::TSTypeAliasDeclaration(_)
        | Statement::TSInterfaceDeclaration(_) => true,
        Statement::VariableDeclaration(declaration) => {
            binding_completes_normally(declaration, declared)
        }
        Statement::ExportNamedDeclaration(export) => match &export.declaration {
            None => true,
            Some(Declaration::VariableDeclaration(declaration)) => {
                binding_completes_normally(declaration, declared)
            }
            Some(
                Declaration::FunctionDeclaration(_)
                | Declaration::TSTypeAliasDeclaration(_)
                | Declaration::TSInterfaceDeclaration(_),
            ) => true,
            Some(_) => false,
        },
        _ => false,
    }
}

/// `let`, `const` or a bare `var` whose every name is plain and whose every
/// value cannot throw.
fn binding_completes_normally(declaration: &VariableDeclaration<'_>, declared: &[&str]) -> bool {
    let kind_allows = |has_value: bool| match declaration.kind {
        VariableDeclarationKind::Let | VariableDeclarationKind::Const => true,
        VariableDeclarationKind::Var => !has_value,
        _ => false,
    };
    !declaration.declare
        && declaration.declarations.iter().all(|declarator| {
            matches!(declarator.id, BindingPattern::BindingIdentifier(_))
                && kind_allows(declarator.init.is_some())
                && declarator
                    .init
                    .as_ref()
                    .is_none_or(|value| evaluates_without_throwing(value, declared))
        })
}

/// An expression whose evaluation can neither throw nor run code: a
/// literal, a function made but not called, a name of `declared`, and
/// arrays and objects of those with nothing computed or spread.
fn evaluates_without_throwing(expression: &Expression<'_>, declared: &[&str]) -> bool {
    match expression {
        Expression::NumericLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_)
        | Expression::ArrowFunctionExpression(_)
        | Expression::FunctionExpression(_) => true,
        Expression::TemplateLiteral(template) => template.expressions.is_empty(),
        Expression::Identifier(identifier) => declared.contains(&identifier.name.as_str()),
        // `-1`, `!0`, `void 0`; `+` on a BigInt throws.
        Expression::UnaryExpression(unary) => match unary.operator {
            UnaryOperator::UnaryNegation | UnaryOperator::LogicalNot | UnaryOperator::Void => {
                matches!(
                    unary.argument,
                    Expression::NumericLiteral(_)
                        | Expression::BigIntLiteral(_)
                        | Expression::StringLiteral(_)
                        | Expression::BooleanLiteral(_)
                        | Expression::NullLiteral(_)
                )
            }
            UnaryOperator::UnaryPlus => matches!(unary.argument, Expression::NumericLiteral(_)),
            _ => false,
        },
        Expression::ArrayExpression(array) => array.elements.iter().all(|element| match element {
            ArrayExpressionElement::Elision(_) => true,
            ArrayExpressionElement::SpreadElement(_) => false,
            element => element
                .as_expression()
                .is_some_and(|element| evaluates_without_throwing(element, declared)),
        }),
        Expression::ObjectExpression(object) => object.properties.iter().all(|property| {
            let oxc_ast::ast::ObjectPropertyKind::ObjectProperty(property) = property else {
                return false;
            };
            !property.computed && evaluates_without_throwing(&property.value, declared)
        }),
        Expression::ParenthesizedExpression(inner) => {
            evaluates_without_throwing(&inner.expression, declared)
        }
        Expression::TSAsExpression(inner) => {
            evaluates_without_throwing(&inner.expression, declared)
        }
        Expression::TSSatisfiesExpression(inner) => {
            evaluates_without_throwing(&inner.expression, declared)
        }
        Expression::TSNonNullExpression(inner) => {
            evaluates_without_throwing(&inner.expression, declared)
        }
        Expression::TSTypeAssertion(inner) => {
            evaluates_without_throwing(&inner.expression, declared)
        }
        _ => false,
    }
}

/// The plain names a statement of a list declares, for the statements after
/// it: its `let`, `const` and `var` names, its function and its class.
fn declared_names<'s>(statement: &'s Statement<'_>, names: &mut Vec<&'s str>) {
    let declaration = match statement {
        Statement::ExportNamedDeclaration(export) => match &export.declaration {
            Some(Declaration::VariableDeclaration(declaration)) => Some(&**declaration),
            Some(Declaration::FunctionDeclaration(function)) => {
                names.extend(function.id.as_ref().map(|id| id.name.as_str()));
                None
            }
            Some(Declaration::ClassDeclaration(class)) => {
                names.extend(class.id.as_ref().map(|id| id.name.as_str()));
                None
            }
            _ => None,
        },
        Statement::VariableDeclaration(declaration) => Some(&**declaration),
        Statement::FunctionDeclaration(function) => {
            names.extend(function.id.as_ref().map(|id| id.name.as_str()));
            None
        }
        Statement::ClassDeclaration(class) => {
            names.extend(class.id.as_ref().map(|id| id.name.as_str()));
            None
        }
        _ => None,
    };
    for declarator in declaration.into_iter().flat_map(|d| d.declarations.iter()) {
        if let BindingPattern::BindingIdentifier(id) = &declarator.id {
            names.push(id.name.as_str());
        }
    }
}

/// Writes the table's key into the module's registration,
/// `const <file> = registerProbeV2({ key: "", ... })` at the top level.
fn set_registration_key<'a>(
    ast: AstBuilder<'a>,
    program: &mut Program<'a>,
    probe_file: &str,
    key: &str,
) -> Result<(), CandidateError> {
    let registration = program.body.iter_mut().find_map(|statement| {
        let Statement::VariableDeclaration(declaration) = statement else {
            return None;
        };
        let declarator = declaration.declarations.first_mut()?;
        if declarator.id.get_binding_identifier()?.name != probe_file {
            return None;
        }
        let Some(Expression::CallExpression(call)) = declarator.init.as_mut() else {
            return None;
        };
        let Some(Argument::ObjectExpression(object)) = call.arguments.first_mut() else {
            return None;
        };
        object.properties.iter_mut().find_map(|property| {
            let oxc_ast::ast::ObjectPropertyKind::ObjectProperty(property) = property else {
                return None;
            };
            let property = &mut **property;
            match (&property.key, &mut property.value) {
                (PropertyKey::StaticIdentifier(name), Expression::StringLiteral(value))
                    if name.name == "key" =>
                {
                    Some(value)
                }
                _ => None,
            }
        })
    });
    let Some(value) = registration else {
        return Err(CandidateError::Internal(
            "the probe registration was not found to write its key into".to_string(),
        ));
    };
    value.value = ast.str(key);
    Ok(())
}

/// Each place whose id an earlier place has, beside that first place, flat.
fn repeated_places(ids: &[String]) -> Vec<usize> {
    // Called on every module's ids: a hasher made for short keys, not
    // SipHash, which was most of what this cost.
    let mut first = rustc_hash::FxHashMap::<&str, usize>::with_capacity_and_hasher(
        ids.len(),
        Default::default(),
    );
    let mut repeated = Vec::new();
    for (place, id) in ids.iter().enumerate() {
        let earlier = *first.entry(id.as_str()).or_insert(place);
        if earlier != place {
            repeated.extend([place, earlier]);
        }
    }
    repeated
}

const CHECKPOINT: usize = 256;

/// Bind only the runtime helpers the instrumented program calls. Every file
/// bound all twenty of them, each with its type where TypeScript reads it:
/// some 4 KB a file before its first line, which every bundler, transpiler
/// and test runner then parsed. The locals are the file's own unique names,
/// so one no reference reads is never called. `anchor` is kept.
fn prune_unused_runtime_helpers(
    program: &mut Program<'_>,
    locals: &[String],
    anchor: &str,
    referenced: &[&str],
) {
    let unused = |name: &str| {
        name != anchor && locals.iter().any(|local| local == name) && !referenced.contains(&name)
    };
    for statement in program.body.iter_mut() {
        match statement {
            Statement::VariableDeclaration(declaration)
                if declaration.declarations.iter().all(|declarator| {
                    declarator
                        .id
                        .get_binding_identifier()
                        .is_some_and(|binding| {
                            locals.iter().any(|local| local == binding.name.as_str())
                        })
                }) =>
            {
                declaration.declarations.retain(|declarator| {
                    declarator
                        .id
                        .get_binding_identifier()
                        .is_none_or(|binding| !unused(binding.name.as_str()))
                });
                return;
            }
            Statement::ImportDeclaration(import)
                if import.source.value == "virtual:supercov-runtime" =>
            {
                if let Some(specifiers) = import.specifiers.as_mut() {
                    specifiers.retain(|specifier| !unused(specifier.local().name.as_str()));
                }
                return;
            }
            _ => {}
        }
    }
}

/// The instrumented copy: the author's text with the transformers' edits
/// laid in (`js_edits`), and its map. A program whose edits cannot be laid
/// out is a bug of Supercov's, kept to that file: it runs as written,
/// unmeasured.
///
/// Tests also check that the copy is the program the code generator prints
/// from the same tree, ignoring layout: a copy that differs would run
/// something other than what the transformers built.
fn generate_output(
    program: &Program<'_>,
    file: &str,
    source: &str,
    mut plan: crate::js_edits::Plan,
) -> Result<(String, serde_json::Value, Vec<crate::js_copy::Piece>), CandidateError> {
    let continued = std::mem::take(&mut plan.continued);
    // fault-site: js-instrumenter.edits-unrecorded
    let copy = crate::fault::or(
        "edits-unrecorded",
        || Err("injected"),
        || crate::js_edits::lay_out(plan, program, source),
    )
    .map(|pieces| crate::js_copy::finish(pieces, program.span, source, program))
    .and_then(|copy| {
        if !cfg!(test) {
            return Ok(copy);
        }
        // fault-site: js-instrumenter.copy-check
        let generated = crate::fault::or(
            "copy-check",
            || "0".to_owned(),
            || Codegen::new().build(program).code,
        );
        let ours = crate::js_copy::normalized(&copy.code, program.source_type);
        let theirs = crate::js_copy::normalized(&generated, program.source_type)
            .expect("the code generator's program parses");
        if ours == Some(theirs) {
            Ok(copy)
        } else {
            Err("not the program the code generator prints")
        }
    });
    if cfg!(test) {
        LAST_COPY.with(|last| {
            *last.borrow_mut() = Some(match &copy {
                Ok(copy) => Ok(copy.pieces.clone()),
                Err(why) => Err((*why).to_owned()),
            });
        });
    }
    let report = std::env::var_os("SUPERCOV_COPY_REPORT_FILE");
    let units = |at: u32| source[..at as usize].encode_utf16().count() as u32;
    let continued = continued
        .iter()
        .flat_map(|(end, after)| [units(*end), units(*after)])
        .collect::<Vec<_>>();
    match copy {
        Ok(copy) => {
            record_copy_outcome(report.as_deref(), file, None);
            let map = copy_map(&copy, source, file, continued.into());
            Ok((copy.code, map, copy.pieces))
        }
        Err(why) => {
            record_copy_outcome(report.as_deref(), file, Some(why));
            Err(CandidateError::Internal(format!(
                "the instrumented copy could not be laid out: {why}"
            )))
        }
    }
}

/// The copy's map and, in fields of Supercov's, where its text is: the
/// author's, Supercov's in place of the author's, and `continued`, where a
/// loop Supercov wrapped ends and where V8's range after it does.
fn copy_map(
    copy: &crate::js_copy::Copied,
    source: &str,
    file: &str,
    continued: serde_json::Value,
) -> serde_json::Value {
    let mut map = source_map_value(&crate::js_copy::identity_map(source, &copy.pieces, file));
    map["x_supercovAuthored"] = crate::js_copy::authored_runs(source, &copy.pieces).into();
    map["x_supercovReplaced"] = copy.replaced.clone().into();
    map["x_supercovContinued"] = continued;
    map
}

/// A source map of the copy (`identity_map`) as the JSON its own serializer
/// writes, built as a value: the same fields in the same order, without
/// writing the source's text into a string and reading it back. The copy's
/// map names no file, root, ignored sources or debug id, and always holds
/// the source's text.
fn source_map_value(map: &oxc_sourcemap::SourceMap) -> serde_json::Value {
    let json = map.to_json();
    let strings = |items: Vec<String>| {
        serde_json::Value::Array(items.into_iter().map(serde_json::Value::String).collect())
    };
    let contents = json
        .sources_content
        .expect("the copy's map holds the source's text");
    let mut value = serde_json::Map::new();
    value.insert("version".into(), serde_json::Value::from(3u64));
    value.insert("names".into(), strings(json.names));
    value.insert("sources".into(), strings(json.sources));
    value.insert(
        "sourcesContent".into(),
        serde_json::Value::Array(
            contents
                .into_iter()
                .map(|content| content.map_or(serde_json::Value::Null, serde_json::Value::String))
                .collect(),
        ),
    );
    value.insert("mappings".into(), json.mappings.into());
    serde_json::Value::Object(value)
}

/// One line per instrumented file, where `SUPERCOV_COPY_REPORT_FILE` names
/// a file: `copied\t<file>`, or `unmeasured\t<file>\t<reason>` for a file
/// whose edits could not be laid out. CI sums them over every process a job
/// runs (`scripts/copy-report.mjs`); a line is one append, so processes
/// writing at once do not interleave. Nothing is recorded where it cannot be.
fn record_copy_outcome(report: Option<&std::ffi::OsStr>, file: &str, reason: Option<&str>) {
    let Some(report) = report else {
        return;
    };
    let clean = |text: &str| text.replace(['\t', '\n'], " ");
    let line = match reason {
        Some(reason) => format!("unmeasured\t{}\t{}\n", clean(file), clean(reason)),
        None => format!("copied\t{}\n", clean(file)),
    };
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(report)
        .and_then(|mut out| std::io::Write::write_all(&mut out, line.as_bytes()));
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateRuntime {
    pub coverage_hit: String,
    pub mcdc_begin: String,
    pub mcdc_condition: String,
    pub mcdc_end: String,
    pub register_probe_v2: String,
    pub mcdc_end_v2: String,
    pub coverage_hit_v2: String,
    pub probe_file_v2: String,
    /// The file's clock and hit epochs, bound once beside it so each statement
    /// probe reads them from a local.
    #[serde(default)]
    pub probe_clock_v2: String,
    #[serde(default)]
    pub probe_hits_v2: String,
    pub parenthesized_assignment_value: String,
    pub with_request_phase: String,
    pub optional_select_v2: String,
    pub select_short_v2: String,
    pub select_right_v2: String,
    pub select_named_right_v2: String,
    pub select_assign_end_v2: String,
    pub select_path_v2: String,
    pub select_end2_v2: String,
    pub select_end_v2: String,
    pub select_next_v2: String,
    pub rendered_value_v2: String,
    pub optional_call_end_v2: String,
    pub default_selected_v2: String,
    pub default_entered_v2: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateLimitation {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateError {
    UnknownSourceType(String),
    Parse(Vec<String>),
    /// Supercov broke one of its own invariants on this file: a bug, with
    /// the message it panicked with.
    Internal(String),
}

impl std::fmt::Display for CandidateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownSourceType(file) => {
                write!(formatter, "no JavaScript source type for {file}")
            }
            Self::Parse(messages) => write!(formatter, "{}", messages.join("; ")),
            Self::Internal(message) => write!(formatter, "an internal error: {message}"),
        }
    }
}

/// A parser error as a person reads it: the message, and where.
fn parse_message(source: &str, message: &str, offset: Option<usize>) -> String {
    match offset.filter(|offset| *offset <= source.len()) {
        Some(offset) => {
            let (line, column) = line_and_utf16_column(source, offset);
            format!("{message} at line {line}, column {column}")
        }
        None => message.to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeBinding {
    ModuleImport,
    DirectGlobal,
}

const NODE_ASSERT_MODULES: &[&str] = &[
    "assert",
    "assert/strict",
    "node:assert",
    "node:assert/strict",
];
const NODE_ASSERT_METHODS: &[&str] = &[
    "deepEqual",
    "deepStrictEqual",
    "doesNotMatch",
    "doesNotReject",
    "doesNotThrow",
    "equal",
    "fail",
    "ifError",
    "match",
    "notDeepEqual",
    "notDeepStrictEqual",
    "notEqual",
    "notStrictEqual",
    "ok",
    "partialDeepStrictEqual",
    "rejects",
    "strictEqual",
    "throws",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeAssertionInstrumentation {
    pub code: String,
    pub assertions: usize,
    pub capability_imports: usize,
}

const CAPABILITY_IMPORT_EXCLUSIONS: &[&str] = &[
    "@jest/globals",
    "@playwright/test",
    "playwright",
    "vitest",
    "bun:test",
];

fn capability_source_candidate(source: &str) -> bool {
    // A capability wrapper is useful only when an argument can establish a
    // host/guest workspace mapping. Generic words such as `snapshot`,
    // `machine`, `acquire` and `spawn` are common in tests and application
    // code; treating any of them as sufficient wrapped unrelated framework
    // registration functions and changed their captured callsite.
    let direct_mapping = (source.contains("hostPath") && source.contains("guestPath"))
        || (source.contains("hostRoot") && source.contains("guestRoot"));
    // The guest path is commonly computed (for example
    // `resolve(tmpdir(), "workspace")`), so requiring the literal
    // `/workspace` loses genuine opaque launchers. The nested mount shape is
    // already specific, and the AST pass below still restricts wrapping to
    // the imported root actually called with that argument.
    let mount_mapping = (source.contains("mounts") || source.contains("Mounts"))
        && source.contains("source")
        && source.contains("target");
    direct_mapping || mount_mapping
}

fn excluded_capability_import(source: &str, wrapper: &str) -> bool {
    source == wrapper
        || source.starts_with("node:")
        || source.starts_with("virtual:supercov-")
        || source.contains(".supercov/")
        || CAPABILITY_IMPORT_EXCLUSIONS.contains(&source)
}

fn capability_callee_root(expression: &Expression<'_>) -> Option<String> {
    match expression {
        Expression::Identifier(identifier) => Some(identifier.name.to_string()),
        Expression::StaticMemberExpression(member) => capability_callee_root(&member.object),
        Expression::ComputedMemberExpression(member) => capability_callee_root(&member.object),
        Expression::CallExpression(call) => capability_callee_root(&call.callee),
        // `new GenericContainer(..).withBindMounts(..)`: the builder's class.
        Expression::NewExpression(construction) => capability_callee_root(&construction.callee),
        Expression::ParenthesizedExpression(parenthesized) => {
            capability_callee_root(&parenthesized.expression)
        }
        Expression::TSAsExpression(expression) => capability_callee_root(&expression.expression),
        Expression::TSSatisfiesExpression(expression) => {
            capability_callee_root(&expression.expression)
        }
        Expression::TSNonNullExpression(expression) => {
            capability_callee_root(&expression.expression)
        }
        Expression::TSTypeAssertion(expression) => capability_callee_root(&expression.expression),
        _ => None,
    }
}

struct CapabilityCallCollector<'s> {
    source: &'s str,
    mapping_variables: HashSet<String>,
    roots: HashSet<String>,
}

impl CapabilityCallCollector<'_> {
    fn argument_has_mapping(&self, argument: &Argument<'_>) -> bool {
        if let Argument::Identifier(identifier) = argument
            && self.mapping_variables.contains(identifier.name.as_str())
        {
            return true;
        }
        capability_source_candidate(source_slice(self.source, argument.span()))
    }
}

impl<'a> Visit<'a> for CapabilityCallCollector<'_> {
    fn visit_variable_declarator(&mut self, declarator: &VariableDeclarator<'a>) {
        if let (BindingPattern::BindingIdentifier(identifier), Some(initializer)) =
            (&declarator.id, &declarator.init)
            && capability_source_candidate(source_slice(self.source, initializer.span()))
        {
            self.mapping_variables.insert(identifier.name.to_string());
        }
        walk::walk_variable_declarator(self, declarator);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        // A builder method named for mounts (`withBindMounts`) takes the
        // mounts themselves, `[{ source, target }]`, with no `mounts` key.
        let mounting = matches!(&call.callee, Expression::StaticMemberExpression(member)
            if member.property.name.to_ascii_lowercase().contains("mount"));
        let mounted = |argument: &Argument<'_>| {
            let text = source_slice(self.source, argument.span());
            mounting && text.contains("source") && text.contains("target")
        };
        if call
            .arguments
            .iter()
            .any(|argument| self.argument_has_mapping(argument) || mounted(argument))
            && let Some(root) = capability_callee_root(&call.callee)
        {
            self.roots.insert(root);
        }
        walk::walk_call_expression(self, call);
    }
}

fn capability_import_roots(program: &Program<'_>, source: &str) -> HashSet<String> {
    let mut collector = CapabilityCallCollector {
        source,
        mapping_variables: HashSet::default(),
        roots: HashSet::default(),
    };
    // Mapping variables must be known before calls are inspected because a
    // declaration may appear after a function that closes over it.
    collector.visit_program(program);
    let mapping_variables = collector.mapping_variables.clone();
    collector.roots.clear();
    collector.mapping_variables = mapping_variables;
    collector.visit_program(program);
    collector.roots
}

/// One change to a file's text: `text` replaces `start..end`, an empty range
/// for an insertion. Insertions at one offset are ordered by `rank`, so a
/// wrapper that encloses another opens before it and closes after it.
pub(crate) struct TextEdit {
    pub(crate) start: usize,
    pub(crate) end: usize,
    rank: i64,
    pub(crate) text: String,
}

impl TextEdit {
    pub(crate) fn insert(at: usize, rank: i64, text: String) -> Self {
        Self {
            start: at,
            end: at,
            rank,
            text,
        }
    }

    pub(crate) fn replace(start: usize, end: usize, text: String) -> Self {
        Self {
            start,
            end,
            rank: 0,
            text,
        }
    }
}

/// A pass's edits of a text of `length` bytes, one after another. Edits that
/// overlap or lie past the end are a bug of Supercov's.
fn ordered_edits(
    edits: Vec<TextEdit>,
    length: usize,
    file: &str,
) -> Result<Vec<TextEdit>, CandidateError> {
    // A fault adds an edit past the end, as an instrumenter bug would.
    let mut edits = crate::fault::or(
        "text-edits",
        || vec![TextEdit::insert(length + 1, 0, String::new())],
        || edits,
    );
    edits.sort_by_key(|edit| (edit.start, edit.end > edit.start, edit.rank));
    let mut at = 0;
    for edit in &edits {
        if edit.start < at || edit.end > length || edit.start > edit.end {
            return Err(CandidateError::Parse(vec![format!(
                "overlapping assertion edits in {file}"
            )]));
        }
        at = edit.end;
    }
    Ok(edits)
}

/// Apply edits to a test file, keeping every line of it where it was.
///
/// A test file used to be reprinted from its syntax tree to add assertion
/// wrappers, which moved lines and reflowed literals: a `@ts-expect-error`
/// above `period: { period: 'fortnight', amount: 1 }` then sat above a line
/// with no error, and the error surfaced on the next one (TS2578, TS2322).
/// Edits never add or remove a line break, so a directive, a comment and a
/// stack-trace line number all stay where the author put them. The source map
/// maps every copied run of the original back to itself.
/// What a character is to a position in a line: part of a word, a mark of
/// its own, or the space between.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenClass {
    Word,
    Mark,
    Space,
}

impl TokenClass {
    fn of(unit: char) -> Self {
        if unit.is_whitespace() {
            Self::Space
        } else if unit.is_alphanumeric() || unit == '_' || unit == '$' {
            Self::Word
        } else {
            Self::Mark
        }
    }
}

/// Whether a word can be the name of something: a compiler names a segment
/// for an identifier, never for a keyword or a number. Naming `await` printed
/// a test's own frame as `at Object.await`.
fn names_something(word: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "of",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ];
    !word.starts_with(|first: char| first.is_ascii_digit()) && !KEYWORDS.contains(&word)
}

fn apply_text_edits(
    source: &str,
    edits: Vec<TextEdit>,
    file: &str,
) -> Result<(String, oxc_sourcemap::SourceMap), CandidateError> {
    let edits = ordered_edits(edits, source.len(), file)?;
    let mut builder = oxc_sourcemap::SourceMapBuilder::default();
    let source_id = builder.set_source_and_content(file, source);
    let mut code = String::with_capacity(source.len() + edits.len() * 64);
    let (mut line, mut column) = (0u32, 0u32);
    let (mut source_line, mut source_column) = (0u32, 0u32);
    let advance = |text: &str, line: &mut u32, column: &mut u32| {
        for unit in text.chars() {
            if unit == '\n' {
                *line += 1;
                *column = 0;
            } else {
                *column += unit.len_utf16() as u32;
            }
        }
    };
    let copy = |from: usize,
                to: usize,
                code: &mut String,
                line: &mut u32,
                column: &mut u32,
                source_line: &mut u32,
                source_column: &mut u32,
                builder: &mut oxc_sourcemap::SourceMapBuilder| {
        for (index, piece) in source[from..to].split('\n').enumerate() {
            if index > 0 {
                code.push('\n');
                *line += 1;
                *column = 0;
                *source_line += 1;
                *source_column = 0;
            }
            if !piece.is_empty() {
                builder.add_token(
                    *line,
                    *column,
                    *source_line,
                    *source_column,
                    Some(source_id),
                    None,
                );
                // A position reads as its segment's start, so one mapping for
                // a line put every frame of a test file in column 1, and the
                // one inside a wrapped assertion at the statement's start:
                // Vitest printed `:12:7` where it prints `:12:35` without
                // Supercov. Each word and each mark starts a segment.
                // A word also carries its own text as the segment's name:
                // a compiler that reads this map keeps a name only where the
                // map it reads has one, and Jest names a frame by it. With
                // @swc/jest `at toBe (a.test.ts:12:35)` lost its `toBe`.
                let (mut offset, mut before) = (0u32, TokenClass::Space);
                // A piece written out is not empty.
                piece.char_indices().for_each(|(index, unit)| {
                    let class = TokenClass::of(unit);
                    if offset > 0
                        && class != TokenClass::Space
                        && (class != before || class == TokenClass::Mark)
                    {
                        let name = (class == TokenClass::Word)
                            .then(|| {
                                let rest = &piece[index..];
                                let end = rest
                                    .find(|next| TokenClass::of(next) != TokenClass::Word)
                                    .unwrap_or(rest.len());
                                &rest[..end]
                            })
                            .filter(|word| names_something(word))
                            .map(|word| builder.add_name(word));
                        builder.add_token(
                            *line,
                            *column + offset,
                            *source_line,
                            *source_column + offset,
                            Some(source_id),
                            name,
                        );
                    }
                    before = class;
                    offset += unit.len_utf16() as u32;
                });
                code.push_str(piece);
                *column += offset;
                *source_column += offset;
            }
        }
    };
    let mut at = 0;
    for edit in edits {
        copy(
            at,
            edit.start,
            &mut code,
            &mut line,
            &mut column,
            &mut source_line,
            &mut source_column,
            &mut builder,
        );
        let removed = &source[edit.start..edit.end];
        if edit.text.matches('\n').count() != removed.matches('\n').count() {
            return Err(CandidateError::Parse(vec![format!(
                "an assertion edit in {file} would move a line"
            )]));
        }
        code.push_str(&edit.text);
        advance(&edit.text, &mut line, &mut column);
        advance(removed, &mut source_line, &mut source_column);
        at = edit.end;
    }
    copy(
        at,
        source.len(),
        &mut code,
        &mut line,
        &mut column,
        &mut source_line,
        &mut source_column,
        &mut builder,
    );
    Ok((code, builder.into_sourcemap()))
}

/// The runtime's assertion helpers as a TypeScript test sees them, declared
/// once at the end of each instrumented file.
///
/// Reading `globalThis.__SUPERCOV_DIRECT_RUNTIME__` without a declaration is
/// an implicit `any` index on `typeof globalThis`, which `tsc --strict` rejects
/// (TS7017) at every wrapped assertion; Actual's browser build failed on 66 of
/// them. A wrapped assertion keeps its own result type, and a bound matcher
/// keeps the method's own signature, overloads included, as `T[K]`: inferring
/// it through a conditional type made generic matchers `never` (TS2349,
/// TS2769). Every instrumented file declares the same type, which TypeScript
/// merges.
const ASSERTION_RUNTIME_TYPE: &str = "{ \
    withNodeAssertionPhase<T>(operation: string, source: string, callback: () => T): T; \
    openNodeAssertionPhase(operation: string, source: string): { close<T>(value: T): T; close(): void; fail(error: unknown): unknown }; \
    bindNodeAssertionPhase<T>(operation: string, source: string, target: T, property: null): T; \
    bindNodeAssertionPhase<T, K extends keyof T>(operation: string, source: string, target: T, property: K): T[K]; \
    bindNodeAssertionPhase(operation: string, source: string, target: unknown, property: PropertyKey): any; \
    }";

const ASSERTION_RUNTIME: &str = "globalThis.__SUPERCOV_DIRECT_RUNTIME__";

/// Where each recognised assertion is wrapped or bound, as text edits.
struct AssertionEdits<'s> {
    source: &'s str,
    /// The file's own accessor of the runtime, `name()`: a function declared
    /// at its end, which reads `globalThis.__SUPERCOV_DIRECT_RUNTIME__` when
    /// it is called, as the global's name in full at every assertion did.
    runtime: String,
    sites: HashMap<SpanKey, (String, String, bool)>,
    edits: Vec<TextEdit>,
    /// In TypeScript the call runs in place, under these two names, instead
    /// of in a callback, which TypeScript narrows nothing into.
    in_place: Option<(String, String)>,
    /// The statement that is the body of the arrow being walked, written
    /// without braces (`(page) => expect(page).toHaveURL(url)`). It is the
    /// arrow's value, so it stays an expression: wrapped as a statement it
    /// became a block that returned nothing.
    arrow_body: Option<SpanKey>,
}

impl AssertionEdits<'_> {
    fn opening(&self, helper: &str, operation: &str, source: &str) -> String {
        format!(
            "{}.{helper}({}, {}, ",
            self.runtime,
            serde_json::to_string(operation).expect("a string serializes"),
            serde_json::to_string(source).expect("a string serializes")
        )
    }

    fn open(&self, operation: &str, source: &str) -> String {
        format!(
            "{}.openNodeAssertionPhase({}, {})",
            self.runtime,
            serde_json::to_string(operation).expect("a string serializes"),
            serde_json::to_string(source).expect("a string serializes")
        )
    }

    /// Open the assertion phase around the call, before its arguments run.
    ///
    /// In TypeScript the call stays in its own flow: an immediately invoked
    /// arrow, which TypeScript narrows into, opens the phase as its argument.
    fn wrap(&mut self, call: &CallExpression<'_>, operation: &str, source: &str) {
        let (start, end) = (call.span.start as usize, call.span.end as usize);
        let width = (end - start) as i64;
        let (opening, closing) = match &self.in_place {
            Some((phase, error)) => (
                format!("(({phase}) => {{ try {{ return {phase}.close("),
                format!(
                    "); }} catch ({error}) {{ throw {phase}.fail({error}); }} }})({})",
                    self.open(operation, source)
                ),
            ),
            None => (
                format!(
                    "{}() => (",
                    self.opening("withNodeAssertionPhase", operation, source)
                ),
                "))".into(),
            ),
        };
        self.edits.push(TextEdit::insert(start, -width, opening));
        self.edits.push(TextEdit::insert(end, width, closing));
    }

    /// Open the assertion phase around a TypeScript statement that is the
    /// call, leaving the call a statement: an `asserts` signature narrows
    /// only from an expression statement. `finally` closes the phase, so a
    /// call typed `never` leaves nothing after it unreachable.
    fn wrap_statement(
        &mut self,
        (phase, error): &(String, String),
        statement: &ExpressionStatement<'_>,
        operation: &str,
        source: &str,
    ) {
        let (start, end) = (statement.span.start as usize, statement.span.end as usize);
        let width = (end - start) as i64;
        let opening = format!(
            "{{ const {phase} = {}; try {{ ",
            self.open(operation, source)
        );
        let closing = format!(
            " }} catch ({error}) {{ throw {phase}.fail({error}); }} finally {{ {phase}.close(); }} }}"
        );
        self.edits.push(TextEdit::insert(start, -width, opening));
        self.edits.push(TextEdit::insert(end, width, closing));
    }

    /// Bind a TypeScript statement's callee to a local typed as the callee
    /// itself and call the local. An `asserts` signature narrows only through
    /// an identifier or a qualified name, explicitly typed (TS2776, TS2775),
    /// and a bound call is neither: ts-node refused every such test file. The
    /// phase still opens only when the call is made, after its awaited
    /// operands, as with any bound call.
    fn bind_statement(
        &mut self,
        local: &str,
        statement: &ExpressionStatement<'_>,
        call: &CallExpression<'_>,
        callee: &str,
        operation: &str,
        source: &str,
    ) {
        let (start, end) = (statement.span.start as usize, statement.span.end as usize);
        let width = (end - start) as i64;
        self.edits.push(TextEdit::insert(
            start,
            -width,
            format!("{{ const {local}: typeof {callee} = "),
        ));
        self.bind(call, operation, source);
        self.edits.push(TextEdit::insert(
            call.callee.span().end as usize,
            width,
            format!("; {local}"),
        ));
        self.edits.push(TextEdit::insert(end, width, " }".into()));
    }

    /// Bind the original callee and receiver, leaving await and yield operands
    /// in their own function: no async thunk, extra await or new microtask.
    fn bind(&mut self, call: &CallExpression<'_>, operation: &str, source: &str) {
        let callee = call.callee.span();
        let width = (callee.end - callee.start) as i64;
        let opening = self.opening("bindNodeAssertionPhase", operation, source);
        self.edits
            .push(TextEdit::insert(callee.start as usize, -width, opening));
        match &call.callee {
            Expression::StaticMemberExpression(member) => {
                // `.name` becomes `, "name")`, keeping whatever whitespace and
                // line breaks sat between the receiver and the dot.
                let between = &self.source
                    [member.object.span().end as usize..member.property.span.start as usize];
                let dot = between.rfind('.').unwrap_or(0);
                let mut text = String::from(",");
                text.push_str(&between[..dot]);
                text.push(' ');
                text.push_str(&between[dot + 1..]);
                text.push_str(
                    &serde_json::to_string(member.property.name.as_str())
                        .expect("a string serializes"),
                );
                text.push(')');
                self.edits.push(TextEdit::replace(
                    member.object.span().end as usize,
                    member.property.span.end as usize,
                    text,
                ));
            }
            Expression::ComputedMemberExpression(member) => {
                let object_end = member.object.span().end as usize;
                let open = object_end + self.source[object_end..].find('[').unwrap_or(0);
                self.edits
                    .push(TextEdit::replace(open, open + 1, ",".into()));
                let close = member.span.end as usize - 1;
                self.edits
                    .push(TextEdit::replace(close, close + 1, ")".into()));
            }
            _ => {
                self.edits.push(TextEdit::insert(
                    callee.end as usize,
                    width,
                    ", null)".into(),
                ));
            }
        }
    }
}

impl<'a> Visit<'a> for AssertionEdits<'_> {
    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        let body = arrow
            .expression
            .then(|| arrow.body.statements.first())
            .flatten()
            .map(|statement| span_key(statement.span()));
        let outer = std::mem::replace(&mut self.arrow_body, body);
        walk::walk_arrow_function_expression(self, arrow);
        self.arrow_body = outer;
    }

    fn visit_expression_statement(&mut self, statement: &ExpressionStatement<'a>) {
        if let Some(in_place) = self.in_place.clone()
            && self.arrow_body != Some(span_key(statement.span))
            && let Expression::CallExpression(call) = &statement.expression
            && let Some(&(_, _, bound)) = self.sites.get(&span_key(call.span))
        {
            let entity = entity_name(&call.callee);
            if !bound || entity.is_some() {
                let (operation, source, _) = self
                    .sites
                    .remove(&span_key(call.span))
                    .expect("the site was just found");
                match entity {
                    Some(callee) if bound => self.bind_statement(
                        &in_place.0,
                        statement,
                        call,
                        &callee,
                        &operation,
                        &source,
                    ),
                    _ => self.wrap_statement(&in_place, statement, &operation, &source),
                }
            }
        }
        walk::walk_expression_statement(self, statement);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let Some((operation, source, bound)) = self.sites.remove(&span_key(call.span)) {
            if bound {
                self.bind(call, &operation, &source);
            } else {
                self.wrap(call, &operation, &source);
            }
        }
        walk::walk_call_expression(self, call);
    }
}

/// A callee that is an identifier or a qualified name (`assert`,
/// `assert.strict.ok`), dotted and without whitespace: what `typeof` takes.
/// No member of it is optional: an optional link puts the whole call inside
/// a chain expression, and the callee here is a statement's own call.
fn entity_name(callee: &Expression<'_>) -> Option<String> {
    match callee {
        Expression::Identifier(identifier) => Some(identifier.name.to_string()),
        Expression::StaticMemberExpression(member) => Some(format!(
            "{}.{}",
            entity_name(&member.object)?,
            member.property.name
        )),
        _ => None,
    }
}

/// `transform_capability_imports` as text edits, for a test file.
fn capability_import_edits(
    program: &Program<'_>,
    source: &str,
    wrapper: &str,
) -> (Vec<TextEdit>, usize) {
    if !capability_source_candidate(source) || !program.source_type.is_module() {
        return (Vec::new(), 0);
    }
    let capability_roots = capability_import_roots(program, source);
    if capability_roots.is_empty() {
        return (Vec::new(), 0);
    }
    let mut names = CandidateNames::new(source);
    let wrapper_local = names.allocate("__supercovImportedCapability");
    let mut edits = Vec::new();
    let mut wrapped = 0;
    // A capability call names an import, so the program has statements.
    program.body.iter().for_each(|statement| {
        let Statement::ImportDeclaration(declaration) = statement else {
            return;
        };
        if declaration.import_kind == ImportOrExportKind::Type
            || excluded_capability_import(declaration.source.value.as_str(), wrapper)
        {
            return;
        }
        let mut declarators = Vec::new();
        for specifier in declaration.specifiers.iter().flatten() {
            let (local, shorthand) = match specifier {
                ImportDeclarationSpecifier::ImportSpecifier(specifier)
                    if specifier.import_kind == ImportOrExportKind::Type =>
                {
                    continue;
                }
                ImportDeclarationSpecifier::ImportSpecifier(specifier) => (
                    &specifier.local,
                    specifier.imported.span() == specifier.local.span,
                ),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                    (&specifier.local, false)
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                    (&specifier.local, false)
                }
            };
            let original = local.name.to_string();
            if !capability_roots.contains(&original) {
                continue;
            }
            let raw = names.allocate(&format!("__supercovRaw{original}"));
            if shorthand {
                edits.push(TextEdit::insert(
                    local.span.end as usize,
                    0,
                    format!(" as {raw}"),
                ));
            } else {
                edits.push(TextEdit::replace(
                    local.span.start as usize,
                    local.span.end as usize,
                    raw.clone(),
                ));
            }
            declarators.push(format!("{original} = {wrapper_local}({raw})"));
            wrapped += 1;
        }
        if !declarators.is_empty() {
            edits.push(TextEdit::insert(
                declaration.span.end as usize,
                i64::MAX,
                format!("; const {};", declarators.join(", ")),
            ));
        }
    });
    if wrapped > 0 {
        // First among the imports, as the syntax-tree transform put it, on the
        // first statement's own line.
        let first = program
            .body
            .first()
            .map_or(0, |statement| statement.span().start as usize);
        edits.push(TextEdit::insert(
            first,
            i64::MIN,
            format!(
                "import {{ wrapImportedCapability as {wrapper_local} }} from {}; ",
                serde_json::to_string(wrapper).expect("a string serializes")
            ),
        ));
    }
    (edits, wrapped)
}

/// Wrap value imports that can hide a remote execution capability. This is an
/// ahead-of-run Rust transform; the runtime shim only proxies the imported
/// value and never parses or rewrites source.
///
/// The text it adds is recorded in `edits`: each wrapped local renamed, the
/// wrapping `const` before the author's next statement and its probe, and
/// the wrapper's import first in the header (`wrapped` > 0).
fn transform_capability_imports<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    source: &str,
    wrapper: &str,
    edits: &mut crate::js_edits::Edits,
) -> usize {
    if !capability_source_candidate(source) || !program.source_type.is_module() {
        return 0;
    }
    let capability_roots = capability_import_roots(program, source);
    if capability_roots.is_empty() {
        return 0;
    }
    let ast = AstBuilder::new(allocator);
    let mut names = CandidateNames::new(source);
    let wrapper_local = names.allocate("__supercovImportedCapability");
    let mut wrapped = 0;
    let mut output = ast.vec();
    // Where each statement's `const` goes: before the author's next
    // statement, and its probe; after the last, at the program's end, past
    // its comments.
    let next = (0..program.body.len())
        .map(|index| {
            program.body[index + 1..]
                .iter()
                .find_map(authored_statement)
                .map_or(program.span.end, crate::js_edits::statement_start)
        })
        .collect::<Vec<_>>();
    // A capability call names an import, so the program has statements.
    program
        .body
        .take_in(allocator)
        .into_iter()
        .zip(next)
        .for_each(|(statement, next)| {
            let Statement::ImportDeclaration(mut declaration) = statement else {
                output.push(statement);
                return;
            };
            let module_name = declaration.source.value.as_str();
            if declaration.import_kind == ImportOrExportKind::Type
                || excluded_capability_import(module_name, wrapper)
            {
                output.push(Statement::ImportDeclaration(declaration));
                return;
            }
            let mut declarations = ast.vec();
            // An import for its effects alone has no specifier to wrap.
            declaration
                .specifiers
                .iter_mut()
                .flatten()
                .for_each(|specifier| {
                    // Where the specifier's ` as local` starts, or none
                    // where it names the import alone (`{ X }`); a default
                    // or namespace import's local is replaced on its own.
                    let (local, alias) = match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(specifier)
                            if specifier.import_kind == ImportOrExportKind::Type =>
                        {
                            return;
                        }
                        ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                            let imported = specifier.imported.span();
                            let alias = (imported != specifier.local.span).then_some(imported.end);
                            (&mut specifier.local, Some(alias))
                        }
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                            (&mut specifier.local, None)
                        }
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                            (&mut specifier.local, None)
                        }
                    };
                    let original = local.name.to_string();
                    if !capability_roots.contains(&original) {
                        return;
                    }
                    let raw = names.allocate(&format!("__supercovRaw{original}"));
                    match alias {
                        Some(None) => {
                            edits.close(local.span.start, local.span.end, &format!(" as {raw}"));
                        }
                        Some(Some(start)) => {
                            edits.replace(start, local.span.end, &format!(" as {raw}"));
                        }
                        None => edits.replace(local.span.start, local.span.end, &raw),
                    }
                    local.name = ast.ident(&raw);
                    let wrapped_value = ast.expression_call(
                        Span::default(),
                        ast.expression_identifier(Span::default(), ast.ident(&wrapper_local)),
                        NONE,
                        ast.vec1(Argument::from(
                            ast.expression_identifier(Span::default(), ast.ident(&raw)),
                        )),
                        false,
                    );
                    declarations.push(ast.variable_declarator(
                        Span::default(),
                        VariableDeclarationKind::Const,
                        ast.binding_pattern_binding_identifier(
                            Span::default(),
                            ast.ident(&original),
                        ),
                        NONE,
                        Some(wrapped_value),
                        false,
                    ));
                    wrapped += 1;
                });
            let span = declaration.span;
            let import = Statement::ImportDeclaration(declaration);
            if !declarations.is_empty() {
                let wrapping = Statement::VariableDeclaration(ast.alloc_variable_declaration(
                    Span::default(),
                    VariableDeclarationKind::Const,
                    declarations,
                    false,
                ));
                let text = crate::js_copy::print_statement(&wrapping);
                if crate::js_edits::unterminated(&import, source) {
                    edits.terminate(span.end);
                }
                edits.statement(next, text);
                output.push(import);
                output.push(wrapping);
            } else {
                output.push(import);
            }
        });
    if wrapped > 0 {
        output.insert(
            0,
            Statement::ImportDeclaration(ast.alloc_import_declaration(
                Span::default(),
                Some(ast.vec1(ast.import_declaration_specifier_import_specifier(
                    Span::default(),
                    ast.module_export_name_identifier_name(
                        Span::default(),
                        ast.ident("wrapImportedCapability"),
                    ),
                    ast.binding_identifier(Span::default(), ast.ident(&wrapper_local)),
                    ImportOrExportKind::Value,
                ))),
                ast.string_literal(Span::default(), ast.str(wrapper), None),
                None,
                NONE,
                ImportOrExportKind::Value,
            )),
        );
    }
    program.body = output;
    wrapped
}

fn canonical_assert_module(value: &str) -> Option<String> {
    NODE_ASSERT_MODULES.contains(&value).then(|| {
        if value.starts_with("node:") {
            value.into()
        } else {
            format!("node:{value}")
        }
    })
}

fn required_assert_module(
    expression: &Expression<'_>,
    scoping: &oxc_semantic::Scoping,
) -> Option<String> {
    if let Expression::CallExpression(call) = expression
        && matches!(&call.callee, Expression::Identifier(identifier) if identifier.name == "require")
        && matches!(&call.callee, Expression::Identifier(identifier) if referenced_symbol(identifier, scoping).is_none())
        && let [Argument::StringLiteral(module)] = call.arguments.as_slice()
    {
        return canonical_assert_module(module.value.as_str());
    }
    if let Expression::StaticMemberExpression(member) = expression
        && member.property.name == "strict"
        && let Some(module) = required_assert_module(&member.object, scoping)
    {
        return Some(if module == "node:assert" {
            "node:assert/strict".into()
        } else {
            module
        });
    }
    None
}

#[derive(Default)]
struct NodeAssertionBindings {
    objects: HashMap<SymbolId, String>,
    direct: HashMap<SymbolId, String>,
    expects: HashSet<SymbolId>,
    expect_namespaces: HashSet<SymbolId>,
    /// Jest (and Jasmine) inject `expect` as a global next to `test`, `it`
    /// and `describe`: a file that reaches for all of those unresolved is a
    /// test file whose bare `expect` is the assertion.
    global_expect: bool,
}

fn bind_object(
    bindings: &mut NodeAssertionBindings,
    identifier: &oxc_ast::ast::BindingIdentifier<'_>,
    module: String,
) {
    if let Some(symbol) = identifier.symbol_id.get() {
        bindings.objects.insert(symbol, module);
    }
}

fn bind_direct(
    bindings: &mut NodeAssertionBindings,
    identifier: &oxc_ast::ast::BindingIdentifier<'_>,
    operation: String,
) {
    if let Some(symbol) = identifier.symbol_id.get() {
        bindings.direct.insert(symbol, operation);
    }
}

fn bind_expect(
    bindings: &mut NodeAssertionBindings,
    identifier: &oxc_ast::ast::BindingIdentifier<'_>,
) {
    if let Some(symbol) = identifier.symbol_id.get() {
        bindings.expects.insert(symbol);
    }
}

fn bind_expect_namespace(
    bindings: &mut NodeAssertionBindings,
    identifier: &oxc_ast::ast::BindingIdentifier<'_>,
) {
    if let Some(symbol) = identifier.symbol_id.get() {
        bindings.expect_namespaces.insert(symbol);
    }
}

struct NodeAssertionBindingCollector<'s> {
    bindings: NodeAssertionBindings,
    scoping: &'s oxc_semantic::Scoping,
    allow_contextual_expect: bool,
    expect_modules: HashSet<String>,
}

impl<'a> Visit<'a> for NodeAssertionBindingCollector<'_> {
    fn visit_import_declaration(&mut self, declaration: &oxc_ast::ast::ImportDeclaration<'a>) {
        let module_name = declaration.source.value.as_str();
        let assert_module = canonical_assert_module(module_name);
        let expect_module =
            self.expect_modules.contains(module_name) || self.allow_contextual_expect;
        for specifier in declaration.specifiers.iter().flatten() {
            match specifier {
                ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                    if let Some(module) = &assert_module {
                        bind_object(&mut self.bindings, &specifier.local, module.clone());
                    } else if expect_module && specifier.local.name == "expect" {
                        bind_expect(&mut self.bindings, &specifier.local);
                    }
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                    if let Some(module) = &assert_module {
                        bind_object(&mut self.bindings, &specifier.local, module.clone());
                    } else if expect_module {
                        bind_expect_namespace(&mut self.bindings, &specifier.local);
                    }
                }
                ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                    let imported = specifier.imported.name().to_string();
                    if let Some(module) = &assert_module {
                        if imported == "strict" {
                            bind_object(
                                &mut self.bindings,
                                &specifier.local,
                                "node:assert/strict".into(),
                            );
                        } else if NODE_ASSERT_METHODS.contains(&imported.as_str()) {
                            bind_direct(
                                &mut self.bindings,
                                &specifier.local,
                                format!("{module}.{imported}"),
                            );
                        }
                    } else if expect_module && imported == "expect" {
                        bind_expect(&mut self.bindings, &specifier.local);
                    }
                }
            }
        }
        walk::walk_import_declaration(self, declaration);
    }

    fn visit_variable_declarator(&mut self, declarator: &VariableDeclarator<'a>) {
        // CommonJS named expect imports use the same lexical symbol identities
        // as ESM; a local/shadowed require is deliberately not recognized.
        if let Some(Expression::CallExpression(call)) = &declarator.init
            && matches!(&call.callee, Expression::Identifier(i) if i.name == "require" && referenced_symbol(i, self.scoping).is_none())
            && let [Argument::StringLiteral(module)] = call.arguments.as_slice()
            && self.expect_modules.contains(module.value.as_str())
            && let BindingPattern::ObjectPattern(pattern) = &declarator.id
        {
            for property in &pattern.properties {
                if property.key.static_name().as_deref() == Some("expect")
                    && let BindingPattern::BindingIdentifier(local) = &property.value
                {
                    bind_expect(&mut self.bindings, local);
                }
            }
        }
        if let Some(module) = declarator
            .init
            .as_ref()
            .and_then(|expression| required_assert_module(expression, self.scoping))
        {
            match &declarator.id {
                BindingPattern::BindingIdentifier(identifier) => {
                    bind_object(&mut self.bindings, identifier, module);
                }
                BindingPattern::ObjectPattern(pattern) => {
                    for property in &pattern.properties {
                        let Some(imported) = property.key.static_name() else {
                            continue;
                        };
                        let BindingPattern::BindingIdentifier(local) = &property.value else {
                            continue;
                        };
                        if imported == "strict" {
                            bind_object(&mut self.bindings, local, "node:assert/strict".into());
                        } else if NODE_ASSERT_METHODS.contains(&imported.as_ref()) {
                            bind_direct(&mut self.bindings, local, format!("{module}.{imported}"));
                        }
                    }
                }
                _ => {}
            }
        }
        walk::walk_variable_declarator(self, declarator);
    }
}

fn node_assertion_bindings(
    program: &Program<'_>,
    scoping: &oxc_semantic::Scoping,
    extra_expect_modules: &[String],
) -> NodeAssertionBindings {
    let allow_contextual_expect = program.source_text.contains("node:test")
        && program
            .source_text
            .split(|character: char| !character.is_alphanumeric() && character != '_')
            .any(|word| word == "expect");
    let mut collector = NodeAssertionBindingCollector {
        bindings: NodeAssertionBindings::default(),
        scoping,
        allow_contextual_expect,
        expect_modules: [
            "vitest",
            "@jest/globals",
            "expect",
            "@playwright/test",
            "bun:test",
        ]
        .into_iter()
        .map(str::to_owned)
        .chain(extra_expect_modules.iter().cloned())
        .collect(),
    };
    collector.visit_program(program);
    let unresolved = scoping.root_unresolved_references();
    let uses = |name: &str| unresolved.contains_key(name);
    collector.bindings.global_expect =
        uses("expect") && (uses("test") || uses("it") || uses("describe"));
    collector.bindings
}

struct NodeAssertionSiteCollector<'s> {
    /// The author's line and column of an offset of the text.
    place: &'s dyn Fn(usize) -> (usize, usize),
    file: &'s str,
    bindings: &'s NodeAssertionBindings,
    scoping: &'s oxc_semantic::Scoping,
    sites: HashMap<SpanKey, (String, String, bool)>,
}

/// How a project's JavaScript is parsed: in the script or module mode its
/// extension implies, with JSX allowed. React code is routinely written in
/// `.js` and compiled by Babel, Webpack or Vite, so a `.js` file with JSX in it
/// is ordinary; rejecting it failed a whole run before any test started.
/// Enabling JSX changes nothing for JavaScript without it, because `<` cannot
/// begin an expression there. TypeScript is left alone: in `.ts` a leading `<`
/// is a type assertion, and only `.tsx` means JSX.
pub fn project_source_type(path: &Path) -> Result<SourceType, String> {
    let source_type = SourceType::from_path(path).map_err(|error| error.to_string())?;
    Ok(if source_type.is_typescript() {
        source_type
    } else {
        source_type.with_jsx(true)
    })
}

fn referenced_symbol(
    identifier: &oxc_ast::ast::IdentifierReference<'_>,
    scoping: &oxc_semantic::Scoping,
) -> Option<SymbolId> {
    identifier
        .reference_id
        .get()
        .and_then(|reference| scoping.get_reference(reference).symbol_id())
}

/// A member read by a name written out (`a.equal`, `a["equal"]`): the name
/// and what it is read from.
fn assertion_member<'a>(expression: &'a Expression<'a>) -> Option<(&'a str, &'a Expression<'a>)> {
    match expression {
        Expression::StaticMemberExpression(member) => {
            Some((member.property.name.as_str(), &member.object))
        }
        Expression::ComputedMemberExpression(member) => match &member.expression {
            Expression::StringLiteral(literal) => Some((literal.value.as_str(), &member.object)),
            _ => None,
        },
        _ => None,
    }
}

fn expect_operation(
    callee: &Expression<'_>,
    bindings: &NodeAssertionBindings,
    scoping: &oxc_semantic::Scoping,
) -> Option<String> {
    let mut current = callee;
    let mut matchers = Vec::new();
    while let Some((name, object)) = assertion_member(current) {
        matchers.push(name.to_owned());
        current = object;
    }
    matchers.reverse();
    let matcher = matchers.last()?;
    if !matcher.starts_with("to") || !matcher.chars().nth(2).is_some_and(char::is_uppercase) {
        return None;
    }
    let Expression::CallExpression(expect_call) = current else {
        return None;
    };
    // `expect(value)` is the usual root, but the assertion APIs wrap it:
    // `expect.element(locator)` in Vitest Browser Mode, `expect.soft(value)`,
    // `expect.poll(fn)`. The receiver is still expect and the matcher is still
    // the assertion, so requiring a bare identifier here made every UI
    // assertion in a browser-mode test invisible -- and an assertion Supercov
    // cannot see can never be mapped or earn credit.
    let mut root = &expect_call.callee;
    let mut prefix = Vec::new();
    while let Some((name, object)) = assertion_member(root) {
        prefix.push(name.to_owned());
        root = object;
    }
    prefix.reverse();
    let Expression::Identifier(identifier) = root else {
        return None;
    };
    let recognized = match referenced_symbol(identifier, scoping) {
        Some(symbol) => {
            if bindings.expect_namespaces.contains(&symbol)
                && prefix.first().is_some_and(|part| part == "expect")
            {
                prefix.remove(0);
                true
            } else {
                bindings.expects.contains(&symbol)
            }
        }
        None => bindings.global_expect && identifier.name == "expect",
    };
    recognized.then(|| {
        let mut parts = prefix;
        parts.extend(matchers.iter().cloned());
        format!("expect.{}", parts.join("."))
    })
}

#[derive(Default)]
struct AwaitYieldScanner {
    found: bool,
}

impl<'a> Visit<'a> for AwaitYieldScanner {
    fn visit_await_expression(&mut self, _expression: &oxc_ast::ast::AwaitExpression<'a>) {
        self.found = true;
    }

    fn visit_yield_expression(&mut self, _expression: &oxc_ast::ast::YieldExpression<'a>) {
        self.found = true;
    }

    fn visit_function(&mut self, _function: &Function<'a>, _flags: ScopeFlags) {}

    fn visit_arrow_function_expression(&mut self, _function: &ArrowFunctionExpression<'a>) {}
}

impl<'a> Visit<'a> for NodeAssertionSiteCollector<'_> {
    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        let operation = match &call.callee {
            Expression::Identifier(identifier) => referenced_symbol(identifier, self.scoping)
                .and_then(|symbol| {
                    self.bindings.direct.get(&symbol).cloned().or_else(|| {
                        self.bindings
                            .objects
                            .get(&symbol)
                            .map(|module| format!("{module}.ok"))
                    })
                }),
            callee => {
                let member_operation = assertion_member(callee).and_then(|(method, object)| {
                    // `assert.strict.equal(...)`: the strict namespace of the
                    // module the binding holds.
                    let (identifier, strict) = match object {
                        Expression::Identifier(identifier) => (identifier, false),
                        Expression::StaticMemberExpression(member)
                            if member.property.name == "strict" =>
                        {
                            let Expression::Identifier(identifier) = &member.object else {
                                return None;
                            };
                            (identifier, true)
                        }
                        _ => return None,
                    };
                    let symbol = referenced_symbol(identifier, self.scoping)?;
                    self.bindings
                        .objects
                        .get(&symbol)
                        .filter(|_| NODE_ASSERT_METHODS.contains(&method))
                        .map(|module| match module.as_str() {
                            "node:assert" if strict => "node:assert/strict",
                            module => module,
                        })
                        .map(|module| format!("{module}.{method}"))
                });
                member_operation.or_else(|| expect_operation(callee, self.bindings, self.scoping))
            }
        };
        if let Some(operation) = operation {
            let mut unsafe_argument = AwaitYieldScanner::default();
            unsafe_argument.visit_expression(&call.callee);
            for argument in &call.arguments {
                unsafe_argument.visit_argument(argument);
            }
            let optional = call.optional
                || matches!(&call.callee,
                Expression::StaticMemberExpression(m) if m.optional)
                || matches!(&call.callee, Expression::ComputedMemberExpression(m) if m.optional);
            // Never manufacture a passed occurrence when a call can
            // short-circuit before invoking a matcher. An inline snapshot
            // matcher finds where to write its snapshot from its caller's
            // place, and two in one file called from the runtime's would be
            // one place: Vitest refuses them, so they stay as written.
            if optional || operation.ends_with("InlineSnapshot") {
                walk::walk_call_expression(self, call);
                return;
            }
            let (line, column) = (self.place)(call.span.start as usize);
            self.sites.insert(
                span_key(call.span),
                (
                    operation,
                    format!("{}:{line}:{column}", self.file),
                    unsafe_argument.found,
                ),
            );
        }
        walk::walk_call_expression(self, call);
    }
}

/// Attribute native node:assert and node:test expect calls by opening the
/// assertion phase before argument evaluation when possible, or binding the
/// callee when arguments contain await/yield. Lexical symbol identity avoids
/// wrapping a shadowed or merely assert-shaped user binding.
pub fn instrument_node_assertion_phases(
    source: &str,
    file: &str,
) -> Result<NodeAssertionInstrumentation, CandidateError> {
    instrument_node_assertion_phases_with_expect_modules(source, file, &[])
}

pub fn instrument_node_assertion_phases_with_expect_modules(
    source: &str,
    file: &str,
    extra_expect_modules: &[String],
) -> Result<NodeAssertionInstrumentation, CandidateError> {
    instrument_node_assertion_phases_with_runtime_hooks(source, file, extra_expect_modules, None)
}

pub fn instrument_node_assertion_phases_with_runtime_hooks(
    source: &str,
    file: &str,
    extra_expect_modules: &[String],
    capability_wrapper: Option<&str>,
) -> Result<NodeAssertionInstrumentation, CandidateError> {
    instrument_node_assertion_phases_with_runtime_imports(
        source,
        file,
        extra_expect_modules,
        capability_wrapper,
        None,
        false,
    )
}

/// Attribute assertions and, for an ESM test module, make the runtime
/// dependency explicit in the transformed module itself. This is required for
/// opaque runners which copy an already-instrumented workspace into another
/// process, container, or VM while constructing a fresh environment. Static
/// imports preserve ESM evaluation ordering and do not depend on runner-specific
/// environment forwarding.
/// The body of the function [`runtime_loader`] calls, with the stack as `s`
/// and the bootstrap's specifier as `p`: where Node runs, it requires the
/// bootstrap relative to the file the stack's first frame names. Every
/// instrumented module carries it as a string, which a minifier leaves as it
/// is, so it is written short: a large app's client chunks held it 240 times.
const RUNTIME_LOADER_BODY: &str = r#""const h=globalThis.process;if(!h||!h.getBuiltinModule)return;const f=/(?:file:\\/\\/)?((?:\\/|[A-Za-z]:[\\\\/])[^\\s()]+?)(?=:\\d+:\\d+)/.exec(String(s));if(f)h.getBuiltinModule(\"node:module\").createRequire(f[0].startsWith(\"file:\")?f[0]:f[1])(p)""#;

/// Where a file's own code starts, as tools other than the engine that runs
/// it read the file: a shebang stays on the first line, a test runner reads
/// pragmas from the comment the file opens with (Jest's docblock,
/// `/** @jest-environment node */`, only from the first comment), the
/// TypeScript compiler from the comments before the first token (`//
/// @ts-nocheck`, `/// <reference ...>`), and a directive (`'use strict'`,
/// `'use client'`) is one only at the start of the code. So what Supercov
/// adds to a file goes no earlier than `code_start` (a comment) or
/// `statements_start` (a statement). Since 4.25.0 a lint banner in front of a
/// test's docblock ran the test in the project's default environment
/// (#235).
pub(crate) struct Prologue {
    /// The first token of the file's code: past its shebang and every
    /// comment before it.
    pub(crate) code_start: usize,
    /// Past the directive prologue: where a statement may go.
    pub(crate) statements_start: usize,
    /// The last directive ends without a semicolon, so a statement on its
    /// line needs one.
    pub(crate) directive_needs_semicolon: bool,
}

impl Prologue {
    pub(crate) fn of(program: &Program<'_>, source: &str) -> Self {
        let first_directive = program.directives.first().map(|d| d.span.start as usize);
        let first_statement = program.body.first().map(|s| s.span().start as usize);
        let code_start = match (first_directive, first_statement) {
            (Some(directive), Some(statement)) => directive.min(statement),
            (Some(at), None) | (None, Some(at)) => at,
            // No code at all: it starts at the end.
            (None, None) => source.len(),
        };
        let last_directive = program.directives.last();
        let statements_start = last_directive.map_or(code_start, |d| d.span.end as usize);
        let directive_needs_semicolon = last_directive.is_some_and(|d| {
            !source[d.span.start as usize..d.span.end as usize]
                .trim_end()
                .ends_with(';')
        });
        Self {
            code_start,
            statements_start,
            directive_needs_semicolon,
        }
    }
}

/// What is between the code of a copy and the map at its end.
pub(crate) const INLINE_MAP: &str = "\n//# sourceMappingURL=data:application/json;base64,";

/// How the statement [`runtime_loader`] writes starts.
pub(crate) const RUNTIME_LOADER_START: &str = "if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) try {";

/// One statement that loads the run's bootstrap where no runtime is
/// installed. It has to be valid in a module, a CommonJS file and a browser,
/// pass a strict TypeScript check with or without Node's types, and survive
/// compilers -- so no `import`, no `import.meta`, and nothing but
/// `globalThis.__SUPERCOV_DIRECT_RUNTIME__`, `Function` and `Error` outside a
/// function body the type checker does not read. The file's own location
/// comes from a stack taken at its top level; `bootstrap` is relative to it.
pub(crate) fn runtime_loader(bootstrap: &str) -> String {
    let specifier = serde_json::to_string(bootstrap).expect("a path string serializes");
    format!(
        "{RUNTIME_LOADER_START} new Function(\"s\", \"p\", {RUNTIME_LOADER_BODY})(new Error().stack, {specifier}); }} catch {{}}"
    )
}

/// Whether a file can hold an assertion: one that names neither is not parsed.
fn assertion_candidate(source: &str) -> bool {
    source.contains("assert") || source.contains("expect")
}

/// What tracks a file's assertions.
#[derive(Default)]
struct AssertionPass {
    assertions: usize,
    edits: Vec<TextEdit>,
    /// What the edits call, for the end of the file: a statement each.
    declarations: Vec<String>,
}

/// The assertions of a parsed file, each to be wrapped or bound where it is.
/// `place` gives the author's line and column of an offset of `source`.
fn assertion_pass(
    program: &Program<'_>,
    source: &str,
    file: &str,
    extra_expect_modules: &[String],
    place: &dyn Fn(usize) -> (usize, usize),
) -> AssertionPass {
    let semantic = SemanticBuilder::new().build(program).semantic;
    let bindings = node_assertion_bindings(program, semantic.scoping(), extra_expect_modules);
    let mut collector = NodeAssertionSiteCollector {
        place,
        file,
        bindings: &bindings,
        scoping: semantic.scoping(),
        sites: HashMap::default(),
    };
    collector.visit_program(program);
    let assertions = collector.sites.len();
    if assertions == 0 {
        return AssertionPass::default();
    }
    // Short names: they stand at every assertion of every test file, which
    // the runner's transform reads and maps.
    let mut names = CandidateNames::new(source);
    // `__cov…`: a name babel-plugin-jest-hoist lets a `jest.mock` factory
    // read, as it lets istanbul's counters be read there.
    let accessor = names.allocate("__covSupercov");
    let typescript = program.source_type.is_typescript();
    let in_place =
        typescript.then(|| (names.allocate("__supercovP"), names.allocate("__supercovE")));
    let mut located = AssertionEdits {
        source,
        runtime: format!("{accessor}()"),
        sites: collector.sites,
        edits: Vec::new(),
        in_place,
        arrow_body: None,
    };
    located.visit_program(program);
    let mut declarations = Vec::new();
    if typescript {
        declarations.push(if program.source_type.is_module() {
            format!(
                "declare global {{ var __SUPERCOV_DIRECT_RUNTIME__: {ASSERTION_RUNTIME_TYPE}; }}"
            )
        } else {
            format!("declare var __SUPERCOV_DIRECT_RUNTIME__: {ASSERTION_RUNTIME_TYPE};")
        });
    }
    // The accessor every assertion reads the runtime through. A function
    // declaration is hoisted, initialised before any of the file's code runs
    // (an import cycle that calls into the file early included), and it
    // returns before the helper is called, so the helper is still called from
    // the assertion's own frame and no stack trace gains a frame.
    declarations.push(format!(
        "function {accessor}() {{ return {ASSERTION_RUNTIME}; }}"
    ));
    AssertionPass {
        assertions,
        edits: located.edits,
        declarations,
    }
}

/// Tracks the assertions a measured file makes, in its instrumented copy, as
/// a test file's are ([`instrument_node_assertion_phases_with_runtime_imports`]):
/// the assertions tracked. The copy loads the runtime itself, and keeps its one
/// map: as a second pass over the written copy, this gave the file a second
/// map, of the instrumented text, and every stack frame in it named a line of
/// Supercov's.
pub(crate) fn track_measured_assertions(
    output: &mut CandidateOutput,
    source: &str,
    file: &str,
    extra_expect_modules: &[String],
) -> Result<usize, CandidateError> {
    let pieces = std::mem::take(&mut output.pieces);
    if !assertion_candidate(source) {
        return Ok(0);
    }
    let _positions = PositionScope::enter();
    let source_type =
        project_source_type(Path::new(file)).expect("a measured file is of a type Supercov knows");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &output.code, source_type).parse();
    let copy = crate::js_copy::Finished::new(source, pieces);
    let AssertionPass {
        assertions,
        edits,
        declarations,
    } = assertion_pass(
        &parsed.program,
        &output.code,
        file,
        extra_expect_modules,
        &|at| line_and_utf16_column(source, copy.authors_offset(at)),
    );
    if assertions == 0 {
        return Ok(0);
    }
    let edits = ordered_edits(edits, output.code.len(), file)?;
    let map = output
        .map
        .as_ref()
        .expect("the instrumenter maps every file it writes");
    let replaced = map["x_supercovReplaced"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_u64)
        .map(|value| value as u32)
        .collect::<Vec<_>>();
    // Each on a line of its own, one column in, as `identity_map` wants a
    // statement of Supercov's.
    let statements = declarations
        .into_iter()
        .map(|statement| format!("\n {statement}"))
        .collect();
    let copy = copy.edited(&output.code, &replaced, edits, statements);
    let map = copy_map(&copy, source, file, map["x_supercovContinued"].clone());
    output.map = Some(map);
    output.code = copy.code;
    Ok(assertions)
}

/// `exempt_from_lint` puts `/* eslint-disable */` in a rewritten file, where
/// its code starts (see [`Prologue`]).
pub fn instrument_node_assertion_phases_with_runtime_imports(
    source: &str,
    file: &str,
    extra_expect_modules: &[String],
    capability_wrapper: Option<&str>,
    assertion_runtime: Option<&str>,
    exempt_from_lint: bool,
) -> Result<NodeAssertionInstrumentation, CandidateError> {
    let _positions = PositionScope::enter();
    let assertion_candidate = assertion_candidate(source);
    let capability_candidate = capability_wrapper.is_some() && capability_source_candidate(source);
    if !assertion_candidate && !capability_candidate {
        return Ok(NodeAssertionInstrumentation {
            code: source.into(),
            assertions: 0,
            capability_imports: 0,
        });
    }
    let source_type =
        project_source_type(Path::new(file)).map_err(CandidateError::UnknownSourceType)?;
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.errors.is_empty() {
        return Err(CandidateError::Parse(
            parsed
                .errors
                .into_iter()
                .map(|error| error.to_string())
                .collect(),
        ));
    }
    let AssertionPass {
        assertions,
        mut edits,
        declarations,
    } = if assertion_candidate {
        assertion_pass(&parsed.program, source, file, extra_expect_modules, &|at| {
            line_and_utf16_column(source, at)
        })
    } else {
        AssertionPass::default()
    };
    let capability_imports = capability_wrapper.map_or(0, |wrapper| {
        let (found, wrapped) = capability_import_edits(&parsed.program, source, wrapper);
        edits.extend(found);
        wrapped
    });
    if assertions == 0 && capability_imports == 0 {
        return Ok(NodeAssertionInstrumentation {
            code: source.into(),
            assertions: 0,
            capability_imports: 0,
        });
    }
    let prologue = Prologue::of(&parsed.program, source);
    // A rewritten test file is exempt from the host project's lint (`next
    // build` lints test files under the app's source directory, and their
    // phase calls failed it), on the line its code starts: nothing is put
    // above a line, which its runner's locations and stack traces name, and
    // nothing in front of what a tool reads where the file opens.
    if exempt_from_lint {
        edits.push(TextEdit::insert(
            prologue.code_start,
            i64::MIN,
            "/* eslint-disable */ ".into(),
        ));
    }
    // The runtime the assertion phases call, loaded where nothing installed
    // it. A statement rather than an `import`: an import's relative path broke
    // once the test command compiled the file somewhere else (`tsc` into
    // `dist/`), and the test failed on a module that was not there. It goes
    // as early as it can, as the import was evaluated first, on a line the
    // file already has so every line stays where it was: past the directive
    // prologue (`'use strict'` is no directive behind a statement).
    if let Some(bootstrap) = assertion_runtime.filter(|_| assertions > 0) {
        let at = prologue.statements_start;
        let before = if prologue.directive_needs_semicolon {
            "; "
        } else if at > 0 && !source[..at].ends_with(char::is_whitespace) {
            " "
        } else {
            ""
        };
        edits.push(TextEdit::insert(
            at,
            i64::MIN + 1,
            format!("{before}{} ", runtime_loader(bootstrap)),
        ));
    }
    // An inline map is resolved relative to the transformed file itself, and
    // assertion-only transforms replace the file in place, so its basename is
    // the exact source-map reference.
    let reference = Path::new(file)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(file);
    let (mut code, map) = apply_text_edits(source, edits, reference)?;
    // Append instead of prepend so every line of user code stays where it
    // was. Import declarations are instantiated before module evaluation
    // regardless of their textual position.
    for statement in declarations {
        code.push_str(&format!("\n{statement}\n"));
    }
    let map = map.to_json_string();
    code.push_str(INLINE_MAP);
    BASE64_STANDARD.encode_string(map, &mut code);
    code.push('\n');
    Ok(NodeAssertionInstrumentation {
        code,
        assertions,
        capability_imports,
    })
}

type SpanKey = (u32, u32);

#[derive(Default)]
struct SafetyAnalysis {
    source_sensitive_functions: HashSet<SpanKey>,
    semantic_limitations: Vec<CandidateLimitation>,
    dynamic_limitations: Vec<CandidateLimitation>,
}

/// The bindings a file reads function source through, in the places
/// `observes_function_source` recognises a function written in place:
/// `name.toString()`, `String(name)`, `${name}`, `"(" + name + ")"`, and the
/// same through parentheses, casts, `?:`, `||`, `&&`, `,` and `=`. A function
/// bound to one of them is shipped as text -- to a worker, a `vm` context, a
/// browser page -- where no probe exists, so it is left as source like one
/// read in place. Bindings are symbols, not names: a local `total` compared
/// with a number says nothing about a function `total` elsewhere. Another
/// file's reads are not visible here.
struct SourceReads<'s> {
    scoping: &'s oxc_semantic::Scoping,
    symbols: HashSet<SymbolId>,
    /// Property names a method's source is read through: `box.method` in
    /// `box.method.toString()` or `String(box.method)`. A property path has
    /// no symbol to follow, so any method of that name in the file is taken
    /// as the one read. Only the two explicit forms count: `"Total: " +
    /// cart.total` reads a value almost always, and would cost a method
    /// `total` its probes.
    properties: HashSet<String>,
}

impl SourceReads<'_> {
    fn read_property(&mut self, expression: &Expression<'_>) {
        match expression {
            Expression::StaticMemberExpression(member) => {
                self.properties.insert(member.property.name.to_string());
            }
            Expression::ComputedMemberExpression(member) => {
                if let Some(name) = member.static_property_name() {
                    self.properties.insert(name.to_string());
                }
            }
            Expression::ParenthesizedExpression(inner) => self.read_property(&inner.expression),
            Expression::TSAsExpression(inner) => self.read_property(&inner.expression),
            Expression::TSNonNullExpression(inner) => self.read_property(&inner.expression),
            Expression::ConditionalExpression(inner) => {
                self.read_property(&inner.consequent);
                self.read_property(&inner.alternate);
            }
            Expression::LogicalExpression(inner) => {
                self.read_property(&inner.left);
                self.read_property(&inner.right);
            }
            _ => {}
        }
    }

    fn read(&mut self, expression: &Expression<'_>) {
        match expression {
            Expression::Identifier(identifier) => {
                self.symbols
                    .extend(referenced_symbol(identifier, self.scoping));
            }
            Expression::ParenthesizedExpression(inner) => self.read(&inner.expression),
            Expression::TSAsExpression(inner) => self.read(&inner.expression),
            Expression::TSSatisfiesExpression(inner) => self.read(&inner.expression),
            Expression::TSTypeAssertion(inner) => self.read(&inner.expression),
            Expression::TSNonNullExpression(inner) => self.read(&inner.expression),
            Expression::ConditionalExpression(inner) => {
                self.read(&inner.consequent);
                self.read(&inner.alternate);
            }
            Expression::LogicalExpression(inner) => {
                self.read(&inner.left);
                self.read(&inner.right);
            }
            Expression::SequenceExpression(inner) => self.read(
                inner
                    .expressions
                    .last()
                    .expect("a parsed sequence has at least two expressions"),
            ),
            Expression::AssignmentExpression(inner) => self.read(&inner.right),
            _ => {}
        }
    }
}

impl<'a> Visit<'a> for SourceReads<'_> {
    fn visit_static_member_expression(&mut self, member: &StaticMemberExpression<'a>) {
        if member.property.name == "toString" {
            self.read(&member.object);
            self.read_property(&member.object);
        }
        walk::walk_static_member_expression(self, member);
    }

    fn visit_computed_member_expression(
        &mut self,
        member: &oxc_ast::ast::ComputedMemberExpression<'a>,
    ) {
        self.read(&member.expression);
        walk::walk_computed_member_expression(self, member);
    }

    fn visit_object_property(&mut self, property: &oxc_ast::ast::ObjectProperty<'a>) {
        if property.computed {
            self.read(
                property
                    .key
                    .as_expression()
                    .expect("a computed key is an expression"),
            );
        }
        walk::walk_object_property(self, property);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if expression_is_identifier(&call.callee, "String")
            && let Some(argument) = call.arguments.first().and_then(Argument::as_expression)
        {
            self.read(argument);
            self.read_property(argument);
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_template_literal(&mut self, template: &oxc_ast::ast::TemplateLiteral<'a>) {
        for expression in &template.expressions {
            self.read(expression);
        }
        walk::walk_template_literal(self, template);
    }

    fn visit_binary_expression(&mut self, binary: &oxc_ast::ast::BinaryExpression<'a>) {
        if matches!(
            binary.operator,
            BinaryOperator::Addition
                | BinaryOperator::LessThan
                | BinaryOperator::LessEqualThan
                | BinaryOperator::GreaterThan
                | BinaryOperator::GreaterEqualThan
        ) {
            self.read(&binary.left);
            self.read(&binary.right);
        }
        walk::walk_binary_expression(self, binary);
    }
}

/// Reading a property calls the getter. It does not expose the accessor
/// function itself. A more complex getter could return a function declared
/// in its body, whose source the caller would then see.
fn returns_a_field(body: &[Statement<'_>]) -> bool {
    let [Statement::ReturnStatement(returned)] = body else {
        return false;
    };
    let Some(mut value) = returned.argument.as_ref() else {
        return false;
    };
    while let Expression::StaticMemberExpression(member) = value {
        value = &member.object;
    }
    matches!(value, Expression::ThisExpression(_)) || value.is_literal()
}

/// A descriptor exposes the accessor functions as `get` and `set`. For
/// ordinary methods and fields it is the property's own name that matters.
fn reads_function_property<State>(
    context: &TraverseCtx<'_, State>,
    names: &HashSet<String>,
    body: &[Statement<'_>],
) -> bool {
    use oxc_ast::ast::MethodDefinitionKind;
    let (key, kind) = match context.parent() {
        Ancestor::ObjectPropertyValue(property) => (property.key(), *property.kind()),
        Ancestor::MethodDefinitionValue(method) => {
            let kind = match method.kind() {
                MethodDefinitionKind::Get => PropertyKind::Get,
                MethodDefinitionKind::Set => PropertyKind::Set,
                _ => PropertyKind::Init,
            };
            (method.key(), kind)
        }
        Ancestor::PropertyDefinitionValue(property) => (property.key(), PropertyKind::Init),
        _ => return false,
    };
    let named = || {
        key.static_name()
            .is_some_and(|name| names.contains(name.as_ref()))
    };
    match kind {
        PropertyKind::Set => names.contains("set"),
        PropertyKind::Get => names.contains("get") || (named() && !returns_a_field(body)),
        PropertyKind::Init => named(),
    }
}

/// The bindings a function is reached through where it is defined: its own
/// name, and the variable it initializes or is assigned to.
fn bound_symbols<State>(
    own: Option<&oxc_ast::ast::BindingIdentifier<'_>>,
    scoping: &oxc_semantic::Scoping,
    context: &TraverseCtx<'_, State>,
) -> Vec<SymbolId> {
    let mut symbols = own
        .and_then(|identifier| identifier.symbol_id.get())
        .into_iter()
        .collect::<Vec<_>>();
    match context.ancestors().next() {
        Some(Ancestor::VariableDeclaratorInit(parent)) => symbols.extend(
            parent
                .id()
                .get_binding_identifier()
                .and_then(|identifier| identifier.symbol_id.get()),
        ),
        Some(Ancestor::AssignmentExpressionRight(parent)) => {
            if let AssignmentTarget::AssignmentTargetIdentifier(target) = parent.left() {
                symbols.extend(referenced_symbol(target, scoping));
            }
        }
        _ => {}
    }
    symbols
}

struct SafetyScanner<'s> {
    source: &'s str,
    file: &'s str,
    scoping: &'s oxc_semantic::Scoping,
    source_reads: HashSet<SymbolId>,
    source_read_properties: HashSet<String>,
    source_sensitive_functions: HashSet<SpanKey>,
    function_limitations: Vec<CandidateLimitation>,
    with_limitations: Vec<CandidateLimitation>,
    dynamic_limitations: Vec<CandidateLimitation>,
    unsafe_function_depth: usize,
    with_depth: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PointPass {
    Statements,
    Functions,
}

struct PointCollector<'s> {
    source: &'s str,
    file: &'s str,
    pass: PointPass,
    points: Vec<CandidatePoint>,
    statement_targets: HashMap<SpanKey, Vec<String>>,
    function_targets: HashMap<SpanKey, String>,
    rendered_targets: HashMap<SpanKey, String>,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    erased_imports: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    ambient_depth: usize,
}

#[derive(Default)]
struct PointAnalysis {
    points: Vec<CandidatePoint>,
    statement_targets: HashMap<SpanKey, Vec<String>>,
    function_targets: HashMap<SpanKey, String>,
    rendered_targets: HashMap<SpanKey, String>,
}

#[derive(Clone)]
struct PointTarget {
    index: usize,
}

impl PointCollector<'_> {
    fn point(&self, span: Span, kind: &str, label: Option<String>) -> CandidatePoint {
        let (line, column) = line_and_utf16_column(self.source, span.start as usize);
        CandidatePoint {
            id: stable_id(self.source, self.file, kind, span, ""),
            kind: kind.to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, span).to_string(),
            label,
        }
    }

    fn unsafe_context(&self) -> bool {
        self.unsafe_function_depth > 0 || self.with_depth > 0 || self.ambient_depth > 0
    }

    fn exit_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

fn function_label<State>(
    own_name: Option<&str>,
    context: &TraverseCtx<'_, State>,
) -> Option<String> {
    if let Some(name) = own_name {
        return Some(name.to_string());
    }
    // A method's point is its whole definition, never labelled here.
    match context.parent() {
        Ancestor::ObjectPropertyValue(parent) => property_label(parent.key()),
        Ancestor::VariableDeclaratorInit(parent) => parent
            .id()
            .get_binding_identifier()
            .map(|identifier| identifier.name.to_string()),
        _ => None,
    }
}

fn property_label(key: &PropertyKey<'_>) -> Option<String> {
    key.static_name().map(|name| name.into_owned())
}

fn function_point_span<State>(span: Span, context: &TraverseCtx<'_, State>) -> Span {
    match context.ancestors().next() {
        Some(Ancestor::ObjectPropertyValue(parent))
            if *parent.method() || *parent.kind() != PropertyKind::Init =>
        {
            *parent.span()
        }
        Some(Ancestor::MethodDefinitionValue(parent)) => *parent.span(),
        _ => span,
    }
}

fn type_only_import(statement: &Statement<'_>) -> bool {
    let Statement::ImportDeclaration(declaration) = statement else {
        return false;
    };
    // Inline `import { type T }` can leave an empty runtime import under
    // verbatimModuleSyntax. Only declaration-level `import type` is universal.
    declaration.import_kind == ImportOrExportKind::Type
}

/// Local binding classification, not dependency/taint analysis. The caller
/// enables implicit elision only for a recognized compiler configuration.
fn erased_imports(
    program: &Program<'_>,
    scoping: &oxc_semantic::Scoping,
    elide_type_imports: bool,
) -> HashSet<SpanKey> {
    program
        .body
        .iter()
        .filter_map(|statement| {
            let Statement::ImportDeclaration(declaration) = statement else {
                return None;
            };
            let erased = declaration.import_kind == ImportOrExportKind::Type
                || (elide_type_imports
                    && program.source_type.is_typescript()
                    && !program.source_type.is_jsx()
                    && declaration.specifiers.as_ref().is_some_and(|specifiers| {
                        !specifiers.is_empty()
                            && specifiers.iter().all(|specifier| {
                                let local = match specifier {
                                    ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                        if s.import_kind == ImportOrExportKind::Type {
                                            return true;
                                        }
                                        &s.local
                                    }
                                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                        &s.local
                                    }
                                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                                        &s.local
                                    }
                                };
                                local.symbol_id.get().is_some_and(|symbol| {
                                    let mut refs =
                                        scoping.get_resolved_references(symbol).peekable();
                                    // An unused binding may be needed by a JSX/decorator
                                    // transform. Only positively identified type uses count.
                                    refs.peek().is_some() && refs.all(|r| r.flags().is_type_only())
                                })
                            })
                    }));
            erased.then_some(span_key(declaration.span))
        })
        .collect()
}

/// Holds the rewrite to the plan: a tree it rewrites as planned is planned.
fn assert_planned<T>(targets: &HashMap<SpanKey, T>, span: Span) {
    targets
        .get(&span_key(span))
        .expect("a declarator's logical initializer is planned");
}

fn executable_statement(statement: &Statement<'_>) -> bool {
    !matches!(
        statement,
        Statement::BlockStatement(_)
            | Statement::EmptyStatement(_)
            | Statement::FunctionDeclaration(_)
            | Statement::ExportNamedDeclaration(_)
            | Statement::ExportDefaultDeclaration(_)
    ) && !statement.is_typescript_syntax()
        && !type_only_import(statement)
}

impl<'a> Traverse<'a, ()> for PointCollector<'_> {
    fn enter_statement(&mut self, node: &mut Statement<'a>, context: &mut TraverseCtx<'a, ()>) {
        let mut ancestors = context.ancestors();
        let parent = ancestors.next();
        let expression_arrow_body = matches!(parent, Some(Ancestor::FunctionBodyStatements(_)))
            && matches!(ancestors.next(), Some(Ancestor::ArrowFunctionExpressionBody(arrow)) if *arrow.expression());
        if self.pass != PointPass::Statements
            || self.unsafe_context()
            || !executable_statement(node)
            || self.erased_imports.contains(&span_key(node.span()))
            || matches!(parent, Some(Ancestor::LabeledStatementBody(_)))
            || expression_arrow_body
        {
            return;
        }
        let point = self.point(node.span(), "statement", None);
        self.statement_targets
            .entry(span_key(node.span()))
            .or_default()
            .push(point.id.clone());
        self.points.push(point);
    }

    // A JSX tree is one statement, so everything rendered inside it -- an
    // `aria-label={label(state)}`, a child `{formatted(value)}` -- counted as
    // covered the moment the component rendered once, even when that
    // expression never evaluated. It is also the seam a UI assertion attaches
    // to: `toHaveAccessibleName` is about the attribute and `toHaveTextContent`
    // about the child, and with one statement for the whole tree neither could
    // be named apart from the other.
    //
    // Only expressions that can independently fail to evaluate earn a point.
    // A bare identifier or member chain cannot -- it is reached exactly when
    // the enclosing statement is -- and a function is already measured where
    // it is called rather than where it is created.
    fn enter_expression(&mut self, node: &mut Expression<'a>, context: &mut TraverseCtx<'a, ()>) {
        if self.pass != PointPass::Statements
            || self.unsafe_context()
            || !matches!(
                context.ancestors().next(),
                Some(Ancestor::JSXExpressionContainerExpression(_))
            )
            || !rendered_expression_is_measurable(node)
        {
            return;
        }
        let span = node.span();
        let point = self.point(span, "statement", Some("jsx-rendered-expression".into()));
        self.rendered_targets
            .insert(span_key(span), point.id.clone());
        self.points.push(point);
    }

    fn enter_declaration(&mut self, node: &mut Declaration<'a>, context: &mut TraverseCtx<'a, ()>) {
        if self.pass != PointPass::Statements
            || self.unsafe_context()
            || node.is_typescript_syntax()
            || matches!(node, Declaration::FunctionDeclaration(_))
            || !matches!(
                context.ancestors().next(),
                Some(Ancestor::ExportNamedDeclarationDeclaration(_))
                    | Some(Ancestor::ExportDefaultDeclarationDeclaration(_))
            )
        {
            return;
        }
        let point = self.point(node.span(), "statement", None);
        self.statement_targets
            .entry(span_key(node.span()))
            .or_default()
            .push(point.id.clone());
        self.points.push(point);
    }

    fn enter_class(&mut self, node: &mut Class<'a>, context: &mut TraverseCtx<'a, ()>) {
        // oxc represents `export default class` directly inside
        // ExportDefaultDeclarationKind rather than through Declaration, so it
        // does not reach enter_declaration. Babel treats the inner class as the
        // executable statement obligation (excluding the `export default`
        // prefix), which is also the location where the probe belongs.
        if self.pass != PointPass::Statements
            || self.unsafe_context()
            || node.declare
            || !matches!(
                context.ancestors().next(),
                Some(Ancestor::ExportDefaultDeclarationDeclaration(_))
            )
        {
            return;
        }
        let point = self.point(node.span, "statement", None);
        self.statement_targets
            .entry(span_key(node.span))
            .or_default()
            .push(point.id.clone());
        self.points.push(point);
    }

    fn enter_function(&mut self, node: &mut Function<'a>, context: &mut TraverseCtx<'a, ()>) {
        let point_span = function_point_span(node.span, context);
        let label = if point_span == node.span {
            function_label(node.id.as_ref().map(|id| id.name.as_str()), context)
        } else {
            None
        };
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
            return;
        }
        if self.pass == PointPass::Functions && !self.unsafe_context() && node.body.is_some() {
            let point = self.point(point_span, "function", label);
            self.function_targets
                .insert(span_key(node.span), point.id.clone());
            self.points.push(point);
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        // A method or an accessor, whose point is its whole definition, is a
        // function, never an arrow: an arrow's point is its own span.
        let label = function_label(None, context);
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
            return;
        }
        if self.pass == PointPass::Functions && !self.unsafe_context() {
            let point = self.point(node.span, "function", label);
            self.function_targets
                .insert(span_key(node.span), point.id.clone());
            self.points.push(point);
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_ts_global_declaration(
        &mut self,
        _node: &mut TSGlobalDeclaration<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.ambient_depth += 1;
    }

    fn exit_ts_global_declaration(
        &mut self,
        _node: &mut TSGlobalDeclaration<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.ambient_depth -= 1;
    }

    fn enter_ts_module_declaration(
        &mut self,
        node: &mut TSModuleDeclaration<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if node.declare {
            self.ambient_depth += 1;
        }
    }

    fn exit_ts_module_declaration(
        &mut self,
        node: &mut TSModuleDeclaration<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if node.declare {
            self.ambient_depth -= 1;
        }
    }
}

/// Whether a JSX expression container holds something that can independently
/// fail to evaluate, and so is worth a coverage obligation of its own.
fn rendered_expression_is_measurable(expression: &Expression<'_>) -> bool {
    match expression {
        // Already measured where it is called.
        Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => false,
        // Reached exactly when the enclosing statement is.
        Expression::Identifier(_)
        | Expression::ThisExpression(_)
        | Expression::StaticMemberExpression(_)
        | Expression::ComputedMemberExpression(_)
        | Expression::PrivateFieldExpression(_)
        | Expression::JSXElement(_)
        | Expression::JSXFragment(_) => false,
        // `user?.id` is a member access that happens to short-circuit; it is
        // reached with the statement like any other. `user?.load()` is not.
        Expression::ChainExpression(chain) => {
            matches!(chain.expression, ChainElement::CallExpression(_))
        }
        other => !other.is_literal(),
    }
}

/// What the read-only collectors find, in one walk of the program: each
/// hook goes to every collector in turn, and each keeps its own state, so
/// what one finds is what it would find walking alone.
struct Analyses {
    points: PointAnalysis,
    optional: OptionalMemberAnalysis,
    call: OptionalCallAnalysis,
    assignment: LogicalAssignmentAnalysis,
    default: DefaultAnalysis,
    extended: ExtendedAnalysis,
    logical: LogicalBranchAnalysis,
    switch: SwitchAnalysis,
}

struct AnalysisCollectors<'s> {
    statements: PointCollector<'s>,
    functions: PointCollector<'s>,
    optional: OptionalMemberCollector<'s>,
    call: OptionalCallCollector<'s>,
    assignment: LogicalAssignmentCollector<'s>,
    default: DefaultCollector<'s>,
    extended: ExtendedCollector<'s>,
    logical: LogicalBranchCollector<'s>,
    switch: SwitchCollector<'s>,
}

macro_rules! forward_hooks {
    ($($hook:ident: $node:ident),* $(,)?) => {
        $(
            fn $hook(&mut self, node: &mut $node<'a>, context: &mut TraverseCtx<'a, ()>) {
                Traverse::$hook(&mut self.statements, node, context);
                Traverse::$hook(&mut self.functions, node, context);
                Traverse::$hook(&mut self.optional, node, context);
                Traverse::$hook(&mut self.call, node, context);
                Traverse::$hook(&mut self.assignment, node, context);
                Traverse::$hook(&mut self.default, node, context);
                Traverse::$hook(&mut self.extended, node, context);
                Traverse::$hook(&mut self.logical, node, context);
                Traverse::$hook(&mut self.switch, node, context);
            }
        )*
    };
}

impl<'a> Traverse<'a, ()> for AnalysisCollectors<'_> {
    forward_hooks! {
        enter_statement: Statement,
        enter_expression: Expression,
        enter_declaration: Declaration,
        enter_class: Class,
        enter_function: Function,
        exit_function: Function,
        enter_arrow_function_expression: ArrowFunctionExpression,
        exit_arrow_function_expression: ArrowFunctionExpression,
        enter_with_statement: WithStatement,
        exit_with_statement: WithStatement,
        enter_ts_global_declaration: TSGlobalDeclaration,
        exit_ts_global_declaration: TSGlobalDeclaration,
        enter_ts_module_declaration: TSModuleDeclaration,
        exit_ts_module_declaration: TSModuleDeclaration,
        enter_switch_statement: SwitchStatement,
        enter_try_statement: TryStatement,
        exit_try_statement: TryStatement,
        enter_for_in_statement: ForInStatement,
        exit_for_in_statement: ForInStatement,
        enter_for_of_statement: ForOfStatement,
        exit_for_of_statement: ForOfStatement,
        enter_variable_declaration: VariableDeclaration,
        enter_chain_expression: ChainExpression,
        exit_chain_expression: ChainExpression,
        enter_call_expression: CallExpression,
        enter_computed_member_expression: ComputedMemberExpression,
        enter_static_member_expression: StaticMemberExpression,
        enter_private_field_expression: PrivateFieldExpression,
        exit_assignment_expression: AssignmentExpression,
        exit_logical_expression: LogicalExpression,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_analyses<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    source: &str,
    file: &str,
    source_sensitive_functions: &HashSet<SpanKey>,
    erased_imports: &HashSet<SpanKey>,
    entered_loops: HashSet<SpanKey>,
    decision_logical_nodes: &HashSet<SpanKey>,
) -> Analyses {
    let points = |pass| PointCollector {
        source,
        file,
        pass,
        points: Vec::new(),
        statement_targets: HashMap::default(),
        function_targets: HashMap::default(),
        rendered_targets: HashMap::default(),
        source_sensitive_functions,
        erased_imports,
        unsafe_function_depth: 0,
        with_depth: 0,
        ambient_depth: 0,
    };
    let mut collectors = AnalysisCollectors {
        statements: points(PointPass::Statements),
        functions: points(PointPass::Functions),
        optional: OptionalMemberCollector {
            source,
            file,
            source_sensitive_functions,
            unsafe_function_depth: 0,
            with_depth: 0,
            analysis: OptionalMemberAnalysis::default(),
        },
        call: OptionalCallCollector {
            source,
            file,
            source_sensitive_functions,
            unsafe_function_depth: 0,
            with_depth: 0,
            chain_roots: Vec::new(),
            analysis: OptionalCallAnalysis::default(),
        },
        assignment: LogicalAssignmentCollector {
            source,
            file,
            source_sensitive_functions,
            unsafe_function_depth: 0,
            with_depth: 0,
            analysis: LogicalAssignmentAnalysis::default(),
        },
        default: DefaultCollector {
            source,
            file,
            source_sensitive_functions,
            unsafe_function_depth: 0,
            with_depth: 0,
            analysis: DefaultAnalysis::default(),
        },
        extended: ExtendedCollector {
            source,
            file,
            source_sensitive_functions,
            entered_loops,
            unsafe_function_depth: 0,
            with_depth: 0,
            analysis: ExtendedAnalysis::default(),
        },
        logical: LogicalBranchCollector {
            source,
            file,
            decision_logical_nodes,
            source_sensitive_functions,
            unsafe_function_depth: 0,
            with_depth: 0,
            analysis: LogicalBranchAnalysis::default(),
        },
        switch: SwitchCollector {
            source,
            file,
            source_sensitive_functions,
            unsafe_function_depth: 0,
            with_depth: 0,
            analysis: SwitchAnalysis::default(),
        },
    };
    traverse_mut(&mut collectors, allocator, program, Default::default(), ());
    let mut points = PointAnalysis::default();
    for collector in [collectors.statements, collectors.functions] {
        points.points.extend(collector.points);
        points.statement_targets.extend(collector.statement_targets);
        points.function_targets.extend(collector.function_targets);
        points.rendered_targets.extend(collector.rendered_targets);
    }
    Analyses {
        points,
        optional: collectors.optional.analysis,
        call: collectors.call.analysis,
        assignment: collectors.assignment.analysis,
        default: collectors.default.analysis,
        extended: collectors.extended.analysis,
        logical: collectors.logical.analysis,
        switch: collectors.switch.analysis,
    }
}

impl<'s> SafetyScanner<'s> {
    fn new(source: &'s str, file: &'s str, scoping: &'s oxc_semantic::Scoping) -> Self {
        Self {
            source,
            file,
            scoping,
            source_reads: HashSet::default(),
            source_read_properties: HashSet::default(),
            source_sensitive_functions: HashSet::default(),
            function_limitations: Vec::new(),
            with_limitations: Vec::new(),
            dynamic_limitations: Vec::new(),
            unsafe_function_depth: 0,
            with_depth: 0,
        }
    }

    fn limitation(
        &self,
        span: Span,
        kind: &str,
        suffix: &str,
        reason: &str,
    ) -> CandidateLimitation {
        let (line, column) = line_and_utf16_column(self.source, span.start as usize);
        CandidateLimitation {
            id: stable_id(self.source, self.file, kind, span, suffix),
            kind: kind.to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, span).to_string(),
            reason: reason.to_string(),
        }
    }

    fn enter_source_sensitive_function<State>(
        &mut self,
        span: Span,
        body: &[Statement<'_>],
        bindings: Vec<SymbolId>,
        context: &TraverseCtx<'_, State>,
    ) {
        // A function handed to a compile-time style macro never runs: the
        // bundler's plugin evaluates it while building and replaces the whole
        // call. Probing its body has nothing to measure and breaks the build
        // (StyleX rejects a block-bodied dynamic style). Leave it as source,
        // with no limitation: there is no runtime behavior to lose.
        if compile_time_macro_argument(context) {
            self.source_sensitive_functions.insert(span_key(span));
            self.unsafe_function_depth += 1;
            return;
        }
        let sensitive = observes_function_source(span, context)
            || bindings
                .iter()
                .any(|symbol| self.source_reads.contains(symbol))
            || reads_function_property(context, &self.source_read_properties, body);
        if sensitive {
            self.source_sensitive_functions.insert(span_key(span));
            let limitation = self.limitation(
                span,
                "semantic-safety",
                "function-source",
                "function body is left uninstrumented because this expression observes or coerces Function source text",
            );
            self.function_limitations.push(limitation);
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_source_sensitive_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }

    fn is_unsafe_context(&self) -> bool {
        self.unsafe_function_depth > 0 || self.with_depth > 0
    }
}

impl<'a> Traverse<'a, ()> for SafetyScanner<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, context: &mut TraverseCtx<'a, ()>) {
        let bindings = bound_symbols(node.id.as_ref(), self.scoping, context);
        let body = node
            .body
            .as_ref()
            .map_or(&[][..], |body| body.statements.as_slice());
        self.enter_source_sensitive_function(node.span, body, bindings, context);
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_sensitive_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        let bindings = bound_symbols(None, self.scoping, context);
        self.enter_source_sensitive_function(node.span, &[], bindings, context);
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_sensitive_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        let limitation = self.limitation(
            node.span,
            "semantic-safety",
            "with-environment",
            "with-statement body is left uninstrumented because its object environment can intercept probe identifiers",
        );
        self.with_limitations.push(limitation);
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_call_expression(
        &mut self,
        node: &mut CallExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self.is_unsafe_context() || !expression_is_identifier(&node.callee, "eval") {
            return;
        }
        let limitation = self.limitation(
            node.span,
            "dynamic-code",
            "eval",
            "eval-generated source has no stable pre-run coverage denominator",
        );
        self.dynamic_limitations.push(limitation);
    }

    fn enter_new_expression(
        &mut self,
        node: &mut NewExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self.is_unsafe_context() || !expression_is_identifier(&node.callee, "Function") {
            return;
        }
        let limitation = self.limitation(
            node.span,
            "dynamic-code",
            "Function",
            "Function-generated source has no stable pre-run coverage denominator",
        );
        self.dynamic_limitations.push(limitation);
    }
}

/// The file's one semantic build, read by every analysis that needs its
/// bindings. oxc_traverse uses resolved lexical scope IDs while walking
/// ancestry; building semantics initializes those IDs without changing the
/// AST.
struct FileSemantics {
    scoping: oxc_semantic::Scoping,
    entered_loops: HashSet<SpanKey>,
}

fn file_semantics(program: &Program<'_>) -> FileSemantics {
    let semantic = SemanticBuilder::new().build(program).semantic;
    let entered_loops = provably_entered_loops(&semantic);
    FileSemantics {
        scoping: semantic.into_scoping(),
        entered_loops,
    }
}

fn analyze_safety<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    source: &str,
    file: &str,
    scoping: &oxc_semantic::Scoping,
) -> SafetyAnalysis {
    let mut reads = SourceReads {
        scoping,
        symbols: HashSet::default(),
        properties: HashSet::default(),
    };
    reads.visit_program(program);
    let mut scanner = SafetyScanner::new(source, file, scoping);
    scanner.source_reads = reads.symbols;
    scanner.source_read_properties = reads.properties;
    traverse_mut(&mut scanner, allocator, program, Default::default(), ());
    let mut semantic_limitations = scanner.function_limitations;
    semantic_limitations.extend(scanner.with_limitations);
    SafetyAnalysis {
        source_sensitive_functions: scanner.source_sensitive_functions,
        semantic_limitations,
        dynamic_limitations: scanner.dynamic_limitations,
    }
}

fn span_key(span: Span) -> SpanKey {
    (span.start, span.end)
}

fn expression_is_identifier(expression: &Expression<'_>, name: &str) -> bool {
    matches!(expression, Expression::Identifier(identifier) if identifier.name == name)
}

fn binding_identifier_name(pattern: &BindingPattern<'_>) -> Option<String> {
    match pattern {
        BindingPattern::BindingIdentifier(identifier) => Some(identifier.name.to_string()),
        _ => None,
    }
}

fn expression_is_anonymous_definition(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::ArrowFunctionExpression(_) => true,
        Expression::FunctionExpression(function) => function.id.is_none(),
        Expression::ClassExpression(class) => class.id.is_none(),
        Expression::ParenthesizedExpression(expression) => {
            expression_is_anonymous_definition(&expression.expression)
        }
        Expression::TSAsExpression(expression) => {
            expression_is_anonymous_definition(&expression.expression)
        }
        Expression::TSSatisfiesExpression(expression) => {
            expression_is_anonymous_definition(&expression.expression)
        }
        Expression::TSTypeAssertion(expression) => {
            expression_is_anonymous_definition(&expression.expression)
        }
        Expression::TSNonNullExpression(expression) => {
            expression_is_anonymous_definition(&expression.expression)
        }
        _ => false,
    }
}

/// Takes a type assertion off an assignment target before the program is
/// printed.
///
/// The printer writes `(buffer[0] as string) += child` without its
/// parentheses, and `buffer[0] as string += child` does not parse: hono's
/// `src/jsx/base.ts` and `src/helper/html/index.ts` came out as files neither
/// TypeScript nor a bundler could read. An assertion on a target says nothing
/// at run time, and the instrumented file is not type-checked, so the target
/// is printed without it.
struct AssertedTargetTransformer<'a> {
    ast: AstBuilder<'a>,
    /// Every one of Supercov's own names the program reads, gathered on this
    /// last walk over it for `prune_unused_runtime_helpers`.
    referenced: Vec<&'a str>,
    /// Adjacent statement probes are merged on this walk too.
    merger: Option<AdjacentProbeMerger>,
    /// The assertions' text taken off.
    edits: crate::js_edits::Edits,
    /// The target of the assignment last printed again around it.
    reprinted: Option<Span>,
}

impl<'a> AssertedTargetTransformer<'a> {
    /// Where the target is once every assertion and parenthesis around it
    /// is taken off, as `target` takes them.
    /// Whether it is a non-null assertion, too.
    fn stripped(mut expression: &Expression<'a>) -> (Span, bool) {
        loop {
            expression = match expression {
                Expression::TSAsExpression(asserted) => &asserted.expression,
                Expression::TSSatisfiesExpression(asserted) => &asserted.expression,
                Expression::ParenthesizedExpression(parenthesized) => &parenthesized.expression,
                _ => {
                    return (
                        expression.span(),
                        matches!(expression, Expression::TSNonNullExpression(_)),
                    );
                }
            };
        }
    }

    fn record_reprint(
        &mut self,
        assignment: &oxc_ast::ast::AssignmentExpression<'a>,
        outer: Span,
        (inner, non_null): (Span, bool),
    ) {
        // The value's own text: a decision's wrapper may stand in its place.
        let right =
            authored_span(&assignment.right).expect("an assignment's value is the author's");
        self.reprinted = Some(outer);
        self.edits.replace(assignment.span.start, inner.start, "(");
        // After a non-null target the printer puts a space, as it keeps
        // `!=` from forming.
        let operator = assignment.operator.as_str();
        let spaced = if non_null {
            format!(" {operator}")
        } else {
            operator.to_owned()
        };
        self.edits.replace(inner.end, right.start, &spaced);
        self.edits
            .close_expression(right.end, assignment.span.start, ")");
    }

    /// The target an assertion wraps. The parser allows only targets there
    /// (`(f() as T) = v` is a syntax error): a name, a member, a wrapper or
    /// parentheses.
    fn target(expression: Expression<'a>) -> oxc_ast::ast::SimpleAssignmentTarget<'a> {
        match expression {
            Expression::Identifier(identifier) => {
                oxc_ast::ast::SimpleAssignmentTarget::AssignmentTargetIdentifier(identifier)
            }
            Expression::TSAsExpression(asserted) => {
                oxc_ast::ast::SimpleAssignmentTarget::TSAsExpression(asserted)
            }
            Expression::TSSatisfiesExpression(asserted) => {
                oxc_ast::ast::SimpleAssignmentTarget::TSSatisfiesExpression(asserted)
            }
            Expression::TSNonNullExpression(asserted) => {
                oxc_ast::ast::SimpleAssignmentTarget::TSNonNullExpression(asserted)
            }
            Expression::TSTypeAssertion(asserted) => {
                oxc_ast::ast::SimpleAssignmentTarget::TSTypeAssertion(asserted)
            }
            Expression::ParenthesizedExpression(parenthesized) => {
                Self::target(parenthesized.unbox().expression)
            }
            member => member.into_member_expression().into(),
        }
    }
}

impl<'a> VisitMut<'a> for AssertedTargetTransformer<'a> {
    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        walk_mut::walk_statements(self, statements);
        if let Some(merger) = self.merger.as_mut() {
            merger.merge(statements);
        }
    }

    fn visit_identifier_reference(
        &mut self,
        reference: &mut oxc_ast::ast::IdentifierReference<'a>,
    ) {
        let name = reference.name.as_str();
        // A file's probes read the same few names thousands of times.
        if (name.starts_with("__sc") || name.starts_with("__supercov"))
            && !self.referenced.contains(&name)
        {
            self.referenced.push(name);
        }
    }

    fn visit_assignment_expression(
        &mut self,
        assignment: &mut oxc_ast::ast::AssignmentExpression<'a>,
    ) {
        // The copy prints an assignment whose target loses its
        // assertion again: `(target=value)`, the author's target and value
        // in it.
        if let Some(simple) = assignment.left.as_simple_assignment_target() {
            let outer = simple.span();
            let inner = match simple {
                oxc_ast::ast::SimpleAssignmentTarget::TSAsExpression(asserted) => {
                    Some(Self::stripped(&asserted.expression))
                }
                oxc_ast::ast::SimpleAssignmentTarget::TSSatisfiesExpression(asserted) => {
                    Some(Self::stripped(&asserted.expression))
                }
                _ => None,
            };
            if let Some(inner) = inner {
                self.record_reprint(assignment, outer, inner);
            }
        }
        walk_mut::walk_assignment_expression(self, assignment);
    }

    fn visit_simple_assignment_target(
        &mut self,
        target: &mut oxc_ast::ast::SimpleAssignmentTarget<'a>,
    ) {
        let outer = target.span();
        loop {
            let inner = match target {
                oxc_ast::ast::SimpleAssignmentTarget::TSAsExpression(asserted) => {
                    &mut asserted.expression
                }
                oxc_ast::ast::SimpleAssignmentTarget::TSSatisfiesExpression(asserted) => {
                    &mut asserted.expression
                }
                _ => break,
            };
            *target = Self::target(inner.take_in(self.ast.allocator));
        }
        if target.span() != outer && self.reprinted != Some(outer) {
            let inner = target.span();
            self.edits.replace(outer.start, inner.start, "");
            self.edits.replace(inner.end, outer.end, "");
        }
        walk_mut::walk_simple_assignment_target(self, target);
    }
}

/// The module a directly run TypeScript file names its helpers' types from.
/// The frontend replaces it with the path to the runtime beside the file.
pub const RUNTIME_TYPES_MODULE: &str = "virtual:supercov-helper-types";

/// `typeof import("…").helper`, as the annotation of the variable a helper is
/// bound to.
fn runtime_helper_type<'a>(
    allocator: &'a Allocator,
    source_type: SourceType,
    helper: &str,
) -> Option<oxc_allocator::Box<'a, oxc_ast::ast::TSTypeAnnotation<'a>>> {
    let text = allocator.alloc_str(&format!(
        "var helper: typeof import(\"{RUNTIME_TYPES_MODULE}\").{helper};"
    ));
    let mut parsed = Parser::new(allocator, text, source_type).parse();
    match (parsed.errors.is_empty(), parsed.program.body.as_mut_slice()) {
        (true, [Statement::VariableDeclaration(declaration)]) => {
            declaration.declarations[0].type_annotation.take()
        }
        _ => None,
    }
}

// Not `#[cfg(test)]`, nor the statements that read them: a statement under
// it is compiled only into the crate's own tests, so a run measuring
// Supercov from its unit tests and one measuring it from its command's
// tests would count different statements, and could not be merged. Outside
// the tests nothing sets them.
thread_local! {
    /// In this crate's tests, on the thread that sets it: the mutants on or
    /// off whatever `SUPERCOV_MUTANTS` says.
    pub(crate) static MUTANTS_FOR_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// With the mutants on, their probes left out, so a test can see which
    /// links only the probes make.
    pub(crate) static PROBES_FOR_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// In this crate's tests, on the thread that sets it: strong mode on or
    /// off whatever `SUPERCOV_STRONG` says.
    pub(crate) static STRONG_FOR_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// In this crate's tests, the pieces the last copy on this thread was
    /// laid out from, or why it could not be.
    pub(crate) static LAST_COPY: std::cell::RefCell<Option<Result<Vec<crate::js_copy::Piece>, String>>> =
        const { std::cell::RefCell::new(None) };
    /// In this crate's tests, on the thread that sets it: the files a strong
    /// pass switches.
    pub(crate) static STRONG_FILES_FOR_TEST: std::cell::RefCell<Option<std::collections::HashSet<String>>> = const { std::cell::RefCell::new(None) };
}

/// The probe and strong switches, for what is kept of a run's sources: those
/// instrumented with the probes off are of no use once they are on, or the
/// reverse, and a strong copy is never a measured one.
pub(crate) fn probe_options() -> (bool, bool) {
    (mutants_enabled(), strong_enabled())
}

/// Whether this is a strong pass, and `file` one it writes switches into.
pub(crate) fn is_switched(file: &str) -> bool {
    strong_enabled() && strong_files().is_none_or(|files| files.contains(file))
}

/// The files a strong pass writes switches into, set by the engine for
/// this process: `None` inside when unset (the environment decides).
static STRONG_FILES: std::sync::Mutex<Option<std::sync::Arc<std::collections::HashSet<String>>>> =
    std::sync::Mutex::new(None);

/// The files the strong pass has mutants to run in, by their paths from
/// the project root; every other file is left as written. `None` switches
/// every file. A process that instruments on its own reads them from the
/// JSON list `SUPERCOV_STRONG_FILES` names.
pub fn set_strong_files(files: Option<std::collections::HashSet<String>>) {
    *STRONG_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = files.map(std::sync::Arc::new);
}

fn strong_files() -> Option<std::sync::Arc<std::collections::HashSet<String>>> {
    if let Some(files) = STRONG_FILES_FOR_TEST.with(|files| files.borrow().clone()) {
        return Some(std::sync::Arc::new(files));
    }
    if let Some(files) = STRONG_FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return Some(files);
    }
    static READ: std::sync::OnceLock<Option<std::sync::Arc<std::collections::HashSet<String>>>> =
        std::sync::OnceLock::new();
    READ.get_or_init(|| listed_strong_files(std::env::var_os("SUPERCOV_STRONG_FILES")))
        .clone()
}

/// The files the JSON list at `path` names: `None` without a path, or
/// without such a list there.
fn listed_strong_files(
    path: Option<std::ffi::OsString>,
) -> Option<std::sync::Arc<std::collections::HashSet<String>>> {
    let bytes = std::fs::read(path?).ok()?;
    let files = serde_json::from_slice::<Vec<String>>(&bytes).ok()?;
    Some(std::sync::Arc::new(files.into_iter().collect()))
}

thread_local! {
    /// Set while `list_mutants` instruments a file only to list its
    /// mutants: they are listed and linked, and no probe is placed, so the
    /// links name only the evidence a plain run records.
    static LISTING_MUTANTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f`, with this thread's instrumentation listing mutants and placing no
/// probe.
pub(crate) fn listing_mutants<T>(f: impl FnOnce() -> T) -> T {
    LISTING_MUTANTS.with(|listing| listing.set(true));
    let result = f();
    LISTING_MUTANTS.with(|listing| listing.set(false));
    result
}

/// Whether instrumentation lists the file's StrykerJS mutants, each linked
/// to its evidence. A plain coverage run does not: it measures coverage
/// only, as fast as without mutants. `supercov mutants` lists them from the
/// sources when it is asked (`listing_mutants`), a strong pass always does,
/// and `SUPERCOV_MUTANTS=1` makes a run list them with their probes, which
/// record the values the weak verdicts read.
pub(crate) fn mutants_enabled() -> bool {
    if let Some(on) = MUTANTS_FOR_TEST.with(std::cell::Cell::get) {
        return on;
    }
    // Read once: nothing in this process sets it, and instrumentation asked
    // several times a file, each read a lock and a copy of the environment's.
    static MUTANTS_ENVIRONMENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    LISTING_MUTANTS.with(std::cell::Cell::get)
        || strong_enabled()
        || *MUTANTS_ENVIRONMENT.get_or_init(|| switched_on(std::env::var("SUPERCOV_MUTANTS").ok()))
}

/// Whether a switch's environment variable, set to `value`, turns it on:
/// `1` or `true`.
fn switched_on(value: Option<String>) -> bool {
    value.is_some_and(|value| matches!(value.trim(), "1" | "true"))
}

/// Strong mode set by the engine for this process: 0 when unset (the
/// environment decides), 1 off, 2 on.
static STRONG_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Switches strong mode on or off for every file this process instruments
/// from now on, whatever `SUPERCOV_STRONG` says; `None` leaves it to
/// `SUPERCOV_STRONG` again. A strong pass sets it before it prepares its
/// instrumented copy, and passes `SUPERCOV_STRONG=1` to the processes it
/// starts.
pub fn set_strong_mode(on: Option<bool>) {
    STRONG_MODE.store(strong_mode_code(on), std::sync::atomic::Ordering::SeqCst);
}

/// `STRONG_MODE`'s value for `on`.
fn strong_mode_code(on: Option<bool>) -> u8 {
    match on {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

/// Strong mode for `STRONG_MODE`'s value, and else for the value of
/// `SUPERCOV_STRONG` that `environment` reads.
fn strong_mode(code: u8, environment: impl FnOnce() -> Option<String>) -> bool {
    match code {
        1 => false,
        2 => true,
        _ => switched_on(environment()),
    }
}

/// Whether instrumentation writes the mutants behind switches (strong
/// mutation, `js_schemata`) instead of placing coverage and weak-mutation
/// probes: `set_strong_mode`, or else `SUPERCOV_STRONG=1`.
pub(crate) fn strong_enabled() -> bool {
    if let Some(on) = STRONG_FOR_TEST.with(std::cell::Cell::get) {
        return on;
    }
    static STRONG_ENVIRONMENT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    strong_mode(
        STRONG_MODE.load(std::sync::atomic::Ordering::SeqCst),
        || {
            STRONG_ENVIRONMENT
                .get_or_init(|| std::env::var("SUPERCOV_STRONG").ok())
                .clone()
        },
    )
}

/// Whether the probes only branches read are placed: unless the run left
/// branches out (`--metric lines`). Mutants are judged by decisions' values,
/// so a run that lists them places every probe whatever it measures.
fn branches_measured() -> bool {
    crate::metric_selection::selected().branches || mutants_enabled()
}

/// Whether the mutants' probes are placed: the comparison probe and those
/// of arithmetic, compound assignment, method calls and concise arrows.
fn probes_enabled() -> bool {
    if !PROBES_FOR_TEST.with(std::cell::Cell::get) {
        return false;
    }
    !LISTING_MUTANTS.with(std::cell::Cell::get) && mutants_enabled()
}

/// The equality comparisons (`===`, `!==`, `==`, `!=`) whose value can be
/// recorded without changing what TypeScript infers: those whose result is
/// only a value -- an object property, an argument, an array element, a JSX
/// value, an assignment's right side, a template's part -- and a returned one
/// unless an operand is a bare name, which TypeScript 5.5 may turn into an
/// inferred type predicate. Conditions, `&&` / `||` / `??` operands and
/// constants' initializers narrow, and are left as written (their values are
/// recorded elsewhere, by the decisions and the logical outcomes).
#[derive(Default)]
struct EqualityValueSites {
    sites: HashSet<SpanKey>,
}

impl EqualityValueSites {
    fn equality(expression: &Expression<'_>) -> Option<Span> {
        let mut expression = expression;
        while let Expression::ParenthesizedExpression(inner) = expression {
            expression = &inner.expression;
        }
        match expression {
            Expression::BinaryExpression(binary)
                if matches!(
                    binary.operator,
                    BinaryOperator::StrictEquality
                        | BinaryOperator::StrictInequality
                        | BinaryOperator::Equality
                        | BinaryOperator::Inequality
                ) =>
            {
                Some(binary.span)
            }
            _ => None,
        }
    }

    /// An operand TypeScript narrows through: a name, `this`, or a property
    /// read from one (`x.kind`, `x?.kind`, `x["kind"]`, `x!.kind`), or the
    /// `typeof` of one. `(s) => s.kind === "circle"` over a union infers
    /// `s is Circle` (TypeScript 5.5), and a call around the comparison made
    /// it `boolean`: an exported predicate, and `xs.filter` with it, widened.
    fn bare_name(expression: &Expression<'_>) -> bool {
        match expression {
            Expression::Identifier(_) | Expression::ThisExpression(_) => true,
            Expression::ParenthesizedExpression(inner) => Self::bare_name(&inner.expression),
            Expression::TSNonNullExpression(inner) => Self::bare_name(&inner.expression),
            Expression::StaticMemberExpression(member) => Self::bare_name(&member.object),
            Expression::PrivateFieldExpression(member) => Self::bare_name(&member.object),
            Expression::ComputedMemberExpression(member) => {
                matches!(
                    member.expression,
                    Expression::StringLiteral(_) | Expression::NumericLiteral(_)
                ) && Self::bare_name(&member.object)
            }
            Expression::ChainExpression(chain) => chain
                .expression
                .as_member_expression()
                .is_some_and(|member| Self::bare_name(member.object())),
            Expression::UnaryExpression(unary) => {
                unary.operator == UnaryOperator::Typeof && Self::bare_name(&unary.argument)
            }
            _ => false,
        }
    }

    fn note(&mut self, expression: &Expression<'_>) {
        if let Some(span) = Self::equality(expression) {
            self.sites.insert(span_key(span));
        }
    }

    /// A returned value or an argument: noted unless an operand is one
    /// TypeScript narrows through (a predicate, or an assertion's argument).
    fn note_returned(&mut self, expression: &Expression<'_>) {
        let mut inner = expression;
        while let Expression::ParenthesizedExpression(parenthesized) = inner {
            inner = &parenthesized.expression;
        }
        if let Expression::BinaryExpression(binary) = inner
            && (Self::bare_name(&binary.left) || Self::bare_name(&binary.right))
        {
            return;
        }
        self.note(expression);
    }
}

impl<'a> Visit<'a> for EqualityValueSites {
    fn visit_object_property(&mut self, property: &oxc_ast::ast::ObjectProperty<'a>) {
        if !property.method && !property.shorthand {
            self.note(&property.value);
        }
        walk::walk_object_property(self, property);
    }

    /// A call's or `new`'s arguments: oxc walks them as one list, never one
    /// by one through `visit_argument`. An argument narrows where its callee
    /// asserts it (`assert(x !== null)`), so one over a name stays as written.
    fn visit_arguments(&mut self, arguments: &oxc_allocator::Vec<'a, Argument<'a>>) {
        for argument in arguments {
            if let Some(expression) = argument.as_expression() {
                self.note_returned(expression);
            }
        }
        walk::walk_arguments(self, arguments);
    }

    fn visit_array_expression_element(&mut self, element: &ArrayExpressionElement<'a>) {
        if let Some(expression) = element.as_expression() {
            self.note(expression);
        }
        walk::walk_array_expression_element(self, element);
    }

    fn visit_jsx_expression_container(&mut self, container: &JSXExpressionContainer<'a>) {
        if let Some(expression) = container.expression.as_expression() {
            self.note(expression);
        }
        walk::walk_jsx_expression_container(self, container);
    }

    fn visit_template_literal(&mut self, template: &oxc_ast::ast::TemplateLiteral<'a>) {
        for expression in &template.expressions {
            self.note(expression);
        }
        walk::walk_template_literal(self, template);
    }

    fn visit_assignment_expression(&mut self, assignment: &AssignmentExpression<'a>) {
        if assignment.operator == AssignmentOperator::Assign {
            self.note(&assignment.right);
        }
        walk::walk_assignment_expression(self, assignment);
    }

    fn visit_return_statement(&mut self, statement: &oxc_ast::ast::ReturnStatement<'a>) {
        if let Some(argument) = &statement.argument {
            self.note_returned(argument);
        }
        walk::walk_return_statement(self, statement);
    }

    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        // An expression body is always one expression statement; a block of
        // one returns nothing.
        if let [Statement::ExpressionStatement(statement)] = arrow.body.statements.as_slice()
            && arrow.expression
        {
            self.note_returned(&statement.expression);
        }
        walk::walk_arrow_function_expression(self, arrow);
    }
}

/// The runtime's probe helpers, in the order a file imports them.
const PROBE_HELPERS: [&str; 7] = [
    "compareV2",
    "arithV2",
    "assignV2",
    "methodV2",
    "valueV2",
    "trackV2",
    "resumeV2",
];

/// The probes' helpers, each named the first time a site of its kind is
/// probed. Named with the file's other helpers' suffix counter and after
/// them, they change no other name; named only where used, a file without a
/// site of a kind imports nothing for it and keeps the names it had.
struct ProbeHelpers<'s> {
    names: CandidateNames<'s>,
    /// By the runtime's export (`compareV2`), in the order they were named.
    named: Vec<(&'static str, String)>,
}

impl ProbeHelpers<'_> {
    fn name(&mut self, export: &'static str) -> String {
        if let Some((_, name)) = self.named.iter().find(|(named, _)| *named == export) {
            return name.clone();
        }
        let mut letters = export.chars();
        let capitalized = letters
            .next()
            .map(|first| first.to_ascii_uppercase().to_string() + letters.as_str())
            .unwrap_or_default();
        let name = self.names.allocate(&format!("__supercov{capitalized}"));
        self.named.push((export, name.clone()));
        name
    }
}

/// `a < b` as `compareV2("file:line:column", a, b, 0)`: the runtime evaluates
/// the operands' relation once, from the values the program computed, and
/// returns the comparison's own result. Relational operators narrow no types,
/// so a call in their place changes nothing TypeScript infers.
struct ComparisonTransformer<'a, 'b> {
    ast: AstBuilder<'a>,
    helpers: ProbeHelpers<'b>,
    equality_sites: HashSet<SpanKey>,
    file: &'b str,
    source: &'b str,
    source_sensitive_functions: HashSet<SpanKey>,
    /// Each comparison wrapped, with its site: the mutants' `compare` links.
    /// Two comparisons can share a site (`a < b < c`), which the span tells.
    placed: Vec<(Span, String)>,
    edits: crate::js_edits::Edits,
}

impl ComparisonTransformer<'_, '_> {
    /// The probe's code for a comparison it records: the relation, or 4 for
    /// an equality whose own value is recorded.
    fn code_of(&self, binary: &oxc_ast::ast::BinaryExpression<'_>) -> Option<u32> {
        // Every relational comparison here is the source's: no pass
        // generates one (they generate `+`, `*`, `===`, `&`, `|` and `^`),
        // and a generated equality's empty span is no equality site.
        Some(match binary.operator {
            BinaryOperator::LessThan => 0,
            BinaryOperator::LessEqualThan => 1,
            BinaryOperator::GreaterThan => 2,
            BinaryOperator::GreaterEqualThan => 3,
            BinaryOperator::StrictEquality
            | BinaryOperator::StrictInequality
            | BinaryOperator::Equality
            | BinaryOperator::Inequality
                if self.equality_sites.contains(&span_key(binary.span)) =>
            {
                4
            }
            _ => return None,
        })
    }

    fn code(&self, expression: &Expression<'_>) -> Option<u32> {
        match expression {
            Expression::BinaryExpression(binary) => self.code_of(binary),
            _ => None,
        }
    }
}

impl<'a> VisitMut<'a> for ComparisonTransformer<'a, '_> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        let mut edits = std::mem::replace(
            &mut self.edits,
            crate::js_edits::Edits::new(crate::js_edits::Stage::Comparison),
        );
        // A relation's node is gone, its operands the call's; an
        // equality stays whole, inside it.
        reprint_lists(&mut edits, self.source, expression, |item| {
            self.code(item).is_some_and(|code| code < 4)
        });
        self.edits = edits;
        let Expression::BinaryExpression(binary) = expression else {
            walk_mut::walk_expression(self, expression);
            return;
        };
        let Some(code) = self.code_of(binary) else {
            self.visit_binary_expression(binary);
            return;
        };
        // Recorded before the walk: a comparison's call opens where its
        // left operand does, outside any comparison that operand is.
        let (line, column) = line_and_utf16_column(self.source, binary.span.start as usize);
        let site = format!("{}:{}:{}", self.file, line, column);
        let compare_v2 = self.helpers.name("compareV2");
        let open = format!("{compare_v2}({},", crate::js_edits::string(&site));
        if code == 4 {
            self.edits
                .wrap(binary.span.start, binary.span.end, &open, ",0,4)", false);
        } else {
            self.edits.wrap(
                binary.span.start,
                binary.span.end,
                &open,
                &format!(",{code})"),
                false,
            );
            self.edits
                .replace(binary.left.span().end, binary.right.span().start, ",");
        }
        self.visit_binary_expression(binary);
        let span = binary.span;
        self.placed.push((span, site.clone()));
        // An equality's own value is what is recorded: the comparison stays
        // whole, as the call's argument, and is evaluated once, there.
        let operands = (code != 4).then(|| {
            (
                binary.left.take_in(self.ast.allocator),
                binary.right.take_in(self.ast.allocator),
            )
        });
        let (left, right) = operands.unwrap_or_else(|| {
            (
                expression.take_in(self.ast.allocator),
                self.ast.expression_numeric_literal(
                    Span::default(),
                    0.0,
                    None,
                    NumberBase::Decimal,
                ),
            )
        });
        let compare_v2 = self.helpers.name("compareV2");
        *expression = self.ast.expression_call(
            span,
            self.ast
                .expression_identifier(Span::default(), self.ast.ident(&compare_v2)),
            NONE,
            self.ast.vec_from_array([
                Argument::from(self.ast.expression_string_literal(
                    Span::default(),
                    self.ast.str(&site),
                    None,
                )),
                Argument::from(left),
                Argument::from(right),
                Argument::from(self.ast.expression_numeric_literal(
                    Span::default(),
                    code as f64,
                    None,
                    NumberBase::Decimal,
                )),
            ]),
            false,
        );
    }
}

/// StrykerJS 10.1.1's MethodExpression names, then the calls whose
/// predicate callback the arrow probe reads through the method.
const INFECTION_METHODS: &[&str] = &[
    "charAt",
    "endsWith",
    "startsWith",
    "every",
    "some",
    "filter",
    "reverse",
    "slice",
    "sort",
    "substr",
    "substring",
    "toLocaleLowerCase",
    "toLocaleUpperCase",
    "toLowerCase",
    "toUpperCase",
    "trim",
    "trimEnd",
    "trimStart",
    "min",
    "max",
    "setDate",
    "setTime",
    "setFullYear",
    "setMonth",
    "setHours",
    "setMinutes",
    "setSeconds",
    "setMilliseconds",
    "setUTCDate",
    "setUTCFullYear",
    "setUTCMonth",
    "setUTCHours",
    "setUTCMinutes",
    "setUTCSeconds",
    "setUTCMilliseconds",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
];

/// Callees that may give an inline arrow an inferred type predicate: their
/// arrows' values are read by the method probe, never wrapped.
const PREDICATE_CONSUMERS: &[&str] = &[
    "filter",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "some",
    "every",
];

fn unparenthesized<'r, 'a>(expression: &'r Expression<'a>) -> &'r Expression<'a> {
    let mut expression = expression;
    while let Expression::ParenthesizedExpression(inner) = expression {
        expression = &inner.expression;
    }
    expression
}

/// Whether an optional link (`?.`) short-circuits through this callee: a
/// receiver taken out of such a chain would run where the chain stopped.
/// The base of a method call's one optional link, where the chain is plain
/// member reads (`base?.a.b.method` or `base?.method`) and the base is a
/// name or `this`, which reading again changes nothing: what the probe
/// tests for null and undefined before the call, as the chain did. The
/// member whose `?.` that is; its object is the base.
fn optional_receiver_base<'r, 'a>(
    callee: &'r Expression<'a>,
) -> Option<&'r StaticMemberExpression<'a>> {
    // A name or `this` has no optional link of its own.
    optional_link(callee).filter(|link| {
        matches!(
            link.object,
            Expression::Identifier(_) | Expression::ThisExpression(_)
        )
    })
}

/// The member with the `?.` of a callee that is static member reads down
/// to it (`base?.a.b.method`, `base?.method`).
fn optional_link<'r, 'a>(callee: &'r Expression<'a>) -> Option<&'r StaticMemberExpression<'a>> {
    let mut link = static_member(callee)?;
    while !link.optional {
        link = static_member(&link.object)?;
    }
    Some(link)
}

/// Whether a callback may be a type predicate TypeScript reads through
/// `every`: anything but an arrow or function expression, which cannot be
/// judged here; one that declares `x is T`; or one whose body is a check
/// TypeScript 5.5 infers a predicate from (`typeof`, `instanceof`, `in`, or
/// a comparison with `null` or `undefined` of its parameter, and `!`, `&&`,
/// `||` of those).
fn may_be_type_predicate(argument: &Argument<'_>) -> bool {
    let Some(expression) = argument.as_expression() else {
        return false;
    };
    let (parameters, return_type, body) = match unparenthesized(expression) {
        Expression::ArrowFunctionExpression(arrow) => (
            &arrow.params,
            &arrow.return_type,
            match arrow.body.statements.as_slice() {
                [Statement::ExpressionStatement(body)] if arrow.expression => {
                    Some(&body.expression)
                }
                [Statement::ReturnStatement(body)] => body.argument.as_ref(),
                _ => None,
            },
        ),
        Expression::FunctionExpression(function) => (
            &function.params,
            &function.return_type,
            match function
                .body
                .as_ref()
                .map(|body| body.statements.as_slice())
            {
                Some([Statement::ReturnStatement(body)]) => body.argument.as_ref(),
                _ => None,
            },
        ),
        _ => return true,
    };
    if return_type.as_ref().is_some_and(|annotation| {
        matches!(
            annotation.type_annotation,
            oxc_ast::ast::TSType::TSTypePredicate(_)
        )
    }) {
        return true;
    }
    let Some(BindingPattern::BindingIdentifier(parameter)) =
        parameters.items.first().map(|item| &item.pattern)
    else {
        return false;
    };
    body.is_some_and(|body| narrowing_check(body, parameter.name.as_str()))
}

fn narrowing_check(expression: &Expression<'_>, parameter: &str) -> bool {
    let is_parameter = |expression: &Expression<'_>| matches!(unparenthesized(expression), Expression::Identifier(identifier) if identifier.name == parameter);
    let nullish = |expression: &Expression<'_>| match unparenthesized(expression) {
        Expression::NullLiteral(_) => true,
        Expression::Identifier(identifier) => identifier.name == "undefined",
        Expression::UnaryExpression(unary) => unary.operator == UnaryOperator::Void,
        _ => false,
    };
    let type_of = |expression: &Expression<'_>| {
        matches!(unparenthesized(expression), Expression::UnaryExpression(unary)
            if unary.operator == UnaryOperator::Typeof && is_parameter(&unary.argument))
    };
    match unparenthesized(expression) {
        Expression::BinaryExpression(binary) => match binary.operator {
            BinaryOperator::Instanceof => is_parameter(&binary.left),
            BinaryOperator::In => is_parameter(&binary.right),
            BinaryOperator::Equality
            | BinaryOperator::Inequality
            | BinaryOperator::StrictEquality
            | BinaryOperator::StrictInequality => {
                (is_parameter(&binary.left) && nullish(&binary.right))
                    || (nullish(&binary.left) && is_parameter(&binary.right))
                    || type_of(&binary.left)
                    || type_of(&binary.right)
            }
            _ => false,
        },
        Expression::UnaryExpression(unary) if unary.operator == UnaryOperator::LogicalNot => {
            narrowing_check(&unary.argument, parameter)
        }
        Expression::LogicalExpression(logical) => {
            narrowing_check(&logical.left, parameter) || narrowing_check(&logical.right, parameter)
        }
        _ => false,
    }
}

fn has_optional_link(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::StaticMemberExpression(member) => {
            member.optional || has_optional_link(&member.object)
        }
        Expression::ComputedMemberExpression(member) => {
            member.optional || has_optional_link(&member.object)
        }
        Expression::PrivateFieldExpression(member) => {
            member.optional || has_optional_link(&member.object)
        }
        Expression::CallExpression(call) => call.optional || has_optional_link(&call.callee),
        Expression::ChainExpression(_) => true,
        _ => false,
    }
}

/// Anything in an expression that runs code or changes state when it is
/// evaluated (a getter is not counted, as for the statement-level groups).
#[derive(Default)]
struct Effects {
    found: bool,
}

impl<'a> Visit<'a> for Effects {
    fn visit_call_expression(&mut self, _: &CallExpression<'a>) {
        self.found = true;
    }
    fn visit_new_expression(&mut self, _: &NewExpression<'a>) {
        self.found = true;
    }
    fn visit_assignment_expression(&mut self, _: &AssignmentExpression<'a>) {
        self.found = true;
    }
    fn visit_update_expression(&mut self, _: &oxc_ast::ast::UpdateExpression<'a>) {
        self.found = true;
    }
    fn visit_await_expression(&mut self, _: &oxc_ast::ast::AwaitExpression<'a>) {
        self.found = true;
    }
    fn visit_yield_expression(&mut self, _: &oxc_ast::ast::YieldExpression<'a>) {
        self.found = true;
    }
    fn visit_tagged_template_expression(&mut self, _: &oxc_ast::ast::TaggedTemplateExpression<'a>) {
        self.found = true;
    }
    fn visit_import_expression(&mut self, _: &oxc_ast::ast::ImportExpression<'a>) {
        self.found = true;
    }
    fn visit_class(&mut self, _: &Class<'a>) {
        self.found = true;
    }
    fn visit_unary_expression(&mut self, unary: &oxc_ast::ast::UnaryExpression<'a>) {
        if unary.operator == UnaryOperator::Delete {
            self.found = true;
            return;
        }
        walk::walk_unary_expression(self, unary);
    }
    fn visit_function(&mut self, _: &Function<'a>, _: ScopeFlags) {}
    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}
}

/// Whether evaluating `expression` runs code or changes state (see
/// [`Effects`]): removing it is then an infection whenever it runs.
pub(crate) fn expression_has_effects(expression: &Expression<'_>) -> bool {
    let mut effects = Effects::default();
    effects.visit_expression(expression);
    effects.found
}

/// A concise arrow body whose value the probe records: one with no effects
/// (a body with effects is infected by their removal whenever the arrow runs)
/// that may be `undefined` (any other body always differs from the mutant's
/// `undefined`). Both are known from the source, so only these need a probe.
fn arrow_value_wrappable(body: &Expression<'_>) -> bool {
    fn maybe_undefined(expression: &Expression<'_>) -> bool {
        match expression {
            Expression::Identifier(identifier) => identifier.name != "undefined",
            Expression::StaticMemberExpression(_)
            | Expression::ComputedMemberExpression(_)
            | Expression::PrivateFieldExpression(_)
            | Expression::ChainExpression(_)
            | Expression::LogicalExpression(_)
            | Expression::ConditionalExpression(_)
            | Expression::ThisExpression(_)
            | Expression::SequenceExpression(_) => true,
            Expression::ParenthesizedExpression(inner) => maybe_undefined(&inner.expression),
            Expression::TSAsExpression(inner) => maybe_undefined(&inner.expression),
            Expression::TSSatisfiesExpression(inner) => maybe_undefined(&inner.expression),
            Expression::TSNonNullExpression(inner) => maybe_undefined(&inner.expression),
            Expression::TSTypeAssertion(inner) => maybe_undefined(&inner.expression),
            _ => false,
        }
    }
    if !maybe_undefined(body) {
        return false;
    }
    let mut effects = Effects::default();
    effects.visit_expression(body);
    !effects.found
}

fn concise_body<'r, 'a>(arrow: &'r ArrowFunctionExpression<'a>) -> Option<&'r Expression<'a>> {
    // An expression body is always one expression statement.
    match arrow.body.statements.as_slice() {
        [Statement::ExpressionStatement(statement)] if arrow.expression => {
            Some(&statement.expression)
        }
        _ => None,
    }
}

/// A `some` or `every` callback that evaluating again changes nothing the
/// program can see, so the probe may run it on the elements the call did not
/// reach: an arrow (not async) with plain parameters whose concise body is
/// made only of names (its parameters, or any other but `arguments` and
/// `eval`), literals, templates of those, property reads by name or literal
/// key (`?.` too), `!`, `typeof`, comparison and equality operators, `&&`,
/// `||`, `??` and conditionals of those. No call, `new`, assignment,
/// update, `delete`, spread, tagged template or `this`. A name read before
/// its declaration throws, which the probe catches. A getter, or a `valueOf`
/// or `toString` a comparison or template calls, can still run code: the
/// probe accepts that, as it already reads the callback's result.
fn pure_callback(arrow: &ArrowFunctionExpression<'_>) -> bool {
    if arrow.r#async || arrow.params.rest.is_some() {
        return false;
    }
    for parameter in &arrow.params.items {
        if !matches!(parameter.pattern, BindingPattern::BindingIdentifier(_))
            || parameter.initializer.is_some()
        {
            return false;
        }
    }
    concise_body(arrow).is_some_and(pure_expression)
}

fn pure_expression(expression: &Expression<'_>) -> bool {
    let pure = pure_expression;
    match expression {
        Expression::Identifier(identifier) => {
            !matches!(identifier.name.as_str(), "arguments" | "eval")
        }
        Expression::TemplateLiteral(template) => template.expressions.iter().all(pure),
        Expression::StringLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::BigIntLiteral(_) => true,
        Expression::ParenthesizedExpression(inner) => pure(&inner.expression),
        Expression::TSAsExpression(inner) => pure(&inner.expression),
        Expression::TSSatisfiesExpression(inner) => pure(&inner.expression),
        Expression::TSNonNullExpression(inner) => pure(&inner.expression),
        Expression::StaticMemberExpression(member) => pure(&member.object),
        Expression::ComputedMemberExpression(member) => {
            matches!(
                member.expression,
                Expression::StringLiteral(_) | Expression::NumericLiteral(_)
            ) && pure(&member.object)
        }
        Expression::ChainExpression(chain) => match &chain.expression {
            ChainElement::StaticMemberExpression(member) => pure(&member.object),
            ChainElement::ComputedMemberExpression(member) => {
                matches!(
                    member.expression,
                    Expression::StringLiteral(_) | Expression::NumericLiteral(_)
                ) && pure(&member.object)
            }
            ChainElement::TSNonNullExpression(inner) => pure(&inner.expression),
            _ => false,
        },
        Expression::UnaryExpression(unary) => {
            matches!(
                unary.operator,
                UnaryOperator::LogicalNot | UnaryOperator::Typeof
            ) && pure(&unary.argument)
        }
        Expression::BinaryExpression(binary) => {
            matches!(
                binary.operator,
                BinaryOperator::Equality
                    | BinaryOperator::Inequality
                    | BinaryOperator::StrictEquality
                    | BinaryOperator::StrictInequality
                    | BinaryOperator::LessThan
                    | BinaryOperator::LessEqualThan
                    | BinaryOperator::GreaterThan
                    | BinaryOperator::GreaterEqualThan
            ) && pure(&binary.left)
                && pure(&binary.right)
        }
        Expression::LogicalExpression(logical) => pure(&logical.left) && pure(&logical.right),
        Expression::ConditionalExpression(conditional) => {
            pure(&conditional.test) && pure(&conditional.consequent) && pure(&conditional.alternate)
        }
        _ => false,
    }
}

/// Every span in a copy cleared: none of it is the author's text.
struct SpansCleared;

impl<'a> VisitMut<'a> for SpansCleared {
    fn visit_span(&mut self, span: &mut Span) {
        *span = Span::default();
    }
}

/// Where the arithmetic, assignment, method and arrow probes go, found on the
/// source as written (the other passes rewrite bodies with calls of their
/// own).
#[derive(Default)]
struct InfectionSites<'a> {
    /// The program's allocator, for `pure_callbacks`.
    allocator: Option<&'a Allocator>,
    /// call -> (method, an inline arrow passed first whose value it reads)
    methods: HashMap<SpanKey, (String, Option<Span>)>,
    /// Calls that end an optional chain on a name or `this`
    /// (`items?.some(f)`, `state?.list.every(f)`): probed as a conditional
    /// that short-circuits as the chain did. Each with its base as the
    /// source writes it: the name, or `None` for `this`.
    optional_methods: HashMap<SpanKey, Option<String>>,
    /// The calls an optional chain ends with, the whole chain.
    chain_tops: HashSet<SpanKey>,
    /// `some` and `every` calls whose callback is `pure_callback`: a copy
    /// of it as written, without the probes the other passes put in the
    /// program's, which the method probe may run on the elements the call
    /// did not reach.
    pure_callbacks: HashMap<SpanKey, Expression<'a>>,
    /// concise arrows whose body value is wrapped
    arrows: HashSet<SpanKey>,
    /// returned expressions, where a bare-name `every` may infer a predicate
    returned: HashSet<SpanKey>,
}

impl InfectionSites<'_> {
    fn arrow_argument<'r, 'a>(
        argument: &'r Argument<'a>,
    ) -> Option<&'r ArrowFunctionExpression<'a>> {
        match unparenthesized(argument.as_expression()?) {
            Expression::ArrowFunctionExpression(arrow) => Some(arrow),
            _ => None,
        }
    }

    fn note_value_arrow(&mut self, arrow: &ArrowFunctionExpression<'_>) {
        if concise_body(arrow).is_some_and(arrow_value_wrappable) {
            self.arrows.insert(span_key(arrow.span));
        }
    }

    fn callee_name<'r>(callee: &'r Expression<'_>) -> Option<&'r str> {
        match unparenthesized(callee) {
            Expression::StaticMemberExpression(member) => Some(member.property.name.as_str()),
            Expression::Identifier(identifier) => Some(identifier.name.as_str()),
            _ => None,
        }
    }
}

impl<'a> Visit<'a> for InfectionSites<'a> {
    fn visit_chain_expression(&mut self, chain: &oxc_ast::ast::ChainExpression<'a>) {
        if let ChainElement::CallExpression(call) = &chain.expression {
            self.chain_tops.insert(span_key(call.span));
        }
        walk::walk_chain_expression(self, chain);
    }

    fn visit_return_statement(&mut self, statement: &oxc_ast::ast::ReturnStatement<'a>) {
        if let Some(argument) = &statement.argument {
            self.returned
                .insert(span_key(unparenthesized(argument).span()));
        }
        walk::walk_return_statement(self, statement);
    }

    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        if let Some(body) = concise_body(arrow) {
            self.returned.insert(span_key(unparenthesized(body).span()));
            // A declared return type is what TypeScript uses, wherever the
            // arrow is.
            if arrow.return_type.is_some() {
                self.note_value_arrow(arrow);
            }
        }
        walk::walk_arrow_function_expression(self, arrow);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        let name = Self::callee_name(&call.callee);
        let optional = has_optional_link(&call.callee);
        if let Expression::StaticMemberExpression(member) = &call.callee
            && INFECTION_METHODS.contains(&member.property.name.as_str())
            && !call.optional
            && (!optional
                || (self.chain_tops.contains(&span_key(call.span))
                    && optional_receiver_base(&call.callee).is_some()))
            && !matches!(member.object, Expression::Super(_))
        {
            let method = member.property.name.as_str();
            // `x.every(isS)` narrows `x` (`this is S[]`): returned with a
            // bare name, its function may get an inferred type predicate
            // from it, which a probe around `x` would lose. Only where the
            // callback is, or may be, a type predicate.
            let predicate_risk = method == "every"
                && matches!(unparenthesized(&member.object), Expression::Identifier(_))
                && self.returned.contains(&span_key(call.span))
                && call.arguments.first().is_some_and(may_be_type_predicate);
            if optional && !predicate_risk {
                // An optional callee passed the test above only with a base.
                let base = match &optional_receiver_base(&call.callee)
                    .expect("an optional method site has a name or `this` for its base")
                    .object
                {
                    Expression::Identifier(name) => Some(name.name.to_string()),
                    _ => None,
                };
                self.optional_methods.insert(span_key(call.span), base);
            }
            if !predicate_risk {
                let arrow = call
                    .arguments
                    .first()
                    .and_then(Self::arrow_argument)
                    .filter(|arrow| {
                        PREDICATE_CONSUMERS.contains(&method) && concise_body(arrow).is_some()
                    })
                    .map(|arrow| arrow.span);
                if let (Some(allocator), Some(callback)) = (
                    self.allocator,
                    call.arguments
                        .first()
                        .and_then(Argument::as_expression)
                        .map(unparenthesized),
                ) && arrow.is_some()
                    && matches!(method, "some" | "every")
                    && matches!(callback, Expression::ArrowFunctionExpression(arrow) if pure_callback(arrow))
                {
                    // A copy without the author's spans: Supercov's text,
                    // which the edits print whole. With them, the copy took
                    // some of the author's nodes' places.
                    let mut copy = callback.clone_in(allocator);
                    SpansCleared.visit_expression(&mut copy);
                    self.pure_callbacks.insert(span_key(call.span), copy);
                }
                self.methods
                    .insert(span_key(call.span), (method.to_string(), arrow));
            }
        }
        if !name.is_some_and(|name| PREDICATE_CONSUMERS.contains(&name)) {
            for argument in &call.arguments {
                if let Some(arrow) = Self::arrow_argument(argument) {
                    self.note_value_arrow(arrow);
                }
            }
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_new_expression(&mut self, expression: &NewExpression<'a>) {
        for argument in &expression.arguments {
            if let Some(arrow) = Self::arrow_argument(argument) {
                self.note_value_arrow(arrow);
            }
        }
        walk::walk_new_expression(self, expression);
    }

    fn visit_jsx_expression_container(&mut self, container: &JSXExpressionContainer<'a>) {
        if let Some(expression) = container.expression.as_expression()
            && let Expression::ArrowFunctionExpression(arrow) = unparenthesized(expression)
        {
            self.note_value_arrow(arrow);
        }
        walk::walk_jsx_expression_container(self, container);
    }
}

/// The probes of arithmetic, compound assignment, method calls and concise
/// arrows. Each runtime helper evaluates nothing the program did not, calls
/// no user code, and records `differs`, `same` or `unknown` for Stryker's
/// replacement (arrows: `defined` / `undefined`).
/// - `a + b` -> `arithV2(site, a, b, op)`: the operation, done once there.
/// - `x += e` (a bare name) -> `x += assignV2(site, x, e, op)`: `x` is read
///   before `e`, as the compound assignment reads it.
/// - `r.some(f)` -> `methodV2(site, r, "some", arrowSite).some(f)`: for a
///   built-in receiver a stand-in makes the one call the program made.
/// - `(x) => x.id` -> `(x) => valueV2(site, x.id)`.
struct InfectionProbeTransformer<'a, 'b> {
    ast: AstBuilder<'a>,
    helpers: ProbeHelpers<'b>,
    sites: InfectionSites<'a>,
    file: &'b str,
    source: &'b str,
    source_sensitive_functions: HashSet<SpanKey>,
    /// The site of each probe placed, an arrow read by its method's among
    /// them: the mutants' `probe` links.
    placed: Vec<String>,
    edits: crate::js_edits::Edits,
    /// Where the source's first `?.` is (see `record`'s method probe).
    question_dot: Option<usize>,
}

/// The lists of the author's (a call's arguments, a `new`'s, an array's
/// elements) one of whose items a pass replaces: the copy prints them
/// afresh, which `replaced` says of an item and these record.
pub(crate) fn reprint_lists<'a>(
    edits: &mut crate::js_edits::Edits,
    source: &str,
    expression: &Expression<'a>,
    replaced: impl Fn(&Expression<'a>) -> bool,
) {
    let argument = |argument: &Argument<'a>| argument.as_expression().is_some_and(&replaced);
    // Supercov's own call is printed whole, its items with it.
    if crate::js_edits::is_supercovs(expression.span()) {
        return;
    }
    match expression {
        // A probe's call in a comparison's place has the comparison's span
        // and a callee of Supercov's.
        Expression::CallExpression(call)
            if !crate::js_edits::is_supercovs(call.callee.span())
                && call.arguments.iter().any(argument) =>
        {
            edits.reprint_call(call, source);
        }
        Expression::NewExpression(new) if new.arguments.iter().any(argument) => {
            edits.reprint_new(new);
        }
        Expression::ArrayExpression(array)
            if array
                .elements
                .iter()
                .any(|element| element.as_expression().is_some_and(&replaced)) =>
        {
            edits.reprint_array(array);
        }
        _ => {}
    }
}

/// A probe helper's name in recorded text, until the walk has named the
/// helpers in the order it uses them (`ProbeHelpers`).
fn helper_mark(export: &'static str) -> String {
    format!("\u{0}{export}\u{0}")
}

/// What the infection pass does to an expression, decided before its walk
/// to record its text, and again after it to make the change: the probed
/// node with the nodes of it the probe's text reads.
#[derive(Clone, Copy)]
enum InfectionPlan<'r, 'a> {
    Arith(u32, &'r oxc_ast::ast::BinaryExpression<'a>),
    Assign(
        u32,
        &'r AssignmentExpression<'a>,
        &'r oxc_ast::ast::IdentifierReference<'a>,
    ),
    Method(&'r CallExpression<'a>, &'r StaticMemberExpression<'a>),
    OptionalMethod(
        &'r ChainExpression<'a>,
        &'r CallExpression<'a>,
        &'r StaticMemberExpression<'a>,
    ),
}

/// `expression` as a static member read, where it is one.
fn static_member<'r, 'a>(expression: &'r Expression<'a>) -> Option<&'r StaticMemberExpression<'a>> {
    match expression {
        Expression::StaticMemberExpression(member) => Some(member),
        _ => None,
    }
}

/// An infection probe's site: the file, the probed expression's span and
/// the probe's kind (`arith`, `assign`, `method`, `arrow`).
pub(crate) fn infection_probe_site(file: &str, source: &str, span: Span, kind: &str) -> String {
    let (line, column) = line_and_utf16_column(source, span.start as usize);
    let (end_line, end_column) = line_and_utf16_column(source, span.end as usize);
    format!("{file}:{line}:{column}-{end_line}:{end_column}#{kind}")
}

impl<'a> InfectionProbeTransformer<'a, '_> {
    fn site(&self, span: Span, kind: &str) -> String {
        infection_probe_site(self.file, self.source, span, kind)
    }

    /// What the pass does to `expression`, as its `visit_expression` decides.
    fn plan<'r>(&self, expression: &'r Expression<'a>) -> Option<InfectionPlan<'r, 'a>> {
        match expression {
            Expression::BinaryExpression(binary) => {
                let code = match binary.operator {
                    BinaryOperator::Addition => 0,
                    BinaryOperator::Subtraction => 1,
                    BinaryOperator::Multiplication => 2,
                    BinaryOperator::Division => 3,
                    BinaryOperator::Remainder => 4,
                    _ => return None,
                };
                let left_operand = match &binary.left {
                    Expression::BinaryExpression(left) => &left.right,
                    left => left,
                };
                (!(binary.span.is_unspanned()
                    || Self::string_typed(&binary.right)
                    || Self::string_typed(left_operand)))
                .then_some(InfectionPlan::Arith(code, binary))
            }
            Expression::AssignmentExpression(assignment) => {
                let code = match assignment.operator {
                    AssignmentOperator::Addition => 0,
                    AssignmentOperator::Subtraction => 1,
                    AssignmentOperator::Multiplication => 2,
                    AssignmentOperator::Division => 3,
                    AssignmentOperator::Remainder => 4,
                    AssignmentOperator::ShiftLeft => 5,
                    AssignmentOperator::ShiftRight => 6,
                    AssignmentOperator::BitwiseAnd => 7,
                    AssignmentOperator::BitwiseOR => 8,
                    _ => return None,
                };
                let AssignmentTarget::AssignmentTargetIdentifier(target) = &assignment.left else {
                    return None;
                };
                (!(assignment.span.is_unspanned() || Self::string_typed(&assignment.right)))
                    .then_some(InfectionPlan::Assign(code, assignment, target))
            }
            Expression::CallExpression(call) => static_member(&call.callee)
                .filter(|_| self.sites.methods.contains_key(&span_key(call.span)))
                .map(|member| InfectionPlan::Method(call, member)),
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::CallExpression(call)
                    if self
                        .sites
                        .optional_methods
                        .contains_key(&span_key(call.span)) =>
                {
                    static_member(&call.callee)
                        .map(|method| InfectionPlan::OptionalMethod(chain, call, method))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The text of the probe `plan` puts around its expression.
    fn record(&mut self, plan: InfectionPlan<'_, 'a>) {
        match plan {
            InfectionPlan::Arith(code, binary) => {
                let arith_v2 = helper_mark("arithV2");
                let site = self.site(binary.span, "arith");
                self.edits.wrap(
                    binary.span.start,
                    binary.span.end,
                    &format!("{arith_v2}({},", crate::js_edits::string(&site)),
                    &format!(",{code})"),
                    false,
                );
                self.edits
                    .replace(binary.left.span().end, binary.right.span().start, ",");
            }
            InfectionPlan::Assign(code, assignment, target) => {
                let assign_v2 = helper_mark("assignV2");
                let site = self.site(assignment.span, "assign");
                // What a decision or a selection put in the value's place
                // reaches to the assignment's end.
                let right = authored_span(&assignment.right)
                    .expect("an assignment's value is the author's");
                let right = if crate::js_edits::is_supercovs(assignment.right.span()) {
                    Span::new(right.start, assignment.span.end)
                } else {
                    right
                };
                self.edits.wrap(
                    right.start,
                    right.end,
                    &format!(
                        "{assign_v2}({},{},",
                        crate::js_edits::string(&site),
                        target.name
                    ),
                    &format!(",{code})"),
                    true,
                );
            }
            InfectionPlan::Method(call, member) => {
                let (open, close) = self.method_text(call.span, true);
                let receiver = member.object.span();
                // The copy reprints the member when the file has a
                // `?.` before its name: it reads the text between the
                // receiver's span, which a probe's call has none of, and the
                // name for one.
                if self
                    .question_dot
                    .is_some_and(|at| at + 2 <= member.property.span.start as usize)
                {
                    self.edits
                        .wrap(receiver.start, receiver.end, &open, "", true);
                    self.edits.replace(
                        receiver.end,
                        member.property.span.end,
                        &format!("{close}.{}", member.property.name),
                    );
                } else {
                    self.edits
                        .wrap(receiver.start, receiver.end, &open, &close, true);
                }
            }
            InfectionPlan::OptionalMethod(chain, call, method) => {
                self.record_optional(chain, call, method);
            }
        }
    }

    /// `base?.a.method(f)` as the copy prints its conditional: the
    /// test reads the author's `base`, the probe's receiver the base again
    /// and the members from the link on, the call keeps its own arguments.
    fn record_optional(
        &mut self,
        chain: &ChainExpression<'a>,
        call: &CallExpression<'a>,
        method: &StaticMemberExpression<'a>,
    ) {
        let base_name = self.sites.optional_methods[&span_key(call.span)].clone();
        let again = base_name.as_deref().unwrap_or("this");
        let (open, close) = self.method_text(call.span, !method.optional);
        let test = |base_end: u32| {
            (
                base_end,
                format!(" === null)||({again}===void 0))?(void 0):{open}{again}"),
            )
        };
        // The link: the method's own, or the member of the receiver whose
        // object is the base.
        // The base's own text: an optional member's probe may have wrapped
        // it already.
        let base_of = |object: &Expression<'a>| authored_span(object).unwrap_or_default();
        // The site was collected with its optional link (`optional_receiver_base`).
        let link = optional_link(&call.callee).expect("an optional method site's link");
        let base = base_of(&link.object);
        let middle = (!method.optional).then_some((link.property.span.end, link.property.name));
        self.edits
            .wrap(chain.span.start, chain.span.end, "(((", ")", false);
        let (at, mut text) = test(base.end);
        match middle {
            None => {
                text.push_str(&close);
                text.push('.');
                text.push_str(&method.property.name);
                self.edits.replace(at, method.property.span.end, &text);
            }
            Some((link_end, property)) => {
                text.push('.');
                text.push_str(&property);
                self.edits.replace(at, link_end, &text);
                self.edits.replace(
                    method.object.span().end,
                    method.property.span.end,
                    &format!("{close}.{}", method.property.name),
                );
            }
        }
    }

    /// The method probe's text before and after the receiver it reads. The
    /// copy parenthesizes a pure callback, except in the conditional
    /// of a call whose own `?.` is the chain's, which it prints whole.
    fn method_text(&mut self, span: Span, parenthesized: bool) -> (String, String) {
        let (method, arrow) = self.sites.methods[&span_key(span)].clone();
        let method_v2 = helper_mark("methodV2");
        let site = self.site(span, "method");
        let mut close = format!(",{}", crate::js_edits::string(&method));
        if let Some(arrow) = arrow {
            close.push(',');
            close.push_str(&crate::js_edits::string(&self.site(arrow, "arrow")));
            if let Some(callback) = self.sites.pure_callbacks.get(&span_key(span)) {
                let text = crate::js_copy::print_expression(callback);
                close.push(',');
                // A pure callback is an arrow.
                if parenthesized {
                    close.push_str(&format!("({text})"));
                } else {
                    close.push_str(&text);
                }
            }
        }
        close.push(')');
        (
            format!("{method_v2}({},", crate::js_edits::string(&site)),
            close,
        )
    }

    fn string(&self, text: &str) -> Argument<'a> {
        Argument::from(self.ast.expression_string_literal(
            Span::default(),
            self.ast.str(text),
            None,
        ))
    }

    fn number(&self, value: u32) -> Argument<'a> {
        Argument::from(self.ast.expression_numeric_literal(
            Span::default(),
            value as f64,
            None,
            NumberBase::Decimal,
        ))
    }

    fn call(&self, span: Span, helper: &str, arguments: Vec<Argument<'a>>) -> Expression<'a> {
        self.ast.expression_call(
            span,
            self.ast
                .expression_identifier(Span::default(), self.ast.ident(helper)),
            NONE,
            self.ast.vec_from_iter(arguments),
            false,
        )
    }

    fn string_typed(expression: &Expression<'_>) -> bool {
        matches!(
            expression,
            Expression::StringLiteral(_) | Expression::TemplateLiteral(_)
        )
    }
}

impl<'a> VisitMut<'a> for InfectionProbeTransformer<'a, '_> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_ts_enum_declaration(&mut self, _: &mut oxc_ast::ast::TSEnumDeclaration<'a>) {
        // Enum members' initializers must stay constant expressions.
    }

    fn visit_arrow_function_expression(&mut self, arrow: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(arrow.span))
        {
            return;
        }
        let wrapped =
            !arrow.span.is_unspanned() && self.sites.arrows.contains(&span_key(arrow.span));
        if wrapped {
            // The concise body's text, inside the block a function probe
            // may have given it.
            let value = match arrow.body.statements.last() {
                Some(Statement::ReturnStatement(statement)) => statement.argument.as_ref(),
                _ => arrow.get_expression(),
            };
            // An arrow site is a concise body's: its value is the
            // author's expression, or a wrapper around it.
            let value = value.expect("an arrow site's body is its value");
            let authored = authored_span(value).expect("an arrow's value is the author's");
            // What a decision or a selection put in the concise body's
            // place reaches to the arrow's end.
            let span = if crate::js_edits::is_supercovs(value.span()) {
                Span::new(authored.start, arrow.span.end)
            } else {
                authored
            };
            let value_v2 = helper_mark("valueV2");
            let site = self.site(arrow.span, "arrow");
            self.edits.wrap(
                span.start,
                span.end,
                &format!("{value_v2}({},", crate::js_edits::string(&site)),
                ")",
                true,
            );
        }
        walk_mut::walk_arrow_function_expression(self, arrow);
        if !wrapped {
            return;
        }
        let site = self.site(arrow.span, "arrow");
        // A site is a concise arrow of the source. The statement pass either
        // leaves it concise or gives it a block, `{ hit; return value; }`:
        // the value is then the returned one.
        let value = match arrow.body.statements.last_mut() {
            Some(Statement::ReturnStatement(statement)) => statement
                .argument
                .as_mut()
                .expect("the statement pass returns the concise body's value"),
            _ => arrow
                .get_expression_mut()
                .expect("a site arrow the statement pass left is concise"),
        };
        self.placed.push(site.clone());
        let body = value.take_in(self.ast.allocator);
        let value_v2 = self.helpers.name("valueV2");
        *value = self.call(
            Span::default(),
            &value_v2,
            vec![self.string(&site), Argument::from(body)],
        );
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        let mut edits = std::mem::replace(
            &mut self.edits,
            crate::js_edits::Edits::new(crate::js_edits::Stage::InfectionProbe),
        );
        reprint_lists(&mut edits, self.source, expression, |item| {
            matches!(
                self.plan(item),
                Some(InfectionPlan::Arith(..) | InfectionPlan::OptionalMethod(..))
            )
        });
        self.edits = edits;
        // Recorded before the walk: a probe's call opens where the author's
        // expression does, outside any probe of the expressions in it.
        if let Some(plan) = self.plan(expression) {
            self.record(plan);
        }
        walk_mut::walk_expression(self, expression);
        match expression {
            Expression::BinaryExpression(binary) => {
                let code = match binary.operator {
                    BinaryOperator::Addition => 0,
                    BinaryOperator::Subtraction => 1,
                    BinaryOperator::Multiplication => 2,
                    BinaryOperator::Division => 3,
                    BinaryOperator::Remainder => 4,
                    _ => return,
                };
                // Stryker leaves string concatenation with a literal alone.
                let left_operand = match &binary.left {
                    Expression::BinaryExpression(left) => &left.right,
                    left => left,
                };
                if binary.span.is_unspanned()
                    || Self::string_typed(&binary.right)
                    || Self::string_typed(left_operand)
                {
                    return;
                }
                let span = binary.span;
                let site = self.site(span, "arith");
                self.placed.push(site.clone());
                let left = binary.left.take_in(self.ast.allocator);
                let right = binary.right.take_in(self.ast.allocator);
                let arith_v2 = self.helpers.name("arithV2");
                *expression = self.call(
                    span,
                    &arith_v2,
                    vec![
                        self.string(&site),
                        Argument::from(left),
                        Argument::from(right),
                        self.number(code),
                    ],
                );
            }
            Expression::AssignmentExpression(assignment) => {
                let code = match assignment.operator {
                    AssignmentOperator::Addition => 0,
                    AssignmentOperator::Subtraction => 1,
                    AssignmentOperator::Multiplication => 2,
                    AssignmentOperator::Division => 3,
                    AssignmentOperator::Remainder => 4,
                    AssignmentOperator::ShiftLeft => 5,
                    AssignmentOperator::ShiftRight => 6,
                    AssignmentOperator::BitwiseAnd => 7,
                    AssignmentOperator::BitwiseOR => 8,
                    _ => return,
                };
                let AssignmentTarget::AssignmentTargetIdentifier(target) = &assignment.left else {
                    return;
                };
                if assignment.span.is_unspanned() || Self::string_typed(&assignment.right) {
                    return;
                }
                let name = target.name;
                let site = self.site(assignment.span, "assign");
                self.placed.push(site.clone());
                let right = assignment.right.take_in(self.ast.allocator);
                let assign_v2 = self.helpers.name("assignV2");
                assignment.right = self.call(
                    Span::default(),
                    &assign_v2,
                    vec![
                        self.string(&site),
                        Argument::from(self.ast.expression_identifier(Span::default(), name)),
                        Argument::from(right),
                        self.number(code),
                    ],
                );
            }
            // A site is a call of the source (a generated one's empty span is
            // none) whose callee is a member read. An optional method site
            // is a chain's call, which the walk never visits as an
            // expression of its own: the chain's arm probes it.
            Expression::CallExpression(call) => {
                let span = call.span;
                if let Some(member) = static_member_mut(&mut call.callee)
                    && self.sites.methods.contains_key(&span_key(span))
                {
                    let receiver = member.object.take_in(self.ast.allocator);
                    member.object = self.method_probe(span, receiver);
                }
            }
            Expression::ChainExpression(chain) => {
                if let ChainElement::CallExpression(call) = &mut chain.expression
                    && let Some(base) = self.sites.optional_methods.get(&span_key(call.span))
                {
                    let base = base.clone();
                    let call = call.take_in(self.ast.allocator);
                    let span = chain.span;
                    *expression = self.optional_method_probe(span, call, base.as_deref());
                }
            }
            _ => {}
        }
    }
}

/// `expression` as a static member read, where it is one.
fn static_member_mut<'r, 'a>(
    expression: &'r mut Expression<'a>,
) -> Option<&'r mut StaticMemberExpression<'a>> {
    match expression {
        Expression::StaticMemberExpression(member) => Some(&mut **member),
        _ => None,
    }
}

impl<'a> InfectionProbeTransformer<'a, '_> {
    /// `methodV2(site, receiver, "name", arrowSite, pureCopy)`, the receiver
    /// the method is then called on.
    fn method_probe(&mut self, span: Span, receiver: Expression<'a>) -> Expression<'a> {
        let (method, arrow) = self.sites.methods[&span_key(span)].clone();
        let site = self.site(span, "method");
        let arrow_site = arrow.map(|span| self.site(span, "arrow"));
        let pure_callback = self.sites.pure_callbacks.remove(&span_key(span));
        self.placed.push(site.clone());
        self.placed.extend(arrow_site.clone());
        let mut arguments = vec![
            self.string(&site),
            Argument::from(receiver),
            self.string(&method),
        ];
        if let Some(arrow_site) = arrow_site {
            arguments.push(self.string(&arrow_site));
            if let Some(callback) = pure_callback {
                arguments.push(Argument::from(callback));
            }
        }
        let method_v2 = self.helpers.name("methodV2");
        self.call(Span::default(), &method_v2, arguments)
    }

    /// `base?.a.method(f)` as `base === null || base === void 0 ? void 0 :
    /// methodV2(site, base.a, "method").method(f)`: the probe runs only
    /// where the chain reaches the call, and the value is the chain's. The
    /// base is a name or `this` (`optional_receiver_base`), read again; its
    /// first read keeps what the chain's coverage probe made of it, and
    /// TypeScript narrows the name through it as it did through `?.`.
    /// `call` is the chain's, `chain` the chain's span and `base` the
    /// link's base as the site recorded it.
    ///
    /// The site was found on the source (`optional_receiver_base`): a call
    /// of a static member whose receiver is static member reads down to the
    /// optional link. The coverage passes change none of those links (only
    /// an optional call's callee, and this call is not one).
    fn optional_method_probe(
        &mut self,
        chain: Span,
        mut call: CallExpression<'a>,
        base: Option<&str>,
    ) -> Expression<'a> {
        let span = call.span;
        let method =
            static_member_mut(&mut call.callee).expect("an optional method site calls a member");
        let mut receiver = method.object.take_in(self.ast.allocator);
        // The optional link: the method's own (`base?.method`) or one of the
        // members of its receiver.
        let first_read = if method.optional {
            method.optional = false;
            let again = self.again(base);
            std::mem::replace(&mut receiver, again)
        } else {
            let mut link = &mut receiver;
            loop {
                let member = static_member_mut(link)
                    .expect("an optional method's receiver is member reads down to its link");
                if member.optional {
                    member.optional = false;
                    let again = self.again(base);
                    break std::mem::replace(&mut member.object, again);
                }
                link = &mut member.object;
            }
        };
        let second_read = self.again(base);
        method.object = self.method_probe(span, receiver);
        let undefined = || {
            self.ast
                .expression_unary(Span::default(), UnaryOperator::Void, numeric(self.ast, 0))
        };
        let test = self.ast.expression_logical(
            Span::default(),
            self.ast.expression_binary(
                Span::default(),
                first_read,
                BinaryOperator::StrictEquality,
                self.ast.expression_null_literal(Span::default()),
            ),
            LogicalOperator::Or,
            self.ast.expression_binary(
                Span::default(),
                second_read,
                BinaryOperator::StrictEquality,
                undefined(),
            ),
        );
        self.ast.expression_conditional(
            chain,
            test,
            undefined(),
            Expression::CallExpression(self.ast.alloc(call)),
        )
    }

    /// The base of an optional method site's link, read again: the name
    /// the source reads there, or `this` (`None`). The first read keeps what
    /// the chain's coverage probe made of it.
    fn again(&self, base: Option<&str>) -> Expression<'a> {
        match base {
            Some(name) => self
                .ast
                .expression_identifier(Span::default(), self.ast.ident(name)),
            None => self.ast.expression_this(Span::default()),
        }
    }
}

struct AssignmentNameSafetyTransformer<'a> {
    ast: AstBuilder<'a>,
    parenthesized_assignment_value: String,
    used: bool,
    edits: crate::js_edits::Edits,
}

impl<'a> VisitMut<'a> for AssignmentNameSafetyTransformer<'a> {
    fn visit_assignment_expression(&mut self, assignment: &mut AssignmentExpression<'a>) {
        walk_mut::walk_assignment_expression(self, assignment);
        let AssignmentTarget::AssignmentTargetIdentifier(identifier) = &assignment.left else {
            return;
        };
        if !(assignment.operator == AssignmentOperator::Assign || assignment.operator.is_logical())
            || assignment.span.start == identifier.span.start
            || !expression_is_anonymous_definition(&assignment.right)
        {
            return;
        }
        self.used = true;
        let span = assignment.right.span();
        self.edits.wrap(
            span.start,
            span.end,
            &format!("{}(", self.parenthesized_assignment_value),
            &format!(",`{}`)", identifier.name),
            true,
        );
        let right = assignment.right.take_in(self.ast.allocator);
        assignment.right = self.ast.expression_call(
            Span::default(),
            self.ast.expression_identifier(
                Span::default(),
                self.ast.ident(&self.parenthesized_assignment_value),
            ),
            NONE,
            self.ast.vec_from_array([
                Argument::from(right),
                Argument::from(self.ast.expression_string_literal(
                    Span::default(),
                    identifier.name,
                    None,
                )),
            ]),
            false,
        );
    }
}

/// Compile-time style macros whose arguments the bundler consumes at build
/// time. Only the namespaced form (`stylex.create(...)`) is recognized: it is
/// how the StyleX documentation and its Vite/Babel plugins expect the API to
/// be used, and it needs no binding resolution here.
const COMPILE_TIME_STYLE_MACROS: &[&str] = &[
    "create",
    "createTheme",
    "defineConsts",
    "defineVars",
    "firstThatWorks",
    "keyframes",
    "positionTry",
    "viewTransitionClass",
];

fn compile_time_macro_argument<State>(context: &TraverseCtx<'_, State>) -> bool {
    context.ancestors().any(|ancestor| {
        let Ancestor::CallExpressionArguments(parent) = ancestor else {
            return false;
        };
        let Expression::StaticMemberExpression(member) = parent.callee() else {
            return false;
        };
        let Expression::Identifier(object) = &member.object else {
            return false;
        };
        object.name == "stylex"
            && COMPILE_TIME_STYLE_MACROS.contains(&member.property.name.as_str())
    })
}

fn observes_function_source<State>(span: Span, context: &TraverseCtx<'_, State>) -> bool {
    let mut child_end = span.end;
    // The walk ends at the program at the latest, which answers no.
    context
        .ancestors()
        .find_map(|ancestor| {
            match ancestor {
                Ancestor::ParenthesizedExpressionExpression(parent) => {
                    child_end = parent.span().end
                }
                Ancestor::TSAsExpressionExpression(parent) => child_end = parent.span().end,
                Ancestor::TSSatisfiesExpressionExpression(parent) => child_end = parent.span().end,
                Ancestor::TSTypeAssertionExpression(parent) => child_end = parent.span().end,
                Ancestor::TSNonNullExpressionExpression(parent) => child_end = parent.span().end,
                Ancestor::ConditionalExpressionConsequent(parent) => child_end = parent.span().end,
                Ancestor::ConditionalExpressionAlternate(parent) => child_end = parent.span().end,
                Ancestor::LogicalExpressionLeft(parent) => {
                    child_end = parent.span().end;
                }
                Ancestor::LogicalExpressionRight(parent) => {
                    child_end = parent.span().end;
                }
                Ancestor::SequenceExpressionExpressions(parent) => {
                    if child_end != parent.span().end {
                        return Some(false);
                    }
                    child_end = parent.span().end;
                }
                Ancestor::AssignmentExpressionRight(parent) => child_end = parent.span().end,
                Ancestor::ObjectPropertyKey(parent) => return Some(*parent.computed()),
                Ancestor::MethodDefinitionKey(parent) => return Some(*parent.computed()),
                Ancestor::PropertyDefinitionKey(parent) => return Some(*parent.computed()),
                Ancestor::AccessorPropertyKey(parent) => return Some(*parent.computed()),
                Ancestor::ComputedMemberExpressionExpression(_) => return Some(true),
                Ancestor::StaticMemberExpressionObject(parent) => {
                    return Some(parent.property().name == "toString");
                }
                Ancestor::CallExpressionArguments(parent) => {
                    return Some(expression_is_identifier(parent.callee(), "String"));
                }
                Ancestor::TemplateLiteralExpressions(_) => return Some(true),
                Ancestor::BinaryExpressionLeft(parent) => {
                    return Some(matches!(
                        parent.operator(),
                        BinaryOperator::Addition
                            | BinaryOperator::LessThan
                            | BinaryOperator::LessEqualThan
                            | BinaryOperator::GreaterThan
                            | BinaryOperator::GreaterEqualThan
                    ));
                }
                Ancestor::BinaryExpressionRight(parent) => {
                    return Some(matches!(
                        parent.operator(),
                        BinaryOperator::Addition
                            | BinaryOperator::LessThan
                            | BinaryOperator::LessEqualThan
                            | BinaryOperator::GreaterThan
                            | BinaryOperator::GreaterEqualThan
                    ));
                }
                _ => return Some(false),
            }
            None
        })
        .unwrap_or(false)
}

pub fn analyze_candidate(source: &str, file: &str) -> Result<CandidateOutput, CandidateError> {
    let _positions = PositionScope::enter();
    let elide_type_imports = false;
    let source_type =
        project_source_type(Path::new(file)).map_err(CandidateError::UnknownSourceType)?;
    let allocator = Allocator::default();
    let mut parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.errors.is_empty() {
        return Err(CandidateError::Parse(
            parsed
                .errors
                .iter()
                .map(|error| {
                    parse_message(
                        source,
                        &error.message,
                        error
                            .labels
                            .as_ref()
                            .and_then(|labels| labels.first())
                            .map(|label| label.offset()),
                    )
                })
                .collect(),
        ));
    }

    let semantics = file_semantics(&parsed.program);
    let safety = analyze_safety(
        &allocator,
        &mut parsed.program,
        source,
        file,
        &semantics.scoping,
    );
    let erased = erased_imports(&parsed.program, &semantics.scoping, elide_type_imports);
    let excluded_statements = parsed
        .program
        .body
        .iter()
        .filter(|s| erased.contains(&span_key(s.span())))
        .map(|s| {
            let span = s.span();
            let (line, column) = line_and_utf16_column(source, span.start as usize);
            CandidatePoint {
                id: stable_id(source, file, "statement", span, ""),
                kind: "statement".into(),
                file: file.into(),
                line,
                column,
                source: source_slice(source, span).into(),
                label: Some("typescript-import-erasure".into()),
            }
        })
        .collect();
    let mut collector = DecisionCollector {
        source,
        file,
        decisions: Vec::new(),
        decision_logical_nodes: HashSet::default(),
        source_sensitive_functions: &safety.source_sensitive_functions,
        value_decisions: HashMap::default(),
        logical_root: None,
        value_logical_nodes: HashSet::default(),
    };
    collector.visit_program(&parsed.program);
    let Analyses {
        points: point_analysis,
        optional: optional_analysis,
        call: call_analysis,
        assignment: assignment_analysis,
        default: default_analysis,
        extended: extended_analysis,
        logical: logical_analysis,
        switch: switch_analysis,
    } = collect_analyses(
        &allocator,
        &mut parsed.program,
        source,
        file,
        &safety.source_sensitive_functions,
        &erased,
        semantics.entered_loops,
        &collector.decision_logical_nodes,
    );
    let mut branches = optional_analysis.branches;
    branches.extend(call_analysis.branches);
    branches.extend(assignment_analysis.branches);
    branches.extend(default_analysis.branches);
    branches.extend(extended_analysis.branches);
    branches.extend(logical_analysis.branches);
    branches.extend(switch_analysis.branches);
    let mut asserted_targets = AssertedTargetTransformer {
        ast: AstBuilder::new(&allocator),
        referenced: Vec::new(),
        merger: None,
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::AssertedTarget),
        reprinted: None,
    };
    asserted_targets.visit_program(&mut parsed.program);
    let mut plan = crate::js_edits::Plan::default();
    plan.list.add(asserted_targets.edits);
    let (generated, map, pieces) = generate_output(&parsed.program, file, source, plan)?;
    Ok(CandidateOutput {
        engine: "rust-oxc".to_string(),
        complete: false,
        supported_surface: "control-decision-manifest-v1".to_string(),
        code: generated,
        map: Some(map),
        decisions: collector.decisions,
        points: point_analysis.points,
        excluded_statements,
        branches,
        probe_table: None,
        runtime: None,
        coverage_limitations: {
            let mut limitations = safety.semantic_limitations;
            limitations.extend(call_analysis.limitations);
            limitations.extend(default_analysis.limitations);
            limitations.extend(safety.dynamic_limitations);
            limitations
        },
        limitations: vec![
            "candidate emits metadata only; use the private differential transform for probes"
                .to_string(),
            "coverage points, value branches, and extended branch obligations are not included"
                .to_string(),
        ],
        mutants: Vec::new(),
        pieces,
    })
}

fn json_expression<'a>(ast: AstBuilder<'a>, value: &serde_json::Value) -> Expression<'a> {
    match value {
        serde_json::Value::Null => ast.expression_null_literal(Span::default()),
        serde_json::Value::Bool(value) => ast.expression_boolean_literal(Span::default(), *value),
        serde_json::Value::Number(value) => ast.expression_numeric_literal(
            Span::default(),
            value
                .as_f64()
                .expect("coverage registration numbers must fit JavaScript"),
            None,
            NumberBase::Decimal,
        ),
        serde_json::Value::String(value) => {
            ast.expression_string_literal(Span::default(), ast.str(value), None)
        }
        serde_json::Value::Array(values) => ast.expression_array(
            Span::default(),
            ast.vec_from_iter(
                values
                    .iter()
                    .map(|value| ArrayExpressionElement::from(json_expression(ast, value))),
            ),
        ),
        serde_json::Value::Object(properties) => ast.expression_object(
            Span::default(),
            ast.vec_from_iter(properties.iter().map(|(key, value)| {
                ast.object_property_kind_object_property(
                    Span::default(),
                    PropertyKind::Init,
                    ast.property_key_static_identifier(Span::default(), ast.ident(key)),
                    json_expression(ast, value),
                    false,
                    false,
                    false,
                )
            })),
        ),
    }
}

/// Instrument JavaScript with the complete frozen v1 denominator and probe-v2
/// runtime ABI. The source-transform contract is complete and independently
/// conformance-tested; selection of the Rust engine remains private until the
/// Phase 4 CLI/orchestration cutover is complete.
pub fn instrument_candidate(source: &str, file: &str) -> Result<CandidateOutput, CandidateError> {
    instrument_candidate_with_binding(source, file, RuntimeBinding::ModuleImport, None, false)
}

/// Emit code for an isolated source-executing workspace. Unlike the module-
/// import form, this has no virtual module dependency: the generated
/// Node preload installs the frozen runtime on this global before user modules
/// evaluate.
pub fn instrument_direct_candidate(
    source: &str,
    file: &str,
) -> Result<CandidateOutput, CandidateError> {
    instrument_candidate_with_binding(source, file, RuntimeBinding::DirectGlobal, None, false)
}

pub fn instrument_with_import_policy(
    source: &str,
    file: &str,
    capability_wrapper: &str,
    elide_type_imports: bool,
) -> Result<CandidateOutput, CandidateError> {
    // One file's bug costs that file its measurement, not the run.
    crate::contained::contained(|| {
        crate::fault::or(
            "instrument-panic",
            || panic!("injected fault at instrument-panic"),
            || {
                instrument_candidate_with_binding(
                    source,
                    file,
                    RuntimeBinding::DirectGlobal,
                    Some(capability_wrapper),
                    elide_type_imports,
                )
            },
        )
    })
    .unwrap_or_else(|message| Err(CandidateError::Internal(message)))
}

fn instrument_candidate_with_binding(
    source: &str,
    file: &str,
    runtime_binding: RuntimeBinding,
    capability_wrapper: Option<&str>,
    elide_type_imports: bool,
) -> Result<CandidateOutput, CandidateError> {
    use crate::js_edits::{Edits, Stage};
    let _positions = PositionScope::enter();
    let source_type =
        project_source_type(Path::new(file)).map_err(CandidateError::UnknownSourceType)?;
    let allocator = Allocator::default();
    let mut parsed = Parser::new(&allocator, source, source_type).parse();
    if !parsed.errors.is_empty() {
        return Err(CandidateError::Parse(
            parsed
                .errors
                .iter()
                .map(|error| {
                    parse_message(
                        source,
                        &error.message,
                        error
                            .labels
                            .as_ref()
                            .and_then(|labels| labels.first())
                            .map(|label| label.offset()),
                    )
                })
                .collect(),
        ));
    }

    if strong_enabled() {
        return instrument_strong(
            &allocator,
            &mut parsed.program,
            source,
            file,
            runtime_binding,
            capability_wrapper,
        );
    }
    let semantics = file_semantics(&parsed.program);
    let safety = analyze_safety(
        &allocator,
        &mut parsed.program,
        source,
        file,
        &semantics.scoping,
    );
    let erased = erased_imports(&parsed.program, &semantics.scoping, elide_type_imports);
    let excluded_statements = parsed
        .program
        .body
        .iter()
        .filter(|s| erased.contains(&span_key(s.span())))
        .map(|s| {
            let span = s.span();
            let (line, column) = line_and_utf16_column(source, span.start as usize);
            CandidatePoint {
                id: stable_id(source, file, "statement", span, ""),
                kind: "statement".into(),
                file: file.into(),
                line,
                column,
                source: source_slice(source, span).into(),
                label: Some("typescript-import-erasure".into()),
            }
        })
        .collect();
    let mut collector = DecisionCollector {
        source,
        file,
        decisions: Vec::new(),
        decision_logical_nodes: HashSet::default(),
        source_sensitive_functions: &safety.source_sensitive_functions,
        value_decisions: HashMap::default(),
        logical_root: None,
        value_logical_nodes: HashSet::default(),
    };
    collector.visit_program(&parsed.program);
    let mut equality_values = EqualityValueSites::default();
    equality_values.visit_program(&parsed.program);
    let mut infection_sites = InfectionSites {
        allocator: Some(&allocator),
        ..InfectionSites::default()
    };
    infection_sites.visit_program(&parsed.program);
    // StrykerJS's mutants, enumerated on the program as written, with the
    // facts about it their links need; linked once the probes are placed.
    let mutant_facts = mutants_enabled().then(|| {
        (
            crate::js_mutants::enumerate(&parsed.program, source),
            crate::js_mutant_links::MutantFacts::collect(
                &parsed.program,
                source,
                &collector.decisions,
            ),
        )
    });
    // The literals module-level mutants are read through, found on the
    // program as written, where the probes are placed: a run without them
    // records no read, and its mutants are linked to none.
    let value_reads = match &mutant_facts {
        Some((ledger, _)) if probes_enabled() => {
            crate::js_value_reads::analyze(&parsed.program, source, file, ledger)
        }
        _ => crate::js_value_reads::ValueReads::default(),
    };
    let constants = if mutant_facts.is_some() {
        crate::js_constant_uses::constants(&parsed.program, &semantics.scoping)
    } else {
        Vec::new()
    };
    let top_level_awaits =
        probes_enabled() && crate::js_value_reads::awaits_at_top_level(&parsed.program);
    let Analyses {
        points: point_analysis,
        optional: optional_analysis,
        call: call_analysis,
        assignment: assignment_analysis,
        default: default_analysis,
        extended: extended_analysis,
        logical: logical_analysis,
        switch: switch_analysis,
    } = collect_analyses(
        &allocator,
        &mut parsed.program,
        source,
        file,
        &safety.source_sensitive_functions,
        &erased,
        semantics.entered_loops,
        &collector.decision_logical_nodes,
    );
    let mut branches = optional_analysis.branches;
    branches.extend(call_analysis.branches.clone());
    branches.extend(assignment_analysis.branches);
    branches.extend(default_analysis.branches.clone());
    branches.extend(extended_analysis.branches.clone());
    branches.extend(logical_analysis.branches);
    branches.extend(switch_analysis.branches.clone());

    // Direct-runtime output can be served as several classic scripts in one
    // document, and every classic script shares the page's global lexical
    // scope: two files declaring `const __supercovMcdcBegin` is a SyntaxError
    // on the second, and a shared probe-file binding would credit one file's
    // statements to another. Names are made unique per file, and declared with
    // `var` so a script included twice is still legal, as it was before.
    // A file that imports or exports is a module, never a classic script:
    // its names are its own, and a suffix on each was a tenth of what an
    // instrumented module held, for the browser, a bundler or Vitest to read.
    let module_syntax = parsed.program.body.iter().any(|statement| {
        matches!(
            statement,
            Statement::ImportDeclaration(_)
                | Statement::ExportAllDeclaration(_)
                | Statement::ExportDefaultDeclaration(_)
                | Statement::ExportNamedDeclaration(_)
        )
    });
    let (namespace, runtime_declaration_kind) = if runtime_binding == RuntimeBinding::DirectGlobal {
        (
            if module_syntax {
                String::new()
            } else {
                format!(
                    "_{}",
                    &stable_id("", file, "runtime", Span::default(), "")[..8]
                )
            },
            VariableDeclarationKind::Var,
        )
    } else {
        (String::new(), VariableDeclarationKind::Const)
    };
    // Each walk allocates its names afresh, from one scan of the source.
    let name_base = CandidateNames::within(source, &namespace);
    let mut names = name_base.fresh();
    let mcdc_begin = names.allocate("__supercovMcdcBegin");
    let mcdc_condition = names.allocate("__supercovMcdcCondition");
    let mcdc_end = names.allocate("__supercovMcdcEnd");
    let coverage_hit = names.allocate("__scCH");
    // Keeps the long prefix: a file that has it is an instrumented one to
    // `register.mjs`, which maps such a file's source to its copy.
    let register_probe_v2 = names.allocate("__supercovRegisterProbeV2");
    let mcdc_end_v2 = names.allocate("__supercovMcdcEndV2");
    // Short, like every name a file repeats per probe: on Rallly's sources
    // the long names were 1.0 MB of the 1.5 MB instrumenting added.
    let coverage_hit_v2 = names.allocate("__scK");
    let probe_file_v2 = names.allocate("__scF");
    let probe_clock_v2 = names.allocate("__scC");
    let probe_hits_v2 = names.allocate("__scS");
    // The file's own hit, bound to it: a statement probe calls it by place.
    let probe_hit_at_v2 = names.allocate("__scH");
    // The file's own decision end, bound to it like its hit.
    let probe_end_v2 = names.allocate("__scE");
    let _probe_decisions_v2 = names.allocate("__supercovProbeDecisionsV2");
    let _probe_complete_v2 = names.allocate("__supercovProbeCompleteV2");
    let parenthesized_assignment_value = names.allocate("__supercovParenthesizedAssignmentValue");
    let with_request_phase = names.allocate("__supercovWithRequestPhase");
    let optional_select_v2 = names.allocate("__scOS");
    let select_short_v2 = names.allocate("__supercovSelectShortV2");
    let select_right_v2 = names.allocate("__supercovSelectRightV2");
    let select_named_right_v2 = names.allocate("__supercovSelectNamedRightV2");
    let select_assign_end_v2 = names.allocate("__supercovSelectAssignEndV2");
    let select_path_v2 = names.allocate("__supercovSelectPathV2");
    let select_end2_v2 = names.allocate("__scSE2");
    let select_end_v2 = names.allocate("__scSE");
    let select_next_v2 = names.allocate("__supercovSelectNextV2");
    let rendered_value_v2 = names.allocate("__scRV");
    let optional_call_end_v2 = names.allocate("__scOCE");
    let default_selected_v2 = names.allocate("__scDS");
    let default_entered_v2 = names.allocate("__scDE");
    let typescript = parsed.program.source_type.is_typescript();
    let ast = AstBuilder::new(&allocator);
    let mut plan = crate::js_edits::Plan::default();
    let branches_measured = branches_measured();
    let mut assignment_name_safety = AssignmentNameSafetyTransformer {
        ast,
        parenthesized_assignment_value: parenthesized_assignment_value.clone(),
        used: false,
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::AssignmentNameSafety),
    };
    assignment_name_safety.visit_program(&mut parsed.program);
    plan.list.add(assignment_name_safety.edits);
    let point_indices = point_analysis
        .points
        .iter()
        .enumerate()
        .map(|(index, point)| (point.id.clone(), index))
        .collect::<HashMap<_, _>>();
    // A default's two outcomes are V2 points after the statement points, and
    // its pending count a slot of the file's `pendingDefaults`, both in source
    // order. lru-cache's `set` and `get` destructure options with defaults, and
    // the string-keyed count behind each was a third of a hot loop.
    let mut default_sites = default_analysis
        .parameter_targets
        .iter()
        .chain(&default_analysis.binding_targets)
        .map(|(span, target)| (*span, target.default_id.clone(), target.provided_id.clone()))
        .collect::<Vec<_>>();
    default_sites.sort();
    let mut default_point_ids = Vec::with_capacity(default_sites.len() * 2);
    let default_slots = default_sites
        .into_iter()
        .enumerate()
        .map(|(slot, (_, default_id, provided_id))| {
            let default_point = point_analysis.points.len() + default_point_ids.len();
            default_point_ids.push(default_id.clone());
            default_point_ids.push(provided_id);
            (
                default_id,
                DefaultSlot {
                    slot,
                    default_point,
                    provided_point: default_point + 1,
                },
            )
        })
        .collect::<HashMap<_, _>>();
    let default_count = default_slots.len();
    let mut extra = ExtraPoints {
        base: point_analysis.points.len() + default_point_ids.len(),
        ids: Vec::new(),
    };
    let selection_first = extra.next();
    let selection_targets = extra.allocate(&logical_analysis.logical_targets, |(short, right)| {
        vec![short.clone(), short.clone(), right.clone(), right.clone()]
    });
    // A logical assignment's outcomes are a selection's four points too, next
    // to the others, so the runtime records its per-operand outcomes the same.
    let assignment_targets = extra.allocate(&assignment_analysis.targets, |(short, right)| {
        vec![short.clone(), short.clone(), right.clone(), right.clone()]
    });
    let selection_count = selection_targets.len() + assignment_targets.len();
    let optional_member_targets = extra
        .allocate(&optional_analysis.targets, |(short, continued)| {
            vec![short.clone(), continued.clone()]
        });
    let optional_call_sites = extra.allocate(&call_analysis.sites, |(short, continued)| {
        vec![short.clone(), continued.clone()]
    });
    let loop_targets = extra.allocate(&extended_analysis.loop_targets, |target| {
        vec![target.first_id.clone(), target.second_id.clone()]
    });
    let try_targets = extra.allocate(&extended_analysis.try_targets, |target| {
        vec![target.first_id.clone(), target.second_id.clone()]
    });
    // The reads' points, last: no other place moves for them.
    let reads_base = extra.next();
    extra.ids.extend(value_reads.ids.iter().cloned());
    let statement_targets = point_analysis
        .statement_targets
        .into_iter()
        .map(|(span, ids)| {
            (
                span,
                ids.into_iter()
                    .map(|id| PointTarget {
                        index: *point_indices
                            .get(&id)
                            .expect("statement point must have a global index"),
                    })
                    .collect(),
            )
        })
        .collect();
    let function_targets = point_analysis
        .function_targets
        .into_iter()
        .map(|(span, id)| {
            (
                span,
                PointTarget {
                    index: *point_indices
                        .get(&id)
                        .expect("function point must have a global index"),
                },
            )
        })
        .collect();
    let rendered_targets = point_analysis
        .rendered_targets
        .into_iter()
        .map(|(span, id)| {
            (
                span,
                PointTarget {
                    index: *point_indices
                        .get(&id)
                        .expect("rendered point must have a global index"),
                },
            )
        })
        .collect();
    let mut statement_transformer = StatementProbeTransformer {
        ast,
        coverage_hit_v2: probe_hit_at_v2.clone(),
        probe_clock_v2: probe_clock_v2.clone(),
        probe_hits_v2: probe_hits_v2.clone(),
        targets: statement_targets,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        loop_depth: 0,
        source,
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::StatementProbe),
        blocks: crate::js_edits::Edits::new(crate::js_edits::Stage::Block),
        directive_end: None,
    };
    statement_transformer.visit_program(&mut parsed.program);
    plan.list.add(statement_transformer.edits);
    plan.list.add(statement_transformer.blocks);
    let mut function_transformer = FunctionProbeTransformer {
        ast,
        coverage_hit_v2: probe_hit_at_v2.clone(),
        targets: function_targets,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        source,
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::FunctionProbe),
        blocks: crate::js_edits::Edits::new(crate::js_edits::Stage::Block),
    };
    function_transformer.visit_program(&mut parsed.program);
    plan.list.add(function_transformer.edits);
    plan.list.add(function_transformer.blocks);
    let mut rendered_transformer = RenderedExpressionTransformer {
        ast,
        rendered_value_v2: rendered_value_v2.clone(),
        probe_file_v2: probe_file_v2.clone(),
        targets: rendered_targets,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::RenderedExpression),
    };
    rendered_transformer.visit_program(&mut parsed.program);
    plan.list.add(rendered_transformer.edits);
    // Made first so a member right after an optional call can read the
    // call's frame; it rewrites the program after the members.
    let mut call_transformer = OptionalCallTransformer::new(
        ast,
        source,
        optional_call_end_v2.clone(),
        probe_file_v2.clone(),
        typescript,
        optional_call_sites,
        call_analysis.roots,
        safety.source_sensitive_functions.clone(),
    );
    let call_frames = optional_analysis
        .after_call
        .iter()
        .filter_map(|(member, call)| {
            call_transformer
                .sites
                .get(call)
                .map(|site| (*member, site.frame.clone()))
        })
        .collect();
    if branches_measured {
        OptionalCallRecorder(&mut call_transformer).visit_program(&parsed.program);
    }
    let mut optional_transformer = OptionalMemberTransformer {
        ast,
        optional_select_v2: optional_select_v2.clone(),
        probe_file_v2: probe_file_v2.clone(),
        targets: optional_member_targets,
        links: optional_analysis.links,
        call_frames,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::OptionalMember),
    };
    // A run that leaves branches out (`--metric lines`) places none of the
    // probes only branches read: optional chains and calls, defaults, loop
    // and try outcomes, decisions, selections and switch cases. Their walks
    // add no edit, and their places are left out of the table below.
    if branches_measured {
        optional_transformer.visit_program(&mut parsed.program);
        plan.list.add(optional_transformer.edits);
        call_transformer.visit_program(&mut parsed.program);
        plan.list.add(std::mem::replace(
            &mut call_transformer.edits,
            crate::js_edits::Edits::new(crate::js_edits::Stage::OptionalCall),
        ));
        for edits in [
            &mut call_transformer.temporaries,
            &mut call_transformer.callee_markers,
            &mut call_transformer.markers,
            &mut call_transformer.root_edits,
        ] {
            plan.list.add(std::mem::replace(
                edits,
                crate::js_edits::Edits::new(crate::js_edits::Stage::OptionalCall),
            ));
        }
    }
    let mut default_transformer = DefaultTransformer {
        ast,
        default_selected_v2: default_selected_v2.clone(),
        default_entered_v2: default_entered_v2.clone(),
        probe_file_v2: probe_file_v2.clone(),
        slots: default_slots,
        parameter_targets: default_analysis.parameter_targets,
        binding_targets: default_analysis.binding_targets,
        function_entries: Vec::new(),
        declaration_entries: HashMap::default(),
        active_declaration: Vec::new(),
        parameter_pattern_depth: 0,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        typescript,
        source,
        tails: Vec::new(),
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::DefaultValue),
        entries_edits: crate::js_edits::Edits::new(crate::js_edits::Stage::DefaultEntries),
        blocks: crate::js_edits::Edits::new(crate::js_edits::Stage::Block),
    };
    if branches_measured {
        default_transformer.visit_program(&mut parsed.program);
        plan.list.add(default_transformer.edits);
        plan.list.add(default_transformer.entries_edits);
        plan.list.add(default_transformer.blocks);
    }
    let mut extended_transformer = ExtendedTransformer {
        ast,
        coverage_hit_v2: probe_hit_at_v2.clone(),
        typescript,
        try_targets,
        loop_targets,
        names: name_base.fresh(),
        scope_declarations: Vec::new(),
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        source,
        scope_tops: Vec::new(),
        temporaries: crate::js_edits::Edits::new(crate::js_edits::Stage::ExtendedTemporaries),
        entries: crate::js_edits::Edits::new(crate::js_edits::Stage::ExtendedEntries),
        blocks: crate::js_edits::Edits::new(crate::js_edits::Stage::Block),
        wraps: crate::js_edits::Edits::new(crate::js_edits::Stage::ExtendedWrap),
        previous_unterminated: None,
        continuation_ends: Vec::new(),
        bare_blocks: HashSet::default(),
        continued: Vec::new(),
    };
    if branches_measured {
        extended_transformer.visit_program(&mut parsed.program);
        plan.continued = extended_transformer.continued;
        plan.list.add(extended_transformer.temporaries);
        plan.list.add(extended_transformer.entries);
        plan.list.add(extended_transformer.blocks);
        plan.list.add(extended_transformer.wraps);
    }
    let mut transformer = ControlProbeV2Transformer {
        ast,
        decisions: &collector.decisions,
        value_decisions: &collector.value_decisions,
        pending_values: HashMap::default(),
        mcdc_begin: mcdc_begin.clone(),
        mcdc_condition: mcdc_condition.clone(),
        mcdc_end: mcdc_end.clone(),
        probe_end_v2: probe_end_v2.clone(),
        names,
        scope_declarations: Vec::new(),
        decision_index: 0,
        parameter_depth: 0,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        after_statement: None,
        after_text: None,
        label_body: false,
        labelled: false,
        inline_names: None,
        source,
        temporaries: Edits::new(Stage::DecisionTemporaries),
        entries: Edits::new(Stage::DecisionEntries),
        blocks: Edits::new(Stage::Block),
        wraps: Edits::new(Stage::DecisionWrap),
        branches: Edits::new(Stage::DecisionBranch),
        values: Edits::new(Stage::DecisionValue),
        conditions: Edits::new(Stage::DecisionCondition),
        frames: Vec::new(),
        wrappers: plan.list.wrappers(),
        bound: u32::MAX,
        probe_block: None,
        arrow_body: None,
        unterminated_before: None,
    };
    if branches_measured {
        transformer.visit_program(&mut parsed.program);
    }
    for stage in [
        Stage::DecisionTemporaries,
        Stage::DecisionEntries,
        Stage::DecisionWrap,
        Stage::DecisionBranch,
        Stage::DecisionValue,
        Stage::DecisionCondition,
    ] {
        let edits = match stage {
            Stage::DecisionTemporaries => &mut transformer.temporaries,
            Stage::DecisionEntries => &mut transformer.entries,
            Stage::DecisionWrap => &mut transformer.wraps,
            Stage::DecisionBranch => &mut transformer.branches,
            Stage::DecisionValue => &mut transformer.values,
            _ => &mut transformer.conditions,
        };
        plan.list.add(std::mem::replace(edits, Edits::new(stage)));
    }
    plan.list.add(std::mem::replace(
        &mut transformer.blocks,
        Edits::new(Stage::Block),
    ));
    let decision_frames = std::mem::take(&mut transformer.frames);
    let mut logical_transformer = LogicalValueTransformer {
        ast,
        select_short_v2: select_short_v2.clone(),
        select_right_v2: select_right_v2.clone(),
        select_named_right_v2: select_named_right_v2.clone(),
        select_assign_end_v2: select_assign_end_v2.clone(),
        select_path_v2: select_path_v2.clone(),
        select_end2_v2: select_end2_v2.clone(),
        select_end_v2: select_end_v2.clone(),
        select_next_v2: select_next_v2.clone(),
        coverage_hit_v2: coverage_hit_v2.clone(),
        probe_file_v2: probe_file_v2.clone(),
        typescript,
        names: name_base.fresh(),
        scope_declarations: Vec::new(),
        frameless: 0,
        trees: Vec::new(),
        aliasing: false,
        after_declaration: Vec::new(),
        logical_targets: selection_targets,
        assignment_targets,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        source,
        edits: Edits::new(Stage::Selection),
        temporaries: Edits::new(Stage::SelectionTemporaries),
        frame_temporaries: HashMap::default(),
        after_declaration_text: Vec::new(),
        after_declarations: Edits::new(Stage::SelectionRecords),
        arrow_body: None,
        wrappers: plan.list.wrappers(),
        bound: u32::MAX,
    };
    if branches_measured {
        logical_transformer.visit_program(&mut parsed.program);
    }
    plan.list.add(std::mem::replace(
        &mut logical_transformer.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::Selection),
    ));
    plan.list.add(std::mem::replace(
        &mut logical_transformer.after_declarations,
        crate::js_edits::Edits::new(crate::js_edits::Stage::SelectionRecords),
    ));
    plan.list.add(std::mem::replace(
        &mut logical_transformer.temporaries,
        crate::js_edits::Edits::new(crate::js_edits::Stage::SelectionTemporaries),
    ));
    // A decision's frame: `(()=>{let ..;return value;})()`, the selections'
    // `let` first.
    let mut frames = Edits::new(Stage::DecisionFrame);
    for (span, names) in decision_frames {
        let (start, end) = (span.start, span.end);
        frames.open_expression(start, end, "(()=>{");
        if let Some(selections) = logical_transformer
            .frame_temporaries
            .remove(&span_key(span))
        {
            frames.open_expression_with(start, end, selections);
        }
        let own = format!("let {};", names.join(","));
        frames.open_expression_with(start, end, own);
        frames.open_expression(start, end, "return ");
        frames.close_expression(end, start, ";})()");
    }
    plan.list.add(frames);
    let mut switch_transformer = SwitchTransformer {
        ast,
        coverage_hit: coverage_hit.clone(),
        targets: switch_analysis.targets,
        names: name_base.fresh(),
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        source,
        entries: crate::js_edits::Edits::new(crate::js_edits::Stage::SwitchEntries),
        wraps: crate::js_edits::Edits::new(crate::js_edits::Stage::SwitchWrap),
        previous_unterminated: None,
    };
    if branches_measured {
        switch_transformer.visit_program(&mut parsed.program);
        plan.list.add(switch_transformer.entries);
        plan.list.add(switch_transformer.wraps);
    }
    // The probes (with SUPERCOV_MUTANTS=1): each relational comparison of
    // the source records whether its operands were less, equal, greater or
    // unordered, and the infection probes whether Stryker's replacement
    // would have differed, beside (never in) the coverage figures. Last of
    // the expression passes, so every other pass has matched its spans first.
    // The probes' helpers are named after every other name the file's
    // allocator gives, the decisions' among them, and each only once a site
    // of its kind is probed: see ProbeHelpers.
    let helpers = ProbeHelpers {
        names: transformer.names,
        named: Vec::new(),
    };
    let mut comparison_transformer = ComparisonTransformer {
        ast,
        helpers,
        equality_sites: equality_values.sites,
        file,
        source,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        placed: Vec::new(),
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::Comparison),
    };
    if probes_enabled() {
        comparison_transformer.visit_program(&mut parsed.program);
    }
    plan.list.add(std::mem::replace(
        &mut comparison_transformer.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::Comparison),
    ));
    let mut infection_transformer = InfectionProbeTransformer {
        ast,
        helpers: comparison_transformer.helpers,
        sites: infection_sites,
        file,
        source,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        placed: Vec::new(),
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::InfectionProbe),
        question_dot: source.find("?."),
    };
    if probes_enabled() {
        infection_transformer.visit_program(&mut parsed.program);
    }
    let mut infection_edits = std::mem::replace(
        &mut infection_transformer.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::InfectionProbe),
    );
    infection_edits.rewrite(|text| {
        infection_transformer
            .helpers
            .named
            .iter()
            .for_each(|(export, name)| {
                let mark = helper_mark(export);
                if text.contains(&mark) {
                    *text = text.replace(&mark, name);
                }
            });
    });
    plan.list.add(infection_edits);
    let mut helpers = infection_transformer.helpers;
    let mut read_edits = crate::js_edits::Edits::new(crate::js_edits::Stage::ValueRead);
    if !value_reads.nodes.is_empty() {
        let mut name = |export| helpers.name(export);
        let mut reads = crate::js_value_reads::ReadTransformer {
            ast,
            file: probe_file_v2.clone(),
            helper: &mut name,
            base: reads_base,
            nodes: &value_reads.nodes,
            done: HashSet::default(),
            edits: read_edits,
            mark: helper_mark,
        };
        reads.visit_program(&mut parsed.program);
        read_edits = reads.edits;
    }
    let mut resume_edits = crate::js_edits::Edits::new(crate::js_edits::Stage::Resume);
    let mut loop_edits = crate::js_edits::Edits::new(crate::js_edits::Stage::ResumeLoop);
    if top_level_awaits {
        let mut name = |export| helpers.name(export);
        let mut resume = crate::js_value_reads::ResumeTransformer {
            ast,
            file: probe_file_v2.clone(),
            helper: &mut name,
            edits: resume_edits,
            loops: loop_edits,
            mark: helper_mark,
        };
        resume.visit_program(&mut parsed.program);
        resume_edits = resume.edits;
        loop_edits = resume.loops;
    }
    for mut edits in [read_edits, resume_edits, loop_edits] {
        edits.rewrite(|text| {
            helpers.named.iter().for_each(|(export, name)| {
                let mark = helper_mark(export);
                if text.contains(&mark) {
                    *text = text.replace(&mark, name);
                }
            });
        });
        plan.list.add(edits);
    }
    let probe_helpers = helpers.named;
    let mutants = mutant_facts.map_or_else(Vec::new, |(ledger, facts)| {
        crate::js_mutant_links::link(
            file,
            source,
            ledger,
            &facts,
            &crate::js_mutant_links::Evidence {
                points: &point_analysis.points,
                decisions: &collector.decisions,
                branches: &branches,
                comparisons: &comparison_transformer.placed,
                probes: &infection_transformer.placed,
                reads: &value_reads.links,
                constants: &constants,
            },
        )
    });
    let mut route_transformer = RouteRequestPhaseTransformer {
        ast,
        file,
        with_request_phase: with_request_phase.clone(),
        used: false,
        names: name_base.fresh(),
        source,
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::RouteRequestPhase),
        added: Vec::new(),
        next: None,
        top: None,
    };
    route_transformer.transform_program(&mut parsed.program);
    plan.top = route_transformer.top;
    plan.list.add(std::mem::replace(
        &mut route_transformer.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::RouteRequestPhase),
    ));
    let mut request_transformer = RequestPhaseTransformer {
        ast,
        with_request_phase: with_request_phase.clone(),
        used: route_transformer.used,
        source_sensitive_functions: safety.source_sensitive_functions.clone(),
        named: PlacesNamed {
            file: probe_file_v2.clone(),
            hit: probe_hit_at_v2.clone(),
            others: vec![
                mcdc_end_v2.clone(),
                select_end_v2.clone(),
                select_next_v2.clone(),
                default_selected_v2.clone(),
                default_entered_v2.clone(),
            ],
            counts: vec![0; point_analysis.points.len()],
        },
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::RequestPhase),
    };
    request_transformer.visit_program(&mut parsed.program);
    plan.list.add(std::mem::replace(
        &mut request_transformer.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::RequestPhase),
    ));
    let uses_request_phase = request_transformer.used;

    // Neither ids nor text: a module carries its table's key and the size of
    // each list, and the manifest holds the table. The runtime names a point
    // by the key and its place, which the report reads back through the
    // table. The ids were most of what instrumentation added to a bundle
    // after minification, a third on a Vite app, as strings no minifier can
    // shorten. The text of a decision never travelled: a registration sits
    // at the top of the module, where a bundler that drops a route's
    // server-only `loader` and `action` keeps it, and it carried their
    // conditions (`process.env.QSTASH_RETRIES`) into browser chunks.
    // Without branches the table holds the statement, function and rendered
    // points alone: no probe names a place after them.
    let point_ids = point_analysis
        .points
        .iter()
        .map(|point| point.id.clone())
        .chain(
            branches_measured
                .then(|| default_point_ids.iter().chain(&extra.ids).cloned())
                .into_iter()
                .flatten(),
        )
        .collect::<Vec<_>>();
    if !branches_measured {
        collector.decisions.clear();
        branches.clear();
    }
    let point_aliases = repeated_places(&point_ids);
    let merger =
        adjacent_probe_merger(&probe_hit_at_v2, &request_transformer.named, &point_aliases);
    let decision_ids = collector
        .decisions
        .iter()
        .map(|decision| decision.id.clone())
        .collect::<Vec<_>>();
    // The key digests which probes the merge drops, which the last walk
    // decides: the registration is written with an empty key, filled in
    // after that walk by `set_registration_key`.
    let mut registration = serde_json::json!({
        "key": "",
        "points": point_ids.len(),
        "decisionWidths": collector.decisions.iter().map(|decision| decision.conditions.len()).collect::<Vec<_>>(),
    });
    // Every module registers itself, so what the runtime reads as absent --
    // no defaults, no selections, no trees -- is left out rather than
    // written as zero or empty.
    if default_count > 0 && branches_measured {
        registration["defaultCount"] = serde_json::json!(default_count);
    }
    if selection_count > 0 && branches_measured {
        registration["selectionPoints"] = serde_json::json!([selection_first, selection_count]);
    }
    if !logical_transformer.trees.is_empty() {
        registration["selectionTrees"] = serde_json::json!(&logical_transformer.trees);
    }
    // Places that repeat an earlier place's id -- a selection's two short
    // outcomes are one point -- as pairs of the place and the first: the
    // runtime records them as that one point, as it did by id.
    for (field, aliases) in [
        ("pointAliases", point_aliases),
        ("decisionAliases", repeated_places(&decision_ids)),
    ] {
        if !aliases.is_empty() {
            registration[field] = serde_json::json!(aliases);
        }
    }
    let registration_call = ast.expression_call(
        Span::default(),
        ast.expression_identifier(Span::default(), ast.ident(&register_probe_v2)),
        NONE,
        ast.vec1(Argument::from(json_expression(ast, &registration))),
        false,
    );
    // The file, then its clock and hit epochs read from it once: every
    // statement probe reads these two, and each read through the file was
    // two loads more.
    let probe_part = |name: &str, part: &str| {
        ast.variable_declarator(
            Span::default(),
            runtime_declaration_kind,
            ast.binding_pattern_binding_identifier(Span::default(), ast.ident(name)),
            NONE,
            Some(Expression::from(ast.member_expression_static(
                Span::default(),
                ast.expression_identifier(Span::default(), ast.ident(&probe_file_v2)),
                ast.identifier_name(Span::default(), ast.ident(part)),
                false,
            ))),
            false,
        )
    };
    parsed.program.body.insert(
        0,
        Statement::VariableDeclaration(
            ast.alloc_variable_declaration(
                Span::default(),
                runtime_declaration_kind,
                ast.vec_from_iter(
                    [
                        ast.variable_declarator(
                            Span::default(),
                            runtime_declaration_kind,
                            ast.binding_pattern_binding_identifier(
                                Span::default(),
                                ast.ident(&probe_file_v2),
                            ),
                            NONE,
                            Some(registration_call),
                            false,
                        ),
                        probe_part(&probe_clock_v2, "clock"),
                        probe_part(&probe_hits_v2, "hitEpochs"),
                        probe_part(&probe_hit_at_v2, "hit"),
                    ]
                    .into_iter()
                    .chain((!decision_ids.is_empty()).then(|| probe_part(&probe_end_v2, "end"))),
                ),
                false,
            ),
        ),
    );
    // Where the probes are placed, the end of the module's top level: a
    // read of a module-level value until then is one made as modules load
    // (`js_value_reads`), from its registration on.
    if probes_enabled() {
        parsed.program.body.push(ast.statement_expression(
            Span::default(),
            ast.expression_call(
                Span::default(),
                Expression::from(ast.member_expression_static(
                    Span::default(),
                    ast.expression_identifier(Span::default(), ast.ident(&probe_file_v2)),
                    ast.identifier_name(Span::default(), "loaded"),
                    false,
                )),
                NONE,
                ast.vec(),
                false,
            ),
        ));
    }
    let mut runtime_imports = vec![
        ("mcdcBegin", &mcdc_begin),
        ("mcdcCondition", &mcdc_condition),
        ("mcdcEnd", &mcdc_end),
        ("coverageHit", &coverage_hit),
        ("registerProbeV2", &register_probe_v2),
        ("mcdcEndV2", &mcdc_end_v2),
        ("coverageHitV2", &coverage_hit_v2),
        (
            "parenthesizedAssignmentValue",
            &parenthesized_assignment_value,
        ),
        ("optionalSelectV2", &optional_select_v2),
        ("selectShortV2", &select_short_v2),
        ("selectRightV2", &select_right_v2),
        ("selectNamedRightV2", &select_named_right_v2),
        ("selectAssignEndV2", &select_assign_end_v2),
        ("selectPathV2", &select_path_v2),
        ("selectEnd2V2", &select_end2_v2),
        ("selectEndV2", &select_end_v2),
        ("selectNextV2", &select_next_v2),
        ("renderedValueV2", &rendered_value_v2),
        ("optionalCallEndV2", &optional_call_end_v2),
        ("defaultSelectedV2", &default_selected_v2),
        ("defaultEnteredV2", &default_entered_v2),
    ];
    // The probes' helpers this file named, in one order whatever order
    // its sites named them in.
    for export in PROBE_HELPERS {
        if let Some((_, local)) = probe_helpers.iter().find(|(named, _)| *named == export) {
            runtime_imports.push((export, local));
        }
    }
    if uses_request_phase {
        runtime_imports.insert(10, ("withRequestPhase", &with_request_phase));
    }
    // The runtime's global, bound once for the helpers after the first.
    let runtime_object = name_base.fresh().allocate("__scR");
    let runtime_locals = runtime_imports
        .iter()
        .map(|(_, local)| (*local).clone())
        .chain([runtime_object.clone()])
        .collect::<Vec<_>>();
    insert_runtime_bindings(
        &allocator,
        &mut parsed.program,
        runtime_binding,
        runtime_declaration_kind,
        runtime_imports,
        &runtime_object,
    );

    let mut capability_edits = Edits::new(Stage::CapabilityImports);
    let wrapped = capability_wrapper.map_or(0, |wrapper| {
        transform_capability_imports(
            &allocator,
            &mut parsed.program,
            source,
            wrapper,
            &mut capability_edits,
        )
    });
    plan.list.add(capability_edits);
    let limitations = Vec::new();
    let mut asserted_targets = AssertedTargetTransformer {
        ast: AstBuilder::new(&allocator),
        referenced: Vec::new(),
        merger: Some(merger),
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::AssertedTarget),
        reprinted: None,
    };
    asserted_targets.visit_program(&mut parsed.program);
    let mut follows = asserted_targets
        .merger
        .take()
        .map(|merger| merger.follows)
        .unwrap_or_default();
    follows.sort_unstable();
    // The runtime's two bindings, after the capability wrapper's import.
    plan.header = 2 + usize::from(wrapped > 0);
    plan.trailer = probes_enabled();
    plan.dropped = follows.iter().map(|[place, _]| *place).collect();
    plan.list.add(std::mem::replace(
        &mut asserted_targets.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::AssertedTarget),
    ));
    let probe_table = ProbeTable::new(file, point_ids, decision_ids, follows);
    // The registration was written at the top of this module, as the walks
    // since keep it.
    set_registration_key(ast, &mut parsed.program, &probe_file_v2, &probe_table.key)
        .expect("the module holds the registration it was given");
    // The first helper stays whatever the file calls: the loaders the
    // JavaScript frontend adds find the declarations by it.
    prune_unused_runtime_helpers(
        &mut parsed.program,
        &runtime_locals,
        &mcdc_begin,
        &asserted_targets.referenced,
    );
    let (code, map, pieces) = generate_output(&parsed.program, file, source, plan)?;
    Ok(CandidateOutput {
        engine: "rust-oxc".to_string(),
        complete: true,
        supported_surface: "complete-js-instrumenter-v1".to_string(),
        code,
        map: Some(map),
        decisions: collector.decisions,
        points: point_analysis.points,
        excluded_statements,
        branches,
        probe_table: Some(probe_table),
        runtime: Some(CandidateRuntime {
            coverage_hit,
            mcdc_begin,
            mcdc_condition,
            mcdc_end,
            register_probe_v2,
            mcdc_end_v2,
            coverage_hit_v2,
            probe_file_v2,
            probe_clock_v2,
            probe_hits_v2,
            parenthesized_assignment_value,
            with_request_phase,
            optional_select_v2,
            select_short_v2,
            select_right_v2,
            select_named_right_v2,
            select_assign_end_v2,
            select_path_v2,
            select_end2_v2,
            select_end_v2,
            select_next_v2,
            rendered_value_v2,
            optional_call_end_v2,
            default_selected_v2,
            default_entered_v2,
        }),
        coverage_limitations: {
            let mut limitations = safety.semantic_limitations;
            limitations.extend(call_analysis.limitations);
            limitations.extend(default_analysis.limitations);
            limitations.extend(safety.dynamic_limitations);
            limitations
        },
        limitations,
        mutants,
        pieces,
    })
}

/// A strong pass's file left as written: its code unchanged, no runtime
/// binding, and the mutants it lists (none for a file outside the pass).
fn written_as_is(
    source: &str,
    file: &str,
    mutants: Vec<crate::js_mutant_links::CandidateMutant>,
) -> CandidateOutput {
    CandidateOutput {
        engine: "rust-oxc".to_string(),
        complete: true,
        supported_surface: "complete-js-instrumenter-v1".to_string(),
        code: source.to_owned(),
        map: None,
        decisions: Vec::new(),
        points: Vec::new(),
        excluded_statements: Vec::new(),
        branches: Vec::new(),
        probe_table: Some(ProbeTable::new(file, Vec::new(), Vec::new(), Vec::new())),
        runtime: None,
        coverage_limitations: Vec::new(),
        limitations: Vec::new(),
        mutants,
        pieces: Vec::new(),
    }
}

/// Strong mode (`js_schemata`): the file's listed mutants written behind
/// switches, and nothing measured. The file reads its record from the
/// runtime once, `const __supercovStrong = strongSlot("<file>", {})`, after
/// the runtime's binding, which keeps `mcdcBegin` first so the loaders the
/// JavaScript frontend adds find it as they find a measured file's. The
/// object tells the runtime which realm's functions the file makes.
fn instrument_strong<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    source: &'a str,
    file: &str,
    runtime_binding: RuntimeBinding,
    capability_wrapper: Option<&str>,
) -> Result<CandidateOutput, CandidateError> {
    // A file with no mutant to run in this pass runs as written: a strong
    // build of a large app instruments the few files the pass needs.
    if !is_switched(file) {
        return Ok(written_as_is(source, file, Vec::new()));
    }
    let semantics = file_semantics(program);
    let safety = analyze_safety(allocator, program, source, file, &semantics.scoping);
    let ledger = crate::js_mutants::enumerate(program, source);
    let facts = crate::js_mutant_links::MutantFacts::collect(program, source, &[]);
    let module_syntax = program.body.iter().any(|statement| {
        matches!(
            statement,
            Statement::ImportDeclaration(_)
                | Statement::ExportAllDeclaration(_)
                | Statement::ExportDefaultDeclaration(_)
                | Statement::ExportNamedDeclaration(_)
        )
    });
    let (namespace, runtime_declaration_kind) = if runtime_binding == RuntimeBinding::DirectGlobal {
        (
            if module_syntax {
                String::new()
            } else {
                format!(
                    "_{}",
                    &stable_id("", file, "runtime", Span::default(), "")[..8]
                )
            },
            VariableDeclarationKind::Var,
        )
    } else {
        (String::new(), VariableDeclarationKind::Const)
    };
    // The record first: the switches name it, so it is the shortest.
    let mut names = CandidateNames::within(source, &namespace);
    let record = names.allocate("__supercovStrong");
    let strong_slot = names.allocate("__supercovStrongSlot");
    let parenthesized_assignment_value = names.allocate("__supercovParenthesizedAssignmentValue");
    let mcdc_begin = names.allocate("__supercovMcdcBegin");
    let mcdc_condition = names.allocate("__supercovMcdcCondition");
    let mcdc_end = names.allocate("__supercovMcdcEnd");
    let coverage_hit = names.allocate("__scCH");
    let register_probe_v2 = names.allocate("__supercovRegisterProbeV2");
    let mcdc_end_v2 = names.allocate("__supercovMcdcEndV2");
    let coverage_hit_v2 = names.allocate("__scK");
    let probe_file_v2 = names.allocate("__scF");
    let probe_clock_v2 = names.allocate("__scC");
    let probe_hits_v2 = names.allocate("__scS");
    let (placed, switches) = crate::js_schemata::place(
        allocator,
        program,
        file,
        &ledger,
        &record,
        &safety.source_sensitive_functions,
    );
    let switched = placed.iter().any(|mutant| mutant.unplaceable.is_none());
    let mut mutants = crate::js_mutant_links::link(
        file,
        source,
        ledger,
        &facts,
        &crate::js_mutant_links::Evidence {
            points: &[],
            decisions: &[],
            branches: &[],
            comparisons: &[],
            probes: &[],
            reads: &HashMap::default(),
            constants: &[],
        },
    );
    for (mutant, strong) in mutants.iter_mut().zip(placed) {
        mutant.is_static = strong.is_static;
        mutant.unplaceable = strong.unplaceable.map(str::to_owned);
    }
    // No switch, no runtime: a file the measured run left without one (an
    // edge-runtime module) gets none from the strong pass either.
    if !switched {
        return Ok(written_as_is(source, file, mutants));
    }
    let ast = AstBuilder::new(allocator);
    // `(f) = function () {}` names nothing, and printing drops the
    // parentheses: the value keeps its own name, as a measured file's does.
    // Where a switch took the value's place, it names nothing already.
    let mut assignment_name_safety = AssignmentNameSafetyTransformer {
        ast,
        parenthesized_assignment_value: parenthesized_assignment_value.clone(),
        used: false,
        edits: crate::js_edits::Edits::new(crate::js_edits::Stage::AssignmentNameSafety),
    };
    assignment_name_safety.visit_program(program);
    let mut plan = crate::js_edits::Plan::default();
    switches.into_iter().for_each(|switches| {
        plan.list.add(switches);
    });
    plan.list.add(std::mem::replace(
        &mut assignment_name_safety.edits,
        crate::js_edits::Edits::new(crate::js_edits::Stage::AssignmentNameSafety),
    ));
    let authors = program.body.len();
    let mut runtime_imports = vec![("mcdcBegin", &mcdc_begin)];
    if assignment_name_safety.used {
        runtime_imports.push((
            "parenthesizedAssignmentValue",
            &parenthesized_assignment_value,
        ));
    }
    // The file has a switch: it returned above otherwise.
    let slot = ast.expression_call(
        Span::default(),
        ast.expression_identifier(Span::default(), ast.ident(&strong_slot)),
        NONE,
        ast.vec_from_array([
            Argument::from(ast.expression_string_literal(Span::default(), ast.str(file), None)),
            Argument::from(ast.expression_object(Span::default(), ast.vec())),
        ]),
        false,
    );
    program.body.insert(
        0,
        Statement::VariableDeclaration(ast.alloc_variable_declaration(
            Span::default(),
            runtime_declaration_kind,
            ast.vec1(ast.variable_declarator(
                Span::default(),
                runtime_declaration_kind,
                ast.binding_pattern_binding_identifier(Span::default(), ast.ident(&record)),
                program.source_type.is_typescript().then(|| {
                    ast.alloc_ts_type_annotation(
                        Span::default(),
                        crate::js_schemata::record_type(ast),
                    )
                }),
                Some(slot),
                false,
            )),
            false,
        )),
    );
    runtime_imports.push(("strongSlot", &strong_slot));
    let runtime_object = names.allocate("__scR");
    insert_runtime_bindings(
        allocator,
        program,
        runtime_binding,
        runtime_declaration_kind,
        runtime_imports,
        &runtime_object,
    );
    plan.header = program.body.len() - authors;
    if let Some(wrapper) = capability_wrapper {
        let mut edits = crate::js_edits::Edits::new(crate::js_edits::Stage::CapabilityImports);
        // The wrapper's import goes first, before the runtime's bindings.
        if transform_capability_imports(allocator, program, source, wrapper, &mut edits) > 0 {
            plan.header += 1;
        }
        plan.list.add(edits);
    }
    let (code, map, pieces) = generate_output(program, file, source, plan)?;
    Ok(CandidateOutput {
        engine: "rust-oxc".to_string(),
        complete: true,
        supported_surface: "complete-js-instrumenter-v1".to_string(),
        code,
        map: Some(map),
        decisions: Vec::new(),
        points: Vec::new(),
        excluded_statements: Vec::new(),
        branches: Vec::new(),
        probe_table: Some(ProbeTable::new(file, Vec::new(), Vec::new(), Vec::new())),
        runtime: Some(CandidateRuntime {
            coverage_hit,
            mcdc_begin,
            mcdc_condition,
            mcdc_end,
            register_probe_v2,
            mcdc_end_v2,
            coverage_hit_v2,
            probe_file_v2,
            probe_clock_v2,
            probe_hits_v2,
            parenthesized_assignment_value,
            with_request_phase: String::new(),
            optional_select_v2: String::new(),
            select_short_v2: String::new(),
            select_right_v2: String::new(),
            select_named_right_v2: String::new(),
            select_assign_end_v2: String::new(),
            select_path_v2: String::new(),
            select_end2_v2: String::new(),
            select_end_v2: String::new(),
            select_next_v2: String::new(),
            rendered_value_v2: String::new(),
            optional_call_end_v2: String::new(),
            default_selected_v2: String::new(),
            default_entered_v2: String::new(),
        }),
        coverage_limitations: Vec::new(),
        limitations: Vec::new(),
        mutants,
        pieces,
    })
}

/// Binds each runtime helper the file uses to its local name, at the top of
/// the program: read off the runtime's global by a script or a directly run
/// file, imported from `virtual:supercov-runtime` by a module.
fn insert_runtime_bindings<'a>(
    allocator: &'a Allocator,
    program: &mut Program<'a>,
    runtime_binding: RuntimeBinding,
    runtime_declaration_kind: VariableDeclarationKind,
    runtime_imports: Vec<(&str, &String)>,
    runtime_object: &str,
) {
    let ast = AstBuilder::new(allocator);
    let typescript = program.source_type.is_typescript();
    if runtime_binding == RuntimeBinding::DirectGlobal || program.source_type.is_script() {
        // Read off an untyped global, every helper is `any` to TypeScript,
        // whatever the runtime's declarations say, and so is each value that
        // passes through one. A directly run TypeScript file names each
        // helper's type where it binds it. Declaring the global's type for
        // the program instead collided with the declaration every rewritten
        // test file carries for its assertion helpers.
        let typed = typescript && runtime_binding == RuntimeBinding::DirectGlobal;
        let global_runtime = || {
            Expression::StaticMemberExpression(ast.alloc_static_member_expression(
                Span::default(),
                ast.expression_identifier(Span::default(), ast.ident("globalThis")),
                ast.identifier_name(
                    Span::default(),
                    ast.ident(if runtime_binding == RuntimeBinding::DirectGlobal {
                        "__SUPERCOV_DIRECT_RUNTIME__"
                    } else {
                        "__supercovRuntime"
                    }),
                ),
                false,
            ))
        };
        // The first helper is read off the global, where the JavaScript
        // frontend's loaders look for it; the global itself is bound once
        // after it, and every other helper read from that binding: the
        // global's name is long, a minifier keeps it, and a module that
        // named it for each helper carried it several times over.
        let shared = runtime_imports.len() > 2;
        // Every file binds the first helper at least: a declaration per
        // helper, and the global's own after the first where it is shared.
        let declarators = ast.vec_from_iter(runtime_imports.into_iter().enumerate().flat_map(
            |(position, (imported, local))| {
                let annotation = typed
                    .then(|| runtime_helper_type(allocator, program.source_type, imported))
                    .flatten();
                let object = if shared && position > 0 {
                    ast.expression_identifier(Span::default(), ast.ident(runtime_object))
                } else {
                    global_runtime()
                };
                let runtime_helper =
                    Expression::StaticMemberExpression(ast.alloc_static_member_expression(
                        Span::default(),
                        object,
                        ast.identifier_name(Span::default(), ast.ident(imported)),
                        false,
                    ));
                let helper = ast.variable_declarator(
                    Span::default(),
                    runtime_declaration_kind,
                    ast.binding_pattern_binding_identifier(Span::default(), ast.ident(local)),
                    annotation,
                    Some(runtime_helper),
                    false,
                );
                let global = (shared && position == 0).then(|| {
                    ast.variable_declarator(
                        Span::default(),
                        runtime_declaration_kind,
                        ast.binding_pattern_binding_identifier(
                            Span::default(),
                            ast.ident(runtime_object),
                        ),
                        NONE,
                        Some(global_runtime()),
                        false,
                    )
                });
                std::iter::once(helper).chain(global)
            },
        ));
        program.body.insert(
            0,
            Statement::VariableDeclaration(ast.alloc_variable_declaration(
                Span::default(),
                runtime_declaration_kind,
                declarators,
                false,
            )),
        );
    } else {
        let import_specifiers =
            ast.vec_from_iter(runtime_imports.into_iter().map(|(imported, local)| {
                ast.import_declaration_specifier_import_specifier(
                    Span::default(),
                    ast.module_export_name_identifier_name(Span::default(), ast.ident(imported)),
                    ast.binding_identifier(Span::default(), ast.ident(local)),
                    oxc_ast::ast::ImportOrExportKind::Value,
                )
            }));
        program.body.insert(
            0,
            Statement::ImportDeclaration(ast.alloc_import_declaration(
                Span::default(),
                Some(import_specifiers),
                ast.string_literal(Span::default(), ast.str("virtual:supercov-runtime"), None),
                None,
                NONE,
                oxc_ast::ast::ImportOrExportKind::Value,
            )),
        );
    }
}

/// `hits[index] === clock.e || hit(index);`, the probe of a statement in a
/// loop body, where `clock`, `hits` and `hit` are the file's clock, hit
/// epochs and its own hit, bound once beside it: `hit(file, index)` named the
/// file again in every probe line. Elsewhere a probe is `hit(index)` alone
/// (`probe_v2_call`).
///
/// A statement probe that already fired in this context costs two loads and
/// a comparison, not a call (six, before the two were bound: each read them
/// through the file, in every probe of every render of a page): in
/// minimatch's backtracking matcher the call per statement was most of a
/// tenfold slowdown, and its guard test failed. It checks nothing else: where
/// the runtime does not know whose the running code is (runtime.mjs, "The
/// clock"), the epoch is NaN, which nothing equals, and the call decides.
fn probe_v2_hit<'a>(
    ast: AstBuilder<'a>,
    hit: &str,
    clock: &str,
    hits: &str,
    index: usize,
) -> Statement<'a> {
    ast.statement_expression(
        Span::default(),
        probe_v2_hit_expression(ast, hit, clock, hits, index),
    )
}

/// The expression inside `probe_v2_hit`, for probes that sit in an expression:
/// a selection's outcome, a loop's first iteration, a caught exception.
fn probe_v2_hit_expression<'a>(
    ast: AstBuilder<'a>,
    hit: &str,
    clock: &str,
    hits: &str,
    index: usize,
) -> Expression<'a> {
    let span = Span::default();
    let clock_expression = || ast.expression_identifier(span, ast.ident(clock));
    let member = |object: Expression<'a>, name: &str| -> Expression<'a> {
        Expression::from(ast.member_expression_static(
            span,
            object,
            ast.identifier_name(span, ast.ident(name)),
            false,
        ))
    };
    let index_literal =
        || ast.expression_numeric_literal(span, index as f64, None, NumberBase::Decimal);
    let seen = ast.expression_binary(
        span,
        Expression::from(ast.member_expression_computed(
            span,
            ast.expression_identifier(span, ast.ident(hits)),
            index_literal(),
            false,
        )),
        BinaryOperator::StrictEquality,
        // The epoch, by a one-letter name: a minifier keeps property names.
        member(clock_expression(), "e"),
    );
    let call = ast.expression_call(
        span,
        ast.expression_identifier(span, ast.ident(hit)),
        NONE,
        ast.vec1(Argument::from(index_literal())),
        false,
    );
    ast.expression_logical(span, seen, LogicalOperator::Or, call)
}

/// `hit(index)`: the probe outside a loop. The file's bound hit checks the
/// epoch itself and returns; a module is mostly code that runs a few times,
/// and the inline check was most of what an instrumented line added for V8
/// to parse and compile -- several times the call's length and tokens -- on
/// every load of every module.
fn probe_v2_call<'a>(ast: AstBuilder<'a>, hit: &str, index: usize) -> Expression<'a> {
    let span = Span::default();
    ast.expression_call(
        span,
        ast.expression_identifier(span, ast.ident(hit)),
        NONE,
        ast.vec1(Argument::from(ast.expression_numeric_literal(
            span,
            index as f64,
            None,
            NumberBase::Decimal,
        ))),
        false,
    )
}

/// `let` declarations for probe temporaries at the top of a scope. In
/// TypeScript a temporary that holds user values is declared `any`, as the
/// runtime calls it replaces returned: `tsc --strict` would otherwise infer
/// its type across assignments and fail code that compiled before.
fn probe_temporaries<'a>(
    ast: AstBuilder<'a>,
    names: Vec<String>,
    typescript: bool,
) -> Statement<'a> {
    let declarations = ast.vec_from_iter(names.into_iter().map(|name| {
        let annotation = typescript.then(|| {
            ast.alloc_ts_type_annotation(Span::default(), ast.ts_type_any_keyword(Span::default()))
        });
        ast.variable_declarator(
            Span::default(),
            VariableDeclarationKind::Let,
            ast.binding_pattern_binding_identifier(Span::default(), ast.ident(&name)),
            annotation,
            None,
            false,
        )
    }));
    Statement::VariableDeclaration(ast.alloc_variable_declaration(
        Span::default(),
        VariableDeclarationKind::Let,
        declarations,
        false,
    ))
}

/// The author's text an expression is, through the nodes of Supercov's an
/// earlier transformer wrapped it in: from the first of the author's nodes
/// in it to the last.
pub(crate) fn authored_span(expression: &Expression<'_>) -> Option<Span> {
    let span = expression.span();
    if !crate::js_edits::is_supercovs(span) {
        return Some(span);
    }
    let inner: Vec<Span> = match expression {
        Expression::SequenceExpression(sequence) => sequence
            .expressions
            .iter()
            .filter_map(authored_span)
            .collect(),
        Expression::CallExpression(call) => std::iter::once(&call.callee)
            .filter_map(authored_span)
            .chain(
                call.arguments
                    .iter()
                    .filter_map(Argument::as_expression)
                    .filter_map(authored_span),
            )
            .collect(),
        Expression::ParenthesizedExpression(parenthesized) => {
            authored_span(&parenthesized.expression)
                .into_iter()
                .collect()
        }
        // A decision's condition kept in its temporary.
        Expression::AssignmentExpression(assignment) => {
            authored_span(&assignment.right).into_iter().collect()
        }
        _ => Vec::new(),
    };
    let start = inner.iter().map(|span| span.start).min()?;
    let end = inner
        .iter()
        .map(|span| span.end)
        .max()
        .expect("the spans that have a start have an end");
    Some(Span::new(start, end))
}

/// `let a, b;` as the code generator prints `probe_temporaries`.
fn temporaries_text(names: &[String], typescript: bool) -> String {
    let annotation = if typescript { ":any" } else { "" };
    let declared = names
        .iter()
        .map(|name| format!("{name}{annotation}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("let {declared};")
}

/// Where Supercov's statements at the top of a body go: before the author's
/// first statement, before the expression an arrow's body was (where the
/// function probe made it a block), or at `end`; and the end of a last
/// directive that leaves out its `;`.
fn scope_top(
    statements: &[Statement<'_>],
    directives: &[oxc_ast::ast::Directive<'_>],
    end: u32,
    source: &str,
) -> (u32, Option<u32>) {
    let author = statements
        .iter()
        .find(|statement| !crate::js_edits::is_supercovs(statement.span()))
        .map(crate::js_edits::statement_start);
    let returned = || {
        statements.iter().find_map(|statement| match statement {
            Statement::ReturnStatement(node) => node
                .argument
                .as_ref()
                .map(|argument| argument.span())
                .filter(|span| !crate::js_edits::is_supercovs(*span))
                .map(|span| span.start),
            _ => None,
        })
    };
    (
        author.or_else(returned).unwrap_or(end),
        crate::js_edits::directives_end(directives, source),
    )
}

/// `T = value`, as an expression.
fn assign_temporary<'a>(ast: AstBuilder<'a>, name: &str, value: Expression<'a>) -> Expression<'a> {
    ast.expression_assignment(
        Span::default(),
        AssignmentOperator::Assign,
        AssignmentTarget::from(ast.simple_assignment_target_assignment_target_identifier(
            Span::default(),
            ast.ident(name),
        )),
        value,
    )
}

fn numeric<'a>(ast: AstBuilder<'a>, value: usize) -> Expression<'a> {
    ast.expression_numeric_literal(Span::default(), value as f64, None, NumberBase::Decimal)
}

/// Where each V2 point beyond the statement points begins, per site, in
/// source order: every probe kind records through `coverageHitV2` with the
/// ids it always recorded.
#[derive(Default)]
struct ExtraPoints {
    base: usize,
    ids: Vec<String>,
}

impl ExtraPoints {
    fn allocate<T>(
        &mut self,
        targets: &HashMap<SpanKey, T>,
        ids: impl Fn(&T) -> Vec<String>,
    ) -> HashMap<SpanKey, usize> {
        let mut keys = targets.keys().copied().collect::<Vec<_>>();
        keys.sort();
        keys.into_iter()
            .map(|key| {
                let first = self.base + self.ids.len();
                self.ids.extend(ids(&targets[&key]));
                (key, first)
            })
            .collect()
    }

    fn next(&self) -> usize {
        self.base + self.ids.len()
    }
}

struct StatementProbeTransformer<'a> {
    ast: AstBuilder<'a>,
    coverage_hit_v2: String,
    probe_clock_v2: String,
    probe_hits_v2: String,
    targets: HashMap<SpanKey, Vec<PointTarget>>,
    source_sensitive_functions: HashSet<SpanKey>,
    /// Loops around the statement in its own function: a statement in a loop
    /// body repeats, and its probe keeps the inline check there.
    loop_depth: usize,
    source: &'a str,
    edits: crate::js_edits::Edits,
    /// The braces of each block made around a probed statement.
    blocks: crate::js_edits::Edits,
    /// The end of the last directive of the body whose statements come next,
    /// where it leaves out its `;`.
    directive_end: Option<u32>,
}

impl<'a> StatementProbeTransformer<'a> {
    /// The probe's text, as the code generator prints it.
    fn probe_text(&self, target: &PointTarget) -> String {
        let index = crate::js_edits::number(target.index);
        if self.loop_depth > 0 {
            format!(
                "{}[{index}]==={}.e||{}({index});",
                self.probe_hits_v2, self.probe_clock_v2, self.coverage_hit_v2
            )
        } else {
            format!("{}({index});", self.coverage_hit_v2)
        }
    }

    fn probe(&self, target: &PointTarget) -> Statement<'a> {
        if self.loop_depth > 0 {
            probe_v2_hit(
                self.ast,
                &self.coverage_hit_v2,
                &self.probe_clock_v2,
                &self.probe_hits_v2,
                target.index,
            )
        } else {
            self.ast.statement_expression(
                Span::default(),
                probe_v2_call(self.ast, &self.coverage_hit_v2, target.index),
            )
        }
    }

    /// `visit` with the statements under it in (or out of) a loop.
    fn within(&mut self, depth: usize, visit: impl FnOnce(&mut Self)) {
        let outer = std::mem::replace(&mut self.loop_depth, depth);
        visit(self);
        self.loop_depth = outer;
    }

    fn take_statement_ids(&mut self, statement: &Statement<'a>) -> Vec<PointTarget> {
        let mut ids = self
            .targets
            .remove(&span_key(statement.span()))
            .unwrap_or_default();
        if let Statement::ExportNamedDeclaration(export) = statement
            && let Some(declaration) = &export.declaration
            && let Some(nested) = self.targets.remove(&span_key(declaration.span()))
        {
            ids.extend(nested);
        }
        // Such a class always has a point: `enter_class` gives one to every
        // class an `export default` holds but an ambient one, which a default
        // export cannot spell, and an export is never in an unsafe function.
        if let Statement::ExportDefaultDeclaration(export) = statement
            && let ExportDefaultDeclarationKind::ClassDeclaration(class) = &export.declaration
        {
            ids.extend(
                self.targets
                    .remove(&span_key(class.span))
                    .unwrap_or_default(),
            );
        }
        ids
    }

    fn wrap_bare(&mut self, statement: &mut Statement<'a>) {
        let ids = self.take_statement_ids(statement);
        if ids.is_empty() {
            return;
        }
        // The block takes the statement's span, so its braces map to the
        // statement's own start and end: a coverage tool mapping the copy back
        // (nyc, Jest) dropped a statement whose end was a brace of nowhere.
        // The author's statement: this pass runs on the author's program,
        // and a block has no point (`executable_statement`).
        let span = statement.span();
        let start = crate::js_edits::statement_start(statement);
        self.edits.open_statement(start, span.end, "{");
        ids.iter().for_each(|target| {
            self.edits
                .probe(start, self.probe_text(target), target.index, None);
        });
        if crate::js_edits::unterminated(statement, self.source) {
            self.edits.terminate(span.end);
        }
        self.edits.close_statement(span.end, start, "}");
        let original = statement.take_in(self.ast.allocator);
        let mut body = self.ast.vec_with_capacity(ids.len() + 1);
        body.extend(ids.iter().map(|target| self.probe(target)));
        body.push(original);
        *statement = self.ast.statement_block(span, body);
    }
}

impl<'a> VisitMut<'a> for StatementProbeTransformer<'a> {
    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let original = statements.take_in(self.ast.allocator);
        let mut instrumented = self.ast.vec_with_capacity(original.len() * 2);
        // Where the author's statement before ends without its `;`.
        let mut previous_unterminated = self.directive_end.take();
        for mut statement in original {
            let ids = self.take_statement_ids(&statement);
            self.visit_statement(&mut statement);
            // An arrow's expression body has no point (`enter_statement`).
            if !ids.is_empty() {
                let start = crate::js_edits::statement_start(&statement);
                ids.iter().for_each(|target| {
                    let text = self.probe_text(target);
                    self.edits
                        .probe(start, text, target.index, previous_unterminated);
                });
            }
            previous_unterminated = crate::js_edits::unterminated(&statement, self.source)
                .then_some(statement.span().end);
            instrumented.extend(ids.iter().map(|target| self.probe(target)));
            instrumented.push(statement);
        }
        *statements = instrumented;
    }

    fn visit_program(&mut self, program: &mut Program<'a>) {
        self.directive_end = crate::js_edits::directives_end(&program.directives, self.source);
        walk_mut::walk_program(self, program);
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        self.directive_end = crate::js_edits::directives_end(&body.directives, self.source);
        walk_mut::walk_function_body(self, body);
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        self.within(0, |this| walk_mut::walk_function(this, function, flags));
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        self.within(0, |this| {
            walk_mut::walk_arrow_function_expression(this, function)
        });
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    fn visit_if_statement(&mut self, statement: &mut IfStatement<'a>) {
        self.wrap_bare(&mut statement.consequent);
        if let Some(alternate) = &mut statement.alternate {
            self.wrap_bare(alternate);
        }
        walk_mut::walk_if_statement(self, statement);
    }

    fn visit_while_statement(&mut self, statement: &mut WhileStatement<'a>) {
        let depth = self.loop_depth + 1;
        self.within(depth, |this| {
            this.wrap_bare(&mut statement.body);
            walk_mut::walk_while_statement(this, statement);
        });
    }

    fn visit_do_while_statement(&mut self, statement: &mut DoWhileStatement<'a>) {
        let depth = self.loop_depth + 1;
        self.within(depth, |this| {
            this.wrap_bare(&mut statement.body);
            walk_mut::walk_do_while_statement(this, statement);
        });
    }

    fn visit_for_statement(&mut self, statement: &mut ForStatement<'a>) {
        let depth = self.loop_depth + 1;
        self.within(depth, |this| {
            this.wrap_bare(&mut statement.body);
            walk_mut::walk_for_statement(this, statement);
        });
    }

    fn visit_for_in_statement(&mut self, statement: &mut ForInStatement<'a>) {
        let depth = self.loop_depth + 1;
        self.within(depth, |this| {
            this.wrap_bare(&mut statement.body);
            walk_mut::walk_for_in_statement(this, statement);
        });
    }

    fn visit_for_of_statement(&mut self, statement: &mut ForOfStatement<'a>) {
        let depth = self.loop_depth + 1;
        self.within(depth, |this| {
            this.wrap_bare(&mut statement.body);
            walk_mut::walk_for_of_statement(this, statement);
        });
    }
}

/// Wraps a rendered JSX expression in `renderedValueV2(file, i, expression)` so
/// the expression records its own evaluation. There is nowhere to put a
/// statement inside JSX, and a sequence expression is not available either --
/// JSX forbids a bare comma operator, and a container prints its expression
/// unparenthesised. A call carries the value through instead. It records after
/// the expression evaluates rather than before, so an expression that throws
/// is reported unevaluated rather than covered.
struct RenderedExpressionTransformer<'a> {
    ast: AstBuilder<'a>,
    rendered_value_v2: String,
    probe_file_v2: String,
    targets: HashMap<SpanKey, PointTarget>,
    source_sensitive_functions: HashSet<SpanKey>,
    edits: crate::js_edits::Edits,
}

impl<'a> RenderedExpressionTransformer<'a> {
    fn probe(&self, target: &PointTarget, value: Expression<'a>) -> Expression<'a> {
        self.ast.expression_call(
            Span::default(),
            self.ast
                .expression_identifier(Span::default(), self.ast.ident(&self.rendered_value_v2)),
            NONE,
            self.ast.vec_from_array([
                Argument::from(
                    self.ast.expression_identifier(
                        Span::default(),
                        self.ast.ident(&self.probe_file_v2),
                    ),
                ),
                Argument::from(self.ast.expression_numeric_literal(
                    Span::default(),
                    target.index as f64,
                    None,
                    NumberBase::Decimal,
                )),
                Argument::from(value),
            ]),
            false,
        )
    }
}

impl<'a> VisitMut<'a> for RenderedExpressionTransformer<'a> {
    fn visit_jsx_expression_container(&mut self, container: &mut JSXExpressionContainer<'a>) {
        walk_mut::walk_jsx_expression_container(self, container);
        if matches!(container.expression, JSXExpression::EmptyExpression(_)) {
            return;
        }
        let span = container.expression.span();
        if self.source_sensitive_functions.contains(&span_key(span)) {
            return;
        }
        let Some(target) = self.targets.remove(&span_key(span)) else {
            return;
        };
        self.edits.wrap(
            span.start,
            span.end,
            &format!(
                "{}({},{},",
                self.rendered_value_v2,
                self.probe_file_v2,
                crate::js_edits::number(target.index)
            ),
            ")",
            true,
        );
        let inner = container
            .expression
            .take_in(self.ast.allocator)
            .into_expression();
        container.expression = JSXExpression::from(self.probe(&target, inner));
    }
}

struct FunctionProbeTransformer<'a> {
    ast: AstBuilder<'a>,
    coverage_hit_v2: String,
    targets: HashMap<SpanKey, PointTarget>,
    source_sensitive_functions: HashSet<SpanKey>,
    source: &'a str,
    edits: crate::js_edits::Edits,
    /// The `{` of each arrow whose expression body becomes a block.
    blocks: crate::js_edits::Edits,
}

impl<'a> FunctionProbeTransformer<'a> {
    /// The probe's text, as the code generator prints it.
    fn probe_text(&self, target: &PointTarget) -> String {
        format!(
            "{}({});",
            self.coverage_hit_v2,
            crate::js_edits::number(target.index)
        )
    }

    /// The probe's edit at the top of a body of statements: before the
    /// author's first statement, or before the body's `}` where it has none.
    fn record_entry(&mut self, body: &FunctionBody<'a>, target: &PointTarget) {
        let first = body
            .statements
            .iter()
            .find(|statement| !crate::js_edits::is_supercovs(statement.span()));
        let at = first.map_or(body.span.end - 1, crate::js_edits::statement_start);
        let after = crate::js_edits::directives_end(&body.directives, self.source);
        let text = self.probe_text(target);
        self.edits.probe(at, text, target.index, after);
    }

    /// A function's entry runs once per call, never in a loop of its own.
    fn probe(&self, target: &PointTarget) -> Statement<'a> {
        self.ast.statement_expression(
            Span::default(),
            probe_v2_call(self.ast, &self.coverage_hit_v2, target.index),
        )
    }
}

impl<'a> VisitMut<'a> for FunctionProbeTransformer<'a> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        // A function is given a point only where it has a body.
        if let Some(target) = self.targets.remove(&span_key(function.span)) {
            let body = function
                .body
                .as_mut()
                .expect("a function with a point has a body");
            self.record_entry(body, &target);
            body.statements.insert(0, self.probe(&target));
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        if let Some(target) = self.targets.remove(&span_key(function.span)) {
            let probe = self.probe(&target);
            // An expression body is one expression statement: it becomes the
            // probe and a return of that expression.
            match (function.expression, function.body.statements.as_mut_slice()) {
                (true, [Statement::ExpressionStatement(statement)]) => {
                    let span = statement.expression.span();
                    let text = self.probe_text(&target);
                    self.edits.open_statement(span.start, span.end, "{");
                    self.edits.probe(span.start, text, target.index, None);
                    self.edits.open_expression(span.start, span.end, "return ");
                    self.edits.close_expression(span.end, span.start, ";}");
                    let expression = statement.expression.take_in(self.ast.allocator);
                    function.expression = false;
                    function.body.statements.clear();
                    function.body.statements.push(probe);
                    function
                        .body
                        .statements
                        .push(self.ast.statement_return(Span::default(), Some(expression)));
                }
                _ => {
                    self.record_entry(&function.body, &target);
                    function.body.statements.insert(0, probe);
                }
            }
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }
}

struct OptionalMemberTransformer<'a> {
    ast: AstBuilder<'a>,
    optional_select_v2: String,
    probe_file_v2: String,
    /// The short and continued outcomes are two V2 points from this index.
    targets: HashMap<SpanKey, usize>,
    links: HashMap<SpanKey, u8>,
    /// For a target right after an optional call, that call's frame.
    call_frames: HashMap<SpanKey, String>,
    source_sensitive_functions: HashSet<SpanKey>,
    edits: crate::js_edits::Edits,
}

impl<'a> OptionalMemberTransformer<'a> {
    /// `optionalSelectV2(file, first, object, links, call)`: records whether
    /// the object of `object?.member` was nullish and passes it through. In
    /// `a?.b?.c` the object of `?.c` is undefined when `a` is, though `?.c`
    /// never ran; `links`, and after an optional call that call's frame, let
    /// the runtime tell the two apart.
    fn instrument_operand(
        &self,
        operand: Expression<'a>,
        first: usize,
        links: u8,
        call_frame: Option<&str>,
    ) -> Expression<'a> {
        let mut arguments = self.ast.vec_from_array([
            Argument::from(
                self.ast
                    .expression_identifier(Span::default(), self.ast.ident(&self.probe_file_v2)),
            ),
            Argument::from(numeric(self.ast, first)),
            Argument::from(operand),
        ]);
        if links != 0 {
            arguments.push(Argument::from(numeric(self.ast, usize::from(links))));
        }
        if let Some(frame) = call_frame {
            arguments.push(Argument::from(
                self.ast
                    .expression_identifier(Span::default(), self.ast.ident(frame)),
            ));
        }
        self.ast.expression_call(
            Span::default(),
            self.ast
                .expression_identifier(Span::default(), self.ast.ident(&self.optional_select_v2)),
            NONE,
            arguments,
            false,
        )
    }

    fn instrument_target(&mut self, span: Span, object: &mut Expression<'a>) {
        let Some(first) = self.targets.remove(&span_key(span)) else {
            return;
        };
        let mut links = self.links.get(&span_key(span)).copied().unwrap_or(0);
        let call_frame = self.call_frames.get(&span_key(span)).cloned();
        if call_frame.is_none() {
            // A call that is not measured leaves nothing to read.
            links &= !LINK_AFTER_CALL;
        }
        // `a?.b` narrows `a`, and TypeScript reads that through a comma's last
        // operand but not through a call: `if (user?.name) return user`
        // returned `User | undefined`. A name or `this` is read again after
        // the call that records it. Anything else may run code when read, a
        // getter or a proxy, and is read once, through the call.
        let again = match &*object {
            Expression::Identifier(identifier) => Some(
                self.ast
                    .expression_identifier(identifier.span, identifier.name),
            ),
            Expression::ThisExpression(this) => Some(self.ast.expression_this(this.span)),
            _ => None,
        };
        // A name or `this` read again is the author's text; the operand the
        // helper records is a copy of it, printed as Supercov's.
        let mut arguments = String::new();
        if links != 0 {
            arguments.push(',');
            arguments.push_str(&crate::js_edits::number(usize::from(links)));
        }
        if let Some(frame) = &call_frame {
            arguments.push(',');
            arguments.push_str(frame);
        }
        let head = format!(
            "{}({},{},",
            self.optional_select_v2,
            self.probe_file_v2,
            crate::js_edits::number(first)
        );
        let object_span = object.span();
        match &again {
            Some(again) => {
                let name = match again {
                    Expression::Identifier(identifier) => identifier.name.as_str(),
                    _ => "this",
                };
                self.edits
                    .open(object_span.start, &format!("({head}{name}{arguments}),"));
                self.edits.close(object_span.start, object_span.end, ")");
            }
            None => {
                self.edits.open(object_span.start, &head);
                self.edits
                    .close(object_span.start, object_span.end, &format!("{arguments})"));
            }
        }
        let mut operand = object.take_in(self.ast.allocator);
        if again.is_some() {
            *operand.span_mut() = Span::default();
        }
        let recorded = self.instrument_operand(operand, first, links, call_frame.as_deref());
        *object = match again {
            Some(again) => self
                .ast
                .expression_sequence(Span::default(), self.ast.vec_from_array([recorded, again])),
            None => recorded,
        };
    }
}

impl<'a> VisitMut<'a> for OptionalMemberTransformer<'a> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    fn visit_computed_member_expression(&mut self, member: &mut ComputedMemberExpression<'a>) {
        self.instrument_target(member.span, &mut member.object);
        walk_mut::walk_computed_member_expression(self, member);
    }

    fn visit_static_member_expression(&mut self, member: &mut StaticMemberExpression<'a>) {
        self.instrument_target(member.span, &mut member.object);
        walk_mut::walk_static_member_expression(self, member);
    }

    fn visit_private_field_expression(&mut self, member: &mut PrivateFieldExpression<'a>) {
        self.instrument_target(member.span, &mut member.object);
        walk_mut::walk_private_field_expression(self, member);
    }
}

/// A call site's state lives in a temporary of its own: 0 before the chain,
/// 1 once the callee is evaluated, 2 once the call goes ahead. Its short and
/// continued outcomes are two V2 points from `first`.
#[derive(Clone)]
struct OptionalCallSiteRuntime {
    frame: String,
    first: usize,
}

struct OptionalCallTransformer<'a, 's> {
    ast: AstBuilder<'a>,
    optional_call_end_v2: String,
    probe_file_v2: String,
    typescript: bool,
    scope_declarations: Vec<Vec<String>>,
    sites: HashMap<SpanKey, OptionalCallSiteRuntime>,
    roots: HashMap<SpanKey, Vec<SpanKey>>,
    source_sensitive_functions: HashSet<SpanKey>,
    source: &'s str,
    /// Where each open scope's temporaries go, and the `;` its directives
    /// leave out.
    scope_tops: Vec<(u32, Option<u32>)>,
    /// The calls whose commas are already Supercov's.
    separated: HashSet<SpanKey>,
    edits: crate::js_edits::Edits,
    temporaries: crate::js_edits::Edits,
    callee_markers: crate::js_edits::Edits,
    markers: crate::js_edits::Edits,
    root_edits: crate::js_edits::Edits,
}

impl<'a, 's> OptionalCallTransformer<'a, 's> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        ast: AstBuilder<'a>,
        source: &'s str,
        optional_call_end_v2: String,
        probe_file_v2: String,
        typescript: bool,
        sites: HashMap<SpanKey, usize>,
        roots: HashMap<SpanKey, Vec<SpanKey>>,
        source_sensitive_functions: HashSet<SpanKey>,
    ) -> Self {
        let mut names = CandidateNames::new(source);
        let mut ordered = sites.into_iter().collect::<Vec<_>>();
        ordered.sort();
        let sites = ordered
            .into_iter()
            .map(|(key, first)| {
                (
                    key,
                    OptionalCallSiteRuntime {
                        frame: names.allocate("_scCall"),
                        first,
                    },
                )
            })
            .collect();
        Self {
            ast,
            optional_call_end_v2,
            probe_file_v2,
            typescript,
            scope_declarations: Vec::new(),
            sites,
            roots,
            source_sensitive_functions,
            source,
            scope_tops: Vec::new(),
            separated: HashSet::default(),
            edits: crate::js_edits::Edits::new(crate::js_edits::Stage::OptionalCall),
            temporaries: crate::js_edits::Edits::new(
                crate::js_edits::Stage::OptionalCallTemporaries,
            ),
            callee_markers: crate::js_edits::Edits::new(
                crate::js_edits::Stage::OptionalCallCalleeMarker,
            ),
            markers: crate::js_edits::Edits::new(crate::js_edits::Stage::OptionalCallMarker),
            root_edits: crate::js_edits::Edits::new(crate::js_edits::Stage::OptionalCallRoot),
        }
    }

    /// `(T = 1, ` and `)` around the author's text at `span`.
    fn record_reached(&mut self, frame: &str, span: Span) {
        self.edits.open(span.start, &format!("(({frame}=1),"));
        self.edits.close(span.start, span.end, ")");
    }

    /// `(T = 1, ` and `)` around whatever holds the text at `span`: the
    /// optional member's helper around a private field's object (`q?.#p`),
    /// or an inner optional call's own wrapper (`(a?.b?.())?.()`), included.
    fn record_reached_slot(&mut self, frame: &str, span: Span) {
        self.edits
            .wrap(span.start, span.end, &format!("(({frame}=1),"), ")", true);
    }

    /// The text a callee becomes, as `instrument_callee` changes it.
    fn record_callee(&mut self, callee: &Expression<'a>, site: &OptionalCallSiteRuntime) {
        let frame = site.frame.as_str();
        let static_member = |edits: &mut crate::js_edits::Edits,
                             member: &StaticMemberExpression<'a>| {
            edits.replace(
                member.object.span().end,
                member.span.end,
                &format!(
                    "{}[({frame}=1,`{}`)]",
                    if member.optional { "?." } else { "" },
                    member.property.name
                ),
            );
        };
        match callee {
            Expression::ComputedMemberExpression(member) => {
                self.record_reached(frame, member.expression.span());
            }
            Expression::StaticMemberExpression(member) => static_member(&mut self.edits, member),
            Expression::PrivateFieldExpression(member) => {
                self.record_reached_slot(frame, member.object.span());
            }
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::ComputedMemberExpression(member) => {
                    self.record_reached(frame, member.expression.span());
                }
                ChainElement::StaticMemberExpression(member) => {
                    static_member(&mut self.edits, member);
                }
                ChainElement::PrivateFieldExpression(member) => {
                    self.record_reached_slot(frame, member.object.span());
                }
                ChainElement::CallExpression(_) | ChainElement::TSNonNullExpression(_) => {
                    self.record_reached_slot(frame, chain.span);
                }
            },
            Expression::ParenthesizedExpression(wrapped) => {
                self.record_callee(&wrapped.expression, site);
            }
            Expression::TSAsExpression(wrapped) => self.record_callee(&wrapped.expression, site),
            Expression::TSSatisfiesExpression(wrapped) => {
                self.record_callee(&wrapped.expression, site);
            }
            Expression::TSTypeAssertion(wrapped) => self.record_callee(&wrapped.expression, site),
            Expression::TSNonNullExpression(wrapped) => {
                self.record_callee(&wrapped.expression, site);
            }
            Expression::CallExpression(call) => {
                self.record_separators(call);
                let more =
                    !call.arguments.is_empty() || self.sites.contains_key(&span_key(call.span));
                let at = Self::arguments_start(call);
                self.callee_markers.open(
                    at,
                    &format!(
                        "...({frame}=1,{}.none){}",
                        self.probe_file_v2,
                        if more { "," } else { "" }
                    ),
                );
            }
            other => self.record_reached(frame, other.span()),
        }
    }

    /// Where a call's first argument goes: before the author's first, or
    /// before its `)`.
    fn arguments_start(call: &CallExpression<'a>) -> u32 {
        call.arguments
            .first()
            .map_or(call.span.end - 1, |argument| argument.span().start)
    }

    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn call(&self, name: &str, arguments: oxc_allocator::Vec<'a, Argument<'a>>) -> Expression<'a> {
        self.ast.expression_call(
            Span::default(),
            self.identifier(name),
            NONE,
            arguments,
            false,
        )
    }

    /// `(T = 1, value)`: the callee's position was evaluated.
    fn reached(&self, frame: &str, value: Expression<'a>) -> Expression<'a> {
        self.ast.expression_sequence(
            Span::default(),
            self.ast.vec_from_array([
                assign_temporary(self.ast, frame, numeric(self.ast, 1)),
                value,
            ]),
        )
    }

    fn enter_scope(&mut self, top: (u32, Option<u32>)) {
        self.scope_declarations.push(Vec::new());
        self.scope_tops.push(top);
    }

    fn leave_scope(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let names = self
            .scope_declarations
            .pop()
            .expect("optional-call scope stack must remain balanced");
        let (at, after) = self
            .scope_tops
            .pop()
            .expect("optional-call scope stack must remain balanced");
        if names.is_empty() {
            return;
        }
        if let Some(end) = after {
            self.temporaries.terminate(end);
        }
        self.temporaries
            .statement(at, temporaries_text(&names, self.typescript));
        statements.insert(0, probe_temporaries(self.ast, names, self.typescript));
    }

    fn instrument_callee(
        &self,
        callee: Expression<'a>,
        site: &OptionalCallSiteRuntime,
    ) -> Expression<'a> {
        match callee {
            Expression::ComputedMemberExpression(mut member) => {
                let property = member.expression.take_in(self.ast.allocator);
                member.expression = self.reached(&site.frame, property);
                Expression::ComputedMemberExpression(member)
            }
            Expression::StaticMemberExpression(member) => {
                let member = member.unbox();
                let property = self.ast.expression_string_literal(
                    Span::default(),
                    self.ast.str(member.property.name.as_str()),
                    None,
                );
                Expression::ComputedMemberExpression(self.ast.alloc_computed_member_expression(
                    member.span,
                    member.object,
                    self.reached(&site.frame, property),
                    member.optional,
                ))
            }
            Expression::PrivateFieldExpression(mut member) => {
                let object = member.object.take_in(self.ast.allocator);
                member.object = self.reached(&site.frame, object);
                Expression::PrivateFieldExpression(member)
            }
            Expression::ChainExpression(mut chain) => {
                match &mut chain.expression {
                    ChainElement::ComputedMemberExpression(member) => {
                        let property = member.expression.take_in(self.ast.allocator);
                        member.expression = self.reached(&site.frame, property);
                    }
                    ChainElement::StaticMemberExpression(member) => {
                        let member = member.take_in(self.ast.allocator);
                        let property = self.ast.expression_string_literal(
                            Span::default(),
                            self.ast.str(member.property.name.as_str()),
                            None,
                        );
                        chain.expression = ChainElement::ComputedMemberExpression(
                            self.ast.alloc_computed_member_expression(
                                member.span,
                                member.object,
                                self.reached(&site.frame, property),
                                member.optional,
                            ),
                        );
                    }
                    ChainElement::PrivateFieldExpression(member) => {
                        let object = member.object.take_in(self.ast.allocator);
                        member.object = self.reached(&site.frame, object);
                    }
                    ChainElement::CallExpression(_) | ChainElement::TSNonNullExpression(_) => {
                        return self.reached(&site.frame, Expression::ChainExpression(chain));
                    }
                }
                Expression::ChainExpression(chain)
            }
            Expression::ParenthesizedExpression(mut parenthesized) => {
                let inner = parenthesized.expression.take_in(self.ast.allocator);
                parenthesized.expression = self.instrument_callee(inner, site);
                Expression::ParenthesizedExpression(parenthesized)
            }
            Expression::TSAsExpression(mut wrapped) => {
                let inner = wrapped.expression.take_in(self.ast.allocator);
                wrapped.expression = self.instrument_callee(inner, site);
                Expression::TSAsExpression(wrapped)
            }
            Expression::TSSatisfiesExpression(mut wrapped) => {
                let inner = wrapped.expression.take_in(self.ast.allocator);
                wrapped.expression = self.instrument_callee(inner, site);
                Expression::TSSatisfiesExpression(wrapped)
            }
            Expression::TSTypeAssertion(mut wrapped) => {
                let inner = wrapped.expression.take_in(self.ast.allocator);
                wrapped.expression = self.instrument_callee(inner, site);
                Expression::TSTypeAssertion(wrapped)
            }
            Expression::TSNonNullExpression(mut wrapped) => {
                let inner = wrapped.expression.take_in(self.ast.allocator);
                wrapped.expression = self.instrument_callee(inner, site);
                Expression::TSNonNullExpression(wrapped)
            }
            // `a?.b()?.()`: the callee is what an earlier call in the same
            // chain returned. It is reached only when that call goes ahead; a
            // short-circuit before it never asked whether its result is
            // nullish.
            Expression::CallExpression(mut call) => {
                call.arguments.insert(0, self.marker_spread(&site.frame, 1));
                Expression::CallExpression(call)
            }
            other => self.reached(&site.frame, other),
        }
    }

    /// The text an optional call site gains, read off the author's tree
    /// before any transformer changed it.
    fn record_call(&mut self, call: &CallExpression<'a>, site: &OptionalCallSiteRuntime) {
        if let Expression::StaticMemberExpression(member) = &call.callee {
            return self.record_reprinted_call(call, member, site);
        }
        self.record_callee(&call.callee, site);
        self.markers.open(
            Self::arguments_start(call),
            &format!(
                "...({}=2,{}.none){}",
                site.frame,
                self.probe_file_v2,
                if call.arguments.is_empty() { "" } else { "," }
            ),
        );
        self.record_separators(call);
    }

    /// A call that gains an argument of Supercov's is printed with its own
    /// commas between the author's arguments.
    fn record_separators(&mut self, call: &CallExpression<'a>) {
        // Once, when it is both a site and a site's callee.
        if !self.separated.insert(span_key(call.span)) {
            return;
        }
        for pair in call.arguments.windows(2) {
            self.edits
                .replace(pair[0].span().end, pair[1].span().start, ",");
        }
        // And without the author's trailing comma, nor the space around it.
        if let Some(last) = call.arguments.last() {
            let end = last.span().end as usize;
            let next = |from: usize| {
                from + self.source[from..]
                    .bytes()
                    .position(|byte| !byte.is_ascii_whitespace())
                    .unwrap_or(self.source.len() - from)
            };
            let comma = next(end);
            if self.source.as_bytes().get(comma) == Some(&b',') {
                self.edits.replace(end as u32, next(comma + 1) as u32, "");
            }
        }
    }

    fn instrument_call(&self, call: &mut CallExpression<'a>, site: &OptionalCallSiteRuntime) {
        let callee = call.callee.take_in(self.ast.allocator);
        call.callee = self.instrument_callee(callee, site);
        call.arguments.insert(0, self.marker_spread(&site.frame, 2));
    }

    /// A call whose callee `a.b` becomes `a[(T = 1, "b")]` is printed anew
    /// around the author's object and arguments: its own `(`, `,` and `)`
    /// are Supercov's.
    fn record_reprinted_call(
        &mut self,
        call: &CallExpression<'a>,
        member: &StaticMemberExpression<'a>,
        site: &OptionalCallSiteRuntime,
    ) {
        let frame = &site.frame;
        let member_text = format!(
            "{}[({frame}=1,`{}`)]",
            if member.optional { "?." } else { "" },
            member.property.name,
        );
        // The marker first in the arguments, where an outer call whose
        // callee this call is puts its own before it (`a?.b?.()?.()`).
        let start = Self::arguments_start(call);
        // The member and the call's opening each in place of the author's
        // own (V8 begins a range at the call's `?.`). A site is an optional
        // call.
        self.edits
            .replace(member.object.span().end, member.span.end, &member_text);
        self.edits.replace(member.span.end, start, "?.(");
        self.markers.open(
            start,
            &format!(
                "...({frame}=2,{}.none){}",
                self.probe_file_v2,
                if call.arguments.is_empty() { "" } else { "," }
            ),
        );
        let mut from = start;
        for argument in &call.arguments {
            if from != start {
                self.edits.replace(from, argument.span().start, ",");
            }
            from = argument.span().end;
        }
        self.edits.replace(from, call.span.end, ")");
    }

    /// `...(T = value, file.none)`: runs only when the call goes ahead, before
    /// its own arguments, and spreads nothing.
    fn marker_spread(&self, frame: &str, value: usize) -> Argument<'a> {
        let none = Expression::from(
            self.ast.member_expression_static(
                Span::default(),
                self.identifier(&self.probe_file_v2),
                self.ast
                    .identifier_name(Span::default(), self.ast.ident("none")),
                false,
            ),
        );
        let marked = self.ast.expression_sequence(
            Span::default(),
            self.ast.vec_from_array([
                assign_temporary(self.ast, frame, numeric(self.ast, value)),
                none,
            ]),
        );
        Argument::SpreadElement(self.ast.alloc_spread_element(Span::default(), marked))
    }

    /// Supercov's sequence around the author's chain at `span`.
    fn record_root(&mut self, span: Span, site_keys: &[SpanKey]) {
        let sites = site_keys
            .iter()
            .map(|key| {
                self.sites
                    .get(key)
                    .expect("optional-call root must reference a known site")
                    .clone()
            })
            .collect::<Vec<_>>();
        // Supercov's sequence around the author's chain: in parentheses,
        // and each assignment in its own, as the copy prints a node of
        // Supercov's that holds the author's.
        let mut opened = String::from("(");
        sites.iter().for_each(|site| {
            opened.push_str(&format!("({}=0),", site.frame));
        });
        sites.iter().for_each(|site| {
            opened.push_str(&format!(
                "{}({},{},",
                self.optional_call_end_v2,
                self.probe_file_v2,
                crate::js_edits::number(site.first)
            ));
        });
        let mut closed = String::new();
        sites.iter().rev().for_each(|site| {
            closed.push_str(&format!(",{})", site.frame));
        });
        closed.push(')');
        self.root_edits.open(span.start, &opened);
        self.root_edits.close(span.start, span.end, &closed);
    }

    fn wrap_root(&mut self, expression: &mut Expression<'a>, site_keys: &[SpanKey]) {
        let sites = site_keys
            .iter()
            .map(|key| {
                self.sites
                    .get(key)
                    .expect("optional-call root must reference a known site")
                    .clone()
            })
            .collect::<Vec<_>>();
        self.scope_declarations
            .last_mut()
            .expect("optional-call root must be inside a program or function")
            .extend(sites.iter().map(|site| site.frame.clone()));

        // `optionalCallEndV2(file, first, chain, T)` reads T after the chain,
        // so it sees what that evaluation did.
        let original = expression.take_in(self.ast.allocator);
        let measured = sites.iter().rev().fold(original, |measured, site| {
            self.call(
                &self.optional_call_end_v2,
                self.ast.vec_from_array([
                    Argument::from(self.identifier(&self.probe_file_v2)),
                    Argument::from(numeric(self.ast, site.first)),
                    Argument::from(measured),
                    Argument::from(self.identifier(&site.frame)),
                ]),
            )
        });
        let mut sequence = self.ast.vec_with_capacity(sites.len() + 1);
        sequence.extend(
            sites
                .iter()
                .map(|site| assign_temporary(self.ast, &site.frame, numeric(self.ast, 0))),
        );
        sequence.push(measured);
        *expression = self.ast.expression_sequence(Span::default(), sequence);
    }
}

/// Reads where an optional call's text goes off the author's tree, before
/// the members' helpers wrap the objects in it.
struct OptionalCallRecorder<'t, 'a, 's>(&'t mut OptionalCallTransformer<'a, 's>);

impl<'a> Visit<'a> for OptionalCallRecorder<'_, 'a, '_> {
    fn visit_function(&mut self, function: &Function<'a>, flags: ScopeFlags) {
        if !self
            .0
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            walk::walk_function(self, function, flags);
        }
    }

    fn visit_arrow_function_expression(&mut self, function: &ArrowFunctionExpression<'a>) {
        if !self
            .0
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            walk::walk_arrow_function_expression(self, function);
        }
    }

    fn visit_with_statement(&mut self, _statement: &WithStatement<'a>) {}

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let Some(site) = self.0.sites.get(&span_key(call.span)).cloned() {
            self.0.record_call(call, &site);
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if let Some(site_keys) = self.0.roots.get(&span_key(expression.span())).cloned() {
            self.0.record_root(expression.span(), &site_keys);
        }
        walk::walk_expression(self, expression);
    }
}

impl<'a> VisitMut<'a> for OptionalCallTransformer<'a, '_> {
    fn visit_program(&mut self, program: &mut Program<'a>) {
        self.enter_scope(scope_top(
            &program.body,
            &program.directives,
            program.span.end,
            self.source,
        ));
        walk_mut::walk_program(self, program);
        self.leave_scope(&mut program.body);
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        self.enter_scope(scope_top(
            &body.statements,
            &body.directives,
            body.span.end - 1,
            self.source,
        ));
        walk_mut::walk_function_body(self, body);
        self.leave_scope(&mut body.statements);
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    fn visit_call_expression(&mut self, call: &mut CallExpression<'a>) {
        walk_mut::walk_call_expression(self, call);
        if let Some(site) = self.sites.get(&span_key(call.span)).cloned() {
            self.instrument_call(call, &site);
        }
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        let key = span_key(expression.span());
        walk_mut::walk_expression(self, expression);
        if let Some(site_keys) = self.roots.remove(&key) {
            self.wrap_root(expression, &site_keys);
        }
    }
}

/// Where a default's pending count and its two outcomes live in the file's V2
/// probe state: a slot of `pendingDefaults`, and two indices of `pointIds`.
struct DefaultSlot {
    slot: usize,
    default_point: usize,
    provided_point: usize,
}

struct DefaultTransformer<'a> {
    ast: AstBuilder<'a>,
    default_selected_v2: String,
    default_entered_v2: String,
    probe_file_v2: String,
    slots: HashMap<String, DefaultSlot>,
    parameter_targets: HashMap<SpanKey, DefaultTarget>,
    binding_targets: HashMap<SpanKey, DefaultTarget>,
    function_entries: Vec<Vec<Statement<'a>>>,
    declaration_entries: HashMap<SpanKey, Vec<Statement<'a>>>,
    active_declaration: Vec<SpanKey>,
    parameter_pattern_depth: usize,
    source_sensitive_functions: HashSet<SpanKey>,
    typescript: bool,
    source: &'a str,
    /// Where Supercov's statements go after the last of each open list's
    /// statements.
    tails: Vec<u32>,
    edits: crate::js_edits::Edits,
    entries_edits: crate::js_edits::Edits,
    blocks: crate::js_edits::Edits,
}

impl<'a> DefaultTransformer<'a> {
    /// The type a default names by its own syntax: a literal's primitive, or
    /// the type it is asserted to (`"utf8" as E`).
    ///
    /// Under `isolatedDeclarations` a parameter needs no annotation while its
    /// default is such an expression. Wrapped in a call it does, and h3 failed
    /// to compile with `TS9011`, an error `@ts-nocheck` does not silence. The
    /// annotation says what TypeScript inferred already.
    fn default_type(&self, value: &Expression<'a>) -> Option<oxc_ast::ast::TSType<'a>> {
        let span = Span::default();
        let mut value = value;
        while let Expression::ParenthesizedExpression(parenthesized) = value {
            value = &parenthesized.expression;
        }
        match value {
            // `'x' as const` is the literal's own type, which no keyword names.
            Expression::TSAsExpression(asserted) => {
                (!asserted.type_annotation.is_const_type_reference())
                    .then(|| asserted.type_annotation.clone_in(self.ast.allocator))
            }
            Expression::TSTypeAssertion(asserted) => {
                (!asserted.type_annotation.is_const_type_reference())
                    .then(|| asserted.type_annotation.clone_in(self.ast.allocator))
            }
            Expression::BooleanLiteral(_) => Some(self.ast.ts_type_boolean_keyword(span)),
            Expression::NumericLiteral(_) => Some(self.ast.ts_type_number_keyword(span)),
            Expression::BigIntLiteral(_) => Some(self.ast.ts_type_big_int_keyword(span)),
            Expression::StringLiteral(_) => Some(self.ast.ts_type_string_keyword(span)),
            Expression::TemplateLiteral(template) if template.expressions.is_empty() => {
                Some(self.ast.ts_type_string_keyword(span))
            }
            Expression::UnaryExpression(unary)
                if unary.operator == UnaryOperator::UnaryNegation
                    && matches!(unary.argument, Expression::NumericLiteral(_)) =>
            {
                Some(self.ast.ts_type_number_keyword(span))
            }
            _ => None,
        }
    }

    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn string_argument(&self, value: &str) -> Argument<'a> {
        Argument::from(self.ast.expression_string_literal(
            Span::default(),
            self.ast.str(value),
            None,
        ))
    }

    fn index_argument(&self, index: usize) -> Argument<'a> {
        Argument::from(self.ast.expression_numeric_literal(
            Span::default(),
            index as f64,
            None,
            NumberBase::Decimal,
        ))
    }

    fn slot(&self, target: &DefaultTarget) -> &DefaultSlot {
        self.slots
            .get(&target.default_id)
            .expect("every default target has a V2 slot")
    }

    /// `defaultSelectedV2(file, slot, value[, name])`: the default counts
    /// itself after its value evaluates, so a default that throws leaves no
    /// count behind.
    fn selected(&self, value: Expression<'a>, target: &DefaultTarget) -> Expression<'a> {
        let mut arguments = self.ast.vec_from_array([
            Argument::from(self.identifier(&self.probe_file_v2)),
            self.index_argument(self.slot(target).slot),
            Argument::from(value),
        ]);
        if let Some(name) = &target.inferred_name {
            arguments.push(self.string_argument(name));
        }
        self.ast.expression_call(
            Span::default(),
            self.identifier(&self.default_selected_v2),
            NONE,
            arguments,
            false,
        )
    }

    /// A statement of Supercov's as the copy prints it.
    fn printed_entry(&mut self, entry: &Statement<'a>) -> String {
        crate::js_copy::print_statement(entry)
    }

    /// The entries at the top of a function's body.
    fn record_function_entries(&mut self, body: &FunctionBody<'a>, entries: &[Statement<'a>]) {
        if entries.is_empty() {
            return;
        }
        let (at, after) = scope_top(
            &body.statements,
            &body.directives,
            body.span.end - 1,
            self.source,
        );
        if let Some(end) = after {
            self.entries_edits.terminate(end);
        }
        entries.iter().for_each(|entry| {
            let text = self.printed_entry(entry);
            self.entries_edits.statement(at, text);
        });
    }

    /// `selected` around the author's value at `span`.
    fn record_selected(&mut self, span: Span, target: &DefaultTarget) {
        let slot = self.slot(target).slot;
        self.edits.open(
            span.start,
            &format!(
                "{}({},{},",
                self.default_selected_v2,
                self.probe_file_v2,
                crate::js_edits::number(slot)
            ),
        );
        let close = match &target.inferred_name {
            Some(name) => format!(",`{name}`)"),
            None => ")".to_owned(),
        };
        self.edits.close(span.start, span.end, &close);
    }

    /// `defaultEnteredV2(file, slot, defaultPoint, providedPoint)`, once the
    /// parameters or the declaration are bound.
    fn entered(&self, target: &DefaultTarget) -> Statement<'a> {
        let slot = self.slot(target);
        self.ast.statement_expression(
            Span::default(),
            self.ast.expression_call(
                Span::default(),
                self.identifier(&self.default_entered_v2),
                NONE,
                self.ast.vec_from_array([
                    Argument::from(self.identifier(&self.probe_file_v2)),
                    self.index_argument(slot.slot),
                    self.index_argument(slot.default_point),
                    self.index_argument(slot.provided_point),
                ]),
                false,
            ),
        )
    }

    fn push_entry(&mut self, target: &DefaultTarget) {
        let entry = self.entered(target);
        if self.parameter_pattern_depth > 0 {
            self.function_entries
                .last_mut()
                .expect("parameter default must belong to a function")
                .push(entry);
        } else {
            let declaration = *self
                .active_declaration
                .last()
                .expect("binding default must belong to a declaration");
            self.declaration_entries
                .entry(declaration)
                .or_default()
                .push(entry);
        }
    }

    /// `entries` is never empty: a declaration has entries only once one is
    /// pushed.
    fn prepend_entries(&mut self, body: &mut Statement<'a>, entries: Vec<Statement<'a>>) {
        let texts = entries
            .iter()
            .map(|entry| self.printed_entry(entry))
            .collect::<Vec<_>>();
        if let Statement::BlockStatement(block) = &*body {
            let at = block
                .body
                .iter()
                .find(|statement| !crate::js_edits::is_supercovs(statement.span()))
                .map_or(block.span.end - 1, crate::js_edits::statement_start);
            texts.into_iter().for_each(|text| {
                self.entries_edits.statement(at, text);
            });
        } else {
            // The author's `;`: the statement probe made a block of any
            // other body.
            let span = body.span();
            self.blocks
                .open(crate::js_edits::statement_start(body), "{");
            texts.into_iter().for_each(|text| {
                self.entries_edits
                    .statement(crate::js_edits::statement_start(body), text);
            });
            self.blocks
                .close(crate::js_edits::statement_start(body), span.end, "}");
        }
        if let Statement::BlockStatement(block) = body {
            entries
                .into_iter()
                .enumerate()
                .for_each(|(index, entry)| block.body.insert(index, entry));
            return;
        }
        let span = body.span();
        let original = body.take_in(self.ast.allocator);
        let mut statements = self.ast.vec_with_capacity(entries.len() + 1);
        statements.extend(entries);
        statements.push(original);
        *body = self.ast.statement_block(span, statements);
    }

    fn variable_span(statement: &Statement<'a>) -> Option<SpanKey> {
        match statement {
            Statement::VariableDeclaration(declaration) => Some(span_key(declaration.span)),
            Statement::ExportNamedDeclaration(export) => match &export.declaration {
                Some(Declaration::VariableDeclaration(declaration)) => {
                    Some(span_key(declaration.span))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn loop_declaration_span(left: &ForStatementLeft<'a>) -> Option<SpanKey> {
        match left {
            ForStatementLeft::VariableDeclaration(declaration) => Some(span_key(declaration.span)),
            _ => None,
        }
    }
}

impl<'a> VisitMut<'a> for DefaultTransformer<'a> {
    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let original = statements.take_in(self.ast.allocator);
        // Where an entry after each statement goes: before the author's next
        // statement, or after the list's last.
        let tail = self.tails.last().copied().unwrap_or(0);
        let mut next = tail;
        let mut following = vec![0; original.len()];
        for (index, statement) in original.iter().enumerate().rev() {
            following[index] = next;
            if !crate::js_edits::is_supercovs(statement.span()) {
                next = crate::js_edits::statement_start(statement);
            }
        }
        let mut instrumented = self.ast.vec_with_capacity(original.len() * 2);
        for (index, mut statement) in original.into_iter().enumerate() {
            let declaration = Self::variable_span(&statement);
            self.visit_statement(&mut statement);
            if let Some(declaration) = declaration
                && let Some(entries) = self.declaration_entries.remove(&declaration)
            {
                if crate::js_edits::unterminated(&statement, self.source) {
                    self.entries_edits.terminate(statement.span().end);
                }
                let texts = entries
                    .iter()
                    .map(|entry| self.printed_entry(entry))
                    .collect::<Vec<_>>();
                texts.into_iter().for_each(|text| {
                    self.entries_edits.statement(following[index], text);
                });
                instrumented.push(statement);
                instrumented.extend(entries);
            } else {
                instrumented.push(statement);
            }
        }
        *statements = instrumented;
    }

    fn visit_program(&mut self, program: &mut Program<'a>) {
        self.tails.push(program.span.end);
        walk_mut::walk_program(self, program);
        self.tails.pop();
    }

    fn visit_block_statement(&mut self, block: &mut oxc_ast::ast::BlockStatement<'a>) {
        self.tails.push(block.span.end.saturating_sub(1));
        walk_mut::walk_block_statement(self, block);
        self.tails.pop();
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        self.tails.push(body.span.end.saturating_sub(1));
        walk_mut::walk_function_body(self, body);
        self.tails.pop();
    }

    fn visit_static_block(&mut self, block: &mut oxc_ast::ast::StaticBlock<'a>) {
        self.tails.push(block.span.end.saturating_sub(1));
        walk_mut::walk_static_block(self, block);
        self.tails.pop();
    }

    fn visit_switch_case(&mut self, case: &mut oxc_ast::ast::SwitchCase<'a>) {
        self.tails.push(case.span.end);
        walk_mut::walk_switch_case(self, case);
        self.tails.pop();
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        self.function_entries.push(Vec::new());
        walk_mut::walk_function(self, function, flags);
        let entries = self
            .function_entries
            .pop()
            .expect("default function-entry stack must remain balanced");
        if let Some(body) = &mut function.body {
            self.record_function_entries(body, &entries);
            for (index, entry) in entries.into_iter().enumerate() {
                body.statements.insert(index, entry);
            }
        }
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        self.function_entries.push(Vec::new());
        walk_mut::walk_arrow_function_expression(self, function);
        let entries = self
            .function_entries
            .pop()
            .expect("default arrow-entry stack must remain balanced");
        self.record_function_entries(&function.body, &entries);
        for (index, entry) in entries.into_iter().enumerate() {
            function.body.statements.insert(index, entry);
        }
    }

    fn visit_formal_parameter(&mut self, parameter: &mut FormalParameter<'a>) {
        let outer = self.parameter_targets.remove(&span_key(parameter.span));
        if let Some(target) = &outer {
            let entry = self.entered(target);
            self.function_entries
                .last_mut()
                .expect("formal parameter must belong to a function")
                .push(entry);
        }
        self.visit_decorators(&mut parameter.decorators);
        self.parameter_pattern_depth += 1;
        self.visit_binding_pattern(&mut parameter.pattern);
        self.parameter_pattern_depth -= 1;
        if let Some(annotation) = &mut parameter.type_annotation {
            self.visit_ts_type_annotation(annotation);
        }
        if let Some(initializer) = &mut parameter.initializer {
            if self.typescript
                && outer.is_some()
                && parameter.type_annotation.is_none()
                && matches!(parameter.pattern, BindingPattern::BindingIdentifier(_))
            {
                let named = self.default_type(initializer);
                if let Some(named) = named {
                    let annotation = self.ast.alloc_ts_type_annotation(Span::default(), named);
                    // After the name, before the default.
                    self.edits.close(
                        parameter.pattern.span().start,
                        parameter.pattern.span().end,
                        &crate::js_copy::print_type_annotation(&annotation),
                    );
                    parameter.type_annotation = Some(annotation);
                }
            }
            self.visit_expression(initializer);
            if let Some(target) = outer {
                let span = authored_span(initializer).expect("a default's value is the author's");
                self.record_selected(span, &target);
                let value = initializer.take_in(self.ast.allocator);
                **initializer = self.selected(value, &target);
            }
        }
    }

    fn visit_assignment_pattern(&mut self, assignment: &mut AssignmentPattern<'a>) {
        let target = if self.parameter_pattern_depth > 0 {
            self.parameter_targets.remove(&span_key(assignment.span))
        } else {
            self.binding_targets.remove(&span_key(assignment.span))
        };
        if let Some(target) = &target {
            self.push_entry(target);
        }
        walk_mut::walk_assignment_pattern(self, assignment);
        if let Some(target) = target {
            let span = authored_span(&assignment.right).expect("a default's value is the author's");
            self.record_selected(span, &target);
            let value = assignment.right.take_in(self.ast.allocator);
            assignment.right = self.selected(value, &target);
        }
    }

    fn visit_variable_declaration(&mut self, declaration: &mut VariableDeclaration<'a>) {
        self.active_declaration.push(span_key(declaration.span));
        walk_mut::walk_variable_declaration(self, declaration);
        self.active_declaration
            .pop()
            .expect("default declaration stack must remain balanced");
    }

    fn visit_for_in_statement(&mut self, statement: &mut ForInStatement<'a>) {
        let declaration = Self::loop_declaration_span(&statement.left);
        walk_mut::walk_for_in_statement(self, statement);
        if let Some(declaration) = declaration
            && let Some(entries) = self.declaration_entries.remove(&declaration)
        {
            self.prepend_entries(&mut statement.body, entries);
        }
    }

    fn visit_for_of_statement(&mut self, statement: &mut ForOfStatement<'a>) {
        let declaration = Self::loop_declaration_span(&statement.left);
        walk_mut::walk_for_of_statement(self, statement);
        if let Some(declaration) = declaration
            && let Some(entries) = self.declaration_entries.remove(&declaration)
        {
            self.prepend_entries(&mut statement.body, entries);
        }
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}
}

/// The statement under its labels: a label stays on the construct it names,
/// so what Supercov wraps around one goes outside its labels.
fn unlabelled<'a, 'b>(statement: &'b mut Statement<'a>) -> &'b mut Statement<'a> {
    match statement {
        Statement::LabeledStatement(node) => unlabelled(&mut node.body),
        other => other,
    }
}

/// What an instrumented `try` or loop is wrapped in, once walked.
enum Wrap<'a> {
    /// The flag's reset, and the `finally` the `try` gains, if it had none.
    Try(Statement<'a>, Option<(Span, String)>),
    Loop([Statement<'a>; 2]),
}

/// A try's success and catch outcomes, and a loop's zero-iteration and
/// entered outcomes, are two V2 points from the index each target maps to. A
/// flag of the site's own is set once the second outcome fires: the frame
/// and the call per iteration before cost every enumeration loop.
struct ExtendedTransformer<'a, 's> {
    ast: AstBuilder<'a>,
    coverage_hit_v2: String,
    typescript: bool,
    try_targets: HashMap<SpanKey, usize>,
    loop_targets: HashMap<SpanKey, usize>,
    names: CandidateNames<'s>,
    scope_declarations: Vec<Vec<String>>,
    source_sensitive_functions: HashSet<SpanKey>,
    source: &'s str,
    scope_tops: Vec<(u32, Option<u32>)>,
    temporaries: crate::js_edits::Edits,
    entries: crate::js_edits::Edits,
    blocks: crate::js_edits::Edits,
    wraps: crate::js_edits::Edits,
    /// Where the author's statement before the one being visited ends
    /// without its `;`.
    previous_unterminated: Option<u32>,
    /// Where V8 ends its range of what runs after a statement of the list
    /// being visited, without Supercov: past the `}` of a braced body, before
    /// the `}` of a function's. None where that is not known (a switch's
    /// case, a labelled statement, a static block, the program's top).
    continuation_ends: Vec<Option<u32>>,
    /// Where each block that is a statement of a list starts: V8 gives such
    /// a block no range, and what runs after a statement in it runs on past
    /// its `}`.
    bare_blocks: HashSet<u32>,
    /// For each loop wrapped in a `try` (`wrap_loop`), where it ends and where
    /// V8's range of what runs after it ends without Supercov. The `try`'s
    /// block ends that range in the copy: a reader of V8's coverage of the
    /// copy places it as V8 would have without Supercov.
    continued: Vec<(u32, u32)>,
}

impl<'a> ExtendedTransformer<'a, '_> {
    /// A statement of Supercov's as the copy prints it.
    fn printed(&mut self, statement: &Statement<'a>) -> String {
        crate::js_copy::print_statement(statement)
    }

    /// `entry` at the top of a block, or a block made of `body` around it.
    fn record_prepend(&mut self, body: &Statement<'a>, entry: &Statement<'a>) {
        let text = self.printed(entry);
        if let Statement::BlockStatement(block) = body {
            let at = block
                .body
                .iter()
                .find(|statement| !crate::js_edits::is_supercovs(statement.span()))
                .map_or(block.span.end - 1, crate::js_edits::statement_start);
            self.entries.statement(at, text);
        } else {
            // The author's `;`: the statement probe made a block of any
            // other body.
            let start = crate::js_edits::statement_start(body);
            let end = body.span().end;
            self.blocks.open(start, "{");
            self.entries.statement(start, text);
            self.blocks.close(start, end, "}");
        }
    }

    /// `entry` at the top of a block of the author's.
    fn record_block_top(
        &mut self,
        block: &oxc_ast::ast::BlockStatement<'a>,
        entry: &Statement<'a>,
    ) {
        let text = self.printed(entry);
        let at = block
            .body
            .iter()
            .find(|statement| !crate::js_edits::is_supercovs(statement.span()))
            .map_or(block.span.end - 1, crate::js_edits::statement_start);
        self.entries.statement(at, text);
    }
    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn enter_scope(&mut self, top: (u32, Option<u32>)) {
        self.scope_declarations.push(Vec::new());
        self.scope_tops.push(top);
    }

    fn leave_scope(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let names = self
            .scope_declarations
            .pop()
            .expect("extended scope stack must remain balanced");
        let (at, after) = self
            .scope_tops
            .pop()
            .expect("extended scope stack must remain balanced");
        if names.is_empty() {
            return;
        }
        if let Some(end) = after {
            self.temporaries.terminate(end);
        }
        self.temporaries
            .statement(at, temporaries_text(&names, self.typescript));
        statements.insert(0, probe_temporaries(self.ast, names, self.typescript));
    }

    fn scratch(&mut self, base: &str) -> String {
        let name = self.names.allocate(base);
        self.scope_declarations
            .last_mut()
            .expect("extended branch must be inside a program or function")
            .push(name.clone());
        name
    }

    fn prepend(body: &mut Statement<'a>, entry: Statement<'a>, ast: AstBuilder<'a>) {
        if let Statement::BlockStatement(block) = body {
            block.body.insert(0, entry);
            return;
        }
        let span = body.span();
        let original = body.take_in(ast.allocator);
        *body = ast.statement_block(span, ast.vec_from_array([entry, original]));
    }

    /// Behind a flag that records once, so never a repeat.
    fn hit(&self, index: usize) -> Expression<'a> {
        probe_v2_call(self.ast, &self.coverage_hit_v2, index)
    }

    /// `T = 0;`
    fn reset(&self, flag: &str) -> Statement<'a> {
        self.ast.statement_expression(
            Span::default(),
            assign_temporary(self.ast, flag, numeric(self.ast, 0)),
        )
    }

    /// `T || (T = 1, hit);` -- recorded the first time only.
    fn first_time(&self, flag: &str, index: usize) -> Statement<'a> {
        let record = self.ast.expression_sequence(
            Span::default(),
            self.ast.vec_from_array([
                assign_temporary(self.ast, flag, numeric(self.ast, 1)),
                self.hit(index),
            ]),
        );
        self.ast.statement_expression(
            Span::default(),
            self.ast.expression_logical(
                Span::default(),
                self.identifier(flag),
                LogicalOperator::Or,
                record,
            ),
        )
    }

    /// `T || hit;` -- the other outcome, when the first never fired.
    fn otherwise(&self, flag: &str, index: usize) -> Statement<'a> {
        self.ast.statement_expression(
            Span::default(),
            self.ast.expression_logical(
                Span::default(),
                self.identifier(flag),
                LogicalOperator::Or,
                self.hit(index),
            ),
        )
    }

    /// Records a `try`'s outcomes in its catch and finally; the statement
    /// that resets its flag, for the block around the construct, which takes
    /// `span`, the construct's with its labels.
    fn instrument_try(
        &mut self,
        node: &mut TryStatement<'a>,
        span: Span,
        first: usize,
    ) -> (Statement<'a>, Option<(Span, String)>) {
        let mut added_finally = None;
        let flag = self.scratch("_scTry");
        let reset = self.reset(&flag);
        // Recorded the moment the catch starts, not when the construct is
        // left: `process.exit()` in a catch skips the `finally`.
        let caught = self.first_time(&flag, first + 1);
        let handler = node
            .handler
            .as_ref()
            .expect("try coverage requires a catch handler");
        self.record_block_top(&handler.body, &caught);
        node.handler
            .as_mut()
            .expect("try coverage requires a catch handler")
            .body
            .body
            .insert(0, caught);
        let end = self.otherwise(&flag, first);
        if let Some(finalizer) = &node.finalizer {
            self.record_block_top(finalizer, &end);
        } else {
            let block = self.ast.statement_block(
                Span::default(),
                self.ast.vec1(end.clone_in(self.ast.allocator)),
            );
            let text = self.printed(&block);
            // Recorded once the block around the `try` is: inside it.
            added_finally = Some((node.span, text));
        }
        if let Some(finalizer) = &mut node.finalizer {
            finalizer.body.insert(0, end);
        } else {
            // Its braces map to the statement's last character: to its start
            // they would take that mapping from the `try`, and unmapped the
            // `try` would end nowhere.
            node.finalizer = Some(
                self.ast
                    .alloc_block_statement(Span::new(span.end - 1, span.end), self.ast.vec1(end)),
            );
        }
        (reset, added_finally)
    }

    /// Records an enumeration loop's entry in its body; the statements that
    /// reset its flag and record the loop's end, for the block around it.
    fn instrument_loop(&mut self, body: &mut Statement<'a>, first: usize) -> [Statement<'a>; 2] {
        let flag = self.scratch("_scLoop");
        let reset = self.reset(&flag);
        let entered = self.first_time(&flag, first + 1);
        self.record_prepend(body, &entered);
        Self::prepend(body, entered, self.ast);
        [reset, self.otherwise(&flag, first)]
    }

    /// The block a `try` is wrapped in: its flag reset, then the construct.
    fn wrap_try(
        &mut self,
        statement: &mut Statement<'a>,
        span: Span,
        reset: Statement<'a>,
        added_finally: Option<(Span, String)>,
    ) {
        let text = self.printed(&reset);
        let start = crate::js_edits::statement_start(statement);
        self.wraps.open(start, "{");
        self.wraps.statement(start, text);
        self.wraps.close(start, span.end, "}");
        if let Some((node, text)) = added_finally {
            self.wraps.close_statement_with(node.end, node.start, text);
            self.wraps.close(node.start, node.end, "finally");
        }
        let original = statement.take_in(self.ast.allocator);
        *statement = self
            .ast
            .statement_block(span, self.ast.vec_from_array([reset, original]));
    }

    /// The block a loop is wrapped in: its flag reset, then the loop in a
    /// `try` whose `finally` records its end.
    fn wrap_loop(
        &mut self,
        statement: &mut Statement<'a>,
        span: Span,
        [reset, end]: [Statement<'a>; 2],
    ) {
        let reset_text = self.printed(&reset);
        let block = self.ast.statement_block(
            Span::default(),
            self.ast.vec1(end.clone_in(self.ast.allocator)),
        );
        let finally_text = self.printed(&block);
        let start = crate::js_edits::statement_start(statement);
        self.wraps.open(start, "{");
        self.wraps.statement(start, reset_text);
        self.wraps.open(start, "try{");
        // Outermost first: the block around both, the `finally`'s block, the
        // keyword, the `try`'s block.
        self.wraps.close(start, span.end, "}");
        self.wraps
            .close_statement_with(span.end, start, finally_text);
        self.wraps.close(start, span.end, "finally");
        self.wraps.close(start, span.end, "}");
        let original = statement.take_in(self.ast.allocator);
        // Only the outer block takes the loop's span: the `try` inside it
        // mapped to the same start would take that mapping from the loop.
        let wrapped = self.ast.statement_try(
            Span::default(),
            self.ast
                .block_statement(Span::default(), self.ast.vec1(original)),
            None::<oxc_allocator::Box<'a, CatchClause<'a>>>,
            Some(
                self.ast
                    .block_statement(Span::default(), self.ast.vec1(end)),
            ),
        );
        *statement = self
            .ast
            .statement_block(span, self.ast.vec_from_array([reset, wrapped]));
    }
}

impl<'a> VisitMut<'a> for ExtendedTransformer<'a, '_> {
    fn visit_program(&mut self, program: &mut Program<'a>) {
        self.enter_scope(scope_top(
            &program.body,
            &program.directives,
            program.span.end,
            self.source,
        ));
        self.continuation_ends.push(None);
        walk_mut::walk_program(self, program);
        self.continuation_ends.pop();
        self.leave_scope(&mut program.body);
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        self.enter_scope(scope_top(
            &body.statements,
            &body.directives,
            body.span.end - 1,
            self.source,
        ));
        self.continuation_ends.push(Some(body.span.end - 1));
        walk_mut::walk_function_body(self, body);
        self.continuation_ends.pop();
        self.leave_scope(&mut body.statements);
    }

    fn visit_block_statement(&mut self, block: &mut BlockStatement<'a>) {
        let bare = self.bare_blocks.contains(&block.span.start);
        if !bare {
            // A block Supercov made of a body (an unbraced loop's) is not
            // the author's, and does not start with the author's `{`: what V8
            // ends there without it is not known.
            let authors = self.source.as_bytes()[block.span.start as usize] == b'{';
            self.continuation_ends
                .push(authors.then_some(block.span.end));
        }
        walk_mut::walk_block_statement(self, block);
        if !bare {
            self.continuation_ends.pop();
        }
    }

    fn visit_switch_case(&mut self, case: &mut SwitchCase<'a>) {
        self.continuation_ends.push(None);
        walk_mut::walk_switch_case(self, case);
        self.continuation_ends.pop();
    }

    fn visit_static_block(&mut self, block: &mut StaticBlock<'a>) {
        self.continuation_ends.push(None);
        walk_mut::walk_static_block(self, block);
        self.continuation_ends.pop();
    }

    fn visit_labeled_statement(&mut self, statement: &mut LabeledStatement<'a>) {
        if let Statement::BlockStatement(block) = &statement.body {
            self.bare_blocks.insert(block.span.start);
        }
        self.continuation_ends.push(None);
        walk_mut::walk_labeled_statement(self, statement);
        self.continuation_ends.pop();
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let mut previous = None;
        for statement in statements.iter_mut() {
            let authors = !crate::js_edits::is_supercovs(statement.span());
            let unterminated = authors && crate::js_edits::unterminated(statement, self.source);
            let end = statement.span().end;
            self.previous_unterminated = previous;
            if let Statement::BlockStatement(block) = statement {
                self.bare_blocks.insert(block.span.start);
            }
            self.visit_statement(statement);
            if authors {
                previous = unterminated.then_some(end);
            }
        }
        self.previous_unterminated = None;
    }

    fn visit_statement(&mut self, statement: &mut Statement<'a>) {
        // The author's statement before, where it leaves out its `;`: the
        // block a wrap makes of this one needs it.
        let previous = self.previous_unterminated.take();
        // What Supercov adds around the statement takes its span (see
        // `wrap_bare`), so its braces map to the statement's own ends. The
        // construct is instrumented as it is found, before the walk below
        // could find it again under its labels; the probes it gains are
        // statements of their own the walk passes over.
        let span = statement.span();
        let wrap = match unlabelled(statement) {
            Statement::TryStatement(node) => {
                self.try_targets.remove(&span_key(node.span)).map(|first| {
                    let (reset, added_finally) = self.instrument_try(node, span, first);
                    Wrap::Try(reset, added_finally)
                })
            }
            Statement::ForInStatement(node) => self
                .loop_targets
                .remove(&span_key(node.span))
                .map(|first| Wrap::Loop(self.instrument_loop(&mut node.body, first))),
            Statement::ForOfStatement(node) => self
                .loop_targets
                .remove(&span_key(node.span))
                .map(|first| Wrap::Loop(self.instrument_loop(&mut node.body, first))),
            _ => None,
        };
        if wrap.is_some()
            && let Some(end) = previous
        {
            self.wraps.terminate(end);
        }
        walk_mut::walk_statement(self, statement);
        match wrap {
            Some(Wrap::Try(reset, added_finally)) => {
                self.wrap_try(statement, span, reset, added_finally);
            }
            Some(Wrap::Loop(statements)) => {
                // Where V8's range after the loop ends is known: an unbraced
                // body's loop sits in the block Supercov made of it, where it
                // is not.
                if let Some(after) = self.continuation_ends.last().copied().flatten() {
                    self.continued.push((span.end, after));
                }
                self.wrap_loop(statement, span, statements);
            }
            None => {}
        }
    }
}

/// A tree of selections used for its value, its leaves numbered in the order
/// they are evaluated.
enum SelectionShape {
    Leaf(usize),
    Selection {
        first: usize,
        kind: usize,
        left: Box<SelectionShape>,
        right: Box<SelectionShape>,
    },
}

impl SelectionShape {
    fn leftmost(&self) -> usize {
        match self {
            Self::Leaf(leaf) => *leaf,
            Self::Selection { left, .. } => left.leftmost(),
        }
    }

    /// The leaves whose value can be this subtree's when that value is
    /// truthy, or when it is not, each with the points it hits on its way up
    /// through the subtree: what `selectPathV2` records for the leaf's steps
    /// below the subtree's parent. A left side decides only by cutting its
    /// selection short, which `||` does on a truthy value, `&&` on a falsy
    /// one, and `??` on any that is not nullish.
    fn deciders(&self, truthy: bool, nullish: bool) -> Vec<(usize, Vec<usize>)> {
        match self {
            Self::Leaf(leaf) => vec![(*leaf, Vec::new())],
            Self::Selection {
                first,
                kind,
                left,
                right,
            } => {
                let mut deciders = Vec::new();
                let short = match kind {
                    0 => truthy,
                    1 => !truthy,
                    _ => !nullish,
                };
                // A side's deciders are never empty: a leaf decides itself.
                if short {
                    deciders.extend(left.deciders(truthy, nullish).into_iter().map(
                        |(leaf, mut hits)| {
                            hits.push(first + usize::from(truthy));
                            (leaf, hits)
                        },
                    ));
                }
                deciders.extend(right.deciders(truthy, nullish).into_iter().map(
                    |(leaf, mut hits)| {
                        hits.push(first + 2 + usize::from(truthy));
                        (leaf, hits)
                    },
                ));
                deciders
            }
        }
    }

    /// For each leaf but the first, the leaves that can have been evaluated
    /// just before it, with what each decided by then. Evaluation reaches the
    /// right side of a selection when its left side did not cut it short:
    /// truthy for `&&`, falsy for `||`, and nullish, so falsy, for `??`.
    fn before(&self, before: &mut Vec<Vec<(usize, Vec<usize>)>>) {
        let Self::Selection {
            kind, left, right, ..
        } = self
        else {
            return;
        };
        before[right.leftmost()] = left.deciders(*kind == 1, *kind == 2);
        left.before(before);
        right.before(before);
    }
}

type SelectionTable = (Vec<Vec<usize>>, Vec<Vec<Vec<usize>>>);

/// A tree whose leaves are named: the helper that records its value, the
/// selection or the table entry it records for, and the tree's frame.
struct SelectionSite {
    helper: String,
    index: usize,
    frame: String,
}

struct LogicalValueTransformer<'a, 's> {
    ast: AstBuilder<'a>,
    select_short_v2: String,
    select_right_v2: String,
    select_named_right_v2: String,
    select_assign_end_v2: String,
    select_path_v2: String,
    select_end2_v2: String,
    select_end_v2: String,
    select_next_v2: String,
    coverage_hit_v2: String,
    probe_file_v2: String,
    typescript: bool,
    names: CandidateNames<'s>,
    scope_declarations: Vec<Vec<String>>,
    /// Inside a parameter default or a class member's initializer, where no
    /// function body can declare a tree's frame: a parameter list cannot see
    /// its function's body, and an initializer's enclosing scope is shared by
    /// every instance being constructed.
    frameless: usize,
    /// For each tree with more than two leaves, the runtime's table: the
    /// steps of each leaf, and for each leaf the points each leaf that can
    /// come before it has decided by then, where more than one can.
    trees: Vec<SelectionTable>,
    /// The statement being visited is a `const` declaration in a list of
    /// statements, where another can follow it.
    aliasing: bool,
    /// What records the values of the trees the declaration just visited
    /// keeps as its initializers, to go after it.
    after_declaration: Vec<Expression<'a>>,
    /// A selection's four outcomes -- short falsy, short truthy, right falsy,
    /// right truthy -- are consecutive V2 points from this index.
    logical_targets: HashMap<SpanKey, usize>,
    /// The same four points for `||=`, `&&=` and `??=`.
    assignment_targets: HashMap<SpanKey, usize>,
    source_sensitive_functions: HashSet<SpanKey>,
    source: &'a str,
    /// The text of the selections' records, and of their temporaries'
    /// declarations, which go first in their body.
    edits: crate::js_edits::Edits,
    temporaries: crate::js_edits::Edits,
    /// The text of `after_declaration`, and where it goes before the next
    /// statement: inserted after that statement's probe was.
    after_declaration_text: Vec<String>,
    after_declarations: crate::js_edits::Edits,
    /// The expression of the arrow whose body is about to be walked, where
    /// the function probe made `{probe;return expression;}` of it.
    arrow_body: Option<Span>,
    /// The selections' `let` that goes first in each function of Supercov's
    /// a decision runs its expression in.
    frame_temporaries: HashMap<SpanKey, String>,
    /// As the decisions' `wrappers` and `bound`.
    wrappers: crate::js_edits::Wrappers,
    bound: u32,
}

/// Where a body's temporaries go that is a block Supercov made: the function
/// probe's of an arrow's expression, or a decision's frame around one.
#[derive(Clone, Copy)]
enum MadeBody {
    Arrow(Span),
    Frame(Span),
}

impl<'a> LogicalValueTransformer<'a, '_> {
    /// Whether `instrument_assignment` takes the place of the item.
    fn assigned(&self, item: Option<&Expression<'a>>) -> bool {
        matches!(item, Some(Expression::AssignmentExpression(assignment))
            if self.assignment_targets.contains_key(&span_key(assignment.span)))
    }

    /// The text `leave_scope` puts first in a body: before the decisions'
    /// temporaries there, inside a block or a frame Supercov made of it.
    fn record_temporaries(
        &mut self,
        names: &[String],
        statements: &oxc_allocator::Vec<'a, Statement<'a>>,
        directives: &[oxc_ast::ast::Directive<'a>],
        end: u32,
        frame: Option<MadeBody>,
    ) {
        let typed = if self.typescript { ":any" } else { "" };
        let mut text = String::from("let ");
        names.iter().enumerate().for_each(|(index, name)| {
            if index > 0 {
                text.push(',');
            }
            text.push_str(name);
            text.push_str(typed);
        });
        text.push(';');
        match frame {
            Some(MadeBody::Arrow(span)) => {
                self.temporaries.statement(span.start, text);
                return;
            }
            Some(MadeBody::Frame(span)) => {
                self.frame_temporaries.insert(span_key(span), text);
                return;
            }
            None => {}
        }
        if let Some(directive) = crate::js_edits::directives_end(directives, self.source) {
            self.temporaries.terminate(directive);
        }
        let at = statements
            .iter()
            .find_map(authored_statement)
            .map_or(end, crate::js_edits::statement_start);
        self.temporaries.statement(at, text);
    }

    /// Where the author's text of a selection's operand is, before or after
    /// an earlier transformer wrapped it: outside what wrapped it, inside
    /// whatever is around the author's own expression.
    fn record_operand(&mut self, operand: &Expression<'a>, open: &str, close: &str) {
        let slot = crate::js_edits::is_supercovs(operand.span());
        // A wrapper of an earlier transformer's holds the author's operand.
        let span = authored_span(operand).expect("a selection's operand is the author's");
        let end = if slot {
            self.wrappers.extent(span.start, span.end, self.bound)
        } else {
            span.end
        };
        self.edits.wrap(span.start, end, open, close, slot);
    }

    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn assignment_target(&self, name: &str) -> AssignmentTarget<'a> {
        AssignmentTarget::from(
            self.ast
                .simple_assignment_target_assignment_target_identifier(
                    Span::default(),
                    self.ast.ident(name),
                ),
        )
    }

    fn call(&self, name: &str, arguments: oxc_allocator::Vec<'a, Argument<'a>>) -> Expression<'a> {
        self.ast.expression_call(
            Span::default(),
            self.identifier(name),
            NONE,
            arguments,
            false,
        )
    }

    fn string_argument(&self, value: &str) -> Argument<'a> {
        Argument::from(self.ast.expression_string_literal(
            Span::default(),
            self.ast.str(value),
            None,
        ))
    }

    fn enter_scope(&mut self) {
        self.scope_declarations.push(Vec::new());
    }

    fn leave_scope(
        &mut self,
        statements: &mut oxc_allocator::Vec<'a, Statement<'a>>,
        directives: &[oxc_ast::ast::Directive<'a>],
        end: u32,
        frame: Option<MadeBody>,
    ) {
        let names = self
            .scope_declarations
            .pop()
            .expect("logical-value scope stack must remain balanced");
        if names.is_empty() {
            return;
        }
        self.record_temporaries(&names, statements, directives, end, frame);
        statements.insert(0, probe_temporaries(self.ast, names, self.typescript));
    }

    fn scratch(&mut self, base: &str) -> String {
        let name = self.names.allocate(base);
        self.scope_declarations
            .last_mut()
            .expect("logical expression must be inside a program or function")
            .push(name.clone());
        name
    }

    fn helper(&self, name: &str, arguments: [Argument<'a>; 3]) -> Expression<'a> {
        let mut all = self
            .ast
            .vec_from_array([Argument::from(self.identifier(&self.probe_file_v2))]);
        all.extend(arguments);
        self.call(name, all)
    }

    /// `a || b` as `selectShortV2(file, first, a, 0) || selectRightV2(file,
    /// first, b)`, and `&&` (1) and `??` (2) alike. The program's own operator
    /// stays, so a coverage tool the tests run -- nyc, c8, Jest, Vitest -- counts
    /// the branches it counts without Supercov, and neither call needs a frame
    /// or a temporary: the short side records its outcome when it decides the
    /// result, the right side records whether it came out truthy. Both are small
    /// enough for V8 to inline; the frame and three calls each evaluation cost
    /// before were a tenth of lru-cache's hot loop, with MC/DC.
    ///
    /// Nested selections, `(a && b) || c`, stay one tree of the program's
    /// operators with only the leaves wrapped: istanbul flattens a tree through
    /// its logical children only, and a call around `a && b` made two branches
    /// of its one. A leaf deeper than one selection records, through
    /// `selectPathV2`, every selection above it that its value decides.
    fn instrument_tree(&mut self, logical: &mut LogicalExpression<'a>, path: &[usize]) {
        let first = self
            .logical_targets
            .remove(&span_key(logical.span))
            .expect("a selection tree starts at a selection");
        let kind = match logical.operator {
            LogicalOperator::Or => 0,
            LogicalOperator::And => 1,
            LogicalOperator::Coalesce => 2,
        };
        let mut left_path = vec![first * 4 + kind];
        left_path.extend_from_slice(path);
        let mut right_path = vec![first * 4 + 3];
        right_path.extend_from_slice(path);
        let (left, right) = operand_bounds(logical, self.bound);
        let outer = std::mem::replace(&mut self.bound, left);
        self.instrument_operand(&mut logical.left, &left_path);
        self.bound = right;
        self.instrument_operand(&mut logical.right, &right_path);
        self.bound = outer;
    }

    fn instrument_operand(&mut self, operand: &mut Expression<'a>, path: &[usize]) {
        let mut inner = &mut *operand;
        while let Expression::ParenthesizedExpression(parenthesized) = inner {
            inner = &mut parenthesized.expression;
        }
        // Planned, as every logical operand of a planned tree is: the plan
        // leaves out only trees in a decision, a `with` body or a function
        // whose source is read, and an operand shares its tree's context.
        // `instrument_tree` holds it to that.
        if let Expression::LogicalExpression(logical) = inner {
            self.instrument_tree(logical, path);
            return;
        }
        let number = crate::js_edits::number;
        let (open, close) = match *path {
            [step] if step % 4 == 3 => (
                format!(
                    "{}({},{},",
                    self.select_right_v2,
                    self.probe_file_v2,
                    number(step / 4)
                ),
                ")".to_owned(),
            ),
            [step] => (
                format!(
                    "{}({},{},",
                    self.select_short_v2,
                    self.probe_file_v2,
                    number(step / 4)
                ),
                format!(",{})", number(step % 4)),
            ),
            _ => (
                format!("{}({},", self.select_path_v2, self.probe_file_v2),
                format!(
                    ",{})",
                    path.iter()
                        .map(|step| number(*step))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
            ),
        };
        self.record_operand(operand, &open, &close);
        self.visit_expression(operand);
        let value = operand.take_in(self.ast.allocator);
        *operand = match *path {
            [step] if step % 4 == 3 => {
                let mut arguments = self.ast.vec_from_array([
                    Argument::from(self.identifier(&self.probe_file_v2)),
                    Argument::from(numeric(self.ast, step / 4)),
                ]);
                arguments.push(Argument::from(value));
                self.call(&self.select_right_v2, arguments)
            }
            [step] => self.helper(
                &self.select_short_v2,
                [
                    Argument::from(numeric(self.ast, step / 4)),
                    Argument::from(value),
                    Argument::from(numeric(self.ast, step % 4)),
                ],
            ),
            _ => {
                let mut arguments = self.ast.vec_from_array([
                    Argument::from(self.identifier(&self.probe_file_v2)),
                    Argument::from(value),
                ]);
                arguments.extend(
                    path.iter()
                        .map(|step| Argument::from(numeric(self.ast, *step))),
                );
                self.call(&self.select_path_v2, arguments)
            }
        };
    }

    /// `x ||= y` as `(T = 0, selectAssignEndV2(file, first, x ||= selectRightV2(
    /// file, first, y, T = 1), T))`, and `&&=` and `??=` alike. The operator
    /// stays, so the target is read and written once, as the program does, and
    /// a frame per evaluation is gone. `T` is a temporary of the enclosing
    /// function, set after the right side evaluates, so a recursive call there
    /// has its own; the end records the short outcome when it is still 0.
    /// The shape of the tree at `expression`, taking its selections out of
    /// the targets, and each leaf's steps as `selectPathV2` takes them.
    fn shape(
        &mut self,
        expression: &Expression<'a>,
        path: &[usize],
        leaves: &mut Vec<Vec<usize>>,
    ) -> SelectionShape {
        let mut inner = expression;
        while let Expression::ParenthesizedExpression(parenthesized) = inner {
            inner = &parenthesized.expression;
        }
        if let Expression::LogicalExpression(logical) = inner {
            return self.selection_shape(logical, path, leaves);
        }
        leaves.push(path.to_vec());
        SelectionShape::Leaf(leaves.len() - 1)
    }

    fn selection_shape(
        &mut self,
        logical: &LogicalExpression<'a>,
        path: &[usize],
        leaves: &mut Vec<Vec<usize>>,
    ) -> SelectionShape {
        let first = self
            .logical_targets
            .remove(&span_key(logical.span))
            .expect("every logical operand of a planned tree is planned: the plan leaves out only trees in a decision, a `with` body or a function whose source is read, and an operand shares its tree's context");
        let kind = match logical.operator {
            LogicalOperator::Or => 0,
            LogicalOperator::And => 1,
            LogicalOperator::Coalesce => 2,
        };
        let mut left_path = vec![first * 4 + kind];
        left_path.extend_from_slice(path);
        let mut right_path = vec![first * 4 + 3];
        right_path.extend_from_slice(path);
        let left = Box::new(self.shape(&logical.left, &left_path, leaves));
        let right = Box::new(self.shape(&logical.right, &right_path, leaves));
        SelectionShape::Selection {
            first,
            kind,
            left,
            right,
        }
    }

    /// A hit of each of `points`, which are some.
    fn hits(&self, points: &[usize]) -> Expression<'a> {
        let mut hits = self.ast.vec_from_iter(points.iter().map(|point| {
            self.call(
                &self.coverage_hit_v2,
                self.ast.vec_from_array([
                    Argument::from(self.identifier(&self.probe_file_v2)),
                    Argument::from(numeric(self.ast, *point)),
                ]),
            )
        }));
        if hits.len() == 1 {
            hits.pop().expect("one hit")
        } else {
            self.ast.expression_sequence(Span::default(), hits)
        }
    }

    /// `recorded_before`, as the code generator prints it.
    fn recorded_before_text(
        &self,
        frame: &str,
        tree: Option<usize>,
        leaf: usize,
        deciders: &[(usize, Vec<usize>)],
    ) -> Option<String> {
        if deciders.iter().all(|(_, points)| points.is_empty()) {
            return None;
        }
        let number = crate::js_edits::number;
        if let [(_, points)] = deciders {
            let hits = points
                .iter()
                .map(|point| {
                    format!(
                        "{}({},{})",
                        self.coverage_hit_v2,
                        self.probe_file_v2,
                        number(*point)
                    )
                })
                .collect::<Vec<_>>();
            return Some(if hits.len() == 1 {
                hits.into_iter().next().expect("one hit")
            } else {
                format!("({})", hits.join(","))
            });
        }
        let tree = tree.expect("a tree with a choice of leaves has a table");
        Some(format!(
            "{}({},{},{frame},{})",
            self.select_next_v2,
            self.probe_file_v2,
            number(tree),
            number(leaf)
        ))
    }

    /// What the leaf evaluated before this one decided. Where only one leaf
    /// can come before, its points are hit there. Where several can, the
    /// frame says which, and the runtime reads its points from the tree's
    /// table: a choice written out here would be a branch of the user's line
    /// to a coverage tool the tests run.
    fn recorded_before(
        &self,
        frame: &str,
        tree: Option<usize>,
        leaf: usize,
        deciders: &[(usize, Vec<usize>)],
    ) -> Option<Expression<'a>> {
        if deciders.iter().all(|(_, points)| points.is_empty()) {
            return None;
        }
        // One decider, then, with points: not all are empty.
        if let [(_, points)] = deciders {
            return Some(self.hits(points));
        }
        let tree = tree.expect("a tree with a choice of leaves has a table");
        Some(self.call(
            &self.select_next_v2,
            self.ast.vec_from_array([
                Argument::from(self.identifier(&self.probe_file_v2)),
                Argument::from(numeric(self.ast, tree)),
                Argument::from(self.identifier(frame)),
                Argument::from(numeric(self.ast, leaf)),
            ]),
        ))
    }

    /// Leaves are numbered left to right, as `shape` numbered them.
    fn name_leaves(
        &mut self,
        expression: &mut Expression<'a>,
        next_leaf: &mut usize,
        frame: &str,
        tree: Option<usize>,
        before: &[Vec<(usize, Vec<usize>)>],
    ) {
        let mut inner = &mut *expression;
        while let Expression::ParenthesizedExpression(parenthesized) = inner {
            inner = &mut parenthesized.expression;
        }
        if let Expression::LogicalExpression(logical) = inner {
            let (left, right) = operand_bounds(logical, self.bound);
            let outer = std::mem::replace(&mut self.bound, left);
            self.name_leaves(&mut logical.left, next_leaf, frame, tree, before);
            self.bound = right;
            self.name_leaves(&mut logical.right, next_leaf, frame, tree, before);
            self.bound = outer;
            return;
        }
        let leaf = *next_leaf;
        *next_leaf += 1;
        let mut open = String::from("(");
        if let Some(before) = self.recorded_before_text(frame, tree, leaf, &before[leaf]) {
            open.push_str(&before);
            open.push(',');
        }
        open.push_str(&format!("({frame}={}),", crate::js_edits::number(leaf)));
        self.record_operand(expression, &open, ")");
        self.visit_expression(expression);
        let value = expression.take_in(self.ast.allocator);
        let mut steps = self.ast.vec_with_capacity(3);
        steps.extend(self.recorded_before(frame, tree, leaf, &before[leaf]));
        steps.push(self.ast.expression_assignment(
            Span::default(),
            AssignmentOperator::Assign,
            self.assignment_target(frame),
            numeric(self.ast, leaf),
        ));
        steps.push(value);
        *expression = self.ast.expression_sequence(Span::default(), steps);
    }

    /// `a && a.b` as `selectEnd2V2(file, first, (_f = 0, a) && (_f = 1, a.b),
    /// _f)`: each leaf is still the program's own expression, as the last
    /// operand of a comma, so it has the type, the contextual type and the
    /// narrowing it has in the source. With a call around each leaf, as in
    /// `instrument_tree`, `a.b` was read from an `a` that nothing had
    /// narrowed: an error the instrumented copy does not report, and `any`
    /// when a member of `a`'s type has no `b`, for everything that reads the
    /// value.
    ///
    /// The frame names the leaf being evaluated. The call around the tree
    /// records the outcomes of the leaf that produced its value. What an
    /// earlier leaf decided is known from where evaluation went next, and is
    /// recorded there: the same points, in the same order, as before, a tree
    /// that throws half-way included.
    /// The call that records a named tree's value, around that value.
    fn record_tree(&self, site: &SelectionSite, value: Expression<'a>) -> Expression<'a> {
        self.call(
            &site.helper,
            self.ast.vec_from_array([
                Argument::from(self.identifier(&self.probe_file_v2)),
                Argument::from(numeric(self.ast, site.index)),
                Argument::from(value),
                Argument::from(self.identifier(&site.frame)),
            ]),
        )
    }

    /// Name the leaves of the tree `logical` starts.
    fn name_tree(&mut self, logical: &mut LogicalExpression<'a>) -> SelectionSite {
        let mut leaves = Vec::new();
        let first = self.logical_targets[&span_key(logical.span)];
        let shape = self.selection_shape(logical, &[], &mut leaves);
        let mut before = vec![Vec::new(); leaves.len()];
        shape.before(&mut before);
        let frame = self.scratch("_scSel");
        let tree = (leaves.len() > 2).then(|| {
            // The table for `selectNextV2`, by the leaf reached and the one
            // before it.
            let choices = before
                .iter()
                .map(|deciders| {
                    let mut by_leaf = Vec::new();
                    if deciders.len() > 1 {
                        // Leaves are numbered in evaluation order and the
                        // deciders come in that order, each once, so every
                        // one is past the end of the table so far.
                        deciders.iter().for_each(|(leaf, points)| {
                            by_leaf.resize(*leaf + 1, Vec::new());
                            by_leaf[*leaf] = points.clone();
                        });
                    }
                    by_leaf
                })
                .collect();
            self.trees.push((leaves, choices));
            self.trees.len() - 1
        });
        let mut next_leaf = 0;
        let (left, right) = operand_bounds(logical, self.bound);
        let outer = std::mem::replace(&mut self.bound, left);
        self.name_leaves(&mut logical.left, &mut next_leaf, &frame, tree, &before);
        self.bound = right;
        self.name_leaves(&mut logical.right, &mut next_leaf, &frame, tree, &before);
        self.bound = outer;
        let (helper, index) = match tree {
            Some(tree) => (self.select_end_v2.clone(), tree),
            None => (self.select_end2_v2.clone(), first),
        };
        SelectionSite {
            helper,
            index,
            frame,
        }
    }

    fn instrument_assignment(
        &mut self,
        assignment: AssignmentExpression<'a>,
        first: usize,
    ) -> Expression<'a> {
        let inferred_name = match &assignment.left {
            AssignmentTarget::AssignmentTargetIdentifier(identifier)
                if assignment.span.start == identifier.span.start
                    && expression_is_anonymous_definition(&assignment.right) =>
            {
                Some(identifier.name.to_string())
            }
            _ => None,
        };
        let right_evaluated = self.scratch("_scAR");
        let number = crate::js_edits::number;
        // Inside a decision's condition the assignment is; outside a
        // decision's record of the value assigned.
        self.edits.wrap(
            assignment.span.start,
            assignment.span.end,
            &format!(
                "(({right_evaluated}=0),{}({},{},(",
                self.select_assign_end_v2,
                self.probe_file_v2,
                number(first)
            ),
            &format!("),{right_evaluated}))"),
            false,
        );
        let helper = if inferred_name.is_some() {
            &self.select_named_right_v2
        } else {
            &self.select_right_v2
        };
        let open = format!("{helper}({},{},", self.probe_file_v2, number(first));
        let name = inferred_name
            .as_ref()
            .map_or(String::new(), |name| format!(",`{name}`"));
        let outer = std::mem::replace(&mut self.bound, assignment.span.end);
        self.record_operand(
            &assignment.right,
            &open,
            &format!("{name},({right_evaluated}=1))"),
        );
        self.bound = outer;
        let set = |value| {
            self.ast.expression_assignment(
                Span::default(),
                AssignmentOperator::Assign,
                self.assignment_target(&right_evaluated),
                numeric(self.ast, value),
            )
        };
        let (reset, mark) = (set(0), set(1));
        let mut right_arguments = self.ast.vec_from_array([
            Argument::from(self.identifier(&self.probe_file_v2)),
            Argument::from(numeric(self.ast, first)),
            Argument::from(assignment.right),
        ]);
        let right_helper = match inferred_name {
            Some(name) => {
                right_arguments.push(self.string_argument(&name));
                &self.select_named_right_v2
            }
            None => &self.select_right_v2,
        };
        right_arguments.push(Argument::from(mark));
        let right = self.call(right_helper, right_arguments);
        // The author's assignment, its value measured: its text the
        // author's, as an assertion taken off its target reads it.
        let measured_assignment = self.ast.expression_assignment(
            assignment.span,
            assignment.operator,
            assignment.left,
            right,
        );
        let end = self.call(
            &self.select_assign_end_v2,
            self.ast.vec_from_array([
                Argument::from(self.identifier(&self.probe_file_v2)),
                Argument::from(numeric(self.ast, first)),
                Argument::from(measured_assignment),
                Argument::from(self.identifier(&right_evaluated)),
            ]),
        );
        self.ast
            .expression_sequence(Span::default(), self.ast.vec_from_array([reset, end]))
    }
}

impl<'a> VisitMut<'a> for LogicalValueTransformer<'a, '_> {
    fn visit_program(&mut self, program: &mut Program<'a>) {
        self.enter_scope();
        walk_mut::walk_program(self, program);
        self.leave_scope(
            &mut program.body,
            &program.directives,
            program.span.end,
            None,
        );
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        let frameless = std::mem::take(&mut self.frameless);
        // Where the body is a block Supercov made: the function probe's of
        // an arrow's expression, or a decision's frame around an expression.
        let frame = match self.arrow_body.take() {
            Some(span) => Some(MadeBody::Arrow(span)),
            // Supercov's only other functions are the decisions' frames
            // (`wrap_inline_frame`): `{let …;return expression}`.
            None if crate::js_edits::is_supercovs(body.span) => {
                let returned = body
                    .statements
                    .iter()
                    .find_map(|statement| match statement {
                        Statement::ReturnStatement(returned) => returned.argument.as_ref(),
                        _ => None,
                    })
                    .and_then(authored_span)
                    .expect("a decision's frame returns the author's expression");
                Some(MadeBody::Frame(returned))
            }
            None => None,
        };
        self.enter_scope();
        walk_mut::walk_function_body(self, body);
        let end = body.span.end.saturating_sub(1);
        self.leave_scope(&mut body.statements, &body.directives, end, frame);
        self.frameless = frameless;
    }

    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let mut index = 0;
        while index < statements.len() {
            let declaration = match &statements[index] {
                Statement::VariableDeclaration(declaration) => Some(&**declaration),
                Statement::ExportNamedDeclaration(export) => match &export.declaration {
                    Some(Declaration::VariableDeclaration(declaration)) => Some(&**declaration),
                    _ => None,
                },
                _ => None,
            };
            let aliasing = std::mem::replace(
                &mut self.aliasing,
                declaration.is_some_and(|declaration| declaration.kind.is_const()),
            );
            self.visit_statement(&mut statements[index]);
            self.aliasing = aliasing;
            let texts = std::mem::take(&mut self.after_declaration_text);
            if !texts.is_empty() {
                let statement = &statements[index];
                let span = statement.span();
                if crate::js_edits::unterminated(statement, self.source) {
                    self.edits.terminate(span.end);
                }
                // Before the author's next statement, and its probe; after the
                // declaration where it is the last.
                let next = statements[index + 1..]
                    .iter()
                    .find_map(authored_statement)
                    .map(crate::js_edits::statement_start);
                let start = crate::js_edits::statement_start(statement);
                match next {
                    Some(at) => texts
                        .into_iter()
                        .for_each(|text| self.after_declarations.statement(at, text)),
                    // A later statement after it is printed first.
                    None => texts.into_iter().rev().for_each(|text| {
                        self.edits.close_statement_with(span.end, start, text);
                    }),
                }
            }
            for recorded in std::mem::take(&mut self.after_declaration) {
                index += 1;
                statements.insert(
                    index,
                    self.ast.statement_expression(Span::default(), recorded),
                );
            }
            index += 1;
        }
    }

    // `const ok = a && b; if (ok) …` narrows `a` and `b`, but only while the
    // tree is the initializer itself: its value is recorded by a statement
    // after the declaration, from the constant.
    fn visit_variable_declarator(&mut self, declarator: &mut VariableDeclarator<'a>) {
        let aliasing = std::mem::take(&mut self.aliasing);
        if aliasing
            && self.frameless == 0
            && let BindingPattern::BindingIdentifier(name) = &declarator.id
            && let Some(initializer) = &mut declarator.init
        {
            let mut tree = &mut *initializer;
            while let Expression::ParenthesizedExpression(parenthesized) = tree {
                tree = &mut parenthesized.expression;
            }
            // An initializer's tree is planned: it is in no decision, and a
            // declarator in a `with` body or a source-read function is not
            // visited.
            if let Expression::LogicalExpression(logical) = tree {
                assert_planned(&self.logical_targets, logical.span);
                let site = self.name_tree(logical);
                self.after_declaration_text.push(format!(
                    "{}({},{},{},{});",
                    site.helper,
                    self.probe_file_v2,
                    crate::js_edits::number(site.index),
                    name.name,
                    site.frame
                ));
                let recorded = self.record_tree(&site, self.identifier(&name.name));
                self.after_declaration.push(recorded);
                self.aliasing = aliasing;
                return;
            }
        }
        walk_mut::walk_variable_declarator(self, declarator);
        self.aliasing = aliasing;
    }

    fn visit_formal_parameters(&mut self, parameters: &mut FormalParameters<'a>) {
        self.frameless += 1;
        walk_mut::walk_formal_parameters(self, parameters);
        self.frameless -= 1;
    }

    fn visit_property_definition(&mut self, property: &mut oxc_ast::ast::PropertyDefinition<'a>) {
        self.frameless += 1;
        walk_mut::walk_property_definition(self, property);
        self.frameless -= 1;
    }

    fn visit_accessor_property(&mut self, property: &mut oxc_ast::ast::AccessorProperty<'a>) {
        self.frameless += 1;
        walk_mut::walk_accessor_property(self, property);
        self.frameless -= 1;
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        let statements = &function.body.statements;
        self.arrow_body = if !crate::js_edits::is_supercovs(function.span)
            && statements
                .iter()
                .all(|statement| crate::js_edits::is_supercovs(statement.span()))
            && let Some(argument) = returned_value(statements)
        {
            authored_span(argument)
        } else {
            None
        };
        walk_mut::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    // An item `instrument_assignment` takes the place of: the copy prints
    // the list again. A call of Supercov's (a wide decision's condition) is
    // its own transformer's text around the item, which needs no list.
    fn visit_call_expression(&mut self, call: &mut CallExpression<'a>) {
        if !crate::js_edits::is_supercovs(call.span)
            && call
                .arguments
                .iter()
                .any(|argument| self.assigned(argument.as_expression()))
        {
            self.edits.reprint_call(call, self.source);
        }
        walk_mut::walk_call_expression(self, call);
    }

    fn visit_new_expression(&mut self, new: &mut NewExpression<'a>) {
        if new
            .arguments
            .iter()
            .any(|argument| self.assigned(argument.as_expression()))
        {
            self.edits.reprint_new(new);
        }
        walk_mut::walk_new_expression(self, new);
    }

    fn visit_array_expression(&mut self, array: &mut oxc_ast::ast::ArrayExpression<'a>) {
        if array
            .elements
            .iter()
            .any(|element| self.assigned(element.as_expression()))
        {
            self.edits.reprint_array(array);
        }
        walk_mut::walk_array_expression(self, array);
    }

    fn visit_computed_member_expression(&mut self, member: &mut ComputedMemberExpression<'a>) {
        let property = rebuilt_member_property(member);
        walk_mut::walk_computed_member_expression(self, member);
        record_rebuilt_member(&mut self.edits, member, property, self.source);
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        let key = span_key(expression.span());
        if let Expression::LogicalExpression(logical) = expression
            && self.logical_targets.contains_key(&key)
        {
            if self.frameless > 0 {
                self.instrument_tree(logical, &[]);
            } else {
                // The tree's value, recorded by a call around it; see
                // `name_leaves`.
                let span = logical.span;
                let site = self.name_tree(logical);
                self.edits.wrap(
                    span.start,
                    span.end,
                    &format!(
                        "{}({},{},",
                        site.helper,
                        self.probe_file_v2,
                        crate::js_edits::number(site.index)
                    ),
                    &format!(",{})", site.frame),
                    false,
                );
                let tree = expression.take_in(self.ast.allocator);
                *expression = self.record_tree(&site, tree);
            }
            return;
        }
        walk_mut::walk_expression(self, expression);
        if let Expression::AssignmentExpression(assignment) = expression
            && let Some(first) = self.assignment_targets.remove(&key)
        {
            let assignment = assignment.take_in(self.ast.allocator);
            *expression = self.instrument_assignment(assignment, first);
        }
    }
}

struct SwitchTransformer<'a, 's> {
    ast: AstBuilder<'a>,
    coverage_hit: String,
    targets: HashMap<SpanKey, SwitchTarget>,
    names: CandidateNames<'s>,
    source_sensitive_functions: HashSet<SpanKey>,
    source: &'s str,
    entries: crate::js_edits::Edits,
    wraps: crate::js_edits::Edits,
    /// Where the author's statement before the one being visited ends
    /// without its `;`.
    previous_unterminated: Option<u32>,
}

impl<'a> SwitchTransformer<'a, '_> {
    /// A statement of Supercov's as the copy prints it.
    fn printed(&mut self, statement: &Statement<'a>) -> String {
        crate::js_copy::print_statement(statement)
    }
    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn assignment_target(&self, name: &str) -> AssignmentTarget<'a> {
        AssignmentTarget::from(
            self.ast
                .simple_assignment_target_assignment_target_identifier(
                    Span::default(),
                    self.ast.ident(name),
                ),
        )
    }

    fn probe(&self, id: &str) -> Statement<'a> {
        self.ast.statement_expression(
            Span::default(),
            self.ast.expression_call(
                Span::default(),
                self.identifier(&self.coverage_hit),
                NONE,
                self.ast
                    .vec1(Argument::from(self.ast.expression_string_literal(
                        Span::default(),
                        self.ast.str(id),
                        None,
                    ))),
                false,
            ),
        )
    }

    fn entered_assignment(&self, entered: &str) -> Statement<'a> {
        self.ast.statement_expression(
            Span::default(),
            self.ast.expression_assignment(
                Span::default(),
                AssignmentOperator::Assign,
                self.assignment_target(entered),
                self.ast.expression_boolean_literal(Span::default(), true),
            ),
        )
    }

    /// Each case records only when the switch selected it: a case the one
    /// before falls into (`case 0: case 1:`, or a body with no `break`) ran
    /// without its test matching, and crediting it claimed a test of a value
    /// none had checked. `entered` says the switch has already selected a
    /// case; it also tells a switch with no default that nothing matched.
    /// The switch's flag, once its cases record themselves.
    fn instrument_cases(
        &mut self,
        node: &mut SwitchStatement<'a>,
        target: &SwitchTarget,
    ) -> String {
        let entered = self.names.allocate("_scSw");
        for (index, case) in node.cases.iter_mut().enumerate() {
            let probe = self.probe(
                target
                    .case_ids
                    .get(index)
                    .expect("switch case target count must remain stable"),
            );
            let selected = self.ast.statement_if(
                Span::default(),
                self.ast.expression_unary(
                    Span::default(),
                    UnaryOperator::LogicalNot,
                    self.identifier(&entered),
                ),
                probe,
                None,
            );
            let entered_assignment = self.entered_assignment(&entered);
            // The author's first statement, inside a decision's block around
            // it.
            let at = case
                .consequent
                .iter()
                .find_map(authored_statement)
                .map_or(case.span.end, crate::js_edits::statement_start);
            let texts = [self.printed(&selected), self.printed(&entered_assignment)];
            texts.into_iter().for_each(|text| {
                self.entries.statement(at, text);
            });
            case.consequent.insert(0, entered_assignment);
            case.consequent.insert(0, selected);
        }
        entered
    }

    /// The block a switch is wrapped in, outside its labels: its flag
    /// declared, the switch, and where nothing matched, that.
    fn wrap(&mut self, statement: &mut Statement<'a>, entered: &str, target: &SwitchTarget) {
        let declaration =
            Statement::VariableDeclaration(self.ast.alloc_variable_declaration(
                Span::default(),
                VariableDeclarationKind::Let,
                self.ast.vec1(self.ast.variable_declarator(
                    Span::default(),
                    VariableDeclarationKind::Let,
                    self.ast.binding_pattern_binding_identifier(
                        Span::default(),
                        self.ast.ident(entered),
                    ),
                    NONE,
                    Some(self.ast.expression_boolean_literal(Span::default(), false)),
                    false,
                )),
                false,
            ));
        let start = crate::js_edits::statement_start(statement);
        let end = statement.span().end;
        let declared = self.printed(&declaration);
        self.wraps.open(start, "{");
        self.wraps.statement(start, declared);
        // Outermost first: the block's `}`, then what follows the switch.
        self.wraps.close(start, end, "}");
        let original = statement.take_in(self.ast.allocator);
        let mut body = self.ast.vec_from_array([declaration, original]);
        if let Some(no_match_id) = &target.no_match_id {
            let unmatched = self.ast.statement_if(
                Span::default(),
                self.ast.expression_unary(
                    Span::default(),
                    UnaryOperator::LogicalNot,
                    self.identifier(entered),
                ),
                self.probe(no_match_id),
                None,
            );
            let text = self.printed(&unmatched);
            self.wraps.close_statement_with(end, start, text);
            body.push(unmatched);
        }
        *statement = self.ast.statement_block(Span::default(), body);
    }
}

impl<'a> VisitMut<'a> for SwitchTransformer<'a, '_> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let mut previous = None;
        for statement in statements.iter_mut() {
            let authors = !crate::js_edits::is_supercovs(statement.span());
            let unterminated = authors && crate::js_edits::unterminated(statement, self.source);
            let end = statement.span().end;
            self.previous_unterminated = previous;
            self.visit_statement(statement);
            if authors {
                previous = unterminated.then_some(end);
            }
        }
        self.previous_unterminated = None;
    }

    fn visit_statement(&mut self, statement: &mut Statement<'a>) {
        let previous = self.previous_unterminated.take();
        let found = match unlabelled(statement) {
            Statement::SwitchStatement(node) => self
                .targets
                .remove(&span_key(node.span))
                .map(|target| (self.instrument_cases(node, &target), target)),
            _ => None,
        };
        if let Some((entered, target)) = found {
            if let Some(end) = previous {
                self.wraps.terminate(end);
            }
            self.wrap(statement, &entered, &target);
        }
        // The switch now sits in a block of its own; its target is spent, so
        // walking it reaches the switches inside its cases and nothing twice.
        walk_mut::walk_statement(self, statement);
    }
}

struct RouteRequestPhaseTransformer<'a, 's> {
    ast: AstBuilder<'a>,
    file: &'s str,
    with_request_phase: String,
    used: bool,
    names: CandidateNames<'s>,
    source: &'s str,
    edits: crate::js_edits::Edits,
    /// The statements this pass adds, by their place in the new body, with
    /// their text.
    added: Vec<(usize, Vec<crate::js_copy::Piece>, Option<u32>)>,
    /// Where the author's statement after the one being transformed starts,
    /// as written: a statement added for this one goes before it, whatever
    /// takes that statement's place.
    next: Option<u32>,
    /// Where the header goes when a statement of Supercov's that holds the
    /// author's text comes before the author's first statement left.
    top: Option<u32>,
}

impl<'a> RouteRequestPhaseTransformer<'a, '_> {
    fn is_remix_route(&self) -> bool {
        self.file.starts_with("app/routes/")
    }

    fn is_next_route(&self) -> bool {
        let path = Path::new(self.file);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let is_route_module = [
            "route.js",
            "route.jsx",
            "route.ts",
            "route.tsx",
            "route.mjs",
            "route.mts",
            "route.cjs",
            "route.cts",
        ]
        .contains(&name);
        if !is_route_module {
            return false;
        }
        let components = path
            .components()
            .filter_map(|component| component.as_os_str().to_str())
            .collect::<Vec<_>>();
        // Anywhere under `app/`, `app/route.ts` (the handler for `/`) too.
        components[..components.len().saturating_sub(1)].contains(&"app")
    }

    /// Asked only of a route module, which is a Remix route, a Next.js one,
    /// or both.
    fn is_handler_name(&self, name: &str) -> bool {
        (matches!(name, "loader" | "action") && self.is_remix_route())
            || (matches!(
                name,
                "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS"
            ) && self.is_next_route())
    }

    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    /// The wrapper's text around an author's value: outside any wrapper an
    /// earlier transformer put around it.
    fn record_wrap(&mut self, value: &Expression<'a>) {
        let span = authored_span(value).expect("a handler's value is the author's");
        self.edits.wrap(
            span.start,
            span.end,
            &format!("{}(", self.with_request_phase),
            ")",
            true,
        );
    }

    /// A statement this pass adds, next in the new body.
    fn add(&mut self, output: &oxc_allocator::Vec<'a, Statement<'a>>, text: String) {
        self.added.push((
            output.len(),
            vec![crate::js_copy::Piece::Statement(text)],
            self.next,
        ));
    }

    fn wrap_expression(&self, expression: Expression<'a>) -> Expression<'a> {
        self.ast.expression_call(
            Span::default(),
            self.identifier(&self.with_request_phase),
            NONE,
            self.ast.vec1(Argument::from(expression)),
            false,
        )
    }

    fn wrapped_named_export(&self, exported_name: &str, original_name: &str) -> Statement<'a> {
        Statement::ExportNamedDeclaration(self.ast.alloc_export_named_declaration(
            Span::default(),
            Some(self.ast.declaration_variable(
                Span::default(),
                VariableDeclarationKind::Const,
                self.ast.vec1(self.ast.variable_declarator(
                    Span::default(),
                    VariableDeclarationKind::Const,
                    self.ast.binding_pattern_binding_identifier(
                        Span::default(),
                        self.ast.ident(exported_name),
                    ),
                    NONE,
                    Some(self.wrap_expression(self.identifier(original_name))),
                    false,
                )),
                false,
            )),
            self.ast.vec(),
            None,
            ImportOrExportKind::Value,
            NONE,
        ))
    }

    fn transform_named_export(
        &mut self,
        mut export: oxc_allocator::Box<'a, oxc_ast::ast::ExportNamedDeclaration<'a>>,
        output: &mut oxc_allocator::Vec<'a, Statement<'a>>,
    ) {
        if let Some(Declaration::VariableDeclaration(declaration)) = &mut export.declaration {
            // A declaration declares a binding at least.
            declaration.declarations.iter_mut().for_each(|declarator| {
                let Some(name) = binding_identifier_name(&declarator.id) else {
                    return;
                };
                if !self.is_handler_name(&name) {
                    return;
                }
                if let Some(initializer) = &mut declarator.init {
                    self.record_wrap(initializer);
                    let original = initializer.take_in(self.ast.allocator);
                    *initializer = self.wrap_expression(original);
                    self.used = true;
                }
            });
            output.push(Statement::ExportNamedDeclaration(export));
            return;
        }

        let export_start = export.span.start;
        if let Some(Declaration::FunctionDeclaration(function)) = &mut export.declaration {
            let exported_name = function
                .id
                .as_ref()
                .expect("an exported function declaration is named")
                .name
                .to_string();
            if !self.is_handler_name(&exported_name) {
                output.push(Statement::ExportNamedDeclaration(export));
                return;
            }
            let original_name = self
                .names
                .allocate(&format!("__supercov{exported_name}CoverageOriginal"));
            // `export` comes off, the function takes the new name, and the
            // export of its wrapper follows.
            self.edits.replace(export_start, function.span.start, "");
            let id = function.id.as_ref().expect("checked above").span;
            self.edits.replace(id.start, id.end, &original_name);
            function.id = Some(
                self.ast
                    .binding_identifier(Span::default(), self.ast.ident(&original_name)),
            );
            let function = self.ast.alloc(function.take_in(self.ast.allocator));
            output.push(Statement::FunctionDeclaration(function));
            let text = format!(
                "export const {exported_name}={}({original_name});",
                self.with_request_phase
            );
            self.add(output, text);
            output.push(self.wrapped_named_export(&exported_name, &original_name));
            self.used = true;
            return;
        }

        if export.source.is_none() {
            output.push(Statement::ExportNamedDeclaration(export));
            return;
        }
        let source = export
            .source
            .as_ref()
            .expect("checked above")
            .clone_in(self.ast.allocator);
        let specifiers = export.specifiers.take_in(self.ast.allocator);
        let mut untouched = self.ast.vec();
        let mut handlers = Vec::new();
        for specifier in specifiers {
            let exported_name = specifier
                .exported
                .identifier_name()
                .map(|name| name.to_string());
            if exported_name
                .as_deref()
                .is_some_and(|name| self.is_handler_name(name))
            {
                handlers.push((exported_name.expect("checked above"), specifier));
            } else {
                untouched.push(specifier);
            }
        }
        if handlers.is_empty() {
            export.specifiers = untouched;
            output.push(Statement::ExportNamedDeclaration(export));
            return;
        }
        // Where every name is a handler, the first one's import takes the
        // statement's place below, the others' names with it.
        let untouched_empty = untouched.is_empty();
        if !untouched_empty {
            // Each handler with its `,`; a last one after another handler
            // takes none, the one before it having taken the `,` between.
            let mut removed = 0;
            handlers.iter().for_each(|(_, specifier)| {
                let (start, end) = crate::js_copy::with_separator(
                    self.source,
                    specifier.span.start,
                    specifier.span.end,
                );
                let start = start.max(removed);
                self.edits.replace(start, end, "");
                removed = end;
            });
        }
        if !untouched.is_empty() {
            output.push(Statement::ExportNamedDeclaration(
                self.ast.alloc_export_named_declaration(
                    export.span,
                    None,
                    untouched,
                    Some(source.clone_in(self.ast.allocator)),
                    export.export_kind,
                    export.with_clause.take(),
                ),
            ));
        }
        // There are handlers: none returned above.
        let mut module_free = untouched_empty;
        let export_span = export.span;
        handlers.into_iter().for_each(|(exported_name, specifier)| {
            let original_name = self
                .names
                .allocate(&format!("__supercov{exported_name}CoverageOriginal"));
            let local = specifier.local.span();
            let import =
                Statement::ImportDeclaration(self.ast.alloc_import_declaration(
                    Span::default(),
                    Some(self.ast.vec1(
                        self.ast.import_declaration_specifier_import_specifier(
                            Span::default(),
                            specifier.local,
                            self.ast.binding_identifier(
                                Span::default(),
                                self.ast.ident(&original_name),
                            ),
                            ImportOrExportKind::Value,
                        ),
                    )),
                    source.clone_in(self.ast.allocator),
                    None,
                    NONE,
                    ImportOrExportKind::Value,
                ));
            // The copy prints the statement around the author's name,
            // and the author's module where no export of the author's keeps
            // it, in double quotes where one does.
            if module_free {
                // The import holds the author's text of the statement it
                // replaces, so the copy prints it in that statement's
                // place, the header before it.
                module_free = false;
                self.edits
                    .replace(export_span.start, local.start, "import {");
                self.edits.replace(
                    local.end,
                    source.span.start,
                    &format!(" as {original_name}}} from "),
                );
                // Its `;` is the one a probe after an export without one
                // puts there.
                if source.span.end == export_span.end {
                    self.edits.terminate(export_span.end);
                } else {
                    self.edits.replace(source.span.end, export_span.end, ";");
                }
                self.top = Some(
                    self.top
                        .map_or(export_span.start, |top| top.min(export_span.start)),
                );
                output.push(import);
            } else {
                // The module as the code generator prints an import's.
                let pieces = vec![
                    crate::js_copy::Piece::Inserted("import {".into()),
                    crate::js_copy::Piece::Source(local.start, local.end),
                    crate::js_copy::Piece::Inserted(format!(
                        " as {original_name}}} from {};",
                        crate::js_copy::print_module(&source.value)
                    )),
                ];
                self.added.push((output.len(), pieces, self.next));
                output.push(import);
            }
            let text = format!(
                "export const {exported_name}={}({original_name});",
                self.with_request_phase
            );
            self.add(output, text);
            output.push(self.wrapped_named_export(&exported_name, &original_name));
        });
        self.used = true;
    }

    fn transform_default_export(
        &mut self,
        mut export: oxc_allocator::Box<'a, oxc_ast::ast::ExportDefaultDeclaration<'a>>,
        output: &mut oxc_allocator::Vec<'a, Statement<'a>>,
    ) {
        // Looked at before it is taken: taking it leaves a placeholder `null`,
        // and a server entry that exported its handler by name (`export
        // default handleRequest;`) exported `withRequestPhase(null)`.
        let export_start = export.span.start;
        if let ExportDefaultDeclarationKind::FunctionDeclaration(function) = &mut export.declaration
        {
            let original_name = self
                .names
                .allocate("__supercovHandleRequestCoverageOriginal");
            self.edits.replace(export_start, function.span.start, "");
            match &function.id {
                Some(id) => self
                    .edits
                    .replace(id.span.start, id.span.end, &original_name),
                // Where the name goes in `function (…)`: before the type
                // parameters, or the parameters.
                None => {
                    let at = function
                        .type_parameters
                        .as_ref()
                        .map_or(function.params.span.start, |parameters| {
                            parameters.span.start
                        });
                    self.edits.replace(at, at, &original_name);
                }
            }
            function.id = Some(
                self.ast
                    .binding_identifier(Span::default(), self.ast.ident(&original_name)),
            );
            let function = self.ast.alloc(function.take_in(self.ast.allocator));
            output.push(Statement::FunctionDeclaration(function));
            let text = format!(
                "export default {}({original_name});",
                self.with_request_phase
            );
            self.add(output, text);
            output.push(Statement::ExportDefaultDeclaration(
                self.ast.alloc_export_default_declaration(
                    Span::default(),
                    ExportDefaultDeclarationKind::from(
                        self.wrap_expression(self.identifier(&original_name)),
                    ),
                ),
            ));
            self.used = true;
            return;
        }
        if export.declaration.is_expression() {
            self.record_wrap(export.declaration.to_expression());
            let original = export
                .declaration
                .take_in(self.ast.allocator)
                .into_expression();
            export.declaration = ExportDefaultDeclarationKind::from(self.wrap_expression(original));
            self.used = true;
        }
        output.push(Statement::ExportDefaultDeclaration(export));
    }

    fn transform_program(&mut self, program: &mut Program<'a>) {
        let route_module = self.is_remix_route() || self.is_next_route();
        // Every file instrumented has a JavaScript or TypeScript extension.
        let server_entry = self.file.starts_with("app/entry.server.");
        if !route_module && !server_entry {
            return;
        }
        let original = program.body.take_in(self.ast.allocator);
        let mut next = None;
        let mut nexts = vec![None; original.len()];
        for (index, statement) in original.iter().enumerate().rev() {
            nexts[index] = next;
            if !crate::js_edits::is_supercovs(statement.span()) {
                next = Some(crate::js_edits::statement_start(statement));
            }
        }
        let mut output = self.ast.vec_with_capacity(original.len() + 4);
        for (statement, next) in original.into_iter().zip(nexts) {
            self.next = next;
            match statement {
                Statement::ExportNamedDeclaration(export) if route_module => {
                    self.transform_named_export(export, &mut output);
                }
                Statement::ExportDefaultDeclaration(export) if server_entry => {
                    self.transform_default_export(export, &mut output);
                }
                statement => output.push(statement),
            }
        }
        // Each statement added goes where the copy puts a statement of
        // Supercov's: before the author's next statement, or at the end,
        // after a `;` the author's statement before it leaves out.
        for (place, pieces, next) in std::mem::take(&mut self.added) {
            if let Some(before) = output[..place]
                .iter()
                .rev()
                .find(|statement| !crate::js_edits::is_supercovs(statement.span()))
                && crate::js_edits::unterminated(before, self.source)
            {
                self.edits.terminate(before.span().end);
            }
            self.edits
                .statement_pieces(next.unwrap_or(program.span.end), pieces);
        }
        program.body = output;
    }
}

struct RequestPhaseTransformer<'a> {
    ast: AstBuilder<'a>,
    with_request_phase: String,
    used: bool,
    source_sensitive_functions: HashSet<SpanKey>,
    /// Every probe is in place by this walk, so it also counts the calls that
    /// name each statement point, for `merge_adjacent_probes`, including in
    /// what it does not rewrite.
    named: PlacesNamed,
    edits: crate::js_edits::Edits,
}

impl<'a> RequestPhaseTransformer<'a> {
    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn callee_is(callee: &Expression<'a>, name: &str) -> bool {
        match callee {
            Expression::Identifier(identifier) => identifier.name == name,
            Expression::StaticMemberExpression(member) => member.property.name == name,
            _ => false,
        }
    }

    fn callback_candidate(argument: &Argument<'a>) -> bool {
        matches!(
            argument,
            Argument::FunctionExpression(_)
                | Argument::ArrowFunctionExpression(_)
                | Argument::Identifier(_)
                | Argument::ComputedMemberExpression(_)
                | Argument::StaticMemberExpression(_)
                | Argument::PrivateFieldExpression(_)
        )
    }

    /// An argument is wrapped once: the walk has passed it by the time it is,
    /// the route pass wraps only an export's value, and the helper's name is
    /// one the source does not use.
    fn wrap_argument(&mut self, argument: &mut Argument<'a>, event: Option<&str>) {
        if !argument.is_expression() {
            return;
        }
        let expression = argument.to_expression_mut();
        // A function, a name or a member: an earlier transformer's
        // replacement is a call, no callback candidate.
        let span = expression.span();
        self.edits.wrap(
            span.start,
            span.end,
            &format!("{}(", self.with_request_phase),
            &match event {
                Some(name) => format!(",{})", crate::js_edits::string(name)),
                None => ")".to_owned(),
            },
            true,
        );
        let original = expression.take_in(self.ast.allocator);
        *expression = self.ast.expression_call(
            Span::default(),
            self.identifier(&self.with_request_phase),
            NONE,
            self.ast
                .vec_from_iter(std::iter::once(Argument::from(original)).chain(event.map(
                    |name| {
                        Argument::from(self.ast.expression_string_literal(
                            Span::default(),
                            self.ast.str(name),
                            None,
                        ))
                    },
                ))),
            false,
        );
        self.used = true;
    }
}

impl<'a> VisitMut<'a> for RequestPhaseTransformer<'a> {
    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            self.named.visit_function(function, flags);
            return;
        }
        walk_mut::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            self.named.visit_arrow_function_expression(function);
            return;
        }
        walk_mut::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, statement: &mut WithStatement<'a>) {
        self.named.visit_with_statement(statement);
    }

    fn visit_call_expression(&mut self, call: &mut CallExpression<'a>) {
        self.named.count(call);
        walk_mut::walk_call_expression(self, call);
        let property = match &call.callee {
            Expression::StaticMemberExpression(member) => Some(member.property.name.as_str()),
            _ => None,
        };
        let mut callback_index = None;
        if matches!(property, Some("on" | "once" | "addListener"))
            && matches!(
                call.arguments.first(),
                Some(Argument::StringLiteral(event))
                    if matches!(event.value.as_str(), "request" | "upgrade" | "connection")
            )
        {
            callback_index = Some(1);
        } else if Self::callee_is(&call.callee, "createServer") {
            callback_index = call.arguments.iter().rposition(Self::callback_candidate);
        }
        let connection = matches!(call.arguments.first(), Some(Argument::StringLiteral(event)) if event.value == "connection");
        if let Some(index) = callback_index
            && let Some(argument) = call.arguments.get_mut(index)
        {
            self.wrap_argument(argument, connection.then_some("connection"));
        }
    }
}

struct CandidateNames<'s> {
    source: &'s str,
    /// Every identifier in the source that begins with `_`, which every
    /// generated name does. Asking the source whether it contains a name was
    /// a scan of the whole file per name, and names are allocated per
    /// function: the second quadratic cost in instrumenting a long file.
    underscored: HashSet<&'s str>,
    allocated: HashSet<String>,
    suffix: usize,
    /// Appended to every name, so output that shares a scope with other
    /// instrumented files cannot collide with theirs.
    namespace: String,
}

impl<'s> CandidateNames<'s> {
    fn new(source: &'s str) -> Self {
        Self::within(source, "")
    }

    fn within(source: &'s str, namespace: &str) -> Self {
        // Each word (a run of ASCII letters, digits, `_` and `$`) that begins
        // with `_`, found from one `_` to the next rather than by splitting
        // the whole file into words: any other byte, a non-ASCII one too,
        // ends a word.
        let identifier = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
        let bytes = source.as_bytes();
        let mut underscored = HashSet::default();
        let mut from = 0;
        while let Some(found) = bytes[from..].iter().position(|byte| *byte == b'_') {
            let start = from + found;
            let length = bytes[start..]
                .iter()
                .position(|byte| !identifier(*byte))
                .unwrap_or(bytes.len() - start);
            if start == 0 || !identifier(bytes[start - 1]) {
                underscored.insert(&source[start..start + length]);
            }
            from = start + length.max(1);
        }
        Self {
            source,
            underscored,
            allocated: HashSet::default(),
            suffix: 0,
            namespace: namespace.to_owned(),
        }
    }

    /// The same source and namespace with no name allocated yet: what
    /// `within` gives, without reading the source again.
    fn fresh(&self) -> Self {
        Self {
            source: self.source,
            underscored: self.underscored.clone(),
            allocated: HashSet::default(),
            suffix: 0,
            namespace: self.namespace.clone(),
        }
    }

    fn taken(&self, candidate: &str) -> bool {
        self.allocated.contains(candidate)
            || if candidate.starts_with('_') {
                self.underscored.contains(candidate)
            } else {
                self.source.contains(candidate)
            }
    }

    fn allocate(&mut self, base: &str) -> String {
        let mut number = itoa_buffer();
        loop {
            let mut candidate = String::with_capacity(base.len() + 4 + self.namespace.len());
            candidate.push_str(base);
            if self.suffix != 0 {
                candidate.push_str(
                    std::str::from_utf8(decimal(&mut number, self.suffix)).expect("digits"),
                );
            }
            candidate.push_str(&self.namespace);
            self.suffix += 1;
            if !self.taken(&candidate) {
                self.allocated.insert(candidate.clone());
                return candidate;
            }
        }
    }
}

struct ControlProbeV2Transformer<'a, 's> {
    ast: AstBuilder<'a>,
    decisions: &'s [CandidateDecision],
    /// Expressions used as values that are decisions, by span, each with the
    /// root of the tree whose evaluation records it.
    value_decisions: &'s HashMap<SpanKey, SpanKey>,
    /// Decisions applied below a tree root and not yet recorded there, with
    /// the shape their outcome is read back from.
    pending_values: HashMap<SpanKey, Vec<(AppliedDecision, ValueShape)>>,
    mcdc_begin: String,
    mcdc_condition: String,
    mcdc_end: String,
    /// The file's own decision end, bound to it: `end(decision, vector)`
    /// records the false outcome, `end(decision, vector, 1)` the true one.
    probe_end_v2: String,
    names: CandidateNames<'s>,
    scope_declarations: Vec<Vec<String>>,
    decision_index: usize,
    parameter_depth: usize,
    source_sensitive_functions: HashSet<SpanKey>,
    /// What goes around a statement whose false outcome is recorded after
    /// it: the statement that records it, and for a `do … while` one before
    /// the loop.
    after_statement: Option<(Option<Statement<'a>>, Statement<'a>)>,
    /// Their text: the statement before, if any, and the one after.
    after_text: Option<(Option<String>, String)>,
    /// The statement being visited is the body of a label, which has to stay
    /// on it: what goes after the statement goes after the label.
    label_body: bool,
    /// The statement being walked is a label's body: a `break` of that label
    /// in it goes to the statement after it.
    labelled: bool,
    /// The temporaries of a decision inside a parameter default, for the
    /// arrow that has to declare them around its conditional expression.
    inline_names: Option<Vec<String>>,
    source: &'a str,
    /// The text of the decisions' records: their temporaries' declarations,
    /// which go first in their body; their outcomes at the top of a branch
    /// or a loop's body; the block around a decided statement; and around
    /// an expression, a branch's record, a value's, a condition's.
    temporaries: crate::js_edits::Edits,
    entries: crate::js_edits::Edits,
    /// The braces of a block made of a branch's statement and its record.
    blocks: crate::js_edits::Edits,
    wraps: crate::js_edits::Edits,
    branches: crate::js_edits::Edits,
    values: crate::js_edits::Edits,
    conditions: crate::js_edits::Edits,
    /// The expressions a function of Supercov's runs in, with the
    /// temporaries it declares: its text waits for the selections' own
    /// temporaries there, which go first in it.
    frames: Vec<(Span, Vec<String>)>,
    /// The earlier transformers' wrappers, and how far the author's text of
    /// the expression being wrapped can reach: a wrapper of an earlier
    /// one's node in its place wraps the whole of that one's text.
    wrappers: crate::js_edits::Wrappers,
    bound: u32,
    /// The statement probe's block being walked, which holds one statement
    /// of the author's: a block of this transformer's around that statement
    /// goes inside it.
    probe_block: Option<Span>,
    /// The expression of the arrow whose body is about to be walked, where
    /// the function probe made `{probe;return expression;}` of it.
    arrow_body: Option<Span>,
    /// Where the author's statement before the one about to be visited ends
    /// without its `;`: a block made around the next one needs it.
    unterminated_before: Option<u32>,
}

/// A statement of the author's inside what this transformer and the
/// statement probe put in its place: itself, or the statement in a block
/// of Supercov's.
fn authored_statement<'s, 'a>(statement: &'s Statement<'a>) -> Option<&'s Statement<'a>> {
    if !crate::js_edits::is_supercovs(statement.span()) {
        return Some(statement);
    }
    match statement {
        Statement::BlockStatement(block) => block.body.iter().find_map(authored_statement),
        _ => None,
    }
}

/// The value the last of `statements` returns: an expression body Supercov
/// made a block of.
fn returned_value<'s, 'a>(statements: &'s [Statement<'a>]) -> Option<&'s Expression<'a>> {
    match statements.last() {
        Some(Statement::ReturnStatement(returned)) => returned.argument.as_ref(),
        _ => None,
    }
}

/// The author's property of an optional member, before it is wrapped. The
/// optional-chain probe, which runs first and skips what these passes skip,
/// put every optional member's object in a helper.
fn rebuilt_member_property(member: &ComputedMemberExpression<'_>) -> Option<Span> {
    (member.optional && !crate::js_edits::is_supercovs(member.expression.span()))
        .then(|| member.expression.span())
}

/// The copy prints such a member again once its author's property is
/// replaced rather than wrapped: `?.[` and `]` its own, the
/// author's space around the property gone.
fn record_rebuilt_member(
    edits: &mut crate::js_edits::Edits,
    member: &ComputedMemberExpression<'_>,
    property: Option<Span>,
    source: &str,
) {
    let Some(property) = property else {
        return;
    };
    if !crate::js_edits::is_supercovs(member.expression.span()) {
        return;
    }
    let object = authored_span(&member.object).expect("a member's object is the author's");
    let close = source[property.end as usize..]
        .find(']')
        .expect("the author's member closes its brackets");
    // A rebuilt member is an optional one.
    edits.replace(object.end, property.start, "?.[");
    edits.replace(property.end, property.end + close as u32 + 1, "]");
}

/// How far the author's text of each operand of `logical` can reach, inside
/// `bound`: the left one's to where the right one starts, the right one's to
/// where the expression ends.
fn operand_bounds(logical: &LogicalExpression<'_>, bound: u32) -> (u32, u32) {
    // The decision passes run on the author's expressions.
    let right = bound.min(logical.span.end);
    let left = authored_span(&logical.right).map_or(right, |span| span.start.min(right));
    (left, right)
}

/// How the code generator parenthesizes a decision's outcome read back from
/// its temporaries: `&` binds tighter than `^`, `^` than `|`, and an operand
/// on the right of its own operator keeps its parentheses.
fn shape_precedence(shape: &ValueShape) -> u8 {
    match shape {
        ValueShape::Condition(_) => 4,
        ValueShape::And(..) => 3,
        ValueShape::Not(_) => 2,
        ValueShape::Or(..) => 1,
    }
}

#[derive(Clone, Copy)]
struct DecisionPlan {
    index: usize,
    condition_count: usize,
    inline_frame: bool,
}

/// A decision whose conditions have been rewritten, and the temporaries its
/// outcome is recorded from.
struct AppliedDecision {
    index: usize,
    frame: String,
    values: Vec<String>,
    inline: bool,
    /// By outcome, false then true: the vector every evaluation that ends in
    /// it has, where there is only one. Such an outcome is recorded with that
    /// number rather than one computed from the temporaries, which then hold
    /// nothing anyone reads (`ValueShape::forced_vector`).
    forced: [Option<u64>; 2],
}

/// What a decision's caller reads of its temporaries besides the vectors.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DecisionReads {
    /// The values, for a decision whose outcome is read back from them once
    /// its tree has been evaluated (`record_value_outcomes`).
    Values,
    /// The frame, which says whether a test ran whose outcome is not yet
    /// recorded: an `if` without an `else`, a loop.
    Frame,
    /// Nothing: an `if` with an `else`, a conditional expression, where each
    /// outcome is recorded where its branch starts.
    Nothing,
}

impl<'a> ControlProbeV2Transformer<'a, '_> {
    fn enter_declaration_scope(&mut self) {
        self.scope_declarations.push(Vec::new());
    }

    fn leave_declaration_scope(&mut self) -> Vec<String> {
        self.scope_declarations
            .pop()
            .expect("program/function scope stack must remain balanced")
    }

    fn allocate_scratch(&mut self, base: &str) -> String {
        let name = self.names.allocate(base);
        self.scope_declarations
            .last_mut()
            .expect("a control decision must be inside a program or function body")
            .push(name.clone());
        name
    }

    fn scratch_for(&mut self, base: &str, inline: bool) -> String {
        if inline {
            self.names.allocate(base)
        } else {
            self.allocate_scratch(base)
        }
    }

    fn wrap_inline_frame(&self, expression: Expression<'a>, names: &[String]) -> Expression<'a> {
        let declarations = self.ast.vec_from_iter(names.iter().map(|name| {
            self.ast.variable_declarator(
                Span::default(),
                VariableDeclarationKind::Let,
                self.ast
                    .binding_pattern_binding_identifier(Span::default(), self.ast.ident(name)),
                NONE,
                None,
                false,
            )
        }));
        let body = self.ast.alloc_function_body(
            Span::default(),
            self.ast.vec(),
            self.ast.vec_from_array([
                Statement::VariableDeclaration(self.ast.alloc_variable_declaration(
                    Span::default(),
                    VariableDeclarationKind::Let,
                    declarations,
                    false,
                )),
                self.ast.statement_return(Span::default(), Some(expression)),
            ]),
        );
        let params = self.ast.alloc_formal_parameters(
            Span::default(),
            FormalParameterKind::ArrowFormalParameters,
            self.ast.vec(),
            NONE,
        );
        let arrow = self.ast.expression_arrow_function(
            Span::default(),
            false,
            false,
            NONE,
            params,
            NONE,
            body,
        );
        self.ast
            .expression_call(Span::default(), arrow, NONE, self.ast.vec(), false)
    }

    /// The text `wrap_inline_frame` puts around the expression at `span`:
    /// outside every other wrapper of the same text.
    fn record_inline_frame(&mut self, span: Span, names: &[String]) {
        self.frames.push((span, names.to_vec()));
    }

    /// The text `prepend_declarations` puts first in a body.
    fn record_declarations(
        &mut self,
        names: &[String],
        statements: &oxc_allocator::Vec<'a, Statement<'a>>,
        directives: &[oxc_ast::ast::Directive<'a>],
        end: u32,
    ) {
        if names.is_empty() {
            return;
        }
        if let Some(directive) = crate::js_edits::directives_end(directives, self.source) {
            self.temporaries.terminate(directive);
        }
        let text = format!("let {};", names.join(","));
        let at = statements
            .iter()
            .find_map(authored_statement)
            .map_or(end, crate::js_edits::statement_start);
        self.temporaries.statement(at, text);
    }

    fn prepend_declarations(
        &self,
        names: Vec<String>,
        statements: &mut oxc_allocator::Vec<'a, Statement<'a>>,
    ) {
        if names.is_empty() {
            return;
        }
        let declarators = self.ast.vec_from_iter(names.into_iter().map(|name| {
            self.ast.variable_declarator(
                Span::default(),
                VariableDeclarationKind::Let,
                self.ast
                    .binding_pattern_binding_identifier(Span::default(), self.ast.ident(&name)),
                NONE,
                None,
                false,
            )
        }));
        statements.insert(
            0,
            Statement::VariableDeclaration(self.ast.alloc_variable_declaration(
                Span::default(),
                VariableDeclarationKind::Let,
                declarators,
                false,
            )),
        );
    }

    fn identifier(&self, name: &str) -> Expression<'a> {
        self.ast
            .expression_identifier(Span::default(), self.ast.ident(name))
    }

    fn assignment_target(&self, name: &str) -> AssignmentTarget<'a> {
        let target = self
            .ast
            .simple_assignment_target_assignment_target_identifier(
                Span::default(),
                self.ast.ident(name),
            );
        AssignmentTarget::from(target)
    }

    fn number(&self, value: u64) -> Expression<'a> {
        self.ast.expression_numeric_literal(
            Span::default(),
            value as f64,
            None,
            NumberBase::Decimal,
        )
    }

    fn string(&self, value: &str) -> Expression<'a> {
        self.ast
            .expression_string_literal(Span::default(), self.ast.str(value), None)
    }

    fn assign(&self, name: &str, value: Expression<'a>) -> Expression<'a> {
        self.ast.expression_assignment(
            Span::default(),
            AssignmentOperator::Assign,
            self.assignment_target(name),
            value,
        )
    }

    /// One condition of a decision, as `(_f += w, _v = C)`.
    ///
    /// The assignment comes last because TypeScript narrows through an
    /// assignment's right side and through a comma's last operand, and through
    /// nothing else here. The condition used to end in its temporary
    /// (`(_v = C, _f += …, _v)`), which narrows nothing: `if (client) return
    /// client` returned `Client | null`, and a file that Supercov never
    /// touched failed to compile against the widened type.
    ///
    /// The first condition carries the decision's bookkeeping, since a comma
    /// around the whole decision would hide its `&&` and `||` from the same
    /// analysis: the frame starts at this condition's weight, and the other
    /// conditions' temporaries are cleared, so one that is not evaluated adds
    /// nothing when the outcome is recorded.
    fn instrument_condition(
        &mut self,
        expression: Expression<'a>,
        applied: &AppliedDecision,
        index: usize,
    ) -> Expression<'a> {
        // An earlier transformer's sequence is printed in its own.
        let (span, slot) = self.authored(&expression);
        let sequence = !slot && matches!(expression, Expression::SequenceExpression(_));
        self.record_condition(span, slot, sequence, applied, index);
        let mut steps = self.ast.vec();
        // A decision whose every vector is known from its outcome keeps no
        // values: its one condition sets the frame, if anything reads it, and
        // stays as written, last, where it narrows.
        let Some(value) = applied.values.get(index) else {
            if applied.frame.is_empty() {
                return expression;
            }
            steps.push(self.assign(&applied.frame, self.number(1)));
            steps.push(expression);
            return self.ast.expression_sequence(Span::default(), steps);
        };
        if index == 0 {
            steps.push(self.assign(&applied.frame, self.number(1)));
            // A decision that keeps its values has two conditions at least:
            // a lone condition keeps none, and a value decision is compound.
            steps.extend(
                applied.values[1..]
                    .iter()
                    .map(|name| self.assign(name, self.number(0))),
            );
        } else {
            steps.push(self.ast.expression_assignment(
                Span::default(),
                AssignmentOperator::Addition,
                self.assignment_target(&applied.frame),
                self.number(3_u64.pow(index as u32)),
            ));
        }
        steps.push(self.assign(value, expression));
        self.ast.expression_sequence(Span::default(), steps)
    }

    fn instrument_conditions(
        &mut self,
        expression: &mut Expression<'a>,
        applied: &AppliedDecision,
        next_index: &mut usize,
    ) {
        match expression {
            Expression::ParenthesizedExpression(parenthesized) => {
                self.instrument_conditions(&mut parenthesized.expression, applied, next_index)
            }
            Expression::LogicalExpression(logical)
                if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
            {
                let (left, right) = operand_bounds(logical, self.bound);
                let outer = std::mem::replace(&mut self.bound, left);
                self.instrument_conditions(&mut logical.left, applied, next_index);
                self.bound = right;
                self.instrument_conditions(&mut logical.right, applied, next_index);
                self.bound = outer;
            }
            Expression::UnaryExpression(unary)
                if unary.operator.is_not() && has_compound_boolean_decision(&unary.argument) =>
            {
                self.instrument_conditions(&mut unary.argument, applied, next_index);
            }
            _ => {
                let index = *next_index;
                *next_index += 1;
                let original = expression.take_in(self.ast.allocator);
                *expression = self.instrument_condition(original, applied, index);
            }
        }
    }

    /// The text `instrument_condition` puts around a condition.
    fn record_condition(
        &mut self,
        span: Span,
        slot: bool,
        sequence: bool,
        applied: &AppliedDecision,
        index: usize,
    ) {
        // A comma expression is the one condition an operand of a comma or
        // an assignment's value keeps its parentheses around.
        let (left, right) = if sequence { ("(", ")") } else { ("", "") };
        let Some(value) = applied.values.get(index) else {
            if !applied.frame.is_empty() {
                self.conditions.wrap(
                    span.start,
                    span.end,
                    &format!("(({}=1),{left}", applied.frame),
                    &format!("{right})"),
                    slot,
                );
            }
            return;
        };
        let mut open = String::from("((");
        if index == 0 {
            open.push_str(&applied.frame);
            open.push_str("=1),");
            applied.values[1..].iter().for_each(|name| {
                open.push('(');
                open.push_str(name);
                open.push_str("=0),");
            });
        } else {
            open.push_str(&applied.frame);
            open.push_str("+=");
            open.push_str(&crate::js_edits::number(3_usize.pow(index as u32)));
            open.push_str("),");
        }
        open.push('(');
        open.push_str(value);
        open.push('=');
        open.push_str(left);
        self.conditions
            .wrap(span.start, span.end, &open, &format!("{right}))"), slot);
    }

    /// `encoded`, as the code generator prints it.
    fn encoded_text(&self, applied: &AppliedDecision) -> String {
        let mut text = applied.frame.clone();
        applied.values.iter().enumerate().for_each(|(index, name)| {
            if index == 0 {
                text.push_str("+ +!!");
            } else {
                text.push('+');
                text.push_str(&crate::js_edits::number(3_usize.pow(index as u32)));
                text.push_str("*+!!");
            }
            text.push_str(name);
        });
        text
    }

    /// `shape_bits`, as the code generator prints it.
    fn shape_text(&self, shape: &ValueShape, applied: &AppliedDecision) -> String {
        let operand = |inner: &ValueShape, right: bool, outer: u8| {
            let text = self.shape_text(inner, applied);
            let precedence = shape_precedence(inner);
            if precedence < outer || (right && precedence == outer) {
                format!("({text})")
            } else {
                text
            }
        };
        match shape {
            ValueShape::Condition(index) => format!("+!!{}", applied.values[*index]),
            ValueShape::And(left, right) => {
                format!("{}&{}", operand(left, false, 3), operand(right, true, 3))
            }
            ValueShape::Or(left, right) => {
                format!("{}|{}", operand(left, false, 1), operand(right, true, 1))
            }
            ValueShape::Not(inner) => format!("1^{}", operand(inner, true, 2)),
        }
    }

    /// `outcome`, as the code generator prints it.
    fn outcome_text(&self, applied: &AppliedDecision, outcome: bool) -> String {
        let vector = match applied.forced[usize::from(outcome)] {
            Some(vector) => crate::js_edits::number(vector as usize),
            None => self.encoded_text(applied),
        };
        format!(
            "{}({},{vector}{})",
            self.probe_end_v2,
            crate::js_edits::number(applied.index),
            if outcome { ",1" } else { "" }
        )
    }

    /// `settled`, as the code generator prints it.
    fn settled_text(&self, applied: &AppliedDecision) -> String {
        format!("{},{}=0", self.outcome_text(applied, true), applied.frame)
    }

    /// The author's text an expression is, and whether it is a node of an
    /// earlier transformer's there, which a wrapper then goes outside of.
    fn authored(&mut self, expression: &Expression<'a>) -> (Span, bool) {
        let slot = crate::js_edits::is_supercovs(expression.span());
        // A wrapper of an earlier transformer's holds the author's expression.
        let span = authored_span(expression).expect("a decision's expression is the author's");
        if !slot {
            return (span, false);
        }
        let end = self.wrappers.extent(span.start, span.end, self.bound);
        (Span::new(span.start, end), true)
    }

    /// The text `prepend_statement` puts at the head of `body`.
    fn record_prepend(&mut self, body: &Statement<'a>, text: String) {
        use crate::js_edits::statement_start;
        let Statement::BlockStatement(block) = body else {
            // Made a block of the two: the body is the author's `;`, the
            // statement probe having made a block of any other.
            let start = statement_start(body);
            let end = body.span().end;
            self.blocks.open(start, "{");
            self.entries.statement(start, text);
            self.blocks.close(start, end, "}");
            return;
        };
        let first = block.body.iter().find_map(authored_statement);
        // In the author's block, or the statement probe's or this
        // transformer's around one statement: before what was there. A block
        // of Supercov's is around an author's statement, so one with none is
        // the author's empty block: before its `}`.
        let Some(first) = first else {
            self.entries.statement(block.span.end - 1, text);
            return;
        };
        self.entries.statement(statement_start(first), text);
    }

    /// The block `visit_statement` makes around a decided statement: inside
    /// the statement probe's block around the same statement.
    fn record_around(&mut self, statement: &Statement<'a>, before: Option<String>, after: String) {
        let span = statement.span();
        let start = crate::js_edits::statement_start(statement);
        self.wraps.open(start, "{");
        if let Some(before) = before {
            self.wraps.statement(start, before);
        }
        if crate::js_edits::unterminated(statement, self.source) {
            self.wraps.terminate(span.end);
        }
        self.wraps.close(start, span.end, "}");
        self.wraps.close_statement_with(span.end, start, after);
    }

    /// The decision's vector in base 3, from its temporaries: nothing for a
    /// condition that was not evaluated, its weight for a false one, twice
    /// that for a true one. `_f` holds the weights of the conditions that
    /// were evaluated; `+!!_v` adds the second for each true one.
    fn encoded(&self, applied: &AppliedDecision) -> Expression<'a> {
        // A decision has a condition at least.
        let frame = self.identifier(&applied.frame);
        applied
            .values
            .iter()
            .enumerate()
            .fold(frame, |sum, (index, name)| {
                let truth = self.ast.expression_unary(
                    Span::default(),
                    UnaryOperator::UnaryPlus,
                    self.ast.expression_unary(
                        Span::default(),
                        UnaryOperator::LogicalNot,
                        self.ast.expression_unary(
                            Span::default(),
                            UnaryOperator::LogicalNot,
                            self.identifier(name),
                        ),
                    ),
                );
                let term = if index == 0 {
                    truth
                } else {
                    self.ast.expression_binary(
                        Span::default(),
                        self.number(3_u64.pow(index as u32)),
                        BinaryOperator::Multiplication,
                        truth,
                    )
                };
                self.ast
                    .expression_binary(Span::default(), sum, BinaryOperator::Addition, term)
            })
    }

    /// `mcdcEndV2(file, decision, vector, outcome)`, where the outcome is
    /// known from where the call stands: the branch that was taken.
    /// The decisions used as values in one `&&`/`||` tree, recorded once the
    /// tree has been evaluated: `(_f = 0, _v0 = 0, .., _r = tree, end(..),
    /// _r)`. The tree stays whole -- a coverage tool the tests run counts it
    /// as one branch, and TypeScript narrows across it as written -- and the
    /// assignment keeps its value and its type. Each outcome is read back
    /// from the decision's own temporaries with `&`, `|` and `^`, which no
    /// tool counts as a branch; a decision the evaluation did not reach was
    /// reset to nothing, and the runtime records no vector for it.
    fn record_value_outcomes(
        &mut self,
        expression: &mut Expression<'a>,
        pending: Vec<(AppliedDecision, ValueShape)>,
    ) {
        let inline = pending.iter().any(|(applied, _)| applied.inline);
        let result = self.scratch_for("_scR", inline);
        let (span, slot) = self.authored(expression);
        let mut open = String::from("((");
        let mut close = String::from(")");
        pending.iter().for_each(|(applied, shape)| {
            open.push('(');
            open.push_str(&applied.frame);
            open.push_str("=0),");
            applied.values.iter().for_each(|name| {
                open.push('(');
                open.push_str(name);
                open.push_str("=0),");
            });
            close.push(',');
            close.push_str(&format!(
                "{}({},{},{})",
                self.probe_end_v2,
                crate::js_edits::number(applied.index),
                self.encoded_text(applied),
                self.shape_text(shape, applied)
            ));
        });
        open.push('(');
        open.push_str(&result);
        open.push('=');
        close.push(',');
        close.push_str(&result);
        close.push_str("))");
        self.values.wrap(span.start, span.end, &open, &close, slot);
        // The decision that left the tree pending, at least, each with a
        // condition at least.
        let mut steps = self
            .ast
            .vec_from_iter(pending.iter().flat_map(|(applied, _)| {
                std::iter::once(self.assign(&applied.frame, self.number(0))).chain(
                    applied
                        .values
                        .iter()
                        .map(|name| self.assign(name, self.number(0))),
                )
            }));
        let value = expression.take_in(self.ast.allocator);
        steps.push(self.assign(&result, value));
        let mut names = Vec::new();
        pending.iter().for_each(|(applied, shape)| {
            // The outcome as 0 or 1, which the end reads as false or true.
            let truth = self.shape_bits(shape, applied);
            steps.push(self.end_call(applied.index, self.encoded(applied), Some(truth)));
            if applied.inline {
                names.push(applied.frame.clone());
                names.extend(applied.values.iter().cloned());
            }
        });
        steps.push(self.identifier(&result));
        let observed = self.ast.expression_parenthesized(
            Span::default(),
            self.ast.expression_sequence(Span::default(), steps),
        );
        *expression = if inline {
            names.push(result);
            self.record_inline_frame(span, &names);
            self.wrap_inline_frame(observed, &names)
        } else {
            observed
        };
    }

    /// A decision's outcome from its temporaries, as 0 or 1: a condition that
    /// was not evaluated reads 0, which is never what decided the outcome.
    fn shape_bits(&self, shape: &ValueShape, applied: &AppliedDecision) -> Expression<'a> {
        let binary = |left, operator, right| {
            self.ast.expression_parenthesized(
                Span::default(),
                self.ast
                    .expression_binary(Span::default(), left, operator, right),
            )
        };
        match shape {
            ValueShape::Condition(index) => self.ast.expression_unary(
                Span::default(),
                UnaryOperator::UnaryPlus,
                self.ast.expression_unary(
                    Span::default(),
                    UnaryOperator::LogicalNot,
                    self.ast.expression_unary(
                        Span::default(),
                        UnaryOperator::LogicalNot,
                        self.identifier(&applied.values[*index]),
                    ),
                ),
            ),
            ValueShape::And(left, right) => binary(
                self.shape_bits(left, applied),
                BinaryOperator::BitwiseAnd,
                self.shape_bits(right, applied),
            ),
            ValueShape::Or(left, right) => binary(
                self.shape_bits(left, applied),
                BinaryOperator::BitwiseOR,
                self.shape_bits(right, applied),
            ),
            ValueShape::Not(inner) => binary(
                self.number(1),
                BinaryOperator::BitwiseXOR,
                self.shape_bits(inner, applied),
            ),
        }
    }

    fn outcome(&self, applied: &AppliedDecision, outcome: bool) -> Expression<'a> {
        // Where the outcome says which conditions were evaluated and what
        // each was, the vector is that number: what the temporaries would sum
        // to at every evaluation that reaches this call.
        let vector = match applied.forced[usize::from(outcome)] {
            Some(vector) => self.number(vector),
            None => self.encoded(applied),
        };
        self.end_call(applied.index, vector, outcome.then(|| self.number(1)))
    }

    /// `end(decision, vector)` for a false outcome, `end(decision, vector,
    /// outcome)` otherwise: the file's own decision end, which records what
    /// `mcdcEndV2(file, decision, vector, outcome)` does. A missing outcome is
    /// false, and `1` true, as a boolean literal was: shorter in every
    /// outcome of every decision a page parses.
    fn end_call(
        &self,
        decision: usize,
        vector: Expression<'a>,
        outcome: Option<Expression<'a>>,
    ) -> Expression<'a> {
        let mut arguments = self.ast.vec_from_array([
            Argument::from(self.number(decision as u64)),
            Argument::from(vector),
        ]);
        arguments.extend(outcome.map(Argument::from));
        self.ast.expression_call(
            Span::default(),
            self.identifier(&self.probe_end_v2),
            NONE,
            arguments,
            false,
        )
    }

    /// Put `first` at the head of a branch or a loop body, making it a block
    /// if it is a single statement.
    fn prepend_statement(&mut self, body: &mut Statement<'a>, first: Statement<'a>, text: String) {
        self.record_prepend(body, text);
        if let Statement::BlockStatement(block) = body {
            block.body.insert(0, first);
            return;
        }
        let original = body.take_in(self.ast.allocator);
        *body = self
            .ast
            .statement_block(Span::default(), self.ast.vec_from_array([first, original]));
    }

    /// What records the true outcome where the false one is recorded after
    /// the statement: `mcdcEndV2(…, true), _f = 0`. The frame is at least 1
    /// once a test has run, so cleared it says the outcome has been recorded.
    fn settled(&self, applied: &AppliedDecision) -> Expression<'a> {
        self.ast.expression_sequence(
            Span::default(),
            self.ast.vec_from_array([
                self.outcome(applied, true),
                self.assign(&applied.frame, self.number(0)),
            ]),
        )
    }

    fn when_unsettled(&self, applied: &AppliedDecision, record: Expression<'a>) -> Statement<'a> {
        self.ast.statement_expression(
            Span::default(),
            self.ast.expression_logical(
                Span::default(),
                self.identifier(&applied.frame),
                LogicalOperator::And,
                record,
            ),
        )
    }

    /// Record the false outcome after the statement, when nothing runs for
    /// it inside: an `if` without an `else`, a loop its test ended.
    ///
    /// An `else` made for the call would be a branch of its own to a coverage
    /// tool the tests run, and the `if` would end at a brace nobody wrote:
    /// istanbul lost the statement and its implicit `else` with it. A `break`
    /// leaves a loop from its body, where the outcome is already recorded.
    fn record_false_after(&mut self, applied: &AppliedDecision, before: Option<Statement<'a>>) {
        let after = self.when_unsettled(applied, self.outcome(applied, false));
        self.after_text = Some((
            before.is_some().then(|| format!("{}=0;", applied.frame)),
            format!("{}&&{};", applied.frame, self.outcome_text(applied, false)),
        ));
        self.after_statement = Some((before, after));
    }

    /// A loop's true outcome is recorded where its body starts.
    fn loop_outcomes(
        &mut self,
        body: &mut Statement<'a>,
        applied: &AppliedDecision,
        tested_after: bool,
    ) {
        if !tested_after {
            let entered = self
                .ast
                .statement_expression(Span::default(), self.settled(applied));
            let text = format!("{};", self.settled_text(applied));
            self.prepend_statement(body, entered, text);
            self.record_false_after(applied, None);
            return;
        }
        // A `do … while` body runs before its test: the frame says whether a
        // test came before this iteration. It is cleared before the loop,
        // because a test that threw the last time the loop ran left it set.
        let entered = self.when_unsettled(applied, self.settled(applied));
        let text = format!("{}&&({});", applied.frame, self.settled_text(applied));
        self.prepend_statement(body, entered, text);
        let before = self
            .ast
            .statement_expression(Span::default(), self.assign(&applied.frame, self.number(0)));
        self.record_false_after(applied, Some(before));
    }

    fn instrument_condition_v1(
        &self,
        expression: Expression<'a>,
        frame_name: &str,
        index: usize,
    ) -> Expression<'a> {
        self.ast.expression_call(
            Span::default(),
            self.identifier(&self.mcdc_condition),
            NONE,
            self.ast.vec_from_array([
                Argument::from(self.identifier(frame_name)),
                Argument::from(self.number(index as u64)),
                Argument::from(expression),
            ]),
            false,
        )
    }

    fn instrument_conditions_v1(
        &mut self,
        expression: &mut Expression<'a>,
        frame_name: &str,
        next_index: &mut usize,
    ) {
        match expression {
            Expression::ParenthesizedExpression(parenthesized) => {
                self.instrument_conditions_v1(&mut parenthesized.expression, frame_name, next_index)
            }
            Expression::LogicalExpression(logical)
                if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
            {
                let (left, right) = operand_bounds(logical, self.bound);
                let outer = std::mem::replace(&mut self.bound, left);
                self.instrument_conditions_v1(&mut logical.left, frame_name, next_index);
                self.bound = right;
                self.instrument_conditions_v1(&mut logical.right, frame_name, next_index);
                self.bound = outer;
            }
            Expression::UnaryExpression(unary)
                if unary.operator.is_not() && has_compound_boolean_decision(&unary.argument) =>
            {
                self.instrument_conditions_v1(&mut unary.argument, frame_name, next_index);
            }
            _ => {
                let index = *next_index;
                *next_index += 1;
                // `mcdcCondition(frame, index, condition)`: a comma
                // expression of the author's is an argument in parentheses.
                let (span, slot) = self.authored(expression);
                let sequence = !slot && matches!(expression, Expression::SequenceExpression(_));
                let (left, right) = if sequence { ("(", ")") } else { ("", "") };
                self.conditions.wrap(
                    span.start,
                    span.end,
                    &format!(
                        "{}({frame_name},{},{left}",
                        self.mcdc_condition,
                        crate::js_edits::number(index)
                    ),
                    &format!("{right})"),
                    slot,
                );
                let original = expression.take_in(self.ast.allocator);
                *expression = self.instrument_condition_v1(original, frame_name, index);
            }
        }
    }

    fn reserve_decision(&mut self, test: &Expression<'a>) -> DecisionPlan {
        let mut condition_spans = Vec::new();
        collect_conditions(test, &mut condition_spans);
        let plan = DecisionPlan {
            index: self.decision_index,
            condition_count: condition_spans.len(),
            inline_frame: self.parameter_depth > 0,
        };
        self.decision_index += 1;
        plan
    }

    /// Rewrite a decision's conditions. What records the outcome is left to
    /// the caller, which knows the branches; a decision too wide for the
    /// encoding keeps the call-based form and returns nothing.
    fn apply_decision(
        &mut self,
        test: &mut Expression<'a>,
        plan: DecisionPlan,
        reads: DecisionReads,
    ) -> Option<AppliedDecision> {
        if plan.condition_count > 32 {
            let frame_name = self.scratch_for("_scF", plan.inline_frame);
            // The test's own place, before its conditions are wrapped.
            let (span, slot) = self.authored(test);
            let mut next_index = 0;
            self.instrument_conditions_v1(test, &frame_name, &mut next_index);
            debug_assert_eq!(next_index, plan.condition_count);

            let decision = &self.decisions[plan.index];
            // In parentheses wherever it is: a comma in a test is the one
            // that needs them, and around the others they change nothing.
            let open = format!(
                "(({frame_name}={}({},{})),{}({frame_name},",
                self.mcdc_begin,
                crate::js_edits::string(&decision.id),
                crate::js_edits::number(decision.conditions.len()),
                self.mcdc_end,
            );
            self.conditions
                .wrap(span.start, span.end, &open, "))", slot);
            if plan.inline_frame {
                self.record_inline_frame(span, std::slice::from_ref(&frame_name));
            }
            let decision = &self.decisions[plan.index];
            let begin = self.ast.expression_call(
                Span::default(),
                self.identifier(&self.mcdc_begin),
                NONE,
                self.ast.vec_from_array([
                    Argument::from(self.string(&decision.id)),
                    Argument::from(self.number(decision.conditions.len() as u64)),
                ]),
                false,
            );
            let assign_frame = self.ast.expression_assignment(
                Span::default(),
                AssignmentOperator::Assign,
                self.assignment_target(&frame_name),
                begin,
            );
            let instrumented = test.take_in(self.ast.allocator);
            let end = self.ast.expression_call(
                Span::default(),
                self.identifier(&self.mcdc_end),
                NONE,
                self.ast.vec_from_array([
                    Argument::from(self.identifier(&frame_name)),
                    Argument::from(instrumented),
                ]),
                false,
            );
            let observed = self.ast.expression_sequence(
                Span::default(),
                self.ast.vec_from_array([assign_frame, end]),
            );
            *test = if plan.inline_frame {
                self.wrap_inline_frame(observed, &[frame_name])
            } else {
                observed
            };
            return None;
        }

        // Numbered as `instrument_conditions` numbers them, on the same tree.
        let shape = value_shape(test, &mut 0);
        let forced = [shape.forced_vector(false), shape.forced_vector(true)];
        // Both outcomes forced: one condition, whose value is the outcome.
        // Nothing reads its value, and the frame only where the caller does.
        let keeps_values = reads == DecisionReads::Values || forced.contains(&None);
        let frame = if keeps_values || reads == DecisionReads::Frame {
            self.scratch_for("_scF", plan.inline_frame)
        } else {
            String::new()
        };
        let values = if keeps_values {
            (0..plan.condition_count)
                .map(|_| self.scratch_for("_scV", plan.inline_frame))
                .collect()
        } else {
            Vec::new()
        };
        let applied = AppliedDecision {
            index: plan.index,
            frame,
            values,
            inline: plan.inline_frame,
            forced: if reads == DecisionReads::Values {
                [None, None]
            } else {
                forced
            },
        };
        let mut next_index = 0;
        self.instrument_conditions(test, &applied, &mut next_index);
        debug_assert_eq!(
            next_index,
            plan.condition_count,
            "decision at {:?}",
            test.span()
        );
        Some(applied)
    }
}

impl<'a> VisitMut<'a> for ControlProbeV2Transformer<'a, '_> {
    fn visit_program(&mut self, program: &mut Program<'a>) {
        self.enter_declaration_scope();
        walk_mut::walk_program(self, program);
        let declarations = self.leave_declaration_scope();
        self.record_declarations(
            &declarations,
            &program.body,
            &program.directives,
            program.span.end,
        );
        self.prepend_declarations(declarations, &mut program.body);
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody<'a>) {
        let arrow_body = self.arrow_body.take();
        self.enter_declaration_scope();
        walk_mut::walk_function_body(self, body);
        let declarations = self.leave_declaration_scope();
        if let Some(span) = arrow_body
            && !declarations.is_empty()
        {
            // In the function probe's block, before its probe.
            self.temporaries
                .statement(span.start, format!("let {};", declarations.join(",")));
        } else {
            self.record_declarations(
                &declarations,
                &body.statements,
                &body.directives,
                body.span.end - 1,
            );
        }
        self.prepend_declarations(declarations, &mut body.statements);
    }

    fn visit_function(&mut self, function: &mut Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        let outer_parameter_depth = self.parameter_depth;
        self.parameter_depth = 0;
        walk_mut::walk_function(self, function, flags);
        self.parameter_depth = outer_parameter_depth;
    }

    fn visit_arrow_function_expression(&mut self, function: &mut ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        let outer_parameter_depth = self.parameter_depth;
        self.parameter_depth = 0;
        let statements = &function.body.statements;
        self.arrow_body = if statements
            .iter()
            .all(|statement| crate::js_edits::is_supercovs(statement.span()))
            && let Some(argument) = returned_value(statements)
            && !crate::js_edits::is_supercovs(argument.span())
        {
            Some(argument.span())
        } else {
            None
        };
        walk_mut::walk_arrow_function_expression(self, function);
        self.parameter_depth = outer_parameter_depth;
    }

    fn visit_formal_parameters(&mut self, parameters: &mut FormalParameters<'a>) {
        self.parameter_depth += 1;
        walk_mut::walk_formal_parameters(self, parameters);
        self.parameter_depth -= 1;
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &mut WithStatement<'a>) {}

    // A statement whose false outcome is recorded after it becomes a block
    // of the two, so it can stand wherever one statement can. A label stays
    // on its statement, where `break` and `continue` look for it, and the
    // block goes around the outermost label.
    fn visit_statements(&mut self, statements: &mut oxc_allocator::Vec<'a, Statement<'a>>) {
        let mut previous = None;
        for statement in statements.iter_mut() {
            self.unterminated_before = previous;
            self.visit_statement(statement);
            // A probe between them may be merged away: the statement before
            // is the author's before it.
            if crate::js_edits::is_supercovs(statement.span())
                && matches!(statement, Statement::ExpressionStatement(_))
            {
                continue;
            }
            previous = (!crate::js_edits::is_supercovs(statement.span())
                && crate::js_edits::unterminated(statement, self.source))
            .then(|| statement.span().end);
        }
        self.unterminated_before = None;
    }

    fn visit_statement(&mut self, statement: &mut Statement<'a>) {
        let unterminated_before = self.unterminated_before.take();
        let label_body = self.label_body;
        self.label_body = matches!(statement, Statement::LabeledStatement(_));
        self.labelled = label_body;
        walk_mut::walk_statement(self, statement);
        self.label_body = false;
        if label_body {
            return;
        }
        if let Some((before, after)) = self.after_statement.take() {
            let (before_text, after_text) = self
                .after_text
                .take()
                .expect("the text of what goes around a decided statement");
            if let Some(end) = unterminated_before {
                self.wraps.terminate(end);
            }
            self.record_around(statement, before_text, after_text);
            let decided = statement.take_in(self.ast.allocator);
            let mut recorded = self.ast.vec_with_capacity(3);
            recorded.extend(before);
            recorded.push(decided);
            recorded.push(after);
            *statement = self.ast.statement_block(Span::default(), recorded);
        }
    }

    fn visit_block_statement(&mut self, block: &mut oxc_ast::ast::BlockStatement<'a>) {
        let probes = !crate::js_edits::is_supercovs(block.span)
            && self.source.as_bytes().get(block.span.start as usize) != Some(&b'{');
        let outer = std::mem::replace(&mut self.probe_block, probes.then_some(block.span));
        walk_mut::walk_block_statement(self, block);
        self.probe_block = outer;
    }

    // A static block is a scope of its own for the temporaries: inside a
    // parameter default there is no function body between it and the
    // parameter list, and a statement cannot be wrapped in an arrow.
    fn visit_static_block(&mut self, block: &mut oxc_ast::ast::StaticBlock<'a>) {
        let outer_parameter_depth = self.parameter_depth;
        self.parameter_depth = 0;
        self.enter_declaration_scope();
        walk_mut::walk_static_block(self, block);
        let declarations = self.leave_declaration_scope();
        self.record_declarations(&declarations, &block.body, &[], block.span.end - 1);
        self.prepend_declarations(declarations, &mut block.body);
        self.parameter_depth = outer_parameter_depth;
    }

    fn visit_computed_member_expression(&mut self, member: &mut ComputedMemberExpression<'a>) {
        let property = rebuilt_member_property(member);
        walk_mut::walk_computed_member_expression(self, member);
        record_rebuilt_member(&mut self.values, member, property, self.source);
    }

    fn visit_expression(&mut self, expression: &mut Expression<'a>) {
        let span = expression.span();
        let key = span_key(span);
        let value = self.value_decisions.get(&key).copied().map(|root| {
            let mut next = 0;
            (
                root,
                self.reserve_decision(expression),
                value_shape(expression, &mut next),
            )
        });
        let is_root = self.value_decisions.values().any(|root| *root == key);
        walk_mut::walk_expression(self, expression);
        // Only `visit_conditional_expression` sets the names, at its end, and
        // only `walk_expression` calls it: the expression is that conditional.
        if let Some(names) = self.inline_names.take() {
            self.record_inline_frame(span, &names);
            let conditional = expression.take_in(self.ast.allocator);
            *expression = self.wrap_inline_frame(conditional, &names);
        }
        // A value decision has at most 32 conditions, and so is applied.
        if let Some((root, plan, shape)) = value {
            let applied = self
                .apply_decision(expression, plan, DecisionReads::Values)
                .expect("a value decision fits the encoding");
            self.pending_values
                .entry(root)
                .or_default()
                .push((applied, shape));
        }
        if is_root {
            let pending = self.pending_values.remove(&key).expect(
                "a value tree's root is visited after the decisions inside it, each of which leaves its value pending",
            );
            self.record_value_outcomes(expression, pending);
        }
    }

    fn visit_if_statement(&mut self, statement: &mut IfStatement<'a>) {
        let plan = decision_outcome_is_variable(&statement.test)
            .then(|| self.reserve_decision(&statement.test));
        self.visit_expression(&mut statement.test);
        // A guard, `if (x) return;`, whose consequent never runs to its end:
        // the statement after it runs exactly when the test was false, so
        // the false outcome is recorded there with no frame to say so. Not
        // the body of a label, which `break` in the consequent would leave
        // for the statement after it.
        let guard = statement.alternate.is_none()
            && !std::mem::take(&mut self.labelled)
            && never_completes(&statement.consequent);
        let reads = if statement.alternate.is_some() || guard {
            DecisionReads::Nothing
        } else {
            DecisionReads::Frame
        };
        let applied = plan.and_then(|plan| self.apply_decision(&mut statement.test, plan, reads));
        self.visit_statement(&mut statement.consequent);
        if let Some(alternate) = &mut statement.alternate {
            self.visit_statement(alternate);
        }
        let Some(applied) = applied else {
            return;
        };
        if guard {
            let taken = self
                .ast
                .statement_expression(Span::default(), self.outcome(&applied, true));
            let text = format!("{};", self.outcome_text(&applied, true));
            self.prepend_statement(&mut statement.consequent, taken, text);
            self.after_text = Some((None, format!("1&&{};", self.outcome_text(&applied, false))));
            let skipped = self.ast.statement_expression(
                Span::default(),
                self.ast.expression_logical(
                    Span::default(),
                    self.number(1),
                    LogicalOperator::And,
                    self.outcome(&applied, false),
                ),
            );
            self.after_statement = Some((None, skipped));
            return;
        }
        let Some(alternate) = &mut statement.alternate else {
            let taken = self
                .ast
                .statement_expression(Span::default(), self.settled(&applied));
            let text = format!("{};", self.settled_text(&applied));
            self.prepend_statement(&mut statement.consequent, taken, text);
            self.record_false_after(&applied, None);
            return;
        };
        let skipped = self
            .ast
            .statement_expression(Span::default(), self.outcome(&applied, false));
        let text = format!("{};", self.outcome_text(&applied, false));
        self.prepend_statement(alternate, skipped, text);
        let taken = self
            .ast
            .statement_expression(Span::default(), self.outcome(&applied, true));
        let text = format!("{};", self.outcome_text(&applied, true));
        self.prepend_statement(&mut statement.consequent, taken, text);
    }

    fn visit_conditional_expression(&mut self, expression: &mut ConditionalExpression<'a>) {
        let plan = decision_outcome_is_variable(&expression.test)
            .then(|| self.reserve_decision(&expression.test));
        self.visit_expression(&mut expression.test);
        let applied = plan.and_then(|plan| {
            self.apply_decision(&mut expression.test, plan, DecisionReads::Nothing)
        });
        let outer = self.bound;
        self.bound = authored_span(&expression.alternate).map_or(outer, |span| span.start);
        let consequent = self.authored(&expression.consequent);
        // The decision passes run on the author's expressions.
        self.bound = outer.min(expression.span.end);
        let alternate = self.authored(&expression.alternate);
        self.bound = outer;
        let spans = [consequent, alternate];
        self.visit_expression(&mut expression.consequent);
        self.visit_expression(&mut expression.alternate);
        let Some(applied) = applied else {
            return;
        };
        // A coverage tool the tests run reads where a branch starts from the
        // source map, and the printer maps neither a sequence nor a call:
        // the branch started at whatever token came before it. `void` is
        // mapped, and here it is mapped to the branch's own start.
        [
            (&mut expression.consequent, true),
            (&mut expression.alternate, false),
        ]
        .into_iter()
        .zip(spans)
        .for_each(|((branch, outcome), span)| {
            let value = branch.take_in(self.ast.allocator);
            let start = value.span().start;
            self.branches.wrap(
                span.0.start,
                span.0.end,
                &format!("((void {}),", self.outcome_text(&applied, outcome)),
                ")",
                span.1,
            );
            let record = self.ast.expression_unary(
                Span::new(start, start + 1),
                UnaryOperator::Void,
                self.outcome(&applied, outcome),
            );
            *branch = self
                .ast
                .expression_sequence(Span::default(), self.ast.vec_from_array([record, value]));
        });
        // A decision that keeps no temporaries needs no frame to declare them.
        if applied.inline && !applied.frame.is_empty() {
            let mut names = vec![applied.frame];
            names.extend(applied.values);
            self.inline_names = Some(names);
        }
    }

    fn visit_while_statement(&mut self, statement: &mut WhileStatement<'a>) {
        let plan = decision_outcome_is_variable(&statement.test)
            .then(|| self.reserve_decision(&statement.test));
        self.visit_expression(&mut statement.test);
        let applied = plan
            .and_then(|plan| self.apply_decision(&mut statement.test, plan, DecisionReads::Frame));
        self.visit_statement(&mut statement.body);
        if let Some(applied) = applied {
            self.loop_outcomes(&mut statement.body, &applied, false);
        }
    }

    fn visit_do_while_statement(&mut self, statement: &mut DoWhileStatement<'a>) {
        let plan = decision_outcome_is_variable(&statement.test)
            .then(|| self.reserve_decision(&statement.test));
        self.visit_statement(&mut statement.body);
        self.visit_expression(&mut statement.test);
        let applied = plan
            .and_then(|plan| self.apply_decision(&mut statement.test, plan, DecisionReads::Frame));
        if let Some(applied) = applied {
            self.loop_outcomes(&mut statement.body, &applied, true);
        }
    }

    fn visit_for_statement(&mut self, statement: &mut ForStatement<'a>) {
        let plan = statement
            .test
            .as_ref()
            .filter(|test| decision_outcome_is_variable(test))
            .map(|test| self.reserve_decision(test));
        if let Some(init) = &mut statement.init {
            self.visit_for_statement_init(init);
        }
        let mut applied = None;
        if let (Some(test), Some(plan)) = (&mut statement.test, plan) {
            self.visit_expression(test);
            applied = self.apply_decision(test, plan, DecisionReads::Frame);
        }
        if let Some(update) = &mut statement.update {
            self.visit_expression(update);
        }
        self.visit_statement(&mut statement.body);
        if let Some(applied) = applied {
            self.loop_outcomes(&mut statement.body, &applied, false);
        }
    }
}

struct DecisionCollector<'s> {
    source: &'s str,
    file: &'s str,
    decisions: Vec<CandidateDecision>,
    decision_logical_nodes: HashSet<SpanKey>,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    /// The expressions recorded as decisions where they are used as values,
    /// for the transformer to find by span, each with the root of the `&&`/`||`
    /// tree it sits in: the outcome is recorded once that root has been
    /// evaluated, so the tree stays one tree.
    value_decisions: HashMap<SpanKey, SpanKey>,
    /// The root of the `&&`/`||`/`??` tree being visited, through parentheses.
    logical_root: Option<SpanKey>,
    /// The operators inside a decision used as a value. They stay in their
    /// value tree -- its branches and the one tree a coverage tool reads --
    /// and only stop a decision being found inside the decision.
    value_logical_nodes: HashSet<SpanKey>,
}

impl DecisionCollector<'_> {
    fn in_a_decision(&self, span: Span) -> bool {
        let key = span_key(span);
        self.decision_logical_nodes.contains(&key) || self.value_logical_nodes.contains(&key)
    }

    fn record_decision(&mut self, test: &Expression<'_>, kind: &str) {
        let mut condition_spans = Vec::new();
        collect_conditions(test, &mut condition_spans);
        if kind == "value" {
            collect_decision_logical_nodes(test, &mut self.value_logical_nodes);
        } else {
            collect_decision_logical_nodes(test, &mut self.decision_logical_nodes);
        }
        // Babel treats redundant parentheses as parser metadata rather than
        // part of the decision node. oxc preserves a ParenthesizedExpression,
        // so normalize it here to keep locations and stable IDs parser-neutral.
        let span = transparent_expression(test).span();
        let (line, column) = line_and_utf16_column(self.source, span.start as usize);
        self.decisions.push(CandidateDecision {
            id: stable_id(self.source, self.file, "decision", span, kind),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, span).to_string(),
            conditions: condition_spans
                .iter()
                .map(|condition| source_slice(self.source, *condition).to_string())
                .collect(),
            kind: kind.to_string(),
        });
    }
}

/// The `&&` or `||` under any parentheses and `!`s: `!!(a && b)` is the
/// decision `a && b` negated twice.
fn compound_root<'e, 'a>(expression: &'e Expression<'a>) -> Option<&'e LogicalExpression<'a>> {
    match expression {
        Expression::ParenthesizedExpression(parenthesized) => {
            compound_root(&parenthesized.expression)
        }
        Expression::UnaryExpression(unary) if unary.operator.is_not() => {
            compound_root(&unary.argument)
        }
        Expression::LogicalExpression(logical)
            if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
        {
            Some(logical)
        }
        _ => None,
    }
}

/// MC/DC applies only when a decision can produce both Boolean outcomes.
/// This deliberately recognizes only semantics that are provable from syntax;
/// it never evaluates user code or assumes values for identifiers/calls.
fn decision_outcome_is_variable(expression: &Expression<'_>) -> bool {
    syntactic_boolean_outcome(expression).is_none() && !decided_at_build(expression)
}

/// A test Next's bundler decides when it builds: `process.env.NEXT_RUNTIME`
/// compared with a literal, or the negation of that. Next writes
/// "nodejs" or "edge" in its place in each bundle and drops the branch that
/// can no longer run, with the imports in it. A probe around the test hid it
/// from that: an `instrumentation.ts` importing Node-only code under
/// `if (process.env.NEXT_RUNTIME === "nodejs")` pulled that code into the
/// Edge bundle, and the build failed. Such a test is left as it is: the
/// statements of its branches are measured, the decision is not. A test
/// joined by `&&` or `||` keeps its probes: each operand is measured on its
/// own as well.
fn decided_at_build(expression: &Expression<'_>) -> bool {
    fn runtime_variable(expression: &Expression<'_>) -> bool {
        let (object, name) = match expression {
            Expression::StaticMemberExpression(member) => {
                (&member.object, member.property.name.as_str())
            }
            Expression::ComputedMemberExpression(member) => match &member.expression {
                Expression::StringLiteral(literal) => (&member.object, literal.value.as_str()),
                _ => return false,
            },
            _ => return false,
        };
        name == "NEXT_RUNTIME"
            && matches!(object, Expression::StaticMemberExpression(env)
                if env.property.name == "env"
                    && matches!(&env.object, Expression::Identifier(process) if process.name == "process"))
    }
    fn literal(expression: &Expression<'_>) -> bool {
        matches!(
            expression,
            Expression::StringLiteral(_)
                | Expression::NumericLiteral(_)
                | Expression::BooleanLiteral(_)
                | Expression::NullLiteral(_)
        ) || matches!(expression, Expression::Identifier(identifier) if identifier.name == "undefined")
    }
    match transparent_expression(expression) {
        Expression::UnaryExpression(unary) if unary.operator.is_not() => {
            decided_at_build(&unary.argument)
        }
        Expression::BinaryExpression(binary)
            if matches!(
                binary.operator,
                BinaryOperator::Equality
                    | BinaryOperator::Inequality
                    | BinaryOperator::StrictEquality
                    | BinaryOperator::StrictInequality
            ) =>
        {
            let left = transparent_expression(&binary.left);
            let right = transparent_expression(&binary.right);
            (runtime_variable(left) && literal(right)) || (literal(left) && runtime_variable(right))
        }
        other => runtime_variable(other),
    }
}

fn syntactic_boolean_outcome(expression: &Expression<'_>) -> Option<bool> {
    match transparent_expression(expression) {
        Expression::BooleanLiteral(literal) => Some(literal.value),
        Expression::UnaryExpression(unary) if unary.operator.is_not() => {
            syntactic_boolean_outcome(&unary.argument).map(|value| !value)
        }
        Expression::LogicalExpression(logical)
            if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
        {
            let left = syntactic_boolean_outcome(&logical.left);
            let right = syntactic_boolean_outcome(&logical.right);
            match logical.operator {
                LogicalOperator::And => match (left, right) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), value) | (value, Some(true)) => value,
                    _ => None,
                },
                // The guard leaves `||`.
                _ => match (left, right) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), value) | (value, Some(false)) => value,
                    _ => None,
                },
            }
        }
        _ => None,
    }
}

fn collect_decision_logical_nodes(expression: &Expression<'_>, nodes: &mut HashSet<SpanKey>) {
    match expression {
        Expression::ParenthesizedExpression(parenthesized) => {
            collect_decision_logical_nodes(&parenthesized.expression, nodes);
        }
        Expression::LogicalExpression(logical)
            if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
        {
            nodes.insert(span_key(logical.span));
            collect_decision_logical_nodes(&logical.left, nodes);
            collect_decision_logical_nodes(&logical.right, nodes);
        }
        Expression::UnaryExpression(unary)
            if unary.operator.is_not() && has_compound_boolean_decision(&unary.argument) =>
        {
            collect_decision_logical_nodes(&unary.argument, nodes);
        }
        _ => {}
    }
}

#[derive(Default)]
struct LogicalBranchAnalysis {
    branches: Vec<CandidateBranch>,
    logical_targets: HashMap<SpanKey, (String, String)>,
}

#[derive(Default)]
struct LogicalAssignmentAnalysis {
    branches: Vec<CandidateBranch>,
    targets: HashMap<SpanKey, (String, String)>,
}

#[derive(Default)]
struct OptionalMemberAnalysis {
    branches: Vec<CandidateBranch>,
    targets: HashMap<SpanKey, (String, String)>,
    /// Each target's place in its chain, as `optionalSelectV2` reads it.
    links: HashMap<SpanKey, u8>,
    /// The optional call a target's object holds, for a target right after
    /// one: whether that call went ahead says whether the target ran.
    after_call: HashMap<SpanKey, SpanKey>,
}

/// An optional link of the same chain runs before this one.
const LINK_AFTER_ANOTHER: u8 = 1;
/// An optional link of the same chain runs after this one.
const LINK_BEFORE_ANOTHER: u8 = 2;
/// The link before this one is an optional call.
const LINK_AFTER_CALL: u8 = 4;

/// The optional link of the same chain an optional member's object holds.
enum LinkBelow {
    None,
    Member,
    Call(SpanKey),
}

/// The earlier optional link of the same chain that `object`, the object of
/// an optional member, holds: through plain member accesses, plain calls and
/// `!`, which the chain's short-circuit skips along with the rest.
/// Parentheses end the chain.
fn optional_link_below(object: &Expression<'_>) -> LinkBelow {
    let mut current = object;
    loop {
        current = match current {
            Expression::StaticMemberExpression(member) if member.optional => {
                return LinkBelow::Member;
            }
            Expression::ComputedMemberExpression(member) if member.optional => {
                return LinkBelow::Member;
            }
            Expression::PrivateFieldExpression(member) if member.optional => {
                return LinkBelow::Member;
            }
            Expression::CallExpression(call) if call.optional => {
                return LinkBelow::Call(span_key(call.span));
            }
            Expression::StaticMemberExpression(member) => &member.object,
            Expression::ComputedMemberExpression(member) => &member.object,
            Expression::PrivateFieldExpression(member) => &member.object,
            Expression::CallExpression(call) => &call.callee,
            Expression::TSNonNullExpression(inner) => &inner.expression,
            _ => return LinkBelow::None,
        };
    }
}

/// The same walk outward: whether this member is the object, through the
/// same plain links, of a later optional member of its chain.
fn optional_link_above<State>(context: &TraverseCtx<'_, State>) -> bool {
    // The walk ends at the program at the latest, which answers no.
    context
        .ancestors()
        .find_map(|ancestor| match ancestor {
            Ancestor::StaticMemberExpressionObject(parent) if *parent.optional() => Some(true),
            Ancestor::ComputedMemberExpressionObject(parent) if *parent.optional() => Some(true),
            Ancestor::PrivateFieldExpressionObject(parent) if *parent.optional() => Some(true),
            Ancestor::StaticMemberExpressionObject(_)
            | Ancestor::ComputedMemberExpressionObject(_)
            | Ancestor::PrivateFieldExpressionObject(_)
            | Ancestor::TSNonNullExpressionExpression(_) => None,
            Ancestor::CallExpressionCallee(parent) if !*parent.optional() => None,
            _ => Some(false),
        })
        .unwrap_or(false)
}

#[derive(Default)]
struct OptionalCallAnalysis {
    branches: Vec<CandidateBranch>,
    sites: HashMap<SpanKey, (String, String)>,
    roots: HashMap<SpanKey, Vec<SpanKey>>,
    limitations: Vec<CandidateLimitation>,
}

#[derive(Clone)]
struct DefaultTarget {
    default_id: String,
    provided_id: String,
    inferred_name: Option<String>,
}

#[derive(Default)]
struct DefaultAnalysis {
    branches: Vec<CandidateBranch>,
    parameter_targets: HashMap<SpanKey, DefaultTarget>,
    binding_targets: HashMap<SpanKey, DefaultTarget>,
    limitations: Vec<CandidateLimitation>,
}

#[derive(Clone)]
struct ExtendedTarget {
    first_id: String,
    second_id: String,
}

#[derive(Default)]
struct ExtendedAnalysis {
    branches: Vec<CandidateBranch>,
    try_targets: HashMap<SpanKey, ExtendedTarget>,
    loop_targets: HashMap<SpanKey, ExtendedTarget>,
}

#[derive(Clone)]
struct SwitchTarget {
    case_ids: Vec<String>,
    no_match_id: Option<String>,
}

#[derive(Default)]
struct SwitchAnalysis {
    branches: Vec<CandidateBranch>,
    targets: HashMap<SpanKey, SwitchTarget>,
}

struct SwitchCollector<'s> {
    source: &'s str,
    file: &'s str,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    analysis: SwitchAnalysis,
}

impl SwitchCollector<'_> {
    fn unsafe_context(&self) -> bool {
        self.unsafe_function_depth > 0 || self.with_depth > 0
    }

    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for SwitchCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_switch_statement(
        &mut self,
        node: &mut SwitchStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        let has_default = node.cases.iter().any(|case| case.test.is_none());
        if self.unsafe_context() {
            return;
        }
        let id = stable_id(self.source, self.file, "switch", node.span, "");
        let mut case_ids = Vec::with_capacity(node.cases.len());
        let mut alternatives = Vec::with_capacity(node.cases.len() + usize::from(!has_default));
        for (index, case) in node.cases.iter().enumerate() {
            let alternative_id = format!("{id}:case:{index}");
            let label = case.test.as_ref().map_or_else(
                || "default".to_string(),
                |test| format!("case {}", source_slice(self.source, test.span())),
            );
            case_ids.push(alternative_id.clone());
            alternatives.push(CandidateBranchAlternative {
                id: alternative_id,
                label,
            });
        }
        let no_match_id = (!has_default).then(|| format!("{id}:no-match"));
        if let Some(no_match_id) = &no_match_id {
            alternatives.push(CandidateBranchAlternative {
                id: no_match_id.clone(),
                label: "no matching case".to_string(),
            });
        }
        let (line, column) = line_and_utf16_column(self.source, node.span.start as usize);
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "switch".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, node.discriminant.span()).to_string(),
            alternatives,
        });
        self.analysis.targets.insert(
            span_key(node.span),
            SwitchTarget {
                case_ids,
                no_match_id,
            },
        );
    }
}

struct ExtendedCollector<'s> {
    source: &'s str,
    file: &'s str,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    entered_loops: HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    analysis: ExtendedAnalysis,
}

impl ExtendedCollector<'_> {
    fn unsafe_context(&self) -> bool {
        self.unsafe_function_depth > 0 || self.with_depth > 0
    }

    fn enter_try(&mut self, node: &TryStatement<'_>) {
        let transformed = !self.unsafe_context() && node.handler.is_some();
        if !transformed {
            return;
        }
        let id = stable_id(self.source, self.file, "try-catch", node.span, "");
        let success_id = format!("{id}:success");
        let catch_id = format!("{id}:catch");
        let (line, column) = line_and_utf16_column(self.source, node.span.start as usize);
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "try-catch".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: "try / catch".to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: success_id.clone(),
                    label: "try completed without catch".to_string(),
                },
                CandidateBranchAlternative {
                    id: catch_id.clone(),
                    label: "catch entered".to_string(),
                },
            ],
        });
        self.analysis.try_targets.insert(
            span_key(node.span),
            ExtendedTarget {
                first_id: success_id,
                second_id: catch_id,
            },
        );
    }

    fn enter_loop(&mut self, span: Span, right: &Expression<'_>, kind: &str) {
        let transformed = !self.unsafe_context();
        if !transformed {
            return;
        }
        // One feasible outcome is not a branch. Recording it as one leaves a
        // permanently unreachable obligation, which is how a project ends up
        // below 100% with nothing to do about it.
        if self.entered_loops.contains(&span_key(span)) {
            return;
        }
        let id = stable_id(self.source, self.file, kind, span, "");
        let zero_id = format!("{id}:zero");
        let entered_id = format!("{id}:entered");
        let (line, column) = line_and_utf16_column(self.source, span.start as usize);
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: kind.to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, right.span()).to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: zero_id.clone(),
                    label: "zero iterations".to_string(),
                },
                CandidateBranchAlternative {
                    id: entered_id.clone(),
                    label: "one or more iterations".to_string(),
                },
            ],
        });
        self.analysis.loop_targets.insert(
            span_key(span),
            ExtendedTarget {
                first_id: zero_id,
                second_id: entered_id,
            },
        );
    }

    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for ExtendedCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_try_statement(
        &mut self,
        node: &mut TryStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.enter_try(node);
    }

    fn exit_try_statement(
        &mut self,
        _node: &mut TryStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
    }

    fn enter_for_in_statement(
        &mut self,
        node: &mut ForInStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.enter_loop(node.span, &node.right, "for-in");
    }

    fn exit_for_in_statement(
        &mut self,
        _node: &mut ForInStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
    }

    fn enter_for_of_statement(
        &mut self,
        node: &mut ForOfStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.enter_loop(node.span, &node.right, "for-of");
    }

    fn exit_for_of_statement(
        &mut self,
        _node: &mut ForOfStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
    }
}

/// Loops that must run at least once.
///
/// A `for...of` over a non-empty array literal has no zero-iteration outcome
/// for a test to reach, so asking for one is asking for something impossible.
/// The author's only ways to satisfy it are to fake a test or delete the loop,
/// and a coverage tool should ask for neither.
///
/// This is decided from the syntax tree and symbol resolution alone. It stays
/// there deliberately: a type would answer more questions, but a type can be
/// asserted (`as Foo`) or optimistic (`xs[0]` is `T`, and `[][0]` is
/// `undefined`), and an obligation dropped on a wrong answer is a branch that
/// runs and is never reported again. Over-asking is recoverable; this is not.
fn provably_entered_loops(semantic: &oxc_semantic::Semantic<'_>) -> HashSet<SpanKey> {
    semantic
        .nodes()
        .iter()
        .filter_map(|node| match node.kind() {
            AstKind::ForOfStatement(loop_node) if never_empty(&loop_node.right, semantic) => {
                Some(span_key(loop_node.span))
            }
            _ => None,
        })
        .collect()
}

/// Whether an iterable cannot be empty: a non-empty array literal, or a
/// `const` bound to one that nothing else in the file can reach.
fn never_empty(expression: &Expression<'_>, semantic: &oxc_semantic::Semantic<'_>) -> bool {
    match transparent_expression(expression) {
        Expression::ArrayExpression(array) => has_definite_element(array),
        Expression::Identifier(identifier) => {
            let Some(symbol) = referenced_symbol(identifier, semantic.scoping()) else {
                return false;
            };
            // Nothing but this loop may reach the binding. A shrinking method
            // (`pop`, `splice`, `length = 0`) is an ordinary read of the
            // identifier, so counting references is what makes this sound --
            // recognising a list of mutating methods would not be.
            if semantic.scoping().get_resolved_references(symbol).count() != 1 {
                return false;
            }
            let declaration = semantic.scoping().symbol_declaration(symbol);
            let AstKind::VariableDeclarator(declarator) =
                semantic.nodes().get_node(declaration).kind()
            else {
                return false;
            };
            declarator.kind == VariableDeclarationKind::Const
                && declarator.init.as_ref().is_some_and(|init| {
                    matches!(transparent_expression(init), Expression::ArrayExpression(array)
                        if has_definite_element(array))
                })
        }
        _ => false,
    }
}

/// An element that is certainly there. A spread may contribute nothing, so
/// `[...xs]` is not known to be non-empty; a hole is, since `[,]` has length 1
/// and yields once.
fn has_definite_element(array: &oxc_ast::ast::ArrayExpression<'_>) -> bool {
    array
        .elements
        .iter()
        .any(|element| !matches!(element, ArrayExpressionElement::SpreadElement(_)))
}

struct DefaultCollector<'s> {
    source: &'s str,
    file: &'s str,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    analysis: DefaultAnalysis,
}

impl DefaultCollector<'_> {
    fn unsafe_context(&self) -> bool {
        self.unsafe_function_depth > 0 || self.with_depth > 0
    }

    fn target(
        &mut self,
        span: Span,
        left: &BindingPattern<'_>,
        right: &Expression<'_>,
    ) -> DefaultTarget {
        let id = stable_id(self.source, self.file, "default-value", span, "");
        let default_id = format!("{id}:default");
        let provided_id = format!("{id}:provided");
        let (line, column) = line_and_utf16_column(self.source, span.start as usize);
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "default-value".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, span).to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: default_id.clone(),
                    label: "default evaluated".to_string(),
                },
                CandidateBranchAlternative {
                    id: provided_id.clone(),
                    label: "value provided".to_string(),
                },
            ],
        });
        DefaultTarget {
            default_id,
            provided_id,
            inferred_name: binding_identifier_name(left)
                .filter(|_| expression_is_anonymous_definition(right)),
        }
    }

    fn collect_binding_pattern(&mut self, pattern: &BindingPattern<'_>, parameter: bool) {
        match pattern {
            BindingPattern::AssignmentPattern(assignment) => {
                let target = self.target(assignment.span, &assignment.left, &assignment.right);
                if parameter {
                    self.analysis
                        .parameter_targets
                        .insert(span_key(assignment.span), target);
                } else {
                    self.analysis
                        .binding_targets
                        .insert(span_key(assignment.span), target);
                }
                self.collect_binding_pattern(&assignment.left, parameter);
            }
            BindingPattern::ObjectPattern(object) => {
                for property in &object.properties {
                    self.collect_binding_pattern(&property.value, parameter);
                }
                if let Some(rest) = &object.rest {
                    self.collect_binding_pattern(&rest.argument, parameter);
                }
            }
            BindingPattern::ArrayPattern(array) => {
                for element in array.elements.iter().flatten() {
                    self.collect_binding_pattern(element, parameter);
                }
                if let Some(rest) = &array.rest {
                    self.collect_binding_pattern(&rest.argument, parameter);
                }
            }
            BindingPattern::BindingIdentifier(_) => {}
        }
    }

    fn collect_parameters(&mut self, parameters: &FormalParameters<'_>) {
        for parameter in &parameters.items {
            if let Some(initializer) = &parameter.initializer {
                // Babel models a formal-parameter default as an AssignmentPattern whose
                // source range starts at the binding and ends at the initializer. oxc
                // keeps the initializer beside the BindingPattern and, for a TypeScript
                // parameter property, includes access/readonly modifiers in
                // FormalParameter::span. Keep the outer span as the transformation key,
                // but publish the same semantic default-expression range as Babel.
                let default_span =
                    Span::new(parameter.pattern.span().start, initializer.span().end);
                let target = self.target(default_span, &parameter.pattern, initializer);
                self.analysis
                    .parameter_targets
                    .insert(span_key(parameter.span), target);
            }
            self.collect_binding_pattern(&parameter.pattern, true);
        }
        if let Some(rest) = &parameters.rest {
            self.collect_binding_pattern(&rest.rest.argument, true);
        }
    }

    fn has_binding_default(pattern: &BindingPattern<'_>) -> bool {
        match pattern {
            BindingPattern::AssignmentPattern(_) => true,
            BindingPattern::ObjectPattern(object) => {
                // An object's rest is a name, never a pattern with defaults.
                object
                    .properties
                    .iter()
                    .any(|property| Self::has_binding_default(&property.value))
            }
            BindingPattern::ArrayPattern(array) => {
                array
                    .elements
                    .iter()
                    .flatten()
                    .any(Self::has_binding_default)
                    || array
                        .rest
                        .as_ref()
                        .is_some_and(|rest| Self::has_binding_default(&rest.argument))
            }
            BindingPattern::BindingIdentifier(_) => false,
        }
    }

    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for DefaultCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
            return;
        }
        if !self.unsafe_context() && node.body.is_some() {
            self.collect_parameters(&node.params);
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
            return;
        }
        if !self.unsafe_context() {
            self.collect_parameters(&node.params);
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_variable_declaration(
        &mut self,
        node: &mut VariableDeclaration<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        if self.unsafe_context() {
            return;
        }
        let has_default = node
            .declarations
            .iter()
            .any(|declaration| Self::has_binding_default(&declaration.id));
        if !has_default {
            return;
        }
        if matches!(
            context.ancestors().next(),
            Some(Ancestor::ForStatementInit(_))
        ) {
            let (line, column) = line_and_utf16_column(self.source, node.span.start as usize);
            self.analysis.limitations.push(CandidateLimitation {
                id: stable_id(
                    self.source,
                    self.file,
                    "dynamic-code",
                    node.span,
                    "for-init-default",
                ),
                kind: "dynamic-code".to_string(),
                file: self.file.to_string(),
                line,
                column,
                source: source_slice(self.source, node.span).to_string(),
                reason: "destructuring defaults in a classic for initializer cannot yet be finalized without restructuring control flow".to_string(),
            });
            return;
        }
        // A declaration declares a binding at least.
        node.declarations
            .iter()
            .for_each(|declaration| self.collect_binding_pattern(&declaration.id, false));
    }
}

struct OptionalCallCollector<'s> {
    source: &'s str,
    file: &'s str,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    chain_roots: Vec<SpanKey>,
    analysis: OptionalCallAnalysis,
}

impl OptionalCallCollector<'_> {
    fn unsafe_context(&self) -> bool {
        self.unsafe_function_depth > 0 || self.with_depth > 0
    }

    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for OptionalCallCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_chain_expression(
        &mut self,
        node: &mut ChainExpression<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        let root = match context.ancestors().next() {
            Some(Ancestor::UnaryExpressionArgument(parent))
                if *parent.operator() == UnaryOperator::Delete =>
            {
                span_key(*parent.span())
            }
            _ => span_key(node.span),
        };
        self.chain_roots.push(root);
    }

    fn exit_chain_expression(
        &mut self,
        _node: &mut ChainExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.chain_roots.pop();
    }

    fn enter_call_expression(
        &mut self,
        node: &mut CallExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if !node.optional || self.unsafe_context() {
            return;
        }
        let root = *self
            .chain_roots
            .last()
            .expect("an optional call must be enclosed by a chain expression");
        let id = stable_id(self.source, self.file, "optional-chain", node.span, "call");
        let short_id = format!("{id}:short");
        let continued_id = format!("{id}:continued");
        let (line, column) = line_and_utf16_column(self.source, node.span.start as usize);
        self.analysis.sites.insert(
            span_key(node.span),
            (short_id.clone(), continued_id.clone()),
        );
        self.analysis
            .roots
            .entry(root)
            .or_default()
            .push(span_key(node.span));
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "optional-chain".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, node.span).to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: short_id,
                    label: "nullish / short-circuited".to_string(),
                },
                CandidateBranchAlternative {
                    id: continued_id,
                    label: "non-nullish / continued".to_string(),
                },
            ],
        });
    }
}

struct OptionalMemberCollector<'s> {
    source: &'s str,
    file: &'s str,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    analysis: OptionalMemberAnalysis,
}

impl OptionalMemberCollector<'_> {
    fn record<State>(
        &mut self,
        span: Span,
        optional: bool,
        object: &Expression<'_>,
        context: &TraverseCtx<'_, State>,
    ) {
        if !optional || self.unsafe_function_depth > 0 || self.with_depth > 0 {
            return;
        }
        let below = match optional_link_below(object) {
            LinkBelow::Member => LINK_AFTER_ANOTHER,
            LinkBelow::Call(call) => {
                self.analysis.after_call.insert(span_key(span), call);
                LINK_AFTER_CALL
            }
            LinkBelow::None => 0,
        };
        let links = below
            | if optional_link_above(context) {
                LINK_BEFORE_ANOTHER
            } else {
                0
            };
        if links != 0 {
            self.analysis.links.insert(span_key(span), links);
        }
        let id = stable_id(self.source, self.file, "optional-chain", span, "");
        let short_id = format!("{id}:short");
        let continued_id = format!("{id}:continued");
        let (line, column) = line_and_utf16_column(self.source, span.start as usize);
        self.analysis
            .targets
            .insert(span_key(span), (short_id.clone(), continued_id.clone()));
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "optional-chain".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, span).to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: short_id,
                    label: "nullish / short-circuited".to_string(),
                },
                CandidateBranchAlternative {
                    id: continued_id,
                    label: "non-nullish / continued".to_string(),
                },
            ],
        });
    }

    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for OptionalMemberCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn enter_computed_member_expression(
        &mut self,
        node: &mut ComputedMemberExpression<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        self.record(node.span, node.optional, &node.object, context);
    }

    fn enter_static_member_expression(
        &mut self,
        node: &mut StaticMemberExpression<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        self.record(node.span, node.optional, &node.object, context);
    }

    fn enter_private_field_expression(
        &mut self,
        node: &mut PrivateFieldExpression<'a>,
        context: &mut TraverseCtx<'a, ()>,
    ) {
        self.record(node.span, node.optional, &node.object, context);
    }
}

struct LogicalAssignmentCollector<'s> {
    source: &'s str,
    file: &'s str,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    analysis: LogicalAssignmentAnalysis,
}

impl LogicalAssignmentCollector<'_> {
    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for LogicalAssignmentCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn exit_assignment_expression(
        &mut self,
        node: &mut AssignmentExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self.unsafe_function_depth > 0 || self.with_depth > 0 || !node.operator.is_logical() {
            return;
        }
        // `is_logical` above leaves these three.
        let operator = match node.operator {
            AssignmentOperator::LogicalAnd => "&&=",
            AssignmentOperator::LogicalOr => "||=",
            _ => "??=",
        };
        let id = stable_id(
            self.source,
            self.file,
            "logical-assignment",
            node.span,
            operator,
        );
        let short_id = format!("{id}:short");
        let right_id = format!("{id}:right");
        let (line, column) = line_and_utf16_column(self.source, node.span.start as usize);
        self.analysis
            .targets
            .insert(span_key(node.span), (short_id.clone(), right_id.clone()));
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "logical-assignment".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, node.span).to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: short_id,
                    label: "assignment skipped".to_string(),
                },
                CandidateBranchAlternative {
                    id: right_id,
                    label: "right evaluated / assigned".to_string(),
                },
            ],
        });
    }
}

struct LogicalBranchCollector<'s> {
    source: &'s str,
    file: &'s str,
    decision_logical_nodes: &'s HashSet<SpanKey>,
    source_sensitive_functions: &'s HashSet<SpanKey>,
    unsafe_function_depth: usize,
    with_depth: usize,
    analysis: LogicalBranchAnalysis,
}

impl LogicalBranchCollector<'_> {
    fn exit_source_function(&mut self, span: Span) {
        if self.source_sensitive_functions.contains(&span_key(span)) {
            self.unsafe_function_depth -= 1;
        }
    }
}

impl<'a> Traverse<'a, ()> for LogicalBranchCollector<'_> {
    fn enter_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_function(&mut self, node: &mut Function<'a>, _context: &mut TraverseCtx<'a, ()>) {
        self.exit_source_function(node.span);
    }

    fn enter_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self
            .source_sensitive_functions
            .contains(&span_key(node.span))
        {
            self.unsafe_function_depth += 1;
        }
    }

    fn exit_arrow_function_expression(
        &mut self,
        node: &mut ArrowFunctionExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.exit_source_function(node.span);
    }

    fn enter_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth += 1;
    }

    fn exit_with_statement(
        &mut self,
        _node: &mut WithStatement<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        self.with_depth -= 1;
    }

    fn exit_logical_expression(
        &mut self,
        node: &mut LogicalExpression<'a>,
        _context: &mut TraverseCtx<'a, ()>,
    ) {
        if self.unsafe_function_depth > 0
            || self.with_depth > 0
            || self.decision_logical_nodes.contains(&span_key(node.span))
        {
            return;
        }
        let operator = match node.operator {
            LogicalOperator::And => "&&",
            LogicalOperator::Or => "||",
            LogicalOperator::Coalesce => "??",
        };
        let id = stable_id(self.source, self.file, "logical-value", node.span, operator);
        let short_id = format!("{id}:short");
        let right_id = format!("{id}:right");
        let (line, column) = line_and_utf16_column(self.source, node.span.start as usize);
        self.analysis
            .logical_targets
            .insert(span_key(node.span), (short_id.clone(), right_id.clone()));
        self.analysis.branches.push(CandidateBranch {
            id,
            kind: "logical-value".to_string(),
            file: self.file.to_string(),
            line,
            column,
            source: source_slice(self.source, node.span).to_string(),
            alternatives: vec![
                CandidateBranchAlternative {
                    id: short_id,
                    label: "short-circuit / left selected".to_string(),
                },
                CandidateBranchAlternative {
                    id: right_id,
                    label: "right evaluated / selected".to_string(),
                },
            ],
        });
    }
}

impl<'a> Visit<'a> for DecisionCollector<'_> {
    fn visit_function(&mut self, function: &Function<'a>, flags: ScopeFlags) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(&mut self, function: &ArrowFunctionExpression<'a>) {
        if self
            .source_sensitive_functions
            .contains(&span_key(function.span))
        {
            return;
        }
        walk::walk_arrow_function_expression(self, function);
    }

    // A with body is left uninstrumented: its object environment can
    // intercept probe identifiers (see `enter_with_statement`).
    fn visit_with_statement(&mut self, _statement: &WithStatement<'a>) {}

    /// `&&` and `||` used as a value: the left operand is always read as a
    /// boolean, whatever the operator returns, so a compound one is a decision
    /// as much as an `if`'s test is -- `(a && b) || fallback`, `a || b ||
    /// "default"`. What the operator returns from its right is a value, not a
    /// condition, and is judged as one in its turn. A `!` reads its operand as
    /// a boolean too.
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        let outer_root = self.logical_root;
        // A coverage tool the tests run reads an `&&`/`||`/`??` tree as one
        // branch, whatever parentheses are in it; a `!` or anything else is a
        // leaf of it.
        self.logical_root = match expression {
            Expression::LogicalExpression(logical) => {
                Some(outer_root.unwrap_or(span_key(logical.span)))
            }
            Expression::ParenthesizedExpression(_) => outer_root,
            _ => None,
        };
        let candidate = match expression {
            Expression::LogicalExpression(logical)
                if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or)
                    && !self.in_a_decision(logical.span) =>
            {
                Some(&logical.left)
            }
            Expression::UnaryExpression(unary)
                if unary.operator.is_not()
                    && compound_root(&unary.argument)
                        .is_some_and(|root| !self.in_a_decision(root.span)) =>
            {
                Some(expression)
            }
            _ => None,
        };
        if let Some(decision) = candidate
            && has_compound_boolean_decision(decision)
            && decision_outcome_is_variable(decision)
        {
            let mut conditions = Vec::new();
            collect_conditions(decision, &mut conditions);
            if conditions.len() <= 32 {
                // A `!` outside any tree is its own root.
                let root = self
                    .logical_root
                    .or(outer_root)
                    .unwrap_or(span_key(decision.span()));
                self.value_decisions.insert(span_key(decision.span()), root);
                self.record_decision(decision, "value");
            }
        }
        walk::walk_expression(self, expression);
        self.logical_root = outer_root;
    }

    fn visit_if_statement(&mut self, statement: &IfStatement<'a>) {
        if decision_outcome_is_variable(&statement.test) {
            self.record_decision(&statement.test, "if");
        }
        self.visit_expression(&statement.test);
        self.visit_statement(&statement.consequent);
        if let Some(alternate) = &statement.alternate {
            self.visit_statement(alternate);
        }
    }

    fn visit_conditional_expression(&mut self, expression: &ConditionalExpression<'a>) {
        if decision_outcome_is_variable(&expression.test) {
            self.record_decision(&expression.test, "ternary");
        }
        self.visit_expression(&expression.test);
        self.visit_expression(&expression.consequent);
        self.visit_expression(&expression.alternate);
    }

    fn visit_while_statement(&mut self, statement: &WhileStatement<'a>) {
        if decision_outcome_is_variable(&statement.test) {
            self.record_decision(&statement.test, "while");
        }
        self.visit_expression(&statement.test);
        self.visit_statement(&statement.body);
    }

    fn visit_do_while_statement(&mut self, statement: &DoWhileStatement<'a>) {
        if decision_outcome_is_variable(&statement.test) {
            self.record_decision(&statement.test, "do-while");
        }
        self.visit_statement(&statement.body);
        self.visit_expression(&statement.test);
    }

    fn visit_for_statement(&mut self, statement: &ForStatement<'a>) {
        if let Some(test) = &statement.test
            && decision_outcome_is_variable(test)
        {
            self.record_decision(test, "for");
        }
        if let Some(init) = &statement.init {
            self.visit_for_statement_init(init);
        }
        if let Some(test) = &statement.test {
            self.visit_expression(test);
        }
        if let Some(update) = &statement.update {
            self.visit_expression(update);
        }
        self.visit_statement(&statement.body);
    }
}

fn transparent_expression<'a>(expression: &'a Expression<'a>) -> &'a Expression<'a> {
    match expression {
        Expression::ParenthesizedExpression(parenthesized) => {
            transparent_expression(&parenthesized.expression)
        }
        _ => expression,
    }
}

fn has_compound_boolean_decision(expression: &Expression<'_>) -> bool {
    compound_root(expression).is_some()
}

/// A decision's and/or/not structure over its conditions, numbered as
/// `collect_conditions` numbers them.
enum ValueShape {
    Condition(usize),
    And(Box<ValueShape>, Box<ValueShape>),
    Or(Box<ValueShape>, Box<ValueShape>),
    Not(Box<ValueShape>),
}

impl ValueShape {
    /// The vector, encoded as the runtime decodes it, that every evaluation
    /// ending in `outcome` has, when there is only one: each condition is
    /// evaluated and its value follows from the outcome. That is so for a
    /// lone condition, either way, for the true outcome of conditions joined
    /// by `&&` alone, and for the false outcome of conditions joined by `||`
    /// alone (and so on through `!`). Anywhere else an outcome has more than
    /// one vector, and the temporaries say which.
    fn forced_vector(&self, outcome: bool) -> Option<u64> {
        let mut vector = 0;
        self.force(outcome, &mut vector).then_some(vector)
    }

    fn force(&self, outcome: bool, vector: &mut u64) -> bool {
        match self {
            // Evaluated, and true or false: a digit of 2 or 1.
            ValueShape::Condition(index) => {
                *vector += 3_u64.pow(*index as u32) * if outcome { 2 } else { 1 };
                true
            }
            ValueShape::Not(inner) => inner.force(!outcome, vector),
            ValueShape::And(left, right) => {
                outcome && left.force(true, vector) && right.force(true, vector)
            }
            ValueShape::Or(left, right) => {
                !outcome && left.force(false, vector) && right.force(false, vector)
            }
        }
    }
}

fn value_shape(expression: &Expression<'_>, next: &mut usize) -> ValueShape {
    match expression {
        Expression::ParenthesizedExpression(parenthesized) => {
            value_shape(&parenthesized.expression, next)
        }
        Expression::LogicalExpression(logical)
            if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
        {
            let left = Box::new(value_shape(&logical.left, next));
            let right = Box::new(value_shape(&logical.right, next));
            if logical.operator == LogicalOperator::And {
                ValueShape::And(left, right)
            } else {
                ValueShape::Or(left, right)
            }
        }
        Expression::UnaryExpression(unary)
            if unary.operator.is_not() && has_compound_boolean_decision(&unary.argument) =>
        {
            ValueShape::Not(Box::new(value_shape(&unary.argument, next)))
        }
        _ => {
            let index = *next;
            *next += 1;
            ValueShape::Condition(index)
        }
    }
}

fn collect_conditions(expression: &Expression<'_>, conditions: &mut Vec<Span>) {
    match expression {
        Expression::ParenthesizedExpression(parenthesized) => {
            collect_conditions(&parenthesized.expression, conditions);
        }
        Expression::LogicalExpression(logical)
            if matches!(logical.operator, LogicalOperator::And | LogicalOperator::Or) =>
        {
            collect_conditions(&logical.left, conditions);
            collect_conditions(&logical.right, conditions);
        }
        Expression::UnaryExpression(unary)
            if unary.operator.is_not() && has_compound_boolean_decision(&unary.argument) =>
        {
            collect_conditions(&unary.argument, conditions);
        }
        _ => conditions.push(expression.span()),
    }
}

fn source_slice(source: &str, span: Span) -> &str {
    &source[span.start as usize..span.end as usize]
}

/// Where every line of one source starts, in bytes and in UTF-16 units, so a
/// position is a binary search rather than a scan from the top of the file.
///
/// Every probe, decision and branch records its line, column and a UTF-16
/// offset, and each was counted from the first byte of the file: the work
/// grew with the square of the file's length. An 8,000-line file took 97
/// seconds to instrument on a debug build, a 24,000-line one did not finish
/// in ten minutes, and Actual's setup spent minutes before its first test.
struct SourcePositions {
    address: usize,
    length: usize,
    /// The source's first and last 64 bytes, which tell it from another
    /// string a later file put at the same address.
    head: Vec<u8>,
    tail: Vec<u8>,
    line_starts: Vec<usize>,
    utf16_before_line: Vec<usize>,
    /// Per line: `None` when ASCII, otherwise `(byte offset, utf16 column)`
    /// checkpoints from the line's start, so a long line that is not ASCII
    /// -- a table of currency symbols, say -- is not walked per position.
    checkpoints: Vec<Option<Vec<(usize, usize)>>>,
}

impl SourcePositions {
    fn new(source: &str) -> Self {
        let mut line_starts = vec![0];
        let mut utf16_before_line = vec![0];
        let mut checkpoints = Vec::new();
        let mut marks: Option<Vec<(usize, usize)>> = None;
        let mut utf16 = 0;
        let mut column = 0;
        let mut line_start = 0;
        for (index, character) in source.char_indices() {
            if !character.is_ascii() && marks.is_none() {
                marks = Some(vec![(0, 0)]);
            }
            if let Some(marks) = &mut marks
                && column >= marks.last().expect("a first mark").1 + CHECKPOINT
            {
                marks.push((index - line_start, column));
            }
            utf16 += character.len_utf16();
            column += character.len_utf16();
            if character == '\n' {
                line_start = index + 1;
                line_starts.push(line_start);
                utf16_before_line.push(utf16);
                checkpoints.push(marks.take());
                column = 0;
            }
        }
        checkpoints.push(marks);
        Self {
            address: source.as_ptr() as usize,
            length: source.len(),
            head: Self::head(source).to_vec(),
            tail: Self::tail(source).to_vec(),
            line_starts,
            utf16_before_line,
            checkpoints,
        }
    }

    fn describes(&self, source: &str) -> bool {
        self.address == source.as_ptr() as usize
            && self.length == source.len()
            && self.head == Self::head(source)
            && self.tail == Self::tail(source)
    }

    fn head(source: &str) -> &[u8] {
        &source.as_bytes()[..source.len().min(64)]
    }

    fn tail(source: &str) -> &[u8] {
        &source.as_bytes()[source.len().saturating_sub(64)..]
    }

    /// Zero-based line, and the UTF-16 units from that line's start.
    fn locate(&self, source: &str, offset: usize) -> (usize, usize) {
        let line = self.line_starts.partition_point(|start| *start <= offset) - 1;
        let start = self.line_starts[line];
        let column = match &self.checkpoints[line] {
            None => offset - start,
            Some(marks) => {
                let at = marks.partition_point(|(byte, _)| *byte <= offset - start) - 1;
                let (byte, column) = marks[at];
                column + source[start + byte..offset].encode_utf16().count()
            }
        };
        (line, column)
    }
}

thread_local! {
    static POSITIONS: std::cell::RefCell<Option<Vec<std::rc::Rc<SourcePositions>>>> =
        const { std::cell::RefCell::new(None) };
}

/// While one of these is alive, positions in any source are computed from an
/// index built once for it. It lives for one instrumentation call, during
/// which the source it indexes is borrowed and cannot move; outside one,
/// positions are counted from the top as before.
pub(crate) struct PositionScope {
    owner: bool,
}

impl PositionScope {
    pub(crate) fn enter() -> Self {
        let owner = POSITIONS.with(|positions| {
            let mut positions = positions.borrow_mut();
            let owner = positions.is_none();
            if owner {
                *positions = Some(Vec::new());
            }
            owner
        });
        Self { owner }
    }
}

impl Drop for PositionScope {
    fn drop(&mut self) {
        if self.owner {
            POSITIONS.with(|positions| *positions.borrow_mut() = None);
        }
    }
}

fn indexed(source: &str) -> Option<std::rc::Rc<SourcePositions>> {
    POSITIONS.with(|positions| {
        let mut positions = positions.borrow_mut();
        let known = positions.as_mut()?;
        if let Some(found) = known.iter().find(|index| index.describes(source)) {
            return Some(found.clone());
        }
        let built = std::rc::Rc::new(SourcePositions::new(source));
        known.push(built.clone());
        Some(built)
    })
}

pub(crate) fn utf16_offset(source: &str, offset: usize) -> usize {
    match indexed(source) {
        Some(index) => {
            let (line, column) = index.locate(source, offset);
            index.utf16_before_line[line] + column
        }
        None => source[..offset].encode_utf16().count(),
    }
}

pub(crate) fn line_and_utf16_column(source: &str, offset: usize) -> (usize, usize) {
    if let Some(index) = indexed(source) {
        let (line, column) = index.locate(source, offset);
        return (line + 1, column + 1);
    }
    let prefix = &source[..offset];
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = source[line_start..offset].encode_utf16().count() + 1;
    (line, column)
}

pub(crate) fn stable_id(source: &str, file: &str, kind: &str, span: Span, suffix: &str) -> String {
    let start = utf16_offset(source, span.start as usize);
    let end = utf16_offset(source, span.end as usize);
    // The digest of `{file}:{kind}:{start}:{end}:{suffix}`, fed in parts,
    // and its first eight bytes in lowercase hex: a point's id, made once
    // per point of every file without a string to format it in.
    let mut hasher = Sha256::new();
    let mut number = itoa_buffer();
    hasher.update(file.as_bytes());
    hasher.update(b":");
    hasher.update(kind.as_bytes());
    hasher.update(b":");
    hasher.update(decimal(&mut number, start));
    hasher.update(b":");
    hasher.update(decimal(&mut number, end));
    hasher.update(b":");
    hasher.update(suffix.as_bytes());
    let digest = hasher.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut id = String::with_capacity(16);
    digest[..8].iter().for_each(|byte| {
        id.push(char::from(HEX[usize::from(byte >> 4)]));
        id.push(char::from(HEX[usize::from(byte & 0x0f)]));
    });
    id
}

fn itoa_buffer() -> [u8; 20] {
    [0; 20]
}

/// `value` in decimal, written into the end of `buffer`.
fn decimal(buffer: &mut [u8; 20], mut value: usize) -> &[u8] {
    let mut at = buffer.len();
    loop {
        at -= 1;
        buffer[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            return &buffer[at..];
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One file instrumented again is the same bytes: the copy, its map and
    /// every point, decision and branch. Runs side by side (the slices of
    /// one measurement) merge only what they measured alike.
    #[test]
    fn a_file_instrumented_twice_is_the_same_bytes() {
        let source = "import { helper } from './helper.js';\n\
            export class Cart {\n  #items = [];\n  @logged add(item, count = 1) {\n    if (!item || count < 1) throw new Error('bad');\n    this.#items.push({ item, count });\n    return this;\n  }\n}\n\
            export const total = (cart, discount) => cart.items?.reduce((sum, { price, count }) => sum + price * count, 0) * (discount ?? 1);\n\
            export async function* pages(fetcher, size = 10) {\n  for (let page = 0; ; page++) {\n    const rows = await fetcher(page, size);\n    if (rows.length === 0) return;\n    switch (rows[0]?.kind) {\n      case 'a': yield rows; break;\n      default: yield* rows.map((row) => helper(row) || row);\n    }\n  }\n}\n\
            label: for (const key in globalThis) { if (key === 'x' && typeof key !== 'string') continue label; }\n";
        let first = instrument_candidate(source, "src/cart.js").unwrap();
        for _ in 0..4 {
            let again = instrument_candidate(source, "src/cart.js").unwrap();
            assert_eq!(
                serde_json::to_string(&again).unwrap(),
                serde_json::to_string(&first).unwrap()
            );
        }
    }

    /// The map as a value is the map its own serializer writes, read back:
    /// every field, in order, the source's text with what JSON escapes.
    #[test]
    fn a_source_map_value_is_the_map_its_serializer_writes() {
        let source = "const s = \"a\\\"b\";\n\tlet t = `é ${s}`; // \u{2028}</script>\n";
        let pieces = vec![
            crate::js_copy::Piece::Source(0, 10),
            crate::js_copy::Piece::Inserted("(0,".into()),
            crate::js_copy::Piece::Source(10, source.len() as u32),
        ];
        let map = crate::js_copy::identity_map(source, &pieces, "dir/\"quoted\".js");
        let written: serde_json::Value = serde_json::from_str(&map.to_json_string()).unwrap();
        let value = source_map_value(&map);
        assert_eq!(value, written);
        assert_eq!(value.to_string(), written.to_string());
    }

    /// The copy as written, parsed and printed again by the code generator:
    /// what a test reads of a transformation's shape (the probes placed, the
    /// forms that keep types), whatever layout the copy was written in, the
    /// author's text with Supercov's code inserted or the generator's own.
    /// Its source map belongs to the text as written and is left out: a test
    /// that reads the map reads the copy as written.
    pub(crate) fn reprinted(
        output: Result<CandidateOutput, CandidateError>,
        file: &str,
    ) -> Result<CandidateOutput, CandidateError> {
        output.map(|mut output| {
            output.code = reprinted_text(&output.code, file);
            output.map = None;
            output
        })
    }

    /// `code`, which parses as `file`, printed again by the code generator.
    pub(crate) fn reprinted_text(code: &str, file: &str) -> String {
        let allocator = Allocator::default();
        let source_type =
            project_source_type(Path::new(file)).unwrap_or_else(|_| SourceType::mjs());
        // Parentheses as the generator places them, not as written: the
        // copy keeps the author's, around a function too.
        let options = oxc_parser::ParseOptions {
            preserve_parens: false,
            ..oxc_parser::ParseOptions::default()
        };
        let parsed = Parser::new(&allocator, code, source_type)
            .with_options(options)
            .parse();
        assert!(
            parsed.errors.is_empty(),
            "the copy parses: {:?}\n{code}",
            parsed.errors
        );
        let mut program = parsed.program;
        PlainStrings {
            ast: AstBuilder::new(&allocator),
        }
        .visit_program(&mut program);
        crate::js_copy::LayoutFlagsCleared.visit_program(&mut program);
        Codegen::new().build(&program).code
    }

    /// A template with no substitution, untagged, printed as the string it
    /// is: one way the copy may write a string Supercov made.
    struct PlainStrings<'a> {
        ast: AstBuilder<'a>,
    }

    impl<'a> VisitMut<'a> for PlainStrings<'a> {
        fn visit_expression(&mut self, expression: &mut Expression<'a>) {
            if let Expression::TemplateLiteral(template) = expression
                && template.expressions.is_empty()
                && let Some(cooked) = template.quasis.first().and_then(|quasi| quasi.value.cooked)
            {
                *expression = self
                    .ast
                    .expression_string_literal(template.span, cooked, None);
                return;
            }
            walk_mut::walk_expression(self, expression);
        }
    }

    fn instrument_direct_candidate(
        source: &str,
        file: &str,
    ) -> Result<CandidateOutput, CandidateError> {
        reprinted(super::instrument_direct_candidate(source, file), file)
    }

    fn instrument_candidate(source: &str, file: &str) -> Result<CandidateOutput, CandidateError> {
        reprinted(super::instrument_candidate(source, file), file)
    }

    fn instrument_candidate_with_binding(
        source: &str,
        file: &str,
        runtime_binding: RuntimeBinding,
        capability_wrapper: Option<&str>,
        elide_type_imports: bool,
    ) -> Result<CandidateOutput, CandidateError> {
        reprinted(
            super::instrument_candidate_with_binding(
                source,
                file,
                runtime_binding,
                capability_wrapper,
                elide_type_imports,
            ),
            file,
        )
    }

    /// The decisions' and the selections' edits lay out the program the
    /// transformers built: around a statement probe's block and an arrow's,
    /// inside an optional call's helper, in a call's list printed again, and
    /// a default's frame.
    #[test]
    fn the_decisions_and_selections_edits_lay_out_the_transformed_program() {
        let cases = [
            (
                "src/decisions.js",
                "function f(a, b, c) {\n  if (a && b) g();\n  if (a || b) { g(); } else h();\n  if (a && b) return 1\n  while (a && b) g();\n  do { g() } while (a || b)\n  for (let i = 0; a && i < b; i++) g();\n  const x = a && b || c;\n  const y = (a && b) ? 1 : 2;\n  label: if (a && b) g();\n  return x ? y : 0;\n}\nfunction k(p = a && b ? 1 : 2) { return p }\nif (a && !b) g()\nwhile(x) if(a&&b) g()\nconst m = (a, b) => a && b || c;\nswitch (x) { case 1: if (a && b) g(); break; }\n",
            ),
            (
                "src/selections.js",
                "function f(a, b, c, d) {\n  g(a || b);\n  g(a && b.c);\n  g(a ?? b);\n  g((a || b) && c);\n  g(a || b || c || d);\n  const x = a || b\n  const y = a && b, z = c ?? d;\n  let w = a || b;\n  a ||= b;\n  a.p &&= function () {};\n  c ??= () => 1;\n  h = function () {};\n  return a || b\n}\nfunction k(p = a || b, q = (c && d) || a) { return p }\nclass C { x = a || b; static y = c && d || a; }\nexport const e = a || b;\ng(a || (b, c));\n",
            ),
            (
                "src/optional.js",
                "v = s?.[a || 'x'];\nv = s.t?.[ a || 'x' ];\nv = q ?? w(s?.[a || 'x']);\nconst r = o.p?.(n) || n;\nif (o?.p() && q) g();\nf(1, x ||= y, 2);\nnew F(x ??= y);\n[x &&= y, 1];\n",
            ),
        ];
        for (file, source) in cases {
            // `copied` holds the copy to the code generator's program.
            let (output, _) = copied(source, file);
            assert!(output.code.contains("__scH"), "{file}: {}", output.code);
        }
    }

    /// A capability import's edits lay out the program the transform built:
    /// the wrapper's import first in the header, each wrapped local renamed
    /// (shorthand, aliased, default, namespace), and the wrapping `const`
    /// before the next statement's probe, or at the end after the last
    /// import's trailing comment.
    #[test]
    fn the_capability_imports_edits_lay_out_the_transformed_program() {
        let cases = [
            (
                "src/a.mjs",
                "import './setup.mjs';\nimport { ImageBuilder, ordinaryHelper } from './sdk.mjs';\nawait ImageBuilder.build({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\nordinaryHelper();\n",
            ),
            (
                "src/b.mjs",
                "// lead\nimport Def, { X as Y } from \"./sdk.mjs\"\nimport * as NS from './ns.mjs';\nDef.run({ hostPath: 1, guestPath: 2 }); Y.run({ hostRoot: 1, guestRoot: 2 }); NS.go({ hostPath: 1, guestPath: 2 })\n",
            ),
            (
                "src/c.ts",
                "import type { T } from './t';\nexport function f(x: T) { return Sandbox.create({ mounts: [{ source: 'a', target: 'b' }] }); }\nimport { Sandbox } from './sdk' // last\n",
            ),
        ];
        // In a plain run and in a strong pass, whose switches the wrapper's
        // import goes before as well.
        for strong in [Some(false), Some(true)] {
            STRONG_FOR_TEST.with(|flag| flag.set(strong));
            for (file, source) in cases {
                let output =
                    super::instrument_with_import_policy(source, file, "../.supercov/w.mjs", false)
                        .unwrap();
                let copy = LAST_COPY.with(|last| last.borrow_mut().take());
                assert!(matches!(copy, Some(Ok(_))), "{strong:?} {file}: {copy:?}");
                assert!(
                    output.code.contains("__supercovRaw"),
                    "{file}: {}",
                    output.code
                );
            }
        }
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        // After the last import, past its comment, on a line of its own.
        let output = super::instrument_with_import_policy(
            cases[2].1,
            cases[2].0,
            "../.supercov/w.mjs",
            false,
        )
        .unwrap();
        assert!(
            output.code.ends_with(
                "from './sdk'; // last\n const Sandbox=__supercovImportedCapability(__supercovRawSandbox1);"
            ),
            "{}",
            output.code
        );
    }

    /// An optional call whose callee is another call (`a?.b?.()?.()`),
    /// parenthesized, asserted or reprinted, or reached through a private
    /// field the optional member already wraps: each lays out the program
    /// the transformers built.
    #[test]
    fn an_optional_call_on_a_call_or_a_private_field_is_laid_out() {
        let source = concat!(
            "class K { #p: any; #hook: any; m(q: K | undefined) { return [(q?.#p)?.(), q?.#p?.(), q!.#p?.(), (q!.#p)?.(), this.#hook?.(), (q?.#p)()]; } }\n",
            "f = box?.make?.()?.();\n",
            "f = (box?.make?.())?.();\n",
            "f = (box?.make!?.())?.();\n",
            "f = (box?.make?.()!)?.();\n",
            "f = a.b?.(x, y)?.();\n",
            "f = a?.b(x, y, )?.(z);\n",
            "f = a?.b( x , /*c*/ y, )?.();\n",
            "f = a.b?.(x)?.(y);\n",
        );
        let (output, _) = copied(source, "src/calls.ts");
        assert!(output.code.contains("__scOCE"), "{}", output.code);
    }

    /// A decision too wide for the encoding keeps the call-based form, laid
    /// out in each place a decision's test is: a statement's, a
    /// conditional's, a default's frame, an arrow's, with a comma
    /// expression among its conditions. `copied` holds each copy to the
    /// code generator's program.
    #[test]
    fn a_decision_too_wide_for_the_encoding_is_laid_out_wherever_it_is() {
        let wide = (0..34)
            .map(|i| match i {
                5 => "(g(), a5)".to_owned(),
                7 => "o?.m?.(a7)".to_owned(),
                8 => "(x8 ||= y8)".to_owned(),
                10 => "(() => a10)()".to_owned(),
                11 => "o?.[a11]".to_owned(),
                13 => "(x13 &&= y13)".to_owned(),
                14 => "(x14 ??= y14)".to_owned(),
                i if i % 3 == 0 => format!("a{i} || b{i}"),
                i => format!("a{i}"),
            })
            .collect::<Vec<_>>()
            .join(" && ");
        for (file, source) in [
            ("src/if.js", format!("if ({wide}) f();\n")),
            ("src/conditional.js", format!("x = ({wide}) ? 1 : 2;\n")),
            (
                "src/default.js",
                format!("function f(p = ({wide}) ? 1 : 2) {{ return p }}\n"),
            ),
            (
                "src/loops.js",
                format!("while ({wide}) f();\ndo f(); while ({wide})\nfor (; {wide};) f();\n"),
            ),
            (
                "src/arrow.js",
                format!("const k = (p = (({wide}) ? 1 : 2)) => p;\n"),
            ),
        ] {
            let (output, _) = copied(&source, file);
            assert!(
                output.code.contains("__supercovMcdcBegin("),
                "{file}: {}",
                output.code
            );
        }
    }

    /// `instrument_candidate`'s copy as written to the workspace, and what it
    /// is made of: the author's text and Supercov's.
    /// The shapes each transformer records its text around, in a plain run,
    /// with the mutants' probes and in a strong pass: every copy is laid out
    /// from the edits, and is the program the code generator prints (checked
    /// in `generate_output`). Code that leaves its `;` out, directives,
    /// defaults, optional calls and members, route handlers re-exported or
    /// declared, asserted targets, empty bodies and cases, and a file whose
    /// name a backtick string cannot hold.
    /// A string a later file put at the address and length of an earlier one
    /// is told from it by its first or last bytes.
    #[test]
    fn positions_of_a_source_do_not_describe_another_at_its_address() {
        let mut source = "x".repeat(200);
        let positions = super::SourcePositions::new(&source);
        assert!(positions.describes(&source));
        source.replace_range(199..200, "y");
        assert!(!positions.describes(&source));
        source.replace_range(199..200, "x");
        source.replace_range(0..1, "y");
        assert!(!positions.describes(&source));
    }

    #[test]
    fn every_shape_lays_out_in_a_plain_run_with_probes_and_in_a_strong_pass() {
        let fixtures: &[(&str, &str)] = &[
            (
                "src/asi.js",
                "'use strict'\nlet a = 1\nconst f = (x = 1) => x\nfunction g(y = 2) { 'use strict'\n  return y }\nif (a) g()\nelse f()\nfor (const k of [1]) g(k)\nwhile (a < 0) a++\ndo a++\nwhile (a < 3)\nlabel: for (;;) break label\nvar h = function () { return a ? 1 : 2 }\nlet o = { m() { return a && g() } }\na = a || f()\nconst q = () => { 'use strict'\n  return 1 }\nmodule.exports = { a, f, g, h, o, q }\n",
            ),
            (
                "src/optional.mjs",
                "export function run(o, f, p) {\n  o?.m()\n  o.m?.()\n  f?.()\n  f?.()()\n  o?.m?.(1, 2)\n  o?.a.b.m(3)\n  ;(o?.m)()\n  o?.[p]?.()\n  o.k?.[p]\n  return o.n?.(...p) ?? o?.[p]?.(p)\n}\nexport class C { #p = () => 1; run() { return this.#p?.() ?? (this?.#p)?.() } }\n",
            ),
            (
                "src/defaults.mjs",
                "export function d({ a = 1, b: [c = 2] = [] } = {}, ...rest) { return a + c + rest.length }\nexport const e = (x = 1, y = x) => x * y\nexport const k = async ({ m } = { m: 1 }) => m\nexport function u(v = () => 1) { 'use strict'\n  return v() }\n",
            ),
            (
                "src/decisions.mjs",
                "export function t(a, b, c, x) {\n  if (a && b || c) { x++ }\n  switch (x) { case 1: case 2: x++; break; default: }\n  const r = a ? b : c\n  while (a && !b) a = false\n  for (let i = 0; i < 2 && b; i++) x += i\n  return r || (b && c)\n}\nexport function v(a) { if (a) return\n  a = 1\n  return a }\n",
            ),
            (
                "src/infection.mjs",
                "export function i(a, b, list, base, obj) {\n  let s = 'x'\n  let n = a + b\n  n -= 1\n  n *= 2\n  n %= 3\n  n <<= 1\n  obj.x += 1\n  s += 'y'\n  const m = list.filter(v => v > 0).map(String)\n  const w = base?.a.b.some(x => x)\n  const z = base?.some(Boolean)\n  const y = this?.items.filter((x) => x)\n  const q = (list)?.filter(x => x)\n  const r = (base).a?.some(Boolean)\n  const t = (base?.a)?.map(x => x)\n  return a < b && a === b && a != null ? [m, w, z, y, s, q, r, t] : n\n}\n",
            ),
            (
                "src/loops.mjs",
                "export async function fa(xs, use) {\n  for await (const x of xs) use(x)\n  for await (const x of xs) { use(x) }\n  return 1\n}\n",
            ),
            (
                "app/api/items/route.ts",
                "export { GET, POST } from './handlers'\nexport { handler as DELETE } from \"./h\\\\x\"\nexport const PUT = async (request: Request) => new Response('x')\nexport async function PATCH(request: Request) { return new Response(String(request.url)) }\n",
            ),
            ("app/api/one/route.ts", "export { GET } from './handlers'\n"),
            (
                "app/api/two/route.ts",
                "import { helper } from './h'\nexport { GET as HEAD } from './handlers';\nexport const OPTIONS = helper\n",
            ),
            (
                "app/routes/item.tsx",
                "export { action } from './actions'\nexport default function () { return null }\nexport async function loader() { return { ok: true } }\n",
            ),
            (
                "src/asserted.ts",
                "let x: unknown = 0\nconst obj: { y?: number } = {}\n;(x as any) = 1\n;(x satisfies unknown) = 2\n;(obj!.y as number) = 3\n;(x as number) += 1\nexport { x, obj }\n",
            ),
            (
                "src/strong.mjs",
                "export function empty() {}\nexport function cases(x, y) {\n  switch (x) { case 1: case 2: y(); case 3: }\n  const s = (x, y)\n  return s\n}\n",
            ),
            (
                "src/caf\u{e9}'s.mjs",
                "export const t = (a) => a > 1 ? 'b' : 'c'\n",
            ),
            (
                "src/lists.mjs",
                "export function l(f, g, a, b, xs, C) {\n  f(a < b)\n  f /* c */ ( /* d */ a < b , xs /* e */ , )\n  f(...xs, a + b, a <= b)\n  f?.(a > b, b)\n  ;(f || g)(a < b)\n  ;(a ? f : g)(a >= b)\n  new C(a < b, ...xs)\n  new (f())(a < b)\n  new (a ? C : f)(a + b)\n  const r = [, a < b, , ...xs, a + b, ,]\n  const s = [ a < b ]\n  const t = [a, , a > b]\n  return [r, s, t, f(a)(a < b), f.m(a * b, b - a)]\n}\n",
            ),
            (
                "src/lists.ts",
                "export function l<T>(f: <U>(x: boolean, y?: number) => U, a: number, b: number) {\n  f<number>(a < b)\n  f<string>(a < b, a + b)\n  return f < T > (a < b)\n}\n",
            ),
            (
                "src/t10.ts",
                "let x: any = 0\n;(x as any) = x < 1\nexport { x }\n",
            ),
            (
                "src/t11.ts",
                "let x: any = 0\n;((x as any)) = x ? 1 : 2\nexport { x }\n",
            ),
            (
                "src/t12.ts",
                "let x: any = 0\n;(x! as any) = x && 1\nexport { x }\n",
            ),
            (
                "src/t13.ts",
                "let x: any = 0\n;(x as any) ||= 1\nexport { x }\n",
            ),
            (
                "src/t14.ts",
                "let x: any = 0\n;(x as any) ??= x < 2\nexport { x }\n",
            ),
            (
                "src/t15.ts",
                "let x: any = 0\nconst g = () => (x as any) = 1\nexport { x }\n",
            ),
            (
                "src/s1.mjs",
                "export function f(a = b ?? 1, { c = a || 2 } = {}, b) { return a ?? c }\nexport const g = (a = 1 ?? 2) => a || (a && b)\nexport class K { x = this.y ?? 1; static z = 0 || 1; m(p = p ?? 0) { return p } }\nexport const h = (x) => x ? (x ?? 1) : (x || 2)\nexport const i = (x) => [x ?? 1].map((y) => y || 0)\nexport function j(x) { switch (x ?? 0) { case x || 1: return x && 1 } return (() => x ?? 2)() }\nexport const k = async (x) => (await x) ?? (x ? 1 : 2)\nexport const l = (x) => { for (const y of x ?? []) if (y || x) return y ?? x }\nexport const m = (o) => o?.a ?? o?.b?.() ?? (o && o.c)\n",
            ),
            (
                "app/api/w/route.ts",
                "import { h, k } from './h'\nconst on = process.env.X\nexport const GET = on ? h : k\nexport const POST = on || h\nexport const PUT = (0, h)\nexport const DELETE = on && h\nexport const PATCH = h ?? k\nexport const HEAD = on ? async () => new Response(on < 1 ? 'a' : 'b') : k\n",
            ),
            (
                "server.mjs",
                "import http from 'node:http'\nconst on = process.env.X\nhttp.createServer(on ? (q, r) => r.end('a') : (q, r) => r.end(on < 1 ? 'b' : 'c')).listen(0)\nhttp.createServer(on || ((q, r) => r.end())).listen(0)\n",
            ),
            (
                "app/routes/w.tsx",
                "const on = process.env.X\nexport const loader = on ? async () => ({ a: 1 }) : async () => ({ a: on < 1 })\nexport const action = on || (async () => null)\nexport default function () { return null }\n",
            ),
            (
                "app/api/v/route.ts",
                "import { o, a, b } from './h'\nexport const GET = a + b\nexport const POST = o?.h\nexport const PUT = o?.m()\nexport const DELETE = a < b\nexport const PATCH = o.list.filter(x => x)\nexport const HEAD = o?.[a]\n",
            ),
            (
                "server.ts",
                "import http from 'node:http'\nimport { o } from './h'\nhttp.createServer(o?.handler).listen(0)\nhttp.createServer(o?.[0]).listen(0)\nhttp.createServer(o.a?.b).listen(0)\nexport default o?.fetch\n",
            ),
            (
                "src/tla.mjs",
                "const xs = [1]\nawait 0\nfor await (const x of xs) console.log(x)\nfor await (const x of xs) l: console.log(x)\nfor await (const x of xs) ;\nfor await (const x of xs) { }\nexport async function f(ys) { eval('1'); for await (const y of ys) console.log(y)\n  for await (const y of ys) if (y) console.log(y) }\nfor await (const x of xs) if (x) console.log(x); else ;\n",
            ),
            (
                "src/rc.mjs",
                "let x = 0\nexport function r(o, a, b, f, g, C) {\n  o?.m(a < b, a + b)\n  o?.m?.(a < b)\n  o.n?.m(a + b)\n  ;(a ? f : g)(a < b, a * b)\n  ;(a || f)(a + b)\n  new (o?.C)(a < b)\n  new (a ? C : C)(a + b)\n  f(x = a, a < b)\n  o?.m(x = 1)\n  new C(x = 2, ...[a + b])\n  ;[x = 3, a < b]\n  o?.[a](a < b)\n  f?.(a)?.(a + b)\n  return (o?.m)(a - b)\n}\n",
            ),
            (
                "src/rl0.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  f(x ||= a)\n}\n",
            ),
            (
                "src/rl1.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  o?.m(x ??= 1, a)\n}\n",
            ),
            (
                "src/rl2.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  o.n?.m(x &&= a)\n}\n",
            ),
            (
                "src/rl3.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  new (o?.C)(x ||= 2)\n}\n",
            ),
            (
                "src/rl4.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  new C(x ??= a)\n}\n",
            ),
            (
                "src/rl5.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  ;[x ||= 1, , a]\n}\n",
            ),
            (
                "src/rl6.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  ;(a ? f : o.g)(x ||= 3)\n}\n",
            ),
            (
                "src/rl7.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  f?.(x ||= 4)\n}\n",
            ),
            (
                "src/rl8.mjs",
                "let x = 0\nexport function r(o, a, f, C) {\n  return [(o?.m)(x ??= 5)]\n}\n",
            ),
            (
                "src/t2.mjs",
                "export const a = (x) => x < 1\nexport const b = (x) => (x, x + 1)\nexport const c = async (x) => await x\nexport const d = (x) => ({ x })\nexport const e = (x) => x ? 1 : 2\nexport const f = (x) => x && x.y\nexport const g = (x) => x.map(y => y)\nexport const h = x => x?.m()\n",
            ),
            (
                "src/t3.mjs",
                "export function f(a) {\n  { a++ }\n  l: { a++ }\n  if (a) { } else ;\n  while (a) {}\n  for (;a;) ;\n  do ; while (a < 0)\n  if (a) ;\n  try { a++ } catch { } finally { }\n  switch (a) { case 1: { } }\n  return a\n}\n",
            ),
            (
                "src/t4.mjs",
                "export function s(a, b, c) {\n  const x = a ?? b\n  const y = (a || b) ?? (c && a)\n  const z = a < b || c\n  const w = (a ? b : c) || a\n  const v = a?.b ?? c\n  return [x, y, z, w, v]\n}\n",
            ),
            (
                "src/t5.mjs",
                "export function m(o, a, b) {\n  o[a < b] = 1\n  o?.[a + b]\n  o[a ? b : a]\n  o[a && b] += 1\n  return o[(a, b)] ?? o?.[a]?.[b < a]\n}\n",
            ),
            (
                "app/api/x/route.ts",
                "export { GET } from \"./h\\\\x\"\nexport const PUT = async () => new Response('x')\n",
            ),
            (
                "app/api/y/route.ts",
                "export { GET, POST } from \"./h\\\\y\"\nexport const PUT = async () => new Response('x')\n",
            ),
            (
                "app/api/z/route.ts",
                "import { make } from './m'\nexport const GET = make(async () => new Response('x'))\nexport const POST = (async () => new Response('y'))\nexport const PUT = make()\n",
            ),
            (
                "src/t6.mjs",
                "export async function* g(xs, f) {\n  for await (const x of xs) ;\n  for await (const x of xs) f(x)\n  for (const x of xs) yield x < 1\n  const r = (() => xs.length > 0 ? 1 : 2)()\n  return r\n}\n",
            ),
            (
                "src/t7.mjs",
                "export const o = { m: (a) => a ? 1 : 2, n() { return (a) => a || 1 } }\nexport default (a) => a < 1 ? 'x' : 'y'\n",
            ),
            ("src/empty.mjs", ""),
            ("src/directive.js", "'use strict'\n// only a comment\n"),
            (
                "src/declared.ts",
                "declare function f(): void\nexport type T = 1\n",
            ),
            (
                "app/api/m1/route.ts",
                "export { helper, GET } from './h'\nexport const PUT = async () => new Response('x')\n",
            ),
            (
                "app/api/m2/route.ts",
                "export {helper,GET} from './h'\nexport {GET as POST,other} from './h'\nexport const PUT = async () => new Response('x')\n",
            ),
            (
                "app/api/m3/route.ts",
                "export { GET , helper } from './h'\nexport { helper as h2, GET as HEAD, POST } from './h'\nexport { PATCH, DELETE, a } from './h'\nexport const PUT = async () => new Response('x')\n",
            ),
            (
                "src/spaced.mjs",
                "export async function s(f, a, b, C) {\n  f (a < b)\n  f( a < b )\n  f(a < b, )\n  f (\n    a + b\n  )\n  ;(async () => 1)(a < b)\n  ;(function () {})(a + b)\n  ;(f, f)(a < b)\n  ;(await f)(a < b)\n  new (f())(a < b)\n  new C (a < b)\n  return [ a < b ]\n}\n",
            ),
            (
                "src/callees.mjs",
                "export function k(F, f, a, b) {\n  new F()(a < b)\n  f`x`(a < b)\n  if (new.target) new.target(a < b)\n  new new.target(a < b)\n  f()(a < b)\n}\n",
            ),
            (
                "src/lexed.mjs",
                "export function lex(a, b, $c, _d, ü) {\n  const o = a > b ? { k: 'x{y', 'q': \"q\\\"}\" } : { k: `t${a}u\\`${ { b: 1 }.b }v`, q: /[/{]x\\//g }\n  const r = a > b ? { k: a / b / 2, q: (a) / 2, s: [a][0] / 2, t: o.k / 2 } : {}\n  const w = a > b ? { k: typeof /x{/, q: $c / 2, s: _d / 2, t: ü / 2, u: '\\'' } : {}\n  const v = a > b ? { k: void /x/, q: `${`${a}`}`, s: `a\\${b}`, t: \"a\" / 2, u: `x` / 2 } : {}\n  const z = a > b ? { k: (() => { return /{/ })(), q: [/a/, { r: /b/i }] } : { }\n  const m = a > b ? `line\n${a}\nend` : ''\n  const p = a - { k: `t${a}u\\`${ { b: 1 }.b }v`, q: `x\\${y}a$b`, r: $c, s: {}, t: /[/{]x\\//g, u: 'q\\'{', v: _d, w: ü }.k\n  const d = a - { k: a / b, q: (a) / 2, s: [a][0] / 2, t: $c / 2, u: _d / 2, v: 'x' / 2, w: `x` / 2, y: {}.k / 2, z: typeof /x{/, x: void /x/ }.k\n  if (a > b) { return a + o.k + r.k + w.k + v.k + z.k + m + p + d }\n  return 0\n}\n",
            ),
            (
                "src/joins.mjs",
                "export function j(a, b, ü, $x, _y) {\n  const s = delete[a < b][0]\n  const t = typeof[a < b][0]\n  const u = a+ +(a < b) - -(a < b)\n  const v = void[a < b]\n  const w = ü in{ k: a < b }\n  const x = $x+ +[a < b][0], y = _y- -[a < b][0]\n  if(a < b) return[a < b]\n  if(a > b) throw[a < b]\n  const o = [typeof[1]?.r, void[2]?.r, a- -[3]?.r, a+ +[4]?.r, ü in[5]?.r, delete[6]?.r, $x instanceof[7]?.r]\n  return-(a < b)\n}\nexport async function* g(a, b) {\n  yield[a < b]\n  await[a < b]\n  yield*[a < b]\n}\n",
            ),
            (
                "src/nosemi.mjs",
                "export function n(o, xs, a, b, f, g) {\n  \"use strict\"\n  let r = o?.a?.(a ?? b)\n  for (const x of xs) f(x)\n  while (a < b) a++\n  for (let i = 0; i < 2; i++) g(i)\n  if (a) for (const y of xs) f(y)\n  else while (b) b--\n  const v = a > b ? a : b\n  const w = a && b || o?.c?.()\n  let u = o?.d?.(), t = a || b\n  const s1 = o.f?.()?.[xs], s2 = o.f?.()?.[a < b], s3 = o.f?.()?.[a || b], s4 = o.g?.(a, b)?.(a, b)\n  return r ?? v ?? w ?? u ?? t\n}\nexport const m = (o) => {\n  \"use strict\"\n  return o?.e?.()\n}\nexport function p(o) {\n  'use strict'\n  const k = o?.f?.()\n  return k\n}\nexport function q(o, xs, f, g) {\n  const { q = 1 } = o\n  let [r = 2] = xs\n  for (const { z = 2 } of xs) f(z)\n  for (const [y = 3] of xs) g(y)\n  for (const k in o) f(k)\n  for (const v of xs) g(v)\n  return q + r\n}\nfor (const k in globalThis) String(k)\nfor (const v of []) String(v)\nconst { top = 1 } = globalThis\nfor (const { w = 4 } of []) String(w)\n",
            ),
            (
                "src/round4.mjs",
                "_lead()\nexport function r4(o, a, b, g, f) {\n  const c1 = g()?.(), c2 = o?.h()?.(), c3 = o?.i?.()?.(), c4 = o?.[a]\n  f(a)\n  switch (a) { case 1: f(b); break; default: f(a) }\n  if ((a < b) && f) f(a)\n  if (o?.f?.() && b) f(b)\n  if ((a, b) && f) f(a)\n  const ar = (x) => { f(x); return x && a }\n  if (a) { const ok = a && b }\n  const ok2 = a || b\n}\n",
            ),
            (
                "src/assigned-trees.mjs",
                "export function t(o, a, b, c, f) {\n  o.m ??= a && b\n  o.n ||= a || b && c\n  a &&= b ??= c || a\n  if (o.k ??= a && b) f(o)\n  a ||= b ? c : a\n  a ??= o?.m?.(b)\n  a ||= b < c\n  a ??= (b && c)\n  f(a ||= b && c, a ??= b ||= c)\n  return b ??= a && f(c)\n}\nexport const u = (o, x = o.k ??= o.a && o.b) => x\n",
            ),
            (
                "app/entry.server.js",
                "export default function (request) {\n  return new Response(String(request))\n}\n",
            ),
            (
                "app/entry.server.ts",
                "export default function <T>(request: T) {\n  return new Response(String(request))\n}\n",
            ),
            (
                "src/a$b'c.mjs",
                "export function d(a, b) {\n  return a && b\n}\n",
            ),
            (
                "src/keys.mjs",
                "export const WORDS = { \"it's\": 'a', $x: 'b', \"a`b\": { \"c\\\\d\": 'e' } }\nexport function w(k) {\n  return WORDS[k] ?? WORDS[\"it's\"] ?? String(WORDS.$x)\n}\n",
            ),
            (
                "src/sequence.mjs",
                "export function q(a, b, f) {\n  if (f(a), b) f(b)\n  while ((f(a), b < 2)) b++\n  debugger\n  ;[a] = [b]\n  return a\n}\n",
            ),
        ];
        let modes: [(&str, Option<bool>, Option<bool>); 3] = [
            ("plain", Some(false), Some(false)),
            ("probes", Some(true), Some(false)),
            ("strong", None, Some(true)),
        ];
        let mut failed = Vec::new();
        for (mode, mutants, strong) in modes {
            MUTANTS_FOR_TEST.with(|flag| flag.set(mutants));
            STRONG_FOR_TEST.with(|flag| flag.set(strong));
            for (file, source) in fixtures {
                let output = super::instrument_candidate(source, file);
                let copy = LAST_COPY.with(|last| last.borrow_mut().take());
                match (output, copy) {
                    (Ok(_), Some(Ok(_))) => {}
                    // A strong pass writes a file with no mutant as it was.
                    (Ok(_), None) if mode == "strong" => {}
                    (output, copy) => {
                        failed.push(format!("{mode} {file}: {:?} {:?}", output.err(), copy))
                    }
                }
            }
        }
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    fn copied(source: &str, file: &str) -> (CandidateOutput, Vec<crate::js_copy::Piece>) {
        let output = super::instrument_candidate(source, file);
        let pieces = LAST_COPY
            .with(|last| last.borrow_mut().take())
            .expect("the copy was laid out")
            .unwrap_or_else(|why| panic!("{file}: {why}"));
        (output.unwrap(), pieces)
    }

    /// Every shape of code comes out as the author's text, byte for byte, with
    /// Supercov's code inserted: what is left once the insertions are taken
    /// out is the source. Supercov's code is on the lines it was inserted at.
    #[test]
    fn the_copy_is_the_authors_text_with_supercovs_code_inserted() {
        let fixtures = [
            (
                "src/early.js",
                "function guard(x) {\n  if (!x) return 'none';\n  const parts = [x];\n  return parts.join(',');\n}\nfunction chain(n) {\n  if (n < 0) {\n    return 'negative';\n  } else if (n === 0) {\n    return 'zero';\n  }\n  return n > 1 ? 'big' : 'small';\n}\nmodule.exports = { guard, chain };\n",
            ),
            (
                "src/loops.js",
                "export function sum(list) {\n  let total = 0;\n  for (let i = 0; i < list.length; i++) {\n    if (list[i] < 0) continue;\n    total += list[i];\n  }\n  outer: for (const row of list) {\n    for (const cell of row) if (cell) break outer;\n  }\n  do { total += 1 } while (total < 3)\n  for (const key in list) total += key.length\n  return total\n}\n",
            ),
            (
                // Statements that rely on automatic semicolon insertion, and
                // one that starts with a bracket.
                "src/asi.js",
                "let a = 1\nlet b = a\n;[1, 2].forEach((x) => console.log(x))\nconst c = (a + b)\nfunction h() { return a }\nif (a) b = 2\nexport { a, b, c, h }\n",
            ),
            (
                "src/functions.js",
                "export const one = () => 1\nexport const pair = (x) => ({ x, y: x ? x : 0 })\nexport const block = (x) => { const y = x || 0; return y }\nexport function defaults(a = 1, { b = 2 } = {}, ...rest) { return a + b + rest.length }\nexport const object = { method(a) { return a ? 'yes' : 'no' }, get v() { return 1 } }\nexport class Shape { static count = 0; #s = 1; constructor(w) { this.w = w ?? 1 } get area() { return this.w * this.#s } }\n",
            ),
            (
                "src/text.js",
                "export const t = (x) => `a ${x ? 'y' : 'n'} b ${x && x.y} c`;\nexport const tagged = (x) => String.raw`${x || 'none'}`;\n",
            ),
            (
                "src/view.jsx",
                "export function View({ items, title }) {\n  return (\n    <section>\n      {title && <h1>{title}</h1>}\n      {items.length ? items.map((i) => <li key={i}>{i}</li>) : <p>none</p>}\n    </section>\n  );\n}\n",
            ),
            (
                "src/comments.js",
                "// leading\nexport function f(a /* first */, b) {\n  // inside\n  if (a /* test */ && b) return 1; // after\n  /* before */ return 2;\n}\n/** trailing */\n",
            ),
            (
                "src/typed.ts",
                "import type { Options } from './options';\nexport interface Box<T> { value: T }\nexport enum Kind { A, B }\nexport function open<T>(box: Box<T> | null, options?: Options): T | undefined {\n  if (!box) return undefined;\n  const value = box.value as T;\n  return options ? value : (value satisfies T);\n}\n",
            ),
            (
                "app/api/items/route.ts",
                "export async function GET(request: Request) {\n  if (!request) return new Response('no');\n  return Response.json({ ok: true });\n}\n",
            ),
        ];
        for (file, source) in fixtures {
            let (output, pieces) = copied(source, file);
            // A route handler is exported by a wrapper of Supercov's under its
            // own name: the author's `export` and the name are all of the
            // author's text the copy leaves out.
            let expected = if file.ends_with("route.ts") {
                source.replacen("export async function GET", "async function ", 1)
            } else {
                source.to_string()
            };
            assert_eq!(
                crate::js_copy::authored_text(source, &pieces),
                expected,
                "{file}\n{}",
                output.code
            );
            for piece in &pieces {
                if let crate::js_copy::Piece::Inserted(text) = piece {
                    assert!(!text.contains('\n'), "{file}: {text}");
                }
            }
            assert!(
                output.code.matches('\n').count() >= source.matches('\n').count(),
                "{file}\n{}",
                output.code
            );
        }
    }

    /// A route re-export whose handler a request-phase wrapper exports
    /// instead loses that one specifier and its comma, in either order, and
    /// keeps the other as the author wrote it (a shorthand specifier is its
    /// local and its exported name at one place, both the author's).
    #[test]
    fn a_route_reexport_loses_the_wrapped_specifier_and_its_comma() {
        for source in [
            "export { sharedLoader as loader, extra } from './shared.ts';\n",
            "export { extra, sharedLoader as loader } from './shared.ts';\n",
        ] {
            let (output, _) = copied(source, "app/routes/reexport.ts");
            assert!(
                output.code.contains("export { extra } from './shared.ts';"),
                "{source}\n{}",
                output.code
            );
            assert!(
                output.code.contains("__supercovloaderCoverageOriginal"),
                "{source}\n{}",
                output.code
            );
        }
    }

    /// Supercov's code around the author's expressions is printed as the
    /// generator prints the program: an optional access Supercov spelled out
    /// keeps its `?.`, and an author's function in an argument slot gets no
    /// parens of Supercov's (the printer keeps them, as a hint that it is
    /// called at once). A sequence in such a slot keeps its own, and a type
    /// Supercov gives a defaulted parameter follows its name. An arrow's
    /// expression body stays an expression, a directive and a statement the
    /// author left to automatic semicolons end before Supercov's text, and
    /// Supercov's text never runs into the author's word before it.
    #[test]
    fn supercovs_code_around_the_authors_expressions_is_the_generators_program() {
        for (file, source) in [
            (
                "src/chain.js",
                "export function g(o) {\n  return o?.a?.b ?? o?.[\"d\"]?.e;\n}\n",
            ),
            (
                "src/assign.js",
                "export function f(named, x) {\n  named &&= function () { return x; };\n  named ||= (function () { return 1; });\n  named ??= [function () {}, () => x];\n  return named;\n}\n",
            ),
            (
                "src/with.cjs",
                "function f(a) {\n  with (a) {\n    return () => x;\n  }\n}\nmodule.exports = f;\n",
            ),
            (
                "src/invoked.js",
                "export const r = (() => 3)?.();\nexport const s = (function () { return 4; })?.();\n",
            ),
            (
                "src/directive.js",
                "export function d() {\n  'use something'\n}\nexport const e = function () { \"x\" };\n",
            ),
            (
                "src/asi.js",
                "export function t(o) {\n  let a = () => a\n  a?.()?.length\n  return a\n}\n",
            ),
            (
                "src/delete.js",
                "export function del(o) {\n  return delete[1]?.r;\n}\n",
            ),
            (
                "src/label.ts",
                "export function decode<E extends 'utf8' | 'hex' = 'utf8'>(text: string, encoding = 'utf8' as E): string {\n  return encoding === 'hex' ? text.toUpperCase() : text;\n}\n",
            ),
            (
                "src/defaults.ts",
                "export const run = async (fn: () => Promise<number>, retries = 2): Promise<number> => {\n  let last = 0;\n  while (retries-- > 0) last = await fn();\n  return last;\n};\nexport function pick(client: { id: number } | null, strict = false, label: string = \"x\") {\n  return strict && client ? client.id : label;\n}\n",
            ),
            (
                "src/sequence.js",
                "export function s(a, b) {\n  a(), b();\n  for (let i = 0, j = 1; i < 2; i++, j++) a(i, j);\n  const v = (a(), b());\n  return v || (a(), b());\n}\n",
            ),
        ] {
            let (output, pieces) = copied(source, file);
            assert_eq!(
                crate::js_copy::authored_text(source, &pieces),
                source,
                "{file}\n{}",
                output.code
            );
        }
    }

    /// Shapes the instrumenter has to place probes around: each
    /// instruments (output that does not parse is an error), and a test
    /// file's assertions are counted through every way of importing them.
    #[test]
    fn every_shape_instruments_and_every_assertion_import_counts() {
        for (file, source) in [
            (
                "src/a.js",
                "export default function f(a, b) { return (a && b) || (a, b); }\n",
            ),
            (
                "src/b.ts",
                "export function g(x = 1, y?: number): number { return -1 + x + (y ?? 0); }\nlet z;\nexport const t = `a${z}b`;\nexport const u = `plain`;\n",
            ),
            (
                "src/c.jsx",
                "export const V = ({ x }) => <div>{}{/* c */}{x ? 1 : 2}</div>;\n",
            ),
            (
                "src/d.js",
                "const k = 'a';\nexport const o = { [k]: 1, [`t`]: 2 };\nString(o);\nconst a = null;\na?.b();\na?.();\na?.y?.z;\n",
            ),
            (
                "src/e.js",
                "import * as stylex from '@stylexjs/stylex';\nexport const s = stylex.create({ a: { color: 'red' } });\n",
            ),
            (
                "app/routes/x.jsx",
                "export async function loader() { return null; }\nexport async function action() { return null; }\nexport default function R() { return null; }\n",
            ),
            (
                "app/entry.server.jsx",
                "export default function handleRequest() { return 1; }\n",
            ),
            // A route module of nothing, and one whose export lists name no
            // handler.
            ("app/routes/empty.jsx", ""),
            (
                "app/routes/listed.jsx",
                "export {} from './x.js';\nconst helper = 1;\nexport { helper };\n",
            ),
            (
                "src/f.js",
                "export function f(a, b) {\n  switch (a) { case 1: break; default: }\n  label: for (;;) { break label; }\n  for (const x of []) ;\n  while (a) b();\n  do {} while (0);\n}\n",
            ),
            (
                "src/g.js",
                "export function g(b, c, e, f, h, i, p, q) {\n  const a = b && c;\n  const d = (e || f);\n  let w = (f ?? h) && i;\n  if ((p && q)) { return w; }\n  return [a, d];\n}\n",
            ),
            (
                "src/h.js",
                "export function h(x, y, z, arr) {\n  x = y || z;\n  x ||= y;\n  x += 1;\n  arr.map(function (v) { return v; });\n  setTimeout(() => {}, 1);\n  return x;\n}\n",
            ),
            (
                "src/i.ts",
                "declare const q: number;\ndeclare function r(): void;\nexport type T = { a: string };\nimport type { U } from './u';\nexport enum E { A }\nexport namespace N { export const n = 1; }\nexport class C { constructor(private readonly v = 1) {} m(): number { return this.v; } }\n",
            ),
        ] {
            let out = instrument_candidate(source, file)
                .unwrap_or_else(|error| panic!("{file}: {error:?}\n{source}"));
            assert!(!out.code.is_empty(), "{file}");
        }
        for (source, assertions) in [
            (
                "import assert from 'node:assert';\nimport test from 'node:test';\ntest('a', () => { assert.strict.equal(1, 1); assert(1); });\n",
                2,
            ),
            (
                "import { strict as assert } from 'assert';\ntest('b', () => { assert.ok(true); });\n",
                1,
            ),
            (
                "const assert = require('node:assert');\ntest('c', () => { assert.strict.equal(1, 1); assert.strict.deepEqual([], []); });\n",
                2,
            ),
            (
                "import expect from 'expect';\ntest('d', () => { expect(1).toBe(1); });\n",
                1,
            ),
            ("test('e', () => { notExpect(1); });\n", 0),
        ] {
            let out = instrument_node_assertion_phases(source, "tests/x.test.mjs")
                .unwrap_or_else(|error| panic!("{error:?}\n{source}"));
            assert_eq!(out.assertions, assertions, "{source}\n{}", out.code);
            if source.contains("assert.strict.equal") {
                assert!(
                    out.code.contains("\"node:assert/strict.equal\""),
                    "{}",
                    out.code
                );
            }
        }
    }

    /// More shapes the instrumenter reads: optional links in every
    /// position, negations of literals and names, template literals with and
    /// without substitutions, `String()` with and without an argument,
    /// route modules of each framework, names its helpers must step around,
    /// and StyleX's compile-time and runtime calls. Each instruments to
    /// source that parses again.
    #[test]
    fn more_shapes_instrument_to_source_that_parses() {
        for (file, source) in [
            (
                "src/m.js",
                "const a = {}, k = 'x';\nexport const r = [a?.b.c, a.b?.c(), a?.[k], a?.b?.(), -k, -1, `t`, `${k}`, String(), String(a)];\n",
            ),
            (
                "app/routes/y.tsx",
                "export const loader = async () => null;\nexport async function action() { return null; }\nexport function meta() { return []; }\n",
            ),
            (
                "app/api/x/route.ts",
                "export async function GET() { return new Response('x'); }\nexport async function helper() { return 1; }\n",
            ),
            (
                "app/entry.server.tsx",
                "export default function handleRequest(): number { return 1; }\n",
            ),
            (
                "src/under.js",
                "const _a = 1, __b = 2, a$1 = 3;\nexport function f(_) { return _ ? _a : __b + a$1; }\n",
            ),
            (
                "src/nonnull.ts",
                "declare const a: { b?: { c: number } } | undefined;\nexport const v = a?.b!.c;\n",
            ),
            (
                "src/style.js",
                "import * as stylex from '@stylexjs/stylex';\nexport const s = stylex.create({ a: { color: 'red' } });\nexport const k = stylex.keyframes({ from: { opacity: 0 } });\nexport const p = (x) => stylex.props(x);\n",
            ),
        ] {
            let out = instrument_candidate(source, file)
                .unwrap_or_else(|error| panic!("{file}: {error:?}\n{source}"));
            assert!(!out.code.is_empty(), "{file}");
        }
        for (source, assertions) in [
            ("test('g', () => { expect(1).toBe(1); check(2); });\n", 1),
            (
                "const assert = require('assert');\ntest('h', () => { assert.ok(1); });\n",
                1,
            ),
        ] {
            let out = instrument_node_assertion_phases(source, "tests/y.test.mjs")
                .unwrap_or_else(|error| panic!("{error:?}\n{source}"));
            assert_eq!(out.assertions, assertions, "{source}\n{}", out.code);
        }
    }

    /// Text edits are refused where they overlap, run past the source,
    /// are reversed, or would add or remove a line.
    #[test]
    fn text_edits_that_overlap_or_move_a_line_are_refused() {
        let edit = |start: usize, end: usize, text: &str| TextEdit {
            start,
            end,
            rank: 0,
            text: text.into(),
        };
        let source = "a(1);\nb(2);\n";
        let apply = |edits: Vec<TextEdit>| match apply_text_edits(source, edits, "a.test.js") {
            Ok((code, _)) => code,
            Err(CandidateError::Parse(reasons)) => reasons.join("; "),
            Err(error) => format!("{error:?}"),
        };
        assert_eq!(apply(vec![edit(0, 4, "x(9)")]), "x(9);\nb(2);\n");
        assert!(
            apply(vec![edit(0, 4, "x"), edit(2, 5, "y")]).contains("overlapping assertion edits")
        );
        assert!(apply(vec![edit(5, 99, "x")]).contains("overlapping assertion edits"));
        assert!(apply(vec![edit(4, 2, "x")]).contains("overlapping assertion edits"));
        assert!(apply(vec![edit(0, 4, "x(\n9)")]).contains("would move a line"));
        assert!(apply(vec![edit(4, 7, ";")]).contains("would move a line"));
    }

    #[test]
    fn indexed_positions_agree_with_counting_from_the_top() {
        // The long line passes several checkpoints.
        let source = &format!(
            "const s = 'naïve 🚀';\n\nexport function f(a) {{\n  return a ? 'é' : s;\n}}\n// 日本\nconst t = '{}';\nx",
            "é🚀x".repeat(400)
        );
        let source = source.as_str();
        let counted: Vec<_> = source
            .char_indices()
            .map(|(offset, _)| {
                (
                    line_and_utf16_column(source, offset),
                    stable_id(source, "f.js", "k", Span::new(0, offset as u32), ""),
                )
            })
            .collect();
        let _positions = PositionScope::enter();
        for ((offset, _), (position, id)) in source.char_indices().zip(counted) {
            assert_eq!(
                line_and_utf16_column(source, offset),
                position,
                "offset {offset}"
            );
            assert_eq!(
                stable_id(source, "f.js", "k", Span::new(0, offset as u32), ""),
                id
            );
        }
    }

    #[test]
    fn a_module_names_its_helpers_plainly_and_a_script_per_file() {
        // A file that imports or exports is a module, with names of its own;
        // only a classic script, which shares the page's, needs them unique.
        let module = instrument_direct_candidate(
            "export function f(x) { if (x) { return 1; } return 2; }",
            "public/m.js",
        )
        .unwrap();
        assert!(
            module.code.contains("var __supercovMcdcBegin = "),
            "{}",
            module.code
        );
        let script = instrument_direct_candidate(
            "function f(x) { if (x) { return 1; } return 2; }",
            "public/s.js",
        )
        .unwrap();
        assert!(
            script.code.contains("var __supercovMcdcBegin_"),
            "{}",
            script.code
        );
    }

    #[test]
    fn classic_scripts_share_application_globals_but_not_probe_bindings() {
        // TodoMVC's ES5 app loads several classic scripts into one document.
        // They share the global lexical scope, so a second
        // `const __supercovMcdcBegin` was a SyntaxError and no item was added.
        let a = instrument_direct_candidate(
            "var count = 0; function increment() { if (count >= 0) { count += 1; } }",
            "public/a.js",
        )
        .unwrap();
        let b = instrument_direct_candidate("increment(); var observed = count;", "public/b.js")
            .unwrap();
        let runtime = include_str!("../runtime-assets/javascript/runtime.mjs");
        let runtime = &runtime[..runtime.rfind("\nexport {").unwrap()];
        let script = format!(
            "const vm = require('node:vm'); const ctx = vm.createContext({{ setTimeout, clearTimeout, queueMicrotask, console }});\
             vm.runInContext({}, ctx); vm.runInContext({}, ctx); vm.runInContext({}, ctx);\
             if (ctx.observed !== 1) throw Error('shared globals changed');\
             vm.runInContext({}, ctx);\
             if (ctx.observed !== 2) throw Error('a repeated script changed');",
            serde_json::to_string(runtime).unwrap(),
            serde_json::to_string(&a.code).unwrap(),
            serde_json::to_string(&b.code).unwrap(),
            serde_json::to_string(&b.code).unwrap()
        );
        // Through stdin: the script carries the whole runtime, longer than a
        // Windows command line may be.
        let mut node = std::process::Command::new("node")
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("Node.js for the JavaScript regression");
        std::io::Write::write_all(&mut node.stdin.take().unwrap(), script.as_bytes()).unwrap();
        let result = node.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    /// Shapes no other source holds -- labelled statements, an empty
    /// switch and export list, computed keys, a template's expressions, a
    /// constant operand of `||`, `??` and `??=`, a non-null assertion -- are
    /// instrumented and stay a module that parses.
    #[test]
    fn every_rarer_shape_is_instrumented_into_a_module_that_parses() {
        let source = r#"export {};
export { };
const k = "key";
const o = { [k]: 1, plain: 2 };
class C { [k] = 1; static t = `a${k ? 1 : 2}b`; }
outer: try { o.plain++; } catch { o.plain--; }
around: for (let i = 0; i < 2; i++) { if (i) break around; }
choice: switch (o.plain) { case 1: break choice; default: break; }
switch (k) {}
const v = (false || o.plain) && (o.missing ?? k);
const w = (o as { plain?: number })!.plain;
let q: number | undefined;
q ??= 1;
q ||= 2;
export const r = v && w && q;
"#;
        let output = instrument_candidate(source, "src/shapes.ts").unwrap();
        assert!(!output.points.is_empty());
        let allocator = oxc_allocator::Allocator::default();
        let reparsed = oxc_parser::Parser::new(
            &allocator,
            &output.code,
            oxc_span::SourceType::from_path("shapes.ts").unwrap(),
        )
        .parse();
        assert!(
            reparsed.errors.is_empty(),
            "{:?}\n{}",
            reparsed.errors,
            output.code
        );
        // Nothing to instrument is nothing changed.
        let empty = instrument_candidate("", "src/empty.ts").unwrap();
        assert!(empty.points.is_empty());
    }

    /// A route module's `loader` runs on the server only, and a bundler
    /// drops it from the browser's chunk. What it decides must go with it:
    /// the module names its decisions by id and width, never by their text,
    /// so the text is in the code only where the code is. A decision too
    /// wide for the encoding is begun with its width, too.
    /// Next decides `process.env.NEXT_RUNTIME` when it builds each bundle,
    /// and drops the branch the bundle cannot run with its imports: the test
    /// stays as written for it to read. A test joined with anything else is
    /// a decision like any other.
    #[test]
    fn a_runtime_test_next_decides_at_build_is_left_as_written() {
        let source = "export async function register() {\n  if (process.env.NEXT_RUNTIME === \"nodejs\") {\n    await import(\"./node-only\");\n  }\n  if (process.env[\"NEXT_RUNTIME\"] !== \"edge\") {\n    await import(\"./also-node\");\n  }\n  if (!(\"edge\" == process.env.NEXT_RUNTIME)) {\n    await import(\"./still-node\");\n  }\n  if (process.env.NEXT_RUNTIME === \"nodejs\" && globalThis.ready) {\n    await import(\"./ready\");\n  }\n  if (config.NEXT_RUNTIME === \"nodejs\") {\n    await import(\"./configured\");\n  }\n  if (process.env.NEXT_RUNTIME === wanted) {\n    await import(\"./wanted\");\n  }\n}\n";
        let output = instrument_candidate(source, "src/instrumentation.ts").unwrap();
        for test in [
            "if (process.env.NEXT_RUNTIME === \"nodejs\") {",
            "if (process.env[\"NEXT_RUNTIME\"] !== \"edge\") {",
            "if (!(\"edge\" == process.env.NEXT_RUNTIME)) {",
        ] {
            assert!(output.code.contains(test), "{test}\n{}", output.code);
        }
        // Joined with anything else, read off another object than
        // `process.env`, or compared with something not written out, it is
        // no test the bundler decides.
        for measured in [
            "if (process.env.NEXT_RUNTIME === \"nodejs\" && globalThis.ready) {",
            "if (config.NEXT_RUNTIME === \"nodejs\") {",
            "if (process.env.NEXT_RUNTIME === wanted) {",
        ] {
            assert!(
                !output.code.contains(measured),
                "{measured}\n{}",
                output.code
            );
        }
        assert_eq!(output.decisions.len(), 3, "{:?}", output.decisions);
        // The branches' statements are measured all the same.
        assert!(
            output.points.iter().any(|point| point.line == 3),
            "{:?}",
            output.points
        );
    }

    #[test]
    fn a_module_carries_no_decision_text_beyond_its_own_code() {
        let wide = (0..33)
            .map(|index| format!("process.env.WIDE_{index}"))
            .collect::<Vec<_>>()
            .join(" && ");
        let source = format!(
            "export async function loader() {{\n  if (process.env.QSTASH_RETRIES && process.env.QSTASH_TOKEN) return 1;\n  if ({wide}) return 2;\n  return 0;\n}}\nexport default function Page({{ ready }}) {{\n  return ready ? 'ready' : 'waiting';\n}}\n"
        );
        let output = instrument_candidate(&source, "app/routes/jobs.tsx").unwrap();
        for text in ["process.env.QSTASH_RETRIES", "process.env.WIDE_32"] {
            assert_eq!(
                output.code.matches(text).count(),
                1,
                "{text}\n{}",
                output.code
            );
        }
        assert!(output.code.contains("decisionWidths"), "{}", output.code);
    }

    #[test]
    fn a_module_names_its_table_by_key_and_carries_no_id() {
        let source = "export function pick(a, b, options = {}) {\n  if (a && b) return a || b;\n  return options.name ?? 'none';\n}\n";
        let output = instrument_candidate(source, "src/pick.js").unwrap();
        let table = output.probe_table.as_ref().unwrap();
        assert!(!table.points.is_empty() && !table.decisions.is_empty());
        assert!(
            output.code.contains(&format!("\"{}\"", table.key)),
            "{}",
            output.code
        );
        for id in table.points.iter().chain(&table.decisions) {
            assert!(!output.code.contains(id.as_str()), "{id}\n{}", output.code);
        }
        // A selection's two short outcomes are one id at two places, and the
        // module says the second is the first.
        let repeated = repeated_places(&table.points);
        assert!(!repeated.is_empty());
        for pair in repeated.chunks(2) {
            assert_eq!(table.points[pair[0]], table.points[pair[1]]);
            assert!(pair[1] < pair[0]);
        }
        assert!(output.code.contains("pointAliases"), "{}", output.code);
        // The same source names the same table; another file, another.
        let again = instrument_candidate(source, "src/pick.js").unwrap();
        assert_eq!(again.probe_table.as_ref(), Some(table));
        let other = instrument_candidate(source, "src/other.js").unwrap();
        assert_ne!(other.probe_table.unwrap().key, table.key);
    }

    /// A decision's index, a selection tree's or a default's slot is no
    /// point: a module with a decision merges its other functions' probes as
    /// one without would.
    #[test]
    fn a_decision_does_not_keep_another_function_from_merging() {
        let plain = "export function pair(p) {\n  return p[0];\n}\n";
        let decided = format!(
            "{plain}export function f(x) {{\n  return typeof x === \"object\" ? 1 : 2;\n}}\n"
        );
        for source in [plain.to_owned(), decided] {
            let output = instrument_candidate(&source, "src/pair.js").unwrap();
            let pair = output
                .code
                .split("export function pair")
                .nth(1)
                .and_then(|rest| rest.split("\n}").next())
                .unwrap();
            assert_eq!(
                pair.lines()
                    .filter(|line| line.trim().starts_with("__scH"))
                    .count(),
                1,
                "{}",
                output.code
            );
            assert_eq!(
                output.probe_table.as_ref().unwrap().follows.len(),
                if source.contains("typeof") { 2 } else { 1 },
                "{}",
                output.code
            );
        }
    }

    /// A statement in a loop body repeats, and its probe keeps the inline
    /// check; outside a loop, and in a function a loop calls, a probe is the
    /// call alone, which checks for itself.
    #[test]
    fn a_probe_in_a_loop_keeps_its_check_and_one_outside_is_a_call() {
        let source = "export function f(items) {\n  let total = 0;\n  for (const item of items) {\n    total += item;\n    items.forEach((x) => {\n      total += x;\n    });\n  }\n  while (total > 10) total -= 10;\n  return total;\n}\n";
        let output = instrument_candidate(source, "src/f.js").unwrap();
        let lines = output.code.lines().map(str::trim).collect::<Vec<_>>();
        // A compound assignment carries its infection probe, which reads
        // the target and the operand: `total += assignV2(site, total, x, 0)`.
        let written = |line: &str, statement: &str| {
            line == statement
                || statement
                    .strip_suffix(';')
                    .and_then(|statement| statement.split_once("= "))
                    .is_some_and(|(target, operand)| {
                        line.starts_with(&format!("{target}= "))
                            && (line.ends_with(&format!(", {operand}, 0);"))
                                || line.ends_with(&format!(", {operand}, 1);")))
                    })
        };
        let before = |statement: &str| {
            let at = lines
                .iter()
                .position(|line| written(line, statement))
                .unwrap_or_else(|| panic!("{statement}\n{}", output.code));
            lines[at - 1]
        };
        let call = |line: &str| {
            line.starts_with("__scH") && line.ends_with(");") && !line.contains(" || ")
        };
        let inline = |line: &str| line.contains(".e || __scH");
        assert!(call(before("let total = 0;")), "{}", output.code);
        assert!(inline(before("total += item;")), "{}", output.code);
        assert!(call(before("total += x;")), "{}", output.code);
        assert!(inline(before("total -= 10;")), "{}", output.code);
        assert!(call(before("return total;")), "{}", output.code);
    }

    /// A function's entry and its first statement are one probe, which the
    /// table says is both; a statement after a call keeps its own, since the
    /// call can throw before it.
    #[test]
    fn a_probe_right_after_another_is_carried_by_it() {
        let source = "export function f(x) {\n  const y = g(x);\n  return y;\n}\n";
        let output = instrument_candidate(source, "src/f.js").unwrap();
        let table = output.probe_table.as_ref().unwrap();
        assert_eq!(table.follows.len(), 1, "{}", output.code);
        let [place, leader] = table.follows[0];
        let id = |place: usize| table.points[place].as_str();
        let point = |id: &str| output.points.iter().find(|point| point.id == id).unwrap();
        assert_eq!(point(id(leader)).kind, "function", "{:?}", table);
        assert_eq!(point(id(place)).kind, "statement", "{:?}", table);
        // Outside a loop a probe is a call of the file's own hit by place,
        // bound once beside it.
        assert!(output.code.contains(".hit;"), "{}", output.code);
        let probes = output
            .code
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("__scH") && line.ends_with(");"))
            .collect::<Vec<_>>();
        let probed = |place: usize| {
            probes
                .iter()
                .any(|line| line.ends_with(&format!("({place});")))
        };
        assert!(probed(leader) && !probed(place), "{}", output.code);
        // The statement after the call keeps its probe.
        assert_eq!(probes.len(), 2, "{}", output.code);
        assert!(!output.code.contains(".e || "), "{}", output.code);
        // Another table than a module with every probe would name.
        assert_eq!(
            table.key,
            ProbeTable::new(
                "src/f.js",
                table.points.clone(),
                table.decisions.clone(),
                table.follows.clone()
            )
            .key
        );
        assert_ne!(
            table.key,
            ProbeTable::new(
                "src/f.js",
                table.points.clone(),
                table.decisions.clone(),
                Vec::new()
            )
            .key
        );
    }

    #[test]
    fn javascript_with_jsx_is_measured_in_every_javascript_extension() {
        // TodoMVC's React app keeps JSX in `src/index.js`; the run failed on
        // `Unexpected token` before any test started.
        for file in [
            "src/index.js",
            "src/index.jsx",
            "src/index.mjs",
            "src/index.cjs",
            "src/index.tsx",
        ] {
            let source = "export const View = ({ok}) => <div>{ok ? 'yes' : 'no'}</div>;";
            let output = instrument_candidate(source, file).unwrap();
            assert!(!output.points.is_empty(), "{file}");
            assert!(output.code.contains("<div>"), "{file}");
        }
        // TypeScript keeps its angle-bracket assertion; JSX would misread it.
        assert!(instrument_candidate("const n = <number>value;", "src/index.ts").is_ok());
        // The script or module mode an extension implies is kept.
        for file in ["a.js", "a.cjs", "a.mjs"] {
            let before = SourceType::from_path(file).unwrap();
            let after = project_source_type(Path::new(file)).unwrap();
            assert_eq!(after.module_kind(), before.module_kind(), "{file}");
            assert!(after.is_jsx(), "{file}");
        }
    }

    const SOURCE: &str =
        "export function decide(a,b,c) {\n  if ((a && b) || !c) return 1;\n  return 0;\n}\n";

    #[test]
    fn matches_the_frozen_if_decision_manifest_exactly() {
        let output = analyze_candidate(SOURCE, "app/decide.ts").unwrap();
        assert!(!output.complete);
        assert_eq!(
            output.decisions,
            vec![CandidateDecision {
                id: "2f65989a5782c5bd".to_string(),
                file: "app/decide.ts".to_string(),
                line: 2,
                column: 7,
                source: "(a && b) || !c".to_string(),
                conditions: vec!["a".to_string(), "b".to_string(), "!c".to_string()],
                kind: "if".to_string(),
            }]
        );
    }

    #[test]
    fn a_test_files_unchanged_text_keeps_its_columns() {
        // One mapping for a line put every frame of a test file in column 1,
        // and one inside a wrapped assertion at the statement's start: Vitest
        // printed `:2:3` where it prints `:2:22` without Supercov.
        let source = "import { expect } from 'vitest';\n  expect(value(1)).toBe(2);\n";
        let wrapper = "wrap(() => ";
        let edits = vec![
            TextEdit {
                start: source.find("expect(value").unwrap(),
                end: source.find("expect(value").unwrap(),
                text: wrapper.into(),
                rank: 0,
            },
            TextEdit {
                start: source.rfind(';').unwrap(),
                end: source.rfind(';').unwrap(),
                text: ")".into(),
                rank: 0,
            },
        ];
        let (code, map) = apply_text_edits(source, edits, "a.test.js").unwrap();
        assert_eq!(
            code,
            "import { expect } from 'vitest';\n  wrap(() => expect(value(1)).toBe(2));\n"
        );
        let original = |line: u32, column: u32| {
            map.get_tokens()
                .filter(|token| token.get_dst_line() == line && token.get_dst_col() <= column)
                .max_by_key(|token| token.get_dst_col())
                .map(|token| (token.get_src_line(), token.get_src_col()))
        };
        // `toBe`, past the text the wrapper added.
        let matcher = code.lines().nth(1).unwrap().find("toBe").unwrap() as u32;
        assert_eq!(original(1, matcher), Some((1, 19)));
        // A word and a mark of a line nothing was added to.
        assert_eq!(original(0, 9), Some((0, 9)));
        assert_eq!(original(0, 7), Some((0, 7)));
        // The text the wrapper added maps to where the line began.
        assert_eq!(original(1, 4), Some((1, 0)));
        // An identifier carries its name, which a compiler reading this map
        // keeps and Jest prints (`at toBe (…)`); a keyword carries none.
        let name_at = |line: u32, column: u32| {
            map.get_tokens()
                .find(|token| token.get_dst_line() == line && token.get_dst_col() == column)
                .and_then(|token| token.get_name_id())
                .and_then(|id| map.get_name(id))
                .map(|name| name.to_string())
        };
        assert_eq!(name_at(1, matcher).as_deref(), Some("toBe"));
        assert_eq!(name_at(0, 9).as_deref(), Some("expect"));
        assert_eq!(name_at(0, 18), None, "`from` is a keyword");
    }

    #[test]
    fn a_server_entry_keeps_what_it_exports_by_default() {
        // Taken before it was looked at, anything but a function declaration
        // was replaced by a placeholder `null`: `export default handleRequest;`
        // exported `withRequestPhase(null)`, and a class exported `null`.
        for (source, export) in [
            (
                "function handleRequest(r) { return r; }\nexport default handleRequest;\n",
                "export default __supercovWithRequestPhase15(handleRequest);",
            ),
            (
                "export default class Entry {}\n",
                "export default class Entry {}",
            ),
        ] {
            let output = instrument_candidate_with_binding(
                source,
                "app/entry.server.ts",
                RuntimeBinding::ModuleImport,
                None,
                false,
            )
            .unwrap();
            assert!(
                output.code.lines().any(|line| line == export),
                "{export}\n{}",
                output.code
            );
        }
    }

    #[test]
    fn reading_a_property_value_does_not_read_the_accessor_source() {
        let source = concat!(
            "export class Box { get token(): string { return this._token; } set token(v: string) { this._token = v; } }\n",
            "export const box = { get name() { return 'abc'; }, set name(v) { this._name = v; } };\n",
            "export const text = (b: Box) => b.token?.toString() ?? String(box.name);\n",
        );
        let output = super::instrument_direct_candidate(source, "src/value.ts").unwrap();
        assert!(
            output.coverage_limitations.is_empty(),
            "{:?}",
            output.coverage_limitations
        );
        let functions = output
            .points
            .iter()
            .filter(|point| point.kind == "function");
        assert_eq!(functions.count(), 5);
    }

    #[test]
    fn reading_the_accessor_source_through_a_descriptor_keeps_the_body() {
        let source = concat!(
            "export const box = { get x() { return  42; }, set x(v) { this._x =  v; } };\n",
            "export class Box { get y() { return  12; } set y(v) { this._y =  v; } }\n",
            "const a = Object.getOwnPropertyDescriptor(box, 'x');\n",
            "const b = Object.getOwnPropertyDescriptor(Box.prototype, 'y');\n",
            "export const text = [a.get.toString(), String(a.set), String(b.get), b.set.toString()];\n",
        );
        let output = super::instrument_direct_candidate(source, "src/accessors.js").unwrap();
        for body in [
            "return  42;",
            "this._x =  v;",
            "return  12;",
            "this._y =  v;",
        ] {
            assert!(output.code.contains(body), "{body}\n{}", output.code);
        }
        assert_eq!(output.coverage_limitations.len(), 4);
    }

    #[test]
    fn reading_a_function_returned_by_a_getter_still_keeps_its_source() {
        let source = concat!(
            "const box = { get item() { return () =>  42; }, get nil() { return; }, get empty() {} };\n",
            "export const text = [box.item.toString(), String(box.nil), String(box.empty)];\n",
        );
        let output = super::instrument_direct_candidate(source, "src/returned.js").unwrap();
        assert!(output.code.contains("() =>  42"));
        assert_eq!(output.coverage_limitations.len(), 3);
    }

    #[test]
    fn reading_a_descriptor_by_a_literal_key_keeps_the_getter() {
        let source = concat!(
            "const box = { get x() { return  42; }, set x(v) { this._x = v; } };\n",
            "const d = Object.getOwnPropertyDescriptor(box, 'x');\n",
            "export const text = [String(d['get']), String(box[key])];\n",
        );
        let output = super::instrument_direct_candidate(source, "src/literal.js").unwrap();
        assert!(output.code.contains("return  42;"));
        assert_eq!(output.coverage_limitations.len(), 1);
    }

    #[test]
    fn a_method_read_through_a_property_keeps_its_text() {
        // `box.method.toString()` names no binding; any method of that name in
        // the file is taken as the one read, and others keep their probes.
        let source = "export const box = { method(v) { return v  * 2; } };\nexport class Shape { area(w) { return w  * w; } static make = () =>  new Shape(); }\nexport const other = { untouched(v) { return v  + 1; } };\nexport const texts = [box.method.toString(), String(Shape.prototype.area), Shape.make.toString()];\n";
        let output = super::instrument_direct_candidate(source, "src/methods.js").unwrap();
        for text in [
            "method(v) { return v  * 2; }",
            "area(w) { return w  * w; }",
            "() =>  new Shape()",
        ] {
            assert!(output.code.contains(text), "{text}\n{}", output.code);
        }
        assert!(
            !output.code.contains("untouched(v) { return v  + 1; }"),
            "{}",
            output.code
        );
    }

    #[test]
    fn a_function_whose_source_is_read_keeps_its_text_exactly() {
        // Left without probes, it was still printed again: `f.toString()`
        // read `function f() {\n\treturn 1;\n}` under measurement.
        let source = "export function* g() { yield 1; }\nexport const add = (a,  b) =>   a + b;\nexport async function later(x) {\n  // kept\n  if (x) {\n      return x;\n  }\n  return 0;\n}\nexport function counted(n) { return n > 1 ? 'many' : 'one'; }\nexport const shown = () => [g.toString(), String(add), `${later}`];\n";
        let output = super::instrument_direct_candidate(source, "src/text.js").unwrap();
        for text in [
            "function* g() { yield 1; }",
            "(a,  b) =>   a + b",
            "async function later(x) {\n  // kept\n  if (x) {\n      return x;\n  }\n  return 0;\n}",
        ] {
            assert!(output.code.contains(text), "{text}\n{}", output.code);
        }
        // A function nobody reads the source of is measured as before.
        assert!(
            !output
                .code
                .contains("function counted(n) { return n > 1 ? 'many' : 'one'; }"),
            "{}",
            output.code
        );
        // Typed source keeps its types as written.
        let typed = "export function twice(value: number): number { return value  * 2; }\nexport const text = twice.toString();\n";
        let output = super::instrument_direct_candidate(typed, "src/typed.ts").unwrap();
        assert!(
            output
                .code
                .contains("function twice(value: number): number { return value  * 2; }"),
            "{}",
            output.code
        );
    }

    /// A function whose text is read keeps it whole, the functions inside
    /// it with it; a file that reads no function's text is printed as is.
    #[test]
    fn a_read_function_keeps_its_nested_functions_as_written() {
        let source = "export function outer(a) {\n  function inner(b) {  return b  * 2; }\n  const arrow = (c) =>  c + 1;\n  return inner(a) + arrow(a);\n}\nexport const text = outer.toString();\n";
        let output = super::instrument_direct_candidate(source, "src/outer.js").unwrap();
        assert!(
            output
                .code
                .contains("function inner(b) {  return b  * 2; }")
                && output.code.contains("const arrow = (c) =>  c + 1;"),
            "{}",
            output.code
        );
        let plain =
            super::instrument_direct_candidate("export function f(a) {  return a; }\n", "src/f.js")
                .unwrap();
        assert!(!plain.code.contains("{  return a; }"), "{}", plain.code);
    }

    #[test]
    fn codegen_output_reparses_for_typescript_and_tsx() {
        for (file, source) in [
            (
                "component.tsx",
                "export const View = ({ok}: {ok: boolean}) => <div>{ok ? 'yes' : 'no'}</div>;",
            ),
            ("module.ts", SOURCE),
        ] {
            let output = analyze_candidate(source, file).unwrap();
            let map = output.map.as_ref().expect("candidate source map");
            assert_eq!(map["version"], 3);
            assert_eq!(map["sources"][0], file);
            assert_eq!(map["sourcesContent"][0], source);
            assert!(
                map["mappings"]
                    .as_str()
                    .is_some_and(|value| !value.is_empty())
            );
            let allocator = Allocator::default();
            let source_type = SourceType::from_path(file).unwrap();
            let reparsed = Parser::new(&allocator, &output.code, source_type).parse();
            assert!(reparsed.errors.is_empty(), "{file}: {:?}", reparsed.errors);
        }
    }

    /// TypeScript's wrappers wherever a value can stand -- a callee, an
    /// assignment target, a property read, an anonymous definition, an
    /// optional chain -- and labelled statements, logical assignments and
    /// methods: each is instrumented to TypeScript that parses again.
    /// A TypeScript wrapper (`as`, `satisfies`, `!`, `<T>`) says nothing at
    /// run time: what it wraps is read, called, assigned or imported as if it
    /// were written bare.
    #[test]
    fn typescript_wrappers_are_seen_through_wherever_they_sit() {
        // Capability calls: the import a builder chain starts from.
        let source = concat!(
            "import { A, B, C, D, E, F } from './sdk';\nimport './setup.js';\n",
            "await A['build']({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
            "await B.make().build({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
            "await (C as any).build({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
            "await (D satisfies object).build({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
            "await E!.build({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
            "await (<any>F).build({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
            "await (() => 1)({ mounts: [{ source: process.cwd(), target: '/workspace' }] });\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.ts",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.capability_imports, 6, "{}", output.code);

        // Function source reads through a wrapper keep the function's text.
        let source = concat!(
            "declare const c: boolean;\n",
            "export function f1() {  return 1; }\n",
            "export function f2() {  return 2; }\n",
            "export function f3() {  return 3; }\n",
            "export function f4() {  return 4; }\n",
            "export const box = { m1() {  return 1; }, m2() {  return 2; }, m3() {  return 3; }, m4() {  return 4; }, m5() {  return 5; }, m6() {  return 6; } };\n",
            "export const texts = [String(f1 as any), String(f2 satisfies Function), String(<any>f3), String(f4!), (box.m1 as any).toString(), box.m2!.toString(), (c ? box.m3 : box.m4).toString(), (box.m5 || box.m6).toString()];\n",
        );
        let output = super::instrument_direct_candidate(source, "src/reads.ts").unwrap();
        for text in [
            "f1() {  return 1; }",
            "f2() {  return 2; }",
            "f3() {  return 3; }",
            "f4() {  return 4; }",
            "m1() {  return 1; }",
            "m2() {  return 2; }",
            "m3() {  return 3; }",
            "m4() {  return 4; }",
            "m5() {  return 5; }",
            "m6() {  return 6; }",
        ] {
            assert!(output.code.contains(text), "{text}\n{}", output.code);
        }

        // A function written as a computed key or in a template becomes text
        // there, so it keeps its own.
        let source = concat!(
            "export const t = `${function a() {  return 1; }}`;\n",
            "export const o = { [function b() {  return 2; }]: 1 };\n",
            "export class C { [function c() {  return 3; }] = 1; }\n",
            "export class D { accessor [function d() {  return 4; }] = 1; }\n",
        );
        let output = super::instrument_direct_candidate(source, "src/keys.js").unwrap();
        for text in [
            "a() {  return 1; }",
            "b() {  return 2; }",
            "c() {  return 3; }",
            "d() {  return 4; }",
        ] {
            assert!(output.code.contains(text), "{text}\n{}", output.code);
        }

        // An asserted assignment target is printed without its assertion.
        let source = concat!(
            "declare let x: any; declare const o: any;\n",
            "(x as any) += 1;\n",
            "((x as any) as number) = 2;\n",
            "(x satisfies any) = 3;\n",
            "((x satisfies any) satisfies any) = 3;\n",
            "(x! as any) = 4;\n",
            "(<any>x as any) = 5;\n",
            "((x) as any) = 6;\n",
            "(o[0] as string) += 'a';\n",
        );
        let output = instrument_direct_candidate(source, "src/targets.ts").unwrap();
        assert!(!output.code.contains(" as any) +="), "{}", output.code);
        assert!(!output.code.contains("satisfies any) ="), "{}", output.code);

        // An assertion read by a written-out name is bound like a dotted one
        // when its operands wait.
        let source = "import assert from 'node:assert';\nimport test from 'node:test';\ntest('a', async () => { assert['equal'](await Promise.resolve(1), 1); });\n";
        let output = instrument_node_assertion_phases(source, "test/a.test.js").unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
        assert!(
            output.code.contains("bindNodeAssertionPhase"),
            "{}",
            output.code
        );

        // A type-only import is erased, and the analysis says so.
        let output = analyze_candidate(
            "import type { A } from './a';\nexport const x: A = 1;\n",
            "src/x.ts",
        )
        .unwrap();
        assert_eq!(
            output.excluded_statements[0].label.as_deref(),
            Some("typescript-import-erasure")
        );
    }

    /// Shapes each of which reaches one way the instrumenter places a probe
    /// or reads the source; each must instrument to source that parses.
    #[test]
    fn rarer_shapes_instrument_to_source_that_parses() {
        for (file, source) in [
            // A last line that is not ASCII: no generated-statement marker.
            ("src/u.js", "export const s = 'é';"),
            // A labelled try and loop are measured as unlabelled ones are.
            (
                "src/labels.js",
                "export function f(o) {\n  outer: try { o(); } catch { o(); }\n  each: for (const k in o) { if (k) continue each; }\n}\n",
            ),
            // A function read through a wrapper, a branch or a logical side.
            (
                "src/observed.ts",
                "declare const c: boolean;\nexport const texts = [String((() =>  1) as any), String(c ? () =>  2 : 0), String((() =>  3) || 0), String(0 || (() =>  4))];\n",
            ),
            // An anonymous definition assigned through a wrapper takes the name.
            (
                "src/named.ts",
                "let f: any;\nf = (() => 1) satisfies any;\nf = <any>(() => 2);\nf = (() => 3)!;\nf = (function () { return 4; }) as any;\nexport { f };\n",
            ),
            // Conditions holding a function, a class or a yield.
            (
                "src/surface.js",
                "export function* g(a, b) {\n  if ((() => a)() && b) {}\n  if (new (class {})() && b) {}\n  if ((function () { return a; })() || b) {}\n  if ((yield a) && b) {}\n}\n",
            ),
            // Optional calls whose callee is a parenthesized chain or a wrapper.
            (
                "src/calls.ts",
                "declare const o: any, k: string, f: any;\nexport class K { #p: any; m(q: K | undefined) { (q?.#p)?.(); } }\n(o?.[k])?.();\n(o?.make())?.();\n(o?.x!)?.();\n(<any>f)?.();\n",
            ),
            // A parameter default asserted to a type.
            (
                "src/defaults.ts",
                "declare const x: any;\nexport function f(a = <number>x, b = x as const, c = <const>'k') { return [a, b, c]; }\n",
            ),
        ] {
            let output = instrument_direct_candidate(source, file)
                .unwrap_or_else(|error| panic!("{file}: {error:?}\n{source}"));
            let allocator = Allocator::default();
            let source_type = project_source_type(Path::new(file)).unwrap();
            let reparsed = Parser::new(&allocator, &output.code, source_type).parse();
            assert!(reparsed.errors.is_empty(), "{file}:\n{}", output.code);
        }
        // A function read through a wrapper keeps its text, as written.
        let output = super::instrument_direct_candidate(
            "declare const c: boolean;\nexport const texts = [String((() =>  1) as any), String(c ? () =>  2 : 0), String((() =>  3) || 0), String(0 || (() =>  4))];\n",
            "src/observed.ts",
        )
        .unwrap();
        for text in ["() =>  1", "() =>  2", "() =>  3", "() =>  4"] {
            assert!(output.code.contains(text), "{text}\n{}", output.code);
        }
        // Assertions whose operands yield, and CommonJS bindings the
        // destructuring names in ways no assertion is.
        let source = "const { [name]: a, strict: { ok }, equal } = require('node:assert');\nconst test = require('node:test');\ntest('a', function* () { equal(yield 1, 1); });\n";
        let output = instrument_node_assertion_phases(source, "test/a.test.js").unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
    }

    /// Nothing to walk: an empty file, an import that names nothing, a
    /// destructuring that takes nothing, an edit list with no edits.
    #[test]
    fn empty_inputs_instrument_to_what_they_were() {
        assert!(instrument_direct_candidate("", "src/empty.js").is_ok());
        assert!(instrument_direct_candidate("// only a comment\n", "src/comment.js").is_ok());
        for source in [
            "",
            "import './setup.js';\nconst {} = require('node:assert');\nconst {} = require('expect');\n",
        ] {
            let output = instrument_node_assertion_phases_with_runtime_hooks(
                source,
                "test/empty.test.js",
                &["expect".to_owned()],
                Some("../.supercov/launchSupervisor.mjs"),
            )
            .unwrap();
            assert_eq!(output.assertions, 0);
            assert_eq!(output.capability_imports, 0);
        }
        let (code, _) = apply_text_edits("abc", Vec::new(), "src/a.js").unwrap();
        assert_eq!(code, "abc");
    }

    #[test]
    fn more_rare_shapes_are_read_as_they_are_written() {
        // A route module exporting a destructured binding: no handler name.
        let output = instrument_direct_candidate(
            "declare const handlers: any;\nexport const { GET } = handlers;\nexport async function POST() { return 1; }\n",
            "app/api/route.ts",
        )
        .unwrap();
        assert!(
            output.code.contains("POSTCoverageOriginal"),
            "{}",
            output.code
        );
        // An accessor field's value is measured like any field's.
        assert!(
            instrument_direct_candidate(
                "declare const a: any, b: any;\nexport class C { accessor x = a && b; }\n",
                "src/accessor.ts",
            )
            .is_ok()
        );
        // A matcher on what a call returned, and `strict` read off a member,
        // are not assertions Supercov knows.
        let output = instrument_node_assertion_phases(
            "import assert from 'node:assert';\nimport test from 'node:test';\ndeclare const make: any, a: any;\ntest('a', () => { make()(1).toBe(1); a.b.strict.equal(1, 1); assert.ok(1); });\n",
            "test/a.test.ts",
        )
        .unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
        // A file of no JavaScript kind is refused.
        assert!(matches!(
            instrument_node_assertion_phases("assert(1);", "test/a.txt"),
            Err(CandidateError::UnknownSourceType(_))
        ));
        // Defaults asserted to a function type take the parameter's name.
        assert!(
            instrument_direct_candidate(
                "export function g(h = (() => 1) satisfies any, k = (() => 2)!) { return [h, k]; }\n",
                "src/defaults.ts",
            )
            .is_ok()
        );
        let allocator = Allocator::default();
        let ast = AstBuilder::new(&allocator);
        assert!(matches!(
            json_expression(ast, &serde_json::json!(null)),
            Expression::NullLiteral(_)
        ));
        assert!(matches!(
            json_expression(ast, &serde_json::json!(true)),
            Expression::BooleanLiteral(literal) if literal.value
        ));
    }

    /// A measured file's assertions are tracked in its one copy: each is
    /// named by its place in the author's file, each of the author's words
    /// still maps to its own place, and the layout still holds every
    /// character of the author's. A second pass over the written copy gave
    /// the file a second map, of the instrumented text.
    #[test]
    fn a_measured_files_assertions_are_tracked_in_its_own_copy() {
        let javascript = "import assert from 'node:assert';\nexport function check(value) {\n  value?.call?.();\n  const \u{e9} = '\u{1F600}'; if (value) assert(\u{e9} && value > 2);\n  assert.equal(value?.a, 3); return value;\n}\nexport const later = async (x) => {\n  assert.equal(await x, 4);\n  assert['ok'](await x);\n};\n";
        let typescript = "import { strict as assert } from 'node:assert';\nexport function check(value: number | undefined): number {\n  assert(value);\n  return value;\n}\n";
        let script = "const assert = require('node:assert');\nmodule.exports = (value) => assert.ok(value);\n";
        for (file, source, operations) in [
            (
                "src/a.mjs",
                javascript,
                &[
                    ("node:assert.ok", "assert(\u{e9}"),
                    ("node:assert.equal", "assert.equal(value"),
                    ("node:assert.equal", "assert.equal(await"),
                    ("node:assert.ok", "assert['ok']"),
                ][..],
            ),
            (
                "src/a.ts",
                typescript,
                &[("node:assert/strict.ok", "assert(value")],
            ),
            (
                "src/a.cjs",
                script,
                &[("node:assert.ok", "assert.ok(value")],
            ),
        ] {
            let mut output = super::instrument_direct_candidate(source, file).unwrap();
            let before = output.clone();
            let tracked = track_measured_assertions(&mut output, source, file, &[]).unwrap();
            assert_eq!(tracked, operations.len(), "{}", output.code);
            assert!(!output.code.contains("sourceMappingURL"), "{}", output.code);
            for (operation, call) in operations {
                let (line, column) = line_and_utf16_column(source, source.find(call).unwrap());
                let site = format!("(\"{operation}\", \"{file}:{line}:{column}\"");
                assert!(output.code.contains(&site), "{site} in {}", output.code);
            }
            // No line of the author's moved, and what is called is declared.
            let lines = output.code.lines().collect::<Vec<_>>();
            let declared = 1 + usize::from(file.ends_with(".ts"));
            assert_eq!(
                lines.len(),
                before.code.split('\n').count() + declared,
                "{}",
                output.code
            );
            assert_eq!(
                lines.last().unwrap(),
                &" function __covSupercov() { return globalThis.__SUPERCOV_DIRECT_RUNTIME__; }"
            );
            let allocator = Allocator::default();
            let source_type = project_source_type(Path::new(file)).unwrap();
            let parsed = Parser::new(&allocator, &output.code, source_type).parse();
            assert!(
                parsed.errors.is_empty(),
                "{:?}\n{}",
                parsed.errors,
                output.code
            );
            // Each character of the author's is where the layout has it, and
            // each word maps to itself.
            let map = output.map.as_ref().unwrap();
            let (copy, authors) = (
                output.code.encode_utf16().collect::<Vec<_>>(),
                source.encode_utf16().collect::<Vec<_>>(),
            );
            let numbers = |field: &str, size: usize| {
                let values = map[field].as_array().unwrap();
                values
                    .chunks(size)
                    .map(|run| {
                        run.iter()
                            .map(|value| value.as_u64().unwrap() as usize)
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            };
            let runs = numbers("x_supercovAuthored", 3);
            let mut held = vec![false; authors.len()];
            for run in &runs {
                let (at, length, from) = (run[0], run[1], run[2]);
                assert_eq!(copy[at..at + length], authors[from..from + length]);
                held[from..from + length].fill(true);
            }
            for run in numbers("x_supercovReplaced", 4) {
                let (at, length, from, replaced) = (run[0], run[1], run[2], run[3]);
                let text = String::from_utf16(&copy[at..at + length]).unwrap();
                let of = String::from_utf16(&authors[from..from + replaced]).unwrap();
                assert!(
                    [
                        (", \"equal\")", ".equal"),
                        (",", "["),
                        (")", "]"),
                        // An optional call's, which ends what it became.
                        (")", ")"),
                    ]
                    .contains(&(text.as_str(), of.as_str()))
                        || of.starts_with('?'),
                    "{text} for {of}"
                );
                held[from..from + replaced].fill(true);
            }
            assert!(held.iter().all(|held| *held), "{held:?}");
            for (at, _) in source.match_indices("assert") {
                let from = source[..at].encode_utf16().count();
                let run = runs
                    .iter()
                    .find(|run| run[2] <= from && from < run[2] + run[1])
                    .unwrap();
                let there = String::from_utf16(&copy[..run[0] + from - run[2]]).unwrap();
                let (line, column) = line_and_utf16_column(source, at);
                assert_eq!(
                    mapped_at(&output, there.len()),
                    Some(Some((line as u32 - 1, column as u32 - 1))),
                    "{at} in {}",
                    output.code
                );
            }
        }
        // A file that names no assertion, and one that makes none.
        for source in ["export const a = 1;\n", "export const expected = 1;\n"] {
            let mut output = super::instrument_direct_candidate(source, "src/a.mjs").unwrap();
            let before = output.clone();
            assert_eq!(
                track_measured_assertions(&mut output, source, "src/a.mjs", &[]),
                Ok(0)
            );
            assert_eq!((output.code, output.map), (before.code, before.map));
        }
    }

    /// Each step after the first can fail only by a bug of Supercov's own:
    /// its output does not parse again, or its edits overlap. The file is
    /// then refused, not measured wrong.
    #[test]
    fn a_step_that_fails_refuses_the_file() {
        // A copy that is not the program the transformers built is refused.
        crate::fault::during("copy-check", || {
            let output = instrument_direct_candidate("export const a = 1;\n", "src/a.js");
            assert!(
                matches!(&output, Err(CandidateError::Internal(message)) if message.contains("not the program")),
                "{output:?}"
            );
        });
        // A copy whose edits cannot be laid out is Supercov's bug, kept to the file.
        crate::fault::during("edits-unrecorded", || {
            let source = "// c\nexport const a = 1;\n";
            for output in [
                instrument_direct_candidate(source, "src/comments.js"),
                analyze_candidate(source, "src/comments.js"),
            ] {
                assert!(
                    matches!(&output, Err(CandidateError::Internal(message)) if message.contains("injected")),
                    "{output:?}"
                );
            }
        });
        crate::fault::during("text-edits", || {
            let error = instrument_node_assertion_phases(
                "import assert from 'node:assert';\nassert.ok(1);\n",
                "test/a.test.js",
            )
            .unwrap_err();
            assert!(matches!(error, CandidateError::Parse(_)), "{error:?}");
        });
        assert!(matches!(
            instrument_direct_candidate("x", "src/a.txt"),
            Err(CandidateError::UnknownSourceType(_))
        ));
    }

    #[test]
    fn a_parse_error_is_placed_only_where_the_source_has_a_place() {
        // `d`, the second character of the second line.
        assert_eq!(
            parse_message("ab\ncd", "bad", Some(4)),
            "bad at line 2, column 2"
        );
        assert_eq!(parse_message("ab", "bad", Some(9)), "bad");
        assert_eq!(parse_message("ab", "bad", None), "bad");
        let allocator = Allocator::default();
        assert!(runtime_helper_type(&allocator, SourceType::ts(), "markLine").is_some());
        assert!(runtime_helper_type(&allocator, SourceType::ts(), "0").is_none());
    }

    #[test]
    fn typescript_wrappers_and_labels_instrument_to_source_that_parses() {
        let source = r#"declare const fetcher: any, obj: any, key: string, flag: boolean, maybe: any;
type F = () => number;
export class Box {
    #inner = 1;
    value = 0;
    method() { return this.#inner; }
    get size() { return this.value; }
    reset(other: Box | undefined) {
        (this.#inner as any) = 2;
        (this.value satisfies number);
        (this.value as number) = 3;
        (this.value satisfies number) = 4;
        this.value! = 5;
        (<number>this.value) = 6;
        (this.value) = 7;
        return other?.value ?? maybe?.box!.value;
    }
}
export function shapes(n: number): unknown {
    (fetcher as any)(1);
    (fetcher satisfies unknown);
    fetcher!(2);
    (<any>fetcher)(3);
    obj["run"](4);
    fetcher()(5);
    const anonymous = (function () { return 1; }) satisfies F;
    const asserted = <F>(function () { return 2; });
    const forced = (() => 3)!;
    const read = (obj as any).field ?? (obj!).other ?? (<any>obj).third ?? (obj satisfies object);
    let a: number | undefined;
    a ??= n;
    a ||= 1;
    a &&= 2;
    const either = flag || true;
    const both = flag && false;
    outer: try {
        if (n > 1) break outer;
    } finally {
        n++;
    }
    choose: switch (n) {
        case 1:
            break choose;
        default:
            n--;
    }
    loop: for (let i = 0; i < n; i++) {
        if (i > 2) break loop;
    }
    const chained = obj?.[key]?.call!(n) ?? obj?.list?.at(0);
    return [anonymous, asserted, forced, read, a, either, both, chained];
}
"#;
        let output =
            analyze_candidate(source, "src/shapes.ts").unwrap_or_else(|error| panic!("{error:?}"));
        let allocator = Allocator::default();
        let reparsed = Parser::new(&allocator, &output.code, SourceType::ts()).parse();
        assert!(
            reparsed.errors.is_empty(),
            "{:?}\n{}",
            reparsed.errors,
            output.code
        );
    }

    /// Code at a module's or script's top level runs the probes before any
    /// later statement: every probe helper is bound by the first statement,
    /// ahead of a function declared and called there, recursion included.
    #[test]
    fn probe_helpers_are_bound_before_any_top_level_code() {
        // The probes are placed in a run that lists its mutants.
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = concat!(
            "function count(n) { return n > 0 ? 1 + count(n - 1) : 0; }\n",
            "const depth = count(3);\n",
            "let total = 2;\n",
            "total += depth * 2;\n",
            "const any = [depth].some((x) => x > 1) && /^a$/.test('a');\n",
            "const ids = [depth].map((x) => x.id);\n",
        );
        for file in ["src/top.mjs", "src/top.cjs", "src/top.ts"] {
            let code = instrument_candidate(source, file).unwrap().code;
            let first_user_code = code.find("function count").expect("the function is kept");
            for helper in ["compareV2", "arithV2", "assignV2", "methodV2", "valueV2"] {
                let bound = code
                    .find(&format!("{helper} as "))
                    .or_else(|| code.find(&format!("__supercovRuntime.{helper}")))
                    // Helpers after the first read the global's one binding.
                    .or_else(|| code.find(&format!("__scR.{helper}")))
                    .unwrap_or_else(|| panic!("{file} binds no {helper}:\n{code}"));
                assert!(
                    bound < first_user_code,
                    "{file} binds {helper} late:\n{code}"
                );
            }
        }
    }

    #[test]
    fn direct_runtime_mode_has_no_virtual_module_or_legacy_global() {
        for file in ["src/module.mjs", "src/script.cjs"] {
            let output = instrument_direct_candidate(
                "export const selected = value => value ? 1 : 0;",
                file,
            )
            .unwrap();
            assert!(
                output
                    .code
                    .contains("globalThis.__SUPERCOV_DIRECT_RUNTIME__")
            );
            assert!(!output.code.contains("virtual:supercov-runtime"));
            assert!(!output.code.contains("globalThis.__supercovRuntime"));
        }
    }

    #[test]
    fn capability_imports_are_rewritten_ahead_of_run_by_rust() {
        // An import for its effects alone names nothing to wrap.
        let source = concat!(
            "import './setup.mjs';\n",
            "import { ImageBuilder, ordinaryHelper } from './sdk.mjs';\n",
            "await ImageBuilder.build({ mounts: [{ source: process.cwd(), target: '/workspace' }], snapshotKey: 'base' });\n",
            "ordinaryHelper();\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.mjs",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.assertions, 0);
        assert_eq!(output.capability_imports, 1);
        assert!(output.code.contains("wrapImportedCapability"));
        assert!(output.code.contains("__supercovRawImageBuilder"));
        assert!(output.code.contains("const ImageBuilder"));
        assert!(!output.code.contains("__supercovRawordinaryHelper"));
        assert!(output.code.contains("../.supercov/launchSupervisor.mjs"));
        assert!(
            output.code.contains("import './setup.mjs'")
                || output.code.contains("import \"./setup.mjs\""),
            "{}",
            output.code
        );
    }

    #[test]
    fn capability_imports_accept_a_computed_guest_mount_path() {
        let source = concat!(
            "import { OpaqueImageBuilder, ordinaryHelper } from './sdk.mjs';\n",
            "const guestRoot = resolve(tmpdir(), 'workspace');\n",
            "await OpaqueImageBuilder.build({ mounts: [{ source: process.cwd(), target: guestRoot }], snapshotTag: 'base' });\n",
            "ordinaryHelper();\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.mjs",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.capability_imports, 1);
        assert!(output.code.contains("__supercovRawOpaqueImageBuilder"));
        assert!(!output.code.contains("__supercovRawordinaryHelper"));
    }

    #[test]
    fn capability_import_selection_follows_a_mapping_variable() {
        let source = concat!(
            "import { launch, unrelated } from './sdk.mjs';\n",
            "run();\n",
            "const options = { hostPath: process.cwd(), guestPath: '/workspace' };\n",
            "function run() { launch(options); unrelated(); }\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.mjs",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.capability_imports, 1);
        assert!(output.code.contains("__supercovRawlaunch"));
        assert!(!output.code.contains("__supercovRawunrelated"));
    }

    #[test]
    fn type_only_imports_are_never_wrapped_as_capabilities() {
        let source = concat!(
            "import type { Options } from './sdk';\n",
            "import { type Shape, ImageBuilder } from './sdk';\n",
            "const shape: Shape = { mounts: [{ source: process.cwd(), target: '/workspace' }] } as Options;\n",
            "await ImageBuilder.build(shape);\n",
        );
        // In a test file, as text edits.
        let test = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.ts",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(test.capability_imports, 1);
        assert!(
            test.code.contains("__supercovRawImageBuilder"),
            "{}",
            test.code
        );
        assert!(!test.code.contains("__supercovRawShape"), "{}", test.code);
        assert!(!test.code.contains("__supercovRawOptions"), "{}", test.code);
        // In a source file, through the syntax tree.
        let candidate = instrument_with_import_policy(
            source,
            "src/launch.ts",
            "../.supercov/launchSupervisor.mjs",
            false,
        )
        .unwrap();
        assert!(
            candidate.code.contains("__supercovRawImageBuilder"),
            "{}",
            candidate.code
        );
        assert!(
            !candidate.code.contains("__supercovRawShape"),
            "{}",
            candidate.code
        );
        assert!(
            !candidate.code.contains("__supercovRawOptions"),
            "{}",
            candidate.code
        );
    }

    #[test]
    fn the_expect_package_s_default_export_is_an_assertion() {
        let source = concat!(
            "import expect from 'expect';\n",
            "test('value', () => { expect(value()).toBe(1); });\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.mjs").unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
    }

    #[test]
    fn bun_assertion_imports_are_lexical_and_never_capability_proxies() {
        for (file, source) in [
            (
                "tests/value.test.ts",
                "import { expect as check } from 'bun:test'; check(value()).toBe(1);",
            ),
            (
                "tests/value.test.ts",
                "import * as suite from 'bun:test'; suite.expect(value()).toBe(1);",
            ),
            (
                "tests/value.test.cjs",
                "const { expect: check } = require('bun:test'); check(value()).toBe(1);",
            ),
        ] {
            let output = instrument_node_assertion_phases_with_runtime_hooks(
                source,
                file,
                &[],
                Some("../.supercov/launchSupervisor.mjs"),
            )
            .unwrap();
            assert_eq!(output.assertions, 1, "{}", output.code);
            assert_eq!(output.capability_imports, 0, "{}", output.code);
        }
        // A namespace also exports non-assertion APIs. A mock's ordinary
        // toString call must stay untouched beside a real expect matcher.
        let output = instrument_node_assertion_phases(
            "import * as suite from 'bun:test'; suite.mock(() => 1).toString(); suite.expect(value()).toBe(1);",
            "tests/value.test.ts",
        ).unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
        let output = instrument_node_assertion_phases("import { expect } from 'bun:test'; function unrelated(expect) { expect(value()).toBe(1); }", "tests/value.test.ts").unwrap();
        assert_eq!(output.assertions, 0);
        for source in [
            "import * as suite from 'bun:test'; suite.fake(value()).toBe(1);",
            "import * as suite from 'bun:test'; suite(value()).toBe(1);",
            "import * as suite from 'bun:test'; function unrelated(suite) { suite.expect(value()).toBe(1); }",
            "import * as suite from './unrelated'; suite.expect(value()).toBe(1);",
        ] {
            assert_eq!(
                instrument_node_assertion_phases(source, "tests/value.test.ts")
                    .unwrap()
                    .assertions,
                0
            );
        }
    }

    #[test]
    fn ordinary_imports_remain_byte_identical_without_a_capability_shape() {
        let source = "import { format } from './format.mjs';\nconsole.log(format('value'));";
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "src/main.mjs",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.code, source);
        assert_eq!(output.capability_imports, 0);
    }

    #[test]
    fn ordinary_mount_language_does_not_enable_capability_proxies() {
        let source = concat!(
            "import { render } from '@testing-library/react';\n",
            "it('mounts into a host element', () => render(<main />));\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/component.test.tsx",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.capability_imports, 0);
        assert!(!output.code.contains("wrapImportedCapability"));
    }

    #[test]
    fn test_snapshot_apis_are_not_mistaken_for_remote_workspace_capabilities() {
        let source = concat!(
            "import { test, expect } from '@example/test-admin';\n",
            "test('visual snapshot', async ({ page }) => {\n",
            "  expect(await page.screenshot()).toMatchSnapshot('screen.png');\n",
            "});\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/visual.spec.ts",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.capability_imports, 0);
        assert!(!output.code.contains("wrapImportedCapability"));
    }

    #[test]
    fn capability_rewrite_excludes_runtime_and_type_only_imports() {
        let source = concat!(
            "import type { Machine } from './types.ts';\n",
            "import { test } from 'node:test';\n",
            "import { runtime } from '../.supercov/runtime.mjs';\n",
            "console.log({ machine: true, test, runtime });\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.ts",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.code, source);
        assert_eq!(output.capability_imports, 0);
    }

    #[test]
    fn native_assertion_arguments_execute_inside_the_assertion_phase() {
        let source = concat!(
            "import assert from 'node:assert/strict';\n",
            "assert.equal(value(), 1);\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("withNodeAssertionPhase"));
        assert!(output.code.contains("node:assert/strict.equal"));
        assert!(output.code.contains("tests/value.test.mjs:2:1"));
        assert!(output.code.contains("assert.equal(value(), 1)"));
    }

    /// What jest-docblock's `extract` reads: the block comment a file opens
    /// with, after whitespace (a byte-order mark is whitespace to it). Jest
    /// takes a test's pragmas (`@jest-environment`) from it alone.
    fn jest_docblock(code: &str) -> Option<&str> {
        let rest = code.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        rest.strip_prefix("/*")?
            .find("*/")
            .map(|end| &rest[..end + 4])
    }

    /// The pragmas Jest takes from that docblock (`@name value`), in order.
    fn jest_pragmas(code: &str) -> Vec<String> {
        let Some(docblock) = jest_docblock(code) else {
            return Vec::new();
        };
        docblock
            .split('@')
            .skip(1)
            .map(|pragma| {
                let line = pragma.lines().next().unwrap_or_default();
                line.trim_end_matches("*/").trim().to_owned()
            })
            .collect()
    }

    /// What Vitest reads: the first `@vitest-environment` or
    /// `@jest-environment` followed by whitespace and a name, anywhere.
    fn vitest_environment(code: &str) -> Option<String> {
        let mut from = 0;
        while let Some(at) = code[from..].find('@') {
            let start = from + at + 1;
            from = start;
            let rest = &code[start..];
            let Some(after) = rest
                .strip_prefix("vitest-environment")
                .or_else(|| rest.strip_prefix("jest-environment"))
            else {
                continue;
            };
            let name = after.trim_start();
            if name.len() == after.len() {
                continue;
            }
            let name: String = name
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
        None
    }

    /// A file's directives, and whether it parses.
    fn directives_of(code: &str, file: &str) -> Result<Vec<String>, Vec<String>> {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new(file)).unwrap();
        let parsed = Parser::new(&allocator, code, source_type).parse();
        if !parsed.errors.is_empty() {
            return Err(parsed.errors.iter().map(ToString::to_string).collect());
        }
        Ok(parsed
            .program
            .directives
            .iter()
            .map(|directive| directive.directive.to_string())
            .collect())
    }

    fn prologue_of(code: &str, file: &str) -> Prologue {
        let allocator = Allocator::default();
        let source_type = project_source_type(Path::new(file)).unwrap();
        let parsed = Parser::new(&allocator, code, source_type).parse();
        Prologue::of(&parsed.program, code)
    }

    fn rewritten(source: &str, file: &str, lint: bool, runtime: bool) -> String {
        instrument_node_assertion_phases_with_runtime_imports(
            source,
            file,
            &[],
            None,
            runtime.then_some("../.supercov/node_modules/bootstrap.cjs"),
            lint,
        )
        .unwrap_or_else(|error| panic!("{error:?}\n{source}"))
        .code
    }

    /// Everything a rewritten test file opens with stays as the tools that
    /// read it positionally read it, whatever the file opens with: a
    /// byte-order mark, a shebang, docblocks (Jest reads pragmas from the
    /// first comment only), line comments (`// @ts-nocheck`, `///
    /// <reference>`), blank lines and Windows line ends, and directives with
    /// or without semicolons (a statement in front of `'use strict'` turns it
    /// into a string). Supercov's lint banner and runtime loader go after
    /// them, on lines the file already has (#235).
    #[test]
    fn what_a_rewritten_test_opens_with_stays_where_tools_read_it() {
        let comments = [
            "/** @jest-environment node */\n",
            "/**\n * @jest-environment node\n * @jest-environment-options {\"url\": \"http://a/\"}\n */\n",
            "/* @jest-environment ./env.js */ ",
            "// @vitest-environment happy-dom\n",
            "// @ts-nocheck\n",
            "/// <reference types=\"node\" />\n",
            "/* @flow */\n",
            "/** @jsx h */\r\n",
            "\n\n",
            "/* a */ /* b */\n",
        ];
        let mut openings = vec![String::new()];
        for first in comments {
            openings.push(first.to_owned());
            for second in comments {
                openings.push(format!("{first}{second}"));
            }
        }
        let directives = [
            "",
            "'use strict';\n",
            "\"use strict\"\n",
            "'use strict'; 'use client';\n",
            "'use strict' // why\n",
            "\"use client\";\r\n",
        ];
        let bodies = [
            (
                "test/a.test.mjs",
                "import assert from 'node:assert';\nassert.equal(f(), 1);\n",
            ),
            (
                "test/a.test.cjs",
                "const assert = require('node:assert');\nassert.equal(f(), 1);\n",
            ),
            (
                "test/a.test.ts",
                "import assert from 'node:assert';\nassert.equal(f(), 1);\n",
            ),
            (
                "test/a.test.js",
                "const assert = require('node:assert');\nassert.equal(f(), 1);\n",
            ),
        ];
        let heads = ["", "\u{feff}", "#!/usr/bin/env node\n"];
        let mut checked = 0;
        for head in heads {
            for opening in &openings {
                for directive in directives {
                    for (file, body) in bodies {
                        for (lint, runtime) in [(true, true), (true, false), (false, true)] {
                            let source = format!("{head}{opening}{directive}{body}");
                            let code = rewritten(&source, file, lint, runtime);
                            let case = format!(
                                "{file} lint={lint} runtime={runtime}\n--- source\n{source}--- rewritten\n{code}"
                            );
                            let start = prologue_of(&source, file).code_start;
                            assert!(
                                code.starts_with(&source[..start]),
                                "what comes before the code moved\n{case}"
                            );
                            assert_eq!(
                                jest_pragmas(&code),
                                jest_pragmas(&source),
                                "Jest's pragmas\n{case}"
                            );
                            if jest_docblock(&source).is_some() {
                                assert_eq!(
                                    jest_docblock(&code),
                                    jest_docblock(&source),
                                    "Jest's docblock\n{case}"
                                );
                            }
                            assert_eq!(
                                vitest_environment(&code),
                                vitest_environment(&source),
                                "Vitest's environment\n{case}"
                            );
                            assert_eq!(
                                directives_of(&code, file)
                                    .unwrap_or_else(|errors| panic!("{errors:?}\n{case}")),
                                directives_of(&source, file).unwrap(),
                                "directives\n{case}"
                            );
                            if head.starts_with("#!") {
                                assert_eq!(
                                    code.lines().next(),
                                    source.lines().next(),
                                    "shebang\n{case}"
                                );
                            }
                            assert_eq!(
                                code.starts_with('\u{feff}'),
                                source.starts_with('\u{feff}'),
                                "byte-order mark\n{case}"
                            );
                            let banner = code.matches("/* eslint-disable */").count();
                            assert_eq!(banner, usize::from(lint), "banner\n{case}");
                            if lint {
                                assert!(
                                    code.find("/* eslint-disable */").unwrap() >= start,
                                    "banner placement\n{case}"
                                );
                            }
                            if runtime {
                                let loader = code
                                    .find(RUNTIME_LOADER_START)
                                    .unwrap_or_else(|| panic!("no loader\n{case}"));
                                // The loader is the rewritten file's first statement.
                                let rewritten_start = prologue_of(&code, file).statements_start;
                                assert!(
                                    code[rewritten_start..]
                                        .trim_start_matches(|c: char| c == ';' || c.is_whitespace())
                                        .starts_with(RUNTIME_LOADER_START)
                                        || loader == rewritten_start,
                                    "loader placement\n{case}"
                                );
                            }
                            let line_of = |text: &str, needle: &str| {
                                text.lines().position(|line| line.contains(needle))
                            };
                            assert_eq!(
                                line_of(&code, "\"node:assert.equal\""),
                                line_of(&source, "assert.equal"),
                                "the assertion's line\n{case}"
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 10_000, "{checked}");
    }

    /// Where code starts in a file with directives and statements, either
    /// alone, or neither.
    #[test]
    fn a_prologue_is_read_from_directives_statements_or_neither() {
        let of = |source: &str| {
            let prologue = prologue_of(source, "a.js");
            (
                prologue.code_start,
                prologue.statements_start,
                prologue.directive_needs_semicolon,
            )
        };
        assert_eq!(of("/* a */ 'use strict';\nf();\n"), (8, 21, false));
        assert_eq!(of("/* a */ 'use strict'\n"), (8, 20, true));
        assert_eq!(of("// a\nf();\n"), (5, 5, false));
        assert_eq!(
            of("#!/usr/bin/env node\n// only comments\n"),
            (37, 37, false)
        );
        assert_eq!(of(""), (0, 0, false));
    }

    /// The file of #235: a Jest docblock that picks the test's environment.
    /// Jest reads it only as the file's first comment, so the lint banner and
    /// the loader go after it, on its last line.
    #[test]
    fn a_jest_docblock_stays_the_first_comment_of_a_rewritten_test() {
        let source = "/**\n * @jest-environment node\n */\nconst { runtime } = require('../src/runtime');\ntest('node', () => {\n  expect(runtime()).toBe('node');\n});\n";
        let code = rewritten(source, "test/env.test.js", true, true);
        assert!(code.starts_with("/**\n * @jest-environment node\n */\n/* eslint-disable */ if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) try {"), "{code}");
        assert_eq!(
            jest_docblock(&code),
            Some("/**\n * @jest-environment node\n */")
        );
        let lines = code.lines().collect::<Vec<_>>();
        assert!(
            lines[3].ends_with("const { runtime } = require('../src/runtime');"),
            "{code}"
        );
        assert!(lines[5].contains("withNodeAssertionPhase"), "{code}");
    }

    /// `'use strict'` is a directive only in front of every statement: the
    /// loader goes after it, on its line, and a directive without a
    /// semicolon gets one.
    #[test]
    fn a_strict_test_stays_strict_once_rewritten() {
        for (source, opens) in [
            (
                "'use strict';\nconst assert = require('node:assert');\nassert.equal(this, undefined);\n",
                "/* eslint-disable */ 'use strict'; if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) try {",
            ),
            (
                "\"use strict\"\nconst assert = require('node:assert');\nassert.equal(this, undefined);\n",
                "/* eslint-disable */ \"use strict\"; if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) try {",
            ),
            (
                "#!/usr/bin/env node\n'use strict'\nconst assert = require('node:assert');\nassert.ok(1);\n",
                "#!/usr/bin/env node\n/* eslint-disable */ 'use strict'; if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) try {",
            ),
        ] {
            let code = rewritten(source, "test/strict.test.cjs", true, true);
            assert!(code.starts_with(opens), "{code}");
            assert_eq!(
                directives_of(&code, "test/strict.test.cjs").unwrap(),
                ["use strict"],
                "{code}"
            );
        }
    }

    #[test]
    fn esm_assertion_transform_carries_its_runtime_across_opaque_launches() {
        let source = "import assert from 'node:assert';\nassert.equal(value(), 1);\n";
        let output = instrument_node_assertion_phases_with_runtime_imports(
            source,
            "tests/value.test.mjs",
            &[],
            None,
            Some("../.supercov/node_modules/bootstrap.cjs"),
            false,
        )
        .unwrap();
        assert_eq!(output.assertions, 1);
        // The loader shares the first line, so the assertion stays on line 2.
        let lines = output.code.lines().collect::<Vec<_>>();
        assert!(lines[0].starts_with("if (!globalThis.__SUPERCOV_DIRECT_RUNTIME__) try {"));
        assert!(lines[0].contains("\"../.supercov/node_modules/bootstrap.cjs\""));
        assert!(lines[0].ends_with("import assert from 'node:assert';"));
        assert!(lines[1].contains("withNodeAssertionPhase"));
        let allocator = Allocator::default();
        assert!(
            Parser::new(&allocator, &output.code, SourceType::mjs())
                .parse()
                .errors
                .is_empty()
        );
    }

    #[test]
    fn native_assertion_phase_never_moves_await_into_a_sync_callback() {
        let source = concat!(
            "import assert from 'node:assert/strict';\n",
            "export async function check() { assert.equal(await value(), 1); }\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("bindNodeAssertionPhase"));
        assert!(output.code.contains("await value()"));
        let allocator = Allocator::default();
        assert!(
            Parser::new(&allocator, &output.code, SourceType::mjs())
                .parse()
                .errors
                .is_empty()
        );
    }

    #[test]
    fn a_typescript_assertion_with_an_await_calls_a_typed_local() {
        let source = concat!(
            "import assert from 'node:assert/strict';\n",
            "export async function check(user?: string) {\n",
            "  assert.ok(user, await value());\n",
            "  assert\n",
            "    .equal(await value(), 1)\n",
            "}\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.ts").unwrap();
        assert_eq!(output.assertions, 2);
        let code = &output.code;
        let lines: Vec<&str> = code.lines().collect();
        assert!(
            lines[2].starts_with(
                "  { const __supercovP1: typeof assert.ok = __covSupercov().bindNodeAssertionPhase("
            ),
            "{code}"
        );
        assert!(
            lines[2].ends_with(", assert, \"ok\"); __supercovP1(user, await value()); }"),
            "{code}"
        );
        assert!(lines[3].contains(": typeof assert.equal = "), "{code}");
        assert_eq!(
            lines[4], "     \"equal\"); __supercovP1(await value(), 1) }",
            "{code}"
        );
        assert_eq!(lines[5], "}", "{code}");
        let allocator = Allocator::default();
        assert!(
            Parser::new(&allocator, code, SourceType::ts())
                .parse()
                .errors
                .is_empty()
        );
    }

    #[test]
    fn matcher_assertion_phase_never_moves_receiver_await_into_a_sync_callback() {
        let source = concat!(
            "import { expect, test } from '@playwright/test';\n",
            "test('value', async () => { expect(await value()).toBe(1); });\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.spec.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("bindNodeAssertionPhase"));
        assert!(output.code.contains("await value()"));
        let allocator = Allocator::default();
        assert!(
            Parser::new(&allocator, &output.code, SourceType::mjs())
                .parse()
                .errors
                .is_empty()
        );
    }

    #[test]
    fn native_commonjs_assertion_bindings_are_attributed() {
        let source = concat!(
            "const assert = require('node:assert/strict');\n",
            "const { ok: verify } = require('assert');\n",
            "assert.equal(value(), 1);\n",
            "verify(other());\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.cjs").unwrap();
        assert_eq!(output.assertions, 2);
        assert!(output.code.contains("node:assert/strict.equal"));
        assert!(output.code.contains("node:assert.ok"));
    }

    #[test]
    fn nested_commonjs_bindings_are_supported_but_shadowed_require_is_not() {
        let source = concat!(
            "function checked() { const assert = require('node:assert'); assert.ok(value()); }\n",
            "function unrelated(require) { const assert = require('node:assert'); assert.ok(other()); }\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.cjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert_eq!(output.code.matches("withNodeAssertionPhase").count(), 1);
    }

    #[test]
    fn assertion_bindings_are_lexical_and_never_wrap_shadowed_values() {
        let source = concat!(
            "import assert from 'node:assert/strict';\n",
            "function unrelated(assert) { assert.equal(effect(), 1); }\n",
            "assert.equal(value(), 1);\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert_eq!(output.code.matches("withNodeAssertionPhase").count(), 1);
    }

    #[test]
    fn node_test_expect_matchers_are_attributed_through_lexical_imports() {
        let source = concat!(
            "import test from 'node:test';\n",
            "import { expect as verify } from 'expect-library';\n",
            "test('value', () => verify(value()).not.toEqual(1));\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("expect.not.toEqual"));
        assert!(output.code.contains("verify(value()).not.toEqual(1)"));
    }

    #[test]
    fn vitest_expect_matchers_are_attributed_by_the_static_frontend() {
        let source = concat!(
            "import { expect, test } from 'vitest';\n",
            "test('value', () => expect(value()).toBe(1));\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("expect.toBe"));
    }

    #[test]
    fn browser_mode_expect_wrappers_are_attributed_like_a_bare_expect() {
        // Vitest Browser Mode asserts through `expect.element(locator)`, and
        // `expect.soft`/`expect.poll` wrap the same way. The chain root is a
        // member call rather than a bare `expect` identifier, which is the
        // shape that used to leave every UI assertion unrecognised.
        for (call, operation) in [
            (
                "expect.element(button).toHaveAccessibleName('Copy')",
                "expect.element.toHaveAccessibleName",
            ),
            ("expect.soft(value()).toBe(1)", "expect.soft.toBe"),
            ("expect.poll(() => value()).toBe(1)", "expect.poll.toBe"),
        ] {
            let source = format!(
                "import {{ expect, test }} from 'vitest';\ntest('value', async () => await {call});\n"
            );
            let output = instrument_node_assertion_phases(&source, "tests/value.test.mjs").unwrap();
            assert_eq!(output.assertions, 1, "{call}");
            assert!(output.code.contains(operation), "{call} -> {operation}");
        }
    }

    #[test]
    fn a_rendered_jsx_expression_is_measured_apart_from_the_tree_that_holds_it() {
        // A JSX tree is one statement, so an attribute and a child that call
        // the same function had no way to be told apart -- which is exactly
        // what a UI assertion needs, `toHaveAccessibleName` naming the
        // attribute and `toHaveTextContent` the child.
        let source = concat!(
            "export function Button({ label, copied }) {\n",
            "  return (\n",
            "    <button aria-label={format(copied)} title={label} onClick={() => tap()}>\n",
            "      {format(copied)}\n",
            "    </button>\n",
            "  );\n",
            "}\n",
        );
        let output = instrument_candidate(source, "src/button.tsx").unwrap();
        let rendered = output
            .points
            .iter()
            .filter(|point| point.label.as_deref() == Some("jsx-rendered-expression"))
            .collect::<Vec<_>>();
        // The attribute and the child are separate obligations at separate
        // positions, even though they read identically.
        assert_eq!(rendered.len(), 2, "{:?}", output.points);
        assert!(
            rendered
                .iter()
                .all(|point| point.source == "format(copied)")
        );
        assert_eq!(rendered[0].line, 3);
        assert_eq!(rendered[1].line, 4);
        assert!(rendered[0].column != rendered[1].column || rendered[0].line != rendered[1].line);
        // `{label}` is reached exactly when the tree is, and the handler is
        // measured where it is called; neither earns an obligation.
        assert!(!output.code.contains("title={__scRV"));
        // JSX forbids a bare comma operator, so the probe has to carry the
        // value through a call rather than a sequence expression.
        assert!(!output.code.contains("), format(copied)}"));
        assert!(output.code.contains(", format(copied))}"));
    }

    #[test]
    fn instrumented_jsx_stays_parseable_through_every_container_shape() {
        // A JSX container cannot hold a bare comma operator, and a malformed
        // rewrite would surface only as the project's own build failing. Each
        // shape below reaches the rewrite by a different route.
        let source = concat!(
            "export function Panel({ items, user, error, tone }) {\n",
            "  return (\n",
            "    <>\n",
            "      <Row {...spread(user)} title={`hi ${name(user)}`} />\n",
            "      <div className={cx('a', tone && 'b')} data-id={user?.id}>\n",
            "        {error ? <Alert text={message(error)} /> : null}\n",
            "        {items.map((item) => (\n",
            "          <Item key={item.id} label={format(item)} />\n",
            "        ))}\n",
            "        {count(items) > 0 && <Footer total={sum(items)} />}\n",
            "      </div>\n",
            "    </>\n",
            "  );\n",
            "}\n",
        );
        let output = instrument_candidate(source, "src/panel.tsx").unwrap();
        // The instrumented output must itself parse.
        instrument_candidate(&output.code, "src/panel.tsx").expect("instrumented JSX must reparse");
        // A spread attribute is not a container and is never rewritten.
        assert!(output.code.contains("{...spread(user)}"), "{}", output.code);
        let rendered = output
            .points
            .iter()
            .filter(|point| point.label.as_deref() == Some("jsx-rendered-expression"))
            .map(|point| point.source.as_str())
            .collect::<Vec<_>>();
        assert!(rendered.contains(&"`hi ${name(user)}`"), "{rendered:?}");
        assert!(
            rendered.contains(&"cx(\'a\', tone && \'b\')"),
            "{rendered:?}"
        );
        assert!(rendered.contains(&"format(item)"), "{rendered:?}");
        assert!(rendered.contains(&"message(error)"), "{rendered:?}");
        // `user?.id` short-circuits but is still a member access reached with
        // the statement, and a key that is a bare member chain is too.
        assert!(!rendered.contains(&"user?.id"), "{rendered:?}");
        assert!(!rendered.contains(&"item.id"), "{rendered:?}");
    }

    #[test]
    fn jest_global_expect_is_attributed_next_to_its_test_globals() {
        // Jest injects `expect`, `test`, `it` and `describe` into the test
        // environment; none is imported. The bare `expect` is the assertion
        // exactly when the file reaches for those test globals too.
        let source = "test('value', () => expect(value()).toBe(1));\n";
        let output = instrument_node_assertion_phases(source, "tests/value.test.js").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("expect.toBe"));
        // A stray global `expect` in ordinary code is not one.
        let plain = "const ok = expect(value()).toBe(1);\n";
        let output = instrument_node_assertion_phases(plain, "src/value.js").unwrap();
        assert_eq!(output.assertions, 0);
        assert_eq!(output.code, plain);
    }

    #[test]
    fn playwright_expect_matchers_have_the_same_source_identity_as_other_expect_bindings() {
        let source = concat!(
            "import { expect, test } from '@playwright/test';\n",
            "test('value', () => expect(value()).toBe(1));\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.spec.mjs").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("expect.toBe"));
    }

    /// Each way a test file reaches an assertion, and the look-alikes that
    /// are not one: another library's `expect`, a `require` of a name only
    /// known at run time, a local `expect`, and calls that can short-circuit
    /// before the assertion runs.
    #[test]
    fn an_assertion_is_recognised_however_it_was_reached_and_only_then() {
        for (file, source, assertions) in [
            (
                "t/a.test.js",
                "describe('x', () => { it('y', () => expect(a()).toBe(1)); });\n",
                1,
            ),
            ("t/b.test.js", "it('y', () => expect(a()).toBe(1));\n", 1),
            (
                "t/p.test.js",
                "describe('x', function () { expect(a()).toBe(1); });\n",
                1,
            ),
            // A global `expect` with none of the test globals beside it.
            ("t/q.test.js", "expect(a()).toBe(1);\n", 0),
            (
                "t/c.test.cjs",
                "const { expect } = require('vitest');\nexpect(a()).toBe(1);\n",
                1,
            ),
            (
                "t/d.test.cjs",
                "const { expect: check } = require('@jest/globals');\ncheck(a()).toBe(1);\n",
                1,
            ),
            (
                "t/i.test.mjs",
                "import { expect as e } from 'vitest';\ne(a()).toBe(1);\n",
                1,
            ),
            (
                "t/n.test.cjs",
                "const { strict } = require('node:assert');\nstrict.equal(a(), 1);\n",
                1,
            ),
            (
                "t/s.test.cjs",
                "const assert = require('node:assert').strict;\nassert.equal(a(), 1);\n",
                1,
            ),
            // An export of `node:assert` that is not an assertion.
            (
                "t/h.test.mjs",
                "import { ok, AssertionError } from 'node:assert';\nok(a());\nnew AssertionError({});\n",
                1,
            ),
            (
                "t/j.test.cjs",
                "const { equal, AssertionError } = require('assert');\nequal(a(), 1);\nnew AssertionError({});\n",
                1,
            ),
            (
                "t/e.test.cjs",
                "const { expect } = require('chai');\nexpect(a()).to.equal(1);\n",
                0,
            ),
            (
                "t/f.test.cjs",
                "const name = 'node:assert';\nconst assert = require(name);\nassert.ok(a());\n",
                0,
            ),
            (
                "t/o.test.cjs",
                "const [first] = require('node:assert');\nfirst(a());\n",
                0,
            ),
            (
                "t/m.test.mjs",
                "import { test } from 'node:test';\nconst expect = (v) => ({ toBe() {} });\ntest('x', () => expect(a()).toBe(1));\n",
                0,
            ),
            (
                "t/k.test.mjs",
                "import assert from 'node:assert';\nassert?.ok(a());\nassert.ok?.(b());\n",
                0,
            ),
        ] {
            let output = instrument_node_assertion_phases(source, file).unwrap();
            assert_eq!(output.assertions, assertions, "{file}");
            assert_eq!(
                output.code.matches("withNodeAssertionPhase").count(),
                assertions,
                "{file}"
            );
        }
    }

    /// A sandbox call is wrapped only when its argument maps the host's
    /// workspace to the guest's, and never for Supercov's own or a test
    /// framework's modules.
    #[test]
    fn only_a_host_to_guest_mapping_makes_a_capability_candidate() {
        assert!(capability_source_candidate(
            "run({ hostPath: a, guestPath: b })"
        ));
        assert!(capability_source_candidate(
            "run({ hostRoot: a, guestRoot: b })"
        ));
        assert!(capability_source_candidate(
            "start({ Mounts: [{ source: a, target: b }] })"
        ));
        assert!(capability_source_candidate(
            "start({ mounts: [{ source: a, target: b }] })"
        ));
        for unrelated in [
            "run({ hostPath: a })",
            "run({ hostRoot: a, guestPath: b })",
            "start({ mounts: [{ source: a }] })",
            "start({ source: a, target: b })",
            "snapshot(machine.spawn())",
        ] {
            assert!(!capability_source_candidate(unrelated), "{unrelated}");
        }
        let wrapper = "./.supercov/capability.mjs";
        for excluded in [
            wrapper,
            "node:child_process",
            "virtual:supercov-runtime",
            "../.supercov/node_modules/x.mjs",
            "vitest",
            "@playwright/test",
        ] {
            assert!(excluded_capability_import(excluded, wrapper), "{excluded}");
        }
        assert!(!excluded_capability_import("e2b", wrapper));
    }

    #[test]
    fn an_arrow_that_returns_an_assertion_still_returns_it() {
        // `await loginError(page)` waits for the matcher only if the arrow
        // still returns it: made a block, it returned nothing at once.
        let source = concat!(
            "import { expect, test } from '@playwright/test';\n",
            "const loginError = (page: Page, error: string) => expect(page).toHaveURL(error);\n",
            "test('value', () => expect(value()).toBe(1));\n",
        );
        for file in ["tests/login.spec.ts", "tests/login.spec.js"] {
            let source = if file.ends_with(".js") {
                source.replace(": Page", "").replace(": string", "")
            } else {
                source.into()
            };
            let output = instrument_node_assertion_phases(&source, file).unwrap();
            assert_eq!(output.assertions, 2, "{file}");
            let code = output.code.split("\n//# sourceMappingURL").next().unwrap();
            assert!(!code.contains("=> { const"), "{file}:\n{code}");
            assert!(!code.contains("finally"), "{file}:\n{code}");
            assert!(
                code.contains("expect(page).toHaveURL(error)"),
                "{file}:\n{code}"
            );
        }
    }

    #[test]
    fn project_discovered_expect_modules_are_not_hardcoded_in_the_transformer() {
        let source = concat!(
            "import { browserTest, expect } from '@acme/browser-fixtures';\n",
            "browserTest('value', () => expect(value()).toBe(1));\n",
        );
        let output = instrument_node_assertion_phases_with_expect_modules(
            source,
            "tests/value.spec.mjs",
            &["@acme/browser-fixtures".into()],
        )
        .unwrap();
        assert_eq!(output.assertions, 1);
        assert!(output.code.contains("expect.toBe"));
    }

    #[test]
    fn preserves_comment_payloads_byte_for_byte() {
        let comment = "/*---\ndescription: >\n  nested indentation is data\ninfo: |\n  first\n    second\n---*/";
        let source = format!("{comment}\nfunction run() {{ return 1; }}\n");
        let output = super::instrument_candidate(&source, "app/comments.js").unwrap();
        assert!(output.code.contains(comment), "{}", output.code);
    }

    #[test]
    fn source_map_destinations_follow_restored_comments() {
        let source = "function run() {\n  // first omitted comment\n  // second omitted comment\n  return 1;\n}\n";
        let output = analyze_candidate(source, "app/comment-map.js").unwrap();
        let encoded = serde_json::to_string(output.map.as_ref().unwrap()).unwrap();
        let map = oxc_sourcemap::SourceMap::from_json_string(&encoded).unwrap();
        let return_token = map
            .get_tokens()
            .find(|token| token.get_src_line() == 3 && token.get_src_col() == 2)
            .expect("return token mapping");
        let offset = output
            .code
            .split_inclusive('\n')
            .take(return_token.get_dst_line() as usize)
            .map(str::len)
            .sum::<usize>()
            + return_token.get_dst_col() as usize;
        assert!(
            output.code[offset..].starts_with("return"),
            "{}",
            output.code
        );
    }

    #[test]
    fn a_comment_mentioning_a_closing_script_tag_still_instruments() {
        // B10. A code generator rewrites `</script` to `<\/script` inside a
        // comment so the output cannot close an HTML <script> element early.
        // The restore compared the two spellings as different text, and because
        // it walks the source comments in order, one comment it could not
        // recognise consumed every remaining one and failed the file. That cost
        // a real project its coverage silently, and later its whole run.
        //
        // Prose about HTML is ordinary in web code, which is how this reached a
        // shipped release and stayed for months: the file was otherwise plain
        // TypeScript.
        for source in [
            "// </script>\nexport const x = 1;\n",
            "// </script\nexport const x = 1;\n",
            "// </SCRIPT>\nexport const x = 1;\n",
            "// see the </script> tag here\nexport const x = 1;\n",
            "/* block </script> here */\nexport const x = 1;\n",
            "/** jsdoc </script> */\nexport const x = 1;\n",
            // A run of comments, as the reported file had.
            "// one </script>\n// two </script>\n// three\nexport const x = 1;\n",
        ] {
            let output = super::instrument_candidate(source, "src/probe.ts")
                .unwrap_or_else(|error| panic!("{source:?}: {error:?}"));
            let original = source.lines().next().expect("a comment");
            assert!(
                output.code.contains(original),
                "comment was not restored verbatim: {original:?} missing from {:?}",
                output.code
            );
        }
        // The escape is the generator's, not the author's: a backslash the
        // author wrote survives as written rather than being collapsed.
        let written = "// author wrote <\\/script>\nexport const x = 1;\n";
        let output = super::instrument_candidate(written, "src/probe.ts").expect("instruments");
        assert!(
            output.code.contains("// author wrote <\\/script>"),
            "{:?}",
            output.code
        );
    }

    #[test]
    fn a_wrapped_default_keeps_the_type_its_syntax_names() {
        // Wrapped in a call, `strict = false` is no longer a default
        // `isolatedDeclarations` can read a type from, and h3 failed with
        // TS9011. The annotation says what was inferred before.
        let source = concat!(
            "export function f(a: number, strict = false, limit = 10, name = `x`, big = 1n, low = -1) { return a; }\n",
            "export function g<E extends 'utf8' | false = 'utf8'>(encoding = 'utf8' as E, list = [1], kept: string = 'a') { return encoding; }\n",
            "export const h = ({ open = false }, mode = 'x' as const) => open;\n",
        );
        let output = instrument_candidate(source, "src/defaults.ts").unwrap();
        for annotated in [
            "strict: boolean = ",
            "limit: number = ",
            "name: string = ",
            "big: bigint = ",
            "low: number = ",
            "encoding: E = ",
            "kept: string = ",
        ] {
            assert!(
                output.code.contains(annotated),
                "{annotated}\n{}",
                output.code
            );
        }
        // Nothing is said where the syntax names no type: an array, a
        // destructured parameter, `as const`.
        for bare in ["list = ", "mode = "] {
            assert!(output.code.contains(bare), "{bare}\n{}", output.code);
        }
        assert!(!output.code.contains("list:"), "{}", output.code);
        assert!(!output.code.contains("mode:"), "{}", output.code);
        // A JavaScript file has no annotations to give.
        let script = instrument_candidate(
            "export function f(strict = false) { return strict; }\n",
            "src/defaults.js",
        )
        .unwrap();
        assert!(!script.code.contains("strict:"), "{}", script.code);
    }

    #[test]
    fn an_asserted_assignment_target_is_printed_as_a_target() {
        // `(buffer[0] as string) += child` came out as
        // `buffer[0] as string += child`, which does not parse: two of hono's
        // files could not be read by TypeScript or by a bundler.
        let source = concat!(
            "export function join(buffer: [unknown], child: string, n: { v?: number }) {\n",
            "  ;(buffer[0] as string) += child\n",
            "  ;(buffer[0] as string) = child\n",
            "  ;(n.v as number)++\n",
            "  ;(n.v satisfies number | undefined) = 1\n",
            "  ;[(buffer[0] as string)] = [child]\n",
            "  for ((buffer[0] as string) of [child]) {}\n",
            "  return buffer\n",
            "}\n",
        );
        let output = instrument_candidate(source, "src/targets.ts").unwrap();
        assert!(!output.code.contains(" as string"), "{}", output.code);
        assert!(!output.code.contains("satisfies"), "{}", output.code);
        assert!(
            output.code.contains("buffer[0] += child"),
            "{}",
            output.code
        );
        assert!(output.code.contains("n.v++"), "{}", output.code);
        let allocator = Allocator::default();
        let reparsed = Parser::new(&allocator, &output.code, SourceType::ts()).parse();
        assert!(
            reparsed.errors.is_empty(),
            "{:?}\n{}",
            reparsed.errors,
            output.code
        );
    }

    #[test]
    fn a_comment_the_printer_moves_is_still_recognised() {
        // The printer writes a `@__NO_SIDE_EFFECTS__` annotation after the
        // documentation comment it stood before. The restore looked only
        // forward for each printed comment, did not find the annotation, and
        // zod's `v4/core/api.ts` could not be instrumented.
        let source = concat!(
            "// first\n",
            "// @__NO_SIDE_EFFECTS__\n",
            "/** documented\n */\n",
            "export function f(a: number) {\n",
            "  return a > 1 ? a : 0;\n",
            "}\n",
            "\n",
            "// second\n",
            "export type T = number;\n",
        );
        let output = super::instrument_candidate(source, "src/annotated.ts").unwrap();
        for comment in [
            "// first",
            "// @__NO_SIDE_EFFECTS__",
            "/** documented\n */",
            "// second",
        ] {
            assert_eq!(
                output.code.matches(comment).count(),
                1,
                "{comment}\n{}",
                output.code
            );
        }
    }

    #[test]
    fn restored_comments_never_split_a_keyword_from_its_argument() {
        // oxc drops the comment that led a parenthesised return argument; the
        // restore used to put it back right after `return`, on its own line,
        // and automatic semicolon insertion turned the statement into `return;`
        // with the JSX unreachable. Vite then removed the unreachable tree and
        // every declaration only it used, so a component rendered nothing under
        // measurement while passing plainly. Expression-bodied arrows are hit
        // too, since instrumentation rewrites them into `return` blocks.
        let source = concat!(
            "export const A = ({ open }) => {\n",
            "  return (\n",
            "    // leading comment before JSX\n",
            "    <div aria-expanded={open}>a</div>\n",
            "  )\n",
            "}\n",
            "export const B = ({ open }) => (\n",
            "  // comment in an expression body\n",
            "  <div aria-expanded={open}>b</div>\n",
            ")\n",
            "export function C(x) {\n",
            "  return ( // inline line comment\n",
            "    x + 1\n",
            "  )\n",
            "}\n",
            "export function D(x) {\n",
            "  throw (\n",
            "    /* block\n       comment */\n",
            "    new Error(String(x))\n",
            "  )\n",
            "}\n",
            "export function E(x) {\n",
            "  return ( /* inline block */ x + 2 )\n",
            "}\n",
        );
        let output = super::instrument_direct_candidate(source, "app/components/List.tsx").unwrap();
        for keyword in ["return ", "throw "] {
            for (index, _) in output.code.match_indices(keyword) {
                let rest = output.code[index + keyword.len()..].trim_start_matches([' ', '\t']);
                let block_with_line_break = rest.starts_with("/*")
                    && rest[..rest.find("*/").unwrap_or(rest.len())].contains('\n');
                assert!(
                    !rest.starts_with('\n') && !rest.starts_with("//") && !block_with_line_break,
                    "`{keyword}` is separated from its argument:\n{}",
                    output.code
                );
            }
        }
        for comment in [
            "// leading comment before JSX",
            "// comment in an expression body",
            "// inline line comment",
            "/* block\n       comment */",
            "/* inline block */",
        ] {
            assert!(
                output.code.contains(comment),
                "{comment} was lost:\n{}",
                output.code
            );
        }
        // Each returns its JSX, as a program: the author's parentheses stay
        // in the copy as written.
        let program = reprinted_text(&output.code, "app/components/List.tsx");
        assert!(
            program.contains("return <div aria-expanded={open}>a</div>"),
            "{program}"
        );
        assert!(
            program.contains("return <div aria-expanded={open}>b</div>"),
            "{program}"
        );
        // The restored output must still parse to the same program shape.
        let allocator = Allocator::default();
        let reparsed = Parser::new(
            &allocator,
            &output.code,
            SourceType::from_path("app/components/List.tsx").unwrap(),
        )
        .parse();
        assert!(
            reparsed.errors.is_empty(),
            "{:?}\n{}",
            reparsed.errors,
            output.code
        );
    }

    #[test]
    fn preserves_reference_order_across_every_control_decision_kind() {
        let source = "function run(a,b) {\n  const selected = a ? b : a;\n  while (a && b) break;\n  do { a = false; } while (a || b);\n  for (let i = 0; i < 1 && b; i++) work();\n  if (selected) return 1;\n  return 0;\n}";
        let output = instrument_candidate(source, "app/control.js").unwrap();
        assert_eq!(
            output
                .decisions
                .iter()
                .map(|decision| decision.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["ternary", "while", "do-while", "for", "if"]
        );
    }

    #[test]
    fn a_loop_that_must_run_has_no_zero_iteration_obligation() {
        // B11. `for (const x of [a, b])` cannot iterate zero times, so the
        // outcome was an obligation no test could ever discharge -- the author
        // could only fake a test or delete the loop.
        let entered = |source: &str| {
            let output = analyze_candidate(source, "src/loops.ts").unwrap();
            output
                .branches
                .iter()
                .filter(|branch| branch.kind == "for-of" || branch.kind == "for-in")
                .count()
        };
        // Folded: the iterable is certainly non-empty.
        for source in [
            "export function f(g) { for (const x of [1, 2]) g(x); }\n",
            "export function f(g) { for (const x of [1]) g(x); }\n",
            "export function f(g) { const xs = [1, 2]; for (const x of xs) g(x); }\n",
            // A hole still yields once: [,].length === 1.
            "export function f(g) { for (const x of [,]) g(x); }\n",
            // A spread may contribute nothing, but a definite element is enough.
            "export function f(g, ys) { for (const x of [...ys, 1]) g(x); }\n",
        ] {
            assert_eq!(entered(source), 0, "should be folded: {source}");
        }
        // Kept: the loop can genuinely run zero times.
        for source in [
            "export function f(g, ys) { for (const x of ys) g(x); }\n",
            "export function f(g) { for (const x of []) g(x); }\n",
            "export function f(g, ys) { for (const x of [...ys]) g(x); }\n",
            "export function f(g) { let xs = [1]; xs = []; for (const x of xs) g(x); }\n",
            // Anything else may reach the binding, including a shrinking call.
            "export function f(g) { const xs = [1]; xs.pop(); for (const x of xs) g(x); }\n",
            "export function f(g) { const xs = [1]; g(xs); for (const x of xs) g(x); }\n",
            "export function f(g) { const xs = [1]; xs.length = 0; for (const x of xs) g(x); }\n",
            // A different binding of the same name must not be borrowed.
            concat!(
                "const xs = [1, 2];\n",
                "export function f(g, ys) { const xs = ys; for (const x of xs) g(x); }\n",
            ),
            // for-in is about keys, not elements, and is left alone.
            "export function f(g) { for (const k in [1, 2]) g(k); }\n",
        ] {
            assert_eq!(entered(source), 1, "should be kept: {source}");
        }
        // The loop body is still measured; only the impossible outcome is gone.
        let output = analyze_candidate(
            "export function f(g) { for (const x of [1, 2]) g(x); }\n",
            "src/loops.ts",
        )
        .unwrap();
        assert!(
            output
                .points
                .iter()
                .any(|point| point.source.contains("g(x)")),
            "the body must still be an obligation"
        );
    }

    #[test]
    fn excludes_syntactically_invariant_control_decisions_from_mcdc() {
        let source = concat!(
            "export function run(value) {\n",
            "  while (true) { break; }\n",
            "  do { value += 1; } while (false);\n",
            "  if (false) value += 2;\n",
            "  if (value || true) value += 3;\n",
            "  if (value && false) value += 4;\n",
            "  if (value) value += 5;\n",
            "  return value;\n",
            "}\n",
        );
        let output = analyze_candidate(source, "src/constants.js").unwrap();
        assert_eq!(output.decisions.len(), 1);
        assert_eq!(output.decisions[0].source, "value");

        let instrumented = instrument_direct_candidate(source, "src/constants.js").unwrap();
        assert_eq!(instrumented.decisions.len(), 1);
        assert_eq!(instrumented.decisions[0].source, "value");
    }

    #[test]
    fn leaves_compile_time_style_macro_arguments_as_source() {
        // StyleX evaluates these at build time and rejects a block-bodied
        // dynamic style; probing them broke a real project's Vite build.
        let source = concat!(
            "import * as stylex from '@stylexjs/stylex';\n",
            "const styles = stylex.create({\n",
            "  container: { display: 'flex' },\n",
            "  paddingTop: (spacing: number) => ({ paddingTop: `${spacing}px` }),\n",
            "  tone: (dark: boolean) => ({ color: dark ? 'white' : 'black' }),\n",
            "});\n",
            "export function render(spacing: number) {\n",
            "  return stylex.props(styles.container, styles.paddingTop(spacing));\n",
            "}\n",
        );
        let output = instrument_direct_candidate(source, "src/styles.tsx").unwrap();
        assert!(
            output.code.contains("=> ({ paddingTop: `${spacing}px` })")
                || output
                    .code
                    .contains("=> ({\n\t\tpaddingTop: `${spacing}px`\n\t})"),
            "dynamic style arrow must stay an expression body:\n{}",
            output.code
        );
        assert!(
            !output
                .decisions
                .iter()
                .any(|decision| decision.source.contains("dark")),
            "no decision may be collected inside the macro argument"
        );
        let function_points = output
            .points
            .iter()
            .filter(|point| point.kind == "function")
            .map(|point| point.source.as_str())
            .collect::<Vec<_>>();
        assert!(
            function_points
                .iter()
                .all(|source| source.contains("render")),
            "only the real function may carry a function point: {function_points:?}"
        );
        assert!(
            output.limitations.is_empty(),
            "compiled-away code is not a limitation: {:?}",
            output.limitations
        );
    }

    #[test]
    fn excludes_typescript_ambient_declarations_from_the_executable_denominator() {
        let source = concat!(
            "declare global {\n",
            "  var Beacon: undefined | ((action: string) => void);\n",
            "}\n",
            "declare module 'virtual:feature' {\n",
            "  export const enabled: boolean;\n",
            "}\n",
            "declare const buildOnly: string;\n",
            "export const live = 1;\n",
        );
        let output = instrument_direct_candidate(source, "src/ambient.ts").unwrap();
        let statements = output
            .points
            .iter()
            .filter(|point| point.kind == "statement")
            .map(|point| point.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(statements, ["const live = 1;"]);
        assert!(output.code.contains("const live = 1"));
    }

    /// The instrumented code with what records a decision's outcome written
    /// `END(`, and the decisions' temporaries named `t0`, `t1`, … in the order
    /// they are declared.
    /// `source` instrumented with the probes off, which are not what these
    /// shapes are of: with them on, a relational condition is also the
    /// comparison probe's call, and nothing else changes (see
    /// `relational_comparisons_record_their_operands_relation`).
    fn without_probes(source: &str, file: &str) -> CandidateOutput {
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(false)));
        let output = instrument_candidate(source, file);
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        output.unwrap()
    }

    fn decision_shape(source: &str, file: &str) -> String {
        let output = without_probes(source, file);
        // The file's own end, `__scE<n>`, bound beside its hit.
        let bound = output
            .code
            .find("= __scF")
            .and_then(|_| output.code.find("__scE"))
            .expect("an outcome is recorded");
        let length = output.code[bound..]
            .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
            .unwrap();
        let call = format!("{}(", &output.code[bound..bound + length]);
        let code = output.code.replace(&call, "END(");
        let mut names: Vec<&str> = Vec::new();
        let mut shaped = String::new();
        let mut rest = code.as_str();
        while let Some(at) = rest.find("_sc") {
            shaped.push_str(&rest[..at]);
            let tail = &rest[at..];
            let length = tail
                .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                .unwrap_or(tail.len());
            let name = &tail[..length];
            // The decisions' temporaries are `_scF…`, `_scV…` and
            // `_scR…`; the runtime's own helpers are bound to
            // `__sc…`, and other temporaries keep their names.
            let temporary = !shaped.ends_with('_')
                && matches!(
                    name.as_bytes().get("_sc".len()..="_scF".len()),
                    Some([b'F' | b'V' | b'R', b'0'..=b'9'])
                );
            if !temporary {
                shaped.push_str(name);
                rest = &tail[length..];
                continue;
            }
            let index = names
                .iter()
                .position(|known| *known == name)
                .unwrap_or_else(|| {
                    names.push(name);
                    names.len() - 1
                });
            shaped.push_str(&format!("t{index}"));
            rest = &tail[length..];
        }
        shaped.push_str(rest);
        shaped
    }

    #[test]
    fn a_decision_stays_the_test_it_was() {
        // TypeScript narrows through `&&` and `||` only where they are the
        // condition itself, through an assignment's right side, and through a
        // comma's last operand. The decision used to be the right side of an
        // assignment inside a comma, and each condition ended in its
        // temporary: `if (client) return client` returned `Client | null`,
        // and a file Supercov never touched failed to compile against it.
        let shaped = decision_shape(
            concat!(
                "export function pick(client: { id: number } | null, strict: boolean) {\n",
                "  if (client && strict) return client;\n",
                "  return null;\n",
                "}\n",
                "export function count(client: { id: number } | null, strict: boolean, seen: number[]) {\n",
                "  if (client && strict) seen.push(client.id);\n",
                "  return seen;\n",
                "}\n",
                "export function size(list: string[] | null) {\n",
                "  if (!list) { return 0; } else { return list.length; }\n",
                "}\n",
                "export function first(list: string[] | null) {\n",
                "  return list ? list[0] : undefined;\n",
                "}\n",
            ),
            "src/pick.ts",
        );
        for expected in [
            // The bookkeeping rides inside the first condition, and every
            // condition ends in the assignment of its own value.
            // The true outcome of `&&` alone has one vector, both conditions
            // true (2 + 3 * 2), and is recorded as that number.
            "if ((t0 = 1, t2 = 0, t1 = client) && (t0 += 3, t2 = strict)) {\n\t\t\tEND(0, 8, 1);",
            // Without an `else` there is nowhere inside the statement for the
            // false outcome, and an `else` made for it would be a branch to
            // a coverage tool the tests run: it is recorded after the `if`.
            // A guard's consequent never runs to its end, so the statement
            // after it runs only when the test was false: no frame says so.
            "\t\t}\n\t\t1 && END(0, t0 + +!!t1 + 3 * +!!t2);\n\t}",
            // Any other `if`: when the frame says it has not been.
            "if ((t3 = 1, t5 = 0, t4 = client) && (t3 += 3, t5 = strict)) {\n\t\t\tEND(1, 8, 1), t3 = 0;",
            "\t\t}\n\t\tt3 && END(1, t3 + +!!t4 + 3 * +!!t5);\n\t}",
            // A lone condition's value is the outcome: each branch records its
            // one vector, and the test is left as written.
            "if (!list) {\n\t\tEND(2, 2, 1);",
            "} else {\n\t\tEND(2, 1);",
            "return list ? (void END(3, 2, 1), list[0]) : (void END(3, 1), undefined);",
        ] {
            assert!(shaped.contains(expected), "{expected}\n{shaped}");
        }
    }

    #[test]
    fn a_guard_records_its_false_outcome_after_itself_without_a_frame() {
        // A consequent that can only leave -- `return`, `throw`, `break`,
        // `continue`, alone or last in its block -- leaves the statement after
        // the `if` to the false outcome alone. A consequent that may run to
        // its end, or a label's body that `break` would leave for the
        // statement after it, keeps the frame.
        let shaped = decision_shape(
            concat!(
                "export function guards(list: number[], n: number) {\n",
                "  for (const item of list) {\n",
                "    if (item < 0) continue;\n",
                "    if (item > 9) { n += item; break; }\n",
                "    if (item === 5) { if (n) return n; }\n",
                "    if (item === 7) throw new Error('seven');\n",
                "  }\n",
                "  done: if (n > 3) { n = 3; break done; }\n",
                "  return n;\n",
                "}\n",
            ),
            "src/guards.ts",
        );
        for expected in [
            "if (item < 0) {\n\t\t\t\t\t\tEND(0, 2, 1);",
            "continue;\n\t\t\t\t\t}\n\t\t\t\t\t1 && END(0, 1);",
            "if (item > 9) {\n\t\t\t\t\t\tEND(1, 2, 1);",
            "break;\n\t\t\t\t\t}\n\t\t\t\t\t1 && END(1, 1);",
            // Its last statement is an `if`, which may run to its end.
            "if (t0 = 1, item === 5) {\n\t\t\t\t\t\tEND(2, 2, 1), t0 = 0;",
            "t0 && END(2, 1);",
            "if (n) {\n\t\t\t\t\t\t\t\tEND(3, 2, 1);",
            "return n;\n\t\t\t\t\t\t\t}\n\t\t\t\t\t\t\t1 && END(3, 1);",
            "throw new Error(\"seven\");\n\t\t\t\t\t}\n\t\t\t\t\t1 && END(4, 1);",
            "done: if (t1 = 1, n > 3) {\n\t\t\tEND(5, 2, 1), t1 = 0;",
            "\t\t}\n\t\tt1 && END(5, 1);",
        ] {
            assert!(shaped.contains(expected), "{expected}\n{shaped}");
        }
    }

    #[test]
    fn a_loop_records_its_last_test_after_itself() {
        // A loop's true outcome is recorded where its body starts. Nothing
        // runs when the test is false, so the statement after the loop
        // records that, and only when the test, not a `break`, ended it.
        let shaped = decision_shape(
            concat!(
                "export function scan(limit: number) {\n",
                "  let i = 0;\n",
                "  walk: while (i < limit) { i++; if (i > 5) break walk; }\n",
                "  do i--; while (i > 0);\n",
                "  for (let j = 0; j < limit; j++) i += j;\n",
                "  return i;\n",
                "}\n",
            ),
            "src/scan.ts",
        );
        for expected in [
            // The label stays on its loop, for `continue walk`.
            // A lone condition keeps only the frame, which says a test ran
            // whose outcome is not yet recorded.
            "{\n\t\twalk: while (t0 = 1, i < limit) {\n\t\t\tEND(0, 2, 1), t0 = 0;",
            "\t\t}\n\t\tt0 && END(0, 1);\n\t}",
            // A `do … while` body runs before its test: the frame says whether
            // one came before this iteration, and starts cleared.
            "{\n\t\tt1 = 0;\n\t\tdo {\n\t\t\tt1 && (END(2, 2, 1), t1 = 0);",
            "} while (t1 = 1, i > 0);\n\t\tt1 && END(2, 1);\n\t}",
            "for (let j = 0; t2 = 1, j < limit; j++) {\n\t\t\tEND(3, 2, 1), t2 = 0;",
            "\t\t}\n\t\tt2 && END(3, 1);\n\t}",
        ] {
            assert!(shaped.contains(expected), "{expected}\n{shaped}");
        }
    }

    #[test]
    fn a_forced_vector_is_the_only_vector_its_outcome_has() {
        // Every evaluation of each shape, short-circuited as JavaScript does,
        // and the vectors each outcome is reached with: the instrumenter
        // writes a number for an outcome exactly when there is one vector.
        fn evaluate(shape: &ValueShape, values: &[bool], vector: &mut u64) -> bool {
            match shape {
                ValueShape::Condition(index) => {
                    let value = values[*index];
                    *vector += 3_u64.pow(*index as u32) * if value { 2 } else { 1 };
                    value
                }
                ValueShape::Not(inner) => !evaluate(inner, values, vector),
                ValueShape::And(left, right) => {
                    evaluate(left, values, vector) && evaluate(right, values, vector)
                }
                ValueShape::Or(left, right) => {
                    evaluate(left, values, vector) || evaluate(right, values, vector)
                }
            }
        }
        for source in [
            "a",
            "!a",
            "!!a",
            "a && b",
            "a || b",
            "!(a && b)",
            "!(a || b)",
            "a && b && c",
            "a || b || c",
            "(a || b) && c",
            "a && (b || c)",
            "!(a && b) || c",
            "!a && !b",
            "a ?? b",
            "(a && b) && (c && d)",
            "!((a || b) || !(c && d))",
        ] {
            let allocator = Allocator::default();
            let expression = Parser::new(&allocator, source, SourceType::mjs())
                .parse_expression()
                .expect("a decision parses");
            let mut count = 0;
            let shape = super::value_shape(&expression, &mut count);
            for outcome in [false, true] {
                let mut reached = std::collections::BTreeSet::new();
                for bits in 0..1_u32 << count {
                    let values = (0..count)
                        .map(|index| bits >> index & 1 == 1)
                        .collect::<Vec<_>>();
                    let mut vector = 0;
                    if evaluate(&shape, &values, &mut vector) == outcome {
                        reached.insert(vector);
                    }
                }
                let only = (reached.len() == 1).then(|| *reached.first().unwrap());
                assert_eq!(shape.forced_vector(outcome), only, "{source} {outcome}");
            }
        }
    }

    #[test]
    fn a_lone_condition_in_a_parameter_default_needs_no_frame() {
        // Nothing is read back from a lone condition's temporaries, so the
        // arrow that declares a parameter default's temporaries is not made.
        let shaped = decision_shape(
            "export function pick(n: number, tag = n > 5 ? 'high' : 'low') {\n  return tag;\n}\n",
            "src/defaults.ts",
        );
        assert!(
            shaped.contains("n > 5 ? (void END(0, 2, 1), \"high\") : (void END(0, 1), \"low\")"),
            "{shaped}"
        );
        assert!(!shaped.contains("=> {"), "{shaped}");
    }

    #[test]
    fn a_decision_without_a_function_body_around_it_declares_its_own_temporaries() {
        let shaped = decision_shape(
            concat!(
                "export function pick(\n",
                "  n: number,\n",
                "  kind = class { static label = 'none'; static { if (n > 1) this.label = 'some'; } },\n",
                "  tag = n > 5 && n < 9 ? 'high' : 'low',\n",
                ") {\n",
                "  return [kind.label, tag];\n",
                "}\n",
            ),
            "src/defaults.ts",
        );
        for expected in [
            "static {\n\t\tlet t0;\n",
            "if (t0 = 1, n > 1) {\n\t\t\t\tEND(0, 2, 1), t0 = 0;",
            // A parameter default has no body to declare in: the arrow holds
            // the whole conditional expression, so its branches still see
            // what the test narrowed.
            "(() => {\n\tlet t1, t2, t3;\n\treturn (t1 = 1, t3 = 0, t2 = n > 5) && (t1 += 3, t3 = n < 9) ? (void END(1, 8, 1), \"high\") : (void END(1, t1 + +!!t2 + 3 * +!!t3), \"low\");\n})()",
        ] {
            assert!(shaped.contains(expected), "{expected}\n{shaped}");
        }
    }

    #[test]
    fn exposes_the_complete_probe_v2_instrumenter_contract() {
        let output = instrument_candidate(SOURCE, "app/decide.ts").unwrap();
        assert!(output.complete);
        assert!(output.limitations.is_empty());
        assert_eq!(output.supported_surface, "complete-js-instrumenter-v1");
        let runtime = output.runtime.expect("candidate runtime binding");
        // Outcomes go through the file's own end, bound beside its hit.
        assert!(
            output
                .code
                .contains(&format!("= {}.end", runtime.probe_file_v2))
        );
        assert!(output.code.contains("_scF"));
        assert!(output.code.contains("_scV"));
        assert_eq!(output.decisions.len(), 1);
        assert!(output.points.iter().any(|point| point.kind == "statement"));
        assert!(output.points.iter().any(|point| point.kind == "function"));

        let allocator = Allocator::default();
        let reparsed = Parser::new(
            &allocator,
            &output.code,
            SourceType::from_path("app/decide.ts").unwrap(),
        )
        .parse();
        assert!(reparsed.errors.is_empty(), "{:?}", reparsed.errors);
    }

    #[test]
    fn explicit_type_only_imports_are_not_runtime_coverage_obligations() {
        let source = concat!(
            "import type { Session } from './types.ts';\n",
            "import { type Row } from './rows.ts';\n",
            "import './register.ts';\n",
            "const value = 1;\n",
        );
        let output = instrument_candidate(source, "app/imports.ts").unwrap();
        let statement_lines = output
            .points
            .iter()
            .filter(|point| point.kind == "statement")
            .map(|point| point.line)
            .collect::<Vec<_>>();
        assert_eq!(statement_lines, vec![2, 3, 4]);
    }

    #[test]
    fn configured_import_elision_keeps_values_side_effects_and_statement_ids() {
        let source = concat!(
            "import { Logger } from './types.js';\n",
            "import DefaultType from './default.js';\n",
            "import * as Types from './namespace.js';\n",
            "import { type Inline } from './inline.js';\n",
            "import { run, type Config } from './mixed.js';\n",
            "import './register.js';\n",
            "import {} from './empty.js';\n",
            "import { unused } from './unused.js';\n",
            "export function main(logger: Logger, value: DefaultType, t: Types.Row) { return run(logger); }\n",
        );
        let preserved =
            instrument_with_import_policy(source, "src/main.ts", "./capability.mjs", false)
                .unwrap();
        let erased =
            instrument_with_import_policy(source, "src/main.ts", "./capability.mjs", true).unwrap();
        assert_eq!(
            erased
                .excluded_statements
                .iter()
                .map(|p| p.line)
                .collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        let excluded = erased
            .excluded_statements
            .iter()
            .map(|p| &p.id)
            .collect::<HashSet<_>>();
        let expected = preserved
            .points
            .iter()
            .filter(|p| !excluded.contains(&p.id))
            .collect::<Vec<_>>();
        assert_eq!(erased.points.iter().collect::<Vec<_>>(), expected);
        for line in [5, 6, 7, 8] {
            assert!(erased.points.iter().any(|p| p.line == line));
        }
        // JavaScript value imports and type queries with runtime uses remain.
        let source = "import { Factory } from './types.js'; type T = typeof Factory; export const f = () => new Factory();";
        let mixed = instrument_with_import_policy(source, "src/mixed.ts", "./capability.mjs", true)
            .unwrap();
        assert!(mixed.excluded_statements.is_empty());
        // A binding re-exported by name may be a value, whatever else uses it
        // as a type: it remains.
        let source = "import { Shared } from './shared.js';\nexport function g(s: Shared) { return s; }\nexport { Shared };\n";
        let reexported =
            instrument_with_import_policy(source, "src/reexport.ts", "./capability.mjs", true)
                .unwrap();
        assert!(reexported.excluded_statements.is_empty());
    }

    /// Where the copy's map sends the byte `at` of its code: the last segment
    /// on that line at or before it (what a tool that looks a position up on
    /// its own line finds). `None` for no segment, `Some(None)` for an
    /// unmapped one, else the source line and column it names.
    fn mapped_at(output: &CandidateOutput, at: usize) -> Option<Option<(u32, u32)>> {
        let map = oxc_sourcemap::SourceMap::from_json_string(
            &output
                .map
                .as_ref()
                .expect("instrumented copy has a map")
                .to_string(),
        )
        .unwrap();
        let before = &output.code[..at];
        let line = before.matches('\n').count() as u32;
        let column = before[before.rfind('\n').map_or(0, |start| start + 1)..]
            .encode_utf16()
            .count() as u32;
        map.get_tokens()
            .filter(|token| token.get_dst_line() == line && token.get_dst_col() <= column)
            .max_by_key(|token| token.get_dst_col())
            .map(|token| {
                token
                    .get_source_id()
                    .map(|_| (token.get_src_line(), token.get_src_col()))
            })
    }

    #[test]
    fn probes_map_to_nothing_and_the_statements_around_them_to_their_own_starts() {
        // The probes are placed in a run that lists its mutants.
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = "function f(list) {\n  let total = 0;\n  for (const item of list) {\n    if (item > 1) total += item;\n    else if (item === 0) continue;\n    else total -= 1;\n  }\n  return total;\n}\nconst twice = (value) => value * 2;\n";
        // The copy as written, with the map that belongs to it.
        let output = super::instrument_candidate(source, "app/f.js").unwrap();
        let runtime = output.runtime.as_ref().unwrap();
        // A probe maps to nothing: a coverage tool reading the copy through
        // its map counts no branch of the user's for its `||`.
        let check = format!("{}.e", runtime.probe_clock_v2);
        let probes = output.code.match_indices(&check).collect::<Vec<_>>();
        assert!(!probes.is_empty(), "{}", output.code);
        for (at, _) in probes {
            assert!(
                matches!(mapped_at(&output, at), None | Some(None)),
                "{}",
                &output.code[at..]
            );
        }
        let at = |needle: &str| {
            let at = output
                .code
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} in {}", output.code));
            mapped_at(&output, at)
        };
        // Each statement after code Supercov added maps at its own start.
        assert_eq!(at("for (const item of list)"), Some(Some((2, 2))));
        assert_eq!(at("continue;"), Some(Some((4, 25))));
        // The infection probes' calls keep the spans of what they wrap.
        assert_eq!(at("total -= "), Some(Some((5, 9))));
        // The arrow's body, recorded by its probe, is the expression it was:
        // its operand maps where that expression starts.
        let body = output
            .code
            .find("return __supercovArithV2")
            .and_then(|call| output.code[call..].find("value").map(|value| call + value))
            .unwrap_or_else(|| panic!("{}", output.code));
        assert_eq!(mapped_at(&output, body), Some(Some((9, 25))));
        // Every line of the program starting with a closing brace has a
        // mapping, so a tool that looks a position up on its own line finds
        // one.
        let program = output.code.find("function f(").unwrap();
        let mut line_start = program;
        for line in output.code[program..].split_inclusive('\n') {
            if line.trim_start().starts_with('}') {
                let brace = line_start + line.find('}').unwrap();
                assert!(mapped_at(&output, brace).is_some(), "{line}");
            }
            line_start += line.len();
        }
    }

    /// The instrumented code with the calls that record a value tree written
    /// `END2(`, `END(` and `HIT(`, and the trees' frames named `s0`, `s1`, …
    fn value_shape(source: &str, file: &str) -> String {
        let output = without_probes(source, file);
        let runtime = output.runtime.as_ref().expect("candidate runtime binding");
        let call = format!("{}(", runtime.select_end2_v2);
        let start = output.code.find(&call).expect("a value tree is recorded") + call.len();
        let probe_file = &output.code[start..start + output.code[start..].find(',').unwrap()];
        let mut code = output.code.clone();
        for (helper, short) in [
            (&runtime.select_end2_v2, "END2("),
            (&runtime.select_end_v2, "END("),
            (&runtime.select_next_v2, "NEXT("),
            (&runtime.coverage_hit_v2, "HIT("),
            (&runtime.select_right_v2, "RIGHT("),
            (&runtime.select_short_v2, "SHORT("),
        ] {
            code = code.replace(&format!("{helper}({probe_file}, "), short);
        }
        let mut names: Vec<&str> = Vec::new();
        let mut shaped = String::new();
        let mut rest = code.as_str();
        while let Some(at) = rest.find("_scSel") {
            shaped.push_str(&rest[..at]);
            let tail = &rest[at..];
            let length = tail
                .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                .unwrap_or(tail.len());
            let name = &tail[..length];
            let index = names
                .iter()
                .position(|known| *known == name)
                .unwrap_or_else(|| {
                    names.push(name);
                    names.len() - 1
                });
            shaped.push_str(&format!("s{index}"));
            rest = &tail[length..];
        }
        shaped.push_str(rest);
        shaped
    }

    /// Every tree of up to `leaves` leaves over the three operators, with
    /// its selections' points 10 apart.
    fn selection_shapes(
        leaves: usize,
        next_leaf: &mut usize,
        next_first: &mut usize,
    ) -> Vec<(SelectionShape, usize, usize)> {
        if leaves == 1 {
            let shape = SelectionShape::Leaf(*next_leaf);
            return vec![(shape, *next_leaf + 1, *next_first)];
        }
        let mut shapes = Vec::new();
        for left_leaves in 1..leaves {
            for kind in 0..3 {
                let first = *next_first;
                let mut after_first = first + 10;
                for (left, leaf_after_left, first_after_left) in
                    selection_shapes(left_leaves, next_leaf, &mut after_first)
                {
                    let mut leaf = leaf_after_left;
                    let mut first_right = first_after_left;
                    for (right, leaf_after, first_after) in
                        selection_shapes(leaves - left_leaves, &mut leaf, &mut first_right)
                    {
                        shapes.push((
                            SelectionShape::Selection {
                                first,
                                kind,
                                left: Box::new(copy_shape(&left)),
                                right: Box::new(right),
                            },
                            leaf_after,
                            first_after,
                        ));
                    }
                }
            }
        }
        shapes
    }

    fn copy_shape(shape: &SelectionShape) -> SelectionShape {
        match shape {
            SelectionShape::Leaf(leaf) => SelectionShape::Leaf(*leaf),
            SelectionShape::Selection {
                first,
                kind,
                left,
                right,
            } => SelectionShape::Selection {
                first: *first,
                kind: *kind,
                left: Box::new(copy_shape(left)),
                right: Box::new(copy_shape(right)),
            },
        }
    }

    /// A leaf's steps, as `LogicalValueTransformer::shape` builds them.
    fn leaf_steps(shape: &SelectionShape, path: &[usize], steps: &mut Vec<Vec<usize>>) {
        match shape {
            SelectionShape::Leaf(_) => steps.push(path.to_vec()),
            SelectionShape::Selection {
                first,
                kind,
                left,
                right,
            } => {
                let mut left_path = vec![first * 4 + kind];
                left_path.extend_from_slice(path);
                let mut right_path = vec![first * 4 + 3];
                right_path.extend_from_slice(path);
                leaf_steps(left, &left_path, steps);
                leaf_steps(right, &right_path, steps);
            }
        }
    }

    /// Evaluate a tree over values that are truthy (2), falsy (1) or nullish
    /// (0): its value, and the leaves evaluated, in order.
    fn evaluate(shape: &SelectionShape, values: &[u8], evaluated: &mut Vec<usize>) -> u8 {
        match shape {
            SelectionShape::Leaf(leaf) => {
                evaluated.push(*leaf);
                values[*leaf]
            }
            SelectionShape::Selection {
                kind, left, right, ..
            } => {
                let value = evaluate(left, values, evaluated);
                let short = match kind {
                    0 => value == 2,
                    1 => value != 2,
                    _ => value != 0,
                };
                if short {
                    value
                } else {
                    evaluate(right, values, evaluated)
                }
            }
        }
    }

    /// What the runtime records for a leaf's steps and its value.
    fn record_steps(steps: &[usize], value: u8, recorded: &mut Vec<usize>) {
        for step in steps {
            let (first, code) = (step / 4, step % 4);
            let truthy = usize::from(value == 2);
            if code == 3 {
                recorded.push(first + 2 + truthy);
            } else if match code {
                0 => value == 2,
                1 => value != 2,
                _ => value != 0,
            } {
                recorded.push(first + truthy);
            } else {
                break;
            }
        }
    }

    #[test]
    fn a_value_tree_records_what_a_call_around_each_leaf_recorded() {
        // The points a leaf decided are written out where evaluation goes
        // on from it, from the tree's shape alone. Every tree of up to five
        // leaves, under every combination of truthy, falsy and nullish
        // values, records the points `selectPathV2` recorded around each
        // leaf, in the same order.
        let mut checked = 0;
        for leaves in 2..=5 {
            for (shape, ..) in selection_shapes(leaves, &mut 0, &mut 0) {
                let mut steps = Vec::new();
                leaf_steps(&shape, &[], &mut steps);
                let mut before = vec![Vec::new(); leaves];
                shape.before(&mut before);
                for combination in 0..3_usize.pow(leaves as u32) {
                    let values = (0..leaves)
                        .map(|leaf| (combination / 3_usize.pow(leaf as u32) % 3) as u8)
                        .collect::<Vec<_>>();
                    let mut evaluated = Vec::new();
                    evaluate(&shape, &values, &mut evaluated);
                    let mut each_leaf = Vec::new();
                    for leaf in &evaluated {
                        record_steps(&steps[*leaf], values[*leaf], &mut each_leaf);
                    }
                    let mut tree = Vec::new();
                    for pair in evaluated.windows(2) {
                        // As `recorded_before` writes it: the only leaf that
                        // can come before, or the one the frame names.
                        let deciders = &before[pair[1]];
                        let (_, points) = match &deciders[..] {
                            [only] => only,
                            several => several
                                .iter()
                                .find(|(leaf, _)| *leaf == pair[0])
                                .expect("the leaf before is one the table has"),
                        };
                        tree.extend(points);
                    }
                    let last = *evaluated.last().unwrap();
                    record_steps(&steps[last], values[last], &mut tree);
                    assert_eq!(tree, each_leaf, "{values:?} over {steps:?}");
                    assert!(
                        evaluated
                            .windows(2)
                            .all(|pair| before[pair[1]].iter().any(|(leaf, _)| *leaf == pair[0])),
                        "{values:?} over {steps:?}: {before:?}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 100_000, "{checked}");
    }

    #[test]
    fn what_is_kept_of_the_sources_follows_the_probe_switches() {
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let on = probe_options();
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(false)));
        let off = probe_options();
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        let strong = probe_options();
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        assert_eq!([on, off], [(true, false), (false, false)]);
        assert!(strong.1);
        // A strong pass switches the files it was given, or every one.
        assert!(!is_switched("a.js"));
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        let every = is_switched("a.js");
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = Some(["a.js".to_owned()].into()));
        let named = ["a.js", "b.js"].map(is_switched);
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = None);
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        assert!(every);
        assert_eq!(named, [true, false]);
    }

    /// `SUPERCOV_MUTANTS=0` turns the probes and the mutants off; they are
    /// on otherwise, and a file with no site of a kind imports nothing for
    /// it, its every name as it was with them off; a file with none is as
    /// with them off but for the call that ends its top level.
    #[test]
    fn probes_are_on_unless_turned_off_and_only_where_a_file_has_sites() {
        let instrumented = |on: bool, source: &str| {
            MUTANTS_FOR_TEST.with(|flag| flag.set(Some(on)));
            let output = instrument_candidate(source, "src/sites.ts");
            MUTANTS_FOR_TEST.with(|flag| flag.set(None));
            output.unwrap()
        };
        // No comparison, arithmetic, method or arrow site.
        let siteless = "export function f(a: boolean, b: boolean) {\n  if (a && b) {\n    return 'both';\n  }\n  const o = a ? { x: 1 } : null;\n  return o?.x;\n}\n";
        let (on, off) = (instrumented(true, siteless), instrumented(false, siteless));
        // But for the end of the module's top level, marked for the reads
        // of module-level values (`js_value_reads`).
        assert_eq!(on.code, format!("{}__scF7.loaded();\n", off.code));
        assert!(!on.mutants.is_empty());
        assert!(off.mutants.is_empty());
        // A file with only arithmetic imports its helper alone, and no other
        // name changes.
        let arithmetic = "export function f(a: boolean, n: number) {\n  if (a) {\n    return n * 2;\n  }\n  return n;\n}\n";
        let (on, off) = (
            instrumented(true, arithmetic),
            instrumented(false, arithmetic),
        );
        for absent in ["CompareV2", "AssignV2", "MethodV2", "ValueV2"] {
            assert!(!on.code.contains(absent), "{absent}:\n{}", on.code);
        }
        // Every generated name, which begins with `_`.
        let generated = |code: &str| {
            code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .filter(|word| word.starts_with('_'))
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>()
        };
        let (with, without) = (generated(&on.code), generated(&off.code));
        let added = with.difference(&without).collect::<Vec<_>>();
        assert!(
            matches!(added.as_slice(), [helper] if helper.starts_with("__supercovArithV2")),
            "{added:?}:\n{}",
            on.code
        );
        assert!(without.is_subset(&with), "{}", on.code);
        assert!(
            on.code
                .contains("(\"src/sites.ts:3:12-3:17#arith\", n, 2, 2)"),
            "{}",
            on.code
        );
    }

    #[test]
    fn relational_comparisons_record_their_operands_relation() {
        // The probes are placed in a run that lists its mutants.
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = "export function f(a: number, b: number, d: Date) {\n  const late = a <= b;\n  if (a > 0 && b >= a) return late;\n  return d < new Date();\n}\n";
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(false)));
        let plain = instrument_candidate(source, "src/compare.ts").unwrap();
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        assert!(
            !plain.code.contains("CompareV2"),
            "off with SUPERCOV_MUTANTS=0:\n{}",
            plain.code
        );
        let probed = instrument_candidate(source, "src/compare.ts").unwrap();
        for expected in [
            "\"src/compare.ts:2:16\", a, b, 1)",
            "\"src/compare.ts:3:7\", a, 0, 2)",
            "\"src/compare.ts:3:16\", b, a, 3)",
            "\"src/compare.ts:4:10\", d, new Date(), 0)",
        ] {
            assert!(
                probed.code.contains(expected),
                "missing {expected}:\n{}",
                probed.code
            );
        }
        // Equalities: recorded where their value is only a value, left as
        // written where TypeScript narrows through them.
        let source = "export function g(x: string | null, s: { status: string }, n: number) {\n  const o = { main: s.status === 'a', both: x !== null && x.length > n };\n  if (x === null) return [s.status !== 'b'];\n  const named = x === 'y';\n  return x === 'z';\n}\nexport const h = (s: { status: string }) => s.status === 'active';\n";
        let equalities = instrument_candidate(source, "src/equal.ts").unwrap().code;
        for expected in [
            "\"src/equal.ts:2:21\", s.status === \"a\", 0, 4)",
            "\"src/equal.ts:3:27\", s.status !== \"b\", 0, 4)",
        ] {
            assert!(
                equalities.contains(expected),
                "missing {expected}:\n{equalities}"
            );
        }
        for untouched in [
            "src/equal.ts:2:45",
            "src/equal.ts:3:7",
            "src/equal.ts:4:17",
            "src/equal.ts:5:10",
            // returned, over a property TypeScript narrows its object by
            "src/equal.ts:7:45",
        ] {
            assert!(
                !equalities.contains(untouched),
                "{untouched} must stay as written:\n{equalities}"
            );
        }
        // The manifest still names each condition by its source text.
        let output = probed;
        assert!(
            output
                .decisions
                .iter()
                .any(|d| d.conditions.iter().any(|c| c == "a > 0")),
            "{:?}",
            output.decisions
        );
    }

    /// Which some/every callbacks the method probe may run again: each
    /// excluded form on its own is impure.
    #[test]
    fn a_pure_callback_reads_only_its_parameters() {
        let pure = |text: &str| {
            let allocator = Allocator::default();
            let expression = Parser::new(&allocator, text, SourceType::tsx())
                .parse_expression()
                .unwrap();
            matches!(&expression, Expression::ArrowFunctionExpression(arrow) if pure_callback(arrow))
        };
        for text in [
            "(c) => c.enabled",
            "(c: { a: boolean }) => c.a",
            "(c) => !c.a",
            "(c) => c?.a?.b",
            "(c) => c[\"a-b\"] && c[0]",
            "(c) => typeof c.a === \"string\"",
            "(c, i) => i < 3 || c.a == null",
            "(c) => c.a ?? false",
            "(c) => (c.a ? c.b : c.c !== 1n)",
            "(c) => (c.a as boolean)",
            "(c) => c!.a",
            "(c) => c.a >= 2",
            // names from around it, and templates of pure parts
            "(item) => item.id === selectedId",
            "(c) => c.id === `detected-${key}`",
            "(c) => `${c.a}` === outer.b",
            // no parameter; a type check; optional reads by a literal key
            "() => true",
            "(c) => (c.a satisfies boolean)",
            "(c) => c?.[\"a\"]",
            "(c) => c?.[0]",
            "(c) => c?.a!",
        ] {
            assert!(pure(text), "{text} is pure");
        }
        for text in [
            "function (c) { return c.a; }",
            "async (c) => c.a",
            "(c) => { return c.a; }",
            "(c) => c.a()",
            "(c) => isOk(c)",
            "(c) => new Set(c.a)",
            "(c) => (c.a = true)",
            "(c) => c.n++",
            "(c) => delete c.a",
            "(c) => [...c.a]",
            "(c) => `${label(c)}`",
            "(c) => tag`x`",
            "(c) => this.a",
            "(c) => arguments.length",
            "(c) => eval",
            "(c) => c[key]",
            "(c) => -c.a",
            "(c) => c.a + 1",
            "(c) => c instanceof Date",
            "({ a }) => a",
            "(c = {}) => c.a",
            "(...cs) => cs.length",
            "(c) => /a/.test",
            "(c) => c?.[key]",
            "(c) => c.f()?.[0]",
            "(c) => (f() ? 1 : 2)",
            "(c) => (c.a ? f() : 2)",
            "(c) => (c.a ? 1 : f())",
            "(c) => !f()",
            "(c) => c.a === f()",
        ] {
            assert!(!pure(text), "{text} is not pure");
        }
    }

    /// A method call in return position is probed unless its callback is or
    /// may be a type predicate `every` narrows its receiver by; one that ends
    /// an optional chain on a name is probed behind the chain's test.
    #[test]
    fn method_probes_reach_returns_and_optional_chains() {
        // The probes are placed in a run that lists its mutants.
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = concat!(
            "export function f(parts: string[], re: RegExp, state: { list: { ok: boolean }[] } | null, sites?: string[]) {\n",
            "  const a = state?.list.some((s) => s.ok);\n",
            "  const b = sites?.some((site) => site === 'x');\n",
            "  const c = state?.list.some((s) => s.ok).valueOf();\n",
            "  const d = load()?.some((x) => x);\n",
            "  void [a, b, c, d];\n",
            "  return parts.every((part) => re.test(part));\n",
            "}\n",
            "export function strings(xs: unknown[]) { return xs.every((x) => typeof x === 'string'); }\n",
            "export function named(xs: unknown[]) { return xs.every(isString); }\n",
            "export function declared(xs: unknown[]) { return xs.every((x): x is Date => x instanceof Date); }\n",
            "export function plain(xs: number[]) { return xs.every((x) => x > 1); }\n",
            "export function any(xs: number[]) { return xs.some((x) => x > 1); }\n",
            "declare function load(): boolean[] | undefined;\n",
            "declare function isString(value: unknown): value is string;\n",
        );
        let probed = instrument_candidate(source, "src/returns.ts").unwrap().code;
        let method_on = |line: usize| {
            probed.split('"').any(|part| {
                part.starts_with(&format!("src/returns.ts:{line}:")) && part.ends_with("#method")
            })
        };
        for line in [2, 3, 7, 12, 13] {
            assert!(method_on(line), "no method probe on line {line}:\n{probed}");
        }
        // 4: the chain goes on past the call. 5: its base is a call, which
        // reading again would run again. 9-11: a callback that is, or may
        // be, a type predicate.
        for line in [4, 5, 9, 10, 11] {
            assert!(
                !method_on(line),
                "line {line} must stay as written:\n{probed}"
            );
        }
        for expected in [
            "state === void 0 ? void 0 : __supercov",
            ", state.list, \"some\"",
            "sites === void 0 ? void 0 : __supercov",
            ", sites, \"some\"",
            ", parts, \"every\"",
        ] {
            assert!(probed.contains(expected), "missing {expected}:\n{probed}");
        }
    }

    #[test]
    fn infection_probes_wrap_strykers_sites() {
        // The probes are placed in a run that lists its mutants.
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = concat!(
            "export function f(a: number, b: number, xs: { id?: string; ok: boolean }[], s: string) {\n",
            "  let total = a * 1000 + b;\n",
            "  total += b;\n",
            "  const label = 'n' + a;\n",
            "  const ids = xs.map((x) => x.id);\n",
            "  const any = xs.some((x) => x.ok) && /^n[0-9]+$/.test(label);\n",
            "  const kept = xs?.filter((x) => x.ok);\n",
            "  return [total, ids, any, kept, s.trim(), Math.min(a, b), xs.filter((x) => x.ok === true)];\n",
            "}\n",
            "enum E { A = 1 + 2 }\n",
            "export const sum = (n: number) => n + 1;\n",
        );
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(false)));
        let plain = instrument_candidate(source, "src/infection.ts").unwrap();
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        for helper in ["ArithV2", "AssignV2", "MethodV2", "ValueV2"] {
            assert!(
                !plain.code.contains(helper),
                "off with SUPERCOV_MUTANTS=0:\n{}",
                plain.code
            );
        }
        let probed = instrument_candidate(source, "src/infection.ts")
            .unwrap()
            .code;
        // A regular expression and its `test` are no mutant's: as written.
        assert!(probed.contains("/^n[0-9]+$/.test(label)"), "{probed}");
        for expected in [
            // arithmetic, inner and outer; a bare name's compound assignment
            "(\"src/infection.ts:2:15-2:23#arith\", a, 1e3, 2)",
            "(\"src/infection.ts:2:15-2:27#arith\", __supercovArithV2",
            "(\"src/infection.ts:3:3-3:13#assign\", total, b, 0)",
            "(\"src/infection.ts:11:35-11:40#arith\", n, 1, 0)",
            // an arrow whose value is only a value; a predicate's is read by its method
            "(\"src/infection.ts:5:22-5:33#arrow\", x.id)",
            // an optional chain's call, probed only where the chain reaches it
            "xs === void 0 ? void 0 : __supercov",
            // a pure callback goes along as written, without the program's probes
            "(\"src/infection.ts:6:15-6:35#method\", xs, \"some\", \"src/infection.ts:6:23-6:34#arrow\", (x) => x.ok).some(",
            "(\"src/infection.ts:8:60-8:91#method\", xs, \"filter\", \"src/infection.ts:8:70-8:90#arrow\").filter(",
            // built-in receivers
            "(\"src/infection.ts:8:34-8:42#method\", s, \"trim\").trim()",
            "(\"src/infection.ts:8:44-8:58#method\", Math, \"min\").min(a, b)",
        ] {
            assert!(probed.contains(expected), "missing {expected}:\n{probed}");
        }
        for (helper, kind) in [
            ("ArithV2", "arith"),
            ("AssignV2", "assign"),
            ("MethodV2", "method"),
            ("ValueV2", "arrow\", x.id"),
        ] {
            let call = probed
                .split(&format!("#{kind}"))
                .next()
                .and_then(|before| before.rsplit("__supercov").next())
                .unwrap_or_default();
            assert!(
                call.starts_with(helper),
                "{kind} is not {helper}'s:\n{probed}"
            );
        }
        for untouched in [
            // concatenation with a literal, as Stryker leaves it
            "src/infection.ts:4:",
            // a predicate's arrow, whose inferred type predicate must stay
            "(\"src/infection.ts:6:23-6:34#arrow\", x.ok)",
            // an enum member's constant initializer
            "src/infection.ts:10:",
        ] {
            assert!(
                !probed.contains(untouched),
                "{untouched} must stay as written:\n{probed}"
            );
        }
    }

    #[test]
    fn a_constant_keeps_its_tree_and_a_named_chain_its_name() {
        let shaped = value_shape(
            concat!(
                "export function text(value: string | number) {\n",
                "  const isText = typeof value === 'string' && value.length > 0;\n",
                "  if (isText) return value;\n",
                "  return null;\n",
                "}\n",
                "export const both = text(1) ?? text('a');\n",
                "export class Owner {\n",
                "  pet?: { name: string };\n",
                "  named(other?: Owner) { return [other?.pet, this?.pet, this.pet?.name]; }\n",
                "}\n",
            ),
            "src/alias.ts",
        );
        for expected in [
            // TypeScript narrows through a constant only when the condition
            // is its initializer: the value is recorded by the statement
            // after, from the constant.
            "const isText = (s1 = 0, typeof value === \"string\") && (s1 = 1, value.length > 0);\n\tEND2(9, isText, s1);\n",
            "export const both = (s0 = 0, text(1)) ?? (s0 = 1, text(\"a\"));\nEND2(13, both, s0);\n",
            // A name and `this` are read again after the call that records
            // them, so the chain narrows them.
            ", other)?.pet",
            ", this)?.pet",
        ] {
            assert!(shaped.contains(expected), "{expected}\n{shaped}");
        }
        // A member may run a getter: it is read once, through the call.
        assert!(shaped.contains(", this.pet)?.name"), "{shaped}");
        assert!(!shaped.contains(", this.pet), this.pet)"), "{shaped}");
    }

    #[test]
    fn a_value_tree_keeps_its_leaves_the_programs_own_expressions() {
        // With a call around each leaf, `user.name` was read from a `user`
        // nothing had narrowed: `any`, when a member of its type has no
        // `name`, for everything that reads the value. A leaf is the last
        // operand of a comma now, and the call goes around the tree.
        let shaped = value_shape(
            concat!(
                "export function name(user: { name: string } | false) {\n",
                "  return user && user.name;\n",
                "}\n",
                "export function ok(total: number, name: string) {\n",
                "  return (total > 0 && name !== 'x') || !!name;\n",
                "}\n",
                "export function decided(total: number, name: string, force: boolean) {\n",
                "  return (total > 0 && name !== 'x') || force;\n",
                "}\n",
                "export function pick(a: number | null, b: number | null, c: number) {\n",
                "  return a ?? b ?? c;\n",
                "}\n",
                "export function held(list: string[] | null, fallback = list || []) {\n",
                "  return fallback;\n",
                "}\n",
            ),
            "src/values.ts",
        );
        for expected in [
            "let s0: any;\n",
            "return END2(12, (s0 = 0, user) && (s0 = 1, user.name), s0);",
            // More than two leaves: the tree's own operators stay between
            // them, so a coverage tool the tests run reads one branch, and
            // what `total > 0` or `name !== 'x'` decided is recorded where
            // evaluation went on to `!!name`, by which of them it left:
            // the runtime looks that up, because a choice written out here
            // would be a branch of this line to that tool. The compound left
            // operand is a decision too: its conditions are recorded in the
            // leaves and its outcome after the tree, from their values with
            // `&`, so the tree stays one tree and narrows as written.
            "(s1 = 0, _scF29 = 1, _scV31 = 0, _scV30 = total > 0) && (s1 = 1, _scF29 += 3, _scV31 = name !== \"x\") || (NEXT(0, s1, 2), s1 = 2, !!name), s1)",
            // The outcome is passed as 0 or 1, which the file's end reads as
            // false or true.
            "+!!_scV30 & +!!_scV31), _scR32;",
            "|| (NEXT(1, s2, 2), s2 = 2, force), s2)",
            // Only `b` can come before `c`: a first `??` that kept `a` ends
            // the second.
            "return END(2, (s3 = 0, a) ?? (s3 = 1, b) ?? (HIT(34), s3 = 2, c), s3);",
            // A parameter list cannot see a frame its function's body
            // declares: the leaves keep their calls there.
            "SHORT(40, list, 0) || RIGHT(40, [])",
        ] {
            assert!(shaped.contains(expected), "{expected}\n{shaped}");
        }
        // `y` decides two selections on its way up: both points are hit
        // where evaluation goes on to `z`.
        let deep = value_shape(
            "export function two(a: number, b: number) {\n  return a && b;\n}\nexport function deep(w: number, x: number, y: number, z: number) {\n  return (w && (x && y)) && z;\n}\n",
            "src/deep.ts",
        );
        assert!(deep.contains("&& (HIT(19), HIT(15), s1 = 3, z)"), "{deep}");
    }

    #[test]
    fn logical_assignments_keep_their_operator_and_record_through_v2_points() {
        let source = "export function fill(o, key) { o.name ||= 'anon'; o[key()] ??= 0; let named; named &&= function () {}; return o; }";
        for file in ["app/fill.js", "app/fill.ts"] {
            let output = instrument_candidate(source, file).unwrap();
            let runtime = output.runtime.expect("candidate runtime binding");
            // No frame per evaluation: the target is written by the program's
            // own operator, once.
            assert!(!output.code.contains("SelectionFrame"), "{}", output.code);
            assert!(output.code.contains("||= "), "{}", output.code);
            assert!(output.code.contains("??= "), "{}", output.code);
            assert!(output.code.contains("&&= "), "{}", output.code);
            assert_eq!(
                output
                    .code
                    .matches(&format!("{}(", runtime.select_assign_end_v2))
                    .count(),
                3
            );
            assert_eq!(
                output
                    .code
                    .matches(&format!("{}(", runtime.select_named_right_v2))
                    .count(),
                1
            );
            let allocator = Allocator::default();
            let reparsed = Parser::new(
                &allocator,
                &output.code,
                SourceType::from_path(file).unwrap(),
            )
            .parse();
            assert!(reparsed.errors.is_empty(), "{:?}", reparsed.errors);
        }
    }

    #[test]
    fn allocates_runtime_and_scratch_names_away_from_user_bindings() {
        let source = "const __supercovMcdcEndV2 = 1, _scF1 = 2;\nif (a && b) work();";
        let output = instrument_candidate(source, "app/collisions.js").unwrap();
        let runtime = output.runtime.expect("candidate runtime binding");
        assert_ne!(runtime.mcdc_end_v2, "__supercovMcdcEndV2");
        assert!(!output.code.contains("let _scF1,"));
    }

    #[test]
    fn instruments_wider_decisions_with_the_exact_v1_fallback() {
        let predicate = (0..33)
            .map(|index| format!("c{index}"))
            .collect::<Vec<_>>()
            .join(" && ");
        let source = format!("if ({predicate}) work();");
        let output = instrument_candidate(&source, "app/wide.js").unwrap();
        assert_eq!(output.decisions[0].conditions.len(), 33);
        let runtime = output.runtime.expect("candidate runtime binding");
        assert!(!output.code.contains(&format!("{}(", runtime.mcdc_end_v2)));
        assert!(output.code.contains(&format!("{}(", runtime.mcdc_begin)));
        assert!(
            output
                .code
                .contains(&format!("{}(", runtime.mcdc_condition))
        );
        assert!(output.code.contains(&format!("{}(", runtime.mcdc_end)));
    }

    /// A server's request, upgrade and connection callbacks run in the
    /// request's phase; a spread or a missing callback is left as written.
    #[test]
    fn server_callbacks_run_in_the_request_phase_however_they_are_passed() {
        let source = "import http from 'node:http';\nconst handlers = [() => {}];\nconst server = http.createServer({}, function (req, res) { res.end('a'); });\nserver.on('request', ...handlers);\nserver.on('request');\nserver.on('connection', (socket) => socket.setNoDelay());\nserver.once('upgrade', onUpgrade);\nserver.on('close', () => {});\nfunction onUpgrade() {}\n";
        let output = instrument_candidate(source, "src/server.mjs").unwrap();
        let runtime = output.runtime.as_ref().expect("runtime binding");
        let phase = &runtime.with_request_phase;
        let line = |start: &str| {
            output
                .code
                .lines()
                .find(|line| line.starts_with(start))
                .unwrap_or_else(|| panic!("no {start} in\n{}", output.code))
                .to_owned()
        };
        assert!(line("const server").contains(&format!("{{}}, {phase}(function(req, res)")));
        assert_eq!(
            line("server.on(\"request\", ..."),
            "server.on(\"request\", ...handlers);"
        );
        assert_eq!(line("server.on(\"request\")"), "server.on(\"request\");");
        assert!(line("server.on(\"connection\"").contains(&format!("{phase}((socket)")));
        // A connection callback is told it is one.
        assert_eq!(
            output.code.matches("\"connection\")").count(),
            1,
            "{}",
            output.code
        );
        assert_eq!(
            line("server.once"),
            format!("server.once(\"upgrade\", {phase}(onUpgrade));")
        );
        assert!(!line("server.on(\"close\"").contains(phase.as_str()));
    }

    #[test]
    fn leaves_look_alike_route_exports_alone() {
        for (file, source) in [
            // Not under `app/`.
            (
                "lib/route.ts",
                "export function GET(request) { return request.url; }",
            ),
            // Under `app/`, but not a route module or not a method name.
            (
                "app/api/items/handler.ts",
                "export function GET(request) { return request.url; }",
            ),
            (
                "app/route.ts",
                "export function helper(request) { return request.url; }",
            ),
            // One framework's handler name in the other's route module.
            (
                "app/api/items/route.ts",
                "export function loader(request) { return request.url; }",
            ),
            (
                "app/routes/items.tsx",
                "export function GET(request) { return request.url; }",
            ),
        ] {
            let output = instrument_candidate(source, file).unwrap();
            assert!(
                !output.code.contains("withRequestPhase"),
                "{file}: {}",
                output.code
            );
        }
    }

    #[test]
    fn wraps_framework_request_exports_without_changing_the_public_api() {
        for (file, source, export_prefix) in [
            (
                "app/routes/example.ts",
                "export const loader = async ({ request }) => request.url;",
                "export const loader = ",
            ),
            (
                "app/routes/example.ts",
                "export async function action({ request }) { return request.method; }",
                "export const action = ",
            ),
            (
                "app/api/items/route.ts",
                "export function GET(request) { return Response.json({ url: request.url }); }",
                "export const GET = ",
            ),
            // The root route handler serves `/`.
            (
                "app/route.ts",
                "export function GET(request) { return Response.json({ url: request.url }); }",
                "export const GET = ",
            ),
            (
                "src/app/api/items/route.ts",
                "export async function POST(request) { return Response.json(await request.json()); }",
                "export const POST = ",
            ),
            (
                "app/routes/example.ts",
                "export { generateAction as action } from './generateAction';",
                "export const action = ",
            ),
            (
                "app/entry.server.tsx",
                "export default async function handleRequest(request) { return request.url; }",
                "export default ",
            ),
        ] {
            let output = instrument_candidate(source, file).unwrap();
            let runtime = output.runtime.as_ref().expect("runtime binding");
            assert!(
                output
                    .code
                    .contains(&format!("{export_prefix}{}(", runtime.with_request_phase)),
                "{file}: {}",
                output.code
            );
            assert!(
                output.code.contains(&format!(
                    "withRequestPhase as {}",
                    runtime.with_request_phase
                )),
                "{file}: {}",
                output.code
            );
            let allocator = Allocator::default();
            let reparsed = Parser::new(
                &allocator,
                &output.code,
                SourceType::from_path(file).unwrap(),
            )
            .parse();
            assert!(reparsed.errors.is_empty(), "{file}: {:?}", reparsed.errors);
        }
    }

    #[test]
    fn parse_failures_are_explicit_and_never_claim_completeness() {
        assert!(matches!(
            analyze_candidate("if (", "broken.js"),
            Err(CandidateError::Parse(errors)) if !errors.is_empty()
        ));
        assert!(matches!(
            analyze_candidate("let value = 1", "unknown.extension"),
            Err(CandidateError::UnknownSourceType(_))
        ));
    }

    /// What a classic script prints with `script` run after it, as written
    /// and as instrumented, which must be the same.
    fn printed_alike(source: &str, script: &str) -> String {
        // The copy as written is what runs.
        let instrumented = super::instrument_direct_candidate(source, "public/a.js").unwrap();
        let runtime = include_str!("../runtime-assets/javascript/runtime.mjs");
        let runtime = &runtime[..runtime.rfind("\nexport {").unwrap()];
        let run = |code: &str| {
            let program = format!(
                "const vm = require('node:vm'); const out = []; const ctx = vm.createContext({{ setTimeout, clearTimeout, queueMicrotask, console, print: (value) => out.push(String(value)) }});\
                 vm.runInContext({}, ctx); vm.runInContext({}, ctx); process.stdout.write(out.join('\\n'));",
                serde_json::to_string(runtime).unwrap(),
                serde_json::to_string(&format!("{code}\n{script}")).unwrap(),
            );
            let mut node = std::process::Command::new("node")
                .arg("-")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("Node.js for the JavaScript regression");
            std::io::Write::write_all(&mut node.stdin.take().unwrap(), program.as_bytes()).unwrap();
            let result = node.wait_with_output().unwrap();
            assert!(
                result.status.success(),
                "{}\n{code}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8(result.stdout).unwrap()
        };
        let written = run(source);
        assert_eq!(run(&instrumented.code), written, "{}", instrumented.code);
        written
    }

    #[test]
    fn a_nested_position_scope_leaves_the_outer_ones_index() {
        let outer = PositionScope::enter();
        {
            let _inner = PositionScope::enter();
            line_and_utf16_column("a\nb", 2);
        }
        assert!(POSITIONS.with(|positions| positions.borrow().is_some()));
        drop(outer);
        assert!(POSITIONS.with(|positions| positions.borrow().is_none()));
    }

    #[test]
    fn an_index_describes_only_the_text_it_was_built_for() {
        let _positions = PositionScope::enter();
        let mut text = String::from("ab\ncd\nef");
        // A prefix starts where the text does.
        assert_eq!(line_and_utf16_column(&text, 4), (2, 2));
        assert_eq!(line_and_utf16_column(&text[..5], 4), (2, 2));
        // The same buffer with other text: same address, same length.
        text.replace_range(.., "abcd\nef\n");
        assert_eq!(line_and_utf16_column(&text, 4), (1, 5));
    }

    #[test]
    fn a_generated_name_is_never_one_taken_before() {
        let mut names = CandidateNames::new("const plain = 1;");
        assert_eq!(names.allocate("_p1"), "_p1");
        // `_p` with the first suffix is `_p1`, already given out.
        assert_eq!(names.allocate("_p"), "_p2");
        // A name the source has is taken, underscored or not.
        assert_eq!(names.allocate("plain"), "plain3");
    }

    #[test]
    fn capability_imports_wrap_only_imported_roots_in_a_test_file() {
        let wrap = |source: &str, file: &str| {
            instrument_node_assertion_phases_with_runtime_hooks(
                source,
                file,
                &[],
                Some("../.supercov/launchSupervisor.mjs"),
            )
            .unwrap()
        };
        let source = concat!(
            "import { readFileSync } from 'node:fs';\n",
            "import { launch, unrelated } from './sdk.mjs';\n",
            "import { other } from './other.mjs';\n",
            "launch({ hostPath: process.cwd(), guestPath: '/workspace' });\n",
        );
        let output = wrap(source, "tests/runner.mjs");
        assert_eq!(output.capability_imports, 1);
        assert!(output.code.contains("__supercovRawlaunch"));
        assert!(!output.code.contains("__supercovRawunrelated"));
        assert!(!output.code.contains("__supercovRawother"));
        assert!(!output.code.contains("__supercovRawreadFileSync"));
        // A launcher the file declares itself is not an import to wrap.
        let local = "function launch(options) {}\nlaunch({ hostPath: 1, guestPath: 2 });\n";
        let output = wrap(local, "tests/runner.mjs");
        assert_eq!(
            (output.capability_imports, output.code.as_str()),
            (0, local)
        );
        // A CommonJS file has no imports to wrap.
        let output = wrap(source, "tests/runner.cjs");
        assert_eq!(output.capability_imports, 0);
        // A mapping no call is given selects nothing.
        let unused = "import { launch } from './sdk.mjs';\nexport const options = { hostPath: 1, guestPath: 2 };\n";
        assert_eq!(wrap(unused, "tests/runner.mjs").capability_imports, 0);
    }

    #[test]
    fn capability_imports_wrap_only_imported_roots_in_a_source_file() {
        let wrap = |source: &str| {
            instrument_with_import_policy(source, "src/run.mjs", "./capability.mjs", false)
                .unwrap()
                .code
        };
        let code = wrap(concat!(
            "import { launch } from './sdk.mjs';\n",
            "import { other } from './other.mjs';\n",
            "launch({ hostPath: process.cwd(), guestPath: '/workspace' }, other);\n",
        ));
        assert!(code.contains("__supercovRawlaunch"), "{code}");
        assert!(!code.contains("__supercovRawother"), "{code}");
        let code = wrap("function launch(options) {}\nlaunch({ hostPath: 1, guestPath: 2 });\n");
        assert!(!code.contains("wrapImportedCapability"), "{code}");
    }

    #[test]
    fn a_declaration_with_nothing_to_map_selects_no_capability() {
        // A declarator with no initializer, or one that destructures, names
        // no mapping variable; the call beside it still selects its root.
        let code = instrument_with_import_policy(
            concat!(
                "import { launch } from './sdk.mjs';\n",
                "let pending;\n",
                "const { cwd } = process;\n",
                "launch({ hostPath: cwd(), guestPath: '/workspace' }, pending);\n",
            ),
            "src/run.mjs",
            "./capability.mjs",
            false,
        )
        .unwrap()
        .code;
        assert!(code.contains("__supercovRawlaunch"), "{code}");
    }

    #[test]
    fn a_mutant_probe_leaves_the_arrow_a_parameter_default_is_measured_in() {
        // A parameter default's compound decision is evaluated in an arrow
        // the instrumenter adds to declare its temporaries. That arrow is no
        // site of the source, and the mutant probes pass over it.
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let output = instrument_candidate(
            "export function pick(n, tag = n > 5 && n < 9 ? 'high' : 'low') {\n  return [n].map((x) => x + tag);\n}\n",
            "src/defaults.mjs",
        )
        .unwrap();
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        assert!(output.code.contains("(() => {"), "{}", output.code);
    }

    #[test]
    fn a_mount_call_without_both_sides_of_a_mount_selects_nothing() {
        let source = concat!(
            "import { GenericContainer } from 'testcontainers';\n",
            "import { helper } from './helper.mjs';\n",
            "const target = '/workspace';\n",
            "new GenericContainer('node').withBindMounts(paths);\n",
            "helper.withMounts([{ source: '.' }]);\n",
            "(await import('./sdk.mjs')).launch({ hostPath: 1, guestPath: target });\n",
        );
        let output = instrument_node_assertion_phases_with_runtime_hooks(
            source,
            "tests/runner.mjs",
            &[],
            Some("../.supercov/launchSupervisor.mjs"),
        )
        .unwrap();
        assert_eq!(output.capability_imports, 0);
        assert_eq!(output.code, source);
    }

    #[test]
    fn a_stylex_call_that_is_not_a_macro_is_measured() {
        // `props` runs in the browser; only `create` and its kind are
        // compiled away.
        let source = "import * as stylex from '@stylexjs/stylex';\nexport const view = (dark) => stylex.props(() => dark);\n";
        let output = instrument_direct_candidate(source, "src/view.js").unwrap();
        assert_eq!(
            output
                .points
                .iter()
                .filter(|point| point.kind == "function")
                .count(),
            2,
            "{:?}",
            output.points
        );
    }

    #[test]
    fn a_function_compared_or_added_to_text_keeps_its_source() {
        let source = concat!(
            "print('' + function f() { return 1; });\n",
            "print(function g() { return 2; } < 'z');\n",
            "print('a' >= function k() { return 4; });\n",
            "print('' + (function h() { return 3; }, 0));\n",
        );
        let printed = printed_alike(source, "");
        assert_eq!(printed, "function f() { return 1; }\ntrue\nfalse\n0");
        let output = super::instrument_direct_candidate(source, "public/a.js").unwrap();
        for text in ["function g() { return 2; }", "function k() { return 4; }"] {
            assert!(output.code.contains(text), "{text}\n{}", output.code);
        }
        // A function only passed through a sequence is not read as text.
        assert!(!output.code.contains("function h() { return 3; }"));
    }

    #[test]
    fn a_function_whose_source_is_read_records_no_branch_inside_it() {
        let source = concat!(
            "function shown(items) {\n",
            "  try { items.check(); } catch { return 0; }\n",
            "  for (const item of items) { print(item); }\n",
            "  class Local {}\n",
            "  return new Local();\n",
            "}\n",
            "print(String(shown).length > 0);\n",
        );
        printed_alike(source, "");
        let output = instrument_direct_candidate(source, "public/a.js").unwrap();
        assert!(output.branches.is_empty(), "{:?}", output.branches);
        assert!(
            !output
                .points
                .iter()
                .any(|point| point.source.contains("class Local")),
            "{:?}",
            output.points
        );
    }

    /// A TypeScript non-null assertion inside an optional chain is a link
    /// of it: `o?.a!?.b` is two optional links, as `o?.a?.b` is.
    #[test]
    fn a_non_null_assertion_is_a_link_of_an_optional_chain() {
        let output = instrument_direct_candidate(
            "export function f(o?: { a?: { b: number } }) {\n  return [o?.a!?.b, o!?.a, (o?.a)!.b];\n}\n",
            "src/a.ts",
        )
        .unwrap();
        assert_eq!(
            output
                .branches
                .iter()
                .filter(|branch| branch.kind == "optional-chain")
                .count(),
            4,
            "{:?}",
            output.branches
        );
    }

    #[test]
    fn an_ambient_class_is_no_statement() {
        let output = instrument_direct_candidate(
            "declare class Shape {}\nexport class Real {}\n",
            "src/a.ts",
        )
        .unwrap();
        assert!(
            !output
                .points
                .iter()
                .any(|point| point.source.contains("Shape"))
        );
        assert!(
            output
                .points
                .iter()
                .any(|point| point.source.contains("class Real"))
        );
    }

    #[test]
    fn a_decision_too_wide_to_encode_still_decides_the_same() {
        // Thirty-four conditions, past the 32 the encoding holds: the
        // decision keeps the call-based form. Among them a logical
        // assignment, a nested `!`, a `!` and a `+` of one operand, and a
        // `??`, each one condition.
        let mut conditions = (0..28)
            .map(|index| format!("v[{index}]"))
            .collect::<Vec<_>>();
        conditions.push("(v[28] ||= false)".into());
        conditions.push("!v[29]".into());
        conditions.push("!(v[30] && v[31])".into());
        conditions.push("+v[32]".into());
        conditions.push("(v[33] ?? true)".into());
        let wide = conditions.join(" && ");
        let source = format!(
            "function wide(v) {{ if ({wide}) return 'all'; return 'not'; }}\nfunction later(v, seen = ({wide}) ? 1 : 0) {{ return seen; }}\nfunction value(v) {{ return {wide}; }}\n"
        );
        let printed = printed_alike(
            &source,
            "const all = Array(34).fill(true); all[29] = false; all[30] = false; all[32] = 1; print(wide(all)); print(later(all)); print(value(all)); all[5] = false; print(wide(all)); print(later(all)); print(value(all));",
        );
        assert_eq!(printed, "all\n1\ntrue\nnot\n0\nfalse");
        let output = instrument_direct_candidate(&source, "public/a.js").unwrap();
        assert!(
            output
                .decisions
                .iter()
                .any(|decision| decision.conditions.len() == 34),
            "{:?}",
            output.decisions
        );
    }

    #[test]
    fn a_decision_in_a_default_value_decides_the_same() {
        // A parameter's default has no function body to declare a frame in:
        // the decision carries its own. Its `??` is one condition.
        // So does a decision used as a value, and one whose outcome the
        // syntax fixes is no decision.
        let source = concat!(
            "function pick(a, b, c, d, chosen = (a && (b ?? c)) || !d ? 'yes' : 'no') { return chosen; }\n",
            "function kept(a, b, c, chosen = (a && b) || c) { return chosen; }\n",
            "function fixed(a, c, chosen = (a && false) || c) { return chosen; }\n",
        );
        let printed = printed_alike(
            source,
            "print(pick(1, null, 0, 1)); print(pick(1, 2, 0, 1)); print(pick(0, 0, 0, 0)); print(kept(1, 2, 3)); print(kept(0, 2, 3)); print(fixed(1, 5));",
        );
        assert_eq!(printed, "no\nyes\nyes\n2\n3\n5");
        let output = instrument_direct_candidate(source, "public/a.js").unwrap();
        assert!(
            !output
                .decisions
                .iter()
                .any(|decision| decision.source.contains("false")),
            "{:?}",
            output.decisions
        );
    }

    #[test]
    fn a_rest_pattern_with_a_default_inside_is_measured() {
        let source = "function first(list) { const [...[a = 1]] = list; const { ...rest } = { list }; return a + rest.list.length; }\n";
        let printed = printed_alike(source, "print(first([])); print(first([2]));");
        assert_eq!(printed, "1\n3");
        let output = instrument_direct_candidate(source, "public/a.js").unwrap();
        assert!(
            output
                .branches
                .iter()
                .any(|branch| branch.source.contains("a = 1")),
            "{:?}",
            output.branches
        );
        // An object's rest is only ever a name.
        assert!(analyze_candidate("const { ...{ a = 1 } } = x;", "a.js").is_err());
    }

    #[test]
    fn a_required_assert_is_known_only_by_what_require_returns() {
        let source = concat!(
            "const helper = { strict: { equal() {} } };\n",
            "const loose = helper.strict;\n",
            "const strict = require('node:assert/strict').strict;\n",
            "const vitest = require('vitest');\n",
            "const { expect = null } = require('vitest');\n",
            "loose.equal(1, 1);\n",
            "strict.equal(value(), 1);\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/value.test.cjs").unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
        assert!(output.code.contains("node:assert/strict.equal"));
    }

    #[test]
    fn a_global_expect_is_the_one_named_expect() {
        let source = concat!(
            "test('adds', () => {\n",
            "  expect(add(1, 1)).toBe(2);\n",
            "  want(add(1, 1)).toBe(2);\n",
            "});\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/add.test.js").unwrap();
        assert_eq!(output.assertions, 1, "{}", output.code);
    }

    #[test]
    fn a_matcher_called_through_an_optional_member_is_no_assertion() {
        // It may short-circuit before any matcher runs, and a passed
        // occurrence is never made up.
        let source = concat!(
            "import { expect } from 'vitest';\n",
            "expect(add(1, 1))?.['toBe'](2);\n",
        );
        let output = instrument_node_assertion_phases(source, "tests/add.test.js").unwrap();
        assert_eq!((output.assertions, output.code.as_str()), (0, source));
    }

    #[test]
    fn a_typescript_script_declares_the_runtime_it_asserts_with() {
        let source = "const assert = require('node:assert');\nassert.ok(value());\n";
        let output = instrument_node_assertion_phases(source, "tests/value.test.cts").unwrap();
        assert_eq!(output.assertions, 1);
        assert!(analyze_candidate(&output.code, "tests/value.test.cts").is_ok());
    }

    #[test]
    fn import_elision_is_typescripts_alone() {
        let erased = |source: &str, file: &str| {
            instrument_with_import_policy(source, file, "./capability.mjs", true)
                .unwrap()
                .excluded_statements
                .len()
        };
        // JavaScript keeps every import, and TSX keeps one a JSX transform
        // may need.
        assert_eq!(
            erased(
                "import { T } from './t.js';\nexport const x = 1;\n",
                "src/a.js"
            ),
            0
        );
        assert_eq!(
            erased(
                "import { T } from './t';\nexport const x: T = 1;\n",
                "src/a.tsx"
            ),
            0
        );
        assert_eq!(
            erased(
                "import { T } from './t';\nexport const x: T = 1;\n",
                "src/a.ts"
            ),
            1
        );
        assert_eq!(
            erased(
                "import { T } from './t';\nexport let x: typeof T;\n",
                "src/a.ts"
            ),
            1
        );
        // An export may be of a value: only TypeScript's checker knows.
        assert_eq!(
            erased("import { T } from './t';\nexport { T };\n", "src/a.ts"),
            0
        );
    }

    #[test]
    fn a_rendered_optional_call_is_measured_and_an_optional_read_is_not() {
        let source = "export const View = ({ user }) => <p>{user?.name}{user?.load()}</p>;\n";
        let output = instrument_candidate(source, "src/view.jsx").unwrap();
        let rendered = output
            .points
            .iter()
            .filter(|point| point.label.as_deref() == Some("jsx-rendered-expression"))
            .map(|point| point.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(rendered, ["user?.load()"]);
    }

    #[test]
    fn route_handlers_without_a_value_are_left_alone() {
        let source = "export let loader;\nexport const action = async () => 1;\nexport const meta = () => [];\n";
        let output = instrument_candidate(source, "app/routes/users.ts").unwrap();
        assert!(
            output.code.contains("export let loader;"),
            "{}",
            output.code
        );
        assert!(
            output.code.contains("WithRequestPhase") && output.code.contains("action ="),
            "{}",
            output.code
        );
        // A server made from options alone has no handler to wrap.
        let output = instrument_candidate(
            "import http from 'node:http';\nexport const server = http.createServer({ keepAlive: true });\n",
            "src/server.js",
        )
        .unwrap();
        assert!(
            !output.code.contains("WithRequestPhase("),
            "{}",
            output.code
        );
    }

    #[test]
    fn default_values_and_trees_in_unusual_places_behave_as_written() {
        let source = concat!(
            "function each(list) { const seen = []; for (const [a = 1] of list) seen.push(a); return seen.join(','); }\n",
            "function grouped(a, b, c, x = (a || b) && c) { return x; }\n",
            "function later(a, b, f = () => { const ok = a && b; return ok; }) { return f(); }\n",
            "function empty(a, b) { if (a && b); else; while (a && b) b = 0; for (const [c = 1] of [[]]); return b; }\n",
            "function made(a, b, C = class { static { const ok = a && b; this.ok = ok; } }) { return C.ok; }\n",
            "var y; (y) = 1;\n",
            "var user = { load() { return 'loaded'; } };\n",
            "user?.load();\n",
        );
        let printed = printed_alike(
            source,
            "print(each([[], [2]])); print(grouped(0, 1, 2)); print(grouped(0, 0, 2)); print(later(1, 2)); print(empty(1, 1)); print(made(1, 2)); print(y);",
        );
        assert_eq!(printed, "1,2\n2\n0\n2\n0\n2\n1");
    }

    #[test]
    fn an_overload_signature_keeps_its_parameters_as_written() {
        // A default in a signature is TypeScript's error to report, and a
        // build that only strips types runs the file: the signature has no
        // body to measure the default in.
        let source = "export function size(value = ''): number;\nexport function size(value = '') { return value.length; }\n";
        let output = instrument_direct_candidate(source, "src/size.ts").unwrap();
        assert!(
            output
                .code
                .contains("export function size(value = \"\"): number;"),
            "{}",
            output.code
        );
        assert!(analyze_candidate(&output.code, "src/size.ts").is_ok());
    }

    #[test]
    fn a_block_comment_put_back_mid_line_is_set_apart_from_the_code_before_it() {
        // The printer drops a comment that opens a template's substitution;
        // put back right after `${`, it gets a space of its own.
        let source = "export const s = `\n  ${/* inside */ value}`;\n";
        let output = super::instrument_direct_candidate(source, "src/a.js").unwrap();
        assert!(
            output.code.contains("${/* inside */ value}"),
            "{}",
            output.code
        );
    }

    /// A class's decorators come before its `export`, outside the
    /// declaration's own span: a probe goes before them, never between.
    #[test]
    fn a_probe_goes_before_an_exported_class_decorators() {
        let source = "function d(label: string) { return (t: unknown) => t; }\n@d(\"x\")\nexport class C {}\n";
        let output = super::instrument_direct_candidate(source, "src/a.ts").unwrap();
        assert!(
            output.code.contains("@d(\"x\")\nexport class C {}"),
            "{}",
            output.code
        );
    }

    #[test]
    fn an_arrow_that_ends_the_file_still_returns_its_value() {
        // Its body is made a block, whose brace would map past the source.
        let printed = printed_alike("var both = (a, b) => a && b", "print(both(1, 2));");
        assert_eq!(printed, "2");
    }

    #[test]
    fn a_helper_name_that_does_not_parse_has_no_type() {
        let allocator = Allocator::default();
        assert!(runtime_helper_type(&allocator, SourceType::ts(), "not a name").is_none());
        assert!(runtime_helper_type(&allocator, SourceType::ts(), "hit").is_some());
    }

    /// Bindings are by symbol, and a tree that was never analysed has none.
    #[test]
    fn an_identifier_without_a_symbol_binds_nothing() {
        let allocator = Allocator::default();
        let ast = AstBuilder::new(&allocator);
        let identifier = ast.binding_identifier(Span::default(), ast.ident("assert"));
        let mut bindings = NodeAssertionBindings::default();
        bind_object(&mut bindings, &identifier, "node:assert".into());
        bind_direct(&mut bindings, &identifier, "ok".into());
        bind_expect(&mut bindings, &identifier);
        bind_expect_namespace(&mut bindings, &identifier);
        assert!(bindings.expect_namespaces.is_empty());
        assert!(bindings.objects.is_empty());
        assert!(bindings.direct.is_empty());
        assert!(bindings.expects.is_empty());
    }

    #[test]
    fn an_import_used_as_a_value_too_is_not_elided() {
        let erased = |source: &str| {
            let allocator = Allocator::default();
            let program = Parser::new(&allocator, source, SourceType::ts())
                .parse()
                .program;
            erased_imports(&program, &file_semantics(&program).scoping, true).len()
        };
        assert_eq!(erased("import { Foo } from './foo';\nlet x: Foo;\n"), 1);
        assert_eq!(
            erased("import { Foo } from './foo';\nlet x: Foo;\nexport { Foo };\n"),
            0
        );
    }

    #[test]
    fn capability_imports_are_wrapped_only_in_a_module_and_only_where_called() {
        let candidate = |source: &str, file: &str| {
            instrument_with_import_policy(source, file, "../.supercov/launchSupervisor.mjs", false)
                .unwrap()
                .code
        };
        let launch = concat!(
            "import { ImageBuilder } from './sdk.js';\n",
            "ImageBuilder.build({ hostPath: process.cwd(), guestPath: '/workspace' });\n",
        );
        assert!(candidate(launch, "src/launch.mjs").contains("__supercovRawImageBuilder"));
        // A CommonJS file has no import to wrap.
        let script = "const { ImageBuilder } = require('./sdk.js');\nImageBuilder.build({ hostPath: process.cwd(), guestPath: '/workspace' });\n";
        assert!(!candidate(script, "src/launch.cjs").contains("wrapImportedCapability"));
        // The words alone, with no imported root called with them.
        let words = concat!(
            "import { ImageBuilder } from './sdk.js';\n",
            "const paths = { hostPath: 1, guestPath: 2 };\n",
            "ImageBuilder.build();\n",
        );
        assert!(!candidate(words, "src/launch.mjs").contains("wrapImportedCapability"));
        // Node's own modules are never wrapped.
        let node = concat!(
            "import { spawn } from 'node:child_process';\n",
            "import { ImageBuilder } from './sdk.js';\n",
            "spawn({ hostPath: process.cwd(), guestPath: '/workspace' });\n",
            "ImageBuilder.build({ hostPath: process.cwd(), guestPath: '/workspace' });\n",
        );
        let code = candidate(node, "src/launch.mjs");
        assert!(code.contains("__supercovRawImageBuilder"), "{code}");
        assert!(!code.contains("__supercovRawspawn"), "{code}");
    }

    #[test]
    fn a_rendered_function_whose_source_is_read_stays_as_written() {
        let function = "function g() { return String(g); }";
        let source = format!("export const C = () => <A>{{{function}}}</A>;\n");
        let output = super::instrument_direct_candidate(&source, "app/c.jsx").unwrap();
        assert!(output.code.contains(function), "{}", output.code);
    }

    /// A labeled loop, `try` or `switch` keeps its label on the construct:
    /// `continue outer` still names the loop, and `break` still leaves the
    /// `try` and the `switch`, once each is measured.
    #[test]
    fn a_labeled_loop_try_or_switch_keeps_its_label_on_the_construct() {
        let printed = printed_alike(
            concat!(
                "function f(xs) {\n",
                "  const out = [];\n",
                "  outer: for (const x of xs) {\n",
                "    for (const y of [1, 2]) {\n",
                "      if (y === 2) continue outer;\n",
                "      out.push(x * y);\n",
                "    }\n",
                "  }\n",
                "  return out;\n",
                "}\n",
                "function g() {\n",
                "  attempt: try {\n",
                "    break attempt;\n",
                "  } catch (error) {\n",
                "    return 'caught';\n",
                "  }\n",
                "  return 'left';\n",
                "}\n",
                "function h(x) {\n",
                "  choice: switch (x) {\n",
                "    case 1:\n",
                "      break choice;\n",
                "    default:\n",
                "      return 'other';\n",
                "  }\n",
                "  return 'one';\n",
                "}\n",
            ),
            "print([f([1, 2]).join(','), g(), h(1), h(2)].join(';'));",
        );
        assert_eq!(printed, "1,2;left;one;other");
    }

    #[test]
    fn optional_links_through_computed_and_private_members_behave_as_written() {
        let printed = printed_alike(
            concat!(
                "class K {\n",
                "  #x = { y: { z: 1 } };\n",
                "  a = { b: this };\n",
                "  m() {\n",
                "    return [this.#x.y?.z, this.a?.b.#x?.y.z, this.a?.b?.#x.y.z, this.n?.b.#x];\n",
                "  }\n",
                "}\n",
                "var o = { a: [{ b: { c: 2 } }] };\n",
            ),
            "print(JSON.stringify([new K().m(), o?.a?.[0].b?.c, o.z?.[0].b?.c]));",
        );
        assert_eq!(printed, "[[1,1,1,null],2,null]");
    }

    #[test]
    fn a_decision_with_a_nullish_or_negated_condition_decides_the_same() {
        let printed = printed_alike(
            concat!(
                "function f(a, b, c, d) { return (a && (b ?? c)) || d; }\n",
                "function g(a, b, d) { return (a && -b) || d; }\n",
                "function h(a, b) { if (!(a ?? b) || !-a) return 1; return 0; }\n",
            ),
            concat!(
                "for (const [a, b, c, d] of [[1, null, 2, 3], [1, 0, 2, 4], [0, 1, 1, 5], [1, 1, 0, 6]])\n",
                "  print([f(a, b, c, d), g(a, b, d), h(a, b)]);\n",
            ),
        );
        assert_eq!(printed, "2,3,0\n4,4,0\n5,5,1\n1,-1,0");
    }

    #[test]
    fn each_candidate_error_says_what_failed() {
        use super::CandidateError as E;
        let messages = [
            E::UnknownSourceType("a.txt".into()),
            E::Parse(vec!["one".into(), "two".into()]),
            E::Internal("boom".into()),
        ]
        .map(|error| error.to_string());
        assert_eq!(
            messages,
            [
                "no JavaScript source type for a.txt",
                "one; two",
                "an internal error: boom",
            ]
        );
    }

    /// Parses `source` and hands its program to `with`.
    fn with_program<R>(
        source: &str,
        with: impl for<'a> FnOnce(AstBuilder<'a>, &mut Program<'a>) -> R,
    ) -> R {
        let allocator = Allocator::default();
        let mut parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        with(AstBuilder::new(&allocator), &mut parsed.program)
    }

    /// Only the shapes the instrumenter writes name a place: `h(file, n)`,
    /// `hit(n)` and, in a loop, `hits[n] === clock.e || hit(n)`, with `n` a
    /// whole number. Anything else in a statement list, as an uninstrumented
    /// function's body keeps, names none.
    #[test]
    fn only_a_probe_the_instrumenter_writes_names_a_place() {
        let place = |source: &str| {
            with_program(source, |_, program| {
                statement_probe_place(&program.body[0], "hit")
            })
        };
        assert_eq!(place("hit(3);"), Some(3));
        assert_eq!(place("hits[3] === clock.e || hit(3);"), Some(3));
        for other in [
            "a && hit(3);",
            "x || hit(3);",
            "a == b || hit(3);",
            "a === b || c;",
            "other(3);",
            "a.hit(3);",
            "hit(n);",
            "hit(3, 4);",
            "hit(-1);",
            "hit(1.5);",
            "x;",
        ] {
            assert_eq!(place(other), None, "{other}");
        }
        let argument = |source: &str| {
            with_program(source, |_, program| {
                let Statement::ExpressionStatement(statement) = &program.body[0] else {
                    unreachable!()
                };
                let Expression::CallExpression(call) = &statement.expression else {
                    unreachable!()
                };
                place_argument(call, "file")
            })
        };
        assert_eq!(argument("h(file, 2);"), Some(2));
        for other in [
            "h(file);",
            "h(\"file\", 2);",
            "h(other, 2);",
            "h(file, n);",
            "h(file, -1);",
            "h(file, 1.5);",
        ] {
            assert_eq!(argument(other), None, "{other}");
        }
    }

    /// A statement probe merges into the one before it only where both are
    /// named once by an id no other place has; a run of them all merges into
    /// its first.
    #[test]
    fn probes_merge_only_where_both_may() {
        let merged = |repeated: &[usize], counts: Vec<u32>, source: &str| {
            let named = PlacesNamed {
                file: "file".into(),
                hit: "hit".into(),
                others: Vec::new(),
                counts,
            };
            let mut merger = adjacent_probe_merger("hit", &named, repeated);
            let left = with_program(source, |_, program| {
                merger.merge(&mut program.body);
                program.body.len()
            });
            (left, merger.follows)
        };
        let run = "hit(0);\nhit(1);\nhit(2);\n";
        assert_eq!(merged(&[], vec![1, 1, 1], run), (1, vec![[1, 0], [2, 0]]));
        // A repeated id, or one named twice, keeps its probe; a repeated
        // place past the statement points is no statement's.
        assert_eq!(merged(&[1, 9], vec![1, 1, 1], run), (3, vec![]));
        assert_eq!(merged(&[], vec![2, 1, 1], run), (2, vec![[2, 1]]));
        assert_eq!(merged(&[], vec![1, 2, 1], run), (3, vec![]));
    }

    /// Between two statement probes, a statement that runs to its end
    /// whenever it starts lets the second merge into the first: a binding of
    /// literals, functions and names an earlier statement of the list
    /// declared; a function or type declaration; an export of names.
    #[test]
    fn probes_merge_across_statements_that_always_complete() {
        let merged = |source: &str| {
            let points = source.matches("hit(").count();
            let named = PlacesNamed {
                file: "file".into(),
                hit: "hit".into(),
                others: Vec::new(),
                counts: vec![1; points],
            };
            let mut merger = adjacent_probe_merger("hit", &named, &[]);
            with_program(source, |_, program| merger.merge(&mut program.body));
            merger.follows
        };
        assert_eq!(
            merged(concat!(
                "hit(0);\nconst a = 1, b = -2, c = `t`, d = [1, , null], e = { f: () => a, g() {} };\n",
                "hit(1);\nlet h;\nhit(2);\nfunction i() {}\nhit(3);\nexport const j = (a);\n",
                "hit(4);\nexport { a };\nhit(5);\n",
            )),
            vec![[1, 0], [2, 0], [3, 0], [4, 0], [5, 0]]
        );
        // Each of these can throw, run code or leave: the probe after it stays.
        for between in [
            "const a = f();",
            "const a = undeclared;",
            "const a = +1n;",
            "var a = 1;",
            "const { a } = {};",
            "const a = [...b];",
            "const a = { [k]: 1 };",
            "const a = `${b}`;",
            "class A {}",
            "a = 1;",
            "import x from \"x\";\nconst a = x;",
        ] {
            assert_eq!(
                merged(&format!("hit(0);\n{between}\nhit(1);\n")),
                Vec::<[usize; 2]>::new(),
                "{between}"
            );
        }
    }

    /// The registration is the declaration of the module's file name whose
    /// call is given an object with a `key` string; everything before it
    /// that is not, is passed over.
    #[test]
    fn the_key_is_written_into_the_registration_alone() {
        let source = "import x from \"x\";\nconst { a } = x;\nconst other = 1;\nvar F = 1;\nvar F = 1;\nvar F = g();\nvar F = g({ points: 1, kind: \"\", [\"key\"]: \"\", ...rest, key: 1 });\nvar F = g({ key: \"\" });\n";
        let written = with_program(source, |ast, program| {
            // A declaration whose names were all pruned declares nothing.
            let Statement::VariableDeclaration(declaration) = &mut program.body[3] else {
                unreachable!()
            };
            declaration.declarations.clear();
            set_registration_key(ast, program, "F", "0123").unwrap();
            Codegen::new().build(program).code
        });
        assert!(
            written.ends_with("var F = g({ key: \"0123\" });\n"),
            "{written}"
        );
        assert!(
            written.contains("var F = g({\n\tpoints: 1,\n\tkind: \"\",\n\t[\"key\"]: \"\""),
            "{written}"
        );
        let missing = with_program("const F = g({ points: 1 });\n", |ast, program| {
            set_registration_key(ast, program, "F", "0123")
        });
        assert!(missing.is_err());
    }

    /// Pruning keeps the helpers a module calls: in the declaration of the
    /// file's own names or the runtime import, whichever comes first; a
    /// declaration of other names, an import of nothing and a name that is
    /// not the file's own are left alone, as is a program of nothing.
    #[test]
    fn pruning_removes_only_the_file_s_own_unused_helpers() {
        let locals = ["anchor".to_owned(), "used".to_owned(), "unused".to_owned()];
        let pruned = |source: &str| {
            with_program(source, |_, program| {
                prune_unused_runtime_helpers(program, &locals, "anchor", &["used"]);
                Codegen::new().build(program).code
            })
        };
        assert_eq!(pruned(""), "");
        assert_eq!(
            pruned("const mine = 1, anchor = 2;\nconst used = 2, unused = 3, anchor = 4;\n"),
            "const mine = 1, anchor = 2;\nconst used = 2, anchor = 4;\n"
        );
        assert_eq!(
            pruned(
                "import \"virtual:supercov-runtime\";\nimport { a as used, b as unused, c as theirs } from \"virtual:supercov-runtime\";\n"
            ),
            "import \"virtual:supercov-runtime\";\nimport { a as used, b as unused, c as theirs } from \"virtual:supercov-runtime\";\n"
        );
        assert_eq!(
            pruned(
                "import { a as used, b as unused, c as theirs } from \"virtual:supercov-runtime\";\n"
            ),
            "import { a as used, c as theirs } from \"virtual:supercov-runtime\";\n"
        );
    }

    /// A switch's variable turns it on with `1` or `true`, and the engine's
    /// strong mode, once set, decides whatever `SUPERCOV_STRONG` says.
    #[test]
    fn a_switch_is_on_for_1_or_true_and_the_engine_s_strong_mode_overrides_the_variable() {
        assert!(switched_on(Some("1".to_owned())));
        assert!(switched_on(Some(" true\n".to_owned())));
        assert!(!switched_on(Some("0".to_owned())));
        assert!(!switched_on(None));
        let on = || Some("1".to_owned());
        assert!(!strong_mode(strong_mode_code(Some(false)), on));
        assert!(strong_mode(strong_mode_code(Some(true)), || None));
        assert!(strong_mode(strong_mode_code(None), on));
        assert!(!strong_mode(strong_mode_code(None), || None));
    }

    /// Each instrumented file is one line of the copy report, a
    /// reason's tabs and newlines made spaces; with no report named, or one
    /// that cannot be opened, nothing is written and nothing fails.
    #[test]
    fn the_copy_report_has_a_line_per_file() {
        let directory = std::env::temp_dir().join(format!(
            "supercov-copy-report-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let report = directory.join("report.tsv");
        record_copy_outcome(Some(report.as_os_str()), "src/a.js", None);
        record_copy_outcome(
            Some(report.as_os_str()),
            "src/b.ts",
            Some("a\treason\nsplit"),
        );
        record_copy_outcome(None, "src/c.js", None);
        record_copy_outcome(
            Some(directory.join("missing/report.tsv").as_os_str()),
            "src/d.js",
            None,
        );
        assert_eq!(
            std::fs::read_to_string(&report).unwrap(),
            "copied\tsrc/a.js\nunmeasured\tsrc/b.ts\ta reason split\n"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// `SUPERCOV_STRONG_FILES` names a JSON list of paths; a missing file
    /// or one that holds no such list switches every file.
    #[test]
    fn the_strong_files_are_a_json_list_and_anything_else_names_none() {
        let directory =
            std::env::temp_dir().join(format!("supercov-strong-files-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let malformed = directory.join("malformed.json");
        std::fs::write(&malformed, "{").unwrap();
        let listed = directory.join("listed.json");
        std::fs::write(&listed, r#"["a.js", "b.ts"]"#).unwrap();
        let read = |path: &std::path::Path| listed_strong_files(Some(path.into()));
        let (missing, malformed, listed) = (
            read(&directory.join("missing.json")),
            read(&malformed),
            read(&listed),
        );
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(listed_strong_files(None).is_none());
        assert!(missing.is_none());
        assert!(malformed.is_none());
        let mut files = listed.unwrap().iter().cloned().collect::<Vec<_>>();
        files.sort();
        assert_eq!(files, ["a.js", "b.ts"]);
    }

    /// A returned equality over a property TypeScript narrows its object by
    /// stays as written, through `!` and a private field too; one over a
    /// literal key of a call's result is only a value, and is recorded, and so
    /// is the `typeof` of one. A block of one statement returns nothing. An
    /// argument is recorded the same way: an assertion's argument over a name
    /// narrows.
    #[test]
    fn a_returned_equality_is_recorded_only_where_no_operand_narrows() {
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = concat!(
            "class Counter {\n",
            "  #count = 0;\n",
            "  isEmpty() {\n",
            "    return this.#count === 0;\n",
            "  }\n",
            "}\n",
            "export function first(o: { kind: string } | undefined) {\n",
            "  return o!.kind === 'c';\n",
            "}\n",
            "export function read(g: () => Record<string, number>) {\n",
            "  return g()['k'] === 1;\n",
            "}\n",
            "export const run = (o: { kind: string }) => {\n",
            "  void (o.kind === 'a');\n",
            "};\n",
            "export const counter = new Counter();\n",
            "export function call(f: (b: boolean) => void, x: unknown, g: () => number) {\n",
            "  f(g() === 1);\n",
            "  new Set([0]).add(Number(g() !== 2));\n",
            "  f(x !== null);\n",
            "}\n",
            "export function numeric(g: () => unknown, x: unknown) {\n",
            "  return [typeof g() === 'number', () => typeof x === 'number'];\n",
            "}\n",
            "export function gives(g: () => unknown) {\n",
            "  return typeof g() === 'number';\n",
            "}\n",
        );
        let code = instrument_candidate(source, "src/sites.ts").unwrap().code;
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        for recorded in [
            "\"src/sites.ts:11:10\"",
            "\"src/sites.ts:18:5\"",
            "\"src/sites.ts:19:27\"",
            "\"src/sites.ts:26:10\"",
        ] {
            assert!(code.contains(recorded), "{recorded}:\n{code}");
        }
        for untouched in [
            "\"src/sites.ts:4:12\"",
            "\"src/sites.ts:8:10\"",
            "\"src/sites.ts:14:9\"",
            "\"src/sites.ts:20:5\"",
            "\"src/sites.ts:23:42\"",
        ] {
            assert!(!code.contains(untouched), "{untouched}:\n{code}");
        }
    }

    /// A function whose source the program reads is left as written: no
    /// comparison or arithmetic probe in it, though they are on elsewhere.
    #[test]
    fn no_probe_goes_into_an_arrow_whose_source_is_read() {
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let read = instrument_candidate(
            "export const text = String((a: number, b: number) => a < b + 1);\n",
            "src/read.ts",
        )
        .unwrap()
        .code;
        let probed = instrument_candidate(
            "export const late = (a: number, b: number) => a < b + 1;\n",
            "src/late.ts",
        )
        .unwrap()
        .code;
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        for helper in ["CompareV2", "ArithV2"] {
            assert!(!read.contains(helper), "{helper}:\n{read}");
            assert!(probed.contains(helper), "{helper}:\n{probed}");
        }
    }

    /// `super`'s method is no receiver a probe may read; an optional chain
    /// of several reads on `this` or a name is probed behind its test; a
    /// returned optional `every` whose callback may be a type predicate is
    /// left as written.
    #[test]
    fn method_probes_step_around_super_and_follow_longer_optional_chains() {
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source = concat!(
            "export class Items extends Array<number> {\n",
            "  list?: { items: number[] };\n",
            "  any() {\n",
            "    return super.some((x) => x > 1);\n",
            "  }\n",
            "  mine() {\n",
            "    return this?.list.items.some((x) => x > 1);\n",
            "  }\n",
            "}\n",
            "export function deep(state: { a: { b: number[] } } | null) {\n",
            "  return state?.a.b.some((x) => x > 1);\n",
            "}\n",
            "export function strings(xs?: unknown[]) {\n",
            "  return xs?.every((x) => typeof x === 'string');\n",
            "}\n",
        );
        let probed = instrument_candidate(source, "src/chains.ts").unwrap().code;
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        let method_on = |line: usize| {
            probed.split('"').any(|part| {
                part.starts_with(&format!("src/chains.ts:{line}:")) && part.ends_with("#method")
            })
        };
        for line in [7, 11] {
            assert!(method_on(line), "no method probe on line {line}:\n{probed}");
        }
        for line in [4, 14] {
            assert!(
                !method_on(line),
                "line {line} must stay as written:\n{probed}"
            );
        }
        for expected in [
            "this === void 0 ? void 0 : __supercov",
            ", this.list.items, \"some\"",
            "state === void 0 ? void 0 : __supercov",
            ", state.a.b, \"some\"",
        ] {
            assert!(probed.contains(expected), "missing {expected}:\n{probed}");
        }
    }

    /// An arrow inside `with` gets no statement probe, so it stays concise:
    /// its value is recorded where it is, as the arrow's whole body.
    #[test]
    fn a_concise_arrow_the_statement_pass_leaves_has_its_value_recorded_in_place() {
        MUTANTS_FOR_TEST.with(|flag| flag.set(Some(true)));
        let source =
            "function f(o, g) {\n  with (o) {\n    g((x) => x.id);\n  }\n}\nmodule.exports = f;\n";
        let code = instrument_candidate(source, "src/scoped.cjs").unwrap().code;
        MUTANTS_FOR_TEST.with(|flag| flag.set(None));
        assert!(code.contains("(x) => __supercovValueV2"), "{code}");
        assert!(code.contains("#arrow\", x.id)"), "{code}");
    }

    /// A strong pass over a file with no mutant writes it as it is; one
    /// whose output does not print back to source that parses is an error.
    #[test]
    fn a_strong_pass_writes_a_file_without_mutants_as_is_and_reports_a_bad_print() {
        STRONG_FOR_TEST.with(|flag| flag.set(Some(true)));
        STRONG_FILES_FOR_TEST.with(|files| {
            *files.borrow_mut() = Some(["src/empty.js".to_owned(), "src/f.js".to_owned()].into());
        });
        let empty = instrument_candidate("export {};\n", "src/empty.js");
        let failed = crate::fault::during("edits-unrecorded", || {
            instrument_candidate("// kept\nexport const f = (a, b) => a < b;\n", "src/f.js")
        });
        STRONG_FILES_FOR_TEST.with(|files| *files.borrow_mut() = None);
        STRONG_FOR_TEST.with(|flag| flag.set(None));
        let empty = empty.unwrap();
        assert_eq!(empty.code, "export {};\n");
        assert!(empty.mutants.is_empty());
        assert!(
            matches!(failed, Err(CandidateError::Internal(_))),
            "{failed:?}"
        );
    }

    /// Which `every` callbacks may be type predicates TypeScript reads:
    /// anything that is not an arrow or function expression, one that
    /// declares `x is T`, and one that returns a check of its first
    /// parameter (`instanceof`, `in`, a nullish or `typeof` comparison, and
    /// `!` or `||` of those).
    #[test]
    fn a_callback_may_be_a_type_predicate_only_where_it_checks_its_parameter() {
        let may_be = |text: &str| {
            let allocator = Allocator::default();
            let call = format!("xs.every({text})");
            let expression = Parser::new(&allocator, &call, SourceType::ts())
                .parse_expression()
                .unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
            let Expression::CallExpression(call) = &expression else {
                panic!("{text}");
            };
            may_be_type_predicate(&call.arguments[0])
        };
        for text in [
            "isDate",
            "(x): x is Date => true",
            "(x) => x instanceof Date",
            "(x) => 'a' in x",
            "(x) => x === null",
            "(x) => x == undefined",
            "(x) => x !== void 0",
            "(x) => null === x",
            "(x) => typeof x === 'string'",
            "(x) => 'string' === typeof x",
            "(x) => !(x === null)",
            "(x) => x === null || x === 1",
            "(x) => x === 1 || x === null",
            "(x) => { return x instanceof Date; }",
            "function (x) { return x instanceof Date; }",
        ] {
            assert!(may_be(text), "{text} may be a predicate");
        }
        for text in [
            "...checks",
            "(x) => x === 1",
            "(x) => x === y",
            "(x) => y === null",
            "(x) => null === y",
            "(x) => typeof y === 'string'",
            "(x) => -x",
            "(x) => x + 1",
            "(x): boolean => x === 1",
            "(x) => { x instanceof Date; }",
            "function (x) { check(x); return x instanceof Date; }",
            "() => true",
            "({ a }) => a instanceof Date",
        ] {
            assert!(!may_be(text), "{text} is no predicate");
        }
    }

    /// An optional link anywhere in a receiver: through private fields,
    /// literal keys and calls, and a chain as an operand.
    #[test]
    fn an_optional_link_is_found_anywhere_in_a_receiver() {
        struct Receivers(Vec<bool>);
        impl<'a> Visit<'a> for Receivers {
            fn visit_static_member_expression(&mut self, member: &StaticMemberExpression<'a>) {
                if member.property.name == "some" {
                    self.0.push(has_optional_link(&member.object));
                }
                walk::walk_static_member_expression(self, member);
            }
        }
        let source = "class C {\n  #p = [1];\n  m(o) {\n    return [o?.#p.some, o?.a.#p.some, o.#p.some, o?.a[0].some, o.a[0].some, (o?.a).some, o?.f().some, o?.[0].some, o.f?.().some];\n  }\n}\n";
        let allocator = Allocator::default();
        // Without parentheses kept, a chain can be a member's object.
        let parsed = Parser::new(&allocator, source, SourceType::mjs())
            .with_options(oxc_parser::ParseOptions {
                preserve_parens: false,
                ..oxc_parser::ParseOptions::default()
            })
            .parse();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut receivers = Receivers(Vec::new());
        receivers.visit_program(&parsed.program);
        assert_eq!(
            receivers.0,
            [true, true, false, true, false, true, true, true, true]
        );
    }

    /// An optional method site's base, which its probe reads again: a name
    /// or `this` as the source writes it, at the end of member reads.
    #[test]
    fn an_optional_method_site_s_base_is_a_name_or_this_as_written() {
        let site = |text: &str| {
            let allocator = Allocator::default();
            let expression = Parser::new(&allocator, text, SourceType::mjs())
                .parse_expression()
                .unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
            // A chain's member, as the site is found in the call.
            let member = match &expression {
                Expression::ChainExpression(chain) => match &chain.expression {
                    ChainElement::StaticMemberExpression(member) => {
                        Expression::StaticMemberExpression(member.clone_in(&allocator))
                    }
                    _ => panic!("{text}"),
                },
                other => other.clone_in(&allocator),
            };
            optional_receiver_base(&member).is_some()
        };
        for text in ["x?.some", "this?.some", "x?.list.some"] {
            assert!(site(text), "{text} is a site");
        }
        for text in ["(x)?.some", "f()?.some", "x.some", "some"] {
            assert!(!site(text), "{text} is no site");
        }
    }

    /// What runs code when it is evaluated: a generator's `yield`, a tagged
    /// template, a class and `delete`; a negation of a read does not.
    #[test]
    fn effects_are_calls_yields_tags_classes_and_deletes() {
        let allocator = Allocator::default();
        let effects = |text: &str| {
            let expression = Parser::new(&allocator, text, SourceType::mjs())
                .parse_expression()
                .unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
            expression_has_effects(&expression)
        };
        for text in ["tag`x`", "class {}", "delete o.a"] {
            assert!(effects(text), "{text} has effects");
        }
        assert!(!effects("-o.a"));
        let program = Parser::new(&allocator, "function* g() { yield 1; }", SourceType::mjs())
            .parse()
            .program;
        let Statement::FunctionDeclaration(generator) = &program.body[0] else {
            panic!("a generator");
        };
        let Statement::ExpressionStatement(statement) =
            &generator.body.as_ref().unwrap().statements[0]
        else {
            panic!("a yield");
        };
        assert!(expression_has_effects(&statement.expression));
    }

    /// A concise arrow's value is recorded where it may be `undefined`,
    /// TypeScript's type-only wrappers seen through.
    #[test]
    fn an_arrow_value_is_recorded_through_type_only_wrappers() {
        let allocator = Allocator::default();
        let wrappable = |text: &str| {
            let expression = Parser::new(&allocator, text, SourceType::ts())
                .parse_expression()
                .unwrap_or_else(|errors| panic!("{text}: {errors:?}"));
            arrow_value_wrappable(&expression)
        };
        for text in ["x.a as T", "x.a satisfies T", "x.a!", "<T>x.a"] {
            assert!(wrappable(text), "{text} may be undefined");
        }
        for text in ["1 as T", "x.f()", "(x.a, f())"] {
            assert!(!wrappable(text), "{text} is not recorded");
        }
    }

    /// Supercov's call that ends a file's top level is code wherever the file
    /// ends: after a line comment with no line break after it, the call
    /// begins a line of its own rather than ending the comment.
    #[test]
    fn the_call_that_ends_a_file_follows_its_last_comment() {
        let instrumented = |on: bool, source: &str| {
            MUTANTS_FOR_TEST.with(|flag| flag.set(Some(on)));
            // The copy as written, not reprinted.
            let output = super::instrument_candidate(source, "src/end.js");
            MUTANTS_FOR_TEST.with(|flag| flag.set(None));
            output.unwrap().code
        };
        for (source, ending) in [
            // A statement of Supercov's that begins a line begins one column
            // in, as everywhere.
            ("if (a) b();\n// end", "\n// end\n __scF7.loaded();"),
            ("if (a) b();\n/* end */", "\n/* end */__scF7.loaded();"),
            ("if (a) b();\n// end\n", "\n// end\n __scF7.loaded();"),
        ] {
            let code = instrumented(true, source);
            assert!(code.ends_with(ending), "{source:?}\n{code}");
        }
        // Without mutants nothing follows the comment, and nothing is added.
        let code = instrumented(false, "if (a) b();\n// end");
        assert!(code.ends_with("}\n// end"), "{code}");
    }
}
