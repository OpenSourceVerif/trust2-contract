pub struct Duo<'a, 'b> { pub x: &'a u8, pub y: &'b u8 }
pub trait Inspect { fn inspect(&self) -> u8; }
pub fn named<'a,'b,'s>(x: &'s Duo<'a,'b>) -> &'s Duo<'a,'b> { &*x }
pub fn mutable<'a,'b,'s>(x: &'s mut Duo<'a,'b>) -> &'s mut Duo<'a,'b> { &mut *x }
pub fn dynamic_local(x: &dyn Inspect) { let _borrow = &*x; }
