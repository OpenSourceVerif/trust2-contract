//! Projection of Charon ULLBC and LLBC [`TranslatedCrate`] ASTs into navigable stage views.

use crate::model::{
    CfgEdge, IrLocal, LlbcFunctionView, LlbcSpecView, LlbcStage, LlbcStmtNode, LlbcSwitchArm,
    LlbcTypeView, SpecCaptureView, UllbcBlockView, UllbcCfg, UllbcFunctionView,
    UllbcSpecClosureView, UllbcStage, UllbcStmtView, UllbcTermView,
};
use charon_lib::trace::{TraceLoc, TraceSpan};
use charon_lib::{
    ast::{
        Body, ContractAssertKind, FileName, FunDecl, Locals, QuantKind, Span, SpecClosure,
        SpecClosureId, TranslatedCrate,
    },
    formatter::{AstFormatter, FmtCtx, IntoFormatter},
    llbc_ast,
    pretty::FmtWithCtx,
    ullbc_ast,
};
use std::collections::BTreeMap;

/// Converts a Charon [`Span`] into a normalized [`TraceSpan`].
pub fn charon_span_to_trace(krate: &TranslatedCrate, span: Span) -> Option<TraceSpan> {
    if span.data.beg.line == 0 {
        return None;
    }
    let file = krate.files.get(span.data.file_id)?;
    let file_str = match &file.name {
        FileName::Local(path) | FileName::Virtual(path) => {
            path.to_string_lossy().replace('\\', "/")
        }
        FileName::NotReal(s) => s.clone(),
    };
    Some(TraceSpan {
        file: file_str.into_boxed_str(),
        beg: TraceLoc {
            line: span.data.beg.line as u32,
            col: span.data.beg.col as u32,
        },
        end: TraceLoc {
            line: span.data.end.line as u32,
            col: span.data.end.col as u32,
        },
    })
}

/// Formats a function signature using `fmt`.
fn format_fun_sig(krate: &TranslatedCrate, fmt: &FmtCtx<'_>, decl: &FunDecl) -> Box<str> {
    let short = krate.item_short_name(decl.def_id).to_string_with_ctx(fmt);
    let params = match &decl.body {
        Body::Unstructured(b) => format_sig_inputs(fmt, &b.locals, &decl.signature.inputs),
        Body::Structured(b) => format_sig_inputs(fmt, &b.locals, &decl.signature.inputs),
        _ => decl
            .signature
            .inputs
            .iter()
            .map(|ty| ty.to_string_with_ctx(fmt))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let ret = decl.signature.output.to_string_with_ctx(fmt);
    format!("fn {short}({params}) -> {ret}").into_boxed_str()
}

fn format_sig_inputs(fmt: &FmtCtx<'_>, locals: &Locals, inputs: &[charon_lib::ast::Ty]) -> String {
    locals
        .locals
        .iter()
        .skip(1)
        .take(locals.arg_count)
        .zip(inputs)
        .map(|(local, ty)| {
            let name = local.name.as_deref().unwrap_or("_");
            format!("{name}: {}", ty.to_string_with_ctx(fmt))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn build_locals_view(krate: &TranslatedCrate, fmt: &FmtCtx<'_>, locals: &Locals) -> Box<[IrLocal]> {
    locals
        .locals
        .iter()
        .map(|local| {
            let idx = local.index.index();
            let role = if idx == 0 {
                "return"
            } else if idx <= locals.arg_count {
                "arg"
            } else {
                "tmp"
            };
            IrLocal {
                index: idx as u32,
                name: local.name.as_deref().map(Into::into),
                role,
                ty: local.ty.to_string_with_ctx(fmt).into_boxed_str(),
                span: charon_span_to_trace(krate, local.span),
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

fn build_ullbc_cfg(krate: &TranslatedCrate, body: &ullbc_ast::ExprBody) -> UllbcCfg {
    let base_fmt = krate.into_fmt();
    let fmt = base_fmt.set_locals(&body.locals);
    let locals = build_locals_view(krate, &fmt, &body.locals);

    let blocks = body
        .body
        .iter_enumerated()
        .map(|(block_id, block)| {
            let statements = block
                .statements
                .iter()
                .enumerate()
                .map(|(idx, stmt)| {
                    let kind = match &stmt.kind {
                        ullbc_ast::StatementKind::Assign(..) => "assign",
                        ullbc_ast::StatementKind::SetDiscriminant(..) => "set_discriminant",
                        ullbc_ast::StatementKind::CopyNonOverlapping(..) => "copy_nonoverlapping",
                        ullbc_ast::StatementKind::StorageLive(..) => "storage_live",
                        ullbc_ast::StatementKind::StorageDead(..) => "storage_dead",
                        ullbc_ast::StatementKind::PlaceMention(..) => "place_mention",
                        ullbc_ast::StatementKind::Assert { .. } => "assert",
                        ullbc_ast::StatementKind::Nop => "nop",
                    };
                    UllbcStmtView {
                        index: idx as u32,
                        kind,
                        text: stmt.to_string_with_ctx(&fmt).into_boxed_str(),
                        span: charon_span_to_trace(krate, stmt.span),
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice();

            let term = &block.terminator;
            let (kind, spec_closure_id, edges) = classify_ullbc_term(&fmt, &term.kind);
            UllbcBlockView {
                id: block_id.index() as u32,
                statements,
                terminator: UllbcTermView {
                    kind,
                    text: term.to_string_with_ctx(&fmt).into_boxed_str(),
                    spec_closure_id,
                    edges,
                    span: charon_span_to_trace(krate, term.span),
                },
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();

    UllbcCfg { locals, blocks }
}

fn classify_ullbc_term(
    _fmt: &FmtCtx<'_>,
    kind: &ullbc_ast::TerminatorKind,
) -> (&'static str, Option<u32>, Box<[CfgEdge]>) {
    use ullbc_ast::{SwitchTargets, TerminatorKind};

    match kind {
        TerminatorKind::Goto { target } => (
            "goto",
            None,
            Box::new([CfgEdge {
                to_block: target.index() as u32,
                label: "goto".into(),
                kind: "normal",
            }]),
        ),
        TerminatorKind::Switch { targets, .. } => match targets {
            SwitchTargets::If(then_bb, else_bb) => (
                "switch_if",
                None,
                Box::new([
                    CfgEdge {
                        to_block: then_bb.index() as u32,
                        label: "true".into(),
                        kind: "branch",
                    },
                    CfgEdge {
                        to_block: else_bb.index() as u32,
                        label: "false".into(),
                        kind: "branch",
                    },
                ]),
            ),
            SwitchTargets::SwitchInt(_, arms, otherwise) => {
                let mut edges: Vec<CfgEdge> = arms
                    .iter()
                    .map(|(lit, bb)| CfgEdge {
                        to_block: bb.index() as u32,
                        label: lit.to_string().into_boxed_str(),
                        kind: "branch",
                    })
                    .collect();
                edges.push(CfgEdge {
                    to_block: otherwise.index() as u32,
                    label: "otherwise".into(),
                    kind: "branch",
                });
                ("switch_int", None, edges.into_boxed_slice())
            }
        },
        TerminatorKind::Call {
            target, on_unwind, ..
        } => (
            "call",
            None,
            Box::new([
                CfgEdge {
                    to_block: target.index() as u32,
                    label: "return".into(),
                    kind: "normal",
                },
                CfgEdge {
                    to_block: on_unwind.index() as u32,
                    label: "unwind".into(),
                    kind: "unwind",
                },
            ]),
        ),
        TerminatorKind::Drop {
            target, on_unwind, ..
        } => (
            "drop",
            None,
            Box::new([
                CfgEdge {
                    to_block: target.index() as u32,
                    label: "next".into(),
                    kind: "normal",
                },
                CfgEdge {
                    to_block: on_unwind.index() as u32,
                    label: "unwind".into(),
                    kind: "unwind",
                },
            ]),
        ),
        TerminatorKind::Assert {
            target, on_unwind, ..
        } => (
            "assert",
            None,
            Box::new([
                CfgEdge {
                    to_block: target.index() as u32,
                    label: "ok".into(),
                    kind: "normal",
                },
                CfgEdge {
                    to_block: on_unwind.index() as u32,
                    label: "fail".into(),
                    kind: "unwind",
                },
            ]),
        ),
        TerminatorKind::InlineAsm {
            targets, on_unwind, ..
        } => {
            let mut edges: Vec<CfgEdge> = targets
                .iter()
                .map(|bb| CfgEdge {
                    to_block: bb.index() as u32,
                    label: "asm".into(),
                    kind: "normal",
                })
                .collect();
            edges.push(CfgEdge {
                to_block: on_unwind.index() as u32,
                label: "unwind".into(),
                kind: "unwind",
            });
            ("inline_asm", None, edges.into_boxed_slice())
        }
        TerminatorKind::Abort(..) => ("abort", None, Box::new([])),
        TerminatorKind::Return => ("return", None, Box::new([])),
        TerminatorKind::UnwindResume => ("unwind_resume", None, Box::new([])),
        TerminatorKind::ContractAssert {
            kind,
            spec_closure_id,
            target,
        } => (
            match kind {
                ContractAssertKind::Assert => "contract_assert",
                ContractAssertKind::Assume => "contract_assume",
            },
            Some(spec_closure_id.index() as u32),
            Box::new([CfgEdge {
                to_block: target.index() as u32,
                label: "next".into(),
                kind: "normal",
            }]),
        ),
        TerminatorKind::Quant {
            kind,
            spec_closure_id,
            target,
            ..
        } => (
            match kind {
                QuantKind::ForAll => "forall",
                QuantKind::Exists => "exists",
            },
            Some(spec_closure_id.index() as u32),
            Box::new([CfgEdge {
                to_block: target.index() as u32,
                label: "next".into(),
                kind: "normal",
            }]),
        ),
    }
}

fn build_captures_view(
    host_fmt: &FmtCtx<'_>,
    spec_locals: &Locals,
    spec_closure: &SpecClosure,
) -> Box<[SpecCaptureView]> {
    spec_closure
        .captures
        .iter_enumerated()
        .map(|(local_id, rvalue)| {
            let spec_local_name = spec_locals
                .locals
                .get(local_id)
                .and_then(|l| l.name.as_deref())
                .map(Into::into);
            SpecCaptureView {
                spec_local: local_id.index() as u32,
                spec_local_name,
                host_rvalue: rvalue.to_string_with_ctx(host_fmt).into_boxed_str(),
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

fn collect_ullbc_nested_specs(
    krate: &TranslatedCrate,
    parent_locals: &Locals,
    body: &ullbc_ast::ExprBody,
    out: &mut Vec<UllbcSpecClosureView>,
) {
    let base_fmt = krate.into_fmt();
    let parent_fmt = base_fmt.set_locals(parent_locals);
    for block in &body.body {
        let (role, sc_id) = match &block.terminator.kind {
            ullbc_ast::TerminatorKind::ContractAssert {
                kind: ContractAssertKind::Assert,
                spec_closure_id,
                ..
            } => ("contract_assert", *spec_closure_id),
            ullbc_ast::TerminatorKind::ContractAssert {
                kind: ContractAssertKind::Assume,
                spec_closure_id,
                ..
            } => ("contract_assume", *spec_closure_id),
            ullbc_ast::TerminatorKind::Quant {
                kind: QuantKind::ForAll,
                spec_closure_id,
                ..
            } => ("forall", *spec_closure_id),
            ullbc_ast::TerminatorKind::Quant {
                kind: QuantKind::Exists,
                spec_closure_id,
                ..
            } => ("exists", *spec_closure_id),
            _ => continue,
        };
        if let Some(sc) = krate.spec_closures.get(sc_id)
            && let Some(sc_body) = sc.body.as_unstructured()
        {
            let captures = build_captures_view(&parent_fmt, &sc_body.locals, sc);
            out.push(UllbcSpecClosureView {
                id: Some(sc_id.index() as u32),
                role,
                span: charon_span_to_trace(krate, sc_body.span),
                captures,
                cfg: Some(build_ullbc_cfg(krate, sc_body)),
            });
            collect_ullbc_nested_specs(krate, &sc_body.locals, sc_body, out);
        }
    }
}

/// Builds the [`UllbcStage`] comparing initial ULLBC and final ULLBC snapshots.
pub fn build_ullbc_stage(initial: &TranslatedCrate, final_ullbc: &TranslatedCrate) -> UllbcStage {
    let init_fmt = initial.into_fmt();
    let final_fmt = final_ullbc.into_fmt();

    let mut all_ids: BTreeMap<u32, (Option<&FunDecl>, Option<&FunDecl>)> = BTreeMap::new();
    for (id, decl) in initial.fun_decls.iter_enumerated() {
        all_ids.entry(id.index() as u32).or_default().0 = Some(decl);
    }
    for (id, decl) in final_ullbc.fun_decls.iter_enumerated() {
        all_ids.entry(id.index() as u32).or_default().1 = Some(decl);
    }

    let mut functions = Vec::with_capacity(all_ids.len());
    for (fun_id, (init_decl, fin_decl)) in all_ids {
        // Skip opaque foreign library functions that have neither initial nor final bodies.
        let primary_decl = fin_decl.or(init_decl).unwrap();
        let has_any_body = init_decl.is_some_and(|d| d.body.as_unstructured().is_some())
            || fin_decl.is_some_and(|d| d.body.as_unstructured().is_some());
        if !has_any_body && !primary_decl.item_meta.is_local {
            continue;
        }

        let (krate_ref, fmt_ref) = if fin_decl.is_some() {
            (final_ullbc, &final_fmt)
        } else {
            (initial, &init_fmt)
        };
        let name = primary_decl
            .item_meta
            .name
            .to_string_with_ctx(fmt_ref)
            .into_boxed_str();
        let short_name = krate_ref
            .item_short_name(primary_decl.def_id)
            .to_string_with_ctx(fmt_ref)
            .into_boxed_str();
        let signature = format_fun_sig(krate_ref, fmt_ref, primary_decl);
        let span = charon_span_to_trace(krate_ref, primary_decl.item_meta.span);

        let initial_cfg = init_decl
            .and_then(|d| d.body.as_unstructured())
            .map(|b| build_ullbc_cfg(initial, b));
        let final_cfg = fin_decl
            .and_then(|d| d.body.as_unstructured())
            .map(|b| build_ullbc_cfg(final_ullbc, b));

        let mut specs = Vec::new();
        if let Some(fdecl) = fin_decl
            && let Some(host_body) = fdecl.body.as_unstructured()
        {
            let host_fmt = final_fmt.set_locals(&host_body.locals);
            for pre in &fdecl.specs.preconditions {
                if let Some(sb) = pre.body.as_unstructured() {
                    specs.push(UllbcSpecClosureView {
                        id: None,
                        role: "precondition",
                        span: charon_span_to_trace(final_ullbc, sb.span),
                        captures: build_captures_view(&host_fmt, &sb.locals, pre),
                        cfg: Some(build_ullbc_cfg(final_ullbc, sb)),
                    });
                    collect_ullbc_nested_specs(final_ullbc, &sb.locals, sb, &mut specs);
                }
            }
            for post in &fdecl.specs.postconditions {
                if let Some(sb) = post.body.as_unstructured() {
                    specs.push(UllbcSpecClosureView {
                        id: None,
                        role: "postcondition",
                        span: charon_span_to_trace(final_ullbc, sb.span),
                        captures: build_captures_view(&host_fmt, &sb.locals, post),
                        cfg: Some(build_ullbc_cfg(final_ullbc, sb)),
                    });
                    collect_ullbc_nested_specs(final_ullbc, &sb.locals, sb, &mut specs);
                }
            }
            collect_ullbc_nested_specs(final_ullbc, &host_body.locals, host_body, &mut specs);
        }

        functions.push(UllbcFunctionView {
            fun_id,
            name,
            short_name,
            signature,
            absorbed_spec_closure: init_decl.is_some() && fin_decl.is_none(),
            span,
            initial_cfg,
            final_cfg,
            specs: specs.into_boxed_slice(),
        });
    }

    UllbcStage {
        crate_name: final_ullbc.crate_name.clone().into_boxed_str(),
        functions: functions.into_boxed_slice(),
        final_pretty_text: format!("{final_ullbc}").into_boxed_str(),
    }
}

fn build_llbc_stmts(
    krate: &TranslatedCrate,
    fmt: &FmtCtx<'_>,
    block: &llbc_ast::Block,
) -> Box<[LlbcStmtNode]> {
    block
        .statements
        .iter()
        .map(|stmt| build_llbc_stmt(krate, fmt, stmt))
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

fn build_llbc_stmt(
    krate: &TranslatedCrate,
    fmt: &FmtCtx<'_>,
    stmt: &llbc_ast::Statement,
) -> LlbcStmtNode {
    use llbc_ast::{StatementKind, Switch};

    let span = charon_span_to_trace(krate, stmt.span);
    match &stmt.kind {
        StatementKind::Switch(Switch::If(cond, then_b, else_b)) => LlbcStmtNode::If {
            cond: cond.to_string_with_ctx(fmt).into_boxed_str(),
            then_body: build_llbc_stmts(krate, fmt, then_b),
            else_body: build_llbc_stmts(krate, fmt, else_b),
            span,
        },
        StatementKind::Switch(Switch::SwitchInt(scrut, _, arms, otherwise)) => {
            let mut arm_views: Vec<LlbcSwitchArm> = arms
                .iter()
                .map(|(vals, b)| LlbcSwitchArm {
                    label: vals
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" | ")
                        .into_boxed_str(),
                    body: build_llbc_stmts(krate, fmt, b),
                })
                .collect();
            arm_views.push(LlbcSwitchArm {
                label: "_".into(),
                body: build_llbc_stmts(krate, fmt, otherwise),
            });
            LlbcStmtNode::Switch {
                scrutinee: scrut.to_string_with_ctx(fmt).into_boxed_str(),
                arms: arm_views.into_boxed_slice(),
                span,
            }
        }
        StatementKind::Switch(Switch::Match(scrut, arms, otherwise)) => {
            let mut arm_views: Vec<LlbcSwitchArm> = arms
                .iter()
                .map(|(variants, b)| LlbcSwitchArm {
                    label: variants
                        .iter()
                        .map(|v| format!("variant#{}", v.index()))
                        .collect::<Vec<_>>()
                        .join(" | ")
                        .into_boxed_str(),
                    body: build_llbc_stmts(krate, fmt, b),
                })
                .collect();
            if let Some(other_b) = otherwise {
                arm_views.push(LlbcSwitchArm {
                    label: "_".into(),
                    body: build_llbc_stmts(krate, fmt, other_b),
                });
            }
            LlbcStmtNode::Switch {
                scrutinee: scrut.to_string_with_ctx(fmt).into_boxed_str(),
                arms: arm_views.into_boxed_slice(),
                span,
            }
        }
        StatementKind::Loop(body) => LlbcStmtNode::Loop {
            body: build_llbc_stmts(krate, fmt, body),
            span,
        },
        StatementKind::ContractAssert {
            kind,
            spec_closure_id,
        } => LlbcStmtNode::SpecOp {
            op: match kind {
                ContractAssertKind::Assert => "contract_assert",
                ContractAssertKind::Assume => "contract_assume",
            },
            text: stmt.to_string_with_ctx(fmt).into_boxed_str(),
            spec_closure_id: spec_closure_id.index() as u32,
            span,
        },
        StatementKind::Quant {
            kind,
            spec_closure_id,
            ..
        } => LlbcStmtNode::SpecOp {
            op: match kind {
                QuantKind::ForAll => "forall",
                QuantKind::Exists => "exists",
            },
            text: stmt.to_string_with_ctx(fmt).into_boxed_str(),
            spec_closure_id: spec_closure_id.index() as u32,
            span,
        },
        other => {
            let op = match other {
                StatementKind::Assign(..) => "assign",
                StatementKind::SetDiscriminant(..) => "set_discriminant",
                StatementKind::CopyNonOverlapping(..) => "copy_nonoverlapping",
                StatementKind::StorageLive(..) | StatementKind::StorageDead(..) => "storage",
                StatementKind::PlaceMention(..) => "place_mention",
                StatementKind::Drop { .. } => "drop",
                StatementKind::Assert { .. } => "assert",
                StatementKind::InlineAsm { .. } => "inline_asm",
                StatementKind::Call { .. } => "call",
                StatementKind::Abort(..) => "abort",
                StatementKind::Return => "return",
                StatementKind::UnwindResume => "unwind_resume",
                StatementKind::Break(..) => "break",
                StatementKind::Continue(..) => "continue",
                StatementKind::Nop => "nop",
                StatementKind::Error(..) => "error",
                StatementKind::Switch(..)
                | StatementKind::Loop(..)
                | StatementKind::ContractAssert { .. }
                | StatementKind::Quant { .. } => unreachable!(),
            };
            LlbcStmtNode::Leaf {
                op,
                text: stmt.to_string_with_ctx(fmt).into_boxed_str(),
                span,
            }
        }
    }
}

fn collect_llbc_nested_specs(
    krate: &TranslatedCrate,
    parent_locals: &Locals,
    block: &llbc_ast::Block,
    out: &mut Vec<LlbcSpecView>,
) {
    let base_fmt = krate.into_fmt();
    let parent_fmt = base_fmt.set_locals(parent_locals);

    fn walk_block(
        krate: &TranslatedCrate,
        parent_fmt: &FmtCtx<'_>,
        block: &llbc_ast::Block,
        out: &mut Vec<LlbcSpecView>,
    ) {
        for stmt in &block.statements {
            match &stmt.kind {
                llbc_ast::StatementKind::Switch(llbc_ast::Switch::If(_, b1, b2)) => {
                    walk_block(krate, parent_fmt, b1, out);
                    walk_block(krate, parent_fmt, b2, out);
                }
                llbc_ast::StatementKind::Switch(llbc_ast::Switch::SwitchInt(_, _, arms, other)) => {
                    for (_, b) in arms {
                        walk_block(krate, parent_fmt, b, out);
                    }
                    walk_block(krate, parent_fmt, other, out);
                }
                llbc_ast::StatementKind::Switch(llbc_ast::Switch::Match(_, arms, other)) => {
                    for (_, b) in arms {
                        walk_block(krate, parent_fmt, b, out);
                    }
                    if let Some(b) = other {
                        walk_block(krate, parent_fmt, b, out);
                    }
                }
                llbc_ast::StatementKind::Loop(b) => {
                    walk_block(krate, parent_fmt, b, out);
                }
                llbc_ast::StatementKind::ContractAssert {
                    kind,
                    spec_closure_id,
                } => {
                    let role = match kind {
                        ContractAssertKind::Assert => "contract_assert",
                        ContractAssertKind::Assume => "contract_assume",
                    };
                    push_llbc_spec_closure(krate, parent_fmt, *spec_closure_id, role, out);
                }
                llbc_ast::StatementKind::Quant {
                    kind,
                    spec_closure_id,
                    ..
                } => {
                    let role = match kind {
                        QuantKind::ForAll => "forall",
                        QuantKind::Exists => "exists",
                    };
                    push_llbc_spec_closure(krate, parent_fmt, *spec_closure_id, role, out);
                }
                _ => {}
            }
        }
    }

    walk_block(krate, &parent_fmt, block, out);
}

fn push_llbc_spec_closure(
    krate: &TranslatedCrate,
    parent_fmt: &FmtCtx<'_>,
    sc_id: SpecClosureId,
    role: &'static str,
    out: &mut Vec<LlbcSpecView>,
) {
    let Some(sc) = krate.spec_closures.get(sc_id) else {
        return;
    };
    let Some(sb) = sc.body.as_structured() else {
        return;
    };
    let base_fmt = krate.into_fmt();
    let sb_fmt = base_fmt.set_locals(&sb.locals);
    out.push(LlbcSpecView {
        id: Some(sc_id.index() as u32),
        role,
        span: charon_span_to_trace(krate, sb.span),
        captures: build_captures_view(parent_fmt, &sb.locals, sc),
        locals: build_locals_view(krate, &sb_fmt, &sb.locals),
        body: build_llbc_stmts(krate, &sb_fmt, &sb.body),
    });
    collect_llbc_nested_specs(krate, &sb.locals, &sb.body, out);
}

/// Builds the structured [`LlbcStage`] from Charon's final `TranslatedCrate`.
pub fn build_llbc_stage(krate: &TranslatedCrate) -> LlbcStage {
    let fmt = krate.into_fmt();

    let types = krate
        .type_decls
        .iter_enumerated()
        .filter(|(_, td)| td.item_meta.is_local)
        .map(|(type_id, td)| {
            let invariants = td
                .specs
                .invariants
                .iter()
                .filter_map(|&spec_body_id| {
                    let sb = krate.spec_bodies.get(spec_body_id)?.as_structured()?;
                    let sb_fmt = fmt.set_locals(&sb.locals);
                    Some(LlbcSpecView {
                        id: Some(spec_body_id.index() as u32),
                        role: "invariant",
                        span: charon_span_to_trace(krate, sb.span),
                        captures: Box::new([]),
                        locals: build_locals_view(krate, &sb_fmt, &sb.locals),
                        body: build_llbc_stmts(krate, &sb_fmt, &sb.body),
                    })
                })
                .collect::<Vec<_>>()
                .into_boxed_slice();
            LlbcTypeView {
                type_id: type_id.index() as u32,
                name: krate
                    .item_short_name(type_id)
                    .to_string_with_ctx(&fmt)
                    .into_boxed_str(),
                pretty: td.to_string_with_ctx(&fmt).into_boxed_str(),
                span: charon_span_to_trace(krate, td.item_meta.span),
                invariants,
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();

    let functions = krate
        .fun_decls
        .iter_enumerated()
        .filter(|(_, fd)| fd.item_meta.is_local || fd.body.as_structured().is_some())
        .map(|(fun_id, fd)| {
            let name = fd.item_meta.name.to_string_with_ctx(&fmt).into_boxed_str();
            let short_name = krate
                .item_short_name(fun_id)
                .to_string_with_ctx(&fmt)
                .into_boxed_str();
            let signature = format_fun_sig(krate, &fmt, fd);
            let span = charon_span_to_trace(krate, fd.item_meta.span);

            let (locals, body, specs) = match fd.body.as_structured() {
                Some(b) => {
                    let local_fmt = fmt.set_locals(&b.locals);
                    let mut specs = Vec::new();
                    for pre in &fd.specs.preconditions {
                        if let Some(sb) = pre.body.as_structured() {
                            let sb_fmt = fmt.set_locals(&sb.locals);
                            specs.push(LlbcSpecView {
                                id: None,
                                role: "precondition",
                                span: charon_span_to_trace(krate, sb.span),
                                captures: build_captures_view(&local_fmt, &sb.locals, pre),
                                locals: build_locals_view(krate, &sb_fmt, &sb.locals),
                                body: build_llbc_stmts(krate, &sb_fmt, &sb.body),
                            });
                            collect_llbc_nested_specs(krate, &sb.locals, &sb.body, &mut specs);
                        }
                    }
                    for post in &fd.specs.postconditions {
                        if let Some(sb) = post.body.as_structured() {
                            let sb_fmt = fmt.set_locals(&sb.locals);
                            specs.push(LlbcSpecView {
                                id: None,
                                role: "postcondition",
                                span: charon_span_to_trace(krate, sb.span),
                                captures: build_captures_view(&local_fmt, &sb.locals, post),
                                locals: build_locals_view(krate, &sb_fmt, &sb.locals),
                                body: build_llbc_stmts(krate, &sb_fmt, &sb.body),
                            });
                            collect_llbc_nested_specs(krate, &sb.locals, &sb.body, &mut specs);
                        }
                    }
                    collect_llbc_nested_specs(krate, &b.locals, &b.body, &mut specs);
                    (
                        build_locals_view(krate, &local_fmt, &b.locals),
                        build_llbc_stmts(krate, &local_fmt, &b.body),
                        specs.into_boxed_slice(),
                    )
                }
                None => (Box::default(), Box::default(), Box::default()),
            };

            LlbcFunctionView {
                fun_id: fun_id.index() as u32,
                name,
                short_name,
                signature,
                span,
                locals,
                body,
                specs,
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();

    LlbcStage {
        crate_name: krate.crate_name.clone().into_boxed_str(),
        types,
        functions,
        pretty_text: format!("{krate}").into_boxed_str(),
    }
}
