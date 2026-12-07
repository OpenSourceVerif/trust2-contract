//! title: 借用集合迁移与四阶段能力演化 (Borrow & 4-Phase PCG)
//! summary: 对齐路线图 P5 与 P7：展示 rustc NLL 借用集合 {bw0, bw1} 跨 ULLBC 规范化与合成 StorageLive 的迁移、引用转移中的四阶段能力变迁，以及借用提前到期后恢复独占权并触发 contract_assert!。
//! focus: Borrow Migration / Slide P5 & P7

use trust2_contract::prelude::*;

#[precondition(seed < 1000)]
#[postcondition(|out| out == seed + 15)]
pub fn transfer_and_assert(seed: i32) -> i32 {
    let mut x = seed;
    let r = &mut x;
    let s = r;
    *s = seed + 15;
    contract_assert!(x == seed + 15);
    x
}

pub fn reborrow_chain(mut a: i32) -> i32 {
    let r1 = &mut a;
    let r2 = &mut *r1;
    *r2 = 42;
    *r1 += 1;
    a
}
