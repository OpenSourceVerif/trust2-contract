use proc_macro::TokenStream;

mod r#impl;

#[proc_macro_attribute]
pub fn precondition(attr: TokenStream, item: TokenStream) -> TokenStream {
    r#impl::precondition(attr.into(), item.into()).into()
}

#[proc_macro_attribute]
pub fn postcondition(attr: TokenStream, item: TokenStream) -> TokenStream {
    r#impl::postcondition(attr.into(), item.into()).into()
}

/// Uses the annotated function's contract as an explicit verification assumption.
#[proc_macro_attribute]
pub fn trusted(attr: TokenStream, item: TokenStream) -> TokenStream {
    r#impl::trusted(attr.into(), item.into()).into()
}

#[proc_macro_attribute]
pub fn invariant(attr: TokenStream, item: TokenStream) -> TokenStream {
    r#impl::invariant(attr.into(), item.into()).into()
}

#[proc_macro]
pub fn contract_assert(expr: TokenStream) -> TokenStream {
    r#impl::contract_assert(expr.into()).into()
}

#[proc_macro]
pub fn contract_assume(expr: TokenStream) -> TokenStream {
    r#impl::contract_assume(expr.into()).into()
}

#[proc_macro]
pub fn forall(expr: TokenStream) -> TokenStream {
    r#impl::forall(expr.into()).into()
}

#[proc_macro]
pub fn exists(expr: TokenStream) -> TokenStream {
    r#impl::exists(expr.into()).into()
}
