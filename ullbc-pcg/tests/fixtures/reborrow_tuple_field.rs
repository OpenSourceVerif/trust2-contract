pub fn shared<'a>(p: (&'a i32, u32)) -> &'a i32 {
    &*p.0
}

pub fn exclusive<'a>(p: (&'a mut i32, u32)) -> &'a mut i32 {
    &mut *p.0
}
