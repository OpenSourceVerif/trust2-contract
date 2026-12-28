use trust2_contract::prelude::*;

#[postcondition(|c| c >= a; c >= b;)]
pub fn max(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[precondition(a >= b)]
#[postcondition(|c| c + b == a)]
pub fn strict_sub(a: u32, b: u32) -> u32 {
    a - b
}

#[precondition(x < 16)]
#[postcondition(|x2| x2 >= x)]
pub fn square(x: u8) -> u8 {
    x * x
}

#[postcondition(|r| each!(i: u8; i < n; i < r))]
#[postcondition(|r| each!(i: u8 in 0..n; i < r))]
#[postcondition(|r| each!(i: u8 in 0..=n; i <= r))]
pub fn each_bound(n: u8) -> u8 {
    n
}

lemma! {
    transitive(a: i32, b: i32, c: i32)
    requires a <= b && b <= c;
    ensures a <= c;
}

#[allow(
    unused_variables,
    reason = "proof-only inputs are erased in ordinary builds"
)]
#[precondition(x <= y && y <= z)]
#[postcondition(|r| r >= x)]
pub fn upper_bound(x: i32, y: i32, z: i32) -> i32 {
    apply!(transitive(x, y, z));
    z
}

#[precondition(forall!(|i: i32| i != x || i >= 0))]
#[postcondition(|r| r >= 0)]
pub fn nonnegative_from_quantifier(x: i32) -> i32 {
    instantiate!(|i: i32| i != x || i >= 0; x);
    x
}

#[logic]
pub fn larger(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[postcondition(|r| r == larger(x, y))]
pub fn choose(x: i32, y: i32) -> i32 {
    if x < y { y } else { x }
}

#[precondition(x >= 0)]
#[trusted]
#[postcondition(|r| r >= 0)]
pub fn trusted_nonnegative(x: i32) -> i32 {
    x
}

#[precondition(x >= 0)]
#[postcondition(|r| r >= 0)]
pub fn use_trusted_contract(x: i32) -> i32 {
    trusted_nonnegative(x)
}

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

#[trusted]
#[postcondition(|r| r >= x && r >= 0)]
pub fn clamp_nonneg(x: i32) -> i32 {
    core::cmp::max(x, 0)
}

#[postcondition(|r| r >= x && r >= 0)]
pub fn use_clamp_contract(x: i32) -> i32 {
    clamp_nonneg(x)
}

#[precondition(x <= 10)]
#[allow(
    clippy::never_loop,
    reason = "exercise the invariant at the head of an acyclic loop"
)]
pub fn check_loop_head(x: u32) -> u32 {
    let value = x;
    loop_invariant! {
        [let head = value; head == x; head <= 10;]
        loop {
            break;
        }
    }
    value
}

#[precondition(x <= 10; let next = x + 1; next <= 11;)]
#[postcondition(|result| let actual = result; actual == x + 1; let bound = actual; bound <= 11;)]
pub fn increment_with_bindings(x: u32) -> u32 {
    x + 1
}

#[precondition(let both = a && b; both)]
#[postcondition(|r| let both = a && b; r == both; r)]
pub fn boolean_bindings(a: bool, b: bool) -> bool {
    let result = a && b;
    loop_invariant! {
        [let both = a && b; both; result == both]
        while !result {
            return false;
        }
    }
    result
}

#[postcondition(|r| r == 0 || r == x)]
pub fn zero_or_input(x: i32, keep: bool) -> i32 {
    let retain = x >= 0 && keep;
    split_case!(retain);
    if retain { x } else { 0 }
}
