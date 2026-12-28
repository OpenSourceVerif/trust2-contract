pub struct Pair<'a, 'b> {
    first: &'a u32,
    second: &'b str,
}

pub fn second<'b>(pair: &Pair<'_, 'b>) -> &'b str {
    pair.second
}

pub struct Nested<'a, 'b> {
    value: &'a &'b u32,
}

pub fn nested<'a, 'b>(pair: &Nested<'a, 'b>) -> &'a &'b u32 {
    pair.value
}

pub struct Same<'a> {
    left: &'a u32,
    right: &'a u32,
}

pub fn repeated<'a>(pair: &Same<'a>) -> &'a u32 {
    pair.right
}

pub fn consume(pair: &Same<'_>) -> u32 {
    let value = {
        let shared = pair;
        let field = shared.left;
        *field
    };
    value
}

pub struct StaticField {
    value: &'static u32,
}

pub fn borrow_declared_static(container: &StaticField) -> &&'static u32 {
    &container.value
}
