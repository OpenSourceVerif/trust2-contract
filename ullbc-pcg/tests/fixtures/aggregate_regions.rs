pub struct MutablePair<'a, 'b> {
    first: &'a mut i32,
    second: &'b mut i32,
}

pub fn move_pair<'a, 'b>(pair: MutablePair<'a, 'b>) -> MutablePair<'a, 'b> {
    pair
}

#[derive(Clone, Copy)]
pub struct SharedPair<'a, 'b> {
    first: &'a i32,
    second: &'b i32,
}

pub fn copy_pair<'a, 'b>(pair: SharedPair<'a, 'b>) -> SharedPair<'a, 'b> {
    pair
}

pub fn assemble_pair<'a, 'b>(x: &'a i32, y: &'b i32) -> SharedPair<'a, 'b> {
    SharedPair {
        first: x,
        second: y,
    }
}

pub fn duplicate_field(x: &i32) -> SharedPair<'_, '_> {
    SharedPair {
        first: x,
        second: x,
    }
}

pub fn assemble_tuple<'a, 'b>(p: MutablePair<'a, 'b>, n: i32) -> (i32, MutablePair<'a, 'b>) {
    (n, p)
}

pub enum Choice<'a, 'b> {
    Left(&'a i32),
    Right(&'b i32),
}

pub fn choose_left<'a, 'b>(x: &'a i32) -> Choice<'a, 'b> {
    Choice::Left(x)
}

pub fn assemble_array<'a>(x: &'a i32, y: &'a i32) -> [&'a i32; 2] {
    [x, y]
}

pub struct Wrapper<T> {
    pub value: T,
}

pub fn wrap_generic(x: &mut i32) -> Wrapper<&mut i32> {
    Wrapper { value: x }
}
