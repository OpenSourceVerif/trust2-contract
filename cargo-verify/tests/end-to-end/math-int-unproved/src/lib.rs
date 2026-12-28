use trust2_contract::prelude::*;

#[postcondition(|r| Int::from(r) == Int::from(a) + Int::from(b))]
pub fn missing_overflow_precondition(a: i32, b: i32) -> i32 {
    a + b
}

#[postcondition(|_| forall!(|n: Int| n > Int::new(0)))]
pub fn false_unbounded_forall() {}

#[postcondition(|r| r == (Int::from(i32::MAX) + Int::new(1)).to_i32())]
pub fn out_of_bounds_to_i32() -> i32 {
    i32::MIN
}
