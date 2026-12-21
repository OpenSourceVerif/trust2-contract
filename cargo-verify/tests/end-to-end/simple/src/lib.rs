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
