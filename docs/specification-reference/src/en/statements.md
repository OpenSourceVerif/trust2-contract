{{#rule contract.statement}}

# Statement Annotations

Statement annotations express conditions at a particular point in a function body.

{{#syntax ContractStatement SplitCase}}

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
