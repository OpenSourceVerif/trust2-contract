use trust2_contract::prelude::*;

#[postcondition(|c| c >= a)]
#[postcondition(|c| c >= b)]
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
