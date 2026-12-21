pub struct Pair {
    pub x: i32,
    pub y: i32,
}

fn same(a: &i32, b: &i32) -> bool {
    *a == *b
}

pub fn field_comparison(a: &Pair, b: &Pair) -> bool {
    same(&a.x, &b.x)
}
