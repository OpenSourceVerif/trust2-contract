use trust2_contract::prelude::*;

#[precondition(Int::from(a) + Int::from(b) >= Int::from(i32::MIN))]
#[precondition(Int::from(a) + Int::from(b) <= Int::from(i32::MAX))]
#[postcondition(|r| Int::from(r) == Int::from(a) + Int::from(b))]
pub fn exact_add(a: i32, b: i32) -> i32 {
    a + b
}

#[precondition(Int::from(a) * Int::from(b) <= Int::from(u32::MAX))]
#[postcondition(|r| Int::from(r) == Int::from(a) * Int::from(b))]
pub fn exact_mul_u32(a: u32, b: u32) -> u32 {
    a * b
}

#[precondition(a != i32::MIN)]
#[postcondition(|r| Int::from(r) == Int::from(a).abs())]
pub fn abs_i32(a: i32) -> i32 {
    if a < 0 { -a } else { a }
}

#[postcondition(|r| Int::from(r) == Int::from(a).max(Int::from(b)))]
#[postcondition(|r| Int::from(a).min(Int::from(b)) <= Int::from(r))]
pub fn max_min_spec(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[postcondition(|_| forall!(|n: Int| n + Int::new(1) > n))]
#[postcondition(|_| exists!(|n: Int| n > Int::from(i128::MAX)))]
#[postcondition(|_| each!(n: Int in Int::new(0)..Int::new(5); n >= Int::new(0) && n < Int::new(5)))]
pub fn unbounded_quantifiers() {}

#[precondition(Int::from(a) + Int::from(b) >= Int::from(i32::MIN))]
#[precondition(Int::from(a) + Int::from(b) <= Int::from(i32::MAX))]
#[postcondition(|r| r == (Int::from(a) + Int::from(b)).to_i32())]
pub fn roundtrip_to_i32(a: i32, b: i32) -> i32 {
    a + b
}

#[postcondition(|_| Int::from(a) == (Int::from(a) / Int::new(3)) * Int::new(3) + (Int::from(a) % Int::new(3)))]
pub fn div_rem_identity(a: i32) {
    let _ = a;
}

#[postcondition(|_| Int::new(-17) / Int::new(5) == Int::new(-3))]
#[postcondition(|_| Int::new(-17) % Int::new(5) == Int::new(-2))]
pub fn div_rem_trunc_toward_zero() {}

#[precondition(x > -100 && x < 100)]
#[postcondition(|r| Int::from(r) == -Int::from(x) && Int::from(r) != Int::new(200))]
pub fn negate_small(x: i32) -> i32 {
    -x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_builds_erase_math_int_specs() {
        assert_eq!(exact_add(10, 20), 30);
        assert_eq!(exact_mul_u32(6, 7), 42);
        assert_eq!(abs_i32(-9), 9);
        assert_eq!(max_min_spec(3, 8), 8);
        unbounded_quantifiers();
        assert_eq!(roundtrip_to_i32(-5, 12), 7);
        div_rem_identity(-17);
        div_rem_trunc_toward_zero();
        assert_eq!(negate_small(12), -12);
    }
}
