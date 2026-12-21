pub fn copy_literal() -> &'static str {
    let a = "λ\n\0";
    a
}

#[inline(never)]
fn choose<'a>(a: &'a str, b: &'a str, left: bool) -> &'a str {
    if left { a } else { b }
}

pub fn two_literals(left: bool) -> &'static str {
    choose("x", "y", left)
}

pub fn mixed<'a>(left: bool, arg: &'a str) -> &'a str {
    choose("x", arg, left)
}

fn main() {}

pub fn direct_literal(formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(formatter, "Expected")
}
pub fn read_byte_string() -> [u8; 3] {
    let literal = b"\xc0\x01\n";
    *literal
}

pub struct DebugEntry(usize);

impl std::fmt::Debug for DebugEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "entry({:?})", self.0)
    }
}
