use proc_macro2::{Group, Ident, Spacing, TokenStream, TokenTree};
use quote::quote;
use syn::{
    Error, Expr, ExprClosure, Pat, Result, Token,
    parse::{Parse, ParseStream, discouraged::Speculative},
    parse_quote,
    punctuated::Punctuated,
};

pub enum Condition {
    Binding { name: Ident, value: Expr },
    Predicate(Expr),
}

impl Parse for Condition {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        if input.peek(Token![let]) {
            input.parse::<Token![let]>()?;
            let pat = input.call(Pat::parse_single)?;
            let Pat::Ident(pat) = pat else {
                return Err(Error::new_spanned(
                    pat,
                    "expected an identifier in a condition-list `let` binding",
                ));
            };
            if pat.by_ref.is_some() || pat.mutability.is_some() || pat.subpat.is_some() {
                return Err(Error::new_spanned(
                    pat,
                    "expected an identifier in a condition-list `let` binding",
                ));
            }
            input.parse::<Token![=]>()?;
            return Ok(Self::Binding {
                name: pat.ident,
                value: input.parse()?,
            });
        }
        input.parse().map(Self::Predicate)
    }
}

pub type Conditions = Punctuated<Condition, Token![;]>;

/// A closure body may start with a condition-list binding, which is not a Rust
/// closure expression. Recognize the closure header before parsing that clause.
pub fn postcondition(input: ParseStream<'_>) -> Result<Expr> {
    let fork = input.fork();
    let mut header = TokenStream::new();
    while !fork.is_empty() && !fork.peek(Token![;]) {
        let token: TokenTree = fork.parse()?;
        let closes_binder = matches!(&token, TokenTree::Punct(p) if p.as_char() == '|');
        header.extend([token]);
        if closes_binder
            && fork.peek(Token![let])
            && let Ok(mut closure) = syn::parse2::<ExprClosure>(quote!(#header {}))
        {
            input.advance_to(&fork);
            let first = input.parse()?;
            let rest = if input.is_empty() {
                Conditions::new()
            } else {
                input.parse::<Token![;]>()?;
                input.call(Conditions::parse_terminated)?
            };
            closure.body = Box::new(lower_conditions(first, rest.into_iter())?);
            return Ok(Expr::Closure(closure));
        }
    }

    if input.is_empty() {
        return Err(input.error("expected at least one postcondition"));
    }
    let first = input.parse::<Expr>()?;
    if input.is_empty() {
        return Ok(first);
    }
    let Expr::Closure(mut closure) = first else {
        return Err(Error::new_spanned(
            first,
            "a postcondition list must start with a return-value closure",
        ));
    };
    input.parse::<Token![;]>()?;
    if !input.is_empty() {
        let rest = input.call(Conditions::parse_terminated)?;
        let body = lower_conditions(Condition::Predicate(*closure.body), rest.into_iter())?;
        // An explicit closure return type requires a block body in Rust.
        closure.body = Box::new(parse_quote!({ #body }));
    }
    Ok(Expr::Closure(closure))
}

/// Lower the clauses to a Boolean expression. A binding scopes over the rest of its
/// list, and the right-hand side of `&&` keeps subsequent bindings short-circuited.
pub fn lower_conditions(
    first: Condition,
    rest: impl DoubleEndedIterator<Item = Condition>,
) -> Result<Expr> {
    let mut clauses = std::iter::once(first).chain(rest).rev().peekable();
    let last = match clauses.next().unwrap() {
        Condition::Predicate(expr) => expr,
        Condition::Binding { name, .. } => {
            return Err(Error::new_spanned(
                name,
                "expected a Boolean condition after the `let` binding",
            ));
        }
    };
    if clauses.peek().is_none() {
        return Ok(last);
    }
    let mut predicate = quote! { #last };
    for clause in clauses {
        predicate = match clause {
            Condition::Binding { name, value } => quote! { { let #name = #value; #predicate } },
            Condition::Predicate(condition) => quote! { (#condition) && (#predicate) },
        };
    }
    syn::parse2(predicate)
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

    use syn::{Expr, parse::Parser, parse2 as parse};

    #[test]
    fn condition_bindings_scope_over_the_suffix_and_respect_short_circuiting() {
        let clauses = Conditions::parse_terminated
            .parse2(quote! { d != 0; let q = n / d; q > 0; let q = q - 1; q < n; })
            .unwrap();
        let mut clauses = clauses.into_iter();
        let actual = lower_conditions(clauses.next().unwrap(), clauses).unwrap();
        let expected: Expr = syn::parse_quote! {
            (d != 0) && ({
                let q = n / d;
                (q > 0) && ({ let q = q - 1; q < n })
            })
        };
        assert_eq!(actual, expected);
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
