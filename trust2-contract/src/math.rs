//! Unbounded mathematical integers for specifications.
//!
//! [`Int`] is a specification-only mathematical integer type backed by Why3's
//! arbitrary-precision `int`. Values of [`Int`] are never constructed or
//! operated on at runtime because ordinary builds erase specifications, and
//! `cargo-verify` rejects uses of [`Int`] in executable code.

use core::cmp::Ordering;
use core::ops::{Add, Div, Mul, Neg, Rem, Sub};

/// An unbounded mathematical integer usable inside specifications.
#[derive(Clone, Copy)]
pub struct Int(());

const SPEC_ONLY_MSG: &str = "`trust2_contract::Int` is only available in specifications";

impl Int {
    /// Constructs a mathematical integer from a signed 128-bit integer literal or value.
    #[allow(unused_variables)]
    pub fn new(value: i128) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Returns the absolute value `|self|`.
    pub fn abs(self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Returns the minimum of `self` and `other`.
    #[allow(unused_variables)]
    pub fn min(self, other: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Returns the maximum of `self` and `other`.
    #[allow(unused_variables)]
    pub fn max(self, other: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `i8` (requires `i8::MIN <= self <= i8::MAX`).
    pub fn to_i8(self) -> i8 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `i16` (requires `i16::MIN <= self <= i16::MAX`).
    pub fn to_i16(self) -> i16 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `i32` (requires `i32::MIN <= self <= i32::MAX`).
    pub fn to_i32(self) -> i32 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `i64` (requires `i64::MIN <= self <= i64::MAX`).
    pub fn to_i64(self) -> i64 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `i128` (requires `i128::MIN <= self <= i128::MAX`).
    pub fn to_i128(self) -> i128 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `u8` (requires `0 <= self <= u8::MAX`).
    pub fn to_u8(self) -> u8 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `u16` (requires `0 <= self <= u16::MAX`).
    pub fn to_u16(self) -> u16 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `u32` (requires `0 <= self <= u32::MAX`).
    pub fn to_u32(self) -> u32 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `u64` (requires `0 <= self <= u64::MAX`).
    pub fn to_u64(self) -> u64 {
        panic!("{SPEC_ONLY_MSG}")
    }

    /// Converts `self` to `u128` (requires `0 <= self <= u128::MAX`).
    pub fn to_u128(self) -> u128 {
        panic!("{SPEC_ONLY_MSG}")
    }
}

macro_rules! impl_from_machine_int {
    ($($ty:ty),* $(,)?) => {
        $(
            impl From<$ty> for Int {
                #[allow(unused_variables)]
                fn from(value: $ty) -> Self {
                    panic!("{SPEC_ONLY_MSG}")
                }
            }
        )*
    };
}

impl_from_machine_int!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);

impl Add for Int {
    type Output = Self;

    #[allow(unused_variables)]
    fn add(self, rhs: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl Sub for Int {
    type Output = Self;

    #[allow(unused_variables)]
    fn sub(self, rhs: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl Mul for Int {
    type Output = Self;

    #[allow(unused_variables)]
    fn mul(self, rhs: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl Div for Int {
    type Output = Self;

    #[allow(unused_variables)]
    fn div(self, rhs: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl Rem for Int {
    type Output = Self;

    #[allow(unused_variables)]
    fn rem(self, rhs: Self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl Neg for Int {
    type Output = Self;

    fn neg(self) -> Self {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl PartialEq for Int {
    #[allow(unused_variables)]
    fn eq(&self, other: &Self) -> bool {
        panic!("{SPEC_ONLY_MSG}")
    }

    #[allow(
        clippy::partialeq_ne_impl,
        unused_variables,
        reason = "resolve != directly to the Int trait impl method for LLBC translation"
    )]
    fn ne(&self, other: &Self) -> bool {
        panic!("{SPEC_ONLY_MSG}")
    }
}

impl Eq for Int {}

impl PartialOrd for Int {
    #[allow(unused_variables)]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        panic!("{SPEC_ONLY_MSG}")
    }

    #[allow(unused_variables)]
    fn lt(&self, other: &Self) -> bool {
        panic!("{SPEC_ONLY_MSG}")
    }

    #[allow(unused_variables)]
    fn le(&self, other: &Self) -> bool {
        panic!("{SPEC_ONLY_MSG}")
    }

    #[allow(unused_variables)]
    fn gt(&self, other: &Self) -> bool {
        panic!("{SPEC_ONLY_MSG}")
    }

    #[allow(unused_variables)]
    fn ge(&self, other: &Self) -> bool {
        panic!("{SPEC_ONLY_MSG}")
    }
}
