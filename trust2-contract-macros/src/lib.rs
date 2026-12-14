use proc_macro2::TokenStream as Tokens;
use syn::{
    Expr, Result, bracketed,
    parse::{Parse, ParseStream},
};

struct AnnotatedLoop {
    #[cfg_attr(not(feature = "verify"), allow(dead_code))]
    conditions: Tokens,
    loop_expr: Expr,
}

impl Parse for AnnotatedLoop {
    fn parse(input: ParseStream) -> Result<Self> {
        let conditions;
        bracketed!(conditions in input);
        let conditions = conditions.parse()?;
        let loop_expr = input.parse()?;
        if !matches!(loop_expr, Expr::Loop(_) | Expr::While(_)) {
            return Err(syn::Error::new_spanned(
                loop_expr,
                "expected a `while` or `loop` expression",
            ));
        }
        Ok(Self {
            conditions,
            loop_expr,
        })
    }
}

// functions tagged with `#[proc_macro_attribute]` must currently reside in the root of the crate

#[cfg(not(feature = "verify"))]
include!("lib-dummy.rs");

#[cfg(feature = "verify")]
include!("lib-impl.rs");
