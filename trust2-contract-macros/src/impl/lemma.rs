//! A lemma is an empty proof function. Its postcondition is a verification
//! obligation even if no call site applies it.
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use syn::{
    Error, Expr, Result, Token, parenthesized,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

syn::custom_keyword!(requires);
syn::custom_keyword!(ensures);

struct Parameter {
    name: Ident,
    ty: Ident,
}

impl Parse for Parameter {
    fn parse(input: ParseStream) -> Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: Ident = input.parse()?;
        if !matches!(
            ty.to_string().as_str(),
            "bool"
                | "char"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
        ) {
            return Err(Error::new(
                ty.span(),
                "expected a fixed-width integer, bool or char",
            ));
        }
        Ok(Self { name, ty })
    }
}

struct Lemma {
    name: Ident,
    params: Punctuated<Parameter, Token![,]>,
    premise: Expr,
    conclusion: Expr,
}

impl Parse for Lemma {
    fn parse(input: ParseStream) -> Result<Self> {
        let name = input.parse()?;
        let params;
        parenthesized!(params in input);
        let params = params.parse_terminated(Parameter::parse, Token![,])?;
        input.parse::<requires>()?;
        let premise = input.parse()?;
        input.parse::<Token![;]>()?;
        input.parse::<ensures>()?;
        let conclusion = input.parse()?;
        input.parse::<Token![;]>()?;
        Ok(Self {
            name,
            params,
            premise,
            conclusion,
        })
    }
}

fn proof_name(name: &Ident) -> Ident {
    format_ident!("__trust2_lemma_{}", name)
}

pub fn declare(input: TokenStream) -> Result<TokenStream> {
    let Lemma {
        name,
        params,
        premise,
        conclusion,
    } = syn::parse2(input)?;
    let proof = proof_name(&name);
    let params = params
        .iter()
        .map(|Parameter { name, ty }| quote!(#name: ::core::primitive::#ty));
    let krate = super::crate_name_ident();
    Ok(quote! {
        #[allow(dead_code, unused_variables)]
        #[::#krate::precondition(#premise)]
        #[::#krate::postcondition(|_| #conclusion)]
        fn #proof(#(#params),*) {}
    })
}

pub fn apply(input: TokenStream) -> Result<TokenStream> {
    let call: syn::ExprCall = syn::parse2(input)?;
    let Expr::Path(path) = call.func.as_ref() else {
        return Err(Error::new_spanned(call.func, "expected a lemma name"));
    };
    if path.qself.is_some() || !path.attrs.is_empty() || !call.attrs.is_empty() {
        return Err(Error::new_spanned(call.func, "expected a local lemma name"));
    }
    let name = path.path.require_ident()?;
    let proof = proof_name(name);
    // The entire call disappears outside verification, so evaluating its
    // arguments must not mutate the program or call arbitrary Rust code.
    let args = call.args;
    for arg in &args {
        match arg {
            Expr::Path(p)
                if p.qself.is_none() && p.path.get_ident().is_some() && p.attrs.is_empty() => {}
            Expr::Lit(lit) if lit.attrs.is_empty() => {}
            Expr::Unary(e)
                if matches!(e.op, syn::UnOp::Neg(_)) && matches!(&*e.expr, Expr::Lit(_)) => {}
            _ => {
                return Err(Error::new_spanned(
                    arg,
                    "expected a variable or a literal as lemma argument",
                ));
            }
        }
    }
    Ok(quote! { self::#proof(#args) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_a_checked_contract_and_matching_call() {
        let item: syn::ItemFn = syn::parse2(
            declare(quote! {
                ordered(a: i32, b: i32) requires a < b; ensures a <= b;
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(item.sig.ident, "__trust2_lemma_ordered");
        assert_eq!(item.attrs.len(), 3);
        assert!(item.block.stmts.is_empty());
        assert_eq!(
            apply(quote!(ordered(x, -2))).unwrap().to_string(),
            quote!(self::__trust2_lemma_ordered(x, -2)).to_string()
        );
    }

    #[test]
    fn rejects_incomplete_lemmas_and_effectful_applications() {
        for decl in [
            quote!(f(x: i32) requires true;),
            quote!(f(x: i32) ensures true;),
            quote!(f(x: String) requires true; ensures true;),
            quote!(f(x: &mut i32) requires true; ensures true;),
            quote!(f(x: i32) requires true; ensures true; { panic!() }),
        ] {
            assert!(declare(decl.clone()).is_err(), "{decl}");
        }
        for call in [
            quote!(f(g())),
            quote!(f({
                x = 3;
                x
            })),
            quote!(f(&mut x)),
            quote!(x.f()),
        ] {
            assert!(apply(call.clone()).is_err(), "{call}");
        }
    }
}
