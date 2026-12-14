{{#rule contract.statement}}

# Statement Annotations

Statement annotations express conditions at a particular point in a function body.

{{#syntax ContractStatement Instantiation}}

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

{{#rule contract.statement.boundary}}

## Implementation boundaries <a id="contract.statement.boundary-title"></a>

- **Frontend `rust-llbc`**: supports assertions and assumptions, retaining their conditions, kinds, and positions.
- **Backend `llbc-why3`**: translates them to WhyML `assert` and `assume`, respectively.

See [Assertions](assertions.md) and [Assumptions](assumptions.md) for specific uses and limitations.
