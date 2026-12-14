use proc_macro2::{Group, Ident, Spacing, TokenStream, TokenTree};
use quote::quote;
use syn::{
    Error, Expr, ExprRange, RangeLimits, Result, Token, Type,
    parse::{Parse, ParseStream},
    parse_quote,
};

/// The argument of `each!`: `i: T; guard; body`, or `i: T in lo..hi; body`.
pub struct Each {
    pub var: Ident,
    pub ty: Type,
    pub guard: Expr,
    pub body: Expr,
}

impl Parse for Each {
    fn parse(input: ParseStream) -> Result<Self> {
        let var: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty = input.parse()?;
        let guard = if input.parse::<Option<Token![in]>>()?.is_some() {
            let range: ExprRange = input.parse()?;
            let (Some(lo), Some(hi)) = (&range.start, &range.end) else {
                return Err(Error::new_spanned(
                    &range,
                    "the range of `each!` needs both bounds, as in `0..n`",
                ));
            };
            match range.limits {
                RangeLimits::HalfOpen(_) => parse_quote! { (#lo) <= #var && #var < (#hi) },
                RangeLimits::Closed(_) => parse_quote! { (#lo) <= #var && #var <= (#hi) },
            }
        } else {
            input.parse::<Token![;]>()?;
            input.parse()?
        };
        input.parse::<Token![;]>()?;
        let body = input.parse()?;
        Ok(Self {
            var,
            ty,
            guard,
            body,
        })
    }
}

/// Tracks preceding punctuation so member accesses (`x.implies`) and path segments (`a::implies`)
/// are never rewritten as free specification keywords.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PrevPunct {
    /// No relevant trailing punctuation.
    None,
    /// Saw a `Joint` `.` (start of `..` or `..=`), so the next `.` is not a member access dot.
    DotPrefix,
    /// Saw a standalone `.` introducing a field or method name.
    MemberDot,
    /// Saw the first `:` of a `::` path separator (`Spacing::Joint`).
    JointColon,
    /// Saw a complete `::` path separator.
    PathSep,
}

/// Replaces free occurrences of `keywords` in `old_tokens` with
/// `::#crate_name_ident::internal::<keyword>`, recursing into token groups while preserving
/// qualified path segments (`::keyword`) and member accesses (`.keyword`).
pub fn replace_keywords(
    old_tokens: TokenStream,
    keywords: &[&str],
    crate_name_ident: &Ident,
) -> TokenStream {
    let mut new_tokens = TokenStream::new();
    let mut prev = PrevPunct::None;
    for token in old_tokens {
        match token {
            TokenTree::Group(group) => {
                prev = PrevPunct::None;
                new_tokens.extend([TokenTree::Group(Group::new(
                    group.delimiter(),
                    replace_keywords(group.stream(), keywords, crate_name_ident),
                ))]);
            }
            TokenTree::Ident(ref ident)
                if !matches!(prev, PrevPunct::MemberDot | PrevPunct::PathSep)
                    && keywords.contains(&ident.to_string().as_str()) =>
            {
                prev = PrevPunct::None;
                new_tokens.extend(quote! { ::#crate_name_ident::internal::#ident });
            }
            TokenTree::Punct(ref punct) => {
                prev = match punct.as_char() {
                    '.' => match prev {
                        PrevPunct::DotPrefix => {
                            if punct.spacing() == Spacing::Joint {
                                PrevPunct::DotPrefix
                            } else {
                                PrevPunct::None
                            }
                        }
                        _ if punct.spacing() == Spacing::Joint => PrevPunct::DotPrefix,
                        _ => PrevPunct::MemberDot,
                    },
                    ':' => match prev {
                        PrevPunct::JointColon => PrevPunct::PathSep,
                        _ if punct.spacing() == Spacing::Joint => PrevPunct::JointColon,
                        _ => PrevPunct::None,
                    },
                    _ => PrevPunct::None,
                };
                new_tokens.extend([token]);
            }
            token => {
                prev = PrevPunct::None;
                new_tokens.extend([token]);
            }
        }
    }
    new_tokens
}

#[cfg(test)]
mod tests {
    use super::super::{POSTCONDITION_KEYWORDS, crate_name_ident};
    use super::*;

    use syn::{Expr, parse2 as parse};

    #[test]
    fn each_with_guard() {
        let each: Each = parse(quote! { i: usize; i < n; a[i] > 0 }).unwrap();
        assert_eq!(each.var, "i");
        assert_eq!(each.guard, parse_quote! { i < n });
        assert_eq!(each.body, parse_quote! { a[i] > 0 });
    }

    #[test]
    fn each_with_range() {
        let each: Each = parse(quote! { i: u32 in lo..hi; a }).unwrap();
        assert_eq!(each.guard, parse_quote! { (lo) <= i && i < (hi) });
        let each: Each = parse(quote! { i: u32 in 0..=9; a }).unwrap();
        assert_eq!(each.guard, parse_quote! { (0) <= i && i <= (9) });
    }

    #[test]
    fn each_rejects_malformed_arguments() {
        for each in [
            quote! { i: u32 in 0..; a },
            quote! { i: u32 in ..9; a },
            quote! { i: u32 in 0; a },
            quote! { i; i < 9; a },
            quote! { i: u32; a },
            quote! { i: u32; i < 9; a; b },
        ] {
            assert!(parse::<Each>(each).is_err());
        }
    }

    #[test]
    fn test_old() {
        let expr = quote! {
            *y == *old(x)
        };
        let crate_name_ident = crate_name_ident();
        let expect = quote! {
            *y == *::#crate_name_ident::internal::old(x)
        };
        let result = replace_keywords(expr, POSTCONDITION_KEYWORDS, &crate_name_ident);
        assert_eq!(
            parse::<Expr>(expect).unwrap(),
            parse::<Expr>(result).unwrap(),
        );
    }

    #[test]
    fn replaces_keywords_in_nested_groups() {
        let crate_name_ident = crate_name_ident();
        let expr = quote! {
            implies(flag, { [old(x), old(y)][0] == old((x + y)) })
        };
        let expect = quote! {
            ::#crate_name_ident::internal::implies(flag, {
                [::#crate_name_ident::internal::old(x), ::#crate_name_ident::internal::old(y)][0]
                    == ::#crate_name_ident::internal::old((x + y))
            })
        };
        let result = replace_keywords(expr, &["implies", "old"], &crate_name_ident);
        assert_eq!(
            parse::<Expr>(expect).unwrap(),
            parse::<Expr>(result).unwrap()
        );
    }

    #[test]
    fn skips_qualified_paths_and_member_accesses_and_is_idempotent() {
        let crate_name_ident = crate_name_ident();
        let expr = quote! {
            (
                x.implies(y),
                x.old,
                foo::implies(a, b),
                ::#crate_name_ident::internal::implies(a, b),
                S { flag: implies(a, b) },
                0..old(n),
            )
        };
        let expect = quote! {
            (
                x.implies(y),
                x.old,
                foo::implies(a, b),
                ::#crate_name_ident::internal::implies(a, b),
                S { flag: ::#crate_name_ident::internal::implies(a, b) },
                0..::#crate_name_ident::internal::old(n),
            )
        };
        let once = replace_keywords(expr, &["implies", "old"], &crate_name_ident);
        let twice = replace_keywords(once.clone(), &["implies", "old"], &crate_name_ident);
        let expect_expr = parse::<Expr>(expect).unwrap();
        assert_eq!(expect_expr, parse::<Expr>(once).unwrap());
        assert_eq!(expect_expr, parse::<Expr>(twice).unwrap());
    }

    #[test]
    fn preserves_other_tokens() {
        let expr = quote! { (old_value, "old", 'x', 42, [x + y], { f(x) }) };
        let result = replace_keywords(expr.clone(), &["old"], &crate_name_ident());
        assert_eq!(parse::<Expr>(expr).unwrap(), parse::<Expr>(result).unwrap());
    }
}
