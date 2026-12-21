pub struct Holder<'a> { pub x: &'a i32 }
pub struct Duo<'a, 'b> { pub x: &'a i32, pub y: &'b i32 }
#[inline(never)]
fn inspect<T>(_: T) {}
pub fn mut_holder<'a>(mut h: Holder<'a>) -> Holder<'a> { inspect(&mut h); h }
pub fn shared_holder<'a>(h: Holder<'a>) -> Holder<'a> { inspect(&h); h }
pub fn mut_duo<'a,'b>(mut d: Duo<'a,'b>) -> Duo<'a,'b> { inspect(&mut d); d }
pub fn plain_control(mut x: i32) -> i32 { inspect(&mut x); x }
