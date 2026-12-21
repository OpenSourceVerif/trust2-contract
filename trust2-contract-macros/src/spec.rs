//! A contract on a named forwarding function. Keeping the same call in both
//! builds makes rustc check the target path, argument order and return type.
use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, Error, ExprPath, FnArg, Pat, Result, Signature, Token, Visibility,
    parse::{Parse, ParseStream},
};

struct Spec {
    attrs: Vec<Attribute>,
    vis: Visibility,
    sig: Signature,
    target: ExprPath,
}

impl Parse for Spec {
    fn parse(input: ParseStream) -> Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        if attrs.is_empty() {
            return Err(input.error("expected at least one precondition or postcondition"));
        }
        for attr in &attrs {
            let name = &attr.path().segments.last().unwrap().ident;
            if name != "precondition" && name != "postcondition" {
                return Err(Error::new_spanned(
                    attr,
                    "expected a precondition or postcondition",
                ));
            }
        }
        let vis = input.parse()?;
        let sig: Signature = input.parse()?;
        if matches!(sig.safety, syn::Safety::Unsafe(_))
            || sig.constness.is_some()
            || sig.asyncness.is_some()
            || sig.abi.is_some()
            || sig.variadic.is_some()
            || !sig.generics.params.is_empty()
            || sig.generics.where_clause.is_some()
        {
            return Err(Error::new_spanned(
                sig,
                "expected a safe non-generic Rust signature",
            ));
        }
        input.parse::<Token![=]>()?;
        let target: ExprPath = input.parse()?;
        if target.path.segments.len() < 2 {
            return Err(Error::new_spanned(
                target,
                "use a qualified target path such as library::function",
            ));
        }
        input.parse::<Token![;]>()?;
        Ok(Self {
            attrs,
            vis,
            sig,
            target,
        })
    }
}

pub fn expand(input: TokenStream) -> Result<TokenStream> {
    let Spec {
        attrs,
        vis,
        sig,
        target,
    } = syn::parse2(input)?;
    let mut args = Vec::new();
    for arg in &sig.inputs {
        if let FnArg::Typed(typed) = arg
            && let Pat::Ident(pat) = typed.pat.as_ref()
            && pat.by_ref.is_none()
            && pat.subpat.is_none()
            && pat.mutability.is_none()
        {
            args.push(&pat.ident);
        } else {
            return Err(Error::new_spanned(arg, "expected a named value parameter"));
        }
    }
    #[cfg(feature = "verify")]
    let marker = {
        let name = crate::r#impl::crate_name_ident();
        quote!(#[::#name::trusted])
    };
    #[cfg(not(feature = "verify"))]
    let marker = TokenStream::new();
    Ok(quote! {
        #marker
        #(#attrs)*
        #vis #sig { #target(#(#args),*) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_arguments_in_order() {
        let expanded = expand(quote! {
            #[precondition(x >= y)]
            pub fn difference(x: i32, y: i32) -> i32 = lib::sub;
        })
        .unwrap();
        let item: syn::ItemFn = syn::parse2(expanded).unwrap();
        assert_eq!(*item.block, syn::parse_quote!({ lib::sub(x, y) }));
        assert_eq!(item.attrs.len(), 1 + usize::from(cfg!(feature = "verify")));
    }

    #[test]
    fn rejects_ambiguous_or_incomplete_declarations() {
        for input in [
            quote!(fn f() = lib::f;),
            quote!(#[trusted] fn f() = lib::f;),
            quote!(#[precondition(true)] fn f() = f;),
            quote!(#[precondition(true)] fn f(_: i32) = lib::f;),
            quote!(#[precondition(true)] fn f() = lib::f();),
            quote!(#[precondition(true)] fn f<T>() = lib::f;),
        ] {
            assert!(expand(input.clone()).is_err(), "{input}");
        }
    }
}
