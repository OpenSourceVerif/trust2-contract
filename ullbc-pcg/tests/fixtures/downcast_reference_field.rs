pub enum Borrowed<'a> { One(&'a i32), Empty }

pub fn project_ref<'a>(x: Borrowed<'a>) -> Option<&'a i32> {
    match x { Borrowed::One(y) => Some(y), Borrowed::Empty => None }
}

pub fn borrowed_variant<'a>(x: &Borrowed<'a>, other: &'a i32) -> &'a i32 {
    match x { Borrowed::One(y) => *y, Borrowed::Empty => other }
}

#[derive(Clone, Copy)]
pub struct Item<'a>(&'a i32);
pub enum Choices<'a> { Pair(Item<'a>, Item<'a>), Empty }

pub fn choose<'a>(x: Choices<'a>, fallback: Item<'a>) -> Item<'a> {
    match x { Choices::Pair(left, _) => left, Choices::Empty => fallback }
}

pub enum SameRegion<'a> { Left(&'a i32), Right(&'a i32) }

pub fn read_copied_variant(x: &SameRegion<'_>) -> i32 {
    let copied = match *x {
        SameRegion::Left(left) => left,
        SameRegion::Right(right) => right,
    };
    *copied
}
