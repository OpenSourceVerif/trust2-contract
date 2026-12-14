use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn precondition(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

#[proc_macro_attribute]
pub fn postcondition(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

#[proc_macro_attribute]
pub fn invariant(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

#[proc_macro]
pub fn contract_assert(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro]
pub fn contract_assume(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}

/// Attaches a list of Boolean invariants to a `while` or `loop` expression.
#[proc_macro]
pub fn loop_invariant(input: TokenStream) -> TokenStream {
    let AnnotatedLoop {
        conditions: _,
        loop_expr,
    } = syn::parse_macro_input!(input as AnnotatedLoop);
    quote::quote!(#loop_expr).into()
}

#[proc_macro]
pub fn forall(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro]
pub fn exists(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}
