//! Specification operators bind below Rust's Boolean operators and above assignment.
//! Process chains from right to left, matching the forward implication in PR #120.
use proc_macro2::{Group, Spacing, TokenStream, TokenTree};
use quote::quote;
use syn::{
    BinOp, Expr,
    parse::{ParseStream, Parser},
};

/// rustc can split a compound operator at a Rust token boundary, e.g. `<=` and
/// `=`. For synthetic tokens without distinct source locations, require Joint.
fn matches_operator(tokens: &[TokenTree], operator: &str) -> bool {
    let Some(parts) = tokens.get(..operator.len()) else {
        return false;
    };
    let mut previous: Option<(Spacing, proc_macro2::Span)> = None;
    for (token, expected) in parts.iter().zip(operator.chars()) {
        let TokenTree::Punct(punct) = token else {
            return false;
        };
        if punct.as_char() != expected {
            return false;
        }
        if let Some((spacing, span)) = previous {
            if span.start() == punct.span().start() {
                if spacing != Spacing::Joint {
                    return false;
                }
            } else if span.end() != punct.span().start() {
                return false;
            }
        }
        previous = Some((punct.spacing(), punct.span()));
    }
    true
}

// Let syn delimit expressions, including commas inside turbofish arguments,
// closure binders, match arms and condition-list initializers.
fn left_start(tokens: &[TokenTree]) -> Option<usize> {
    let mut binder_end = 0;
    (0..tokens.len()).find(|&start| {
        if start < binder_end {
            return false;
        }
        let Ok(expr) = syn::parse2::<Expr>(tokens[start..].iter().cloned().collect()) else {
            return false;
        };
        match expr {
            Expr::Closure(_) => {
                // A suffix of a multi-argument binder can parse as bitwise OR.
                for end in start + 1..=tokens.len() {
                    if matches!(&tokens[end-1], TokenTree::Punct(p) if p.as_char() == '|') {
                        let header: TokenStream = tokens[start..end].iter().cloned().collect();
                        if syn::parse2::<syn::ExprClosure>(quote!(#header {})).is_ok() {
                            binder_end = end;
                            break;
                        }
                    }
                }
                false
            }
            Expr::Assign(_) | Expr::Return(_) | Expr::Let(_) | Expr::Break(_) | Expr::Yield(_) => {
                false
            }
            Expr::Binary(binary) => !matches!(
                binary.op,
                BinOp::AddAssign(_)
                    | BinOp::SubAssign(_)
                    | BinOp::MulAssign(_)
                    | BinOp::DivAssign(_)
                    | BinOp::RemAssign(_)
                    | BinOp::BitXorAssign(_)
                    | BinOp::BitAndAssign(_)
                    | BinOp::BitOrAssign(_)
                    | BinOp::ShlAssign(_)
                    | BinOp::ShrAssign(_)
            ),
            _ => true,
        }
    })
}

fn right_len(tokens: &[TokenTree], before_block: bool) -> Option<usize> {
    let parser = |input: ParseStream<'_>| {
        if before_block {
            input.call(Expr::parse_without_eager_brace)?;
        } else {
            input.parse::<Expr>()?;
        }
        let rest: TokenStream = input.parse()?;
        Ok(tokens.len() - rest.into_iter().count())
    };
    parser.parse2(tokens.iter().cloned().collect()).ok()
}

pub(super) fn rewrite(input: TokenStream) -> TokenStream {
    let mut tokens: Vec<_> = input
        .into_iter()
        .map(|token| match token {
            TokenTree::Group(group) => {
                let mut result = Group::new(group.delimiter(), rewrite(group.stream()));
                result.set_span(group.span());
                TokenTree::Group(result)
            }
            token => token,
        })
        .collect();

    // Match longest first so the suffix of <==> cannot become a separate ==>.
    let mut operators = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let Some(op) = ["<==>", "==>", "<=="]
            .into_iter()
            .find(|op| matches_operator(&tokens[i..], op))
        {
            operators.push((i, op));
            i += op.len();
        } else {
            i += 1;
        }
    }
    while let Some((index, op)) = operators.pop() {
        let lower_bound = operators
            .last()
            .map_or(0, |(i, previous)| i + previous.len());
        let right = index + op.len();
        let Some(offset) = left_start(&tokens[lower_bound..index]) else {
            return syn::Error::new(tokens[index].span(), "expected a left operand")
                .into_compile_error();
        };
        let start = lower_bound + offset;
        let before_block = tokens[..start].iter().rev().any(|token| {
            matches!(token, TokenTree::Ident(keyword)
                if keyword == "if" || keyword == "while" || keyword == "match")
        });
        let Some(len) = right_len(&tokens[right..], before_block) else {
            return syn::Error::new(tokens[index].span(), "expected a right operand")
                .into_compile_error();
        };
        let lhs: TokenStream = tokens[start..index].iter().cloned().collect();
        let rhs: TokenStream = tokens[right..right + len].iter().cloned().collect();
        let lowered = match op {
            "==>" => quote! { (!(#lhs) || (#rhs)) },
            "<==" => quote! { (!(#rhs) || (#lhs)) },
            _ => quote! { ((#lhs) == (#rhs)) },
        };
        tokens.splice(start..right + len, lowered);
    }
    tokens.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(input: &str, expected: &str) {
        let actual = rewrite(input.parse().unwrap());
        assert_eq!(
            syn::parse2::<Expr>(actual).unwrap(),
            syn::parse_str::<Expr>(expected).unwrap(),
            "{input}"
        );
    }

    #[test]
    fn guarded_operands_and_chains() {
        check("d != 0 ==> n / d > 0", "(!(d != 0) || (n / d > 0))");
        check("n / d > 0 <== d != 0", "(!(d != 0) || (n / d > 0))");
        check("a <==> b", "((a) == (b))");
        check("a || b ==> c ==> d", "(!(a || b) || ((!(c) || (d))))");
    }

    #[test]
    fn expression_boundaries() {
        check(
            "if a ==> b { x } else { y }",
            "if (!(a) || (b)) { x } else { y }",
        );
        check(
            "match x { A if a ==> b => c, _ => d }",
            "match x { A if (!(a) || (b)) => c, _ => d }",
        );
        check("a = b ==> c", "a = (!(b) || (c))");
        check("return a ==> b", "return (!(a) || (b))");
        check("f(a ==> b, c)", "f((!(a) || (b)), c)");
        check(
            "f(a, b ==> c, d <== e)",
            "f(a, (!(b) || (c)), (!(e) || (d)))",
        );
        check(
            "move |a,b| a ==> f::<A,B>(b)",
            "move |a,b| (!(a) || (f::<A,B>(b)))",
        );
        check(
            "match x { A => a ==> b, _ => c }",
            "match x { A => (!(a) || (b)), _ => c }",
        );
        check(
            "{ let x = a ==> b; x ==> c }",
            "{ let x = (!(a) || (b)); (!(x) || (c)) }",
        );
        check(
            "forall!(|i: usize| i < n ==> a[i])",
            "forall!(|i: usize| (!(i < n) || (a[i])))",
        );
    }

    #[test]
    fn spaced_punctuation_is_not_an_operator() {
        for source in ["a <= = b", "a == > b", "a < == b", "a <= b && c == d"] {
            let input: TokenStream = source.parse().unwrap();
            assert_eq!(rewrite(input.clone()).to_string(), input.to_string());
        }
    }
}
