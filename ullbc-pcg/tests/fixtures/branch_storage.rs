pub struct Pair {
    pub first: i32,
    pub second: i32,
}
fn number(seed: i32) -> i32 {
    seed
}
fn pair(seed: i32) -> Pair {
    Pair {
        first: seed,
        second: 2,
    }
}
fn read(r: &i32) -> i32 {
    *r
}

pub fn one(left: bool, item: i32) -> i32 {
    let r = if left { &number(item) } else { &item };
    read(r)
}

pub fn two(left: bool, item: i32) -> i32 {
    let r = if left { &number(item) } else { &number(2) };
    read(r)
}

pub fn write(left: bool, mut item: i32) -> i32 {
    let r = if left { &mut number(item) } else { &mut item };
    *r = 9;
    read(r)
}

pub fn unused(left: bool, item: i32) -> i32 {
    let _r = if left { &number(item) } else { &item };
    number(item)
}

pub fn field(left: bool, item: i32) -> i32 {
    let r = if left { &pair(item).first } else { &item };
    read(r)
}
