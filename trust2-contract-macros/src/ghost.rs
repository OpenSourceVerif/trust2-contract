use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::{
    Attribute, BinOp, Block, Error, Expr, ExprCall, FnArg, Item, ItemFn, Lifetime, Lit, Pat, Path,
    ReturnType, Stmt, Token, UnOp,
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
    outputs: Vec<Output>,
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
        let mut outputs = Vec::new();
        if input.peek(Token![=>]) {
            input.parse::<Token![=>]>()?;
            if input.is_empty() {
                return Err(input.error("expected at least one ghost output after `=>`"));
            }
            while !input.is_empty() {
                let param = input.parse()?;
                input.parse::<Token![=]>()?;
                input.parse::<Token![|]>()?;
                let result = input.parse()?;
                input.parse::<Token![|]>()?;
                let witness = input.parse()?;
                outputs.push(Output {
                    param,
                    result,
                    witness,
                });
                if !input.peek(Token![,]) {
                    break;
                }
                input.parse::<Token![,]>()?;
            }
        }
        Ok(Self { inputs, outputs })
    }
}

struct Invocation {
    result: Pat,
    outputs: Vec<Ident>,
    call: ExprCall,
    inputs: Punctuated<Expr, Token![,]>,
}

impl Parse for Invocation {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        input.parse::<Token![let]>()?;
        let (result, outputs) = if input.peek(syn::token::Paren) {
            let pattern;
            parenthesized!(pattern in input);
            let result = Pat::parse_single(&pattern)?;
            pattern.parse::<Token![,]>()?;
            let outputs: Punctuated<Ident, Token![,]> =
                pattern.parse_terminated(Ident::parse, Token![,])?;
            if outputs.is_empty() {
                return Err(pattern.error("expected at least one ghost result name"));
            }
            (result, outputs.into_iter().collect())
        } else {
            (Pat::parse_single(input)?, Vec::new())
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
            outputs,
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

// Restrict erased computations to pure scalar expressions over variables and literals.
// Calls, dereferences, indexing, mutations, and macros are rejected so erased ghost code
// cannot hide executable effects.
fn block_operand(block: &Block, bindings: &Bindings) -> syn::Result<TokenStream> {
    match block.stmts.as_slice() {
        [Stmt::Expr(expr, None)] => operand(expr, bindings),
        _ => Err(Error::new(
            block.span(),
            "expected a single pure scalar expression in ghost block",
        )),
    }
}

fn operand(expr: &Expr, bindings: &Bindings) -> syn::Result<TokenStream> {
    match expr {
        Expr::Lit(lit)
            if lit.attrs.is_empty()
                && matches!(lit.lit, Lit::Bool(_) | Lit::Char(_) | Lit::Int(_)) =>
        {
            Ok(quote!(#lit))
        }
        Expr::Unary(unary) if unary.attrs.is_empty() => match unary.op {
            UnOp::Neg(_) => {
                if let Expr::Lit(lit) = unary.expr.as_ref()
                    && lit.attrs.is_empty()
                    && matches!(lit.lit, Lit::Int(_))
                {
                    // Preserve `-128i8` / `-2147483648i32` without introducing parentheses.
                    Ok(quote!(#unary))
                } else {
                    let inner = operand(&unary.expr, bindings)?;
                    Ok(quote!(-(#inner)))
                }
            }
            UnOp::Not(_) => {
                let inner = operand(&unary.expr, bindings)?;
                Ok(quote!(!(#inner)))
            }
            _ => Err(Error::new(
                expr.span(),
                "expected a pure scalar expression in ghost code",
            )),
        },
        Expr::Binary(binary)
            if binary.attrs.is_empty()
                && matches!(
                    binary.op,
                    BinOp::Eq(_)
                        | BinOp::Ne(_)
                        | BinOp::Lt(_)
                        | BinOp::Le(_)
                        | BinOp::Gt(_)
                        | BinOp::Ge(_)
                        | BinOp::And(_)
                        | BinOp::Or(_)
                        | BinOp::Add(_)
                        | BinOp::Sub(_)
                        | BinOp::Mul(_)
                        | BinOp::Div(_)
                        | BinOp::Rem(_)
                        | BinOp::BitAnd(_)
                        | BinOp::BitOr(_)
                        | BinOp::BitXor(_)
                        | BinOp::Shl(_)
                        | BinOp::Shr(_)
                ) =>
        {
            let left = operand(&binary.left, bindings)?;
            let op = &binary.op;
            let right = operand(&binary.right, bindings)?;
            Ok(quote!((#left #op #right)))
        }
        Expr::If(expr_if) if expr_if.attrs.is_empty() => {
            let Some((_, otherwise)) = &expr_if.else_branch else {
                return Err(Error::new(
                    expr_if.span(),
                    "ghost `if` expressions require an `else` branch",
                ));
            };
            let cond = operand(&expr_if.cond, bindings)?;
            let then_expr = block_operand(&expr_if.then_branch, bindings)?;
            let else_expr = operand(otherwise, bindings)?;
            Ok(quote!((if #cond { #then_expr } else { #else_expr })))
        }
        Expr::Block(expr_block) if expr_block.attrs.is_empty() && expr_block.label.is_none() => {
            let inner = block_operand(&expr_block.block, bindings)?;
            Ok(quote!({ #inner }))
        }
        Expr::Paren(paren) if paren.attrs.is_empty() => {
            let inner = operand(&paren.expr, bindings)?;
            Ok(quote!((#inner)))
        }
        Expr::Group(group) if group.attrs.is_empty() => operand(&group.expr, bindings),
        Expr::Path(path)
            if path.attrs.is_empty() && path.qself.is_none() && path.path.get_ident().is_some() =>
        {
            let name = path.path.get_ident().unwrap();
            let var = resolve_binding(name, bindings);
            Ok(quote!(#var))
        }
        _ => Err(Error::new(
            expr.span(),
            "expected a pure scalar expression in ghost code",
        )),
    }
}

fn resolve_binding<'a>(name: &'a Ident, bindings: &'a Bindings) -> &'a Ident {
    bindings
        .iter()
        .rev()
        .find(|(source, _)| same_name(source, name))
        .and_then(|(_, var)| var.as_ref())
        .unwrap_or(name)
}

// These aliases exist only in closures consumed by Trust2's specification macros.
#[cfg_attr(not(feature = "verify"), allow(dead_code))]
fn aliases(bindings: &Bindings) -> TokenStream {
    aliases_excluding(bindings, None)
}

#[cfg_attr(not(feature = "verify"), allow(dead_code))]
fn aliases_excluding(bindings: &Bindings, excluded: Option<&Ident>) -> TokenStream {
    bindings
        .iter()
        .enumerate()
        .filter(|(i, (name, _))| {
            !excluded.is_some_and(|ex| same_name(ex, name))
                && !bindings[i + 1..]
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
    let Signature { inputs, outputs } = syn::parse2(attr)?;
    let mut item: ItemFn = syn::parse2(item)?;
    let has_signature = !inputs.is_empty() || !outputs.is_empty();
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
    let mut witnesses = Vec::new();
    for Output {
        param,
        result: result_name,
        witness: expr,
    } in outputs
    {
        if post_bindings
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
        let mut witness_bindings = post_bindings.clone();
        witness_bindings.push((result_name, Some(result.clone())));
        let value = operand(&expr, &witness_bindings)?;
        let ty = param.ty;
        let hidden = body.fresh_binding();
        post_bindings.push((param.name, Some(hidden.clone())));
        witnesses.push((hidden, ty, value));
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
                if witnesses.is_empty() {
                    closure.inputs.push(parse_quote!((#result,)));
                } else {
                    let hiddens = witnesses.iter().map(|(hidden, _, _)| hidden);
                    closure.inputs.push(parse_quote!((#result, #(#hiddens),*)));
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
        if witnesses.is_empty() {
            item.sig.output = parse_quote!(-> (#result_ty,));
            item.block = Box::new(parse_quote!({
                let #result: #result_ty = #exit: #block;
                (#result,)
            }));
        } else {
            let tys = witnesses.iter().map(|(_, ty, _)| ty);
            let hiddens: Vec<_> = witnesses.iter().map(|(hidden, _, _)| hidden).collect();
            let bindings = witnesses
                .iter()
                .map(|(hidden, ty, value)| quote!(let #hidden: ::core::primitive::#ty = #value;));
            item.sig.output = parse_quote!(-> (#result_ty, #(::core::primitive::#tys),*));
            item.block = Box::new(parse_quote!({
                let #result: #result_ty = #exit: #block;
                #(#bindings)*
                (#result, #(#hiddens),*)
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
            outputs,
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
        for (idx, name) in outputs.iter().enumerate() {
            if self.bindings[first_result_binding..]
                .iter()
                .any(|(ordinary, _)| same_name(ordinary, name))
            {
                return Err(Error::new(
                    name.span(),
                    "Rust and ghost result bindings must have distinct names",
                ));
            }
            if outputs[..idx].iter().any(|prev| same_name(prev, name)) {
                return Err(Error::new(
                    name.span(),
                    "ghost result bindings in a single call must have distinct names",
                ));
            }
        }
        let outputs: Vec<_> = outputs.into_iter().map(|name| self.bind(name)).collect();
        if cfg!(feature = "verify") {
            call.args.push(parse_quote!(()));
            for arg in inputs {
                call.args.push(syn::parse2(arg)?);
            }
            if outputs.is_empty() {
                Ok(parse_quote!(let (#result,) = #call;))
            } else {
                Ok(parse_quote!(let (#result, #(#outputs),*) = #call;))
            }
        } else {
            Ok(parse_quote!(let #result = #call;))
        }
    }

    fn rewrite_loop_invariant(&mut self, mac: &mut syn::Macro) -> syn::Result<()> {
        let crate::AnnotatedLoop {
            conditions,
            mut loop_expr,
        } = syn::parse2(mac.tokens.clone())?;
        self.visit_expr_mut(&mut loop_expr);
        let crate_name = crate_name_ident();
        mac.path = parse_quote!(::#crate_name::loop_invariant);
        #[cfg(feature = "verify")]
        let conditions = if !self.bindings.is_empty() {
            use syn::parse::Parser;
            let mut iter = crate::r#impl::parse::Conditions::parse_terminated
                .parse2(conditions)?
                .into_iter();
            let Some(first) = iter.next() else {
                return Err(Error::new(
                    mac.tokens.span(),
                    "expected at least one loop invariant",
                ));
            };
            let predicate = crate::r#impl::parse::lower_conditions(first, iter)?;
            let aliases = aliases(&self.bindings);
            quote!({ #aliases #predicate })
        } else {
            conditions
        };
        mac.tokens = quote!([#conditions] #loop_expr);
        Ok(())
    }

    #[cfg(feature = "verify")]
    fn rewrite_instantiate(&self, mac: &mut syn::Macro) -> syn::Result<()> {
        let crate::r#impl::parse::Instantiation {
            name,
            ty,
            predicate,
            witness,
        } = syn::parse2(mac.tokens.clone())?;
        let witness_aliases = aliases(&self.bindings);
        let predicate_aliases = aliases_excluding(&self.bindings, Some(&name));
        let crate_name = crate_name_ident();
        mac.path = parse_quote!(::#crate_name::instantiate);
        mac.tokens =
            quote!(|#name: #ty| { #predicate_aliases #predicate }; { #witness_aliases #witness });
        Ok(())
    }

    #[cfg(feature = "verify")]
    fn rewrite_apply(&self, mac: &mut syn::Macro) -> syn::Result<()> {
        let mut call: ExprCall = syn::parse2(mac.tokens.clone())?;
        for arg in &mut call.args {
            if let Expr::Path(path) = arg
                && path.attrs.is_empty()
                && path.qself.is_none()
                && let Some(ident) = path.path.get_ident()
            {
                let resolved = resolve_binding(ident, &self.bindings);
                *arg = parse_quote!(#resolved);
            }
        }
        let crate_name = crate_name_ident();
        mac.path = parse_quote!(::#crate_name::apply);
        mac.tokens = quote!(#call);
        Ok(())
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
                if is_annotation(&stmt_macro.mac.path, "loop_invariant") {
                    if let Err(error) = self.rewrite_loop_invariant(&mut stmt_macro.mac) {
                        self.error = Some(error);
                    }
                    continue;
                }
                if !self.bindings.is_empty() {
                    if is_annotation(&stmt_macro.mac.path, "contract_assert")
                        || is_annotation(&stmt_macro.mac.path, "split_case")
                        || is_annotation(&stmt_macro.mac.path, "contract_assume")
                    {
                        let crate_name = crate_name_ident();
                        let name = &stmt_macro.mac.path.segments.last().unwrap().ident;
                        stmt_macro.mac.path = parse_quote!(::#crate_name::#name);
                        if cfg!(feature = "verify") {
                            let aliases = aliases(&self.bindings);
                            let expr = &stmt_macro.mac.tokens;
                            stmt_macro.mac.tokens = quote!({ #aliases #expr });
                        }
                    } else if is_annotation(&stmt_macro.mac.path, "instantiate") {
                        #[cfg(feature = "verify")]
                        if let Err(error) = self.rewrite_instantiate(&mut stmt_macro.mac) {
                            self.error = Some(error);
                        }
                    } else if is_annotation(&stmt_macro.mac.path, "apply") {
                        #[cfg(feature = "verify")]
                        if let Err(error) = self.rewrite_apply(&mut stmt_macro.mac) {
                            self.error = Some(error);
                        }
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
            Expr::Macro(expr_macro) if is_annotation(&expr_macro.mac.path, "loop_invariant") => {
                if let Err(error) = self.rewrite_loop_invariant(&mut expr_macro.mac) {
                    self.error = Some(error);
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_multiple_outputs_and_compound_expressions() {
        let expanded = expand(
            quote!(base: i32 => sum: i32 = |r| r + base, nonneg: bool = |r| sum >= 0 && r >= 0),
            quote! {
                #[precondition(x >= 0 && base >= 0)]
                #[postcondition(|r| sum == r + base && nonneg)]
                pub fn add_witness(x: i32) -> i32 {
                    x
                }
            },
        )
        .unwrap();
        let item: ItemFn = syn::parse2(expanded).unwrap();
        if cfg!(feature = "verify") {
            assert_eq!(item.sig.inputs.len(), 3);
            let ReturnType::Type(_, ret) = item.sig.output else {
                panic!("expected tuple return type");
            };
            let syn::Type::Tuple(tuple) = *ret else {
                panic!("expected tuple return type");
            };
            assert_eq!(tuple.elems.len(), 3);
        } else {
            assert_eq!(item.sig.inputs.len(), 1);
        }
    }

    #[test]
    fn expands_compound_call_inputs_and_multiple_call_outputs() {
        let expanded = expand(
            quote!(g: i32),
            quote! {
                pub fn caller(x: i32) -> i32 {
                    ghost!(let (ans, s, ok) = add_witness(x); if x > 0 { g + 1 } else { g });
                    contract_assert!(ok && s == ans + g || s == ans + g + 1);
                    ans
                }
            },
        )
        .unwrap();
        let item: ItemFn = syn::parse2(expanded).unwrap();
        let printed = quote!(#item).to_string();
        if cfg!(feature = "verify") {
            assert!(printed.contains("__trust2_ghost_0 + 1"), "{printed}");
        } else {
            assert!(printed.contains("let ans = add_witness (x) ;"), "{printed}");
        }
    }

    #[test]
    fn rejects_invalid_multi_output_and_impure_ghost_expressions() {
        for (attr, item) in [
            (
                quote!(=>),
                quote!(
                    fn f() {}
                ),
            ),
            (
                quote!(=> a: i32 = |r| r, a: i32 = |r| r),
                quote!(
                    fn f() -> i32 {
                        0
                    }
                ),
            ),
            (
                quote!(=> a: i32 = |r| helper(r)),
                quote!(
                    fn f() -> i32 {
                        0
                    }
                ),
            ),
            (
                quote!(=> a: i32 = |r| if r > 0 { r }),
                quote!(
                    fn f() -> i32 {
                        0
                    }
                ),
            ),
            (
                quote!(),
                quote!(
                    fn f() {
                        ghost!(let (r, a, a) = g(); 1);
                    }
                ),
            ),
            (
                quote!(),
                quote!(
                    fn f(x: i32) {
                        ghost!(let r = g(); helper(x));
                    }
                ),
            ),
            (
                quote!(),
                quote!(
                    fn f(p: &i32) {
                        ghost!(let r = g(); *p);
                    }
                ),
            ),
        ] {
            assert!(
                expand(attr.clone(), item.clone()).is_err(),
                "{attr} | {item}"
            );
        }
    }
}
