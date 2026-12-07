//! title: 分支字段借用与 LLBC 落点追踪 (choose_write)
//! summary: 对齐路线图 P6：展示分支内字段可变借用 (p.x vs other)、CFG 汇合边 (bb2 → bb3) 合成 Expand(p) 与条件 Resolve 锚点，并精确重构至结构化 LLBC。
//! focus: ULLBC-PCG / Slide P6

use trust2_contract::prelude::*;

pub struct Pair {
    pub x: i32,
    pub y: i32,
}

#[postcondition(|res| (left && res.x == 10 && res.y == p.y) || (!left && res.x == p.x && res.y == p.y))]
pub fn choose_write(mut p: Pair, mut other: i32, left: bool) -> Pair {
    let r = if left { &mut p.x } else { &mut other };
    *r = 10;
    p
}

#[postcondition(|sum| sum == 3)]
pub fn disjoint_field_borrows(mut p: Pair) -> i32 {
    let rx = &mut p.x;
    let ry = &mut p.y;
    *rx = 1;
    *ry = 2;
    p.x + p.y
}
