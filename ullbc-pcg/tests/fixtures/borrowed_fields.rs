pub struct Token(pub i32);

pub struct Pair {
    pub x: i32,
    pub y: i32,
}

pub fn shared(token: &Token) -> i32 {
    token.0
}

pub fn write(pair: &mut Pair) {
    pair.x = 7;
}

pub fn nested(pair: &mut (Pair, i32)) {
    let r = &mut pair.0.x;
    *r = pair.1;
}

pub fn branch(pair: &mut Pair, left: bool) {
    let selected = if left { &mut pair.x } else { &mut pair.y };
    *selected = 1;
}

pub fn read_in_loop(pair: &mut Pair, run: bool) {
    while run {
        std::hint::black_box(&pair.x);
    }
}

pub fn return_field(pair: &mut Pair) -> &mut i32 {
    &mut pair.x
}

pub fn held_field_in_loop(pair: &mut Pair, run: bool) {
    let hold = &pair.x;
    while run {
        std::hint::black_box(hold);
        std::hint::black_box(&pair.x);
    }
}

pub fn other_field_in_loop(pair: &mut Pair, run: bool) {
    let hold = &pair.x;
    while run {
        std::hint::black_box(hold);
        std::hint::black_box(&pair.y);
    }
}

pub struct Strings {
    pub first: String,
    pub second: String,
}

pub fn replace_in_loop(mut pair: Strings, other: &Strings) {
    let mut done = false;
    while !done {
        pair.first = other.second.clone();
        done = pair.second.is_empty();
    }
}

pub struct References<'a, 'b> {
    pub first: &'a i32,
    pub second: &'b i32,
}

pub fn shared_reference_field_in_loop(pair: &References<'_, '_>, run: bool) {
    while run {
        std::hint::black_box(&*pair.second);
    }
}
