pub struct Token;
pub struct Two {
    pub first: Token,
    pub second: Token,
}

// The call after the conditional keeps a common successor in ULLBC.
pub fn partial_move(pair: Two, take_first: bool) {
    if take_first {
        drop(pair.first);
    }
    drop(pair.second);
}

pub fn conditional_unique(left: bool) -> i32 {
    let mut x = 1;
    let mut y = 2;
    let r = if left { &mut x } else { &mut y };
    *r = 7;
    x
}

pub fn conditional_shared(left: bool) -> i32 {
    let x = 1;
    let y = 2;
    let mut r = &x;
    if left {
        r = &y;
    }
    *r
}

fn observe(_: &Token) {}

pub fn shared_or_moved(item: Token, other: Token, take_item: bool) {
    let r = if take_item {
        drop(item);
        &other
    } else {
        &item
    };
    observe(r);
}

pub fn read_projection(r: &mut i32, other: &i32, left: bool) -> i32 {
    let s = if left { &*r } else { other };
    *s
}
