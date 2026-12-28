pub fn shared_slot(x: &u32) {
    let y = x;
    let _r = &y;
}

pub fn exclusive_slot(x: &u32) {
    let mut y = x;
    let _r = &mut y;
}

pub fn mutable_value(x: &mut u32) {
    let y = x;
    let _r = &y;
}
