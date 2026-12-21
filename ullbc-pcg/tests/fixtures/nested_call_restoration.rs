fn transfer<'a, 'b, 'c>(
    x: &'a mut &'b mut &'c mut i32,
    y: &'b mut &'c mut i32,
    z: &'c mut i32,
) {
    *y = z;
    *x = y;
}

pub fn restore_after_call() {
    let (mut a, mut b, mut c) = (1, 2, 3);
    let mut ra = &mut a;
    let mut rb = &mut b;
    let rc = &mut c;
    let mut rra = &mut ra;
    let rrb = &mut rb;
    let rrra = &mut rra;

    transfer(rrra, rrb, rc);
    ***rrra = 1;
    **rrb = 2;
    *rc = 3;
}
