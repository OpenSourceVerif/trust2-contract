//! Workaround for an upstream infinite recursion bug in `why3-ptree 0.3.0`'s `mlw_printer`.
//!
//! Upstream `why3_ptree::mlw_printer` defines local `fn expr_closed` / `fn term_closed` inside its
//! `ExprDesc::Attr` and `TermDesc::Attr` arms that shadow the outer helper and recurse onto
//! themselves unconditionally for any non-`Attr` child.
//!
//! To keep `MlwFile` canonical (`ExprDesc::Attr` / `TermDesc::Attr`) while still printing valid
//! `[#"file" bl bc el ec]` and `[@expl:...]` annotations for Why3, we temporarily lower contiguous
//! `Attr` chains into `Scope(Qualid("Trust2Attr__N__"), inner)` (which `mlw_printer` always prints
//! as `Trust2Attr__N__.<closed_inner>`) and substitute the formatted attribute prefix back in.

use bumpalo::Bump;
use ocaml_format::{Doc, FormattingOptions};
use why3_ptree::{
    loc, mlw_printer,
    ptree::{
        Attr, Decl, Expr, ExprDesc, Fundef, Ident, LogicDecl, MlwFile, Post, Qualid, Spec, Term,
        TermDesc, TypeDecl, TypeDef,
    },
};

/// Formats `whyml_file` into valid WhyML text, preserving all `Attr::Pos` and `Attr::Str` nodes.
pub(super) fn format_mlw_with_attrs(whyml_file: &MlwFile) -> String {
    let mut markers: Vec<String> = Vec::new();
    let lowered = lower_mlw_file(whyml_file, &mut markers);

    let arena = Bump::new();
    let mut doc = Doc::new();
    mlw_printer::pp_mlw_file(None, &mut doc, &arena, &lowered);
    let rendered = doc.display(&FormattingOptions::default()).to_string();

    if markers.is_empty() {
        return rendered;
    }

    let mut out = String::with_capacity(rendered.len() + markers.len() * 32);
    let mut rest = rendered.as_str();
    const PREFIX: &str = "Trust2Attr__";
    while let Some(pos) = rest.find(PREFIX) {
        out.push_str(&rest[..pos]);
        let after_prefix = &rest[pos + PREFIX.len()..];
        if let Some(end_marker) = after_prefix.find("__.")
            && let Ok(idx) = after_prefix[..end_marker].parse::<usize>()
            && let Some(attr_text) = markers.get(idx)
        {
            out.push_str(attr_text);
            rest = &after_prefix[end_marker + 3..];
            continue;
        }
        out.push_str(PREFIX);
        rest = after_prefix;
    }
    out.push_str(rest);
    out
}

/// Formats a slice of WhyML [`Attr`]s into concrete Why3 surface syntax (`[#...] [@...] `).
fn format_attrs(attrs: &[Attr]) -> String {
    let mut buf = String::new();
    for attr in attrs {
        match attr {
            Attr::Str(s) => {
                buf.push_str("[@");
                buf.push_str(&s.0);
                buf.push_str("] ");
            }
            Attr::Pos(pos) => {
                let (file, bl, bc, el, ec) = loc::get(*pos);
                let escaped = file.replace('\\', "\\\\").replace('"', "\\\"");
                buf.push_str(&format!("[#\"{escaped}\" {bl} {bc} {el} {ec}] "));
            }
        }
    }
    buf
}

/// Allocates a unique `Qualid` placeholder (`Trust2Attr__N__`) for `attrs`.
fn make_marker_qualid(attrs: &[Attr], markers: &mut Vec<String>) -> Qualid {
    let idx = markers.len();
    markers.push(format_attrs(attrs));
    Qualid(Box::new([Ident {
        str: format!("Trust2Attr__{idx}__").into_boxed_str(),
        ats: Box::new([]),
        loc: loc::Position::default(),
    }]))
}

fn lower_mlw_file(file: &MlwFile, markers: &mut Vec<String>) -> MlwFile {
    match file {
        MlwFile::Decls(decls) => MlwFile::Decls(
            decls
                .iter()
                .map(|d| lower_decl(d, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        MlwFile::Modules(mods) => MlwFile::Modules(
            mods.iter()
                .map(|(id, decls)| {
                    (
                        id.clone(),
                        decls
                            .iter()
                            .map(|d| lower_decl(d, markers))
                            .collect::<Vec<_>>()
                            .into_boxed_slice(),
                    )
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
    }
}

fn lower_decl(decl: &Decl, markers: &mut Vec<String>) -> Decl {
    match decl {
        Decl::Type(tds) => Decl::Type(
            tds.iter()
                .map(|td| TypeDecl {
                    inv: td
                        .inv
                        .iter()
                        .map(|t| lower_term(t, markers))
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                    wit: td.wit.as_ref().map(|e| lower_expr(e, markers)),
                    def: match &td.def {
                        TypeDef::Range(..)
                        | TypeDef::Float(..)
                        | TypeDef::Alias(..)
                        | TypeDef::Algebraic(..)
                        | TypeDef::Record(..) => td.def.clone(),
                    },
                    ..td.clone()
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        Decl::Logic(lds) => Decl::Logic(
            lds.iter()
                .map(|ld| LogicDecl {
                    def: ld.def.as_ref().map(|t| lower_term(t, markers)),
                    ..ld.clone()
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        Decl::Prop(kind, id, t) => Decl::Prop(*kind, id.clone(), lower_term(t, markers)),
        Decl::Let(id, ghost, kind, e) => {
            Decl::Let(id.clone(), *ghost, *kind, Box::new(lower_expr(e, markers)))
        }
        Decl::Rec(fds) => Decl::Rec(
            fds.iter()
                .map(|fd| {
                    Fundef(
                        fd.0.clone(),
                        fd.1,
                        fd.2,
                        fd.3.clone(),
                        fd.4.clone(),
                        fd.5.clone(),
                        fd.6.clone(),
                        lower_spec(&fd.7, markers),
                        lower_expr(&fd.8, markers),
                    )
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        _ => decl.clone(),
    }
}

fn lower_spec(spec: &Spec, markers: &mut Vec<String>) -> Spec {
    Spec {
        pre: spec
            .pre
            .iter()
            .map(|t| lower_term(t, markers))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        post: spec
            .post
            .iter()
            .map(|Post(loc, cases)| {
                Post(
                    *loc,
                    cases
                        .iter()
                        .map(|(pat, t)| (pat.clone(), lower_term(t, markers)))
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                )
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        writes: spec
            .writes
            .iter()
            .map(|t| lower_term(t, markers))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        variant: spec
            .variant
            .iter()
            .map(|(t, q)| (lower_term(t, markers), q.clone()))
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        ..spec.clone()
    }
}

fn lower_term(term: &Term, markers: &mut Vec<String>) -> Term {
    let mut attrs = Vec::new();
    let mut cur = term;
    while let TermDesc::Attr(att, inner) = &cur.desc {
        attrs.push(att.clone());
        cur = inner;
    }
    let desc = match &cur.desc {
        TermDesc::True
        | TermDesc::False
        | TermDesc::Const(..)
        | TermDesc::Ident(..)
        | TermDesc::Asref(..) => cur.desc.clone(),
        TermDesc::Idapp(qid, args) => TermDesc::Idapp(
            qid.clone(),
            args.iter()
                .map(|a| lower_term(a, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TermDesc::Apply(a, b) => TermDesc::Apply(
            Box::new(lower_term(a, markers)),
            Box::new(lower_term(b, markers)),
        ),
        TermDesc::Infix(a, op, b) => TermDesc::Infix(
            Box::new(lower_term(a, markers)),
            op.clone(),
            Box::new(lower_term(b, markers)),
        ),
        TermDesc::Innfix(a, op, b) => TermDesc::Innfix(
            Box::new(lower_term(a, markers)),
            op.clone(),
            Box::new(lower_term(b, markers)),
        ),
        TermDesc::Binop(a, op, b) => TermDesc::Binop(
            Box::new(lower_term(a, markers)),
            *op,
            Box::new(lower_term(b, markers)),
        ),
        TermDesc::Binnop(a, op, b) => TermDesc::Binnop(
            Box::new(lower_term(a, markers)),
            *op,
            Box::new(lower_term(b, markers)),
        ),
        TermDesc::Not(a) => TermDesc::Not(Box::new(lower_term(a, markers))),
        TermDesc::If(c, t, e) => TermDesc::If(
            Box::new(lower_term(c, markers)),
            Box::new(lower_term(t, markers)),
            Box::new(lower_term(e, markers)),
        ),
        TermDesc::Quant(q, binders, triggers, body) => TermDesc::Quant(
            *q,
            binders.clone(),
            triggers
                .iter()
                .map(|tr| {
                    tr.iter()
                        .map(|t| lower_term(t, markers))
                        .collect::<Vec<_>>()
                        .into_boxed_slice()
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            Box::new(lower_term(body, markers)),
        ),
        TermDesc::Eps(id, ty, body) => {
            TermDesc::Eps(id.clone(), ty.clone(), Box::new(lower_term(body, markers)))
        }
        TermDesc::Attr(..) => unreachable!(),
        TermDesc::Let(id, rhs, body) => TermDesc::Let(
            id.clone(),
            Box::new(lower_term(rhs, markers)),
            Box::new(lower_term(body, markers)),
        ),
        TermDesc::Case(scrut, arms) => TermDesc::Case(
            Box::new(lower_term(scrut, markers)),
            arms.iter()
                .map(|(p, t)| (p.clone(), lower_term(t, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TermDesc::Cast(t, ty) => TermDesc::Cast(Box::new(lower_term(t, markers)), ty.clone()),
        TermDesc::Tuple(ts) => TermDesc::Tuple(
            ts.iter()
                .map(|t| lower_term(t, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TermDesc::Record(fs) => TermDesc::Record(
            fs.iter()
                .map(|(q, t)| (q.clone(), lower_term(t, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TermDesc::Update(base, fs) => TermDesc::Update(
            Box::new(lower_term(base, markers)),
            fs.iter()
                .map(|(q, t)| (q.clone(), lower_term(t, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        TermDesc::Scope(q, body) => TermDesc::Scope(q.clone(), Box::new(lower_term(body, markers))),
        TermDesc::At(t, lbl) => TermDesc::At(Box::new(lower_term(t, markers)), lbl.clone()),
    };
    let inner = Term { loc: cur.loc, desc };
    if attrs.is_empty() {
        inner
    } else {
        let qid = make_marker_qualid(&attrs, markers);
        Term {
            loc: term.loc,
            desc: TermDesc::Scope(qid, Box::new(inner)),
        }
    }
}

fn lower_expr(expr: &Expr, markers: &mut Vec<String>) -> Expr {
    let mut attrs = Vec::new();
    let mut cur = expr;
    while let ExprDesc::Attr(att, inner) = &cur.desc {
        attrs.push(att.clone());
        cur = inner;
    }
    let desc = match &cur.desc {
        ExprDesc::Ref
        | ExprDesc::True
        | ExprDesc::False
        | ExprDesc::Const(..)
        | ExprDesc::Ident(..)
        | ExprDesc::Asref(..)
        | ExprDesc::Idpur(..)
        | ExprDesc::Absurd => cur.desc.clone(),
        ExprDesc::Idapp(qid, args) => ExprDesc::Idapp(
            qid.clone(),
            args.iter()
                .map(|e| lower_expr(e, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        ExprDesc::Apply(a, b) => ExprDesc::Apply(
            Box::new(lower_expr(a, markers)),
            Box::new(lower_expr(b, markers)),
        ),
        ExprDesc::Infix(a, op, b) => ExprDesc::Infix(
            Box::new(lower_expr(a, markers)),
            op.clone(),
            Box::new(lower_expr(b, markers)),
        ),
        ExprDesc::Innfix(a, op, b) => ExprDesc::Innfix(
            Box::new(lower_expr(a, markers)),
            op.clone(),
            Box::new(lower_expr(b, markers)),
        ),
        ExprDesc::Let(id, ghost, kind, rhs, body) => ExprDesc::Let(
            id.clone(),
            *ghost,
            *kind,
            Box::new(lower_expr(rhs, markers)),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::Rec(fds, body) => ExprDesc::Rec(
            fds.iter()
                .map(|fd| {
                    Fundef(
                        fd.0.clone(),
                        fd.1,
                        fd.2,
                        fd.3.clone(),
                        fd.4.clone(),
                        fd.5.clone(),
                        fd.6.clone(),
                        lower_spec(&fd.7, markers),
                        lower_expr(&fd.8, markers),
                    )
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::Fun(params, ret, pat, mask, spec, body) => ExprDesc::Fun(
            params.clone(),
            ret.clone(),
            pat.clone(),
            mask.clone(),
            lower_spec(spec, markers),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::Any(params, kind, ret, pat, mask, spec) => ExprDesc::Any(
            params.clone(),
            *kind,
            ret.clone(),
            pat.clone(),
            mask.clone(),
            lower_spec(spec, markers),
        ),
        ExprDesc::Tuple(es) => ExprDesc::Tuple(
            es.iter()
                .map(|e| lower_expr(e, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        ExprDesc::Record(fs) => ExprDesc::Record(
            fs.iter()
                .map(|(q, e)| (q.clone(), lower_expr(e, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        ExprDesc::Update(base, fs) => ExprDesc::Update(
            Box::new(lower_expr(base, markers)),
            fs.iter()
                .map(|(q, e)| (q.clone(), lower_expr(e, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        ExprDesc::Assign(assigns) => ExprDesc::Assign(
            assigns
                .iter()
                .map(|(lhs, q, rhs)| {
                    (
                        lower_expr(lhs, markers),
                        q.clone(),
                        lower_expr(rhs, markers),
                    )
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        ExprDesc::Sequence(a, b) => ExprDesc::Sequence(
            Box::new(lower_expr(a, markers)),
            Box::new(lower_expr(b, markers)),
        ),
        ExprDesc::If(c, t, e) => ExprDesc::If(
            Box::new(lower_expr(c, markers)),
            Box::new(lower_expr(t, markers)),
            Box::new(lower_expr(e, markers)),
        ),
        ExprDesc::While(cond, invs, vars, body) => ExprDesc::While(
            Box::new(lower_expr(cond, markers)),
            invs.iter()
                .map(|t| lower_term(t, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            vars.iter()
                .map(|(t, q)| (lower_term(t, markers), q.clone()))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::And(a, b) => ExprDesc::And(
            Box::new(lower_expr(a, markers)),
            Box::new(lower_expr(b, markers)),
        ),
        ExprDesc::Or(a, b) => ExprDesc::Or(
            Box::new(lower_expr(a, markers)),
            Box::new(lower_expr(b, markers)),
        ),
        ExprDesc::Not(a) => ExprDesc::Not(Box::new(lower_expr(a, markers))),
        ExprDesc::Match(scrut, reg_arms, exn_arms) => ExprDesc::Match(
            Box::new(lower_expr(scrut, markers)),
            reg_arms
                .iter()
                .map(|(p, e)| (p.clone(), lower_expr(e, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            exn_arms
                .iter()
                .map(|(q, p, e)| (q.clone(), p.clone(), lower_expr(e, markers)))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ),
        ExprDesc::Pure(t) => ExprDesc::Pure(lower_term(t, markers)),
        ExprDesc::Exn(id, ty, mask, body) => ExprDesc::Exn(
            id.clone(),
            ty.clone(),
            mask.clone(),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::Optexn(id, mask, body) => ExprDesc::Optexn(
            id.clone(),
            mask.clone(),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::Raise(q, arg) => ExprDesc::Raise(
            q.clone(),
            arg.as_ref().map(|e| Box::new(lower_expr(e, markers))),
        ),
        ExprDesc::For(id, start, dir, end, invs, body) => ExprDesc::For(
            id.clone(),
            Box::new(lower_expr(start, markers)),
            *dir,
            Box::new(lower_expr(end, markers)),
            invs.iter()
                .map(|t| lower_term(t, markers))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            Box::new(lower_expr(body, markers)),
        ),
        ExprDesc::Assert(kind, t) => ExprDesc::Assert(*kind, lower_term(t, markers)),
        ExprDesc::Scope(q, body) => ExprDesc::Scope(q.clone(), Box::new(lower_expr(body, markers))),
        ExprDesc::Label(id, body) => {
            ExprDesc::Label(id.clone(), Box::new(lower_expr(body, markers)))
        }
        ExprDesc::Cast(e, ty) => ExprDesc::Cast(Box::new(lower_expr(e, markers)), ty.clone()),
        ExprDesc::Ghost(e) => ExprDesc::Ghost(Box::new(lower_expr(e, markers))),
        ExprDesc::Attr(..) => unreachable!(),
    };
    let inner = Expr { loc: cur.loc, desc };
    if attrs.is_empty() {
        inner
    } else {
        let qid = make_marker_qualid(&attrs, markers);
        Expr {
            loc: expr.loc,
            desc: ExprDesc::Scope(qid, Box::new(inner)),
        }
    }
}
