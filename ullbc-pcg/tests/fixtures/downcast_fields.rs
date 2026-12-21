pub enum Choice { Left(i32, i32), Right(i32) }
pub fn read(x: Choice) -> i32 { match x { Choice::Left(_, v) => v, Choice::Right(v) => v } }
pub fn shared(x: &Choice) -> i32 { match x { Choice::Left(_, v) => *v, Choice::Right(v) => *v } }

pub fn set(x: &mut Choice) -> i32 {
    let slot = match x { Choice::Left(_, v) => v, Choice::Right(v) => v };
    *slot = 7;
    *slot
}

pub struct Token(u32);

pub enum Payload {
    Two(Token, Token),
    Empty,
}

pub fn replace_after_partial_move(mut x: Payload, replacement: Payload) {
    if let Payload::Two(first, _) = x {}
    x = replacement;
}
