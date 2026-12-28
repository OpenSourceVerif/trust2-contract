use trust2_contract::prelude::*;

pub mod helpers {
    use trust2_contract::prelude::*;

    #[logic]
    pub fn min2(a: i32, b: i32) -> i32 {
        if a < b { a } else { b }
    }
}

#[logic]
pub fn max2(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

#[logic]
pub fn max3(a: i32, b: i32, c: i32) -> i32 {
    let m: i32 = max2(a, b);
    max2(m, c)
}

#[logic]
pub fn clamp(x: i32, lo: i32, hi: i32) -> i32 {
    let capped = helpers::min2(x, hi);
    let capped = max2(capped, lo);
    capped
}

#[postcondition(|r| r == max3(a, b, c))]
pub fn compute_max3(a: i32, b: i32, c: i32) -> i32 {
    let first = if a > b { a } else { b };
    if first > c { first } else { c }
}

#[postcondition(|r| r == clamp(x, lo, hi))]
pub fn compute_clamp(x: i32, lo: i32, hi: i32) -> i32 {
    let capped = if x < hi { x } else { hi };
    if capped > lo { capped } else { lo }
}

uninterpreted! {
    pub fn digest(x: i32) -> i32;
}

lemma! {
    digest_congruence(a: i32, b: i32)
    requires a == b;
    ensures digest(a) == digest(b);
}

#[precondition(x == y)]
#[postcondition(|r| digest(r) == digest(y))]
pub fn preserve_digest(x: i32, y: i32) -> i32 {
    let _ = y;
    apply!(digest_congruence(x, y));
    contract_assert!(digest(x) == digest(y));
    x
}

#[precondition(forall!(|k: i32| digest(k) >= 0))]
#[postcondition(|r| digest(r) >= 0)]
pub fn digest_nonneg_from_quantifier(x: i32) -> i32 {
    instantiate!(|k: i32| digest(k) >= 0; x);
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_builds_keep_logic_and_erase_uninterpreted() {
        assert_eq!(max3(3, 9, 5), 9);
        assert_eq!(compute_max3(3, 9, 5), 9);
        assert_eq!(clamp(12, 0, 10), 10);
        assert_eq!(compute_clamp(-4, 0, 10), 0);
        assert_eq!(preserve_digest(7, 7), 7);
        assert_eq!(digest_nonneg_from_quantifier(7), 7);
    }
}
