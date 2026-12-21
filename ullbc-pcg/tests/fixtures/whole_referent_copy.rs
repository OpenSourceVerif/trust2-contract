#[derive(Clone, Copy)]
pub struct Pair<'a, 'b>(&'a i32, &'b i32);

pub fn through_shared<'a, 'b>(p: &Pair<'a, 'b>) -> Pair<'a, 'b> {
    *p
}

pub fn through_mut<'a, 'b>(p: &mut Pair<'a, 'b>) -> Pair<'a, 'b> {
    *p
}

pub fn project_field<'a>(p: &Pair<'a, 'a>) -> &'a i32 {
    p.0
}
