//! Pure logic definitions and uninterpreted logic function declarations.
use proc_macro2::{Ident, TokenStream};
use quote::quote;
use syn::{
    Attribute, Block, Error, Expr, FnArg, ItemFn, Pat, Result, ReturnType, Signature, Stmt, Token,
    Type, Visibility,
    parse::{Parse, ParseStream},
};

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

fn validate_signature(sig: &mut Signature) -> Result<Vec<Ident>> {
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
            params.push(p.ident.clone());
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
    Ok(params)
}

fn block(body: &mut Block, scope: &[Ident], self_name: &Ident) -> Result<()> {
    let Some((last, init_stmts)) = body.stmts.split_last_mut() else {
        return Err(Error::new_spanned(body, "expected a pure logic expression"));
    };
    let mut local_scope = scope.to_vec();
    for stmt in init_stmts {
        let Stmt::Local(local) = stmt else {
            return Err(Error::new_spanned(
                stmt,
                "only immutable `let` bindings are allowed before the result expression in a logic function",
            ));
        };
        if !local.attrs.is_empty() {
            return Err(Error::new_spanned(
                local,
                "attributes are not supported on bindings in logic functions",
            ));
        }
        let Some(init) = &mut local.init else {
            return Err(Error::new_spanned(
                local,
                "a `let` binding in a logic function requires an initializer",
            ));
        };
        if let Some((_, diverge)) = &init.diverge {
            return Err(Error::new_spanned(
                diverge.as_ref(),
                "`let ... else` is not supported in logic functions",
            ));
        }
        expression(&mut init.expr, &local_scope, self_name)?;
        let bound_ident = match &mut local.pat {
            Pat::Ident(p)
                if p.attrs.is_empty()
                    && p.by_ref.is_none()
                    && p.mutability.is_none()
                    && p.subpat.is_none() =>
            {
                p.ident.clone()
            }
            Pat::Type(pat_ty) if pat_ty.attrs.is_empty() => {
                scalar(&mut pat_ty.ty)?;
                match pat_ty.pat.as_ref() {
                    Pat::Ident(p)
                        if p.attrs.is_empty()
                            && p.by_ref.is_none()
                            && p.mutability.is_none()
                            && p.subpat.is_none() =>
                    {
                        p.ident.clone()
                    }
                    other => {
                        return Err(Error::new_spanned(
                            other,
                            "expected an immutable identifier binding in a logic function",
                        ));
                    }
                }
            }
            other => {
                return Err(Error::new_spanned(
                    other,
                    "expected an immutable identifier binding in a logic function",
                ));
            }
        };
        local_scope.push(bound_ident);
    }
    match last {
        Stmt::Expr(expr, None) => expression(expr, &local_scope, self_name),
        _ => Err(Error::new_spanned(
            last,
            "expected a trailing pure expression in a logic function",
        )),
    }
}

fn expression(expr: &mut Expr, scope: &[Ident], self_name: &Ident) -> Result<()> {
    match expr {
        Expr::Path(path)
            if path.attrs.is_empty()
                && path.qself.is_none()
                && scope.iter().any(|p| path.path.is_ident(p)) =>
        {
            Ok(())
        }
        Expr::Lit(lit)
            if lit.attrs.is_empty()
                && matches!(
                    lit.lit,
                    syn::Lit::Bool(_) | syn::Lit::Char(_) | syn::Lit::Int(_)
                ) =>
        {
            Ok(())
        }
        Expr::Paren(e) if e.attrs.is_empty() => expression(&mut e.expr, scope, self_name),
        Expr::Group(e) if e.attrs.is_empty() => expression(&mut e.expr, scope, self_name),
        Expr::Block(e) if e.attrs.is_empty() && e.label.is_none() => {
            block(&mut e.block, scope, self_name)
        }
        Expr::Unary(e)
            if e.attrs.is_empty() && matches!(e.op, syn::UnOp::Not(_) | syn::UnOp::Neg(_)) =>
        {
            expression(&mut e.expr, scope, self_name)
        }
        Expr::Binary(e)
            if e.attrs.is_empty()
                && matches!(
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
                        | syn::BinOp::Div(_)
                        | syn::BinOp::Rem(_)
                        | syn::BinOp::BitAnd(_)
                        | syn::BinOp::BitOr(_)
                        | syn::BinOp::BitXor(_)
                        | syn::BinOp::Shl(_)
                        | syn::BinOp::Shr(_)
                ) =>
        {
            expression(&mut e.left, scope, self_name)?;
            expression(&mut e.right, scope, self_name)
        }
        Expr::If(e) if e.attrs.is_empty() => {
            let Some((_, otherwise)) = &mut e.else_branch else {
                return Err(Error::new_spanned(
                    e,
                    "logic `if` expressions require an `else` branch",
                ));
            };
            expression(&mut e.cond, scope, self_name)?;
            block(&mut e.then_branch, scope, self_name)?;
            expression(otherwise, scope, self_name)
        }
        Expr::Call(call) if call.attrs.is_empty() => {
            let Expr::Path(path) = call.func.as_ref() else {
                return Err(Error::new_spanned(
                    &call.func,
                    "logic functions may only call named logic functions",
                ));
            };
            if !path.attrs.is_empty()
                || path.qself.is_some()
                || path
                    .path
                    .segments
                    .iter()
                    .any(|seg| !seg.arguments.is_none())
            {
                return Err(Error::new_spanned(
                    path,
                    "logic functions may only call non-generic named logic functions",
                ));
            }
            if path.path.is_ident(self_name) {
                return Err(Error::new_spanned(
                    path,
                    "recursive logic functions are not supported",
                ));
            }
            for arg in &mut call.args {
                expression(arg, scope, self_name)?;
            }
            Ok(())
        }
        _ => Err(Error::new_spanned(
            expr,
            "expected a pure expression over logic function parameters and bindings",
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
    let params = validate_signature(&mut item.sig)?;
    let self_name = item.sig.ident.clone();
    block(&mut item.block, &params, &self_name)?;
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

struct UninterpretedDecl {
    attrs: Vec<Attribute>,
    vis: Visibility,
    sig: Signature,
}

impl Parse for UninterpretedDecl {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        for attr in &attrs {
            if !attr.path().is_ident("doc") && !attr.path().is_ident("allow") {
                return Err(Error::new_spanned(
                    attr,
                    "only `doc` and `allow` attributes are supported on uninterpreted logic functions",
                ));
            }
        }
        let vis = input.parse()?;
        let sig: Signature = input.parse()?;
        input.parse::<Token![;]>()?;
        if !input.is_empty() {
            return Err(input.error("expected one uninterpreted logic function declaration"));
        }
        Ok(Self { attrs, vis, sig })
    }
}

pub fn expand_uninterpreted(input: TokenStream) -> Result<TokenStream> {
    let UninterpretedDecl {
        attrs,
        vis,
        mut sig,
    } = syn::parse2(input)?;
    validate_signature(&mut sig)?;
    #[cfg(feature = "verify")]
    {
        let krate = crate::crate_name_ident();
        let marker = std::env::var_os("CHARON_ARGS")
            .map(|_| quote!(#[cfg_attr(trust2_verify, trust2::logic)]));
        Ok(quote! {
            #(#attrs)*
            #[allow(dead_code, unused_variables)]
            #marker
            #[::#krate::trusted]
            #vis #sig {
                loop {}
            }
        })
    }
    #[cfg(not(feature = "verify"))]
    {
        let _ = (attrs, vis);
        Ok(TokenStream::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_closed_conditionals_local_bindings_and_logic_calls() {
        for item in [
            quote!(
                fn max(a: i32, b: i32) -> i32 {
                    if a > b { a } else { b }
                }
            ),
            quote!(
                fn abs_diff(a: i32, b: i32) -> i32 {
                    let hi: i32 = if a > b { a } else { b };
                    let lo = if a > b { b } else { a };
                    hi - lo
                }
            ),
            quote!(
                fn max3(a: i32, b: i32, c: i32) -> i32 {
                    let m = max(a, b);
                    sub::max(m, c)
                }
            ),
        ] {
            expand(quote!(), item.clone()).unwrap();
        }
    }

    #[test]
    fn rejects_effects_direct_recursion_and_free_names() {
        for item in [
            quote!(
                fn f(x: i32) -> i32 {
                    f(x)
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
            quote!(
                fn f(x: i32) -> i32 {
                    let mut y = x;
                    y
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    x.abs()
                }
            ),
            quote!(
                fn f(x: i32) -> i32 {
                    g::<i32>(x)
                }
            ),
        ] {
            assert!(expand(quote!(), item.clone()).is_err(), "{item}");
        }
    }

    #[test]
    fn expands_and_validates_uninterpreted_declarations() {
        let ok = expand_uninterpreted(quote! {
            pub fn hash(x: i32, y: u32) -> i32;
        })
        .unwrap();
        if cfg!(feature = "verify") {
            let item: ItemFn = syn::parse2(ok).unwrap();
            assert_eq!(item.sig.ident, "hash");
        } else {
            assert!(ok.is_empty());
        }
        for bad in [
            quote!(
                pub fn f() -> i32;
            ),
            quote!(
                pub fn f(x: i32);
            ),
            quote!(
                pub fn f(x: &i32) -> i32;
            ),
            quote!(
                pub fn f<T>(x: i32) -> i32;
            ),
            quote!(
                #[precondition(x > 0)]
                pub fn f(x: i32) -> i32;
            ),
            quote!(
                pub fn f(x: i32) -> i32 {
                    x
                }
            ),
        ] {
            assert!(expand_uninterpreted(bad.clone()).is_err(), "{bad}");
        }
    }
}
