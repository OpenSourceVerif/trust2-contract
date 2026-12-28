use trust2_contract::prelude::*;

pub fn nonempty_range_with_shadowing() {
    let i = 5u8;
    contract_assert!(each!(i: u8 in 0..i; false));
}
