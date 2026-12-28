pub struct List<T> {
    head: T,
    tail: Option<Box<List<T>>>,
}

pub fn replace_head<'a>(mut list: List<&'a mut i32>, replacement: &'a mut i32) -> List<&'a mut i32> {
    let _old = list.head;
    list.head = replacement;
    list
}

pub struct Buffer<'a> {
    bytes: &'a [u8],
    consumed: usize,
}

pub fn advance(buffer: &mut Buffer<'_>, amount: usize) {
    buffer.bytes = &buffer.bytes[amount..];
    buffer.consumed += amount;
}

pub fn remaining_bytes(buffer: &Buffer<'_>) -> usize {
    buffer.bytes.len()
}
