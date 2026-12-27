//! The rules for values: literals, arrays, and what a function gives back.

use mago_syntax::ast::{
    Access, Argument, ArrayElement, CompositeString, DocumentKind, Expression, FunctionCall,
    FunctionPartialApplication, KeyValueArrayElement, Literal, LiteralFloat, LiteralInteger, Node,
    UnaryPrefixOperator, VariadicArrayElement, YieldPair,
};

use super::tree::{self, Text, called, function_name, taken_apart, tight};
use super::{Kind, Walker};
use crate::php_instrumenter::{range, unparenthesized};

/// Which arguments of a function can stand for what it gives back: the first
/// `leading` of them are skipped, and the last `trailing`.
enum Kept {
    /// These, by their place.
    At(&'static [usize]),
    /// All but the last so many.
    AllBut(usize),
    /// All but the first.
    AllButTheFirst,
}

/// The functions that change what they are given, and which arguments could
/// stand for the result.
fn unwrapped(function: &[u8]) -> Option<(&'static str, Kept)> {
    const FIRST: Kept = Kept::At(&[0]);
    Some(match function {
        b"array_change_key_case" => ("UnwrapArrayChangeKeyCase", FIRST),
        b"array_chunk" => ("UnwrapArrayChunk", FIRST),
        b"array_column" => ("UnwrapArrayColumn", FIRST),
        b"array_combine" => ("UnwrapArrayCombine", Kept::At(&[0, 1])),
        b"array_diff" => ("UnwrapArrayDiff", FIRST),
        b"array_diff_assoc" => ("UnwrapArrayDiffAssoc", FIRST),
        b"array_diff_key" => ("UnwrapArrayDiffKey", FIRST),
        b"array_diff_uassoc" => ("UnwrapArrayDiffUassoc", FIRST),
        b"array_diff_ukey" => ("UnwrapArrayDiffUkey", FIRST),
        b"array_filter" => ("UnwrapArrayFilter", FIRST),
        b"array_flip" => ("UnwrapArrayFlip", FIRST),
        b"array_intersect" => ("UnwrapArrayIntersect", Kept::AllBut(0)),
        b"array_intersect_assoc" => ("UnwrapArrayIntersectAssoc", Kept::AllBut(0)),
        b"array_intersect_key" => ("UnwrapArrayIntersectKey", Kept::AllBut(0)),
        b"array_intersect_uassoc" => ("UnwrapArrayIntersectUassoc", Kept::AllBut(1)),
        b"array_intersect_ukey" => ("UnwrapArrayIntersectUkey", Kept::AllBut(1)),
        b"array_keys" => ("UnwrapArrayKeys", FIRST),
        b"array_map" => ("UnwrapArrayMap", Kept::AllButTheFirst),
        b"array_merge" => ("UnwrapArrayMerge", Kept::AllBut(0)),
        b"array_merge_recursive" => ("UnwrapArrayMergeRecursive", Kept::AllBut(0)),
        b"array_pad" => ("UnwrapArrayPad", FIRST),
        b"array_reduce" => ("UnwrapArrayReduce", Kept::At(&[2])),
        b"array_replace" => ("UnwrapArrayReplace", Kept::AllBut(0)),
        b"array_replace_recursive" => ("UnwrapArrayReplaceRecursive", Kept::AllBut(0)),
        b"array_reverse" => ("UnwrapArrayReverse", FIRST),
        b"array_slice" => ("UnwrapArraySlice", FIRST),
        b"array_splice" => ("UnwrapArraySplice", FIRST),
        b"array_udiff" => ("UnwrapArrayUdiff", FIRST),
        b"array_udiff_assoc" => ("UnwrapArrayUdiffAssoc", FIRST),
        b"array_udiff_uassoc" => ("UnwrapArrayUdiffUassoc", FIRST),
        b"array_uintersect" => ("UnwrapArrayUintersect", Kept::AllBut(1)),
        b"array_uintersect_assoc" => ("UnwrapArrayUintersectAssoc", Kept::AllBut(1)),
        b"array_uintersect_uassoc" => ("UnwrapArrayUintersectUassoc", Kept::AllBut(2)),
        b"array_unique" => ("UnwrapArrayUnique", FIRST),
        b"array_values" => ("UnwrapArrayValues", FIRST),
        b"lcfirst" => ("UnwrapLcFirst", FIRST),
        b"ltrim" => ("UnwrapLtrim", FIRST),
        b"rtrim" => ("UnwrapRtrim", FIRST),
        b"str_ireplace" => ("UnwrapStrIreplace", Kept::At(&[2])),
        b"str_repeat" => ("UnwrapStrRepeat", FIRST),
        b"str_replace" => ("UnwrapStrReplace", Kept::At(&[2])),
        b"str_shuffle" => ("UnwrapStrShuffle", FIRST),
        b"strrev" => ("UnwrapStrRev", FIRST),
        b"strtolower" => ("UnwrapStrToLower", FIRST),
        b"strtoupper" => ("UnwrapStrToUpper", FIRST),
        b"substr" => ("UnwrapSubstr", FIRST),
        b"trim" => ("UnwrapTrim", FIRST),
        b"ucfirst" => ("UnwrapUcFirst", FIRST),
        b"ucwords" => ("UnwrapUcWords", FIRST),
        _ => return None,
    })
}

/// The function that reads bytes where `function` reads characters, and how
/// many of its arguments it takes.
fn of_bytes(function: &[u8]) -> Option<(&'static str, usize)> {
    Some(match function {
        b"mb_chr" => ("chr", 1),
        b"mb_ord" => ("ord", 1),
        b"mb_parse_str" => ("parse_str", usize::MAX),
        b"mb_send_mail" => ("mail", usize::MAX),
        b"mb_strcut" => ("substr", 3),
        b"mb_stripos" => ("stripos", 3),
        b"mb_stristr" => ("stristr", 3),
        b"mb_strlen" => ("strlen", 1),
        b"mb_strpos" => ("strpos", 3),
        b"mb_strrchr" => ("strrchr", 2),
        b"mb_strripos" => ("strripos", 3),
        b"mb_strrpos" => ("strrpos", 3),
        b"mb_strstr" => ("strstr", 3),
        b"mb_strtolower" => ("strtolower", 1),
        b"mb_strtoupper" => ("strtoupper", 1),
        b"mb_str_split" => ("str_split", 2),
        b"mb_substr_count" => ("substr_count", 2),
        b"mb_substr" => ("substr", 3),
        _ => return None,
    })
}

/// The operator that does with floats what a function of bcmath does with
/// strings of digits, and how strong it is.
fn of_floats(function: &[u8]) -> Option<(&'static str, u8)> {
    Some(match function {
        b"bcadd" => ("+", tight::SUM),
        b"bcsub" => ("-", tight::SUM),
        b"bcmul" => ("*", tight::PRODUCT),
        b"bcdiv" => ("/", tight::PRODUCT),
        b"bcmod" => ("%", tight::PRODUCT),
        b"bcpow" => ("**", tight::POWER),
        b"bccomp" => ("<=>", tight::EQUALITY),
        _ => return None,
    })
}

/// The functions that give back none less than zero, or `false`.
const NEVER_NEGATIVE: &[&[u8]] = &[
    b"count",
    b"iterator_count",
    b"grapheme_strlen",
    b"iconv_strlen",
    b"mb_strlen",
    b"sizeof",
    b"strlen",
    b"strpos",
    b"stripos",
    b"strrpos",
    b"mb_strpos",
    b"mb_stripos",
    b"mb_strrpos",
    b"preg_match",
    b"preg_match_all",
];

/// The modifiers a regular expression can end in that the rules know.
const FLAGS: &[u8] = b"gmixXsuUAJD";

/// The regular expressions `pattern` turns into, by the rule that makes each:
/// without its `^`, without its `$`, and without each of its modifiers.
fn other_patterns(pattern: &[u8]) -> Vec<(&'static str, Text)> {
    let mut found = Vec::new();
    // Not a letter, a digit, a space or a backslash.
    let Some(&first) = pattern.first().filter(|&&byte| {
        !byte.is_ascii_alphanumeric()
            && !byte.is_ascii_whitespace()
            && !matches!(byte, b'_' | b'\\')
    }) else {
        return found;
    };
    let flags = pattern
        .iter()
        .rposition(|byte| !FLAGS.contains(byte))
        .map_or(0, |last| last + 1);
    // The delimiter it ends in, right before the modifiers.
    if flags < 2 {
        return found;
    }
    let (body, end) = (&pattern[1..flags - 1], &pattern[flags - 1..]);
    if end[0] == first {
        let without = |body: &[u8]| [&[first], body, end].concat();
        if let Some(rest) = body.strip_prefix(b"^")
            && !rest.contains(&b'^')
        {
            found.push(("PregMatchRemoveCaret", without(rest)));
        }
        if let Some(rest) = body.strip_suffix(b"$")
            && !rest.contains(&b'$')
        {
            found.push(("PregMatchRemoveDollar", without(rest)));
        }
    }
    if !body.contains(&b'\n') {
        for flag in &end[1..] {
            let kept = end.iter().filter(|byte| *byte != flag).copied();
            let text = [&[first], body, &kept.collect::<Text>()].concat();
            found.push(("PregMatchRemoveFlags", text));
        }
    }
    found
}

/// A string as PHP code.
pub(super) fn quoted(value: &[u8]) -> Text {
    let mut text = b"'".to_vec();
    value.iter().for_each(|byte| {
        if matches!(byte, b'\'' | b'\\') {
            text.push(b'\\');
        }
        text.push(*byte);
    });
    text.push(b'\'');
    text
}

/// Whether something can be assigned to an expression.
fn can_be_assigned(expression: &Expression) -> bool {
    matches!(
        unparenthesized(expression),
        Expression::Variable(_)
            | Expression::ArrayAccess(_)
            | Expression::ArrayAppend(_)
            | Expression::Access(Access::Property(_) | Access::StaticProperty(_))
    )
}

/// Whether an expression reads a property or calls a method, which can do
/// more than give a value. `$a->b(...)`, which calls nothing yet, is a call too
/// where Infection looks.
fn can_do_more(expression: &Expression) -> bool {
    use mago_syntax::ast::{Call, PartialApplication};
    matches!(
        expression,
        Expression::Access(Access::Property(_) | Access::NullSafeProperty(_))
            | Expression::Call(Call::Method(_) | Call::NullSafeMethod(_))
            | Expression::PartialApplication(PartialApplication::Method(_))
    )
}

/// What `&$x` refers to, and any other expression itself.
fn referred<'b, 'arena>(expression: &'b Expression<'arena>) -> &'b Expression<'arena> {
    match unparenthesized(expression) {
        Expression::UnaryPrefix(unary)
            if matches!(unary.operator, UnaryPrefixOperator::Reference(_)) =>
        {
            unparenthesized(unary.operand)
        }
        expression => expression,
    }
}

/// Whether a variable, a property or a method is named for how many or how
/// long something is.
fn is_a_count(expression: &Expression) -> bool {
    use mago_syntax::ast::{Call, ClassLikeMemberSelector};
    let selected = match expression {
        Expression::Access(Access::Property(access)) => &access.property,
        Expression::Access(Access::NullSafeProperty(access)) => &access.property,
        Expression::Call(Call::Method(call)) => &call.method,
        Expression::Call(Call::NullSafeMethod(call)) => &call.method,
        _ => {
            return tree::variable_name(expression).is_some_and(names_a_count);
        }
    };
    matches!(selected, ClassLikeMemberSelector::Identifier(name) if names_a_count(name.value))
}

fn names_a_count(name: &[u8]) -> bool {
    let name = name.to_ascii_lowercase();
    [b"count".as_slice(), b"length", b"numberof"]
        .iter()
        .any(|word| memchr::memmem::find(&name, word).is_some())
}

impl<'ast, 'arena> Walker<'_, 'ast, 'arena> {
    /// `true` for `false`, and the other way around.
    pub(super) fn boolean(&mut self, whole: (usize, usize), value: bool) {
        // What a `match` or a `switch` compares with, a comparison's side, or
        // what an answer is chosen by.
        let compared = match self.around.parent() {
            Some(Node::Match(_) | Node::Switch(_)) => true,
            Some(Node::Binary(binary)) => tree::compares(binary) && !tree::compares_size(binary),
            _ => false,
        };
        let grandparent = self.around.grandparent();
        if compared || matches!(grandparent, Some(Node::Conditional(_))) {
            return;
        }
        if value && called(grandparent).is_some() {
            return;
        }
        let (mutator, to): (_, &[u8]) = if value {
            ("TrueValue", b"false")
        } else {
            ("FalseValue", b"true")
        };
        self.instead(mutator, whole, to, tight::ATOM);
    }

    /// A number one less, and one more.
    pub(super) fn integer(&mut self, integer: &'ast LiteralInteger<'arena>) {
        // Past what an integer of PHP's holds, it is a float.
        let Some(value) = integer.value.and_then(|value| i64::try_from(value).ok()) else {
            return;
        };
        let minus = matches!(self.around.parent(), Some(Node::UnaryPrefix(unary)) if matches!(unary.operator, UnaryPrefixOperator::Negation(_)));
        let compared = self.around.parents().nth(usize::from(minus));
        let compared = match compared {
            Some(Node::Binary(binary)) if tree::compares(binary) => Some(binary),
            _ => None,
        };
        if compared.is_some_and(tree::compares_size) {
            return;
        }
        let assigned = match self.around.parent() {
            Some(Node::Assignment(assignment)) if assignment.operator.is_assign() => {
                Some(unparenthesized(assignment.lhs))
            }
            _ => None,
        };
        let sides = compared.map(|binary| [binary.lhs, binary.rhs].map(unparenthesized));
        let compared_with = |functions: &[&[u8]]| {
            sides.iter().flatten().any(|side| {
                called_by(side).is_some_and(|name| functions.contains(&name.as_slice()))
            })
        };
        let limit = |of: Option<Node>, function: Option<Node>| {
            matches!(
                of,
                Some(Node::PositionalArgument(_) | Node::NamedArgument(_))
            ) && called(function).as_deref() == Some(b"preg_split")
        };
        let down = match value {
            i64::MAX => !minus,
            1 => compared.is_none() && assigned.is_none(),
            0 => {
                !matches!(self.around.parent(), Some(Node::ArrayAccess(_)))
                    && !limit(self.around.parent(), self.around.grandparent())
                    && !compared_with(NEVER_NEGATIVE)
                    && !sides.iter().flatten().any(|side| is_a_count(side))
            }
            _ => true,
        } && !assigned.is_some_and(is_a_count);
        let up = match value {
            i64::MAX => minus,
            0 => compared.is_none() && assigned.is_none(),
            1 => {
                let around = self.around.parents().skip(1).take(2).collect::<Vec<_>>();
                let limits = minus && limit(around.first().copied(), around.get(1).copied());
                !limits && !compared_with(&[b"preg_match"])
            }
            _ => true,
        };
        // Under a minus, more is less.
        let step = if minus { -1 } else { 1 };
        for (made, mutator, by) in [
            (down, "DecrementInteger", -step),
            (up, "IncrementInteger", step),
        ] {
            if made {
                self.number(mutator, range(integer), value + by);
            }
        }
    }

    fn number(&mut self, mutator: &'static str, whole: (usize, usize), value: i64) {
        // `$a-0` with one less would read `$a--1`.
        let strong = if value < 0 {
            tight::PREFIX
        } else {
            tight::ATOM
        };
        self.instead(mutator, whole, value.to_string().as_bytes(), strong);
    }

    /// `0.0` for `1.0`, and the other way around.
    pub(super) fn float(&mut self, float: &'ast LiteralFloat<'arena>) {
        let to: &[u8] = match float.value.0 {
            0.0 => b"1.0",
            1.0 => b"0.0",
            _ => return,
        };
        let compared = self.around.parents().find(|node| {
            !matches!(node, Node::UnaryPrefix(unary) if matches!(unary.operator, UnaryPrefixOperator::Negation(_)))
        });
        if !matches!(compared, Some(Node::Binary(binary)) if tree::compares_size(binary)) {
            self.instead("OneZeroFloat", range(float), to, tight::ATOM);
        }
    }

    pub(super) fn call(&mut self, call: &'ast FunctionCall<'arena>) {
        let Some(name) = function_name(call.function) else {
            return;
        };
        let whole = range(call);
        let arguments = call.argument_list.arguments.as_slice();
        // Argument by argument, and not one that gives several.
        let given = |index: usize| arguments.get(index).map(Argument::value);
        match name.as_slice() {
            b"floor" | b"ceil" | b"round" => {
                if let Some(argument) = arguments.first() {
                    let argument = self.source_of(argument).to_vec();
                    self.rounded(&name, whole, &argument);
                }
            }
            b"array_all" => self.instead("ArrayAll", whole, b"true", tight::ATOM),
            b"array_any" => self.instead("ArrayAny", whole, b"true", tight::ATOM),
            b"preg_quote" => {
                if let Some(value) = given(0) {
                    self.only("PregQuote", whole, value);
                }
            }
            b"preg_match" => self.preg_match(whole, arguments),
            b"mb_convert_case" => {
                if let (Some(value), Some(to)) = (arguments.first(), given(1).and_then(case_of)) {
                    let text = [to.as_bytes(), b"(", self.source_of(value), b")"].concat();
                    self.instead("MBString", whole, &text, tight::REACHED_INTO);
                }
            }
            b"bcsqrt" => {
                if let Some(value) = arguments.first() {
                    let text = [b"(string) \\sqrt(", self.source_of(value), b")"].concat();
                    self.instead("BCMath", whole, &text, tight::UNARY);
                }
            }
            b"bcpowmod" => {
                if let [base, exponent, modulus, ..] = arguments {
                    let text = [
                        b"(string) (\\pow(",
                        self.source_of(base),
                        b", ",
                        self.source_of(exponent),
                        b") % ",
                        &self.piece(modulus.value(), tight::PRODUCT + 1),
                        b")",
                    ]
                    .concat();
                    self.instead("BCMath", whole, &text, tight::UNARY);
                }
            }
            name => {
                if let Some((to, taken)) = of_bytes(name) {
                    let kept = arguments
                        .iter()
                        .take(taken)
                        .map(|each| self.source_of(each));
                    let kept = kept.collect::<Vec<_>>().join(b", ".as_slice());
                    let text = [to.as_bytes(), b"(", &kept, b")"].concat();
                    self.instead("MBString", whole, &text, tight::REACHED_INTO);
                } else if let (Some((operator, strong)), Some(left), Some(right)) =
                    (of_floats(name), given(0), given(1))
                {
                    let places = tree::operands(strong);
                    let text = [
                        self.piece(left, places.0).as_slice(),
                        b" ",
                        operator.as_bytes(),
                        b" ",
                        &self.piece(right, places.1),
                    ]
                    .concat();
                    if operator == "<=>" {
                        self.instead("BCMath", whole, &text, strong);
                    } else {
                        let text = [b"(string) (", text.as_slice(), b")"].concat();
                        self.instead("BCMath", whole, &text, tight::UNARY);
                    }
                } else if let Some((mutator, kept)) = unwrapped(name) {
                    self.unwrap(mutator, whole, arguments, &kept);
                }
            }
        }
    }

    /// A call without its function: what it was given stands for what it
    /// would have made of it.
    fn unwrap(
        &mut self,
        mutator: &'static str,
        whole: (usize, usize),
        arguments: &'ast [Argument<'arena>],
        kept: &Kept,
    ) {
        let kept = match kept {
            Kept::At(places) => {
                if places.iter().any(|place| *place >= arguments.len()) {
                    return;
                }
                places.iter().map(|place| &arguments[*place]).collect()
            }
            Kept::AllBut(last) => {
                let count = arguments.len().saturating_sub(*last);
                arguments[..count].iter().collect::<Vec<_>>()
            }
            Kept::AllButTheFirst => arguments.iter().skip(1).collect(),
        };
        for argument in kept {
            if !argument.is_unpacked() {
                self.only(mutator, whole, argument.value());
            }
        }
    }

    /// `floor`, `ceil` and `round`, each in place of the others.
    fn rounded(&mut self, name: &[u8], whole: (usize, usize), argument: &[u8]) {
        for other in ["floor", "ceil", "round"] {
            if other.as_bytes() != name {
                let text = [other.as_bytes(), b"(", argument, b")"].concat();
                self.instead("RoundingFamily", whole, &text, tight::REACHED_INTO);
            }
        }
    }

    /// `f(...)`, the function itself as a value.
    pub(super) fn partial(&mut self, call: &'ast FunctionPartialApplication<'arena>) {
        let Some(name) = function_name(call.function) else {
            return;
        };
        let whole = range(call);
        let arguments = self.source_of(&call.argument_list).to_vec();
        if name == b"array_all" {
            self.instead("ArrayAll", whole, b"true", tight::ATOM);
        } else if matches!(name.as_slice(), b"floor" | b"ceil" | b"round") {
            let argument = arguments[1..arguments.len() - 1].to_vec();
            self.rounded(&name, whole, &argument);
        } else if let Some((to, _)) = of_bytes(&name) {
            let text = [to.as_bytes(), &arguments].concat();
            self.instead("MBString", whole, &text, tight::REACHED_INTO);
        }
    }

    fn preg_match(&mut self, whole: (usize, usize), arguments: &'ast [Argument<'arena>]) {
        // The matches left empty, as if nothing matched. A third argument that
        // is given by name can be another one.
        let matches = arguments.get(2).map(Argument::value);
        if let Some(matches) = matches.filter(|matches| can_be_assigned(matches)) {
            let text = [
                b"(int) (",
                self.piece(matches, tight::REACHED_INTO).as_slice(),
                b" = [])",
            ]
            .concat();
            self.instead("PregMatchMatches", whole, &text, tight::UNARY);
        }
        let Some(pattern) = arguments
            .first()
            .map(|first| unparenthesized(first.value()))
        else {
            return;
        };
        let written = match pattern {
            Expression::Literal(Literal::String(string)) => {
                string.value.unwrap_or_default().to_vec()
            }
            Expression::CompositeString(CompositeString::Document(document))
                if matches!(document.kind, DocumentKind::Nowdoc) =>
            {
                self.nowdoc(range(&document.open).1, range(&document.close).0)
            }
            _ => return,
        };
        for (mutator, text) in other_patterns(&written) {
            self.found_at(mutator, range(pattern), quoted(&text));
        }
    }

    /// What a nowdoc says between its first line and its last: its lines
    /// without the last one's indentation.
    fn nowdoc(&self, start: usize, end: usize) -> Text {
        let deep = |line: &[u8]| {
            let blank = |byte: &&u8| matches!(byte, b' ' | b'\t');
            line.iter().take_while(blank).count()
        };
        let last = deep(&self.source[end..]);
        let lines = self.source[start..end].split_inclusive(|byte| *byte == b'\n');
        let mut text = lines
            .flat_map(|line| &line[last.min(deep(line))..])
            .copied()
            .collect::<Text>();
        for ending in [b'\n', b'\r'] {
            if text.last() == Some(&ending) {
                text.pop();
            }
        }
        text
    }

    /// `$key > $value` in place of `$key => $value`.
    pub(super) fn item(&mut self, item: &'ast KeyValueArrayElement<'arena>) {
        let (key, value) = (item.key, referred(item.value));
        if (can_do_more(unparenthesized(key)) || can_do_more(value)) && !self.is_taken_apart() {
            let text = self.compared(key, value);
            self.instead("ArrayItem", range(item), &text, tight::COMPARISON);
        }
    }

    fn compared(&self, key: &Expression, value: &Expression) -> Text {
        [
            self.piece(key, tight::COMPARISON + 1).as_slice(),
            b" > ",
            &self.piece(value, tight::COMPARISON + 1),
        ]
        .concat()
    }

    /// Whether the element being read is of a pattern that takes an array
    /// apart, not of an array.
    fn is_taken_apart(&self) -> bool {
        let mut around = self.around.parents();
        let array = around.next().expect("an element is of an array");
        matches!(array, Node::List(_)) || is_pattern(range(&array), around)
    }

    /// `...$x` in an array: its first value alone, and it itself as a value.
    pub(super) fn spread(&mut self, item: &'ast VariadicArrayElement<'arena>) {
        let whole = range(item);
        let text = [b"[", self.source_of(item), b"][0]"].concat();
        self.instead("SpreadOneItem", whole, &text, tight::REACHED_INTO);
        self.only("SpreadRemoval", whole, item.value);
    }

    /// An array without its first value, and `[...$x]` as `$x`.
    pub(super) fn array(
        &mut self,
        node: Node<'ast, 'arena>,
        items: &'ast [ArrayElement<'arena>],
        end: usize,
    ) {
        let Some(first) = items.first() else {
            return;
        };
        if is_pattern(range(&node), self.around.parents()) {
            return;
        }
        if let [ArrayElement::Variadic(only)] = items {
            self.only("SpreadAssignment", range(&node), only.value);
        }
        let as_many = match self.around.parent() {
            Some(Node::Assignment(assignment)) => {
                taken_apart(assignment).is_some_and(|count| count >= items.len())
            }
            Some(Node::PositionalArgument(_) | Node::NamedArgument(_)) => {
                let function = self.around.grandparent();
                matches!(function, Some(Node::Attribute(_)))
                    || matches!(
                        called(function).as_deref(),
                        Some(b"in_array" | b"array_key_exists")
                    )
            }
            _ => false,
        };
        if !as_many {
            let next = items.get(1).map_or(end, |next| range(next).0);
            self.removed("ArrayItemRemoval", range(first), (range(first).0, next));
        }
    }

    /// `yield $key => $value` as `yield $key > $value`, and as `yield $value`.
    pub(super) fn pair(&mut self, pair: &'ast YieldPair<'arena>) {
        let (key, value) = (range(pair.key), range(pair.value));
        let compared = self.compared(pair.key, pair.value);
        for (mutator, text) in [
            ("Yield_", compared),
            ("YieldValue", self.source_of(pair.value).to_vec()),
        ] {
            let shown = [b"yield ", text.as_slice()].concat();
            self.found(
                mutator,
                range(pair),
                Kind::Code(shown),
                (key.0, value.1),
                text,
            );
        }
    }
}

/// Whether what is written as an array is a pattern that takes another apart:
/// what a value is assigned to, what a `foreach` gives values to, or a part of
/// either.
fn is_pattern<'ast, 'arena: 'ast>(
    mut array: (usize, usize),
    mut around: impl Iterator<Item = Node<'ast, 'arena>>,
) -> bool {
    loop {
        match around.next() {
            Some(Node::Assignment(assignment)) => return range(assignment.lhs) == array,
            Some(Node::Foreach(foreach)) => return range(foreach.expression) != array,
            Some(Node::KeyValueArrayElement(_) | Node::ValueArrayElement(_)) => {}
            _ => return false,
        }
        let outer = around.next().expect("an element is of an array");
        if matches!(outer, Node::List(_)) {
            return true;
        }
        array = range(&outer);
    }
}

/// The function an expression calls by its name.
fn called_by(expression: &Expression) -> Option<Text> {
    match expression {
        Expression::Call(mago_syntax::ast::Call::Function(call)) => function_name(call.function),
        _ => None,
    }
}

/// The function that does for bytes what `mb_convert_case` does in a mode.
fn case_of(mode: &Expression) -> Option<&'static str> {
    let mode = match unparenthesized(mode) {
        Expression::Literal(Literal::Integer(integer)) => integer.value.unwrap_or(u64::MAX),
        Expression::ConstantAccess(constant) => {
            let written = constant.name.value();
            match written.strip_prefix(b"\\").unwrap_or(written) {
                b"MB_CASE_UPPER" => 0,
                b"MB_CASE_LOWER" => 1,
                b"MB_CASE_TITLE" => 2,
                b"MB_CASE_FOLD" => 3,
                b"MB_CASE_UPPER_SIMPLE" => 4,
                b"MB_CASE_LOWER_SIMPLE" => 5,
                b"MB_CASE_TITLE_SIMPLE" => 6,
                b"MB_CASE_FOLD_SIMPLE" => 7,
                _ => return None,
            }
        }
        _ => return None,
    };
    match mode {
        0 | 4 => Some("strtoupper"),
        1 | 3 | 5 | 7 => Some("strtolower"),
        2 | 6 => Some("ucwords"),
        _ => None,
    }
}
