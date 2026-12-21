use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn precondition(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

#[proc_macro_attribute]
pub fn postcondition(_attr: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// Uses the annotated function's contract as an explicit verification assumption.
#[proc_macro_attribute]
pub fn trusted(_attr: TokenStream, item: TokenStream) -> TokenStream {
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

/// Checks an instance of a quantified predicate at the current program point.
#[proc_macro]
pub fn instantiate(_input: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro]
pub fn forall(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro]
pub fn exists(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}

#[proc_macro]
pub fn each(_expr: TokenStream) -> TokenStream {
    TokenStream::new()
}

/// Erased outside verification.
#[proc_macro]
pub fn lemma(_input: TokenStream) -> TokenStream {
    TokenStream::new()
}

/// Erased outside verification.
#[proc_macro]
pub fn apply(_input: TokenStream) -> TokenStream {
    TokenStream::new()
}
