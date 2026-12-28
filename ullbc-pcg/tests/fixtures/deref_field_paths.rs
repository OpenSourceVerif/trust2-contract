pub struct Reader<'a, 'b> {
    pointer: &'a &'b i32,
}

pub fn read_through_field(reader: Reader<'_, '_>) -> i32 {
    **reader.pointer
}

pub struct Slot<'a, 'b> {
    pointer: &'a mut &'b mut i32,
}

pub fn replace_nested<'a, 'b, 'c: 'b>(slot: Slot<'a, 'b>, value: &'c mut i32) {
    *slot.pointer = value;
}

pub struct Pair {
    x: i32,
    y: i32,
}

pub struct TwoPointees<'a> {
    pair: &'a mut Pair,
    scalar: &'a mut i32,
}

pub fn write_two_fields(value: TwoPointees<'_>) {
    value.pair.x = 1;
    *value.scalar = 2;
}
