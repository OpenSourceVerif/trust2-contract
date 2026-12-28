pub fn tuple_chain(pair: (&&i32, &i32)) -> i32 {
    let slot = pair.0;
    **slot
}

pub fn closure_chain(input: &&i32) -> i32 {
    let read = |slot: &&i32| **slot;
    read(input)
}

pub fn direct_chain(slot: &&i32) -> i32 {
    **slot
}
