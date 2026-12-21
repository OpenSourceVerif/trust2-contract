struct List<'a, 'b> {
    first: &'a mut i32,
    second: &'b mut i32,
    tail: Option<Box<List<'a, 'b>>>,
}

fn advance<'a, 'b>(mut list: List<'a, 'b>, other: List<'a, 'b>, replace: bool) {
    if replace {
        list = other;
    }
    while let Some(tail) = list.tail {
        list = *tail;
    }
}
