// functions tagged with `#[proc_macro_attribute]` must currently reside in the root of the crate

#[cfg(not(feature = "verify"))]
include!("lib-dummy.rs");

#[cfg(feature = "verify")]
include!("lib-impl.rs");

mod spec;

/// Give a forwarding function a trusted contract for an existing implementation.
#[proc_macro]
pub fn spec(input: TokenStream) -> TokenStream {
    spec::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
