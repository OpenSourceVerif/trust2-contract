//! Runnable Prusti verification cases corresponding to `chat.md`.
//!
//! Default mode (`--crate-type=bin` with no extra `--cfg`) compiles, verifies
//! in Prusti, and executes at runtime. Optional `--cfg` flags enable individual
//! rejected or negative cases discussed in `chat.md`.

use prusti_contracts::*;

// ============================================================================
// 1. `NotCopy`: consuming vs borrowing pure predicates (`chat.md` lines 1-35)
// ============================================================================

/// Non-`Copy` wrapper with derived `Clone`.
#[derive(Clone)]
struct NotCopy {
    /// Stored integer payload.
    val: i32,
}

/// Pure predicate taking `NotCopy` by value.
#[pure]
fn consume_val(_x: NotCopy) -> bool {
    true
}

/// Pure predicate taking `NotCopy` by shared reference.
#[pure]
fn consume_ref(_x: &NotCopy) -> bool {
    true
}

/// Value-inspecting pure predicate taking `&NotCopy`.
#[pure]
fn has_val(x: &NotCopy, expected: i32) -> bool {
    x.val == expected
}

/// Borrowing in `prusti_assert!` (`Fn -> bool` closure) works and keeps `x` live.
#[ensures(result == 0)]
fn check_assert_by_ref() -> i32 {
    let x = NotCopy { val: 0 };
    prusti_assert!(consume_ref(&x));
    prusti_assert!(has_val(&x, 0));
    x.val
}

/// A function precondition generates a standalone spec item rather than a
/// capturing `Fn` closure, so consuming `x` once in `#[requires]` is accepted.
#[requires(consume_val(x))]
#[ensures(result == x.val)]
fn accept_val_once(x: NotCopy) -> i32 {
    x.val
}

/// Value snapshots vs reference snapshots (`chat.md` lines 29-35):
/// - `a === b` compares `NotCopy` value snapshots (equal when `val` matches).
/// - `*ra === *rb` dereferences `&NotCopy` back to value snapshots (also equal).
/// - `ra1 === ra2` on `&NotCopy` compares reference snapshots (referee address + value).
fn check_val_vs_ref_snapshots() {
    let a = NotCopy { val: 7 };
    let b = NotCopy { val: 7 };
    prusti_assert!(a === b);

    let ra1 = &a;
    let ra2 = &a;
    let rb = &b;
    prusti_assert!(ra1 === ra2);
    prusti_assert!(*ra1 === *rb);
    prusti_assert!(has_val(ra1, 7) && has_val(rb, 7));
}

/// Rejected (`E0507`): `prusti_assert!` wraps the expression in an `Fn` closure,
/// so moving captured `x: NotCopy` out of it fails borrow checking.
#[cfg(reject_assert_move)]
fn reject_assert_move_case() {
    let x = NotCopy { val: 0 };
    prusti_assert!(consume_val(x));
}

/// Rejected (`E0382`): even in `#[requires]`, calling `consume_val(x)` twice
/// violates Rust's substructural move check on the spec function parameter.
#[cfg(reject_requires_twice)]
#[requires(consume_val(x) && consume_val(x))]
fn reject_requires_twice_case(x: NotCopy) {
    let _ = x;
}

/// Rejected by Prusti: `#[derive(Clone)]` generates an impure `Clone::clone`,
/// which cannot be called inside specifications.
#[cfg(reject_derived_clone)]
fn reject_derived_clone_case() {
    let x = NotCopy { val: 0 };
    prusti_assert!(consume_val(x.clone()));
}

/// Verification failure: `&NotCopy` snapshots retain referee address identity,
/// so references to distinct locals `a` and `b` cannot be proved snapshot-equal
/// even when `*ra === *rb` holds.
#[cfg(reject_ref_snap_distinct)]
fn reject_ref_snap_distinct_case() {
    let a = NotCopy { val: 7 };
    let b = NotCopy { val: 7 };
    let ra = &a;
    let rb = &b;
    prusti_assert!(ra === rb);
}

// ============================================================================
// 2. `Ast` normalization: consuming vs borrowing (`chat.md` lines 37-67)
// ============================================================================

/// Minimal AST implementing neither `Copy`, `Clone`, nor `PartialEq`.
enum Ast {
    /// Already normalized integer literal.
    Literal(i32),
    /// Reducible `n + 0` node.
    AddZero(i32),
}

/// Consuming normalization used in both runtime execution and specifications.
#[pure]
fn normalize(ast: Ast) -> Ast {
    match ast {
        Ast::Literal(n) => Ast::Literal(n),
        Ast::AddZero(n) => Ast::Literal(n),
    }
}

/// Borrowing normalization (`chat.md` lines 52-59).
#[pure]
fn normalize_ref(ast: &Ast) -> Ast {
    match ast {
        Ast::Literal(n) => Ast::Literal(*n),
        Ast::AddZero(n) => Ast::Literal(*n),
    }
}

/// Borrowing `normalize_ref` lets specifications express idempotence directly.
fn check_idempotent_by_ref(ast: &Ast) {
    let normalized = normalize_ref(ast);
    prusti_assert!(normalize_ref(&normalized) === normalized);
    prusti_assert!(normalize_ref(&normalized) === normalize_ref(ast));
}

/// Rejected (`E0382`): consuming `normalize(ast)` twice on the same `Ast`
/// parameter fails move checking even inside `predicate!`.
#[cfg(reject_idempotent_val)]
predicate! {
    fn idempotent_val(ast: Ast) -> bool {
        normalize(normalize(ast)) === normalize(ast)
    }
}

/// Verification failure (`chat.md` lines 41-43, 67): Prusti generates a VC for
/// `#[pure]` functions requiring panic-freedom, so `todo!()` is rejected.
#[cfg(reject_pure_todo)]
#[pure]
fn normalize_todo(_ast: &Ast) -> Ast {
    todo!()
}

// ============================================================================
// 3. `Ghost<Ast>`, `Deref`, `==` vs `===`, & quantifiers (`chat.md` lines 68-97)
// ============================================================================

/// Quantifier workaround (`chat.md` lines 89-91): proves idempotence of the
/// consuming `normalize(Ast) -> Ast` without `Clone` or `normalize_ref`.
fn check_idempotent_forall() {
    prusti_assert!(forall(|a: Ast, b: Ast|
        (a === b) ==> (normalize(normalize(a)) === normalize(b))
    ));
}

/// Retains a `Ghost<Ast>` snapshot across a consuming runtime call `normalize(ast)`
/// and proves idempotence for that specific input via quantifiers.
#[ensures(result === normalize(ast))]
fn consume_and_prove_for_input(ast: Ast) -> Ast {
    let saved: Ghost<Ast> = Ghost::new_ref(&ast);
    let once = normalize(ast);
    prusti_assert!(forall(|a: Ast|
        (a === *saved) ==> (once === normalize(a))
    ));
    prusti_assert!(forall(|a: Ast, b: Ast|
        (a === *saved && b === *saved)
            ==> (normalize(normalize(a)) === normalize(b))
    ));
    once
}

/// Record with a custom `PartialEq` that ignores `tag`, contrasting runtime `==`
/// with `Ghost<T>`'s structural snapshot `==` (`chat.md` lines 94-97).
struct Tagged {
    /// Logical key compared by `PartialEq`.
    key: i32,
    /// Auxiliary metadata ignored by `PartialEq` but included in snapshots.
    tag: i32,
}

#[refine_trait_spec]
impl PartialEq for Tagged {
    #[pure]
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Tagged {}

/// Demonstrates how `Ghost<T>` differs from `T` (`chat.md` lines 94-97):
/// 1. `Ghost<Ast>` is `Copy` even though `Ast` is neither `Copy` nor `Clone`.
/// 2. `Ghost<Ast>` supports `==` / `!=` as structural snapshot equality even
///    though `Ast` does not implement `PartialEq` (`a === b` desugars to
///    `Ghost::new_ref(&a) == Ghost::new_ref(&b)`).
/// 3. Even when `T` implements custom `#[pure] PartialEq`, `Ghost<T>`'s `==`
///    still compares full structural snapshots rather than calling `T::eq`.
#[ensures(result == 30)]
fn check_ghost_vs_value_behavior() -> i32 {
    let g_add: Ghost<Ast> = Ghost::new(Ast::AddZero(42));
    let g_copy: Ghost<Ast> = g_add;
    let g_lit: Ghost<Ast> = Ghost::new(Ast::Literal(42));
    let g_norm: Ghost<Ast> = ghost! { normalize(Ast::AddZero(42)) };

    prusti_assert!(g_add == g_copy);
    prusti_assert!(g_add != g_lit);
    prusti_assert!(g_norm == g_lit);

    let t1 = Tagged { key: 1, tag: 10 };
    let t2 = Tagged { key: 1, tag: 20 };
    prusti_assert!(t1 == t2);
    prusti_assert!(Ghost::new_ref(&t1) != Ghost::new_ref(&t2));
    prusti_assert!(t1 !== t2);
    t1.tag + t2.tag
}

/// Rejected (`E0308`, `chat.md` lines 86-87): `Ghost<Ast>` does not coerce to `Ast`.
#[cfg(reject_ghost_direct)]
fn reject_ghost_direct_case(ast: Ast) {
    let g = Ghost::new_ref(&ast);
    prusti_assert!(normalize(normalize(g)) === normalize(g));
}

/// Rejected (`E0507`, `chat.md` lines 68-70): `Ghost<Ast>: Deref<Target = Ast>`
/// yields `&Ast`, so `*g` still cannot be moved into `normalize(Ast)`.
#[cfg(reject_ghost_deref_move)]
fn reject_ghost_deref_move_case(ast: Ast) {
    let g = Ghost::new_ref(&ast);
    prusti_assert!(normalize(normalize(*g)) === normalize(*g));
}

/// Rejected (`E0369`, `chat.md` line 96): `Ast` itself cannot use `==` without
/// `PartialEq`, whereas `Ghost<Ast>` can.
#[cfg(reject_ast_eq)]
fn reject_ast_eq_case(a: Ast, b: Ast) {
    prusti_assert!(a == b);
}

/// Negative verification probe confirming assertions are not vacuously proved.
#[cfg(negative_probe)]
fn negative_probe_case() {
    check_idempotent_forall();
    prusti_assert!(Ghost::new(Ast::AddZero(1)) == Ghost::new(Ast::Literal(1)));
}

fn main() {
    assert!(check_assert_by_ref() == 0);
    assert!(accept_val_once(NotCopy { val: 9 }) == 9);
    check_val_vs_ref_snapshots();

    let sample = Ast::AddZero(42);
    check_idempotent_by_ref(&sample);
    check_idempotent_forall();
    let normalized = consume_and_prove_for_input(sample);
    match normalized {
        Ast::Literal(n) => assert!(n == 42),
        Ast::AddZero(_) => unreachable!(),
    }

    assert!(check_ghost_vs_value_behavior() == 30);
}
