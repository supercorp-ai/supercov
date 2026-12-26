//! A PHP file as its parser has to be given it.
//!
//! `yield $a and f()` is `(yield $a) and f()` to PHP: what `yield`, `yield
//! from` and `print` are given ends before an `and`, an `or` or a `xor`. The
//! parser reads on, past all of them. So a file where it did is read again
//! with the parentheses PHP goes by, and each place is given as the file has
//! it.

use std::borrow::Cow;

use mago_syntax::ast::{BinaryOperator, Construct, Expression, Yield};

use crate::php_instrumenter::range;

/// A file, and what the parser is given of it.
pub(crate) struct Reading<'s> {
    /// What the file holds.
    pub(crate) source: &'s [u8],
    /// The same with every parenthesis added.
    pub(crate) text: Cow<'s, [u8]>,
    /// Each parenthesis `text` has and `source` has not, and its place in
    /// `source`, in their order.
    added: Vec<(usize, &'static str)>,
}

impl<'s> Reading<'s> {
    pub(crate) fn of(source: &'s [u8]) -> Self {
        Self {
            source,
            text: Cow::Borrowed(source),
            added: Vec::new(),
        }
    }

    /// The same file with parentheses around each of `ranges` of `text` too.
    pub(crate) fn closed(&self, ranges: &[(usize, usize)]) -> Self {
        let mut added = self.added.clone();
        added.extend(
            ranges
                .iter()
                .flat_map(|(start, end)| [(self.place(*start), "("), (self.place(*end), ")")]),
        );
        added.sort_unstable();
        let mut text = Vec::with_capacity(self.source.len() + added.len());
        let mut at = 0;
        for (place, parenthesis) in &added {
            text.extend_from_slice(&self.source[at..*place]);
            text.extend_from_slice(parenthesis.as_bytes());
            at = *place;
        }
        text.extend_from_slice(&self.source[at..]);
        Self {
            source: self.source,
            text: Cow::Owned(text),
            added,
        }
    }

    /// The parentheses that were added, and where `text` has them.
    pub(crate) fn parentheses(&self) -> impl Iterator<Item = (usize, &'static str)> {
        // Each moves what follows it by one.
        let places = self.added.iter().enumerate();
        places.map(|(before, (place, parenthesis))| (place + before, *parenthesis))
    }

    /// The place in the file of a place in `text`.
    pub(crate) fn place(&self, at: usize) -> usize {
        at - self
            .parentheses()
            .take_while(|(place, _)| *place < at)
            .count()
    }

    /// What the file has in a range of `text`.
    pub(crate) fn written(&self, (start, end): (usize, usize)) -> &'s [u8] {
        &self.source[self.place(start)..self.place(end)]
    }
}

/// Where a `yield` or a `print` begins and ends for PHP, if the parser had it
/// take in an operator that comes after it.
pub(crate) fn unended(expression: &Expression) -> Option<(usize, usize)> {
    let given = match expression {
        Expression::Yield(Yield::Value(node)) => node.value?,
        Expression::Yield(Yield::Pair(node)) => node.value,
        Expression::Yield(Yield::From(node)) => node.iterator,
        Expression::Construct(Construct::Print(node)) => node.value,
        _ => return None,
    };
    let mut last = None;
    let mut first = given;
    while let Expression::Binary(binary) = first
        && let BinaryOperator::LowAnd(_) | BinaryOperator::LowOr(_) | BinaryOperator::LowXor(_) =
            binary.operator
    {
        first = binary.lhs;
        last = Some(range(first).1);
    }
    last.map(|end| (range(expression).0, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Places before, at and after what was added are the file's own, and
    /// what was added once stays.
    #[test]
    fn places_are_those_of_the_file() {
        let read = Reading::of(b"yield yield $a and $b;").closed(&[]);
        assert_eq!(read.text, &b"yield yield $a and $b;"[..]);
        let read = read.closed(&[(6, 14)]);
        assert_eq!(read.text, &b"yield (yield $a) and $b;"[..]);
        let read = read.closed(&[(0, 16)]);
        assert_eq!(read.text, &b"(yield (yield $a)) and $b;"[..]);
        assert_eq!(
            read.parentheses().collect::<Vec<_>>(),
            [(0, "("), (7, "("), (16, ")"), (17, ")")]
        );
        let places = [0, 1, 7, 8, 16, 17, 18, 26].map(|at| read.place(at));
        assert_eq!(places, [0, 0, 6, 6, 14, 14, 14, 22]);
        assert_eq!(read.written((0, 18)), b"yield yield $a");
        assert_eq!(read.written((8, 16)), b"yield $a");
    }
}
