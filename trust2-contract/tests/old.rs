use trust2_contract::prelude::*;

#[postcondition(|_| *p == *old(p) + 1)]
fn increment(p: &mut u32) {
    *p += 1;
}

#[postcondition(|_| forall!(|i: usize| i >= v.len() || v[i] == old(v)[i]))]
fn preserve(v: &mut [u32]) {
    let _ = v;
}

#[test]
fn postconditions_do_not_hold_a_unique_borrow() {
    let mut values = [0, 1];
    increment(&mut values[0]);
    preserve(&mut values);
    assert_eq!(values, [1, 1]);
}
