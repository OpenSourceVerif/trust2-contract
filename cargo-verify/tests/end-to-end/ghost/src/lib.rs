use trust2_contract::prelude::*;

#[ghost(n: i32, m: i32 => witness: i32 = |value| value)]
#[precondition(x == n + m; n == n)]
#[postcondition(|r: i32| r == n + m; witness == r)]
pub fn preserve(x: i32) -> i32 {
    contract_assert!(x == n + m);
    if x == 0 {
        return 0;
    }
    x
}

#[ghost(expected: i32)]
#[precondition(x == expected)]
#[postcondition(|r| r == expected)]
pub fn verify_again(x: i32) -> i32 {
    x
}

#[ghost(=> positive: bool = |value| value)]
#[postcondition(|r| r == positive && r == (x > 0))]
pub fn output_only(x: i32) -> bool {
    x > 0
}

#[ghost]
#[postcondition(|r| r == 24)]
pub fn caller() -> i32 {
    ghost!(let (n, witness) = preserve(24); 10, 14);
    contract_assert!(witness == 24);
    {
        ghost!(let (_positive, witness) = output_only(n));
        trust2_contract::contract_assert!(_positive && witness);
    }
    ghost!(let result = verify_again(n); witness);
    result
}

#[ghost(g: i32)]
#[precondition(g == 0)]
pub fn restore_ghost_binding() {
    {
        let (r#g, _) = (1i32, ());
        let _ = g;
        contract_assert!(g == 1);
        ghost!(let _ = verify_again(1); g);
    }
    contract_assert!(g == 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erased_signature_and_calls() {
        let ordinary: fn(i32) -> i32 = preserve;
        assert_eq!(ordinary(7), 7);
        assert_eq!(caller(), 24);
    }
}
