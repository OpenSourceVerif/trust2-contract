//! title: 锚点合法性拦截 (Moved Value in Spec)
//! summary: 宿主代码提前 move 掉非 Copy 变量后在 contract_assert! 中读取，展示 spec_mir 在锚点处的 MoveData 合法性诊断。
//! focus: Anchor Legality · Stage 2

use trust2_contract::prelude::*;

pub struct Token {
    pub id: i32,
}

pub fn consume_then_observe(t: Token) -> i32 {
    let moved = t;
    contract_assert!(t.id >= 0);
    moved.id
}
