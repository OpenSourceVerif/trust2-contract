#![feature(fn_traits)]

pub trait Pick {
    type Item;
    fn next(&self) -> Option<(u8, Self::Item)>;
}

pub struct Value;

impl Pick for Value {
    type Item = u16;
    fn next(&self) -> Option<(u8, u16)> {
        Some((1, 9))
    }
}

pub fn nominal(value: &Value) -> Option<(u8, u16)> {
    value.next()
}

pub fn wrong_nominal() -> Option<(u8, u32)> {
    None
}

pub fn generic(mut f: impl for<'a> FnMut(&'a u8) -> bool, value: &u8) -> bool {
    f(value)
}

pub fn existential(f: &mut dyn for<'a> FnMut(&'a u8) -> bool, value: &u8) -> bool {
    FnMut::call_mut(f, (value,))
}

pub trait ByteIter: Iterator<Item = u8> {}

pub fn dyn_parent(iterator: &mut dyn ByteIter) -> Option<u8> {
    Iterator::next(iterator)
}

pub fn wrong_scalar() -> u8 {
    0
}

pub trait Access<'a, T> {
    type Item<'b>
    where
        'a: 'b;
}

pub fn pass_gat<'a: 'b, 'b, P: Access<'a, &'a i32>>(value: P::Item<'b>) -> P::Item<'b> {
    value
}

pub fn borrow_iterator_item<I: Iterator>(item: I::Item) {
    let _borrow = &item;
}

pub trait Project<'a> {
    type Item;
}

pub fn wrap_alias_by_map<'a, P: Project<'a>>(
    item: Result<P::Item, ()>,
) -> Result<Option<P::Item>, ()> {
    item.map(Some)
}

pub trait Opaque {
    type Item: ?Sized;
}

pub fn reborrow_unsized_alias<P: Opaque>(item: &P::Item) -> &P::Item {
    &*item
}
