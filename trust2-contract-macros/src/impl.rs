use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::{
    Error, Expr, ItemEnum, ItemFn, ItemStruct, ItemUnion, ReturnType, parse::Parser, parse_quote,
    parse2 as parse,
};

use std::sync::LazyLock;

mod parse;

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
    let expr = match parse::Conditions::parse_terminated.parse2(expr) {
        Ok(conditions) => {
            let mut conditions = conditions.into_iter();
            let Some(first) = conditions.next() else {
                return Error::new(Span::call_site(), "expected at least one precondition")
                    .into_compile_error();
            };
            parse::conjoin(first, conditions)
        }
        Err(err) => return err.into_compile_error(),
    };
    let mut item = parse_macro_input!(item as ItemFn);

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
    let conditions = match parse::Conditions::parse_terminated.parse2(expr) {
        Ok(conditions) => conditions,
        Err(err) => return err.into_compile_error(),
    };
    let is_list = conditions.trailing_punct() || conditions.len() > 1;
    let mut conditions = conditions.into_iter();
    let Some(expr) = conditions.next() else {
        return Error::new(Span::call_site(), "expected at least one postcondition")
            .into_compile_error();
    };
    let expr = if is_list {
        let Expr::Closure(mut closure) = expr else {
            return Error::new_spanned(
                expr,
                "a postcondition list must start with a return-value closure",
            )
            .into_compile_error();
        };
        if conditions.len() != 0 {
            let body = parse::conjoin(*closure.body, conditions);
            // An explicit closure return type requires a block body in Rust.
            closure.body = Box::new(parse_quote! { { #body } });
        }
        Expr::Closure(closure)
    } else {
        expr
    };
    let mut item = parse_macro_input!(item as ItemFn);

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

pub fn invariant(expr: TokenStream, item: TokenStream) -> TokenStream {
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

pub fn contract_assert(expr: TokenStream) -> TokenStream {
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);

    quote! {
        {
            ::#crate_name_ident::internal::anchor(0);
            ::#crate_name_ident::internal::contract_assert(|| #expr);
        }
    }
}

pub fn contract_assume(expr: TokenStream) -> TokenStream {
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);

    quote! {
        {
            ::#crate_name_ident::internal::anchor(0);
            ::#crate_name_ident::internal::contract_assume(|| #expr);
        }
    }
}

pub fn forall(expr: TokenStream) -> TokenStream {
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);

    quote! {
        ::#crate_name_ident::internal::forall(#expr)
    }
}

pub fn exists(expr: TokenStream) -> TokenStream {
    let crate_name_ident = crate_name_ident();
    let expr = parse::replace_keywords(expr, COMMON_KEYWORDS, &crate_name_ident);
    let expr = parse_macro_input!(expr as Expr);

    quote! {
        ::#crate_name_ident::internal::exists(#expr)
    }
}

pub(super) fn crate_name_ident() -> Ident {
    Ident::new(&CRATE_NAME, Span::mixed_site())
}

#[cfg(not(test))]
static CRATE_NAME: LazyLock<String> = {
    use proc_macro_crate::FoundCrate;

    LazyLock::new(|| match proc_macro_crate::crate_name("trust2-contract") {
        Ok(FoundCrate::Name(name)) => name,
        Ok(_) => "trust2_contract".into(),
        Err(_) => unreachable!(),
    })
};

#[cfg(test)]
static CRATE_NAME: LazyLock<String> = LazyLock::new(|| "trust2_contract".into());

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
