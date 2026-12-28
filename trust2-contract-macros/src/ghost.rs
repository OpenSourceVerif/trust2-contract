use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::{
    Attribute, Block, Error, Expr, ExprCall, FnArg, Item, ItemFn, Lifetime, Pat, Path, ReturnType,
    Stmt, Token, UnOp,
    ext::IdentExt,
    parenthesized,
    parse::{Parse, ParseStream},
    parse_quote,
    punctuated::Punctuated,
    spanned::Spanned,
    visit_mut::{self, VisitMut},
};

use crate::crate_name_ident;

struct Parameter {
    name: Ident,
    ty: Ident,
}

impl Parse for Parameter {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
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
                "expected a primitive ghost scalar type",
            ));
        }
        Ok(Self { name, ty })
    }
}

struct Output {
    param: Parameter,
    result: Ident,
    witness: Expr,
}

struct Signature {
    inputs: Vec<Parameter>,
    output: Option<Output>,
}

impl Parse for Signature {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut inputs = Vec::new();
        while !input.is_empty() && !input.peek(Token![=>]) {
            inputs.push(input.parse()?);
            if !input.peek(Token![,]) {
                break;
            }
            input.parse::<Token![,]>()?;
        }
        let output = if input.peek(Token![=>]) {
            input.parse::<Token![=>]>()?;
            let param = input.parse()?;
            input.parse::<Token![=]>()?;
            input.parse::<Token![|]>()?;
            let result = input.parse()?;
            input.parse::<Token![|]>()?;
            let witness = input.parse()?;
            Some(Output {
                param,
                result,
                witness,
            })
        } else {
            None
        };
        Ok(Self { inputs, output })
    }
}

struct Invocation {
    result: Pat,
    output: Option<Ident>,
    call: ExprCall,
    inputs: Punctuated<Expr, Token![,]>,
}

impl Parse for Invocation {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        input.parse::<Token![let]>()?;
        let (result, output) = if input.peek(syn::token::Paren) {
            let pattern;
            parenthesized!(pattern in input);
            let result = Pat::parse_single(&pattern)?;
            pattern.parse::<Token![,]>()?;
            let output = pattern.parse()?;
            if !pattern.is_empty() {
                return Err(pattern.error("expected one ghost result name"));
            }
            (result, Some(output))
        } else {
            (Pat::parse_single(input)?, None)
        };
        input.parse::<Token![=]>()?;
        let call: ExprCall = input.parse()?;
        if !matches!(call.func.as_ref(), Expr::Path(_)) {
            return Err(Error::new(
                call.func.span(),
                "expected a direct function call",
            ));
        }
        let inputs = if input.is_empty() {
            Punctuated::new()
        } else {
            input.parse::<Token![;]>()?;
            Punctuated::parse_terminated(input)?
        };
        Ok(Self {
            result,
            output,
            call,
            inputs,
        })
    }
}

// An ordinary Rust binding hides earlier ghost bindings for the same name.
type Bindings = Vec<(Ident, Option<Ident>)>;

fn same_name(left: &Ident, right: &Ident) -> bool {
    left.unraw() == right.unraw()
}

struct RustBindings<'a>(&'a mut Bindings);

impl VisitMut for RustBindings<'_> {
    fn visit_pat_ident_mut(&mut self, pat: &mut syn::PatIdent) {
        self.0.push((pat.ident.clone(), None));
        visit_mut::visit_pat_ident_mut(self, pat);
    }
}

// Restrict erased computations to typed scalar reads and literals. In particular, no
// call, dereference, indexing, or overloaded operator can have executable effects.
fn operand(expr: &Expr, bindings: &Bindings) -> syn::Result<TokenStream> {
    match expr {
        Expr::Lit(_) => Ok(quote!(#expr)),
        Expr::Unary(unary)
            if matches!(unary.op, UnOp::Neg(_)) && matches!(unary.expr.as_ref(), Expr::Lit(_)) =>
        {
            Ok(quote!(#expr))
        }
        Expr::Paren(paren) => operand(&paren.expr, bindings),
        Expr::Path(path) if path.qself.is_none() && path.path.get_ident().is_some() => {
            let name = path.path.get_ident().unwrap();
            let var = bindings
                .iter()
                .rev()
                .find(|(source, _)| same_name(source, name))
                .and_then(|(_, var)| var.as_ref())
                .unwrap_or(name);
            Ok(quote!(#var))
        }
        _ => Err(Error::new(
            expr.span(),
            "expected a scalar name or literal in ghost code",
        )),
    }
}

// These aliases exist only in closures consumed by Trust2's specification macros.
fn aliases(bindings: &Bindings) -> TokenStream {
    bindings
        .iter()
        .enumerate()
        .filter(|(i, (name, _))| {
            !bindings[i + 1..]
                .iter()
                .any(|(later, _)| same_name(later, name))
        })
        .filter_map(|(_, (name, var))| {
            var.as_ref()
                .map(|var| quote!(#[allow(unused_variables)] let #name = #var;))
        })
        .collect()
}

pub(crate) fn is_annotation(path: &Path, name: &str) -> bool {
    path.is_ident(name)
        || (path.segments.len() == 2
            && path.segments[0].ident == crate_name_ident()
            && path.segments[1].ident == name)
}

pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let Signature { inputs, output } = syn::parse2(attr)?;
    let mut item: ItemFn = syn::parse2(item)?;
    let has_signature = !inputs.is_empty() || output.is_some();
    if has_signature
        && (item.sig.constness.is_some()
            || item.sig.asyncness.is_some()
            || matches!(item.sig.safety, syn::Safety::Unsafe(_))
            || item.sig.abi.is_some()
            || item.sig.variadic.is_some()
            || !item.sig.generics.params.is_empty()
            || item.sig.receiver().is_some())
    {
        return Err(Error::new(
            item.sig.span(),
            "ghost signatures require a safe, synchronous, non-generic Rust function",
        ));
    }

    let verify = cfg!(feature = "verify");
    let mut body = Body {
        wrap_result: has_signature && verify,
        bindings: Vec::new(),
        next_binding: 0,
        exit: Lifetime::new("'__trust2_ghost_exit", Span::mixed_site()),
        error: None,
    };
    if has_signature && verify {
        // The extra unit argument makes the call shape different even without ghost
        // inputs. The result tuple also lets rustc check whether a binding is required.
        item.sig.inputs.push(parse_quote!(_: ()));
    }
    let mut parameters = Vec::new();
    for input in &mut item.sig.inputs {
        if let FnArg::Typed(input) = input {
            RustBindings(&mut parameters).visit_pat_mut(&mut input.pat);
        }
    }
    for Parameter { name, ty } in inputs {
        if parameters
            .iter()
            .chain(&body.bindings)
            .any(|(existing, _)| same_name(existing, &name))
        {
            return Err(Error::new(
                name.span(),
                "ghost parameters must have distinct names from Rust parameters",
            ));
        }
        let hidden = body.bind(name);
        if verify {
            item.sig
                .inputs
                .push(FnArg::Typed(parse_quote!(#hidden: ::core::primitive::#ty)));
        }
    }

    let result = Ident::new("__trust2_ghost_result", Span::mixed_site());
    let mut post_bindings = body.bindings.clone();
    let mut witness = None;
    if let Some(Output {
        param,
        result: result_name,
        witness: expr,
    }) = output
    {
        if body
            .bindings
            .iter()
            .any(|(name, _)| same_name(name, &param.name) || same_name(name, &result_name))
            || parameters
                .iter()
                .any(|(name, _)| same_name(name, &param.name))
            || same_name(&param.name, &result_name)
        {
            return Err(Error::new(
                param.name.span(),
                "ghost input, output, and result binder names must be distinct",
            ));
        }
        let mut witness_bindings = body.bindings.clone();
        witness_bindings.push((result_name, Some(result.clone())));
        let value = operand(&expr, &witness_bindings)?;
        let ty = param.ty;
        let hidden = body.fresh_binding();
        post_bindings.push((param.name, Some(hidden.clone())));
        witness = Some((hidden, ty, value));
    }

    let result_ty: TokenStream = match &item.sig.output {
        ReturnType::Default => quote!(()),
        ReturnType::Type(_, ty) => quote!(#ty),
    };
    let crate_name = crate_name_ident();
    for attr in &mut item.attrs {
        if is_annotation(attr.path(), "precondition") && has_signature {
            let expr = attr.meta.require_list()?.tokens.clone();
            #[cfg(feature = "verify")]
            let expr = {
                let aliases = aliases(&body.bindings);
                let expr = crate::r#impl::parse::precondition(expr)?;
                quote!({ #aliases #expr })
            };
            *attr = parse_quote!(#[::#crate_name::precondition(#expr)]);
        } else if is_annotation(attr.path(), "postcondition") && has_signature {
            let expr = attr.meta.require_list()?.tokens.clone();
            #[cfg(feature = "verify")]
            let expr = {
                let expr = crate::r#impl::parse::postcondition(expr)?;
                let Expr::Closure(mut closure) = expr else {
                    return Err(Error::new_spanned(
                        expr,
                        "expected a postcondition result closure",
                    ));
                };
                if closure.inputs.len() != 1 {
                    return Err(Error::new(
                        closure.inputs.span(),
                        "expected one postcondition result binder",
                    ));
                }
                let pat = closure.inputs.pop().unwrap();
                if let Some((hidden, _, _)) = &witness {
                    closure.inputs.push(parse_quote!((#result, #hidden)));
                } else {
                    closure.inputs.push(parse_quote!((#result,)));
                }
                let aliases = aliases(&post_bindings);
                let expr = closure.body;
                closure.body = Box::new(parse_quote!({
                    #aliases
                    #[allow(unused_variables)]
                    let #pat = #result;
                    #expr
                }));
                quote!(#closure)
            };
            *attr = parse_quote!(#[::#crate_name::postcondition(#expr)]);
        }
    }

    body.visit_block_mut(&mut item.block);
    if let Some(err) = body.error {
        return Err(err);
    }
    if body.wrap_result {
        let block = item.block;
        let exit = body.exit;
        if let Some((hidden, ty, value)) = witness {
            item.sig.output = parse_quote!(-> (#result_ty, ::core::primitive::#ty));
            item.block = Box::new(parse_quote!({
                let #result: #result_ty = #exit: #block;
                let #hidden: ::core::primitive::#ty = #value;
                (#result, #hidden)
            }));
        } else {
            item.sig.output = parse_quote!(-> (#result_ty,));
            item.block = Box::new(parse_quote!({
                let #result: #result_ty = #exit: #block;
                (#result,)
            }));
        }
    }
    Ok(quote!(#item))
}

struct Body {
    wrap_result: bool,
    bindings: Bindings,
    next_binding: usize,
    exit: Lifetime,
    error: Option<Error>,
}

impl Body {
    fn fresh_binding(&mut self) -> Ident {
        let id = Ident::new(
            &format!("__trust2_ghost_{}", self.next_binding),
            Span::mixed_site(),
        );
        self.next_binding += 1;
        id
    }

    fn bind(&mut self, name: Ident) -> Ident {
        let hidden = self.fresh_binding();
        self.bindings.push((name, Some(hidden.clone())));
        hidden
    }

    fn ghost_call(&mut self, tokens: TokenStream, attrs: &[Attribute]) -> syn::Result<Stmt> {
        let Invocation {
            result,
            output,
            mut call,
            inputs,
        } = syn::parse2(tokens)?;
        if !attrs.is_empty() {
            return Err(Error::new(
                attrs[0].span(),
                "attributes are unsupported on ghost calls",
            ));
        }
        let inputs: Vec<_> = inputs
            .iter()
            .map(|expr| operand(expr, &self.bindings))
            .collect::<syn::Result<_>>()?;
        for arg in &mut call.args {
            self.visit_expr_mut(arg);
        }
        let mut result = result;
        let first_result_binding = self.bindings.len();
        RustBindings(&mut self.bindings).visit_pat_mut(&mut result);
        if let Some(name) = &output
            && self.bindings[first_result_binding..]
                .iter()
                .any(|(ordinary, _)| same_name(ordinary, name))
        {
            return Err(Error::new(
                name.span(),
                "Rust and ghost result bindings must have distinct names",
            ));
        }
        let output = output.map(|name| self.bind(name));
        if cfg!(feature = "verify") {
            call.args.push(parse_quote!(()));
            for arg in inputs {
                call.args.push(syn::parse2(arg)?);
            }
            if let Some(output) = output {
                Ok(parse_quote!(let (#result, #output) = #call;))
            } else {
                Ok(parse_quote!(let (#result,) = #call;))
            }
        } else {
            Ok(parse_quote!(let #result = #call;))
        }
    }

    fn visit_condition(&mut self, expr: &mut Expr) {
        match expr {
            Expr::Binary(binary) if matches!(binary.op, syn::BinOp::And(_)) => {
                self.visit_condition(&mut binary.left);
                self.visit_condition(&mut binary.right);
            }
            Expr::Let(binding) => {
                self.visit_expr_mut(&mut binding.expr);
                RustBindings(&mut self.bindings).visit_pat_mut(&mut binding.pat);
            }
            Expr::Group(group) => self.visit_condition(&mut group.expr),
            _ => self.visit_expr_mut(expr),
        }
    }
}

impl VisitMut for Body {
    fn visit_block_mut(&mut self, block: &mut Block) {
        let entry_bindings = self.bindings.len();
        for stmt in &mut block.stmts {
            if let Stmt::Macro(stmt_macro) = stmt {
                if stmt_macro.mac.path.is_ident("ghost") {
                    match self.ghost_call(stmt_macro.mac.tokens.clone(), &stmt_macro.attrs) {
                        Ok(call) => *stmt = call,
                        Err(error) => self.error = Some(error),
                    }
                    continue;
                }
                if !self.bindings.is_empty()
                    && (is_annotation(&stmt_macro.mac.path, "contract_assert")
                        || is_annotation(&stmt_macro.mac.path, "split_case")
                        || is_annotation(&stmt_macro.mac.path, "contract_assume"))
                {
                    let crate_name = crate_name_ident();
                    let name = &stmt_macro.mac.path.segments.last().unwrap().ident;
                    stmt_macro.mac.path = parse_quote!(::#crate_name::#name);
                    if cfg!(feature = "verify") {
                        let aliases = aliases(&self.bindings);
                        let expr = &stmt_macro.mac.tokens;
                        stmt_macro.mac.tokens = quote!({ #aliases #expr });
                    }
                }
            }
            self.visit_stmt_mut(stmt);
            if let Stmt::Local(local) = stmt {
                RustBindings(&mut self.bindings).visit_pat_mut(&mut local.pat);
            }
        }
        self.bindings.truncate(entry_bindings);
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        match expr {
            Expr::Return(ret) if self.wrap_result => {
                visit_mut::visit_expr_return_mut(self, ret);
                let exit = &self.exit;
                let attrs = &ret.attrs;
                let value = &ret.expr;
                *expr = parse_quote!(#(#attrs)* break #exit #value);
            }
            // Nested items and closures have their own return target.
            Expr::Closure(_) | Expr::Async(_) | Expr::Const(_) => {}
            _ => visit_mut::visit_expr_mut(self, expr),
        }
    }

    fn visit_expr_for_loop_mut(&mut self, expr: &mut syn::ExprForLoop) {
        self.visit_expr_mut(&mut expr.expr);
        let scope = self.bindings.len();
        RustBindings(&mut self.bindings).visit_pat_mut(&mut expr.pat);
        self.visit_block_mut(&mut expr.body);
        self.bindings.truncate(scope);
    }

    fn visit_expr_if_mut(&mut self, expr: &mut syn::ExprIf) {
        let scope = self.bindings.len();
        self.visit_condition(&mut expr.cond);
        self.visit_block_mut(&mut expr.then_branch);
        self.bindings.truncate(scope);
        if let Some((_, otherwise)) = &mut expr.else_branch {
            self.visit_expr_mut(otherwise);
        }
    }

    fn visit_expr_while_mut(&mut self, expr: &mut syn::ExprWhile) {
        let scope = self.bindings.len();
        self.visit_condition(&mut expr.cond);
        self.visit_block_mut(&mut expr.body);
        self.bindings.truncate(scope);
    }

    fn visit_arm_mut(&mut self, arm: &mut syn::Arm) {
        let scope = self.bindings.len();
        match &mut arm.pat {
            Pat::Guard(guard) => {
                RustBindings(&mut self.bindings).visit_pat_mut(&mut guard.pat);
                self.visit_condition(&mut guard.guard);
            }
            pat => RustBindings(&mut self.bindings).visit_pat_mut(pat),
        }
        self.visit_expr_mut(&mut arm.body);
        self.bindings.truncate(scope);
    }

    fn visit_item_mut(&mut self, _: &mut Item) {}
}
