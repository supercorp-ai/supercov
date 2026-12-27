//! The rules for operators: arithmetic, comparisons, logic, assignments and
//! casts.

use mago_syntax::ast::{
    Assignment, AssignmentOperator, Binary, BinaryOperator, Conditional, Expression, Literal, Node,
    UnaryPrefix, UnaryPrefixOperator,
};

use super::tree::{
    self, Text, fitted, is_single_operand, operands, strength, tight, tightness, variable_name,
};
use super::{Kind, Walker};
use crate::php_instrumenter::{range, unparenthesized};

/// Whether a number is one or minus one, which multiplying and dividing by
/// come to the same.
fn is_one(expression: &Expression) -> bool {
    let expression = match unparenthesized(expression) {
        Expression::UnaryPrefix(unary)
            if matches!(unary.operator, UnaryPrefixOperator::Negation(_)) =>
        {
            unparenthesized(unary.operand)
        }
        expression => expression,
    };
    number(expression) == Some(1.0)
}

/// The value of a number that is written as one.
fn number(expression: &Expression) -> Option<f64> {
    match unparenthesized(expression) {
        Expression::Literal(Literal::Integer(integer)) => integer.value.map(|value| value as f64),
        Expression::Literal(Literal::Float(float)) => Some(float.value.0),
        _ => None,
    }
}

fn is_array(expression: &Expression) -> bool {
    matches!(
        unparenthesized(expression),
        Expression::Array(_) | Expression::LegacyArray(_)
    )
}

/// Whether an expression is written `true` or `false`.
fn is_boolean(expression: &Expression) -> bool {
    match unparenthesized(expression) {
        Expression::Literal(Literal::True(_) | Literal::False(_)) => true,
        Expression::ConstantAccess(constant) => super::root_boolean(constant).is_some(),
        _ => false,
    }
}

/// The two sides of an expression that is `operator` of two, by which of
/// "and" and "or" it is.
fn joined<'b, 'arena>(
    expression: &'b Expression<'arena>,
    and: Option<bool>,
) -> Option<&'b Binary<'arena>> {
    match unparenthesized(expression) {
        Expression::Binary(binary) => {
            let written = match binary.operator {
                BinaryOperator::And(_) => true,
                BinaryOperator::Or(_) => false,
                _ => return None,
            };
            (and.is_none_or(|and| and == written)).then_some(binary)
        }
        _ => None,
    }
}

/// The operands of a chain of `&&` or of `||`, in the order they are written.
/// `and` is which of the two, or none for both.
fn chain<'b, 'arena>(root: &'b Binary<'arena>, and: Option<bool>) -> Vec<&'b Expression<'arena>> {
    let mut found = Vec::new();
    let mut open = vec![root.rhs, root.lhs];
    loop {
        let Some(expression) = open.pop() else {
            return found;
        };
        match joined(expression, and) {
            Some(binary) => open.extend([binary.rhs, binary.lhs]),
            None => found.push(expression),
        }
    }
}

/// What is tested in `$x instanceof C`: the variable, and the class.
fn tested<'b, 'arena>(
    expression: &'b Expression<'arena>,
) -> Option<(&'arena [u8], &'b Expression<'arena>)> {
    match unparenthesized(expression) {
        Expression::Binary(binary) if matches!(binary.operator, BinaryOperator::Instanceof(_)) => {
            Some((variable_name(unparenthesized(binary.lhs))?, binary.rhs))
        }
        _ => None,
    }
}

/// `$x` and `5` of `$x < 5` and of `5 > $x`.
fn compared<'arena>(binary: &Binary<'arena>) -> Option<(&'arena [u8], f64)> {
    let (left, right) = (unparenthesized(binary.lhs), unparenthesized(binary.rhs));
    match (variable_name(left), number(left)) {
        (Some(name), _) => Some((name, number(right)?)),
        (None, Some(value)) => Some((variable_name(right)?, value)),
        (None, None) => None,
    }
}

impl<'ast, 'arena> Walker<'_, 'ast, 'arena> {
    /// The current operation with another operator: its token, or all of it
    /// where what is around the token has to go in parentheses.
    fn swap(&mut self, binary: &Binary, mutator: &'static str, to: &'static str, strong: u8) {
        let (start, end) = range(binary);
        let token = range(&binary.operator);
        let (left, right) = operands(strong);
        let fits = tightness(binary.lhs) >= left
            && tightness(binary.rhs) >= right
            && strong >= self.around.place(start);
        let (edit, text) = if fits {
            (token, to.as_bytes().to_vec())
        } else {
            let text = [
                self.piece(binary.lhs, left).as_slice(),
                b" ",
                to.as_bytes(),
                b" ",
                &self.piece(binary.rhs, right),
            ]
            .concat();
            ((start, end), self.fit(start, &text, strong))
        };
        self.found(mutator, (start, end), Kind::Operator(token, to), edit, text);
    }

    pub(super) fn binary(&mut self, binary: &'ast Binary<'arena>) {
        use BinaryOperator as Op;
        // A comparison that chooses between two answers, which the rule for
        // `? :` swaps: that comes to the same.
        let chosen = matches!(self.around.parent(), Some(Node::Conditional(_)));
        let negate = |walker: &mut Self, mutator, to, strong| {
            if !chosen {
                walker.swap(binary, mutator, to, strong);
            }
        };
        match &binary.operator {
            Op::BitwiseAnd(_) => self.swap(binary, "BitwiseAnd", "|", tight::BIT_OR),
            Op::BitwiseOr(_) => self.swap(binary, "BitwiseOr", "&", tight::BIT_AND),
            Op::BitwiseXor(_) => self.swap(binary, "BitwiseXor", "&", tight::BIT_AND),
            Op::LeftShift(_) => self.swap(binary, "ShiftLeft", ">>", tight::SHIFT),
            Op::RightShift(_) => self.swap(binary, "ShiftRight", "<<", tight::SHIFT),
            Op::Subtraction(_) => self.swap(binary, "Minus", "+", tight::SUM),
            Op::Modulo(_) => self.swap(binary, "Modulus", "*", tight::PRODUCT),
            Op::Exponentiation(_) => self.swap(binary, "Exponentiation", "/", tight::PRODUCT),
            Op::Addition(_) => {
                if !is_array(binary.lhs) && !is_array(binary.rhs) {
                    self.swap(binary, "Plus", "-", tight::SUM);
                }
            }
            Op::Division(_) => {
                if !is_one(binary.lhs) && !is_one(binary.rhs) {
                    self.swap(binary, "Division", "*", tight::PRODUCT);
                }
            }
            Op::Multiplication(_) => {
                if !is_one(binary.lhs) && !is_one(binary.rhs) && !self.returned_as_an_integer() {
                    self.swap(binary, "Multiplication", "/", tight::PRODUCT);
                }
            }
            Op::Equal(_) => {
                if matches!(unparenthesized(binary.lhs), Expression::Variable(_)) {
                    self.swap(binary, "AssignmentEqual", "=", tight::ASSIGNMENT);
                }
                negate(self, "Equal", "!=", tight::EQUALITY);
            }
            Op::NotEqual(_) | Op::AngledNotEqual(_) => {
                negate(self, "NotEqual", "==", tight::EQUALITY);
            }
            Op::Identical(_) => negate(self, "Identical", "!==", tight::EQUALITY),
            Op::NotIdentical(_) => negate(self, "NotIdentical", "===", tight::EQUALITY),
            Op::LessThan(_) => {
                self.swap(binary, "LessThan", "<=", tight::COMPARISON);
                negate(self, "LessThanNegotiation", ">=", tight::COMPARISON);
            }
            Op::LessThanOrEqual(_) => {
                self.swap(binary, "LessThanOrEqualTo", "<", tight::COMPARISON);
                negate(self, "LessThanOrEqualToNegotiation", ">", tight::COMPARISON);
            }
            Op::GreaterThan(_) => {
                self.swap(binary, "GreaterThan", ">=", tight::COMPARISON);
                negate(self, "GreaterThanNegotiation", "<=", tight::COMPARISON);
            }
            Op::GreaterThanOrEqual(_) => {
                self.swap(binary, "GreaterThanOrEqualTo", ">", tight::COMPARISON);
                negate(
                    self,
                    "GreaterThanOrEqualToNegotiation",
                    "<",
                    tight::COMPARISON,
                );
            }
            Op::And(_) => self.and(binary),
            Op::Or(_) => self.or(binary),
            Op::LowAnd(_) => self.swap(binary, "LogicalLowerAnd", "or", tight::LOW_OR),
            Op::LowOr(_) => self.swap(binary, "LogicalLowerOr", "and", tight::LOW_AND),
            Op::NullCoalesce(_) => self.coalesce(binary),
            Op::StringConcat(_) => self.concatenation(binary),
            Op::Spaceship(_) => self.spaceship(binary),
            Op::Instanceof(_) => self.instance(binary),
            Op::LowXor(_) => {}
        }
    }

    /// Whether the current expression is what a method that returns `int`
    /// returns: a quotient of two integers often is none.
    fn returned_as_an_integer(&self) -> bool {
        matches!(self.around.parent(), Some(Node::Return(_)))
            && self
                .scope()
                .is_some_and(|scope| scope.method && scope.returns("int"))
    }

    fn and(&mut self, binary: &'ast Binary<'arena>) {
        self.swap(binary, "LogicalAnd", "||", tight::OR);
        self.chained(
            binary,
            true,
            [
                "LogicalAndNegation",
                "LogicalAndAllSubExprNegation",
                "LogicalAndSingleSubExprNegation",
            ],
        );
    }

    fn or(&mut self, binary: &'ast Binary<'arena>) {
        if self.both_can_hold(binary) {
            self.swap(binary, "LogicalOr", "&&", tight::AND);
        }
        self.chained(
            binary,
            false,
            [
                "LogicalOrNegation",
                "LogicalOrAllSubExprNegation",
                "LogicalOrSingleSubExprNegation",
            ],
        );
    }

    /// Whether `a && b` can be true where the code says `a || b`: not of one
    /// variable compared with two values.
    fn both_can_hold(&self, or: &Binary<'arena>) -> bool {
        if let (Some((left, left_class)), Some((right, right_class))) =
            (tested(or.lhs), tested(or.rhs))
        {
            return left != right || !self.is_a_class(left_class) || !self.is_a_class(right_class);
        }
        let (Expression::Binary(left), Expression::Binary(right)) =
            (unparenthesized(or.lhs), unparenthesized(or.rhs))
        else {
            return true;
        };
        if let (BinaryOperator::Identical(_), BinaryOperator::Identical(_)) =
            (&left.operator, &right.operator)
        {
            let names = |binary: &Binary<'arena>| {
                [binary.lhs, binary.rhs].map(|side| variable_name(unparenthesized(side)))
            };
            let right = names(right);
            return !names(left)
                .iter()
                .any(|name| name.is_some() && right.contains(name));
        }
        if !tree::compares_size(left) || !tree::compares_size(right) {
            return true;
        }
        let (Some((left_name, left_value)), Some((right_name, right_value))) =
            (compared(left), compared(right))
        else {
            return true;
        };
        let up = |binary: &Binary| {
            matches!(
                binary.operator,
                BinaryOperator::GreaterThan(_) | BinaryOperator::GreaterThanOrEqual(_)
            )
        };
        let open = |binary: &Binary| {
            matches!(
                binary.operator,
                BinaryOperator::GreaterThan(_) | BinaryOperator::LessThan(_)
            )
        };
        if left_name != right_name {
            return true;
        }
        // `$x > 5 || $x > 7`: one of the two already says it.
        if up(left) == up(right) {
            return false;
        }
        let (low, high) = if up(left) {
            (left_value, right_value)
        } else {
            (right_value, left_value)
        };
        low < high || (low == high && !open(left) && !open(right))
    }

    /// Whether what stands after an `instanceof` is a class that is known,
    /// not an interface or a trait: an object is of one class.
    fn is_a_class(&self, class: &Expression) -> bool {
        match class {
            Expression::Identifier(name) => self.declared.is_a_class(&self.names.full(name)),
            _ => false,
        }
    }

    /// The rules for a whole chain of `&&` or of `||`.
    fn chained(&mut self, root: &'ast Binary<'arena>, and: bool, names: [&'static str; 3]) {
        let [whole, all, single] = names;
        let (start, end) = range(root);
        let strong = strength(&root.operator);
        let inside = match self.around.parent() {
            Some(Node::Binary(parent)) => strength(&parent.operator) == strong,
            _ => false,
        };
        if inside {
            return;
        }
        let negated = matches!(self.around.parent(), Some(Node::UnaryPrefix(unary)) if matches!(unary.operator, UnaryPrefixOperator::Not(_)));
        if !negated {
            let text = [b"!(", self.source_of(root), b")"].concat();
            self.instead(whole, (start, end), &text, tight::NOT);
        }
        let operands = chain(root, Some(and));
        if chain(root, None)
            .into_iter()
            .any(|operand| self.can_turn(operand, &operands, and))
        {
            let mut text = Text::new();
            let mut from = start;
            operands.iter().for_each(|operand| {
                let (at, to) = range(*operand);
                text.extend_from_slice(&self.source[from..at]);
                text.extend(self.turned(operand, strong + 1));
                from = to;
            });
            text.extend_from_slice(&self.source[from..end]);
            self.instead(all, (start, end), &text, strong);
        }
        operands
            .into_iter()
            .filter(|operand| is_single_operand(unparenthesized(operand)))
            .for_each(|operand| {
                let text = [b"!", self.source_of(operand)].concat();
                self.found_at(single, range(operand), text);
            });
    }

    /// Whether turning an operand of a chain around changes more than what a
    /// comparison with `true` or `false` says.
    fn can_turn(&self, operand: &Expression, operands: &[&Expression<'arena>], and: bool) -> bool {
        match unparenthesized(operand) {
            Expression::Binary(binary)
                if matches!(
                    binary.operator,
                    BinaryOperator::Identical(_) | BinaryOperator::NotIdentical(_)
                ) =>
            {
                !is_boolean(binary.lhs) && !is_boolean(binary.rhs)
            }
            // `!$x instanceof A && !$x instanceof B` turned around asks for
            // an object of two classes, which there is none of.
            Expression::UnaryPrefix(unary)
                if and && matches!(unary.operator, UnaryPrefixOperator::Not(_)) =>
            {
                let Some((name, class)) = tested(unary.operand) else {
                    return true;
                };
                let of_one = operands.iter().all(|other| {
                    let Expression::UnaryPrefix(other) = unparenthesized(other) else {
                        return true;
                    };
                    tested(other.operand).is_none_or(|(other, _)| other == name)
                });
                !of_one || !self.is_a_class(class)
            }
            _ => true,
        }
    }

    /// An operand of a chain the other way around, for a place that asks for
    /// `place`.
    fn turned(&self, operand: &Expression, place: u8) -> Text {
        match unparenthesized(operand) {
            Expression::Binary(binary)
                if matches!(
                    binary.operator,
                    BinaryOperator::Identical(_) | BinaryOperator::NotIdentical(_)
                ) && (is_boolean(binary.lhs) || is_boolean(binary.rhs)) =>
            {
                self.source_of(operand).to_vec()
            }
            Expression::UnaryPrefix(unary)
                if matches!(unary.operator, UnaryPrefixOperator::Not(_)) =>
            {
                self.piece(unary.operand, place)
            }
            _ => [b"!", self.piece(operand, tight::NOT).as_slice()].concat(),
        }
    }

    fn coalesce(&mut self, binary: &'ast Binary<'arena>) {
        let is_constant = |expression: &Expression| {
            matches!(
                unparenthesized(expression),
                Expression::Literal(Literal::True(_) | Literal::False(_) | Literal::Null(_))
                    | Expression::ConstantAccess(_)
                    | Expression::Access(mago_syntax::ast::Access::ClassConstant(_))
            )
        };
        if is_constant(binary.lhs) || super::is_null(binary.rhs) {
            return;
        }
        // `$a ?? $b ?? $c` tries the first two the other way around.
        let (first, rest) = match unparenthesized(binary.rhs) {
            Expression::Binary(right)
                if matches!(right.operator, BinaryOperator::NullCoalesce(_)) =>
            {
                (right.lhs, vec![binary.lhs, right.rhs])
            }
            _ => (binary.rhs, vec![binary.lhs]),
        };
        let last = rest.len() - 1;
        let mut text = self.piece(first, tight::COALESCE + 1);
        rest.into_iter()
            .enumerate()
            .for_each(|(index, expression)| {
                text.extend_from_slice(b" ?? ");
                text.extend(self.piece(expression, tight::COALESCE + u8::from(index < last)));
            });
        self.instead("Coalesce", range(binary), &text, tight::COALESCE);
    }

    fn concatenation(&mut self, binary: &'ast Binary<'arena>) {
        let (start, end) = range(binary);
        let place = tight::CONCAT + 1;
        let last = range(binary.rhs);
        // Of `$a . $b . $c` only what stands around the last `.` changes.
        if let Expression::Binary(left) = unparenthesized(binary.lhs)
            && matches!(left.operator, BinaryOperator::StringConcat(_))
        {
            let before = range(left.rhs);
            if self.source_of(left.rhs) != self.source_of(binary.rhs) {
                let text = [
                    self.piece(binary.rhs, place).as_slice(),
                    &self.source[before.1..last.0],
                    &self.piece(left.rhs, place),
                ]
                .concat();
                self.found_at("Concat", (before.0, end), text);
            }
            let removed = (range(binary.lhs).1, end);
            self.removed("ConcatOperandRemoval", last, removed);
            return;
        }
        let (left, right) = (self.source_of(binary.lhs), self.source_of(binary.rhs));
        if left != right {
            let text = [
                self.piece(binary.rhs, tight::CONCAT).as_slice(),
                b" . ",
                &self.piece(binary.lhs, place),
            ]
            .concat();
            self.instead("Concat", (start, end), &text, tight::CONCAT);
        }
        for (gone, kept) in [(binary.lhs, binary.rhs), (binary.rhs, binary.lhs)] {
            let text = self.piece(kept, self.around.place(start));
            self.found(
                "ConcatOperandRemoval",
                range(gone),
                Kind::Removed,
                (start, end),
                text,
            );
        }
    }

    fn spaceship(&mut self, binary: &'ast Binary<'arena>) {
        // Whether the order is only asked to be the same.
        let compared_with_zero = match self.around.parent() {
            Some(Node::Binary(parent)) => {
                let sides = [parent.lhs, parent.rhs].map(unparenthesized);
                let integer = sides.iter().any(|side| {
                    matches!(side, Expression::Literal(Literal::Integer(integer)) if integer.value == Some(0))
                });
                match parent.operator {
                    BinaryOperator::Identical(_) => integer,
                    BinaryOperator::Equal(_) => {
                        integer
                            || sides.iter().any(|side| match side {
                                Expression::Literal(Literal::Float(float)) => float.value.0 == 0.0,
                                Expression::Literal(Literal::String(string)) => {
                                    matches!(string.value, Some(b"0" | b"0.0"))
                                }
                                _ => false,
                            })
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if compared_with_zero {
            return;
        }
        let text = [
            self.piece(binary.rhs, tight::EQUALITY + 1).as_slice(),
            b" <=> ",
            &self.piece(binary.lhs, tight::EQUALITY + 1),
        ]
        .concat();
        self.instead("Spaceship", range(binary), &text, tight::EQUALITY);
    }

    fn instance(&mut self, binary: &'ast Binary<'arena>) {
        let whole = range(binary);
        match self.around.parent() {
            // `!$x instanceof C` loses its `!`, by the rule for `!`.
            Some(Node::UnaryPrefix(unary))
                if matches!(unary.operator, UnaryPrefixOperator::Not(_)) => {}
            Some(Node::PositionalArgument(_) | Node::NamedArgument(_)) => {
                if tree::called(self.around.grandparent()).as_deref() != Some(b"assert") {
                    self.instead("InstanceOf_", whole, b"true", tight::ATOM);
                    self.instead("InstanceOf_", whole, b"false", tight::ATOM);
                }
            }
            _ => {
                let text = [b"!", self.source_of(binary)].concat();
                self.instead("InstanceOf_", whole, &text, tight::NOT);
            }
        }
    }

    pub(super) fn prefix(&mut self, unary: &'ast UnaryPrefix<'arena>) {
        use UnaryPrefixOperator as Op;
        let whole = range(unary);
        let operand = unary.operand;
        match unary.operator {
            Op::ArrayCast(..) => self.cast(unary, "CastArray", "array"),
            Op::BoolCast(..) | Op::BooleanCast(..) => self.cast(unary, "CastBool", "bool"),
            Op::DoubleCast(..) | Op::RealCast(..) | Op::FloatCast(..) => {
                self.cast(unary, "CastFloat", "float");
            }
            Op::IntCast(..) | Op::IntegerCast(..) => self.cast(unary, "CastInt", "int"),
            Op::ObjectCast(..) => self.cast(unary, "CastObject", "object"),
            Op::StringCast(..) | Op::BinaryCast(..) => self.cast(unary, "CastString", "string"),
            Op::BitwiseNot(_) => self.only("BitwiseNot", whole, operand),
            Op::Not(_) => {
                let is_not = |expression: &Expression| matches!(expression, Expression::UnaryPrefix(unary) if matches!(unary.operator, Op::Not(_)));
                let inner = unparenthesized(operand);
                let within = matches!(self.around.parent(), Some(Node::UnaryPrefix(unary)) if matches!(unary.operator, Op::Not(_)));
                // Infection makes this one twice, by its rule for `!` as well.
                if matches!(inner, Expression::Binary(binary) if matches!(binary.operator, BinaryOperator::Instanceof(_)))
                {
                    self.only("InstanceOf_", whole, operand);
                } else if !matches!(inner, Expression::Match(_)) && !is_not(inner) && !within {
                    self.only("LogicalNot", whole, operand);
                }
            }
            Op::PreIncrement(_) => self.step("Increment", whole, range(&unary.operator), "--"),
            Op::PreDecrement(_) => self.step("Decrement", whole, range(&unary.operator), "++"),
            Op::ErrorControl(_)
            | Op::Reference(_)
            | Op::UnsetCast(..)
            | Op::VoidCast(..)
            | Op::Plus(_)
            | Op::Negation(_) => {}
        }
    }

    /// `++` and `--` the other way around, unless they step a `for`: the loop
    /// would not end.
    pub(super) fn step(
        &mut self,
        mutator: &'static str,
        whole: (usize, usize),
        token: (usize, usize),
        to: &'static str,
    ) {
        if !matches!(self.around.parent(), Some(Node::For(_))) {
            self.found(
                mutator,
                whole,
                Kind::Operator(token, to),
                token,
                to.as_bytes().to_vec(),
            );
        }
    }

    /// A cast left out, unless PHP would refuse the value for its type then.
    fn cast(&mut self, unary: &'ast UnaryPrefix<'arena>, mutator: &'static str, to: &str) {
        let function = self.named_scope();
        let refused = match self.around.parent() {
            Some(Node::PositionalArgument(_) | Node::NamedArgument(_)) => {
                self.strict && function.is_some()
            }
            Some(Node::Return(_)) => {
                self.strict && function.is_some_and(|function| function.returns(to))
            }
            _ => false,
        };
        if !refused {
            self.only(mutator, range(unary), unary.operand);
        }
    }

    pub(super) fn assignment(&mut self, assignment: &'ast Assignment<'arena>) {
        use AssignmentOperator as Op;
        let whole = range(assignment);
        let token = range(&assignment.operator);
        let mut to = |mutator, to: &'static str| {
            self.found(
                mutator,
                whole,
                Kind::Operator(token, to),
                token,
                to.as_bytes().to_vec(),
            );
        };
        match assignment.operator {
            Op::Assign(_) => return,
            Op::Coalesce(_) => return to("AssignCoalesce", "="),
            Op::Addition(_) => to("PlusEqual", "-="),
            Op::Subtraction(_) => to("MinusEqual", "+="),
            Op::Multiplication(_) if !is_one(assignment.rhs) => to("MulEqual", "/="),
            Op::Division(_) if !is_one(assignment.rhs) => to("DivEqual", "*="),
            Op::Modulo(_) => to("ModEqual", "*="),
            Op::Exponentiation(_) => to("PowEqual", "/="),
            Op::Multiplication(_)
            | Op::Division(_)
            | Op::Concat(_)
            | Op::BitwiseAnd(_)
            | Op::BitwiseOr(_)
            | Op::BitwiseXor(_)
            | Op::LeftShift(_)
            | Op::RightShift(_) => {}
        }
        to("Assignment", "=");
    }

    /// `$a ? $b : $c` with its two answers swapped.
    pub(super) fn conditional(&mut self, conditional: &'ast Conditional<'arena>) {
        let then = conditional.then.unwrap_or(conditional.condition);
        let place = tight::CONDITIONAL + 1;
        let text = [
            self.piece(conditional.condition, place).as_slice(),
            b" ? ",
            self.source_of(conditional.r#else),
            b" : ",
            &self.piece(then, place),
        ]
        .concat();
        self.instead("Ternary", range(conditional), &text, tight::CONDITIONAL);
    }

    /// An expression as it is written, in parentheses if its place asks for
    /// something tighter.
    pub(super) fn piece(&self, expression: &Expression, place: u8) -> Text {
        fitted(self.source_of(expression), tightness(expression), place)
    }
}
