//! Helpers for building [`charon_lib::trace::MirTrace`] snapshots during `spec_mir` hooks.

use crate::spec_mir::{CaptureMode, HostSpecSite, SavedPlace};
use charon_lib::trace::{
    CHARON_TRACE_DIR, MirBlock, MirCapture, MirCaptureMode, MirHostBody, MirLocal, MirRole,
    MirSite, MirSiteKind, MirSpecBody, MirSpecBodyKind, MirStmt, MirTerm, MirTrace, TraceLoc,
    TraceSpan,
};
use rustc_hash::{FxHashMap, FxHashSet};
use rustc_hir::def_id::LocalDefId;
use rustc_middle::{
    mir::{self, BasicBlock, Body, Local, Terminator, VarDebugInfoContents},
    ty::TyCtxt,
};
use rustc_span::{FileName, Span, source_map::SourceMap};
use std::path::Path;

/// Returns `true` if `CHARON_TRACE_DIR` is set for this compiler invocation.
pub(crate) fn trace_enabled() -> bool {
    std::env::var_os(CHARON_TRACE_DIR).is_some()
}

/// Converts a `rustc` [`Span`] (resolving macro expansion callsites) into a [`TraceSpan`].
pub(crate) fn span_to_trace(tcx: TyCtxt<'_>, raw_span: Span) -> Option<TraceSpan> {
    let span = raw_span.source_callsite();
    if span.is_dummy() {
        return None;
    }
    let smap: &SourceMap = tcx.sess.source_map();
    let filename = match smap.span_to_filename(span) {
        FileName::Real(real) => {
            let path = real.local_path()?;
            let rel = std::env::current_dir()
                .ok()
                .and_then(|cwd| path.strip_prefix(cwd).ok().map(Path::to_path_buf))
                .unwrap_or_else(|| path.to_path_buf());
            rel.to_string_lossy().replace('\\', "/").into_boxed_str()
        }
        _ => return None,
    };
    let beg = smap.lookup_char_pos(span.lo());
    let end = smap.lookup_char_pos(span.hi());
    Some(TraceSpan {
        file: filename,
        beg: TraceLoc {
            line: beg.line as u32,
            col: beg.col.0 as u32,
        },
        end: TraceLoc {
            line: end.line as u32,
            col: end.col.0 as u32,
        },
    })
}

/// Resolves the user-facing variable name for `local` from `body.var_debug_info`, if available.
fn local_debug_name<'a>(body: &'a Body<'_>, local: Local) -> Option<&'a str> {
    body.var_debug_info.iter().find_map(|info| {
        if let VarDebugInfoContents::Place(place) = info.value
            && place.projection.is_empty()
            && place.local == local
        {
            Some(info.name.as_str())
        } else {
            None
        }
    })
}

/// Formats a [`SavedPlace`] using user variable names when present in `body.var_debug_info`.
pub(crate) fn format_saved_place(body: &Body<'_>, place: &SavedPlace) -> Box<str> {
    use crate::spec_mir::SavedProjElem;

    let mut acc = match local_debug_name(body, place.local) {
        Some(name) => name.to_owned(),
        None => format!("_{}", place.local.as_u32()),
    };
    for &elem in &place.projection {
        match elem {
            SavedProjElem::Deref => {
                acc = format!("(*{acc})");
            }
            SavedProjElem::Field(idx) => {
                acc = format!("{acc}.{}", idx.as_u32());
            }
            SavedProjElem::Downcast(variant) => {
                acc = format!("({acc} as variant#{})", variant.as_u32());
            }
            SavedProjElem::Index(idx_local) => {
                let idx_str = match local_debug_name(body, idx_local) {
                    Some(name) => name.to_owned(),
                    None => format!("_{}", idx_local.as_u32()),
                };
                acc = format!("{acc}[{idx_str}]");
            }
            SavedProjElem::ConstantIndex {
                offset, from_end, ..
            } => {
                if from_end {
                    acc = format!("{acc}[-{offset}]");
                } else {
                    acc = format!("{acc}[{offset}]");
                }
            }
        }
    }
    acc.into_boxed_str()
}

/// Snapshots the local variable table of `body`.
pub(crate) fn snapshot_locals(
    tcx: TyCtxt<'_>,
    body: &Body<'_>,
    erased_locals: &FxHashSet<Local>,
) -> Box<[MirLocal]> {
    body.local_decls
        .iter_enumerated()
        .map(|(local, decl)| MirLocal {
            index: local.as_u32(),
            name: local_debug_name(body, local).map(Into::into),
            ty: format!("{}", decl.ty).into_boxed_str(),
            erased: erased_locals.contains(&local),
            span: span_to_trace(tcx, decl.source_info.span),
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

/// Snapshots all basic blocks in `body` using custom statement/terminator role classifiers.
pub(crate) fn snapshot_blocks<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &Body<'tcx>,
    classify_stmt: impl Fn(BasicBlock, usize, &mir::Statement<'tcx>) -> MirRole,
    classify_term: impl Fn(BasicBlock, &Terminator<'tcx>) -> MirRole,
) -> Box<[MirBlock]> {
    body.basic_blocks
        .iter_enumerated()
        .map(|(bb, data)| {
            let statements = data
                .statements
                .iter()
                .enumerate()
                .map(|(idx, stmt)| MirStmt {
                    text: format!("{stmt:?}").into_boxed_str(),
                    role: classify_stmt(bb, idx, stmt),
                    span: span_to_trace(tcx, stmt.source_info.span),
                })
                .collect::<Vec<_>>()
                .into_boxed_slice();
            let terminator = data.terminator.as_ref().map(|term| {
                let targets = term
                    .successors()
                    .map(|succ| succ.as_u32())
                    .collect::<Vec<_>>()
                    .into_boxed_slice();
                MirTerm {
                    text: format!("{:?}", term.kind).into_boxed_str(),
                    role: classify_term(bb, term),
                    targets,
                    span: span_to_trace(tcx, term.source_info.span),
                }
            });
            MirBlock {
                index: bb.as_u32(),
                is_cleanup: data.is_cleanup,
                statements,
                terminator,
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

/// Builds [`MirSite`] entries from extracted [`HostSpecSite`] metadata.
pub(crate) fn build_mir_sites(
    tcx: TyCtxt<'_>,
    host_body: &Body<'_>,
    sites: &[HostSpecSite],
) -> Box<[MirSite]> {
    use crate::spec_mir::HostSpecKind;

    sites
        .iter()
        .filter_map(|site| {
            let kind = match site.kind {
                // The trusted marker is metadata, not an executable specification site.
                HostSpecKind::Trusted => return None,
                HostSpecKind::Precondition => MirSiteKind::Precondition,
                HostSpecKind::Postcondition => MirSiteKind::Postcondition,
                HostSpecKind::InlineAssert {
                    kind,
                    anchor_id,
                    location,
                } => MirSiteKind::InlineAssert {
                    kind: kind.into(),
                    anchor: anchor_id,
                    block: location.block.as_u32(),
                    statement_index: location.statement_index as u32,
                },
            };
            let captures = site
                .captures
                .iter()
                .map(|cap| MirCapture {
                    mode: match cap.mode {
                        CaptureMode::SharedRef => MirCaptureMode::SharedRef,
                        CaptureMode::ByValue => MirCaptureMode::ByValue,
                    },
                    root_local: cap.place.local.as_u32(),
                    place: format_saved_place(host_body, &cap.place),
                    span: span_to_trace(tcx, cap.span),
                    issue: None,
                })
                .collect::<Vec<_>>()
                .into_boxed_slice();
            Some(MirSite {
                kind,
                closure_def_index: site.closure_def_id.local_def_index.as_u32(),
                closure_path: tcx.def_path_str(site.closure_def_id).into_boxed_str(),
                span: span_to_trace(tcx, site.span),
                captures,
            })
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

/// Builds a [`MirSpecBody`] snapshot for a pure specification closure or `TypeInvariant` method.
pub(crate) fn build_spec_body<'tcx>(
    tcx: TyCtxt<'tcx>,
    def_id: LocalDefId,
    is_type_invariant: bool,
    stripped_drops: u32,
    nested_closures: &[LocalDefId],
    body: &Body<'tcx>,
) -> MirSpecBody {
    let empty_erased = FxHashSet::default();
    MirSpecBody {
        def_index: def_id.local_def_index.as_u32(),
        def_path: tcx.def_path_str(def_id).into_boxed_str(),
        kind: if is_type_invariant {
            MirSpecBodyKind::TypeInvariant
        } else {
            MirSpecBodyKind::Closure
        },
        span: span_to_trace(tcx, body.span),
        stripped_drops,
        nested_closures: nested_closures
            .iter()
            .map(|cid| cid.local_def_index.as_u32())
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        locals: snapshot_locals(tcx, body, &empty_erased),
        stashed_blocks: snapshot_blocks(
            tcx,
            body,
            |_, _, _| MirRole::SpecClosure,
            |_, _| MirRole::SpecClosure,
        ),
    }
}

/// Writes [`MirTrace`] to `CHARON_TRACE_DIR` if tracing is enabled.
pub(crate) fn flush_mir_trace(
    tcx: TyCtxt<'_>,
    host_bodies: FxHashMap<LocalDefId, MirHostBody>,
    spec_bodies: FxHashMap<LocalDefId, MirSpecBody>,
    has_errors: bool,
) {
    let Some(trace_dir) = std::env::var_os(CHARON_TRACE_DIR) else {
        return;
    };
    let crate_name = tcx
        .crate_name(rustc_span::def_id::LOCAL_CRATE)
        .as_str()
        .to_owned()
        .into_boxed_str();
    let mut hosts: Vec<_> = host_bodies.into_values().collect();
    hosts.sort_by_key(|h| h.def_index);
    let mut specs: Vec<_> = spec_bodies.into_values().collect();
    specs.sort_by_key(|s| s.def_index);
    let trace = MirTrace {
        crate_name,
        has_errors,
        host_bodies: hosts.into_boxed_slice(),
        spec_bodies: specs.into_boxed_slice(),
    };
    if let Err(err) = trace.write_to_dir(Path::new(&trace_dir)) {
        log::warn!("failed to write MIR pipeline trace: {err:#}");
    }
}
