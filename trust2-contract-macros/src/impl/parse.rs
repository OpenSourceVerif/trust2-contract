use proc_macro2::{Group, Ident, Spacing, TokenStream, TokenTree};
use quote::quote;
use syn::{Error, Expr, Pat, Result, Token, punctuated::Punctuated};

/// Rewrites every `a ==> b` to `!(a) || (b)`.
///
/// `==>` binds more tightly than `||`, less tightly than `&&`, and associates to the right. It does not expand
/// to `implies(a, b)` because a call evaluates both arguments, whereas `||` evaluates `b` only
/// when `a` holds, which is what gives `i < v.len() ==> v[i] > 0` its meaning.
pub fn rewrite_implications(old_tokens: TokenStream) -> TokenStream {
    let tokens: Vec<_> = old_tokens
        .into_iter()
        .map(|token| match token {
            TokenTree::Group(group) => {
                let mut new_group =
                    Group::new(group.delimiter(), rewrite_implications(group.stream()));
                new_group.set_span(group.span());
                TokenTree::Group(new_group)
            }
            token => token,
        })
        .collect();

    let mut new_tokens = TokenStream::new();
    let mut rest = &tokens[..];
    while !rest.is_empty() {
        let (prefix, after_prefix) = rest.split_at(implication_prefix_len(rest));
        new_tokens.extend(prefix.iter().cloned());
        let (operands, separator_len) = split_at_separator(after_prefix);
        new_tokens.extend(rewrite_operands(operands));
        let after_operands = &after_prefix[operands.len()..];
        let (separator, after_separator) = after_operands.split_at(separator_len);
        new_tokens.extend(separator.iter().cloned());
        rest = after_separator;
    }
    new_tokens
}

fn rewrite_operands(tokens: &[TokenTree]) -> TokenStream {
    match (0..tokens.len()).find(|&index| is_implication(&tokens[index..])) {
        Some(index) => {
            let lhs: TokenStream = tokens[..index].iter().cloned().collect();
            let rhs = rewrite_operands(&tokens[index + 3..]);
            quote! { !(#lhs) || (#rhs) }
        }
        None => tokens.iter().cloned().collect(),
    }
}

/// The length of the leading `|x|`, `let x =` and `return`, which are not part of the antecedent.
fn implication_prefix_len(tokens: &[TokenTree]) -> usize {
    let mut len = 0;
    loop {
        let rest = &tokens[len..];
        let skipped = match rest.first() {
            Some(TokenTree::Ident(ident)) if ident == "return" => Some(1),
            Some(TokenTree::Ident(ident)) if ident == "move" => Some(1),
            Some(TokenTree::Ident(ident)) if ident == "let" => rest
                .iter()
                .enumerate()
                .take_while(|(_, token)| !is_punct(token, ';'))
                .find(|&(index, token)| {
                    is_punct(token, '=')
                        && !is_joint(token)
                        && !rest.get(index.wrapping_sub(1)).is_some_and(is_joint)
                })
                .map(|(index, _)| index + 1),
            Some(token) if is_punct(token, '|') => rest
                .iter()
                .skip(1)
                .position(|token| is_punct(token, '|'))
                .map(|index| index + 2),
            _ => None,
        };
        match skipped {
            Some(skipped) => len += skipped,
            None => return len,
        }
    }
}

/// Operands end at `||`, at `,`, at `;` and at the `=>` of a match arm. Returns the tokens up to the
/// separator and the length of the separator.
fn split_at_separator(tokens: &[TokenTree]) -> (&[TokenTree], usize) {
    let mut index = 0;
    while index < tokens.len() {
        if is_implication(&tokens[index..]) {
            index += 3;
        } else if is_punct(&tokens[index], ',') || is_punct(&tokens[index], ';') {
            return (&tokens[..index], 1);
        } else if is_joint(&tokens[index])
            && tokens.get(index + 1).is_some_and(|next| {
                (is_punct(&tokens[index], '|') && is_punct(next, '|'))
                    || (is_punct(&tokens[index], '=') && is_punct(next, '>'))
            })
        {
            return (&tokens[..index], 2);
        } else {
            index += 1;
        }
    }
    (tokens, 0)
}

/// Tokens forwarded through `macro_rules!` may lose the jointness of the second `=`. `== >` is
/// never valid Rust, so ignoring it cannot change the meaning of a valid program.
fn is_implication(tokens: &[TokenTree]) -> bool {
    matches!(
        tokens,
        [first, second, third, ..]
            if is_punct(first, '=') && is_joint(first)
                && is_punct(second, '=')
                && is_punct(third, '>')
    )
}

fn is_punct(token: &TokenTree, ch: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == ch)
}

fn is_joint(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.spacing() == Spacing::Joint)
}

pub type Conditions = Punctuated<Expr, Token![;]>;

/// Lower the clauses to a Boolean expression. A binding scopes over the rest of its
/// list, and the right-hand side of `&&` keeps subsequent bindings short-circuited.
pub fn lower_conditions(first: Expr, rest: impl DoubleEndedIterator<Item = Expr>) -> Result<Expr> {
    let mut clauses = std::iter::once(first).chain(rest).rev().peekable();
    let last = clauses.next().unwrap();
    if let Expr::Let(binding) = last {
        return Err(Error::new_spanned(
            binding,
            "expected a Boolean condition after the `let` binding",
        ));
    }
    if clauses.peek().is_none() {
        return Ok(last);
    }
    let mut predicate = quote! { #last };
    for clause in clauses {
        predicate = match clause {
            Expr::Let(binding) => {
                if !matches!(
                    binding.pat.as_ref(),
                    Pat::Ident(pat)
                        if pat.by_ref.is_none() && pat.mutability.is_none() && pat.subpat.is_none()
                ) {
                    return Err(Error::new_spanned(
                        binding.pat,
                        "expected an identifier in a condition-list `let` binding",
                    ));
                }
                quote! { { #binding; #predicate } }
            }
            condition => quote! { (#condition) && (#predicate) },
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

    fn assert_implications_rewritten(expr: TokenStream, expect: TokenStream) {
        assert_eq!(rewrite_implications(expr).to_string(), expect.to_string());
    }

    #[test]
    fn implication_binds_between_conjunction_and_disjunction() {
        assert_implications_rewritten(
            quote! { a && b || c ==> d == e && f || g },
            quote! { a && b || !(c) || (d == e && f) || g },
        );
    }

    #[test]
    fn implication_associates_to_the_right() {
        assert_implications_rewritten(quote! { a ==> b ==> c }, quote! { !(a) || (!(b) || (c)) });
    }

    #[test]
    fn implication_stops_at_closure_headers_and_lets() {
        assert_implications_rewritten(quote! { |r| a ==> b }, quote! { |r| !(a) || (b) });
        assert_implications_rewritten(quote! { move |r| a ==> b }, quote! { move |r| !(a) || (b) });
        assert_implications_rewritten(quote! { || a ==> b }, quote! { || !(a) || (b) });
        assert_implications_rewritten(
            quote! { { let y: u8 = a ==> b; y ==> c } },
            quote! { { let y: u8 = !(a) || (b); !(y) || (c) } },
        );
    }

    #[test]
    fn implication_stops_at_separators() {
        assert_implications_rewritten(
            quote! { f(a ==> b, c ==> d) },
            quote! { f(!(a) || (b), !(c) || (d)) },
        );
        assert_implications_rewritten(
            quote! { match x { A => a ==> b, _ => c } },
            quote! { match x { A => !(a) || (b), _ => c } },
        );
        assert_implications_rewritten(
            quote! { forall!(|i: u8| |x, y| a ==> b) },
            quote! { forall!(|i: u8| |x, y| !(a) || (b)) },
        );
    }

    #[test]
    fn other_operators_are_not_implications() {
        let expr = quote! { a >= b && c <= d && e == f && g != h };
        assert_implications_rewritten(expr.clone(), expr);
        let arm = quote! { match x { A => y, B => z } };
        assert_implications_rewritten(arm.clone(), arm);
    }

    #[test]
    fn implication_respects_grouping_and_clause_boundaries() {
        assert_implications_rewritten(
            quote! { |r| let ok = a || b ==> c; ok ==> r || d ==> e; },
            quote! { |r| let ok = a || !(b) || (c); !(ok) || (r) || !(d) || (e); },
        );
        assert_implications_rewritten(
            quote! { (a || b) ==> (c || d) },
            quote! { !((a || b)) || ((c || d)) },
        );
        assert_implications_rewritten(
            quote! { a || b ==> c ==> d || e },
            quote! { a || !(b) || (!(c) || (d)) || e },
        );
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
