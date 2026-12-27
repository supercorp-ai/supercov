//! The rules for statements: what a function gives back, what is left out,
//! loops that do not start, and who may call a method.

use mago_span::HasSpan;
use mago_syntax::ast::{
    Call, Clone, DoWhile, Expression, ExpressionStatement, For, Foreach, Hint, Instantiation,
    Literal, Match, MatchArm, Method, Modifier, Node, PartialApplication, Return, Statement,
    Switch, Throw, Try, UnaryPrefixOperator, While,
};

use super::tree::{function_name, is_single_operand, tight, tightness, variable_name};
use super::{Kind, Walker, is_null};
use crate::php_instrumenter::{range, unparenthesized};

/// The functions whose call is not left out: what one frees, the end of the
/// process frees as well, and an `assert` is a test of its own.
const KEPT: &[&[u8]] = &[
    b"assert",
    b"closedir",
    b"curl_close",
    b"curl_multi_close",
    b"fclose",
    b"mysqli_close",
    b"mysqli_free_result",
    b"openssl_free_key",
    b"socket_close",
];

/// The methods PHP calls by itself, which it wants to be public.
const MAGIC: &[&str] = &[
    "__construct",
    "__destruct",
    "__call",
    "__callstatic",
    "__get",
    "__set",
    "__isset",
    "__unset",
    "__sleep",
    "__wakeup",
    "__tostring",
    "__set_state",
    "__clone",
    "__invoke",
    "__debuginfo",
    "__serialize",
    "__unserialize",
];

/// What one of several things takes with it when it is left out: up to the
/// next one, or for the last from the one before.
fn without(all: &[(usize, usize)], index: usize) -> (usize, usize) {
    let (start, end) = all[index];
    match all.get(index + 1) {
        Some(next) => (start, next.0),
        None => (all[index - 1].1, end),
    }
}

/// The types of a `catch`, in the order they are written.
fn caught(hint: &Hint) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut open = vec![hint];
    loop {
        match open.pop() {
            Some(Hint::Union(union)) => open.extend([union.right, union.left]),
            Some(hint) => found.push(range(hint)),
            None => return found,
        }
    }
}

/// Whether there is more in a block than a `;`.
fn does_something(statements: &[Statement]) -> bool {
    statements
        .iter()
        .any(|statement| !matches!(statement, Statement::Noop(_)))
}

impl<'ast, 'arena> Walker<'_, 'ast, 'arena> {
    pub(super) fn returned(&mut self, statement: &'ast Return<'arena>) {
        let whole = range(statement);
        // What ends the statement stays: it can be `?>`.
        let edit = (whole.0, range(&statement.terminator).0);
        let value = statement.value;
        let nothing = value.is_none_or(is_null);
        let scope = self.scope();
        let typed = scope.is_some_and(|scope| scope.returns.is_some());
        let void = scope.is_some_and(|scope| scope.returns("void"));
        let array = scope.is_some_and(|scope| scope.returns("array"));
        // A plain type says what must come back.
        let can_be_null = scope.is_none_or(|scope| {
            scope.returns.is_none_or(|hint| {
                matches!(
                    hint,
                    Hint::Nullable(_) | Hint::Union(_) | Hint::Intersection(_)
                )
            })
        });
        if void || (!typed && !nothing) {
            self.removed("ReturnRemoval", whole, edit);
        } else {
            // Only if something is left for the function to do.
            self.if_more_follows("ReturnRemoval", whole, edit);
        }
        let Some(value) = value else {
            return;
        };
        let at = range(value);
        let written = unparenthesized(value);
        if array && let Expression::Variable(_) = written {
            let name = self.source_of(written);
            let text = [
                b"count(",
                name,
                b") > 1 ? array_slice(",
                name,
                b", 0, 1, true) : ",
                name,
            ]
            .concat();
            self.instead("ArrayOneItem", at, &text, tight::CONDITIONAL);
        }
        let (number, negative) = match written {
            Expression::UnaryPrefix(unary)
                if matches!(unary.operator, UnaryPrefixOperator::Negation(_)) =>
            {
                (unparenthesized(unary.operand), true)
            }
            written => (written, false),
        };
        let negated = match number {
            Expression::Literal(Literal::Float(float)) => {
                (float.value.0 != 0.0).then_some("FloatNegation")
            }
            Expression::Literal(Literal::Integer(integer)) => match integer.value {
                Some(0) => None,
                Some(value) if i64::try_from(value).is_ok() => Some("IntegerNegation"),
                _ => Some("FloatNegation"),
            },
            _ => None,
        };
        if let Some(mutator) = negated {
            let sign: &[u8] = if negative { b"" } else { b"-" };
            let text = [sign, self.source_of(number)].concat();
            self.instead(mutator, at, &text, tight::UNARY);
        }
        if !can_be_null {
            return;
        }
        let nothing = match written {
            Expression::Call(Call::Function(_))
            | Expression::PartialApplication(PartialApplication::Function(_)) => "FunctionCall",
            Expression::Instantiation(Instantiation {
                class:
                    Expression::Identifier(_)
                    | Expression::Self_(_)
                    | Expression::Static(_)
                    | Expression::Parent(_),
                ..
            }) => "NewObject",
            Expression::AnonymousClass(_) => "NewObject",
            _ => {
                if variable_name(written) == Some(b"$this") {
                    self.instead("This", at, b"null", tight::ATOM);
                }
                return;
            }
        };
        // What ends the statement stays: it can be `?>`.
        let text = [self.source_of(written), b"; return null"].concat();
        let shown = [text.as_slice(), b";"].concat();
        self.found(nothing, whole, Kind::Code(shown), (whole.0, at.1), text);
    }

    /// A call that is a statement, left out.
    pub(super) fn statement(&mut self, statement: &'ast ExpressionStatement<'arena>) {
        let mutator = match unparenthesized(statement.expression) {
            Expression::Call(Call::Function(call)) => {
                if function_name(call.function).is_some_and(|name| KEPT.contains(&name.as_slice()))
                {
                    return;
                }
                "FunctionCallRemoval"
            }
            Expression::Call(_) => "MethodCallRemoval",
            _ => return,
        };
        let whole = range(statement);
        // What ends the statement stays: it can be `?>`.
        self.removed(mutator, whole, (whole.0, range(&statement.terminator).0));
    }

    pub(super) fn while_loop(&mut self, statement: &'ast While<'arena>) {
        self.never("While_", range(statement.condition));
    }

    pub(super) fn do_while_loop(&mut self, statement: &'ast DoWhile<'arena>) {
        self.never("DoWhile", range(statement.condition));
    }

    pub(super) fn for_loop(&mut self, statement: &'ast For<'arena>) {
        let conditions = statement.conditions.as_slice();
        if let (Some(first), Some(last)) = (conditions.first(), conditions.last()) {
            self.never("For_", (range(*first).0, range(*last).1));
        } else {
            // `for (;;)` has no condition to show.
            let at = range(&statement.conditions_semicolon).0;
            let header = (
                range(&statement.left_parenthesis).0,
                range(&statement.right_parenthesis).1,
            );
            let shown = [
                &self.source[header.0..at],
                b"false",
                &self.source[at..header.1],
            ]
            .concat();
            self.found(
                "For_",
                header,
                Kind::Code(shown),
                (at, at),
                b"false".to_vec(),
            );
        }
    }

    /// A loop whose condition does not hold.
    fn never(&mut self, mutator: &'static str, condition: (usize, usize)) {
        self.instead(mutator, condition, b"false", tight::ATOM);
    }

    pub(super) fn foreach_loop(&mut self, statement: &'ast Foreach<'arena>) {
        self.instead("Foreach_", range(statement.expression), b"[]", tight::ATOM);
    }

    /// The condition of an `if` or an `elseif` the other way around.
    pub(super) fn condition(&mut self, mutator: &'static str, condition: &Expression) {
        if is_single_operand(unparenthesized(condition)) {
            let text = [b"!", self.source_of(condition)].concat();
            self.instead(mutator, range(condition), &text, tight::NOT);
        }
    }

    /// `case 1:` left out where its statements are another's as well.
    pub(super) fn switch(&mut self, statement: &'ast Switch<'arena>) {
        let mut shared = false;
        for case in statement.body.cases() {
            let empty = !does_something(case.statements());
            if empty || shared {
                let label = (range(case).0, range(case.separator()).1);
                self.removed("SharedCaseRemoval", label, label);
            }
            shared = empty;
        }
    }

    /// An arm of a `match` left out, or one of its conditions.
    pub(super) fn choose(&mut self, expression: &'ast Match<'arena>) {
        let arms = expression.arms.as_slice();
        if arms.len() < 2 {
            return;
        }
        let ranges = arms.iter().map(range).collect::<Vec<_>>();
        arms.iter().enumerate().for_each(|(index, arm)| {
            let conditions = match arm {
                MatchArm::Expression(arm) => arm.conditions.as_slice(),
                MatchArm::Default(_) => &[],
            };
            if conditions.len() < 2 {
                self.removed("MatchArmRemoval", ranges[index], without(&ranges, index));
                return;
            }
            let conditions = conditions.iter().map(|each| range(*each));
            let conditions = conditions.collect::<Vec<_>>();
            conditions.iter().enumerate().for_each(|(at, condition)| {
                self.removed("MatchArmRemoval", *condition, without(&conditions, at));
            });
        });
    }

    pub(super) fn attempt(&mut self, statement: &'ast Try<'arena>) {
        let clauses = statement.catch_clauses.as_slice();
        for clause in clauses {
            let types = caught(&clause.hint);
            if types.len() > 1 {
                (0..types.len()).for_each(|index| {
                    self.removed("Catch_", types[index], without(&types, index));
                });
            }
            if clauses.len() > 1 && does_something(clause.block.statements.as_slice()) {
                self.removed("CatchBlockRemoval", range(clause), range(clause));
            }
        }
        let Some(finally) = &statement.finally_clause else {
            return;
        };
        let whole = range(statement);
        let block = self.source_of(&finally.block);
        if clauses.is_empty() {
            let text = [self.source_of(&statement.block), b" ", block].concat();
            let shown = [
                inside(self.source_of(&statement.block)),
                b" ",
                inside(block),
            ]
            .concat();
            self.found("UnwrapFinally", whole, Kind::Code(shown), whole, text);
        } else {
            self.removed("Finally_", range(finally), range(finally));
            // Its statements come after all the others, unless one throws.
            let shown = Kind::Code(inside(block).to_vec());
            let keyword = range(&finally.finally);
            self.found("UnwrapFinally", range(finally), shown, keyword, Vec::new());
        }
    }

    /// `break` for `continue`, and the other way around. In a `switch` the two
    /// are the same.
    pub(super) fn leave_loop(
        &mut self,
        mutator: &'static str,
        node: &impl HasSpan,
        level: Option<&Expression>,
        to: &'static str,
    ) {
        if matches!(
            self.around.parent(),
            Some(Node::SwitchExpressionCase(_) | Node::SwitchDefaultCase(_))
        ) {
            return;
        }
        let whole = range(node);
        let written = if to == "break" { "continue" } else { "break" };
        let end = level.map_or(whole.0 + written.len(), |level| range(level).1);
        self.found(
            mutator,
            whole,
            Kind::Code([to.as_bytes(), b";"].concat()),
            (whole.0, end),
            to.as_bytes().to_vec(),
        );
    }

    /// What would be thrown, made and not thrown. Not where all else is
    /// refused: nothing tests that code.
    pub(super) fn throw(&mut self, throw: &'ast Throw<'arena>) {
        let refused = match self.around.parent() {
            Some(Node::MatchDefaultArm(_)) => true,
            Some(Node::ExpressionStatement(_)) => {
                matches!(self.around.grandparent(), Some(Node::SwitchDefaultCase(_)))
            }
            _ => false,
        };
        if !refused {
            self.only("Throw_", range(throw), throw.exception);
        }
    }

    pub(super) fn copy(&mut self, clone: &'ast Clone<'arena>) {
        self.only("CloneRemoval", range(clone), clone.object);
    }

    /// `->` for `?->`.
    pub(super) fn unsafely(
        &mut self,
        mutator: &'static str,
        node: &impl HasSpan,
        arrow: &impl HasSpan,
    ) {
        let arrow = range(arrow);
        self.found(
            mutator,
            range(node),
            Kind::Operator(arrow, "->"),
            arrow,
            b"->".to_vec(),
        );
    }

    /// A public method made protected, or a protected one private, where PHP
    /// takes that: not if a class or an interface above says more.
    pub(super) fn method(&mut self, method: &'ast Method<'arena>) {
        let class = self.classes.last().expect("a method is in its class");
        let written = |wanted: fn(&Modifier) -> bool| {
            method.modifiers.iter().find(|modifier| wanted(modifier))
        };
        if written(|modifier| modifier.is_private()).is_some() {
            return;
        }
        let name = String::from_utf8_lossy(method.name.value).to_ascii_lowercase();
        let Ok(above) = self.declared.above(&class.parents, &name) else {
            return;
        };
        let start = method
            .modifiers
            .first()
            .map_or_else(|| range(&method.function).0, |modifier| range(modifier).0);
        let whole = (start, range(&method.name).1);
        if let Some(protected) = written(|modifier| modifier.is_protected()) {
            let is_final = class.is_final || written(|modifier| modifier.is_final()).is_some();
            if above.is_none() && !is_final {
                let token = range(protected);
                self.found(
                    "ProtectedVisibility",
                    whole,
                    Kind::Operator(token, "private"),
                    token,
                    b"private".to_vec(),
                );
            }
            return;
        }
        if MAGIC.contains(&name.as_str()) || above == Some(super::classes::Visibility::Public) {
            return;
        }
        if let Some(public) = written(|modifier| modifier.is_public()) {
            let token = range(public);
            self.found(
                "PublicVisibility",
                whole,
                Kind::Operator(token, "protected"),
                token,
                b"protected".to_vec(),
            );
        } else {
            // Public because nothing else is said.
            let shown = [b"protected ", &self.source[whole.0..whole.1]].concat();
            self.found(
                "PublicVisibility",
                whole,
                Kind::Code(shown),
                (start, start),
                b"protected ".to_vec(),
            );
        }
    }

    /// An expression that comes to one of its parts.
    pub(super) fn only(&mut self, mutator: &'static str, whole: (usize, usize), part: &Expression) {
        let part = unparenthesized(part);
        let text = self.source_of(part);
        self.instead(mutator, whole, text, tightness(part));
    }
}

/// A block's statements without its braces.
fn inside(block: &[u8]) -> &[u8] {
    block[1..block.len() - 1].trim_ascii()
}
