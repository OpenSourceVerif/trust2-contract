use trust2_contract::prelude::*;

#[ghost(expected: i32)]
#[precondition(x == expected)]
pub fn requires_matching_input(x: i32) -> i32 {
    x
}

#[ghost]
pub fn wrong_input() -> i32 {
    ghost!(let result = requires_matching_input(2); 1);
    result
}

#[ghost(=> witness: i32 = |result| result)]
#[postcondition(|r| witness > r)]
pub fn wrong_output(x: i32) -> i32 {
    x
}
