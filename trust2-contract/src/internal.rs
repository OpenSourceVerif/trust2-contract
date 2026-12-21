//! Internal runtime/typechecking stubs targeted by `trust2-contract` procedural macros.
//!
//! When the `verify` feature is enabled, macro expansions lower specifications into calls to
//! these helpers so `rustc` typechecks the specification expressions against the surrounding
//! scope. `charon-driver` intercepts and erases them before borrow checking.

/// Delimits the start of a function contract block.
pub fn entry() {}

/// Marks the program point of an inline specification with a 0-based ID.
pub fn anchor(_: u32) {}

/// Attaches a precondition closure to the enclosing function.
pub fn precondition<T: FnOnce() -> bool>(_: T) {}

/// Attaches a postcondition closure receiving the return value `T` to the enclosing function.
pub fn postcondition<T, U: FnOnce(T) -> bool>(_: U) {}

/// Marks a function whose contract is trusted by the verification backend.
pub fn trusted<T: FnOnce() -> bool>(_: T) {}

/// Trait implemented by `#[invariant(...)]` for types carrying data invariants.
pub trait TypeInvariant {
    /// Returns whether `self` satisfies its type invariant.
    fn invariant(&self) -> bool;
}

/// Asserts a logical predicate at the current program point.
pub fn contract_assert<T: FnOnce() -> bool>(_: T) {}

/// Assumes a logical predicate at the current program point.
pub fn contract_assume<T: FnOnce() -> bool>(_: T) {}

/// Attaches a Boolean predicate to a loop head, before evaluation of its guard.
pub fn loop_invariant<T: FnOnce() -> bool>(_: T) {}

/// Requests a proof split on a Boolean predicate at the current program point.
pub fn split_case<T: FnOnce() -> bool>(_: T) {}

/// Universal quantifier over logical values of type `T`.
pub fn forall<T, U: FnOnce(T) -> bool>(_: U) -> bool {
    true
}

/// Existential quantifier over logical values of type `T`.
pub fn exists<T, U: FnOnce(T) -> bool>(_: U) -> bool {
    true
}

/// Logical implication `p ==> q`.
pub fn implies(_: bool, _: bool) -> bool {
    true
}

/// Evaluates a mutable reference expression in the pre-state of a postcondition.
pub fn old<'a, T: ?Sized>(x: &'a &mut T) -> &'a T {
    x
}
