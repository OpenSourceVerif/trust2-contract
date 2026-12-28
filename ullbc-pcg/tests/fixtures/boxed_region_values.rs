pub struct List<'a, 'b> {
    pub first: &'a mut i32,
    pub second: &'b mut i32,
    pub tail: Option<Box<List<'a, 'b>>>,
}

pub fn move_box<'a, 'b>(node: Box<List<'a, 'b>>) -> List<'a, 'b> {
    *node
}

pub fn consume(mut list: List<'_, '_>) {
    while let Some(tail) = list.tail {
        list = *tail;
    }
}

#[derive(Clone, Copy)]
pub struct Cursor<'a>(&'a str);

impl Cursor<'_> {
    fn matches(&mut self, next: &str) -> bool {
        self.0 == next
    }
}

#[derive(Clone, Copy)]
pub struct Item<'a>(&'a str);

impl<'a> Item<'a> {
    fn text(&self) -> &'a str {
        self.0
    }
}

pub struct Stack<'a> {
    next: Option<Item<'a>>,
}

impl<'a> Stack<'a> {
    fn pop(&mut self) -> Option<Item<'a>> {
        self.next.take()
    }
}

pub struct State<'a> {
    cursor: Cursor<'a>,
    stack: Stack<'a>,
}

pub fn owned_box_repack(mut state: Box<State<'_>>) -> Result<Box<State<'_>>, Box<State<'_>>> {
    let mut cursor = state.cursor;
    let mut matched = true;
    while let Some(item) = state.stack.pop() {
        matched = cursor.matches(item.text());
        if !matched {
            break;
        }
    }
    if matched {
        state.cursor = cursor;
        Ok(state)
    } else {
        Err(state)
    }
}
pub fn construct_vector(value: &mut i32) -> Vec<&mut i32> {
    vec![value]
}
