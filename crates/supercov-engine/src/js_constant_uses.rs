//! Where a module's own constant is used (`docs/design/strong-mutation.md`,
//! "A module's own constants").
//!
//! A mutant in `const PROTOCOL = /^[a-z]+:/` changes a value once, as the
//! module loads, and by the plan's rule every test that loaded the module may
//! observe it. But a constant the module does not export is read nowhere but
//! where the file names it. Where each of those places is in a function's
//! body, a test that ran none of them never read the value: the mutant is the
//! same change made at each of them, and its candidates are theirs.
//!
//! It needs nothing recorded but coverage, so it holds in every run, where
//! the reads of an object's or an array's keys need the mutants' probes
//! (`js_value_reads`).

use rustc_hash::FxHashMap as HashMap;

use oxc_ast::ast::{
    ArrowFunctionExpression, Expression, FormalParameters, Function, IdentifierReference, Program,
    PropertyDefinition, Statement, StaticBlock, VariableDeclarationKind,
};
use oxc_ast_visit::{Visit, walk};
use oxc_semantic::{Scoping, SymbolId};
use oxc_span::{GetSpan, Span};
use oxc_syntax::{
    operator::{BinaryOperator, UnaryOperator},
    scope::ScopeFlags,
};

/// One place that names a constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Use {
    /// The name.
    pub span: Span,
    /// The body of the function around the one whose body holds it: a point
    /// that is not inside this one is not that function's own.
    pub around: Option<Span>,
}

/// A constant's value as the source writes it, and each place that names it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Constant {
    pub value: Span,
    pub uses: Vec<Use>,
}

/// Whether evaluating the expression, or another of its kind in its place,
/// can do nothing but make a value nothing else holds: literals but objects,
/// arrays and functions, and operators over them. A `BigInt` is left out:
/// an operator over one can throw.
fn fixed(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::StringLiteral(_)
        | Expression::NumericLiteral(_)
        | Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::RegExpLiteral(_) => true,
        Expression::TemplateLiteral(template) => template.expressions.iter().all(fixed),
        Expression::UnaryExpression(unary) => {
            unary.operator != UnaryOperator::Delete && fixed(&unary.argument)
        }
        Expression::BinaryExpression(binary) => {
            !matches!(
                binary.operator,
                BinaryOperator::In | BinaryOperator::Instanceof
            ) && fixed(&binary.left)
                && fixed(&binary.right)
        }
        Expression::LogicalExpression(logical) => fixed(&logical.left) && fixed(&logical.right),
        Expression::ConditionalExpression(conditional) => {
            fixed(&conditional.test)
                && fixed(&conditional.consequent)
                && fixed(&conditional.alternate)
        }
        Expression::ParenthesizedExpression(inner) => fixed(&inner.expression),
        Expression::TSAsExpression(inner) => fixed(&inner.expression),
        Expression::TSSatisfiesExpression(inner) => fixed(&inner.expression),
        _ => false,
    }
}

/// Whether the file reads one of `names` as a global.
fn reads_global(scoping: &Scoping, names: &[&str]) -> bool {
    scoping
        .root_unresolved_references()
        .keys()
        .any(|name| names.contains(&name.as_str()))
}

/// Whether the file's top-level names are its own: an ES module's, or a
/// CommonJS module's. A classic script's are every script's of its page.
fn is_module(program: &Program<'_>, scoping: &Scoping) -> bool {
    program.body.iter().any(Statement::is_module_declaration)
        || reads_global(scoping, &["module", "exports", "require"])
}

/// Where the walk is.
#[derive(Clone, Copy)]
enum Place {
    /// Code that runs as the module loads, or at a moment no function's
    /// own point tells: a parameter's default (before the body's start), a
    /// class's field (as an instance is made).
    Outside,
    /// A function's body.
    Body(Span),
}

struct Uses<'s> {
    scoping: &'s Scoping,
    places: Vec<Place>,
    /// Each constant's uses so far; `None` once one was outside a body.
    constants: HashMap<SymbolId, Option<Vec<Use>>>,
}

impl Uses<'_> {
    fn within(&mut self, place: Place, walk: impl FnOnce(&mut Self)) {
        self.places.push(place);
        walk(self);
        self.places.pop();
    }
}

impl<'a> Visit<'a> for Uses<'_> {
    fn visit_identifier_reference(&mut self, identifier: &IdentifierReference<'a>) {
        let symbol = identifier
            .reference_id
            .get()
            .and_then(|reference| self.scoping.get_reference(reference).symbol_id());
        let Some(uses) = symbol.and_then(|symbol| self.constants.get_mut(&symbol)) else {
            return;
        };
        let mut bodies = self.places.iter().rev().filter_map(|place| match place {
            Place::Body(span) => Some(*span),
            Place::Outside => None,
        });
        match self.places.last() {
            Some(Place::Body(_)) => {
                if let Some(uses) = uses {
                    uses.push(Use {
                        span: identifier.span,
                        around: bodies.nth(1),
                    });
                }
            }
            _ => *uses = None,
        }
    }

    fn visit_function(&mut self, function: &Function<'a>, _: ScopeFlags) {
        self.visit_formal_parameters(&function.params);
        if let Some(body) = &function.body {
            self.within(Place::Body(body.span), |uses| {
                walk::walk_function_body(uses, body);
            });
        }
    }

    fn visit_arrow_function_expression(&mut self, arrow: &ArrowFunctionExpression<'a>) {
        self.visit_formal_parameters(&arrow.params);
        self.within(Place::Body(arrow.body.span), |uses| {
            walk::walk_function_body(uses, &arrow.body);
        });
    }

    fn visit_formal_parameters(&mut self, parameters: &FormalParameters<'a>) {
        self.within(Place::Outside, |uses| {
            walk::walk_formal_parameters(uses, parameters);
        });
    }

    fn visit_property_definition(&mut self, property: &PropertyDefinition<'a>) {
        self.within(Place::Outside, |uses| {
            walk::walk_property_definition(uses, property);
        });
    }

    fn visit_static_block(&mut self, block: &StaticBlock<'a>) {
        self.within(Place::Outside, |uses| walk::walk_static_block(uses, block));
    }
}

/// The module's constants whose every use is in a function's body.
pub(crate) fn constants(program: &Program<'_>, scoping: &Scoping) -> Vec<Constant> {
    let mut values = Vec::new();
    for statement in &program.body {
        let Statement::VariableDeclaration(declaration) = statement else {
            continue;
        };
        if declaration.kind != VariableDeclarationKind::Const {
            continue;
        }
        values.extend(declaration.declarations.iter().filter_map(|declarator| {
            let name = declarator.id.get_binding_identifier()?;
            let value = declarator.init.as_ref().filter(|value| fixed(value))?;
            Some((name.symbol_id(), value.span()))
        }));
    }
    // `eval` reads names no walk sees.
    if values.is_empty() || !is_module(program, scoping) || reads_global(scoping, &["eval"]) {
        return Vec::new();
    }
    let mut uses = Uses {
        scoping,
        places: Vec::new(),
        constants: values
            .iter()
            .map(|(symbol, _)| (*symbol, Some(Vec::new())))
            .collect(),
    };
    uses.visit_program(program);
    values
        .into_iter()
        .filter_map(|(symbol, value)| {
            let uses = uses.constants.remove(&symbol).flatten()?;
            // Every reference the bindings know of was walked.
            (uses.len() == scoping.get_resolved_references(symbol).count())
                .then_some(Constant { value, uses })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_semantic::SemanticBuilder;
    use oxc_span::SourceType;

    /// Each constant found: its value, and per use the text around it as
    /// `Use::around` says (empty where there is none).
    fn found(source: &str) -> Vec<(String, Vec<String>)> {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
        assert!(parsed.errors.is_empty(), "{source}: {:?}", parsed.errors);
        let semantic = SemanticBuilder::new().build(&parsed.program).semantic;
        let text = |span: Span| source[span.start as usize..span.end as usize].to_owned();
        constants(&parsed.program, semantic.scoping())
            .into_iter()
            .map(|constant| {
                let uses = constant
                    .uses
                    .iter()
                    .map(|used| used.around.map(text).unwrap_or_default())
                    .collect();
                (text(constant.value), uses)
            })
            .collect()
    }

    #[test]
    fn a_constant_used_in_functions_bodies_is_found_with_each_use() {
        assert_eq!(
            found(
                "const WORD = /a/;\nexport function f(x) { return WORD.test(x); }\nexport const g = (x) => { return () => WORD; };"
            ),
            [(
                "/a/".to_owned(),
                vec![String::new(), "{ return () => WORD; }".to_owned()]
            )]
        );
        // A method, a constructor and a function in a class's field run
        // their own bodies.
        assert_eq!(
            found(
                "const N = 1;\nexport class A { constructor() { N; } m() { return N; } f = () => N; }"
            )[0]
            .1
            .len(),
            3
        );
        // An overload has no body.
        assert_eq!(
            found(
                "const N = 1;\nexport function f(a: string): number;\nexport function f(a: unknown) { return N; }"
            )[0]
            .1
            .len(),
            1
        );
        // Another binding of the name is another's.
        assert_eq!(
            found("const N = 1;\nexport function f(N) { return N; }"),
            [("1".to_owned(), Vec::new())]
        );
        // Every value a literal or an operator over literals makes.
        for value in [
            "'a'",
            "`a${1}`",
            "true",
            "null",
            "-1",
            "60 * 1000",
            "1 && 2",
            "1 ? 2 : 3",
            "(1)",
            "1 as number",
            "1 satisfies number",
        ] {
            let source = format!("const N = {value};\nexport function f() {{ return N; }}");
            assert_eq!(found(&source).len(), 1, "{value}");
        }
        // CommonJS modules keep their names to themselves too.
        for file in [
            "const N = 1; exports.f = function () { return N; };",
            "const N = 1; module.exports = () => N;",
            "const N = 1; const a = require('a'); a(() => N);",
        ] {
            assert_eq!(found(file).len(), 1, "{file}");
        }
    }

    #[test]
    fn a_constant_read_where_no_body_s_run_tells_is_left_out() {
        for source in [
            // Read as the module loads, or by other modules.
            "const N = 1; export const M = N + 1;",
            "const N = 1; export { N };",
            "const N = 1; export default N;",
            "export const N = 1;",
            "const N = 1; export type T = typeof N;",
            "const N = 1; module.exports = { N };",
            // Before a body starts, or as an instance is made.
            "const N = 1; export function f(a = N) { return a; }",
            "const N = 1; export const f = (a = N) => a;",
            "const N = 1; export class A { a = N; }",
            "const N = 1; export class A { static { N; } }",
            "const N = 1; export class A { [N]() {} }",
            // Values that are made by running code, or that change.
            "const N = f(); export function f() { return N; }",
            "const N = 1 && f(); export function f() { return N; }",
            "const N = 1 ? f() : 2; export function f() { return N; }",
            "const N = 1 ? 2 : f(); export function f() { return N; }",
            "const N = [1]; export function f() { return N; }",
            "const N = { a: 1 }; export function f() { return N; }",
            "const N = () => 1; export function f() { return N; }",
            "const N = 1n; export function f() { return N; }",
            "const N = 'a' in {}; export function f() { return N; }",
            "const N = delete 1; export function f() { return N; }",
            "let N = 1; export function f() { return N; }",
            "const [N] = 'a'; export function f() { return N; }",
            // Names a reader the walk cannot see may take.
            "const N = 1; export function f() { return N + eval('N'); }",
            "const N = 1; function f() { return N; }",
        ] {
            assert_eq!(found(source), [], "{source}");
        }
    }
}
