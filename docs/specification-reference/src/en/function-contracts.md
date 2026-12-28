{{#rule contract.function}}

# Function Contracts

A function contract specifies conditions required when a function is called and conditions guaranteed when it returns normally.

{{#syntax FunctionContract Trusted ExternalSpec SpecParameters}}

{{#rule contract.function.intro}}

## Semantics

<a id="grammar-Precondition"></a>[Preconditions](preconditions.md) describe the caller's obligations and the assumptions under which the function body is verified. <a id="grammar-Postcondition"></a>[Postconditions](postconditions.md) describe the function's obligations on return.

Attributes precede the function definition. Preconditions and postconditions may be repeated and interleaved. All stated preconditions are required; all stated postconditions are guarantees to establish. A postcondition alone does not assert termination.

<a id="grammar-ResultPredicate"></a><a id="result-binding"></a>A postcondition binds the returned value with a closure parameter. See [Return-value binding](postconditions.md#result-binding). References to an earlier state use [Old-state Expressions](old.md), whose current interface is restricted.

{{#rule contract.function.example}}

## Example

```rust,ignore
use trust2_contract::prelude::*;

#[precondition(x < 16)]
#[postcondition(|result| result >= x)]
pub fn square(x: u8) -> u8 {
    x * x
}
```

The precondition restricts `x` to values whose square fits in `u8`. The postcondition requires the returned value to be at least `x`.

This example supports both frontend extraction and backend verification. Preconditions and postconditions can also be used separately, or repeated on the same function.

Conditions on methods can refer to `self`. The following contract can be extracted and translated to WhyML:

```rust,ignore
pub struct Counter {
    value: u32,
}

impl Counter {
    #[precondition(self.value < 10)]
    #[postcondition(|r| r == self.value)]
    pub fn get(&self) -> u32 {
        self.value
    }
}
```


## Trusted contracts

`#[trusted]` tells the verifier to use a function's declared contract without proving its body. The same-crate caller still has to establish every precondition and can then use the postconditions. Why3 receives an abstract `val` declaration. An ordinary Rust build uses the original implementation.

Use the attribute on a safe, non-generic synchronous Rust function with a body and by-value fixed-width integers, booleans, characters, or unit as parameter and return types. Recursive groups and bodyless declarations are outside this interface. The Rust compiler and Charon still process the implementation. The author of the trusted contract is responsible for its guarantees and for whether the implementation fits the effect and termination assumptions of the model.

```rust,ignore
use trust2_contract::prelude::*;

#[trusted]
#[precondition(x >= 0)]
#[postcondition(|r| r >= 0)]
pub fn nonnegative(x: i32) -> i32 {
    x
}
```

## Contracts for existing functions

`spec!` declares a forwarding function with a contract. A qualified path selects the target. Rust checks the call, which passes each parameter in declaration order.

```rust,ignore
use trust2_contract::prelude::*;

spec! {
    #[precondition(x >= 0)]
    #[postcondition(|r| r == x)]
    pub fn abs_nonnegative(x: i32) -> i32 = i32::abs;
}

#[precondition(x >= 0)]
#[postcondition(|r| r == x)]
pub fn use_abs(x: i32) -> i32 {
    abs_nonnegative(x)
}
```

Only calls through `abs_nonnegative` use this specification. Direct calls to `i32::abs` are unchanged. The signature limits and semantics of `#[trusted]` apply. Callers prove the preconditions and the author guarantees the postconditions.

## Ghost inputs and results

Use `#[ghost(...)]` above the contract attributes to declare proof-only scalar inputs and,
optionally, one or more ghost results. Each result has an explicit witness whose binder
(here `value`) names the ordinary return value in the witness expression. Later witness
expressions may also reference earlier ghost outputs.

```rust,ignore
use trust2_contract::prelude::*;

#[ghost(offset: i32 => shifted: i32 = |value| value + offset, positive: bool = |value| shifted > 0)]
#[precondition(x >= 0 && x <= 100 && offset >= 1 && offset <= 100)]
#[postcondition(|r| r == x && shifted == r + offset && positive)]
pub fn checked(x: i32) -> i32 {
    x
}

#[ghost]
#[postcondition(|r| r == 7)]
pub fn caller() -> i32 {
    ghost!(let (answer, shifted, positive) = checked(7); 2 + 1);
    contract_assert!(positive && shifted == 10);
    answer
}
```

Inside a function annotated with `#[ghost]`, use `ghost!(let r = f(x); g);` for a call
with ghost inputs and no ghost results. For a function with one or more ghost results, use
`ghost!(let (r, g1, g2) = f(x); ...);` (omitting the semicolon and trailing inputs when
the callee takes no ghost inputs). Ghost parameters are available in the callee's
preconditions, postconditions, and inline proof annotations (`contract_assert!`,
`contract_assume!`, `split_case!`, `loop_invariant!`, `instantiate!`, and `apply!`).
Ghost results are available in the callee's postconditions. The caller's bindings are
visible after the call in their enclosing block, in inline proof annotations, and as
inputs to subsequent ghost calls. Ghost bindings have lexical scope in these proof
contexts. A Rust binding with the same name shadows the ghost binding within the Rust
binding's scope.

Ghost arguments and witnesses accept pure scalar expressions over variables and literals,
using unary `!` and `-`, arithmetic, bitwise, comparison, and Boolean binary operators,
and `if`/`else` expressions. Supported ghost types are `bool`, `char`, and the fixed-width
signed and unsigned Rust integers. Ghost signatures apply to safe, synchronous,
non-generic Rust functions with bodies. Write ghost calls and proof annotations directly
in the annotated function or its nested blocks.

The verification build passes the ghost inputs and proves the postconditions for the
computed witnesses (including arithmetic checks on compound ghost expressions). Ordinary
builds retain the original Rust signature and execute the ordinary call once. Ghost
operands, witnesses, and proof bindings are erased.

{{#rule contract.function.boundary}}

## Implementation boundaries <a id="contract.function.boundary-title"></a>

- **Frontend `rust-llbc`**: supports preconditions/postconditions on ordinary functions and methods with bodies.
- **Backend `llbc-why3`**: supports basic scalar-function contract verification; generic functions and trait declarations still have translation limitations.

### Remaining work

**Bodyless declarations (frontend).** Macros currently carry conditions through the function body, so this form cannot expand:

```rust,ignore
trait Reader {
    #[postcondition(|result| result <= 100)]
    fn read(&self) -> u8;
}
```

Conditions need to be stored on the method declaration for later handling of implementations and calls. How implementations inherit contracts, and whether they may strengthen guarantees, remains to be defined.

**Special function forms (frontend).** Expanding `#[precondition(x < 100)] const fn f(x: u32) -> u32 { x }` calls non-constant helper functions. Extracting `#[postcondition(|r| r > 0)] async fn f() -> u32 { 1 }` encounters unsupported coroutine types. Supporting these forms requires accommodation of constant contexts and of the value obtained when an async function completes, respectively.
