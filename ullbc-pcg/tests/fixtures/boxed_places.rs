pub struct Pair {
    pub x: i32,
    pub y: i32,
}

pub fn owned_read(value: Box<Pair>) -> i32 {
    value.x
}

pub fn shared_read(value: &Box<Pair>) -> i32 {
    value.y
}

pub fn whole_move(value: Box<Pair>) -> Pair {
    *value
}
