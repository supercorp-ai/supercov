//! What a rule asks about the place of a node, and how code is written there.
//!
//! Infection's rules read PHP-Parser's tree, which has fewer nodes than
//! mago's: a pair of parentheses is none, and neither is what says only
//! which kind of expression, argument or statement follows. [`Around`] looks
//! past those, so "the parent" means here what it means there.

use mago_syntax::ast::{
    Access, ArrayElement, Assignment, Binary, BinaryOperator, Call, Construct, Expression, Literal,
    Node, UnaryPrefixOperator,
};

use crate::php_instrumenter::range;

/// Source code, which PHP takes as bytes.
pub(super) type Text = Vec<u8>;

/// How tightly an expression holds together where nothing is in parentheses,
/// the loosest first, and how tight a place asks it to be.
pub(super) mod tight {
    /// A place anything can stand in: an argument, a statement.
    pub(crate) const ANYTHING: u8 = 0;
    /// `print`, `yield`, `throw`, `fn`: all that follows is theirs.
    pub(crate) const PREFIX: u8 = 1;
    pub(crate) const LOW_OR: u8 = 2;
    pub(crate) const LOW_XOR: u8 = 3;
    pub(crate) const LOW_AND: u8 = 4;
    pub(crate) const ASSIGNMENT: u8 = 5;
    pub(crate) const CONDITIONAL: u8 = 6;
    pub(crate) const COALESCE: u8 = 7;
    pub(crate) const OR: u8 = 8;
    pub(crate) const AND: u8 = 9;
    pub(crate) const BIT_OR: u8 = 10;
    pub(crate) const BIT_XOR: u8 = 11;
    pub(crate) const BIT_AND: u8 = 12;
    pub(crate) const EQUALITY: u8 = 13;
    pub(crate) const COMPARISON: u8 = 14;
    pub(crate) const PIPE: u8 = 15;
    pub(crate) const CONCAT: u8 = 16;
    pub(crate) const SHIFT: u8 = 17;
    pub(crate) const SUM: u8 = 18;
    pub(crate) const PRODUCT: u8 = 19;
    pub(crate) const NOT: u8 = 20;
    pub(crate) const INSTANCEOF: u8 = 21;
    pub(crate) const UNARY: u8 = 22;
    pub(crate) const POWER: u8 = 23;
    pub(crate) const CLONE: u8 = 24;
    pub(crate) const ATOM: u8 = 25;
    /// What `->`, `[` and `(` can follow.
    pub(crate) const REACHED_INTO: u8 = 26;
}

/// How tightly the operands of an operator hold to it.
pub(super) fn strength(operator: &BinaryOperator) -> u8 {
    match operator {
        BinaryOperator::LowOr(_) => tight::LOW_OR,
        BinaryOperator::LowXor(_) => tight::LOW_XOR,
        BinaryOperator::LowAnd(_) => tight::LOW_AND,
        BinaryOperator::NullCoalesce(_) => tight::COALESCE,
        BinaryOperator::Or(_) => tight::OR,
        BinaryOperator::And(_) => tight::AND,
        BinaryOperator::BitwiseOr(_) => tight::BIT_OR,
        BinaryOperator::BitwiseXor(_) => tight::BIT_XOR,
        BinaryOperator::BitwiseAnd(_) => tight::BIT_AND,
        BinaryOperator::Equal(_)
        | BinaryOperator::NotEqual(_)
        | BinaryOperator::AngledNotEqual(_)
        | BinaryOperator::Identical(_)
        | BinaryOperator::NotIdentical(_)
        | BinaryOperator::Spaceship(_) => tight::EQUALITY,
        BinaryOperator::LessThan(_)
        | BinaryOperator::LessThanOrEqual(_)
        | BinaryOperator::GreaterThan(_)
        | BinaryOperator::GreaterThanOrEqual(_) => tight::COMPARISON,
        BinaryOperator::StringConcat(_) => tight::CONCAT,
        BinaryOperator::LeftShift(_) | BinaryOperator::RightShift(_) => tight::SHIFT,
        BinaryOperator::Addition(_) | BinaryOperator::Subtraction(_) => tight::SUM,
        BinaryOperator::Multiplication(_)
        | BinaryOperator::Division(_)
        | BinaryOperator::Modulo(_) => tight::PRODUCT,
        BinaryOperator::Instanceof(_) => tight::INSTANCEOF,
        BinaryOperator::Exponentiation(_) => tight::POWER,
    }
}

/// How tight the operands of an operator of this strength have to be, the
/// left one and the right one: of two of the same strength the left one goes
/// first, except `**` and `??`, and two comparisons do not follow each other.
pub(super) fn operands(strength: u8) -> (u8, u8) {
    match strength {
        tight::POWER | tight::COALESCE => (strength + 1, strength),
        tight::EQUALITY | tight::COMPARISON => (strength + 1, strength + 1),
        _ => (strength, strength + 1),
    }
}

/// How tightly an expression holds together as it is written.
pub(super) fn tightness(expression: &Expression) -> u8 {
    match expression {
        Expression::Binary(binary) => strength(&binary.operator),
        Expression::Pipe(_) => tight::PIPE,
        Expression::UnaryPrefix(unary) => match unary.operator {
            UnaryPrefixOperator::Not(_) => tight::NOT,
            UnaryPrefixOperator::Reference(_) => tight::PREFIX,
            _ => tight::UNARY,
        },
        Expression::Assignment(_) => tight::ASSIGNMENT,
        Expression::Conditional(_) => tight::CONDITIONAL,
        Expression::Clone(_) => tight::CLONE,
        Expression::Throw(_)
        | Expression::Yield(_)
        | Expression::ArrowFunction(_)
        | Expression::Construct(
            Construct::Print(_)
            | Construct::Include(_)
            | Construct::IncludeOnce(_)
            | Construct::Require(_)
            | Construct::RequireOnce(_),
        ) => tight::PREFIX,
        Expression::Variable(_)
        | Expression::ArrayAccess(_)
        | Expression::ArrayAppend(_)
        | Expression::Access(_)
        | Expression::Call(_)
        | Expression::Parenthesized(_)
        | Expression::Array(_)
        | Expression::LegacyArray(_)
        | Expression::Literal(Literal::String(_)) => tight::REACHED_INTO,
        _ => tight::ATOM,
    }
}

/// `text` in parentheses if its place asks for something tighter.
pub(super) fn fitted(text: &[u8], tightness: u8, place: u8) -> Text {
    if tightness < place {
        [b"(", text, b")"].concat()
    } else {
        text.to_vec()
    }
}

/// Whether PHP-Parser's tree has no such node.
fn is_wrapper(node: &Node) -> bool {
    matches!(
        node,
        Node::Statement(_)
            | Node::Expression(_)
            | Node::Parenthesized(_)
            | Node::Call(_)
            | Node::PartialApplication(_)
            | Node::Access(_)
            | Node::Literal(_)
            | Node::Construct(_)
            | Node::Yield(_)
            | Node::Variable(_)
            | Node::CompositeString(_)
            | Node::StringPart(_)
            | Node::BracedExpressionStringPart(_)
            | Node::ArgumentList(_)
            | Node::PartialArgumentList(_)
            | Node::Argument(_)
            | Node::PartialArgument(_)
            | Node::ArrayElement(_)
            | Node::MatchArm(_)
            | Node::SwitchBody(_)
            | Node::SwitchBraceDelimitedBody(_)
            | Node::SwitchColonDelimitedBody(_)
            | Node::SwitchCase(_)
            | Node::IfBody(_)
            | Node::IfStatementBody(_)
            | Node::IfColonDelimitedBody(_)
            | Node::WhileBody(_)
            | Node::WhileColonDelimitedBody(_)
            | Node::ForBody(_)
            | Node::ForColonDelimitedBody(_)
            | Node::ForeachBody(_)
            | Node::ForeachColonDelimitedBody(_)
            | Node::ForeachTarget(_)
            | Node::ForeachValueTarget(_)
            | Node::ForeachKeyValueTarget(_)
            | Node::ClassLikeMemberSelector(_)
            | Node::ClassLikeMemberExpressionSelector(_)
            | Node::FunctionLikeParameterList(_)
            | Node::FunctionLikeParameterDefaultValue(_)
    )
}

/// The nodes around the one being read, the file first.
#[derive(Default)]
pub(super) struct Around<'ast, 'arena> {
    nodes: Vec<Node<'ast, 'arena>>,
}

impl<'ast, 'arena> Around<'ast, 'arena> {
    pub(super) fn enter(&mut self, node: Node<'ast, 'arena>) {
        self.nodes.push(node);
    }

    pub(super) fn leave(&mut self) {
        self.nodes.pop();
    }

    /// The nodes around that PHP-Parser's tree has too, the closest first.
    pub(super) fn parents(&self) -> impl Iterator<Item = Node<'ast, 'arena>> + '_ {
        self.nodes
            .iter()
            .rev()
            .filter(|node| !is_wrapper(node))
            .copied()
    }

    pub(super) fn parent(&self) -> Option<Node<'ast, 'arena>> {
        self.parents().next()
    }

    pub(super) fn grandparent(&self) -> Option<Node<'ast, 'arena>> {
        self.parents().nth(1)
    }

    /// How tight the place asks an expression to be that begins at `at`.
    pub(super) fn place(&self, at: usize) -> u8 {
        let closest = self
            .nodes
            .iter()
            .rev()
            .find(|node| matches!(node, Node::Parenthesized(_)) || !is_wrapper(node));
        let begins = |expression: &Expression| {
            let (start, end) = range(expression);
            start <= at && at < end
        };
        match closest {
            Some(Node::Binary(binary)) => {
                let (left, right) = operands(strength(&binary.operator));
                if begins(binary.lhs) { left } else { right }
            }
            Some(Node::Pipe(pipe)) => {
                if begins(pipe.input) {
                    tight::PIPE
                } else {
                    tight::PIPE + 1
                }
            }
            Some(Node::UnaryPrefix(unary)) => match unary.operator {
                UnaryPrefixOperator::Not(_) => tight::NOT,
                _ => tight::UNARY,
            },
            Some(Node::Conditional(conditional)) => {
                if conditional.then.is_some_and(begins) {
                    tight::ANYTHING
                } else {
                    tight::CONDITIONAL + 1
                }
            }
            Some(Node::Assignment(_)) => tight::ASSIGNMENT,
            Some(Node::Clone(_)) => tight::CLONE,
            Some(
                Node::PrintConstruct(_)
                | Node::IncludeConstruct(_)
                | Node::IncludeOnceConstruct(_)
                | Node::RequireConstruct(_)
                | Node::RequireOnceConstruct(_)
                | Node::YieldValue(_)
                | Node::YieldPair(_)
                | Node::YieldFrom(_),
            ) => tight::ASSIGNMENT,
            Some(Node::ArrayAccess(access)) if begins(access.array) => tight::REACHED_INTO,
            Some(
                Node::PropertyAccess(_)
                | Node::NullSafePropertyAccess(_)
                | Node::StaticPropertyAccess(_)
                | Node::ClassConstantAccess(_)
                | Node::MethodCall(_)
                | Node::NullSafeMethodCall(_)
                | Node::StaticMethodCall(_)
                | Node::FunctionCall(_)
                | Node::Instantiation(_),
            ) => tight::REACHED_INTO,
            _ => tight::ANYTHING,
        }
    }
}

/// The function a call names, in lower case and from the root namespace.
pub(super) fn function_name(function: &Expression) -> Option<Text> {
    let Expression::Identifier(identifier) = function else {
        return None;
    };
    let written = identifier.value();
    Some(
        written
            .strip_prefix(b"\\")
            .unwrap_or(written)
            .to_ascii_lowercase(),
    )
}

/// The function `node` calls, if it is a call of one by its name.
pub(super) fn called(node: Option<Node>) -> Option<Text> {
    match node {
        Some(Node::FunctionCall(call)) => function_name(call.function),
        _ => None,
    }
}

/// An array's elements, however it is written.
pub(super) fn elements<'b, 'arena>(
    node: Node<'b, 'arena>,
) -> Option<(&'b [ArrayElement<'arena>], (usize, usize))> {
    match node {
        Node::Array(array) => Some((array.elements.as_slice(), range(&array.right_bracket))),
        Node::LegacyArray(array) => {
            Some((array.elements.as_slice(), range(&array.right_parenthesis)))
        }
        _ => None,
    }
}

/// How many values a `[$a, $b]` or `list($a, $b)` takes an array apart into.
pub(super) fn taken_apart(assignment: &Assignment) -> Option<usize> {
    if !assignment.operator.is_assign() {
        return None;
    }
    match assignment.lhs {
        Expression::Array(array) => Some(array.elements.len()),
        Expression::List(list) => Some(list.elements.len()),
        _ => None,
    }
}

/// Whether Infection's rules call an expression a single operand: what reads
/// as well with a `!` before it.
pub(super) fn is_single_operand(expression: &Expression) -> bool {
    matches!(
        expression,
        Expression::Variable(_)
            | Expression::ArrayAccess(_)
            | Expression::Call(Call::Function(_) | Call::Method(_) | Call::StaticMethod(_))
            | Expression::Access(Access::ClassConstant(_))
    )
}

/// The name of a variable that is written plainly, `$` included.
pub(super) fn variable_name<'arena>(expression: &Expression<'arena>) -> Option<&'arena [u8]> {
    match expression {
        Expression::Variable(mago_syntax::ast::Variable::Direct(variable)) => Some(variable.name),
        _ => None,
    }
}

/// Whether a node is one of the comparisons of size: `<`, `<=`, `>`, `>=`.
pub(super) fn compares_size(binary: &Binary) -> bool {
    strength(&binary.operator) == tight::COMPARISON
}

/// Whether a node is a comparison, `<=>` apart.
pub(super) fn compares(binary: &Binary) -> bool {
    compares_size(binary) || (binary.operator.is_equality() && !is_spaceship(binary))
}

pub(super) fn is_spaceship(binary: &Binary) -> bool {
    matches!(binary.operator, BinaryOperator::Spaceship(_))
}
