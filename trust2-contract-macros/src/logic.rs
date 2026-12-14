//! A closed expression language keeps a logic definition independent of program state.
use proc_macro2::{Ident, TokenStream};
use quote::quote;
use syn::{Block, Error, Expr, FnArg, ItemFn, Pat, Result, ReturnType, Stmt, Type};

fn scalar(ty: &mut Type) -> Result<()> {
    if let Type::Path(path) = ty
        && let Some(id) = path.path.get_ident()
        && matches!(
            id.to_string().as_str(),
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
        )
    {
        // A user type may shadow a primitive name and overload operators.
        *ty = syn::parse_quote!(::core::primitive::#id);
        return Ok(());
    }
    Err(Error::new_spanned(
        ty,
        "expected a fixed-width integer, bool or char",
    ))
}

fn block(body: &Block, params: &[&Ident]) -> Result<()> {
    match body.stmts.as_slice() {
        [Stmt::Expr(expr, None)] => expression(expr, params),
        _ => Err(Error::new_spanned(
            body,
            "expected a single pure expression",
        )),
    }
}

fn expression(expr: &Expr, params: &[&Ident]) -> Result<()> {
    match expr {
        Expr::Path(path)
            if path.qself.is_none() && params.iter().any(|p| path.path.is_ident(*p)) =>
        {
            Ok(())
        }
        Expr::Lit(lit)
            if matches!(
                lit.lit,
                syn::Lit::Bool(_) | syn::Lit::Char(_) | syn::Lit::Int(_)
            ) =>
        {
            Ok(())
        }
        Expr::Paren(e) => expression(&e.expr, params),
        Expr::Group(e) => expression(&e.expr, params),
        Expr::Block(e) => block(&e.block, params),
        Expr::Unary(e) if matches!(e.op, syn::UnOp::Not(_) | syn::UnOp::Neg(_)) => {
            expression(&e.expr, params)
        }
        Expr::Binary(e)
            if matches!(
                e.op,
                syn::BinOp::Eq(_)
                    | syn::BinOp::Ne(_)
                    | syn::BinOp::Lt(_)
                    | syn::BinOp::Le(_)
                    | syn::BinOp::Gt(_)
                    | syn::BinOp::Ge(_)
                    | syn::BinOp::And(_)
                    | syn::BinOp::Or(_)
                    | syn::BinOp::Add(_)
                    | syn::BinOp::Sub(_)
                    | syn::BinOp::Mul(_)
            ) =>
        {
            expression(&e.left, params)?;
            expression(&e.right, params)
        }
        Expr::If(e) if let Some((_, otherwise)) = &e.else_branch => {
            expression(&e.cond, params)?;
            block(&e.then_branch, params)?;
            expression(otherwise, params)
        }
        _ => Err(Error::new_spanned(
            expr,
            "expected a pure expression over logic function parameters",
        )),
    }
}

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    if !attr.is_empty() {
        return Err(Error::new_spanned(attr, "`#[logic]` takes no arguments"));
    }
    let mut item: ItemFn = syn::parse2(item)?;
    for attr in &item.attrs {
        if !attr.path().is_ident("doc") && !attr.path().is_ident("allow") {
            return Err(Error::new_spanned(
                attr,
                "a logic definition must stand alone",
            ));
        }
    }
    let sig = &mut item.sig;
    if matches!(sig.safety, syn::Safety::Unsafe(_))
        || sig.constness.is_some()
        || sig.asyncness.is_some()
        || sig.abi.is_some()
        || !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
        || sig.inputs.is_empty()
        || sig.variadic.is_some()
    {
        return Err(Error::new_spanned(
            sig,
            "expected a safe, non-generic logic function with parameters",
        ));
    }
    let mut params = Vec::new();
    for input in &mut sig.inputs {
        if let FnArg::Typed(arg) = input
            && let Pat::Ident(p) = arg.pat.as_ref()
            && p.by_ref.is_none()
            && p.mutability.is_none()
            && p.subpat.is_none()
        {
            scalar(&mut arg.ty)?;
            params.push(&p.ident);
        } else {
            return Err(Error::new_spanned(
                input,
                "expected an immutable value parameter",
            ));
        }
    }
    let ReturnType::Type(_, output) = &mut sig.output else {
        return Err(Error::new_spanned(
            sig,
            "expected an explicit logic return type",
        ));
    };
    scalar(output)?;
    block(&item.block, &params)?;
    #[cfg(feature = "verify")]
    {
        // The normal WhyML body uses local refs. Expose its defining equation
        // to logic callers and verify that equation against the executable body.
        let result = Ident::new("__trust2_logic_result", proc_macro2::Span::mixed_site());
        let body = &item.block;
        let checked =
            crate::r#impl::postcondition(quote!(|#result| #result == #body), quote!(#item));
        // Only Charon runs with the tool namespace and custom cfg registered.
        // Plain cargo check can also enable the verify feature.
        let marker = std::env::var_os("CHARON_ARGS")
            .map(|_| quote!(#[cfg_attr(trust2_verify, trust2::logic)]));
        Ok(quote! { #marker #checked })
    }
    #[cfg(not(feature = "verify"))]
    Ok(quote!(#item))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_closed_conditional() {
        expand(
            quote!(),
            quote!(
                fn max(a: i32, b: i32) -> i32 {
                    if a > b { a } else { b }
                }
            ),
        )
        .unwrap();
    }

    #[test]
    fn rejects_effects_recursion_and_free_names() {
        for item in [
            quote!(
                fn f(x: i32) -> i32 {
                    f(x)
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    if x > 0 { x } else { read() }
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    x + GLOBAL
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    log(x);
                    x
                }
            ),
            quote!(
                fn f(x: &mut i32) -> i32 {
                    *x
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    some_macro!(x)
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    x += 1
                }
            ),
        ] {
            assert!(expand(quote!(), item.clone()).is_err(), "{item}");
        }
    }
}
