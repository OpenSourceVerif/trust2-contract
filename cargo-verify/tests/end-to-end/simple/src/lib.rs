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

#[allow(unused_variables, reason = "y is used only in the assertion")]
#[postcondition(|r| x == 0 || x != 0 ==> r != 0)]
pub fn cn_grouping(x: i32, y: i32) -> i32 {
    contract_assert!(x == 0 && y == 0 || x == y ==> y != 0 && x != 0);
    x
}
