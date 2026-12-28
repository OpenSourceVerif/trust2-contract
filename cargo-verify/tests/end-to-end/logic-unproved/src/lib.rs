use trust2_contract::prelude::*;

#[logic]
pub fn max2(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[logic]
pub fn max3(a: i32, b: i32, c: i32) -> i32 {
    let m = max2(a, b);
    max2(m, c)
}

#[postcondition(|r| r == max3(a, b, c))]
pub fn wrong_max3(a: i32, b: i32, c: i32) -> i32 {
    let _ = (b, c);
    a
}

uninterpreted! {
    pub fn digest(x: i32) -> i32;
}

#[postcondition(|r| digest(r) == digest(y))]
pub fn unproved_digest_equality(x: i32, y: i32) -> i32 {
    let _ = y;
    x
}
