{{#rule contract.statement}}

# Statement Annotations

Statement annotations express conditions at a particular point in a function body.

{{#syntax ContractStatement SplitCase LoopInvariant Lemma LemmaParameters Apply Instantiation}}

{{#rule contract.statement.intro}}

## Semantics

An [assertion](assertions.md) states a condition to establish at its location. An [assumption](assumptions.md) supplies a condition for reasoning from that location. Both may refer to variables in scope and describe the state at the annotation.

{{#rule contract.statement.example}}

## Example

```rust,ignore
use trust2_contract::prelude::*;

pub fn check(x: u8) {
    contract_assume!(x < 16);
    contract_assert!(x <= 15);
}
```

The assertion follows from the preceding assumption. This does not prove that `x < 16` holds for every call to `check`.


## Quantifier instantiation

`instantiate!(|i: T| P; value);` asks the verifier to prove the instance of `P` at `value`. Write the predicate explicitly and supply one typed binder. Rust checks the witness against the binder type and checks that the predicate has type `bool`. The binder is local to the predicate. The witness reads names in the surrounding scope.

The annotation expands to a checked `contract_assert!` with a local binding for the witness. An instance can follow from an available universal hypothesis or from other facts at the annotation. Once proved, it is available to subsequent proof obligations. Ordinary builds erase the annotation.

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(forall!(|i: i32| i != x || i >= 0))]
#[postcondition(|r| r >= 0)]
pub fn nonnegative(x: i32) -> i32 {
    instantiate!(|i: i32| i != x || i >= 0; x);
    x
}
```

## Loop invariants

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(n <= 10)]
pub fn count(n: u32) -> u32 {
    let mut i = 0;
    loop_invariant! {
        [i <= n; i <= 10;]
        while i < n {
            i += 1;
        }
    }
    i
}
```

`loop_invariant!` wraps a `loop` or a `while` with a Boolean guard. Its clauses can read values in scope at the loop head. The macro combines them with `&&` in source order and accepts a trailing semicolon. The invariant precedes evaluation of the `while` guard, including on first entry and after `continue`. Each nested loop has its own annotation.

Charon preserves the loop-head specification and its captures in LLBC. A loop with no back edge keeps an entry assertion. WhyML receives an `invariant` clause. Loop termination requires a separate variant.

## Proof by cases

`split_case!(P);` marks a point where Why3 can split the remaining proof into the cases `P` and `!P`. The Boolean condition can refer to variables in scope at the annotation. The proof must account for both cases. Ordinary Rust builds erase the annotation.

```rust,ignore
use trust2_contract::prelude::*;

#[postcondition(|result| result == 0 || result == x)]
pub fn zero_or_input(x: i32, keep: bool) -> i32 {
    let retain = x >= 0 && keep;
    split_case!(retain);
    if retain { x } else { 0 }
}
```

{{#rule contract.statement.boundary}}

## Implementation boundaries <a id="contract.statement.boundary-title"></a>

- **Frontend `rust-llbc`**: retains the condition, kind, and position of assertions, assumptions, and case splits.
- **Backend `llbc-why3`**: translates assertions and assumptions to WhyML `assert` and `assume`. A case split produces two guarded proof cases.

See [Assertions](assertions.md) and [Assumptions](assumptions.md) for specific uses and limitations.

## Lemmas and applications

`lemma!` generates a proof obligation from the premise to the conclusion, even for unused lemmas. `apply!` checks the premise at the call site and makes the conclusion available afterwards.

```rust,ignore
use trust2_contract::prelude::*;

lemma! {
    transitive(a: i32, b: i32, c: i32)
    requires a <= b && b <= c;
    ensures a <= c;
}

#[precondition(x <= y && y <= z)]
pub fn upper_bound(x: i32, y: i32, z: i32) -> i32 {
    apply!(transitive(x, y, z));
    contract_assert!(x <= z);
    z
}
```

Write one `requires` and one `ensures` per lemma. Use fixed-width integers, `bool` or `char` for parameters. Pass variable names or literals as arguments. Ordinary builds erase declarations and applications.
