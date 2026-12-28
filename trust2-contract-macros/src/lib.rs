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

mod ghost;

use proc_macro2::{Ident, Span};
use std::sync::LazyLock;

fn crate_name_ident() -> Ident {
    Ident::new(&CRATE_NAME, Span::mixed_site())
}

#[cfg(not(test))]
static CRATE_NAME: LazyLock<String> = {
    use proc_macro_crate::FoundCrate;

    LazyLock::new(|| match proc_macro_crate::crate_name("trust2-contract") {
        Ok(FoundCrate::Name(name)) => name,
        Ok(_) => "trust2_contract".into(),
        Err(_) => unreachable!(),
    })
};

#[cfg(test)]
static CRATE_NAME: LazyLock<String> = LazyLock::new(|| "trust2_contract".into());

/// Declares erased scalar contract parameters and an optional ghost result.
#[proc_macro_attribute]
pub fn ghost(
    attr: proc_macro::TokenStream,
    item: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    ghost::expand(attr.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

mod logic;

/// Expose a pure Rust expression as a function in specifications.
#[proc_macro_attribute]
pub fn logic(attr: TokenStream, item: TokenStream) -> TokenStream {
    logic::expand(attr.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Declare an uninterpreted logic function available only in specifications.
#[proc_macro]
pub fn uninterpreted(input: TokenStream) -> TokenStream {
    logic::expand_uninterpreted(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

mod spec;

/// Give a forwarding function a trusted contract for an existing implementation.
#[proc_macro]
pub fn spec(input: TokenStream) -> TokenStream {
    spec::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
