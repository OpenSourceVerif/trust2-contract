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

#[ghost(offset: i32 => shifted: i32 = |value| value + offset, positive: bool = |value| shifted > 0 && value >= 0)]
#[precondition(x >= 0 && x <= 100 && offset >= 1 && offset <= 100)]
#[postcondition(|r| r == x && shifted == r + offset && shifted >= offset && positive)]
pub fn multi_output(x: i32) -> i32 {
    x
}

lemma! {
    ghost_positive_bound(a: i32, b: i32)
    requires a >= 0 && b > 0;
    ensures a >= 0 && b >= 1;
}

#[ghost(base: i32)]
#[precondition(x >= 0 && x <= 40 && base >= 0 && base <= 40)]
#[postcondition(|r| r == x)]
#[allow(
    clippy::never_loop,
    reason = "exercise ghost bindings at the head of an acyclic loop"
)]
pub fn compound_and_proof_sites(x: i32) -> i32 {
    ghost!(let (ans, shifted, positive) = multi_output(x); if x > 0 { base + 1 } else { base + 2 });
    contract_assert!(positive);
    apply!(ghost_positive_bound(ans, shifted));
    loop_invariant! {
        [shifted > 0; base >= 0;]
        loop {
            break;
        }
    }
    contract_assume!(forall!(|k: i32| k != shifted || k > 0));
    instantiate!(|k: i32| k != shifted || k > 0; shifted);
    ans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erased_signature_and_calls() {
        let ordinary: fn(i32) -> i32 = preserve;
        assert_eq!(ordinary(7), 7);
        assert_eq!(caller(), 24);
        let multi: fn(i32) -> i32 = multi_output;
        assert_eq!(multi(5), 5);
        assert_eq!(compound_and_proof_sites(5), 5);
    }
}
