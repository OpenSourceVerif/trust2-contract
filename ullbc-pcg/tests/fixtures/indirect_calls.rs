pub fn via_pointer<'a>(select: for<'b> fn(&'b i32) -> &'b i32, x: &'a i32) -> &'a i32 {
    select(x)
}

pub trait Select {
    fn select<'a>(&self, first: &'a i32, second: &i32) -> &'a i32;
}

pub fn via_method<'a, T: Select>(chooser: &T, x: &'a i32, y: &i32) -> &'a i32 {
    chooser.select(x, y)
}

pub unsafe fn via_variadic(f: unsafe extern "C" fn(i32, ...) -> i32) -> i32 {
    unsafe { f(1, 2) }
}
