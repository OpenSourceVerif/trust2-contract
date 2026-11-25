//! title: 非 Copy 规格擦除与量词
//! summary: 在规格中多次按值消费非 Copy 结构体并使用 forall!/exists!，展示 spec_mir 在 borrowck 前擦除捕获与剥离 Drop。
//! focus: spec_mir Erasure · Quantifiers

use trust2_contract::prelude::*;

pub struct BoxedInt {
    pub val: i32,
}

#[precondition({
    let first = x;
    let second = x;
    let heap_val = Box::new(first.val);
    *heap_val < 100 && second.val >= 0
})]
#[postcondition(|res| {
    let orig = x;
    let out1 = res;
    let out2 = res;
    out1.val == orig.val + 1
        && out2.val > orig.val
        && forall!(|q: BoxedInt| {
            let q1 = q;
            let q2 = q;
            q1.val != res.val || q2.val > x.val
        })
})]
pub fn inc_non_copy(x: BoxedInt) -> BoxedInt {
    BoxedInt { val: x.val + 1 }
}

#[precondition(x <= 1000)]
#[postcondition(|res| {
    res == x + x
        && forall!(|q: u32| q > x || q <= res)
        && exists!(|w: u32| w == x && w <= res)
})]
pub fn double_upper_bound(x: u32) -> u32 {
    let doubled = x + x;
    contract_assert!(forall!(|k: u32| k > x || k <= doubled));
    doubled
}
