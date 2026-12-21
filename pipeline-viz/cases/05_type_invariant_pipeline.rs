//! title: 类型不变量前端提取链路
//! summary: 展示 #[invariant] 从 TypeInvariant trait 展开、spec_mir 预存、LLBC TypeDecl 收集到后端边界的完整形态。
//! focus: TypeInvariant / Stage 1-5

use trust2_contract::prelude::*;

#[invariant(self.lo <= self.hi)]
pub struct RangeI32 {
    pub lo: i32,
    pub hi: i32,
}

#[precondition(lo <= hi)]
pub fn make_range(lo: i32, hi: i32) -> RangeI32 {
    RangeI32 { lo, hi }
}
