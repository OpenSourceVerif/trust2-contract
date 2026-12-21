pub struct Pair {
    pub x: u32,
    pub y: u32,
}

pub fn read_then_overwrite(p: &mut Pair) {
    let _x = p.x;
    let _y = p.y;
    *p = Pair { x: 1, y: 2 };
}
