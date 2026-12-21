use trust2_contract::prelude::*;

lemma! {
    check(x: i32)
    requires true;
    ensures true;
}

pub fn rejects_the_local_premise() {
    lemma! {
        check(x: i32)
        requires x > 0;
        ensures x > 0;
    }
    apply!(check(0));
}
