struct List {
    head: i32,
    tail: Option<Box<List>>,
}

fn moved_input<'a: 'a>(list: &'a mut List) {
    let mut current = list;
    while let Some(tail) = &mut current.tail {
        current = &mut **tail;
    }
}

fn borrowed_field<'a: 'a>(list: &'a mut List) {
    let mut current = &mut list.tail;
    while let Some(tail) = current {
        current = &mut tail.tail;
    }
}

fn moved_input_with_live_reborrow(list: &mut List, steps: usize) -> &mut i32 {
    let mut outside = 0;
    let temp = &mut outside;
    let live = &mut *temp;
    let mut index = 0;
    let mut current = list;
    while index < steps {
        current = match current.tail {
            Some(ref mut tail) => tail,
            None => unreachable!(),
        };
        index += 1;
    }
    let _value = *live;
    &mut current.head
}

fn moved_input_with_competing_root<'a>(list: &'a mut List, other: &'a mut List, left: bool) {
    let mut current = if left { list } else { other };
    while let Some(tail) = &mut current.tail {
        current = &mut **tail;
    }
}

fn count_shared(list: &List) -> usize {
    let mut current = list;
    let mut len = 0;
    while let Some(ref next) = &current.tail {
        len += 1;
        current = next;
    }
    len
}

fn count_with_another_root(list: &List) -> usize {
    let mut current = list;
    let mut len = 0;
    let other = List { head: 0, tail: None };
    while let Some(ref next) = &current.tail {
        len += 1;
        current = if len == 1 { next } else { &other };
    }
    len
}

struct Node {
    value: i32,
    other: i32,
    next: Option<Box<Node>>,
}

fn borrowed_value_at_end(list: &mut Node) -> &mut i32 {
    let mut cursor = &mut *list;
    let mut value = &mut cursor.value;
    while let Some(ref mut next) = cursor.next {
        cursor = next;
        value = &mut cursor.value;
    }
    value
}

fn borrowed_different_field_at_end(list: &mut Node) -> &mut i32 {
    let mut cursor = &mut *list;
    let mut value = &mut cursor.value;
    while let Some(ref mut next) = cursor.next {
        cursor = next;
        value = &mut cursor.other;
    }
    value
}

fn cursor_stores_either_tail(first: &mut List, second: &mut List) {
    let mut cursor = &mut *first;
    let stationary = &mut *second;
    let mut chosen = None;
    let mut run = true;
    while run {
        cursor = cursor.tail.as_mut().unwrap();
        run = cursor.head > 1;
        chosen = if cursor.head > 0 {
            Some(&mut cursor.tail)
        } else {
            Some(&mut stationary.tail)
        };
    }
    *chosen.unwrap() = None;
    first.tail = None;
}

fn iterator_keeps_source(input: &mut [u8], run: bool) {
    let mut chunks = input.chunks(2);
    while run {
        std::hint::black_box(chunks.next());
    }
}

fn iterator_changes_source<'a>(left: &'a mut [u8], right: &'a mut [u8], run: bool) {
    let mut chunks = left.chunks(2);
    while run {
        std::hint::black_box(chunks.next());
        chunks = right.chunks(2);
    }
}

fn iterator_stores_item() -> i32 {
    let mut data = vec![1, 2, 3];
    let mut chosen = &mut 0;
    for item in data.iter_mut() {
        chosen = &mut *item;
    }
    *chosen
}

fn iterator_stores_item_or_unrelated_local(use_item: bool) -> i32 {
    let mut data = vec![1, 2, 3];
    let mut unrelated = 5;
    let mut chosen = &mut 0;
    for item in data.iter_mut() {
        chosen = if use_item { &mut *item } else { &mut unrelated };
    }
    *chosen
}

struct Cycle<T> {
    lead: T,
    next: Option<Box<Cycle<T>>>,
}

impl<T> Cycle<T> {
    fn push(&mut self, _value: T) {}
}

#[allow(while_true)]
fn independent_aggregate_regions<'a, 'b>(
    mut left: Cycle<&'a mut i32>,
    mut right: Cycle<&'b mut i32>,
) {
    while true {
        let l = left.lead;
        let r = right.lead;
        left = *left.next.unwrap();
        right = *right.next.unwrap();
        left.push(l);
        right.push(r);
    }
}

fn layered_reference_chain(run: bool) -> i32 {
    let (mut first, mut second, mut third) = (0, 1, 2);
    let root = &mut first;
    let mut middle = &mut second;
    let mut tail = &mut third;
    while run {
        middle = &mut *root;
        tail = &mut *middle;
    }
    *tail = 1;
    *middle = 2;
    *root = 3;
    third
}

fn main() {}
