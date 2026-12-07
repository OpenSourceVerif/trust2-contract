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

#[postcondition(|r| r == 0 || r == x)]
pub fn zero_or_input(x: i32, keep: bool) -> i32 {
    let retain = x >= 0 && keep;
    split_case!(retain);
    if retain { x } else { 0 }
}
