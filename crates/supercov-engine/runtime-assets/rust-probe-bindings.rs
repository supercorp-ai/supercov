#[doc(hidden)]
// Injected code must be immune to the HOST crate's lint configuration: serde
// builds with `#![deny(warnings)]`, so this module's fully-qualified imports
// (required for no_std hosts) became hard errors as "unused imports".
#[allow(warnings)]
mod __SUPERCOV_MODULE__ {
    // The host crate may be `#![no_std]` or turn the prelude off outright
    // (`#![no_implicit_prelude]`): std is brought in explicitly and every name
    // below is imported in full.
    extern crate std;
    use std::cmp::{Ord, PartialEq, PartialOrd};
    use std::convert::From;
    use std::iter::{IntoIterator, Iterator};
    use std::marker::Sized;
    use std::option::Option::{self, None, Some};
    use std::result::Result::{self, Err, Ok};
    use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU32, AtomicU64, Ordering};
    use std::cell::Cell;
    use std::ops::ControlFlow;
    use std::task::Poll;

    /// What `cfg!` says, in THIS crate, of the predicates in its own files:
    /// the compiler that builds the crate decides, with its features, its
    /// `test` and its build script's `--cfg`s. (A predicate naming a cfg the
    /// crate never declares is the author's own warning; it is not repeated
    /// here.)
    #[allow(unexpected_cfgs)]
    const COMPILED: &[(usize, bool)] = &[__SUPERCOV_CFG_TABLE__];

    __SUPERCOV_BACKEND__
    use self::backend::recorder as native;
    pub use self::native::{DecisionFrame, reached};
    static COLLECTOR: native::Collector = native::Collector::new(COMPILED, __SUPERCOV_STAMP__);
    #[inline(always)]
    pub fn hit(id: u32) { COLLECTOR.hit(id); }
    #[inline(always)]
    pub fn hit_pair(first: u32, second: u32) { COLLECTOR.hit_pair(first, second); }
    #[inline(always)]
    pub fn assertion(id: u32) { COLLECTOR.assertion(id); }
    #[inline(always)]
    pub fn assertion_hit(id: u32, next: u32) { COLLECTOR.assertion_hit(id, next); }
    #[inline(always)]
    pub fn branch(value: bool, id: u32, taken: u32, passed: u32) -> bool {
        COLLECTOR.branch(value, id, taken, passed)
    }
    #[inline(always)]
    pub fn arms(ids: &[u32], selected: usize) { COLLECTOR.arms(ids, selected); }
    #[inline(always)]
    pub fn logical(left: bool, short: bool, id: u32, evaluated: u32) -> bool {
        COLLECTOR.logical(left, short, id, evaluated)
    }
    #[inline(always)]
    pub fn decision(value: bool, frame: &mut DecisionFrame) -> bool {
        COLLECTOR.decision(value, frame)
    }
    #[inline(always)]
    pub fn condition(value: bool, frame: &mut DecisionFrame, index: usize) -> bool {
        native::condition(value, frame, index)
    }
    #[inline(always)]
    pub fn single_condition(value: bool, id: u32) -> bool {
        COLLECTOR.single_condition(value, id)
    }
    #[inline(always)]
    pub fn decision_chain(frame: &mut DecisionFrame, outcome: bool, operators: &[(usize,u32,u32)]) {
        COLLECTOR.decision_chain(frame, outcome, operators)
    }
    /// A `for` loop's iterator, recording on the first `next` whether the
    /// body ran at all. `size_hint` passes through so collection sizing is
    /// unchanged.
    pub struct ForLoop<I> {
        inner: I,
        first: bool,
        zero: u32,
        entered: u32,
    }

    impl<I: Iterator> Iterator for ForLoop<I> {
        type Item = I::Item;

        #[inline(always)]
        fn next(&mut self) -> Option<I::Item> {
            let item = self.inner.next();
            if self.first {
                self.first = false;
                hit(if item.is_some() { self.entered } else { self.zero });
            }
            item
        }

        #[inline(always)]
        fn size_hint(&self) -> (usize, Option<usize>) {
            self.inner.size_hint()
        }
    }

    #[inline(always)]
    pub fn for_loop<I: IntoIterator>(iterable: I, zero: u32, entered: u32) -> ForLoop<I::IntoIter> {
        ForLoop { inner: iterable.into_iter(), first: true, zero, entered }
    }

    /// A `while` body ran: clear the loop's flag on the first entry.
    #[inline(always)]
    pub fn entered(first: &mut bool, id: u32) {
        if *first {
            *first = false;
            hit(id);
        }
    }

    /// A `while` loop is over: a flag still set means the body never ran.
    #[inline(always)]
    pub fn zero_iterations(first: bool, id: u32) {
        if first {
            hit(id);
        }
    }

    /// The operand of `?`, recording which way the operator goes. Every type
    /// `?` accepts on stable Rust implements this.
    pub trait TryProbe: Sized {
        fn probe(self, continued: u32, returned: u32) -> Self;
    }

    impl<T> TryProbe for Option<T> {
        #[inline(always)]
        fn probe(self, continued: u32, returned: u32) -> Self {
            hit(if self.is_some() { continued } else { returned });
            self
        }
    }

    impl<T, E> TryProbe for Result<T, E> {
        #[inline(always)]
        fn probe(self, continued: u32, returned: u32) -> Self {
            hit(if self.is_ok() { continued } else { returned });
            self
        }
    }

    impl<B, C> TryProbe for ControlFlow<B, C> {
        #[inline(always)]
        fn probe(self, continued: u32, returned: u32) -> Self {
            hit(match self {
                ControlFlow::Continue(_) => continued,
                _ => returned,
            });
            self
        }
    }

    impl<T, E> TryProbe for Poll<Result<T, E>> {
        #[inline(always)]
        fn probe(self, continued: u32, returned: u32) -> Self {
            hit(match self {
                Poll::Ready(Err(_)) => returned,
                _ => continued,
            });
            self
        }
    }

    impl<T, E> TryProbe for Poll<Option<Result<T, E>>> {
        #[inline(always)]
        fn probe(self, continued: u32, returned: u32) -> Self {
            hit(match self {
                Poll::Ready(Some(Err(_))) => returned,
                _ => continued,
            });
            self
        }
    }

    __SUPERCOV_VALUES__
}
