//! Projection of `why3_ptree::ptree::MlwFile` and [`NameMap`] into structured [`WhymlStage`] views.

use crate::model::{
    WhymlAstNode, WhymlContractClause, WhymlFunctionView, WhymlStage, WhymlTypeView,
};
use cargo_verify::llbc_to_whyml::TranslatedWhymlCrate;
use charon_lib::{
    ast::TranslatedCrate,
    formatter::IntoFormatter,
    pretty::FmtWithCtx,
    trace::{TraceLoc, TraceSpan},
};
use std::{collections::HashMap, path::Path};
use why3_ptree::{
    constant::Constant,
    dterm::{Dbinop, Dquant},
    expr::AssertionKind,
    ident::sn_decode,
    loc::{self, Position},
    ptree::{
        Attr, Binder, Decl, Expr, ExprDesc, Fundef, Ident, MlwFile, PatDesc, Pattern, Post, Pty,
        Qualid, Spec, Term, TermDesc, TypeDecl, TypeDef,
    },
};

/// Converts a Why3 [`Position`] into a crate-relative [`TraceSpan`].
fn pos_to_trace(pos: Position, crate_root: Option<&Path>) -> Option<TraceSpan> {
    if loc::equal(pos, Position::default()) {
        return None;
    }
    let (file, bl, bc, el, ec) = loc::get(pos);
    if file.is_empty() || bl <= 0 {
        return None;
    }
    let normalized = match crate_root {
        Some(root) => Path::new(&*file)
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| file.to_string()),
        None => file.to_string(),
    };
    Some(TraceSpan {
        file: normalized.into_boxed_str(),
        beg: TraceLoc {
            line: bl as u32,
            col: bc.max(0) as u32,
        },
        end: TraceLoc {
            line: el.max(bl) as u32,
            col: ec.max(0) as u32,
        },
    })
}

fn decode_ident(id: &Ident) -> String {
    use why3_ptree::ident::Notation;
    match sn_decode(&id.str) {
        Notation::Word(s) => s.into_string(),
        Notation::Infix(s) | Notation::Tight(s) => format!("({s})"),
        Notation::Prefix(s) => format!("({s}_)"),
        Notation::Get(s) => format!("([]{s})"),
        Notation::Set(s) => format!("([]{s}<-)"),
        Notation::Update(s) => format!("([<-]{s})"),
        Notation::Cut(s) => format!("([..]{s})"),
        Notation::Lcut(s) => format!("([.._]{s})"),
        Notation::Rcut(s) => format!("([_..]{s})"),
    }
}

fn format_qualid(qid: &Qualid) -> String {
    qid.0.iter().map(decode_ident).collect::<Vec<_>>().join(".")
}

fn format_pty(pty: &Pty) -> String {
    match pty {
        Pty::Tyvar(id) => format!("'{}", decode_ident(id)),
        Pty::Tyapp(qid, args) if args.is_empty() => format_qualid(qid),
        Pty::Tyapp(qid, args) => {
            let arg_s = args.iter().map(format_pty).collect::<Vec<_>>().join(" ");
            format!("{} {arg_s}", format_qualid(qid))
        }
        Pty::Tuple(ts) => format!(
            "({})",
            ts.iter().map(format_pty).collect::<Vec<_>>().join(", ")
        ),
        Pty::Ref(ts) => format!(
            "ref {}",
            ts.iter().map(format_pty).collect::<Vec<_>>().join(" ")
        ),
        Pty::Arrow(a, b) => format!("{} -> {}", format_pty(a), format_pty(b)),
        Pty::Scope(qid, inner) => format!("{}.({})", format_qualid(qid), format_pty(inner)),
        Pty::Paren(inner) => format!("({})", format_pty(inner)),
        Pty::Pure(inner) => format!("{{{}}}", format_pty(inner)),
    }
}

fn format_pattern(pat: &Pattern) -> String {
    match &pat.desc {
        PatDesc::Wild => "_".into(),
        PatDesc::Var(id) => decode_ident(id),
        PatDesc::App(qid, args) if args.is_empty() => format_qualid(qid),
        PatDesc::App(qid, args) => format!(
            "{} {}",
            format_qualid(qid),
            args.iter()
                .map(format_pattern)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        PatDesc::Tuple(ps) => format!(
            "({})",
            ps.iter().map(format_pattern).collect::<Vec<_>>().join(", ")
        ),
        _ => "..".into(),
    }
}

fn format_const(c: &Constant) -> String {
    match c {
        Constant::Int(i) => i.int.to_string(),
        Constant::Real(r) => {
            let sign = if r.real.is_neg { "-" } else { "" };
            format!("{sign}{}p{}", r.real.mantissa, r.real.pow2)
        }
        Constant::Str(s) => format!("{s:?}"),
    }
}

fn format_binder(b: &Binder) -> String {
    let name = b.1.as_ref().map_or_else(|| "_".to_owned(), decode_ident);
    match &b.3 {
        Some(ty) => format!("({name} : {})", format_pty(ty)),
        None => name,
    }
}

/// Builds the [`WhymlStage`] view and returns a `whyml_fn_name -> (fun_id, rust_short_name)` map
/// for linking Stage 6 VC goals.
pub fn build_whyml_stage(
    krate: &TranslatedCrate,
    whyml: &TranslatedWhymlCrate,
    crate_root: Option<&Path>,
) -> (WhymlStage, HashMap<String, (u32, String)>) {
    let fmt = krate.into_fmt();

    let mut fn_lookup: HashMap<String, (u32, String)> = HashMap::new();
    for (fun_id, names) in whyml.name_map.func_decl_names.iter_enumerated() {
        let short = krate.item_short_name(fun_id).to_string_with_ctx(&fmt);
        fn_lookup.insert(names.item_ident.clone(), (fun_id.index() as u32, short));
    }

    let mut ty_lookup: HashMap<String, u32> = HashMap::new();
    for (ty_id, names) in whyml.name_map.type_decl_names.iter_enumerated() {
        ty_lookup.insert(names.item_ident.clone(), ty_id.index() as u32);
    }

    let mut types = Vec::new();
    let mut functions = Vec::new();

    let decls: &[Decl] = match &whyml.mlw_file {
        MlwFile::Decls(ds) => ds,
        MlwFile::Modules(ms) => ms.first().map_or(&[], |(_, _, ds)| ds),
    };

    for decl in decls {
        match decl {
            Decl::Type(tds) => {
                for td in tds {
                    types.push(build_type_view(td, &ty_lookup, crate_root));
                }
            }
            Decl::Let(ident, _, _, expr) => {
                if let Some(fv) = build_let_fn_view(ident, expr, &fn_lookup, crate_root) {
                    functions.push(fv);
                }
            }
            Decl::Rec(fds) => {
                for Fundef(ident, _, _, params, ret, _, _, spec, body) in fds {
                    let whyml_name = decode_ident(ident);
                    let mapped = fn_lookup.get(&whyml_name).cloned();
                    functions.push(WhymlFunctionView {
                        fun_id: mapped.as_ref().map(|(id, _)| *id),
                        rust_name: mapped.map(|(_, s)| s.into_boxed_str()),
                        whyml_name: whyml_name.into_boxed_str(),
                        params: params
                            .iter()
                            .map(|b| format_binder(b).into_boxed_str())
                            .collect::<Vec<_>>()
                            .into_boxed_slice(),
                        ret_type: ret
                            .as_ref()
                            .map_or_else(|| "()".into(), format_pty)
                            .into_boxed_str(),
                        span: pos_to_trace(ident.loc, crate_root),
                        contracts: build_contracts(spec, crate_root),
                        body: Some(build_expr_node(body, crate_root)),
                    });
                }
            }
            _ => {}
        }
    }

    let stage = WhymlStage {
        crate_name: krate.crate_name.clone().into_boxed_str(),
        mlw_source: whyml.mlw_source.clone(),
        types: types.into_boxed_slice(),
        functions: functions.into_boxed_slice(),
    };
    (stage, fn_lookup)
}

fn build_type_view(
    td: &TypeDecl,
    ty_lookup: &HashMap<String, u32>,
    crate_root: Option<&Path>,
) -> WhymlTypeView {
    let whyml_name = decode_ident(&td.ident);
    let (kind, members) = match &td.def {
        TypeDef::Record(fields) => (
            "record",
            fields
                .iter()
                .map(|f| {
                    format!("{}: {}", decode_ident(&f.ident), format_pty(&f.pty)).into_boxed_str()
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TypeDef::Algebraic(variants) => (
            "algebraic",
            variants
                .iter()
                .map(|(_, id, params)| {
                    if params.is_empty() {
                        decode_ident(id).into_boxed_str()
                    } else {
                        let ps = params
                            .iter()
                            .map(|p| format_pty(&p.3))
                            .collect::<Vec<_>>()
                            .join(" ");
                        format!("{} {ps}", decode_ident(id)).into_boxed_str()
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TypeDef::Alias(pty) => (
            "alias",
            vec![format_pty(pty).into_boxed_str()].into_boxed_slice(),
        ),
        TypeDef::Range(..) => ("range", Box::default()),
        TypeDef::Float(..) => ("float", Box::default()),
    };
    WhymlTypeView {
        type_id: ty_lookup.get(&whyml_name).copied(),
        whyml_name: whyml_name.into_boxed_str(),
        kind,
        members,
        span: pos_to_trace(td.loc, crate_root),
    }
}

fn build_let_fn_view(
    ident: &Ident,
    expr: &Expr,
    fn_lookup: &HashMap<String, (u32, String)>,
    crate_root: Option<&Path>,
) -> Option<WhymlFunctionView> {
    let whyml_name = decode_ident(ident);
    let mapped = fn_lookup.get(&whyml_name).cloned();
    let span = pos_to_trace(ident.loc, crate_root).or_else(|| pos_to_trace(expr.loc, crate_root));

    match &expr.desc {
        ExprDesc::Fun(params, ret, _, _, spec, body) => Some(WhymlFunctionView {
            fun_id: mapped.as_ref().map(|(id, _)| *id),
            rust_name: mapped.map(|(_, s)| s.into_boxed_str()),
            whyml_name: whyml_name.into_boxed_str(),
            params: params
                .iter()
                .map(|b| format_binder(b).into_boxed_str())
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            ret_type: ret
                .as_ref()
                .map_or_else(|| "()".into(), format_pty)
                .into_boxed_str(),
            span,
            contracts: build_contracts(spec, crate_root),
            body: Some(build_expr_node(body, crate_root)),
        }),
        ExprDesc::Any(params, _, ret, _, _, spec) => Some(WhymlFunctionView {
            fun_id: mapped.as_ref().map(|(id, _)| *id),
            rust_name: mapped.map(|(_, s)| s.into_boxed_str()),
            whyml_name: whyml_name.into_boxed_str(),
            params: params
                .iter()
                .map(|p| {
                    let name = p.1.as_ref().map_or_else(|| "_".to_owned(), decode_ident);
                    format!("({name} : {})", format_pty(&p.3)).into_boxed_str()
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            ret_type: ret
                .as_ref()
                .map_or_else(|| "()".into(), format_pty)
                .into_boxed_str(),
            span,
            contracts: build_contracts(spec, crate_root),
            body: None,
        }),
        _ => None,
    }
}

fn build_contracts(spec: &Spec, crate_root: Option<&Path>) -> Box<[WhymlContractClause]> {
    let mut clauses = Vec::with_capacity(spec.pre.len() + spec.post.len());
    for pre in &spec.pre {
        let node = build_term_node(pre, crate_root);
        let expl = node
            .attrs
            .iter()
            .find_map(|a| a.strip_prefix("expl:"))
            .map(Into::into);
        clauses.push(WhymlContractClause {
            kind: "requires",
            binder: None,
            explanation: expl,
            span: node.span.clone(),
            term: node,
        });
    }
    for Post(pos, cases) in &spec.post {
        for (pat, term) in cases {
            let node = build_term_node(term, crate_root);
            let expl = node
                .attrs
                .iter()
                .find_map(|a| a.strip_prefix("expl:"))
                .map(Into::into);
            let span = node.span.clone().or_else(|| pos_to_trace(*pos, crate_root));
            clauses.push(WhymlContractClause {
                kind: "returns",
                binder: Some(format_pattern(pat).into_boxed_str()),
                explanation: expl,
                span,
                term: node,
            });
        }
    }
    clauses.into_boxed_slice()
}

fn peel_term_attrs<'a>(
    mut term: &'a Term,
    crate_root: Option<&Path>,
) -> (&'a Term, Vec<Box<str>>, Option<TraceSpan>) {
    let mut attrs = Vec::new();
    let mut span = pos_to_trace(term.loc, crate_root);
    while let TermDesc::Attr(att, inner) = &term.desc {
        match att {
            Attr::Str(s) => attrs.push(s.0.to_string().into_boxed_str()),
            Attr::Pos(p) => {
                if span.is_none() {
                    span = pos_to_trace(*p, crate_root);
                }
            }
        }
        term = inner;
    }
    if span.is_none() {
        span = pos_to_trace(term.loc, crate_root);
    }
    (term, attrs, span)
}

fn peel_expr_attrs<'a>(
    mut expr: &'a Expr,
    crate_root: Option<&Path>,
) -> (&'a Expr, Vec<Box<str>>, Option<TraceSpan>) {
    let mut attrs = Vec::new();
    let mut span = pos_to_trace(expr.loc, crate_root);
    while let ExprDesc::Attr(att, inner) = &expr.desc {
        match att {
            Attr::Str(s) => attrs.push(s.0.to_string().into_boxed_str()),
            Attr::Pos(p) => {
                if span.is_none() {
                    span = pos_to_trace(*p, crate_root);
                }
            }
        }
        expr = inner;
    }
    if span.is_none() {
        span = pos_to_trace(expr.loc, crate_root);
    }
    (expr, attrs, span)
}

fn build_term_node(raw_term: &Term, crate_root: Option<&Path>) -> WhymlAstNode {
    let (term, attrs, span) = peel_term_attrs(raw_term, crate_root);
    let attrs = attrs.into_boxed_slice();
    let domain = "term";

    match &term.desc {
        TermDesc::True => WhymlAstNode {
            kind: "const",
            domain,
            label: "true".into(),
            attrs,
            span,
            children: Box::new([]),
        },
        TermDesc::False => WhymlAstNode {
            kind: "const",
            domain,
            label: "false".into(),
            attrs,
            span,
            children: Box::new([]),
        },
        TermDesc::Const(c) => WhymlAstNode {
            kind: "const",
            domain,
            label: format_const(c).into_boxed_str(),
            attrs,
            span,
            children: Box::new([]),
        },
        TermDesc::Ident(qid) | TermDesc::Asref(qid) => WhymlAstNode {
            kind: "var",
            domain,
            label: format_qualid(qid).into_boxed_str(),
            attrs,
            span,
            children: Box::new([]),
        },
        TermDesc::Let(id, rhs, body) => {
            // Flatten consecutive `let` bindings into a compact list when possible? Keep binary
            // `(binding, continuation)` or flatten chains for much cleaner UI depth!
            let mut bindings = vec![WhymlAstNode {
                kind: "binding",
                domain,
                label: format!("let {} =", decode_ident(id)).into_boxed_str(),
                attrs: Box::new([]),
                span: pos_to_trace(id.loc, crate_root),
                children: Box::new([build_term_node(rhs, crate_root)]),
            }];
            let mut cursor = &**body;
            while let TermDesc::Let(next_id, next_rhs, next_body) = &cursor.desc {
                bindings.push(WhymlAstNode {
                    kind: "binding",
                    domain,
                    label: format!("let {} =", decode_ident(next_id)).into_boxed_str(),
                    attrs: Box::new([]),
                    span: pos_to_trace(next_id.loc, crate_root),
                    children: Box::new([build_term_node(next_rhs, crate_root)]),
                });
                cursor = next_body;
            }
            bindings.push(build_term_node(cursor, crate_root));
            WhymlAstNode {
                kind: "let_block",
                domain,
                label: format!("let ({} bindings) in", bindings.len() - 1).into_boxed_str(),
                attrs,
                span,
                children: bindings.into_boxed_slice(),
            }
        }
        TermDesc::If(c, t, e) => WhymlAstNode {
            kind: "if",
            domain,
            label: "if ... then ... else".into(),
            attrs,
            span,
            children: Box::new([
                build_term_node(c, crate_root),
                build_term_node(t, crate_root),
                build_term_node(e, crate_root),
            ]),
        },
        TermDesc::Quant(q, binders, _, body) => {
            let q_str = match q {
                Dquant::Forall => "forall",
                Dquant::Exists => "exists",
                Dquant::Lambda => "fun",
            };
            let bs = binders
                .iter()
                .map(format_binder)
                .collect::<Vec<_>>()
                .join(" ");
            WhymlAstNode {
                kind: "quant",
                domain,
                label: format!("{q_str} {bs}").into_boxed_str(),
                attrs,
                span,
                children: Box::new([build_term_node(body, crate_root)]),
            }
        }
        TermDesc::Infix(a, op, b) | TermDesc::Innfix(a, op, b) => WhymlAstNode {
            kind: "op",
            domain,
            label: decode_ident(op).into_boxed_str(),
            attrs,
            span,
            children: Box::new([
                build_term_node(a, crate_root),
                build_term_node(b, crate_root),
            ]),
        },
        TermDesc::Binop(a, op, b) | TermDesc::Binnop(a, op, b) => {
            let op_s = match op {
                Dbinop::And | Dbinop::AndAsym => "&&",
                Dbinop::Or | Dbinop::OrAsym => "||",
                Dbinop::Implies => "->",
                Dbinop::Iff => "<->",
                Dbinop::By => "by",
                Dbinop::So => "so",
            };
            WhymlAstNode {
                kind: "op",
                domain,
                label: op_s.into(),
                attrs,
                span,
                children: Box::new([
                    build_term_node(a, crate_root),
                    build_term_node(b, crate_root),
                ]),
            }
        }
        TermDesc::Not(a) => WhymlAstNode {
            kind: "op",
            domain,
            label: "not".into(),
            attrs,
            span,
            children: Box::new([build_term_node(a, crate_root)]),
        },
        TermDesc::Apply(f, arg) => {
            let mut args = vec![arg.as_ref()];
            let mut cur_f = f.as_ref();
            while let TermDesc::Apply(inner_f, inner_arg) = &cur_f.desc {
                args.push(inner_arg.as_ref());
                cur_f = inner_f.as_ref();
            }
            args.reverse();
            let head = match &cur_f.desc {
                TermDesc::Ident(qid) => format_qualid(qid),
                _ => "apply".into(),
            };
            let mut children = Vec::with_capacity(args.len() + 1);
            if !matches!(cur_f.desc, TermDesc::Ident(..)) {
                children.push(build_term_node(cur_f, crate_root));
            }
            children.extend(args.into_iter().map(|a| build_term_node(a, crate_root)));
            WhymlAstNode {
                kind: "app",
                domain,
                label: head.into_boxed_str(),
                attrs,
                span,
                children: children.into_boxed_slice(),
            }
        }
        TermDesc::Idapp(qid, args) => WhymlAstNode {
            kind: "app",
            domain,
            label: format_qualid(qid).into_boxed_str(),
            attrs,
            span,
            children: args
                .iter()
                .map(|a| build_term_node(a, crate_root))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        },
        TermDesc::Scope(qid, inner) => {
            let mut node = build_term_node(inner, crate_root);
            node.label = format!("{}.({})", format_qualid(qid), node.label).into_boxed_str();
            if node.span.is_none() {
                node.span = span;
            }
            node
        }
        TermDesc::Tuple(ts) => WhymlAstNode {
            kind: "tuple",
            domain,
            label: format!("tuple({})", ts.len()).into_boxed_str(),
            attrs,
            span,
            children: ts
                .iter()
                .map(|t| build_term_node(t, crate_root))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        },
        TermDesc::Record(fs) => WhymlAstNode {
            kind: "record",
            domain,
            label: "record".into(),
            attrs,
            span,
            children: fs
                .iter()
                .map(|(q, t)| WhymlAstNode {
                    kind: "field",
                    domain,
                    label: format_qualid(q).into_boxed_str(),
                    attrs: Box::new([]),
                    span: None,
                    children: Box::new([build_term_node(t, crate_root)]),
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        },
        _ => WhymlAstNode {
            kind: "term",
            domain,
            label: "term".into(),
            attrs,
            span,
            children: Box::new([]),
        },
    }
}

fn build_expr_node(raw_expr: &Expr, crate_root: Option<&Path>) -> WhymlAstNode {
    let (expr, attrs, span) = peel_expr_attrs(raw_expr, crate_root);
    let attrs = attrs.into_boxed_slice();
    let domain = "expr";

    match &expr.desc {
        ExprDesc::True => WhymlAstNode {
            kind: "const",
            domain,
            label: "true".into(),
            attrs,
            span,
            children: Box::new([]),
        },
        ExprDesc::False => WhymlAstNode {
            kind: "const",
            domain,
            label: "false".into(),
            attrs,
            span,
            children: Box::new([]),
        },
        ExprDesc::Tuple(es) if es.is_empty() => WhymlAstNode {
            kind: "unit",
            domain,
            label: "()".into(),
            attrs,
            span,
            children: Box::new([]),
        },
        ExprDesc::Absurd => WhymlAstNode {
            kind: "absurd",
            domain,
            label: "absurd".into(),
            attrs,
            span,
            children: Box::new([]),
        },
        ExprDesc::Const(c) => WhymlAstNode {
            kind: "const",
            domain,
            label: format_const(c).into_boxed_str(),
            attrs,
            span,
            children: Box::new([]),
        },
        ExprDesc::Ident(qid) | ExprDesc::Asref(qid) | ExprDesc::Idpur(qid) => WhymlAstNode {
            kind: "var",
            domain,
            label: format_qualid(qid).into_boxed_str(),
            attrs,
            span,
            children: Box::new([]),
        },
        ExprDesc::Let(id, _, _, rhs, body) => {
            // Group mutable `ref` local declarations at the top of function bodies cleanly.
            if matches!(rhs.desc, ExprDesc::Any(..)) {
                let mut ref_decls = vec![decode_ident(id)];
                let mut cursor = &**body;
                while let ExprDesc::Let(next_id, _, _, next_rhs, next_body) = &cursor.desc
                    && matches!(next_rhs.desc, ExprDesc::Any(..))
                {
                    ref_decls.push(decode_ident(next_id));
                    cursor = next_body;
                }
                let body_node = build_expr_node(cursor, crate_root);
                return WhymlAstNode {
                    kind: "ref_frame",
                    domain,
                    label: format!("val ref locals: {}", ref_decls.join(", ")).into_boxed_str(),
                    attrs,
                    span,
                    children: Box::new([body_node]),
                };
            }
            WhymlAstNode {
                kind: "let",
                domain,
                label: format!("let {} = ... in", decode_ident(id)).into_boxed_str(),
                attrs,
                span,
                children: Box::new([
                    build_expr_node(rhs, crate_root),
                    build_expr_node(body, crate_root),
                ]),
            }
        }
        ExprDesc::Sequence(first, rest) => {
            let mut steps = Vec::new();
            let push_step = |e: &Expr, steps: &mut Vec<WhymlAstNode>| {
                if !matches!(&e.desc, ExprDesc::Tuple(es) if es.is_empty()) {
                    steps.push(build_expr_node(e, crate_root));
                }
            };
            push_step(first, &mut steps);
            let mut cursor = &**rest;
            while let ExprDesc::Sequence(head, tail) = &cursor.desc {
                push_step(head, &mut steps);
                cursor = tail;
            }
            push_step(cursor, &mut steps);
            WhymlAstNode {
                kind: "sequence",
                domain,
                label: format!("sequence ({} statements)", steps.len()).into_boxed_str(),
                attrs,
                span,
                children: steps.into_boxed_slice(),
            }
        }
        ExprDesc::Assign(assigns) => {
            let children: Vec<WhymlAstNode> = assigns
                .iter()
                .map(|(lhs, field, rhs)| {
                    let lhs_node = build_expr_node(lhs, crate_root);
                    let target = match field {
                        Some(f) => format!("{}.{}", lhs_node.label, format_qualid(f)),
                        None => lhs_node.label.to_string(),
                    };
                    WhymlAstNode {
                        kind: "assign",
                        domain,
                        label: format!("{target} <-").into_boxed_str(),
                        attrs: attrs.clone(),
                        span: span.clone(),
                        children: Box::new([build_expr_node(rhs, crate_root)]),
                    }
                })
                .collect();
            if children.len() == 1 {
                children.into_iter().next().unwrap()
            } else {
                WhymlAstNode {
                    kind: "assign_group",
                    domain,
                    label: "parallel assign".into(),
                    attrs,
                    span,
                    children: children.into_boxed_slice(),
                }
            }
        }
        ExprDesc::If(c, t, e) => WhymlAstNode {
            kind: "if",
            domain,
            label: "if ... then ... else".into(),
            attrs,
            span,
            children: Box::new([
                build_expr_node(c, crate_root),
                build_expr_node(t, crate_root),
                build_expr_node(e, crate_root),
            ]),
        },
        ExprDesc::While(cond, _, _, body) => WhymlAstNode {
            kind: "while",
            domain,
            label: "while ... do ... done".into(),
            attrs,
            span,
            children: Box::new([
                build_expr_node(cond, crate_root),
                build_expr_node(body, crate_root),
            ]),
        },
        ExprDesc::Raise(qid, arg) => {
            let q = format_qualid(qid);
            let label = if q == "'Return" {
                "return".to_owned()
            } else {
                format!("raise {q}")
            };
            let children = match arg {
                Some(a) => Box::new([build_expr_node(a, crate_root)]) as Box<[_]>,
                None => Box::new([]),
            };
            WhymlAstNode {
                kind: "raise",
                domain,
                label: label.into_boxed_str(),
                attrs,
                span,
                children,
            }
        }
        ExprDesc::Assert(kind, term) => {
            let kw = match kind {
                AssertionKind::Assert => "assert",
                AssertionKind::Assume => "assume",
                AssertionKind::Check => "check",
            };
            let term_node = build_term_node(term, crate_root);
            let merged_span = span.or_else(|| term_node.span.clone());
            WhymlAstNode {
                kind: "assert",
                domain,
                label: format!("{kw} {{ ... }}").into_boxed_str(),
                attrs,
                span: merged_span,
                children: Box::new([term_node]),
            }
        }
        ExprDesc::Apply(f, arg) => {
            let mut args = vec![arg.as_ref()];
            let mut cur_f = f.as_ref();
            while let ExprDesc::Apply(inner_f, inner_arg) = &cur_f.desc {
                args.push(inner_arg.as_ref());
                cur_f = inner_f.as_ref();
            }
            args.reverse();
            let head = match &cur_f.desc {
                ExprDesc::Ident(qid) => format_qualid(qid),
                _ => "call".into(),
            };
            let mut children = Vec::with_capacity(args.len() + 1);
            if !matches!(cur_f.desc, ExprDesc::Ident(..)) {
                children.push(build_expr_node(cur_f, crate_root));
            }
            children.extend(args.into_iter().map(|a| build_expr_node(a, crate_root)));
            WhymlAstNode {
                kind: "app",
                domain,
                label: head.into_boxed_str(),
                attrs,
                span,
                children: children.into_boxed_slice(),
            }
        }
        ExprDesc::Infix(a, op, b) | ExprDesc::Innfix(a, op, b) => WhymlAstNode {
            kind: "op",
            domain,
            label: decode_ident(op).into_boxed_str(),
            attrs,
            span,
            children: Box::new([
                build_expr_node(a, crate_root),
                build_expr_node(b, crate_root),
            ]),
        },
        ExprDesc::Scope(qid, inner) => {
            let mut node = build_expr_node(inner, crate_root);
            node.label = format!("{}.({})", format_qualid(qid), node.label).into_boxed_str();
            if node.span.is_none() {
                node.span = span;
            }
            node
        }
        ExprDesc::Exn(id, _, _, body) => WhymlAstNode {
            kind: "exn_scope",
            domain,
            label: format!("exception {}", decode_ident(id)).into_boxed_str(),
            attrs,
            span,
            children: Box::new([build_expr_node(body, crate_root)]),
        },
        ExprDesc::Match(scrut, reg_arms, exn_arms) => {
            let mut children = vec![build_expr_node(scrut, crate_root)];
            for (_, arm_e) in reg_arms {
                children.push(build_expr_node(arm_e, crate_root));
            }
            for (_, _, exn_e) in exn_arms {
                children.push(build_expr_node(exn_e, crate_root));
            }
            WhymlAstNode {
                kind: "match",
                domain,
                label: "match / try".into(),
                attrs,
                span,
                children: children.into_boxed_slice(),
            }
        }
        _ => WhymlAstNode {
            kind: "expr",
            domain,
            label: "expr".into(),
            attrs,
            span,
            children: Box::new([]),
        },
    }
}
