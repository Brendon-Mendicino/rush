//! A scope guard: runs a closure on a reference when it is dropped, however the
//! scope ends (its end, an early `return`, `?`, a panic that unwinds).
//!
//! The guard holds the reference (`&mut T`, `&T`, or another pointer like a
//! `RefMut`) and derefs to what it points to, so the code inside the scope goes
//! through the guard; the closure gets the reference back at the end:
//!
//! ```ignore
//! // The closure takes the reference of the guard: the same lifetime, named
//! // (an elided one in `impl FnOnce(&mut Self)` would be any lifetime).
//! fn enter_loop<'e>(&'e mut self) -> DropGuard<&'e mut Self, impl FnOnce(&'e mut Self)> {
//!     self.loop_depth += 1;
//!     DropGuard::new(self, |executor| executor.loop_depth -= 1)
//! }
//!
//! let mut executor = executor.enter_loop();
//! executor.run_body(body)?; // the depth goes back down here too
//! ```
//!
//! A `&T` guard only reads (no `DerefMut`); its closure cleans up through
//! interior mutability. A closure that captures nothing is a `fn`, which gives
//! the guard a type that can be named: `DropGuard<&'e mut Executor, fn(&mut
//! Executor)>`. It is `std::mem::DropGuard` (unstable), which derefs to the
//! value it holds rather than to what that points to.

use std::{
    fmt,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
};

/// Gives access to what `inner` points to while it lives, then runs `on_drop`
/// on `inner`.
#[must_use = "the guard runs its closure when it is dropped: `let _ =` drops it at once"]
pub struct DropGuard<R, F>
where
    R: Deref,
    F: FnOnce(R),
{
    // Both are taken once, by `drop` or `dismiss`, and never used again.
    inner: ManuallyDrop<R>,
    on_drop: ManuallyDrop<F>,
}

#[allow(dead_code)]
impl<R, F> DropGuard<R, F>
where
    R: Deref,
    F: FnOnce(R),
{
    /// Run `on_drop` on `inner` when the guard is dropped.
    pub fn new(inner: R, on_drop: F) -> Self {
        Self {
            inner: ManuallyDrop::new(inner),
            on_drop: ManuallyDrop::new(on_drop),
        }
    }

    /// End the guard without running its closure (what the closure captured
    /// is dropped), giving the reference back. An associated function, like
    /// std's, so it can't hide a method of the target.
    pub fn dismiss(guard: Self) -> R {
        let mut guard = ManuallyDrop::new(guard);
        // SAFETY: `guard` is never dropped nor used again, so each field is
        // taken once. The reference first: if dropping the closure panics,
        // it is already out.
        unsafe {
            let inner = ManuallyDrop::take(&mut guard.inner);
            ManuallyDrop::drop(&mut guard.on_drop);
            inner
        }
    }
}

impl<R, F> Deref for DropGuard<R, F>
where
    R: Deref,
    F: FnOnce(R),
{
    type Target = R::Target;

    fn deref(&self) -> &R::Target {
        &self.inner
    }
}

/// Only for a reference that can change what it points to: a `&T` guard
/// reads.
impl<R, F> DerefMut for DropGuard<R, F>
where
    R: DerefMut,
    F: FnOnce(R),
{
    fn deref_mut(&mut self) -> &mut R::Target {
        &mut self.inner
    }
}

impl<R, F> Drop for DropGuard<R, F>
where
    R: Deref,
    F: FnOnce(R),
{
    fn drop(&mut self) {
        // SAFETY: `drop` runs once and nothing uses the fields after it;
        // `dismiss` doesn't let it run.
        let (inner, on_drop) = unsafe {
            (
                ManuallyDrop::take(&mut self.inner),
                ManuallyDrop::take(&mut self.on_drop),
            )
        };
        on_drop(inner);
    }
}

impl<R, F> fmt::Debug for DropGuard<R, F>
where
    R: Deref,
    R::Target: fmt::Debug,
    F: FnOnce(R),
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DropGuard")
            .field("inner", &&**self)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        panic::{self, AssertUnwindSafe},
    };

    use super::*;

    /// The module doc's example: a depth counted while the guard lives.
    #[derive(Debug, Default)]
    struct Counter {
        depth: u32,
        log: Vec<&'static str>,
    }

    impl Counter {
        fn enter<'c>(&'c mut self) -> DropGuard<&'c mut Self, impl FnOnce(&'c mut Self)> {
            self.depth += 1;
            DropGuard::new(self, |counter| counter.depth -= 1)
        }

        fn enter_named(&mut self) -> DropGuard<&mut Self, fn(&mut Self)> {
            self.depth += 1;
            DropGuard::new(self, |counter| counter.depth -= 1)
        }

        fn fails_inside(&mut self) -> Result<(), u32> {
            let counter = self.enter();
            Err(counter.depth)?;
            Ok(())
        }
    }

    #[test]
    fn the_closure_runs_at_the_end_of_the_scope() {
        let mut counter = Counter::default();
        {
            let mut inside = counter.enter();
            assert_eq!(inside.depth, 1);
            inside.log.push("through the guard");
        }
        assert_eq!(counter.depth, 0);
        assert_eq!(counter.log, ["through the guard"]);
    }

    #[test]
    fn an_early_return_runs_it() {
        let mut counter = Counter::default();
        assert_eq!(counter.fails_inside(), Err(1));
        assert_eq!(counter.depth, 0);
    }

    #[test]
    fn a_panic_runs_it() {
        let mut counter = Counter::default();
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            let _inside = counter.enter();
            panic!("in the scope");
        }));
        assert!(result.is_err());
        assert_eq!(counter.depth, 0);
    }

    #[test]
    fn nested_guards_end_innermost_first() {
        let mut log = Vec::new();
        {
            let mut outer = DropGuard::new(&mut log, |log| log.push("outer"));
            let _inner = DropGuard::new(&mut *outer, |log| log.push("inner"));
        }
        assert_eq!(log, ["inner", "outer"]);
    }

    #[test]
    fn a_closure_without_captures_has_a_named_type() {
        let mut counter = Counter::default();
        {
            let mut outer = counter.enter_named();
            let inner = outer.enter_named();
            assert_eq!(inner.depth, 2);
        }
        assert_eq!(counter.depth, 0);
    }

    #[test]
    fn a_captured_value_is_moved_into_the_closure() {
        let mut value = String::from("changed");
        let saved = String::from("saved");
        {
            let mut guard = DropGuard::new(&mut value, move |value| *value = saved);
            guard.push('!');
            assert_eq!(*guard, "changed!");
        }
        assert_eq!(value, "saved");
    }

    #[test]
    fn a_shared_reference_cleans_up_through_a_cell() {
        let open = RefCell::new(vec!["if"]);
        {
            open.borrow_mut().push("quote");
            let guard = DropGuard::new(&open, |open| {
                open.borrow_mut().pop();
            });
            assert_eq!(*guard.borrow(), ["if", "quote"]);
        }
        assert_eq!(*open.borrow(), ["if"]);
    }

    #[test]
    fn dismiss_skips_the_closure_and_gives_the_reference_back() {
        let mut counter = Counter::default();
        let inside = counter.enter();
        let counter = DropGuard::dismiss(inside);
        counter.log.push("after");
        assert_eq!(counter.depth, 1);
    }

    #[test]
    fn debug_shows_the_value() {
        let mut depth = 3;
        let guard = DropGuard::new(&mut depth, |_| {});
        assert_eq!(format!("{guard:?}"), "DropGuard { inner: 3, .. }");
    }
}
