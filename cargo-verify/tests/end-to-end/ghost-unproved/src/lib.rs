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

#[ghost(g: i32)]
#[precondition(g == 0)]
pub fn shadowed_assertion() {
    let g = 1;
    contract_assert!(g == 0);
}

#[ghost(g: i32)]
#[precondition(g == 0)]
pub fn shadowed_operand() {
    let g = 1;
    ghost!(let _ = requires_matching_input(0); g);
}

#[ghost(offset: i32 => first: i32 = |value| value + offset, second: bool = |value| first > value)]
#[precondition(x >= 0 && x <= 10 && offset >= 0 && offset <= 10)]
#[postcondition(|r| second)]
pub fn wrong_second_output(x: i32) -> i32 {
    x
}

#[ghost(g: i32)]
#[precondition(g == 1)]
pub fn wrong_compound_input() -> i32 {
    ghost!(let result = requires_matching_input(3); g + 1);
    result
}
