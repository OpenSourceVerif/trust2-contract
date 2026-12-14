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

#[postcondition(|r| each!(i: u8; i < n; i < r))]
#[postcondition(|r| each!(i: u8 in 0..n; i < r))]
#[postcondition(|r| each!(i: u8 in 0..=n; i <= r))]
pub fn each_bound(n: u8) -> u8 {
    n
}
