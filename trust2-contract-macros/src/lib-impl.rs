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

/// Attaches a list of Boolean invariants to a `while` or `loop` expression.
#[proc_macro]
pub fn loop_invariant(input: TokenStream) -> TokenStream {
    r#impl::loop_invariant(input.into()).into()
}

/// Checks an instance of a quantified predicate at the current program point.
#[proc_macro]
pub fn instantiate(input: TokenStream) -> TokenStream {
    r#impl::instantiate(input.into()).into()
}

#[proc_macro]
pub fn split_case(expr: TokenStream) -> TokenStream {
    r#impl::split_case(expr.into()).into()
}

#[proc_macro]
pub fn forall(expr: TokenStream) -> TokenStream {
    r#impl::forall(expr.into()).into()
}

#[proc_macro]
pub fn exists(expr: TokenStream) -> TokenStream {
    r#impl::exists(expr.into()).into()
}

#[proc_macro]
pub fn each(expr: TokenStream) -> TokenStream {
    r#impl::each(expr.into()).into()
}

/// Declare a checked proof obligation with a premise and a conclusion.
#[proc_macro]
pub fn lemma(input: TokenStream) -> TokenStream {
    r#impl::lemma::declare(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Apply a lemma at this program point, proving its premise.
#[proc_macro]
pub fn apply(input: TokenStream) -> TokenStream {
    r#impl::lemma::apply(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
