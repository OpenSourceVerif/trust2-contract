use trust2_contract::prelude::*;

spec! {
    #[precondition(x >= y)]
    #[postcondition(|r| r == x - y)]
    fn difference(x: u32, y: u32) -> u32 = u32::wrapping_sub;
}

#[test]
fn invokes_the_target() {
    assert_eq!(difference(7, 2), 5);
}
