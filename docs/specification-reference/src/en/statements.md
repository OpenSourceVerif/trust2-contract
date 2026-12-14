{{#rule contract.statement}}

# Statement Annotations

Statement annotations express conditions at a particular point in a function body.

{{#syntax ContractStatement LoopInvariant}}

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

{{#rule contract.statement.boundary}}

## Implementation boundaries <a id="contract.statement.boundary-title"></a>

- **Frontend `rust-llbc`**: supports assertions and assumptions, retaining their conditions, kinds, and positions.
- **Backend `llbc-why3`**: translates them to WhyML `assert` and `assume`, respectively.

See [Assertions](assertions.md) and [Assumptions](assumptions.md) for specific uses and limitations.
