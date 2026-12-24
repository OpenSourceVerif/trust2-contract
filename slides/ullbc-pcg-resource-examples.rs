//! Resource annotations for ullbc-pcg-to-llbc-spec.md.
//! These comments describe individual obligations with logical snapshot and share parameters.
//! The initializer in mutable_borrow is split to expose the storage boundary.

pub fn mutable_borrow() -> i32 {
    let mut x: i32;
    // 1.1
    //@ assert Storage(i32, loc(x), Full)
    x = 0;
    // 1.2
    //@ assert Own(i32, loc(x), v, Full)
    let r = &mut x;
    // 1.3
    //@ assert Ref(mut, i32, loc(r), loc(x), unit)
    // 1.4 after opening the dereference, before preparing the overwrite
    //@ assert Own(i32, addr(r), v, Full)
    *r = 1;
    // 1.5 after releasing the loan, before copying x
    //@ assert Own(i32, loc(x), v_now, Full)
    x
}

pub fn shared_aliases() -> i32 {
    let x = 7;
    //@ assert Own(i32, loc(x), v, Full)  // see 1.2
    let r = &x;
    let s = r;
    // 1.6
    //@ assert Read(i32, loc(x), v, πr) ** Read(i32, loc(x), v, πs)
    let _first = *r;
    *s
}

pub fn moved_reference() -> i32 {
    let mut x = 0;
    //@ assert Own(i32, loc(x), v, Full)  // see 1.2
    let r = &mut x;
    //@ assert Ref(mut, i32, loc(r), loc(x), unit)  // see 1.3
    let s = r;
    // 1.7
    //@ assert Own(i32, addr(s), v, Full)
    *s = 3;
    x
}

pub fn reborrow() -> i32 {
    let mut x = 0;
    //@ assert Own(i32, loc(x), v, Full)  // see 1.2
    let r = &mut x;
    //@ assert Ref(mut, i32, loc(r), loc(x), unit)  // see 1.3
    let s = &mut *r;
    // 1.8
    //@ assert Own(i32, addr(s), v, Full)
    *s = 1;
    x
}

pub struct Pair {
    pub x: i32,
    pub y: i32,
}

pub fn change(mut p: Pair) -> Pair {
    let r = &mut p.x;
    // 1.9
    //@ assert Own(i32, field(loc(p),y), vy, Full)
    *r = 7;
    // 1.10 after collapsing fields, before moving p
    //@ assert Own(Pair, loc(p), (vx_now, vy), Full)
    p
}

pub fn borrow_choice(mut p: Pair, left: bool) -> Pair {
    let r = if left { &mut p.x } else { &mut p.y };
    // 1.11
    //@ assert if b then Own(i32,px,vx,Full) else Own(i32,py,vy,Full)
    *r = 7;
    p
}

pub fn change_array(i: usize) -> [u8; 4] {
    let mut array = [0u8; 4];
    let original = &mut array;
    let slice: &mut [u8] = &mut *original;
    slice[i] = 7;
    // 1.12
    //@ assert Arr(u8, loc(array), 4, vs_now, Full)
    array
}

// 1.13 output resource only
//@ ensures R(i32, addr(result), Full)
pub fn return_arg(r: &mut i32) -> &mut i32 {
    *r = 7;
    r
}

pub fn call_two_phase(mut p: Pair) -> Pair {
    let r = return_arg(&mut p.x);
    // see 1.13 for R
    // 1.14 The two resources must coexist.
    //@ assert R(i32, addr(r), Full) ** W(i32, addr(r), i32, field(loc(p),x))
    *r = 8;
    p
}

pub fn loop_fields(mut p: Pair, mut n: u32) -> Pair {
    // 1.15 candidate for the field resources used in the loop
    //@ invariant R(i32, field(loc(p),x), Full) ** Read(i32, field(loc(p),y), vy, πy)
    while n != 0 {
        let r = &mut p.x;
        //@ assert Read(i32, field(loc(p),y), vy, πy)  // see 1.6
        *r = p.y;
        n -= 1;
    }
    p
}

// 1.1 Shared views of storage before initialization.
pub fn share_slot() -> bool {
    let mut slot = std::mem::MaybeUninit::<i32>::uninit();
    let a = &slot;
    let b = &slot;
    //@ assert Storage(i32, loc(slot), 1/2) ** Storage(i32, loc(slot), 1/2)
    let same = std::ptr::eq(a, b);
    //@ assert Storage(i32, loc(slot), Full)
    slot.write(0);
    same
}

// 1.2 A snapshot obtained from an argument.
pub fn from_input(n: i64) -> i64 {
    let x = n;
    //@ assert Own(i64, loc(x), n, Full)
    x
}

// 1.3 A shared slice carries its length.
pub fn slice_length() -> usize {
    let xs = [10, 20, 30];
    let r: &[i32] = &xs;
    //@ assert Ref(shared, [i32], loc(r), index(loc(xs), 0), 3)
    r.len()
}

// 1.4 Reading through a shared reference.
pub fn read_half() -> i32 {
    let x = 7;
    let r = &x;
    //@ assert Own(i32, addr(r), 7, 1/2)
    *r
}

// 1.5 The loan is still live at the second write.
pub fn write_twice() -> i32 {
    let mut x = 0;
    let r = &mut x;
    *r = 1;
    //@ assert Own(i32, addr(r), 1, Full)
    *r = 2;
    //@ assert Own(i32, loc(x), 2, Full)
    x
}

// 1.6 Three paths sharing one value.
pub fn three_reads() -> i32 {
    let x = 7;
    let r = &x;
    let s = r;
    let t = s;
    //@ assert Read(i32, loc(x), 7, 1/3) ** Read(i32, loc(x), 7, 1/3)
    //@     ** Read(i32, loc(x), 7, 1/3)
    *r + *s + *t
}

// 1.7 The moved-from slot can be initialized again.
pub fn reuse_slot() -> (i32, i32) {
    let (mut x, mut y) = (0, 1);
    let mut r = &mut x;
    let s = r;
    r = &mut y;
    //@ assert Own(i32, addr(s), 0, Full) ** Own(i32, addr(r), 1, Full)
    *s = 3;
    *r = 4;
    (x, y)
}

// 1.8 A shared child temporarily prevents a write through its parent.
pub fn shared_child() -> i32 {
    let mut x = 0;
    let r = &mut x;
    let s = &*r;
    let old = *s;
    //@ assert Own(i32, addr(r), 0, Full)
    *r = old + 1;
    x
}

// 1.9 and 1.10 Independent field loans and their resulting snapshot.
pub fn disjoint(mut p: Pair) -> Pair {
    let x = &mut p.x;
    let y = &mut p.y;
    //@ assert Own(i32, addr(x), vx, Full) ** Own(i32, addr(y), vy, Full)
    *x = 3;
    *y = 4;
    //@ assert Own(Pair, loc(p), (3, 4), Full)
    p
}

// 1.11 Both paths select the same field.
pub fn same_field(mut p: Pair, left: bool) -> Pair {
    let r = if left { p.y = 0; &mut p.x } else { &mut p.x };
    //@ assert Own(i32, field(loc(p),x), vx, Full)
    *r = 7;
    p
}

// 1.12 The slice starts at array index one.
pub fn subslice() -> [u8; 4] {
    let mut array = [0u8; 4];
    let slice = &mut array[1..3];
    slice[0] = 7;
    //@ assert Arr(u8, loc(array), 4, [0,7,0,0], Full)
    array
}

// 1.13 A shared return preserves the caller's read share.
//@ requires R(i32, addr(r), 1/2)
//@ ensures R(i32, addr(result), 1/2)
pub fn return_shared(r: &i32) -> &i32 {
    r
}

// 1.14 Returning a field of the input object.
pub fn project_x(p: &mut Pair) -> &mut i32 {
    &mut p.x
}

pub fn call_project(mut p: Pair) -> Pair {
    let r = project_x(&mut p);
    //@ assert W(i32, addr(r), Pair, loc(p))
    *r = 8;
    p
}

// 1.15 A reference lives across the loop header.
pub fn carry_reference(mut p: Pair, mut n: u32) -> Pair {
    let r = &mut p.x;
    //@ invariant R(i32, addr(r), Full)
    while n != 0 {
        *r = 7;
        n -= 1;
    }
    p
}
