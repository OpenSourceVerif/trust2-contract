pub fn shared_local() {
    let value = 4;
    let mut r = &value;
    loop { r = std::hint::black_box(r); }
}

pub fn changed_root() {
    let mut first = 0;
    let mut second = 1;
    let mut r = &mut first;
    loop {
        std::hint::black_box(r);
        r = &mut second;
    }
}

pub fn three_roots() {
    let (mut first, mut second, mut third) = (0, 1, 2);
    let mut r = &mut first;
    loop {
        std::hint::black_box(r);
        if std::hint::black_box(true) { r = &mut second; } else { r = &mut third; }
    }
}
