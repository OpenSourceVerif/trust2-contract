#![cfg(feature = "verify")]

use trust2_contract::{internal::TypeInvariant, invariant, postcondition, precondition};

fn both(a: bool, b: bool) -> bool {
    a && b
}

#[invariant(both(self.0 != 0 ==> 10 / self.0 > 0, 10 / self.0 > 0 <== self.0 != 0))]
struct Guarded(i32);

#[invariant(self.0 <==> self.1)]
struct Equivalent(bool, bool);

#[precondition(let positive = x > 0; positive ==> x != 0)]
#[postcondition(|result| result > 0 <== x > 0; result == x)]
fn identity(x: i32) -> i32 {
    x
}

#[test]
fn implication_short_circuits_in_both_directions() {
    assert!(Guarded(0).invariant());
    assert!(Guarded(2).invariant());
    assert!(!Guarded(-2).invariant());
    assert_eq!(identity(0), 0);
}

#[test]
fn equivalence_compares_both_operands() {
    for x in [false, true] {
        for y in [false, true] {
            assert_eq!(Equivalent(x, y).invariant(), x == y);
        }
    }
}
