//! Differential-test entry point. Try every local ULLBC function before structuring.
#![feature(rustc_private)]
use charon_driver::CharonFailure;
use charon_lib::{
    ast::{Body, BodyBorrowckInfo, ConstantExprKind, Literal, Operand, Rvalue},
    formatter::{AstFormatter, IntoFormatter},
    options::CliOpts,
    pretty::FmtWithCtx,
    transform::{TransformCtx, finish_transformation_passes, run_ullbc_passes},
    ullbc_ast as u,
};
use serde_json::json;
use std::{env, fs, path::PathBuf};

/// Enumerate literal slots in the retained operations independently of their borrowck records.
fn literal_sites(body: &u::ExprBody, info: &BodyBorrowckInfo) -> Vec<(Option<(usize, usize)>, Option<usize>)> {
    let mut sites = Vec::new();
    for point in &info.points {
        let block = &body.body[point.location.block];
        let index = point.location.statement_index;
        let mut observe = |argument, operand: &Operand| {
            if let Operand::Const(value) = operand
                && matches!(value.kind, ConstantExprKind::Literal(Literal::Str(_) | Literal::ByteStr(_)))
            {
                sites.push((point.mir_origin, argument));
            }
        };
        if let Some(statement) = block.statements.get(index) {
            if let u::StatementKind::Assign(_, Rvalue::Use(operand, _)) = &statement.kind {
                observe(None, operand);
            }
        } else if index == block.statements.len()
            && let u::TerminatorKind::Call { call, .. } = &block.terminator.kind
        {
            for (argument, operand) in call.args.iter().enumerate() {
                observe(Some(argument), operand);
            }
        }
    }
    sites
}

fn audit(options: &CliOpts, ctx: &mut TransformCtx) -> Result<(), CharonFailure> {
    run_ullbc_passes(options, ctx);
    let errors = ctx.errors.borrow().error_count;
    if errors != 0 {
        return Err(CharonFailure::CharonError(errors));
    }
    let output = PathBuf::from(
        env::var_os("ULLBC_PCG_OUTPUT")
            .ok_or_else(|| CharonFailure::Analysis("missing audit output directory".into()))?,
    );
    let settings = ullbc_pcg::SolverSettings::from_environment().map_err(CharonFailure::Analysis)?;
    let krate = &ctx.translated;
    let mut functions = Vec::new();
    for f in krate.fun_decls.iter().filter(|f| f.item_meta.is_local) {
        let name = f.item_meta.name.to_string_with_ctx(&krate.into_fmt());
        let span = f.item_meta.span.data;
        let mut entry = json!({"name": name, "id": f.def_id, "line": span.beg.line,
            "span": [span.beg.line, span.beg.col, span.end.line, span.end.col],
            "global_initializer": f.is_global_initializer.is_some()});
        if let Body::Unstructured(body) = &f.body {
            match ullbc_pcg::analyze_function_with_settings(krate, f, settings) {
                Ok(result) => {
                    ullbc_pcg::export::write_analysis(
                        krate,
                        &result,
                        &output.join(f.def_id.to_string()),
                    )
                    .map_err(|e| CharonFailure::Analysis(e.to_string()))?;
                    entry["points"] = json!(result.analysis.points.len());
                }
                Err(error) => {
                    entry["error"] = json!(error.to_string());
                    if let Some(location) = error.downcast_ref::<ullbc_pcg::AnalysisError>()
                        .and_then(|error| error.location)
                        && let Some(block) = body.body.get(location.block)
                    {
                        let krate_fmt = krate.into_fmt();
                        let fmt = krate_fmt.set_locals(&body.locals);
                        let index = location.statement_index;
                        if let Some(statement) = block.statements.get(index) {
                            entry["failing_operation"] = json!(statement.to_string_with_ctx(&fmt));
                        } else if index == block.statements.len() {
                            entry["failing_operation"] =
                                json!(block.terminator.to_string_with_ctx(&fmt));
                        }
                    }
                }
            }
            if let Some(info) = krate.borrowck.as_ref()
                .and_then(|data| data.bodies.iter().find(|i| i.function_id == f.def_id))
                && (entry.get("points").is_some() || info.polonius.is_some())
            {
                let mut sidecar = json!({"points": info.points, "mir_locals": info.mir_locals, "body_fingerprint": info.body_fingerprint});
                let headers: Vec<_> = info.empty_false_unwinds.iter().filter(|h| h.folded_into.is_some()).collect();
                if !headers.is_empty() {
                    sidecar["folded_loop_headers"] = json!(headers);
                }
                sidecar["literal_sites"] = json!(literal_sites(body, info));
                if !info.string_operands.is_empty() {
                    sidecar["string_operands"] = json!(info.string_operands);
                }
                if !info.edge_checkpoints.is_empty() {
                    sidecar["edge_checkpoints"] = json!(info.edge_checkpoints);
                }
                if !info.mir_nll_live_locals.is_empty() {
                    sidecar["mir_nll_live_locals"] = json!(info.mir_nll_live_locals);
                }
                if !info.mir_allocated_local_order.is_empty() {
                    sidecar["mir_allocated_local_order"] = json!(info.mir_allocated_local_order);
                }
                if !info.mir_capture_uses.is_empty() {
                    sidecar["mir_capture_uses"] = json!(info.mir_capture_uses);
                }
                if !info.promoted_constants.is_empty() {
                    sidecar["promoted_constants"] = json!(info.promoted_constants);
                }
                if !info.static_constants.is_empty() {
                    sidecar["static_constants"] = json!(info.static_constants);
                }
                if let Some(polonius) = &info.polonius {
                    sidecar["polonius"] = json!(polonius);
                    sidecar["unsupported"] = json!(info.unsupported);
                }
                let directory = output.join(f.def_id.to_string());
                fs::create_dir_all(&directory).map_err(|e| CharonFailure::Analysis(e.to_string()))?;
                fs::write(directory.join("program-points.json"), serde_json::to_vec(&sidecar).unwrap())
                    .map_err(|e| CharonFailure::Analysis(e.to_string()))?;
            }
        } else {
            entry["error"] = json!("no ULLBC body");
        }
        functions.push(entry);
    }
    fs::write(
        output.join("functions.json"),
        serde_json::to_vec(&functions).unwrap(),
    )
    .map_err(|e| CharonFailure::Analysis(e.to_string()))?;
    finish_transformation_passes(options, ctx);
    Ok(())
}

fn main() {
    charon_driver::main_with_transform(audit)
}
