use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::parse::Parser;
use syn::{
    Error, Expr, ItemEnum, ItemFn, ItemStruct, ItemUnion, ReturnType, parse_quote, parse2 as parse,
};

use crate::crate_name_ident;

pub(super) mod lemma;
mod implication;
pub(crate) mod parse;

macro_rules! parse_macro_input {
    ($tokenstream:ident as $ty:ty) => {
        match parse::<$ty>($tokenstream) {
            Ok(data) => data,
            Err(err) => return err.into_compile_error(),
        }
    };
}

pub fn precondition(expr: TokenStream, item: TokenStream) -> TokenStream {
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = match parse::precondition(expr) {
        Ok(expr) => expr,
        Err(err) => return err.into_compile_error(),
    };
    let mut item = parse_macro_input!(item as ItemFn);
    if let Some(attr) = item
        .attrs
        .iter()
        .find(|attr| crate::ghost::is_annotation(attr.path(), "ghost"))
    {
        return Error::new_spanned(attr, "put #[ghost] before contract attributes")
            .into_compile_error();
    }

    let stmt = parse_quote! {
        {
            ::#crate_name_ident::internal::entry();
            ::#crate_name_ident::internal::precondition(|| #expr);
        }
    };
    item.block.stmts.insert(0, stmt);
    quote! {
        #item
    }
}

pub fn postcondition(expr: TokenStream, item: TokenStream) -> TokenStream {
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse::replace_keywords(expr, POSTCONDITION_KEYWORDS, &crate_name_ident);
    let expr = match parse::postcondition(expr) {
        Ok(expr) => expr,
        Err(err) => return err.into_compile_error(),
    };
    let mut item = parse_macro_input!(item as ItemFn);
    if let Some(attr) = item
        .attrs
        .iter()
        .find(|attr| crate::ghost::is_annotation(attr.path(), "ghost"))
    {
        return Error::new_spanned(attr, "put #[ghost] before contract attributes")
            .into_compile_error();
    }

    let ty: TokenStream = match item.sig.output {
        ReturnType::Default => quote! {
            ()
        },
        ReturnType::Type(_, ref ty) => quote! {
            #ty
        },
    };
    let stmt = parse_quote! {
        {
            ::#crate_name_ident::internal::entry();
            ::#crate_name_ident::internal::postcondition::<#ty, _>(#expr);
        }
    };
    item.block.stmts.insert(0, stmt);
    quote! {
        #item
    }
}

pub fn invariant(expr: TokenStream, item: TokenStream) -> TokenStream {
    let expr = implication::rewrite(expr);
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);
    let (type_ident, type_generics) = {
        let type_name = (|item: &TokenStream| {
            // if let Ok(item_type) = parse::<ItemType>(item.clone()) {
            //     return Ok((item_type.ident, item_type.generics));
            // }
            if let Ok(item_struct) = parse::<ItemStruct>(item.clone()) {
                return Ok((item_struct.ident, item_struct.generics));
            }
            if let Ok(item_enum) = parse::<ItemEnum>(item.clone()) {
                return Ok((item_enum.ident, item_enum.generics));
            }
            if let Ok(item_union) = parse::<ItemUnion>(item.clone()) {
                return Ok((item_union.ident, item_union.generics));
            }
            Err(Error::new(
                Span::mixed_site(),
                "expect a type declaration (struct, enum, or union)",
            )
            .into_compile_error())
        })(&item);
        match type_name {
            Ok(type_name) => type_name,
            Err(err) => return err,
        }
    };

    let (impl_generics, type_generics, where_clause) = type_generics.split_for_impl();
    quote! {
        #item

        impl #impl_generics ::#crate_name_ident::internal::TypeInvariant for #type_ident #type_generics #where_clause {
            fn invariant(&self) -> ::std::primitive::bool {
                #expr
            }
        }
    }
}

pub fn trusted(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return Error::new_spanned(attr, "`#[trusted]` takes no arguments").into_compile_error();
    }
    let mut item = parse_macro_input!(item as ItemFn);
    let sig = &item.sig;
    if matches!(sig.safety, syn::Safety::Unsafe(_))
        || sig.asyncness.is_some()
        || sig.constness.is_some()
        || sig.abi.is_some()
        || !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
        || sig.receiver().is_some()
    {
        return Error::new_spanned(
            sig,
            "`#[trusted]` requires a safe, non-generic synchronous Rust function",
        )
        .into_compile_error();
    }
    for input in &sig.inputs {
        let syn::FnArg::Typed(input) = input else {
            unreachable!("receivers have already been rejected");
        };
        let simple = match input.pat.as_ref() {
            syn::Pat::Ident(pat) => pat.by_ref.is_none() && pat.subpat.is_none(),
            syn::Pat::Wild(_) => true,
            _ => false,
        };
        if !simple {
            return Error::new_spanned(
                &input.pat,
                "`#[trusted]` requires plain by-value parameters",
            )
            .into_compile_error();
        }
    }
    let crate_name_ident = crate_name_ident();
    let marker = parse_quote! {
        {
            ::#crate_name_ident::internal::entry();
            ::#crate_name_ident::internal::trusted(|| true);
        }
    };
    item.block.stmts.insert(0, marker);
    quote! { #item }
}

pub fn contract_assert(expr: TokenStream) -> TokenStream {
    inline_spec(expr, "contract_assert")
}

pub fn contract_assume(expr: TokenStream) -> TokenStream {
    inline_spec(expr, "contract_assume")
}

pub fn split_case(expr: TokenStream) -> TokenStream {
    inline_spec(expr, "split_case")
}

fn inline_spec(expr: TokenStream, helper: &str) -> TokenStream {
    let expr = implication::rewrite(expr);
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);
    let helper = proc_macro2::Ident::new(helper, Span::mixed_site());

    quote! {
        {
            ::#crate_name_ident::internal::anchor(0);
            ::#crate_name_ident::internal::#helper(|| #expr);
        }
    }
}

pub fn instantiate(input: TokenStream) -> TokenStream {
    let input = implication::rewrite(input);
    let parse::Instantiation {
        name,
        ty,
        predicate,
        witness,
    } = parse_macro_input!(input as parse::Instantiation);
    contract_assert(quote! {
        {
            let #name: #ty = #witness;
            #predicate
        }
    })
}

pub fn loop_invariant(input: TokenStream) -> TokenStream {
    let crate::AnnotatedLoop {
        conditions,
        mut loop_expr,
    } = parse_macro_input!(input as crate::AnnotatedLoop);
    let crate_name_ident = crate_name_ident();
    let conditions = implication::rewrite(conditions);
    let conditions = parse::replace_keywords(conditions, COMMON_KEYWORDS, &crate_name_ident);
    let mut conditions = match parse::Conditions::parse_terminated.parse2(conditions) {
        Ok(conditions) => conditions.into_iter(),
        Err(err) => return err.into_compile_error(),
    };
    let Some(first) = conditions.next() else {
        return Error::new(Span::call_site(), "expected at least one loop invariant")
            .into_compile_error();
    };
    let predicate = match parse::lower_conditions(first, conditions) {
        Ok(predicate) => predicate,
        Err(err) => return err.into_compile_error(),
    };
    let marker: syn::Stmt = parse_quote! {
        {
            ::#crate_name_ident::internal::anchor(0);
            ::#crate_name_ident::internal::loop_invariant(|| #predicate);
        }
    };
    match &mut loop_expr {
        Expr::Loop(expr) => expr.body.stmts.insert(0, marker),
        Expr::While(expr) => {
            let guard = &expr.cond;
            fn contains_let_chain(expr: &Expr) -> bool {
                match expr {
                    Expr::Let(_) => true,
                    Expr::Binary(bin) if matches!(bin.op, syn::BinOp::And(_)) => {
                        contains_let_chain(&bin.left) || contains_let_chain(&bin.right)
                    }
                    Expr::Group(group) => contains_let_chain(&group.expr),
                    _ => false,
                }
            }
            if contains_let_chain(guard) {
                return Error::new_spanned(
                    guard,
                    "`loop_invariant!` requires a Boolean `while` guard",
                )
                .into_compile_error();
            }
            // At the head even if the guard is initially false or a continue is taken.
            *expr.cond = parse_quote! { { #marker #guard } };
        }
        _ => unreachable!("AnnotatedLoop already checked the expression"),
    }
    quote! { #loop_expr }
}

pub fn forall(expr: TokenStream) -> TokenStream {
    let expr = implication::rewrite(expr);
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);

    quote! {
        ::#crate_name_ident::internal::forall(#expr)
    }
}

pub fn exists(expr: TokenStream) -> TokenStream {
    let expr = implication::rewrite(expr);
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);

    quote! {
        ::#crate_name_ident::internal::exists(#expr)
    }
}

pub fn each(expr: TokenStream) -> TokenStream {
    let expr = implication::rewrite(expr);
    let parse::Each {
        var,
        ty,
        domain,
        body,
    } = parse_macro_input!(expr as parse::Each);
    match domain {
        parse::EachDomain::Guard(guard) => forall(quote! { |#var: #ty| !(#guard) || (#body) }),
        parse::EachDomain::Range { start, end, limits } => {
            let lower = proc_macro2::Ident::new("__trust2_each_lower", Span::mixed_site());
            let upper = proc_macro2::Ident::new("__trust2_each_upper", Span::mixed_site());
            let comparison = match limits {
                syn::RangeLimits::HalfOpen(_) => quote!(<),
                syn::RangeLimits::Closed(_) => quote!(<=),
            };
            let start =
                parse::replace_keywords(quote!(#start), COMMON_KEYWORDS, &crate_name_ident());
            let end = parse::replace_keywords(quote!(#end), COMMON_KEYWORDS, &crate_name_ident());
            let predicate = forall(quote! {
                |#var: #ty| !(#lower <= #var && #var #comparison #upper) || (#body)
            });
            quote! {{
                let #lower: #ty = #start;
                let #upper: #ty = #end;
                #predicate
            }}
        }
    }
}

const COMMON_KEYWORDS: &[&str] = &["implies"];

const POSTCONDITION_KEYWORDS: &[&str] = &["old"];

#[cfg(test)]
mod tests {
    use super::*;

    use syn::File;

    #[test]
    fn test_precondition() {
        let item = quote! {
            fn square(x: u8) -> u8 {
                x * x
            }
        };
        let expr = quote! {
            x < 16
        };
        let crate_name_ident = crate_name_ident();
        let expect = quote! {
            fn square(x: u8) -> u8 {
                {
                    ::#crate_name_ident::internal::entry();
                    ::#crate_name_ident::internal::precondition(|| #expr);
                }
                x * x
            }
        };
        let result = precondition(expr, item);
        assert_eq!(
            parse::<ItemFn>(expect).unwrap(),
            parse::<ItemFn>(result).unwrap(),
        );
    }

    #[test]
    fn condition_lists_diagnose_incomplete_or_invalid_bindings() {
        let item = quote! { fn f() {} };
        for result in [
            precondition(quote! { true; let unused = 1; }, item.clone()),
            postcondition(quote! { |r| let unused = r }, item.clone()),
            loop_invariant(quote! { [let unused = 1;] loop { break; } }),
        ] {
            assert!(
                result
                    .to_string()
                    .contains("expected a Boolean condition after"),
                "{result}",
            );
        }
        let result = precondition(quote! { let (a, b) = (0, 1); a < b; }, item);
        assert!(result.to_string().contains("expected an identifier"));
    }

    #[test]
    fn postcondition_list_reuses_the_return_binder_and_preserves_blocks() {
        let item = quote! { fn max(a: u32, b: u32) -> u32 { a.max(b) } };
        let result = postcondition(
            quote! { |r: u32| -> bool { let a = a; r >= a }; r >= b || r == 0; },
            item,
        );
        let expected: ItemFn = parse_quote! {
            fn max(a: u32, b: u32) -> u32 {
                {
                    ::trust2_contract::internal::entry();
                    ::trust2_contract::internal::postcondition::<u32, _>(|r: u32| -> bool {
                        ({ let a = a; r >= a }) && (r >= b || r == 0)
                    });
                }
                a.max(b)
            }
        };
        assert_eq!(parse::<ItemFn>(result).unwrap(), expected);
    }

    #[test]
    fn postcondition_rejects_an_empty_list_or_missing_return_binder() {
        let item = quote! { fn unit() {} };
        assert!(
            postcondition(quote! {}, item.clone())
                .to_string()
                .contains("at least one postcondition")
        );
        assert!(
            postcondition(quote! { true; false }, item)
                .to_string()
                .contains("return-value closure")
        );
    }

    #[test]
    fn test_postcondition() {
        let item = quote! {
            fn square(x: u8) -> u8 {
                x * x
            }
        };
        let expr = quote! {
            |x2| x2 >= x
        };
        let crate_name_ident = crate_name_ident();
        let expect = quote! {
            fn square(x: u8) -> u8 {
                {
                    ::#crate_name_ident::internal::entry();
                    ::#crate_name_ident::internal::postcondition::<u8, _>(|x2| x2 >= x);
                }
                x * x
            }
        };
        let result = postcondition(expr, item);
        assert_eq!(
            parse::<ItemFn>(expect).unwrap(),
            parse::<ItemFn>(result).unwrap(),
        );
    }

    #[test]
    fn each_range_evaluates_bounds_before_binding_the_variable() {
        let result = each(quote! { i: u32 in i..=n; i < n });
        let expected: Expr = parse_quote! {{
            let __trust2_each_lower: u32 = i;
            let __trust2_each_upper: u32 = n;
            ::trust2_contract::internal::forall(
                |i: u32| !(__trust2_each_lower <= i && i <= __trust2_each_upper) || (i < n)
            )
        }};
        assert_eq!(parse::<Expr>(result).unwrap(), expected);
    }

    #[test]
    fn trusted_rejects_arguments_and_unsupported_function_forms() {
        for result in [
            trusted(quote! { true }, quote! { fn f() {} }),
            trusted(quote! {}, quote! { async fn f() {} }),
            trusted(quote! {}, quote! { unsafe fn f() {} }),
            trusted(quote! {}, quote! { fn f<T>(x: T) {} }),
            trusted(quote! {}, quote! { fn f(ref x: i32) {} }),
        ] {
            assert!(result.to_string().contains("compile_error"));
        }
    }

    #[test]
    fn loop_invariant_wraps_the_guard_and_preserves_loop_labels() {
        let result = loop_invariant(quote! {
            [i <= n; limit != 0;]
            'counting: while i < n { i += 1; continue 'counting; }
        });
        let expected: Expr = parse_quote! {
            'counting: while {
                {
                    ::trust2_contract::internal::anchor(0);
                    ::trust2_contract::internal::loop_invariant(|| (i <= n) && (limit != 0));
                }
                i < n
            } { i += 1; continue 'counting; }
        };
        assert_eq!(parse::<Expr>(result).unwrap(), expected);
    }

    #[test]
    fn loop_invariant_rejects_non_loops_and_empty_conditions() {
        assert!(
            loop_invariant(quote! { [true] { work() } })
                .to_string()
                .contains("expected a")
        );
        assert!(
            loop_invariant(quote! { [] loop { break } })
                .to_string()
                .contains("at least one loop invariant")
        );
    }

    #[test]
    fn test_invariant() {
        let item = quote! {
            struct RefRange<'a, T: PartialOrd> {
                start: &'a T,
                end: &'a T,
            }
        };
        let expr = quote! {
            self.start <= self.end
        };
        let crate_name_ident = crate_name_ident();
        let expect = quote! {
            #item

            impl<'a, T: PartialOrd> ::#crate_name_ident::internal::TypeInvariant for RefRange<'a, T> {
                fn invariant(&self) -> ::std::primitive::bool {
                    #expr
                }
            }
        };
        let result = invariant(expr, item);
        assert_eq!(
            parse::<File>(expect).unwrap(),
            parse::<File>(result).unwrap(),
        );
    }

    #[test]
    fn instantiate_checks_the_instance_at_the_assertion_anchor() {
        let result = instantiate(quote! { |i: u32| i >= lower; i + 1; });
        let expected: Expr = parse_quote! {
            {
                ::trust2_contract::internal::anchor(0);
                ::trust2_contract::internal::contract_assert(|| {
                    let i: u32 = i + 1;
                    i >= lower
                });
            }
        };
        assert_eq!(parse::<Expr>(result).unwrap(), expected);
    }

    #[test]
    fn instantiate_requires_one_typed_binder_and_a_witness() {
        for input in [
            quote! { |i| i >= 0; x },
            quote! { |i: u32, j: u32| i == j; x },
            quote! { |i: u32| i >= 0; },
            quote! { |i: u32| i >= 0; x; y },
        ] {
            assert!(instantiate(input).to_string().contains("compile_error"),);
        }
    }

    #[test]
    fn test_quantifiers_replace_keywords_idempotently() {
        let crate_name_ident = crate_name_ident();
        let raw = quote! {
            |x: i32| implies(x > 0, x >= 1)
        };
        let already_rewritten = quote! {
            |x: i32| ::#crate_name_ident::internal::implies(x > 0, x >= 1)
        };
        let expect_forall = quote! {
            ::#crate_name_ident::internal::forall(
                |x: i32| ::#crate_name_ident::internal::implies(x > 0, x >= 1)
            )
        };
        let expect_exists = quote! {
            ::#crate_name_ident::internal::exists(
                |x: i32| ::#crate_name_ident::internal::implies(x > 0, x >= 1)
            )
        };
        assert_eq!(
            parse::<Expr>(expect_forall.clone()).unwrap(),
            parse::<Expr>(forall(raw.clone())).unwrap(),
        );
        assert_eq!(
            parse::<Expr>(expect_forall).unwrap(),
            parse::<Expr>(forall(already_rewritten)).unwrap(),
        );
        assert_eq!(
            parse::<Expr>(expect_exists).unwrap(),
            parse::<Expr>(exists(raw)).unwrap(),
        );
    }

    #[test]
    fn precondition_list_matches_a_short_circuit_conjunction() {
        let item = quote! { fn f(a: bool, b: bool, e: bool) {} };
        let list = precondition(quote! { a || b; { let p = e; p }; }, item.clone());
        let conjunction = precondition(quote! { (a || b) && ({ let p = e; p }) }, item);
        assert_eq!(
            parse::<ItemFn>(list).unwrap(),
            parse::<ItemFn>(conjunction).unwrap(),
        );
    }

    #[test]
    fn precondition_list_rejects_missing_conditions() {
        let item = quote! { fn f() {} };
        for input in [quote! {}, quote! { ; true }, quote! { true;; false }] {
            let error = parse::<syn::ItemMacro>(precondition(input, item.clone())).unwrap();
            assert_eq!(
                error.mac.path.segments.last().unwrap().ident,
                "compile_error"
            );
        }
    }
}
