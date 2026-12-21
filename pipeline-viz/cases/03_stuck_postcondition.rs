//! title: 未通过的后置条件定位 (Stuck VC)
//! summary: 内联断言、溢出检查与下界后置条件全部通过，唯独过强的后置条件在 split_vc 后精确标记为 Stuck 并回链源码。
//! focus: VC Attribution / Stuck

use trust2_contract::prelude::*;

#[precondition(x > 0 && x < 100)]
#[postcondition(|r| r > x)]
#[postcondition(|r| r > x + 10)]
pub fn buggy_step(x: i32) -> i32 {
    contract_assert!(x >= 1);
    x + 1
}
