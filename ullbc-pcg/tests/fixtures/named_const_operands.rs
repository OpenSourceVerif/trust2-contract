const LIMIT: i32 = 13;
static STATIC: i32 = 41;

struct Pair<const N: i32> {
    first: i32,
    second: i32,
}

impl<const N: i32> Pair<N> {
    const VALUES: Self = Self { first: N, second: LIMIT };
}

pub fn generic_named<const N: i32>(input: &mut i32) {
    let holder = Pair::<N>::VALUES;
    if holder.first < N {
        *input = LIMIT;
    }
}

pub fn static_read() -> i32 {
    STATIC
}

pub fn reference_const() -> &'static i32 {
    const ALIAS: &i32 = &LIMIT;
    ALIAS
}
