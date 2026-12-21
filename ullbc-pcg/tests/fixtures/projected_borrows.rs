pub struct Pair {
    pub x: i32,
    pub y: i32,
}

pub fn field_join(mut p: Pair, left: bool) -> Pair {
    let v = if left {
        p.x = 7;
        1
    } else {
        2
    };
    p.y = v;
    p
}

pub fn change(mut p: Pair) -> Pair {
    let r = &mut p.x;
    *r = 7;
    p
}

pub fn disjoint(mut p: Pair) -> Pair {
    let x = &mut p.x;
    let y = &mut p.y;
    *x = 3;
    *y = 4;
    p
}

pub fn nested(mut p: (Pair, i32)) -> (Pair, i32) {
    let r = &mut p.0.x;
    let s = &mut *r;
    *s = 7;
    *r = p.1;
    p
}

pub fn choose(mut p: Pair, left: bool) -> Pair {
    if left {
        let r = &mut p.x;
        *r = 7;
    } else {
        let r = &mut p.y;
        *r = 8;
    }
    p
}

pub fn borrow_choice(mut p: Pair, left: bool) -> Pair {
    let r = if left { &mut p.x } else { &mut p.y };
    *r = 7;
    p
}

pub fn loop_fields(mut p: Pair, mut n: u32) -> Pair {
    while n != 0 {
        let r = &mut p.x;
        *r = p.y;
        n -= 1;
    }
    p
}

pub fn read_arg(r: &i32) -> i32 {
    *r
}

pub fn return_arg(r: &mut i32) -> &mut i32 {
    *r = 7;
    r
}

pub fn shared_field(p: Pair) -> i32 {
    let r = &p.x;
    let s = &p.y;
    *r + *s
}

pub fn shared_field_reborrow(p: &Pair) -> i32 {
    let r = &p.x;
    *r
}

pub fn loop_borrow(mut p: Pair, mut n: u32) -> Pair {
    let mut r = &mut p.x;
    while n > 0 {
        *r = 7;
        r = &mut p.y;
        n -= 1;
    }
    *r = 9;
    p
}

pub fn call_two_phase(mut p: Pair) -> Pair {
    let r = return_arg(&mut p.x);
    *r = 8;
    p
}

pub fn call_value(p: Pair) -> i32 {
    read_arg(&p.y)
}


pub fn identity_shared(x: &i32) -> &i32 {
    x
}

pub fn call_ref(p: Pair) -> i32 {
    let r = identity_shared(&p.x);
    *r
}

pub struct Counter(i32);
impl Counter {
    fn read(&self) -> i32 { self.0 }
    fn write(&mut self, v: i32) { self.0 = v; }
}
pub fn two_phase_call(mut n: Counter) {
    n.write(n.read());
}

pub struct Buffer<'a>(&'a mut [u8]);

impl Buffer<'_> {
    fn set_first(&mut self, value: u8) {
        self.0[0] = value;
    }

    fn len(&self) -> usize {
        self.0.len()
    }
}

pub struct BufferHandle<'a, 'b> {
    buffer: &'a mut Buffer<'b>,
}

pub fn two_phase_through_field(handle: BufferHandle<'_, '_>) -> usize {
    handle.buffer.set_first(7);
    handle.buffer.len()
}

fn choose_ref<'a, T>(left: bool, a: &'a mut T, b: &'a mut T) -> &'a mut T {
    if left { a } else { b }
}
pub fn call_choose(left: bool) -> (i32, i32) {
    let mut a = 1;
    let mut b = 2;
    *choose_ref(left, &mut a, &mut b) = 3;
    (a, b)
}


fn first_shared<'a>(a: &'a i32, _: &i32) -> &'a i32 { a }
pub fn erased_reference_read() {
    let a = 1;
    let b = 2;
    let c = &a;
    let d = &b;
    let _unused = first_shared(c, d);
}

fn shorten<'a: 'b, 'b: 'c, 'c>(x: &'a i32) -> &'c i32 { x }
fn independent<'a: 'b, 'b>(_: &'b i32) -> &'a i32 { &11 }

pub fn transitive_call(x: &i32) -> i32 { *shorten(x) }
pub fn independent_call(x: &i32) -> i32 { *independent(x) }
