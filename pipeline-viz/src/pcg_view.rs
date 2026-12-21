//! Live pre-structure `ULLBC-PCG` solver integration and ULLBC-to-LLBC placement reconstruction.
//!
//! Responsibilities:
//! - Executes `ullbc_pcg::analyze_function` directly in memory on the normalized pre-structure
//!   ULLBC snapshot (`PRE_STRUCTURE_BORROWCK_STAGE`).
//! - Projects 4-phase capability graphs (`PreOperands`, `PostOperands`, `PreMain`, `PostMain`) and
//!   incoming CFG join-edge actions into typed [`PcgFunctionView`] ADTs.
//! - Synthesizes semantic annotations (`Expand`, `Collapse`, `Borrow`, `Resolve`) with alphabetic
//!   markers (`A`, `B`, ...) and runs Charon's real `ullbc_to_llbc` control-flow reconstruction in
//!   memory on synthetic `Nop` anchor markers to obtain exact structured LLBC placements.

use crate::{
    ir_view::{
        build_llbc_stmts_with_anchors, build_ullbc_cfg, charon_span_to_trace, format_fun_sig,
    },
    model::{
        LlbcStmtNode, PcgActionStepView, PcgAnchorRef, PcgAnchorView, PcgBlockView, PcgEdgeView,
        PcgFunctionOutcome, PcgFunctionView, PcgGraphView, PcgIncomingView, PcgNodeView,
        PcgPhaseView, PcgPointView, PcgStage, UllbcCfg,
    },
};
use charon_lib::{
    ast::{
        Body, BodyBorrowckInfo, File, FileName, FunDecl, FunDeclId, Loc, Span, SpanData,
        TranslatedCrate,
    },
    errors::ErrorCtx,
    formatter::{AstFormatter, IntoFormatter},
    options::{CliOpts, TranslateOptions},
    pretty::FmtWithCtx,
    transform::{
        CowBox, Pass, TransformCtx,
        control_flow::{prettify_cfg, ullbc_to_llbc},
        ctx::TransformPass,
        resugar::reconstruct_matches,
        simplify_output::{index_to_function_calls, ops_to_function_calls},
    },
    ullbc_ast as u,
};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    panic::{self, AssertUnwindSafe},
};
use ullbc_pcg::{
    Action, Analysis, AppliedAction, BorrowKind, BorrowckQuery, CallTarget, Capability, Edge,
    EvalStmtPhase, Graph, LifetimeProjection, LocalInfo, Node, Place, ValidityConditions,
    export::{
        applied_action_label, node_name, path_label, place_name, projection_detail, projection_name,
    },
};

/// Bundle produced by running `ULLBC-PCG` across a crate's pre-structure ULLBC snapshot.
pub struct PcgBuildArtifacts {
    /// Stage 4 (`ULLBC-PCG`) typed payload.
    pub stage: PcgStage,
    /// Per-function normalized ULLBC CFGs enriched with `pcg_anchors` for Stage 3 (`UllbcStage`).
    pub annotated_ullbc: HashMap<u32, UllbcCfg>,
    /// Per-function structured LLBC bodies interleaved with `LlbcStmtNode::PcgAnchor` for Stage 5 (`LlbcStage`).
    pub anchored_llbc: HashMap<u32, Box<[LlbcStmtNode]>>,
}

/// Runs `ULLBC-PCG` on all local host functions in `final_ullbc` and reconstructs their structured
/// LLBC anchor placements.
pub fn build_pcg_stage(
    initial_ullbc: &TranslatedCrate,
    final_ullbc: &TranslatedCrate,
) -> PcgBuildArtifacts {
    let fmt = final_ullbc.into_fmt();
    let mut outcomes = Vec::new();
    let mut annotated_ullbc = HashMap::new();
    let mut anchored_llbc = HashMap::new();

    for (fun_id, decl) in final_ullbc.fun_decls.iter_enumerated() {
        let fid = fun_id.index() as u32;
        // Skip absorbed synthetic spec closures and opaque foreign functions.
        if !decl.item_meta.is_local {
            continue;
        }
        let Some(body) = decl.body.as_unstructured() else {
            continue;
        };
        // Ignore items that only existed as synthetic closures in initial ULLBC.
        let _ = initial_ullbc;

        let name = decl
            .item_meta
            .name
            .to_string_with_ctx(&fmt)
            .into_boxed_str();
        let short_name = final_ullbc
            .item_short_name(fun_id)
            .to_string_with_ctx(&fmt)
            .into_boxed_str();
        let signature = format_fun_sig(final_ullbc, &fmt, decl);
        let span = charon_span_to_trace(final_ullbc, decl.item_meta.span);

        let facts_opt = final_ullbc
            .borrowck
            .as_ref()
            .and_then(|b| b.bodies.iter().find(|info| info.function_id == fun_id));

        if let Some(facts) = facts_opt
            && let Some(reason) = &facts.unsupported
        {
            outcomes.push(PcgFunctionOutcome::Unsupported {
                fun_id: fid,
                name,
                short_name,
                signature,
                span,
                reason: reason.as_str().into(),
            });
            continue;
        }

        match ullbc_pcg::analyze_function(final_ullbc, decl) {
            Ok(fn_analysis) => {
                let Some(facts) = facts_opt else {
                    outcomes.push(PcgFunctionOutcome::Unsupported {
                        fun_id: fid,
                        name,
                        short_name,
                        signature,
                        span,
                        reason: "missing BodyBorrowckInfo for function".into(),
                    });
                    continue;
                };
                let loan_count = facts.loans.len() as u32;
                let view = project_analyzed_function(
                    final_ullbc,
                    decl,
                    body,
                    facts,
                    &fn_analysis.analysis,
                );
                annotated_ullbc.insert(fid, view.annotated_ullbc.clone());
                if let Some(nodes) = &view.anchored_llbc {
                    anchored_llbc.insert(fid, nodes.clone());
                }
                outcomes.push(PcgFunctionOutcome::Analyzed {
                    fun_id: fid,
                    name,
                    short_name,
                    signature,
                    span,
                    loan_count,
                    data: view,
                });
            }
            Err(err) => {
                outcomes.push(PcgFunctionOutcome::Unsupported {
                    fun_id: fid,
                    name,
                    short_name,
                    signature,
                    span,
                    reason: err.to_string().into_boxed_str(),
                });
            }
        }
    }

    PcgBuildArtifacts {
        stage: PcgStage {
            crate_name: final_ullbc.crate_name.clone().into_boxed_str(),
            functions: outcomes.into_boxed_slice(),
        },
        annotated_ullbc,
        anchored_llbc,
    }
}

/// Converts a 0-based index into alphabetic marker notation (`A`..`Z`, `AA`..).
fn anchor_code(mut idx: u32) -> Box<str> {
    let mut chars = Vec::new();
    loop {
        chars.push(char::from(b'A' + (idx % 26) as u8));
        if idx < 26 {
            break;
        }
        idx = idx / 26 - 1;
    }
    chars.iter().rev().collect::<String>().into_boxed_str()
}

/// Placement site of a synthesized PCG anchor in the ULLBC CFG prior to `ullbc_to_llbc`.
#[derive(Clone, Copy)]
enum UllbcPlacement {
    /// Before or after `block.statements[stmt_idx]` (or before terminator when `stmt_idx == statements.len()`).
    Point {
        block: usize,
        stmt_idx: usize,
        after: bool,
    },
    /// Along CFG transition `from_block → to_block`.
    Edge { from_block: usize, to_block: usize },
}

/// Pending anchor record collected while projecting PCG phases and incoming join edges.
struct PendingAnchor {
    anchor_id: u32,
    code: Box<str>,
    kind: &'static str,
    summary: Box<str>,
    ullbc_origin: Box<str>,
    placement: UllbcPlacement,
    phase: Option<&'static str>,
    path_condition: Option<Box<str>>,
    span: Option<charon_lib::trace::TraceSpan>,
}

fn phase_key(phase: EvalStmtPhase) -> &'static str {
    match phase {
        EvalStmtPhase::PreOperands => "pre_operands",
        EvalStmtPhase::PostOperands => "post_operands",
        EvalStmtPhase::PreMain => "pre_main",
        EvalStmtPhase::PostMain => "post_main",
    }
}

fn phase_display(phase: EvalStmtPhase) -> &'static str {
    match phase {
        EvalStmtPhase::PreOperands => "PreOperands",
        EvalStmtPhase::PostOperands => "PostOperands",
        EvalStmtPhase::PreMain => "PreMain",
        EvalStmtPhase::PostMain => "PostMain",
    }
}

fn cap_symbol(cap: Capability) -> &'static str {
    match cap {
        Capability::Exclusive => "E",
        Capability::ShallowExclusive => "e",
        Capability::Read => "R",
        Capability::Write => "W",
    }
}

fn format_path_condition(conditions: &ValidityConditions) -> Box<str> {
    path_label(conditions).into_boxed_str()
}

fn callee_name(krate: &TranslatedCrate, target: CallTarget) -> String {
    match target {
        CallTarget::Direct(id) => krate
            .item_short_name(id)
            .to_string_with_ctx(&krate.into_fmt()),
        _ => target.to_string(),
    }
}

fn node_stable_id(node: Node) -> Box<str> {
    match node {
        Node::Place(Place::Local(id)) => format!("loc:{}", id.index()).into_boxed_str(),
        Node::Place(Place::Deref(id)) => format!("deref:{}", id.index()).into_boxed_str(),
        Node::Place(Place::Field { local, projection }) => {
            format!("fld:{}:{projection}", local.index()).into_boxed_str()
        }
        // Compiler operand regions are metadata, not part of projection identity.
        Node::LifetimeProjection(p) => format!(
            "lp:{:?}:{}:{:?}:{:?}",
            p.place(),
            p.region.index(),
            p.base_label,
            p.label
        )
        .into_boxed_str(),
        Node::ArgumentProjection { argument, region } => {
            format!("arg:{}:{}", argument.index(), region.index()).into_boxed_str()
        }
        Node::PreviousPlace { place, snapshot } => {
            format!("prev:{place:?}:{snapshot:?}").into_boxed_str()
        }
        Node::Place(place) => format!("deref:{place:?}").into_boxed_str(),
        Node::ConstantProjection(p) => format!("const:{p:?}").into_boxed_str(),
        Node::StringProjection(p) => format!("string:{p:?}").into_boxed_str(),
    }
}

fn project_graph(
    krate: &TranslatedCrate,
    graph: &Graph,
    locals: &[LocalInfo],
    facts: &BodyBorrowckInfo,
) -> PcgGraphView {
    let mut node_set: BTreeSet<Node> = graph
        .capabilities
        .iter()
        .map(|c| Node::Place(c.place))
        .collect();
    let mut edges = Vec::new();
    for &base in &graph.expanded {
        node_set.insert(Node::Place(base));
        let base_name = place_name(base, locals);
        for child in graph.expanded_children(base, &locals[base.local().index()]) {
            node_set.insert(Node::Place(child));
            let name = place_name(child, locals);
            edges.push(PcgEdgeView {
                from: node_stable_id(Node::Place(base)),
                to: node_stable_id(Node::Place(child)),
                kind: "field",
                label: name.strip_prefix(&base_name).unwrap_or(&name).into(),
                path_condition: None,
                detail: "Owned place expansion".into(),
            });
        }
    }
    for edge in &graph.edges {
        node_set.extend(edge.sources());
        node_set.extend(edge.targets());
    }

    let mut nodes: Vec<PcgNodeView> = node_set
        .iter()
        .map(|&node| {
            let id = node_stable_id(node);
            let (kind, detail) = match node {
                Node::Place(place) => {
                    let cap = graph.capability(place).map(cap_symbol);
                    let cap_str = cap.unwrap_or("∅");
                    let pname = place_name(place, locals);
                    let kind = if place.deref_parent().is_some() {
                        "deref_place"
                    } else {
                        "place"
                    };
                    let expanded = graph.expanded.contains(&place);
                    let detail = format!(
                        "Place `{pname}` — capability {cap_str}{}",
                        if expanded { " (expanded)" } else { "" }
                    )
                    .into_boxed_str();
                    return PcgNodeView {
                        id,
                        kind,
                        label: format!("{pname}: {cap_str}").into_boxed_str(),
                        capability: cap,
                        expanded,
                        detail,
                    };
                }
                Node::LifetimeProjection(p) => (
                    "lifetime_proj",
                    projection_detail(p, locals, facts).into_boxed_str(),
                ),
                Node::ArgumentProjection { .. } => (
                    "caller_proj",
                    "Caller-supplied referent lifetime projection".into(),
                ),
                Node::PreviousPlace { .. } => ("prev_ref", "Retired place snapshot".into()),
                Node::ConstantProjection(_) => {
                    ("constant_proj", "Constant lifetime projection".into())
                }
                Node::StringProjection(_) => ("string_proj", "Literal lifetime projection".into()),
            };
            PcgNodeView {
                id,
                kind,
                label: node_name(node, locals).into_boxed_str(),
                capability: None,
                expanded: false,
                detail,
            }
        })
        .collect();

    for edge in &graph.edges {
        let path_condition = graph.condition(edge).map(format_path_condition);
        let (kind, label, detail): (_, Box<str>, Box<str>) = match edge {
            Edge::Borrow {
                location,
                borrow_kind,
                ..
            } => {
                let loan = facts.loans.iter().find(|l| {
                    l.reserve.block == location.block
                        && l.reserve.statement_index == location.statement_index
                });
                let is_mut = matches!(
                    borrow_kind,
                    BorrowKind::Mutable | BorrowKind::TwoPhaseMutable
                );
                let k = if is_mut {
                    "borrow_mut"
                } else {
                    "borrow_shared"
                };
                let op = match borrow_kind {
                    BorrowKind::TwoPhaseMutable => "&mut (two-phase)",
                    BorrowKind::Mutable => "&mut",
                    _ => "&",
                };
                let lbl = match loan {
                    Some(l) => format!("bw{}: {} '?{}", l.id, op, l.region),
                    None => format!("reborrow {op}"),
                };
                let det = format!("Borrow reserved at {location}");
                (k, lbl.into_boxed_str(), det.into_boxed_str())
            }
            Edge::Deref { .. } => (
                "deref",
                "deref".into(),
                "Deref capability hyperedge ({ref, proj} → *ref)".into(),
            ),
            Edge::BorrowFlow { operand, .. } => (
                "borrow_flow",
                format!("{operand:?}").into_boxed_str(),
                "Reference borrow flow".into(),
            ),
            Edge::InitialBorrowFlow { .. } => (
                "borrow_flow",
                "entry".into(),
                "Initial caller borrow flow".into(),
            ),
            Edge::CallAbstraction {
                callee, location, ..
            } => {
                let callee_short = callee_name(krate, *callee);
                (
                    "call_abstraction",
                    format!("call {callee_short}").into_boxed_str(),
                    format!("Function signature lifetime dependency at {location}")
                        .into_boxed_str(),
                )
            }
            Edge::BorrowExpansion { .. } => (
                "borrow_expansion",
                "expand".into(),
                "Borrowed field expansion".into(),
            ),
            Edge::ProjectionExpansion { .. } => (
                "projection_expansion",
                "expand".into(),
                "Lifetime projection expansion".into(),
            ),
            Edge::ConstantFlow { .. } | Edge::StringFlow { .. } => {
                ("borrow_flow", "const".into(), "Constant borrow flow".into())
            }
            Edge::Delegation { .. } => (
                "delegation",
                "delegates".into(),
                "Raw address delegation".into(),
            ),
            Edge::RawDeref { .. } => (
                "raw_deref",
                "raw deref".into(),
                "Raw pointer dereference".into(),
            ),
            Edge::LoopAbstraction { head, .. }
            | Edge::LocalLoopAbstraction { head, .. }
            | Edge::ProjectionLoopAbstraction { head, .. } => (
                "loop_abstraction",
                format!("loop bb{}", head.index()).into_boxed_str(),
                "Loop-carried lifetime dependency".into(),
            ),
        };
        let sources = edge.sources();
        let targets = edge.targets();
        let coupled_call = matches!(edge, Edge::CallAbstraction { .. })
            && (sources.len() != 1 || targets.len() != 1);
        let mut connect = |from, to| {
            edges.push(PcgEdgeView {
                from,
                to,
                kind,
                label: if coupled_call {
                    "".into()
                } else {
                    label.clone()
                },
                path_condition: path_condition.clone(),
                detail: detail.clone(),
            })
        };
        // A single junction keeps the entire signature dependency visible.
        if coupled_call && let Edge::CallAbstraction { location, .. } = edge {
            let ids = |nodes: &[Node]| {
                nodes
                    .iter()
                    .copied()
                    .map(node_stable_id)
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let id =
                format!("call:{location}:{}->{}", ids(&sources), ids(&targets)).into_boxed_str();
            for src in sources {
                connect(node_stable_id(src), id.clone());
            }
            for target in targets {
                connect(id.clone(), node_stable_id(target));
            }
            nodes.push(PcgNodeView {
                id,
                kind: "call",
                label,
                capability: None,
                expanded: false,
                detail,
            });
        } else {
            for src in sources {
                for &target in &targets {
                    connect(node_stable_id(src), node_stable_id(target));
                }
            }
        }
        if let Edge::Borrow {
            borrowed,
            borrowed_at: None,
            assigned,
            ..
        } = edge
        {
            let deref_node = Node::Place(assigned.referent());
            if assigned.base_label.is_none()
                && assigned.label.is_none()
                && path_condition.is_none()
                && node_set.contains(&deref_node)
            {
                edges.push(PcgEdgeView {
                    from: node_stable_id(Node::Place(*borrowed)),
                    to: node_stable_id(deref_node),
                    kind: "alias",
                    label: "alias".into(),
                    path_condition: None,
                    detail: "Derived direct borrow alias".into(),
                });
            }
        }
    }

    PcgGraphView {
        nodes: nodes.into_boxed_slice(),
        edges: edges.into_boxed_slice(),
    }
}

fn action_kind_tag(action: &Action) -> &'static str {
    match action {
        Action::Expand { .. } => "expand",
        Action::Collapse { .. } => "collapse",
        Action::Require { .. } => "require",
        Action::SetCapability { .. } => "set_capability",
        Action::Allocate { .. } => "allocate",
        Action::Deallocate { .. } => "deallocate",
        Action::AddEdge { .. } => "add_edge",
        Action::RemoveEdge { .. } => "remove_edge",
        Action::LabelProjection { .. } => "label_projection",
        Action::RepackProjection { .. } => "repack_projection",
        Action::LabelPlace { .. } => "label_place",
        Action::MoveProjectedValue { .. } => "move_projected_value",
        Action::LabelPlaceForWrite { .. } => "label_place_for_write",
        Action::ClearExpansionSourceLabels { .. } => "clear_expansion_source_labels",
        Action::UpdateRawDerefCapabilities { .. } => "update_raw_deref_capabilities",
    }
}

/// Classifies whether a PCG action represents a key semantic annotation (`A`, `B`, ...) for
/// ULLBC-to-LLBC placement tracking.
fn classify_semantic_anchor(
    krate: &TranslatedCrate,
    applied: &AppliedAction,
    locals: &[LocalInfo],
) -> Option<(&'static str, Box<str>)> {
    let cond_suffix = applied
        .condition
        .as_ref()
        .map(|c| format!(" [{}]", format_path_condition(c)))
        .unwrap_or_default();

    let is_named_base = |place: Place| -> bool {
        locals
            .get(place.local().index())
            .and_then(|l| l.name.as_ref())
            .is_some()
    };

    match &applied.action {
        Action::Expand { base, fields, .. } if is_named_base(*base) => {
            let children = fields
                .iter()
                .map(|p| place_name(*p, locals))
                .collect::<Vec<_>>()
                .join(", ");
            Some((
                "expand",
                format!(
                    "Expand {} → {{{children}}}{cond_suffix}",
                    place_name(*base, locals)
                )
                .into_boxed_str(),
            ))
        }
        Action::Collapse { base, fields, .. } if is_named_base(*base) => {
            let children = fields
                .iter()
                .map(|p| place_name(*p, locals))
                .collect::<Vec<_>>()
                .join(", ");
            Some((
                "collapse",
                format!(
                    "Collapse {{{children}}} → {}{cond_suffix}",
                    place_name(*base, locals)
                )
                .into_boxed_str(),
            ))
        }
        Action::AddEdge {
            edge:
                Edge::Borrow {
                    borrowed,
                    assigned,
                    borrow_kind,
                    ..
                },
            initializes_reference: true,
        } => {
            let op = match borrow_kind {
                BorrowKind::TwoPhaseMutable => "Reserve &mut",
                BorrowKind::Mutable => "Borrow &mut",
                _ => "Borrow &",
            };
            Some((
                "borrow",
                format!(
                    "{op} {} → {}{cond_suffix}",
                    place_name(*borrowed, locals),
                    projection_name(*assigned, locals)
                )
                .into_boxed_str(),
            ))
        }
        Action::RemoveEdge {
            edge: Edge::Borrow {
                borrowed, assigned, ..
            },
        } => Some((
            "resolve",
            format!(
                "Resolve {} → restore {}{cond_suffix}",
                projection_name(*assigned, locals),
                place_name(*borrowed, locals)
            )
            .into_boxed_str(),
        )),
        Action::RemoveEdge {
            edge: Edge::CallAbstraction {
                callee, from, to, ..
            },
        } => {
            let callee_name = callee_name(krate, *callee);
            Some((
                "resolve",
                format!(
                    "Resolve {} ({callee_name}) → unblock {}{cond_suffix}",
                    to.iter()
                        .map(|p| projection_name(*p, locals))
                        .collect::<Vec<_>>()
                        .join(", "),
                    from.iter()
                        .map(|i| node_name(i.node(), locals))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into_boxed_str(),
            ))
        }
        _ => None,
    }
}

fn format_query(q: &BorrowckQuery, locals: &[LocalInfo]) -> Box<str> {
    let outlives = |from: Node, to: LifetimeProjection, result: bool| {
        format!(
            "outlives({}, {}) = {result}",
            node_name(from, locals),
            projection_name(to, locals)
        )
        .into_boxed_str()
    };
    match q {
        BorrowckQuery::CallOrderFallback { reason } => {
            format!("Call order fallback: {reason:?}").into_boxed_str()
        }
        BorrowckQuery::ProjectionOutlives { from, to, result } => {
            outlives(Node::LifetimeProjection(*from), *to, *result)
        }
        BorrowckQuery::StringOutlives { from, to, result } => {
            outlives(Node::StringProjection(*from), *to, *result)
        }
        BorrowckQuery::ConstantOutlives { from, to, result } => {
            outlives(Node::ConstantProjection(*from), *to, *result)
        }
        BorrowckQuery::LoanInScope {
            loan,
            location,
            result,
        } => format!("bw{loan} in scope @ {location} = {result}").into_boxed_str(),
        BorrowckQuery::Outlives { from, to, result } => format!(
            "outlives({}, {}) = {result}",
            place_name(Place::Local(*from), locals),
            place_name(Place::Local(*to), locals)
        )
        .into_boxed_str(),
    }
}

fn project_analyzed_function(
    krate: &TranslatedCrate,
    decl: &FunDecl,
    body: &u::ExprBody,
    facts: &BodyBorrowckInfo,
    analysis: &Analysis,
) -> PcgFunctionView {
    let base_fmt = krate.into_fmt();
    let local_fmt = base_fmt.set_locals(&body.locals);
    let mut pending_anchors: Vec<PendingAnchor> = Vec::new();

    // Index incoming join-edge actions by target block so anchors are numbered cleanly in block order.
    let mut block_views: Vec<PcgBlockView> = Vec::with_capacity(analysis.blocks.len());
    let mut point_views: Vec<PcgPointView> = Vec::with_capacity(analysis.points.len());

    // Group points by block and outgoing join-edge adaptations by predecessor block so alphabetic
    // anchor codes (`A`, `B`, ...) follow natural control-flow block order (`bb0`, `bb1`, `bb2` + `bb2 → bb3`, `bb3`, ...).
    let mut points_by_block: HashMap<usize, Vec<&ullbc_pcg::PointResult>> = HashMap::new();
    for pres in &analysis.points {
        points_by_block
            .entry(pres.location.block.index())
            .or_default()
            .push(pres);
    }

    let mut outgoing_edges_by_pred: HashMap<usize, Vec<(usize, &[AppliedAction])>> = HashMap::new();
    for bres in &analysis.blocks {
        let to_bb = bres.block.index();
        for inc in &bres.incoming {
            if let Some(from_bb) = inc.predecessor {
                outgoing_edges_by_pred
                    .entry(from_bb.index())
                    .or_default()
                    .push((to_bb, &inc.actions));
            }
        }
    }

    let mut edge_steps_by_pair: HashMap<(Option<usize>, usize), Box<[PcgActionStepView]>> =
        HashMap::new();
    // Entry actions (`from_block == None`) have no predecessor block.
    for bres in &analysis.blocks {
        let to_bb = bres.block.index();
        for inc in &bres.incoming {
            if inc.predecessor.is_none() {
                let steps: Vec<PcgActionStepView> = inc
                    .actions
                    .iter()
                    .map(|applied| PcgActionStepView {
                        kind: action_kind_tag(&applied.action),
                        label: applied_action_label(applied, &analysis.locals).into_boxed_str(),
                        path_condition: applied.condition.as_ref().map(format_path_condition),
                        anchor_id: None,
                        after: project_graph(krate, &applied.after, &analysis.locals, facts),
                    })
                    .collect();
                edge_steps_by_pair.insert((None, to_bb), steps.into_boxed_slice());
            }
        }
    }

    for bb_idx in 0..body.body.len() {
        if let Some(bb_points) = points_by_block.get(&bb_idx) {
            for pres in bb_points {
                let stmt_idx = pres.location.statement_index;
                let bb_data = &body.body[pres.location.block];
                let is_terminator = stmt_idx == bb_data.statements.len();
                let (stmt_text, raw_span) = if let Some(st) = bb_data.statements.get(stmt_idx) {
                    (st.to_string_with_ctx(&local_fmt), st.span)
                } else {
                    (
                        bb_data.terminator.to_string_with_ctx(&local_fmt),
                        bb_data.terminator.span,
                    )
                };
                let span = charon_span_to_trace(krate, raw_span);

                let mut phase_views = Vec::with_capacity(pres.phases.len());
                for ph in &pres.phases {
                    let pkey = phase_key(ph.phase);
                    let pdisp = phase_display(ph.phase);
                    let after_point = !is_terminator
                        && matches!(
                            ph.phase,
                            EvalStmtPhase::PostOperands | EvalStmtPhase::PostMain
                        );

                    let mut step_views = Vec::with_capacity(ph.actions.len());
                    for applied in &ph.actions {
                        let anchor_id = classify_semantic_anchor(krate, applied, &analysis.locals)
                            .map(|(akind, summary)| {
                                let id = pending_anchors.len() as u32;
                                let code = anchor_code(id);
                                pending_anchors.push(PendingAnchor {
                                    anchor_id: id,
                                    code,
                                    kind: akind,
                                    summary,
                                    ullbc_origin: format!("bb{bb_idx}[{stmt_idx}] {pdisp}")
                                        .into_boxed_str(),
                                    placement: UllbcPlacement::Point {
                                        block: bb_idx,
                                        stmt_idx,
                                        after: after_point,
                                    },
                                    phase: Some(pkey),
                                    path_condition: applied
                                        .condition
                                        .as_ref()
                                        .map(format_path_condition),
                                    span: span.clone(),
                                });
                                id
                            });
                        step_views.push(PcgActionStepView {
                            kind: action_kind_tag(&applied.action),
                            label: applied_action_label(applied, &analysis.locals).into_boxed_str(),
                            path_condition: applied.condition.as_ref().map(format_path_condition),
                            anchor_id,
                            after: project_graph(krate, &applied.after, &analysis.locals, facts),
                        });
                    }

                    let queries = ph
                        .borrowck_queries
                        .iter()
                        .map(|q| format_query(q, &analysis.locals))
                        .collect::<Vec<_>>()
                        .into_boxed_slice();

                    phase_views.push(PcgPhaseView {
                        phase: pkey,
                        before: project_graph(krate, &ph.before, &analysis.locals, facts),
                        queries,
                        actions: step_views.into_boxed_slice(),
                        after: project_graph(krate, &ph.after, &analysis.locals, facts),
                    });
                }

                let live_refs_after = pres
                    .live_references_after
                    .iter()
                    .map(|&id| place_name(Place::Local(id), &analysis.locals).into_boxed_str())
                    .collect::<Vec<_>>()
                    .into_boxed_slice();

                point_views.push(PcgPointView {
                    block: bb_idx as u32,
                    statement_index: stmt_idx as u32,
                    is_terminator,
                    stmt_text: stmt_text.into_boxed_str(),
                    span,
                    loans_before: pres
                        .loans_before
                        .iter()
                        .map(|&l| l as u32)
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                    loans_after: pres
                        .loans_after
                        .iter()
                        .map(|&l| l as u32)
                        .collect::<Vec<_>>()
                        .into_boxed_slice(),
                    live_refs_after,
                    initial_graph: project_graph(krate, &pres.initial, &analysis.locals, facts),
                    phases: phase_views.into_boxed_slice(),
                });
            }
        }

        if let Some(edges) = outgoing_edges_by_pred.get(&bb_idx) {
            for &(to_bb, actions) in edges {
                let mut step_views = Vec::with_capacity(actions.len());
                for applied in actions {
                    let anchor_id = classify_semantic_anchor(krate, applied, &analysis.locals).map(
                        |(akind, summary)| {
                            let id = pending_anchors.len() as u32;
                            let code = anchor_code(id);
                            pending_anchors.push(PendingAnchor {
                                anchor_id: id,
                                code,
                                kind: akind,
                                summary,
                                ullbc_origin: format!("bb{bb_idx} → bb{to_bb}").into_boxed_str(),
                                placement: UllbcPlacement::Edge {
                                    from_block: bb_idx,
                                    to_block: to_bb,
                                },
                                phase: None,
                                path_condition: applied
                                    .condition
                                    .as_ref()
                                    .map(format_path_condition),
                                span: None,
                            });
                            id
                        },
                    );
                    step_views.push(PcgActionStepView {
                        kind: action_kind_tag(&applied.action),
                        label: applied_action_label(applied, &analysis.locals).into_boxed_str(),
                        path_condition: applied.condition.as_ref().map(format_path_condition),
                        anchor_id,
                        after: project_graph(krate, &applied.after, &analysis.locals, facts),
                    });
                }
                edge_steps_by_pair.insert((Some(bb_idx), to_bb), step_views.into_boxed_slice());
            }
        }
    }

    for bres in &analysis.blocks {
        let to_bb = bres.block.index();
        let incoming = bres
            .incoming
            .iter()
            .map(|inc| {
                let key = (inc.predecessor.map(|b| b.index()), to_bb);
                PcgIncomingView {
                    from_block: inc.predecessor.map(|b| b.index() as u32),
                    actions: edge_steps_by_pair.remove(&key).unwrap_or_default(),
                }
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        block_views.push(PcgBlockView {
            block: to_bb as u32,
            successors: bres
                .successors
                .iter()
                .map(|b| b.index() as u32)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            incoming,
            entry: project_graph(krate, &bres.entry, &analysis.locals, facts),
            exit: project_graph(krate, &bres.exit, &analysis.locals, facts),
        });
    }

    // 3. Build initial `PcgAnchorView`s (before filling `llbc_placements`), then attach `PcgAnchorRef`s to `UllbcCfg`.
    let mut anchors: Vec<PcgAnchorView> = pending_anchors
        .iter()
        .map(|pa| {
            let (ullbc_block, ullbc_stmt, edge_to_block) = match pa.placement {
                UllbcPlacement::Point {
                    block, stmt_idx, ..
                } => (block as u32, Some(stmt_idx as u32), None),
                UllbcPlacement::Edge {
                    from_block,
                    to_block,
                } => (from_block as u32, None, Some(to_block as u32)),
            };
            PcgAnchorView {
                anchor_id: pa.anchor_id,
                code: pa.code.clone(),
                kind: pa.kind,
                summary: pa.summary.clone(),
                ullbc_origin: pa.ullbc_origin.clone(),
                ullbc_block,
                ullbc_stmt,
                edge_to_block,
                phase: pa.phase,
                path_condition: pa.path_condition.clone(),
                llbc_placements: Box::default(),
                span: pa.span.clone(),
            }
        })
        .collect();

    let mut annotated_ullbc = build_ullbc_cfg(krate, body, Some(decl.def_id));
    attach_anchors_to_ullbc(&mut annotated_ullbc, &pending_anchors);

    // 4. Reconstruct structured LLBC with synthetic `Nop` markers via Charon's real `ullbc_to_llbc`.
    let anchored_llbc = reconstruct_anchored_llbc(krate, decl.def_id, &pending_anchors, &anchors);
    let mut placement_map: HashMap<u32, Vec<Box<str>>> = HashMap::new();
    describe_llbc_placements(
        anchored_llbc.as_deref().unwrap_or_default(),
        "top-level",
        &mut placement_map,
    );
    for anc in &mut anchors {
        if let Some(locs) = placement_map.remove(&anc.anchor_id) {
            anc.llbc_placements = locs.into_boxed_slice();
        }
    }

    PcgFunctionView {
        points: point_views.into_boxed_slice(),
        blocks: block_views.into_boxed_slice(),
        anchors: anchors.into_boxed_slice(),
        annotated_ullbc,
        anchored_llbc,
    }
}

fn attach_anchors_to_ullbc(cfg: &mut UllbcCfg, pending: &[PendingAnchor]) {
    for pa in pending {
        let aref = PcgAnchorRef {
            anchor_id: pa.anchor_id,
            code: pa.code.clone(),
            kind: pa.kind,
            summary: pa.summary.clone(),
        };
        match pa.placement {
            UllbcPlacement::Point {
                block, stmt_idx, ..
            } => {
                let Some(bb) = cfg.blocks.iter_mut().find(|b| b.id == block as u32) else {
                    continue;
                };
                if let Some(st) = bb.statements.get_mut(stmt_idx) {
                    let mut v = st.pcg_anchors.to_vec();
                    v.push(aref);
                    st.pcg_anchors = v.into_boxed_slice();
                } else {
                    let mut v = bb.terminator.pcg_anchors.to_vec();
                    v.push(aref);
                    bb.terminator.pcg_anchors = v.into_boxed_slice();
                }
            }
            UllbcPlacement::Edge {
                from_block,
                to_block,
            } => {
                let Some(bb) = cfg.blocks.iter_mut().find(|b| b.id == from_block as u32) else {
                    continue;
                };
                for edge in &mut bb.terminator.edges {
                    if edge.to_block == to_block as u32 && edge.kind != "unwind" {
                        let mut v = edge.pcg_anchors.to_vec();
                        v.push(aref.clone());
                        edge.pcg_anchors = v.into_boxed_slice();
                    }
                }
            }
        }
    }
}

/// Clones `krate`, keeps only `fun_id`'s unstructured body, injects `StatementKind::Nop` markers
/// carrying `anchor_id` in their `Span`, and runs Charon's real `ullbc_to_llbc` pass in memory.
fn reconstruct_anchored_llbc(
    krate: &TranslatedCrate,
    fun_id: FunDeclId,
    pending: &[PendingAnchor],
    anchors: &[PcgAnchorView],
) -> Option<Box<[LlbcStmtNode]>> {
    let run = panic::catch_unwind(AssertUnwindSafe(|| -> Option<Box<[LlbcStmtNode]>> {
        let mut temp_krate = krate.clone();
        // Disable borrowck audit during our visualization-only control-flow reconstruction.
        // Keep `spec_closures` intact so inline `contract_assert!` terminators in `fun_id`
        // reconstruct and format cleanly without dangling `SpecClosureId`s.
        temp_krate.borrowck = None;
        temp_krate.spec_bodies.clear();

        // Strip all other function bodies so `ullbc_to_llbc` only processes `fun_id`.
        for (id, fd) in temp_krate.fun_decls.iter_mut_enumerated() {
            fd.specs.preconditions.clear();
            fd.specs.postconditions.clear();
            if id != fun_id {
                fd.body = Body::Missing;
            }
        }

        let crate_name = temp_krate.crate_name.clone();
        let anchor_file_id = temp_krate.files.push_with(|id| File {
            id,
            name: FileName::NotReal("__pcg_anchor__".into()),
            crate_name,
            contents: None,
        });

        let mk_anchor_nop = |anchor_id: u32| -> u::Statement {
            let line = (anchor_id as usize) + 1;
            let span = Span {
                data: SpanData {
                    file_id: anchor_file_id,
                    beg: Loc { line, col: 0 },
                    end: Loc { line, col: 1 },
                },
                generated_from_span: None,
            };
            u::Statement::new(span, u::StatementKind::Nop)
        };

        {
            let Body::Unstructured(ubody) = &mut temp_krate.fun_decls[fun_id].body else {
                return None;
            };
            inject_anchor_nops_into_body(ubody, pending, &mk_anchor_nop);
        }

        let mut err_ctx = ErrorCtx::new();
        err_ctx.continue_on_failure = true;
        let cli_opts = CliOpts {
            ops_to_function_calls: true,
            index_to_function_calls: true,
            ..Default::default()
        };
        let trans_opts = TranslateOptions::new(&mut err_ctx, &cli_opts);

        let mut tctx = TransformCtx {
            options: trans_opts,
            translated: temp_krate,
            errors: RefCell::new(err_ctx),
            pending_specs: HashMap::new(),
            in_spec_body: false,
            snapshots: Default::default(),
        };

        ullbc_to_llbc::Transform.transform_ctx(&mut tctx);
        let match_pass = reconstruct_matches::Transform::new(&mut tctx);
        let structured_cleanup = Pass::FusedStructuredBody(Box::new([
            match_pass,
            CowBox::Borrowed(&prettify_cfg::Transform),
            CowBox::Borrowed(&ops_to_function_calls::Transform),
            CowBox::Borrowed(&index_to_function_calls::Transform),
        ]));
        tctx.run_pass(structured_cleanup);

        let sbody = tctx.translated.fun_decls[fun_id].body.as_structured()?;
        let fmt = tctx.translated.into_fmt();
        let local_fmt = fmt.set_locals(&sbody.locals);
        Some(build_llbc_stmts_with_anchors(
            &tctx.translated,
            &local_fmt,
            &sbody.body,
            Some((anchor_file_id, anchors)),
        ))
    }));

    run.unwrap_or_default()
}

fn inject_anchor_nops_into_body(
    ubody: &mut u::ExprBody,
    pending: &[PendingAnchor],
    mk_nop: &dyn Fn(u32) -> u::Statement,
) {
    // Group point and Goto-edge insertions per block; split multi-branch edges via trampolines.
    // Slot encoding for a block with `len` original statements:
    // - `2 * i`     : before `statements[i]`
    // - `2 * i + 1` : after `statements[i]`
    // - `2 * len`   : before terminator
    // - `2 * len + 1`: outgoing `Goto` edge before terminator
    let orig_block_count = ubody.body.len();
    let mut slots_by_block: HashMap<usize, Vec<(usize, u32)>> = HashMap::new();
    let mut split_edges: Vec<(usize, usize, Vec<u32>)> = Vec::new();

    for pa in pending {
        match pa.placement {
            UllbcPlacement::Point {
                block,
                stmt_idx,
                after,
            } if block < orig_block_count => {
                let b_len = ubody.body[u::BlockId::from_usize(block)].statements.len();
                let clamped = stmt_idx.min(b_len);
                let slot = if clamped == b_len {
                    2 * b_len
                } else if after {
                    2 * clamped + 1
                } else {
                    2 * clamped
                };
                slots_by_block
                    .entry(block)
                    .or_default()
                    .push((slot, pa.anchor_id));
            }
            UllbcPlacement::Edge {
                from_block,
                to_block,
            } if from_block < orig_block_count && to_block < orig_block_count => {
                let bb = &ubody.body[u::BlockId::from_usize(from_block)];
                let is_direct_goto = matches!(
                    bb.terminator.kind,
                    u::TerminatorKind::Goto { target }
                    if target.index() == to_block
                );
                if is_direct_goto {
                    let slot = 2 * bb.statements.len() + 1;
                    slots_by_block
                        .entry(from_block)
                        .or_default()
                        .push((slot, pa.anchor_id));
                } else if let Some(entry) = split_edges
                    .iter_mut()
                    .find(|(f, t, _)| *f == from_block && *t == to_block)
                {
                    entry.2.push(pa.anchor_id);
                } else {
                    split_edges.push((from_block, to_block, vec![pa.anchor_id]));
                }
            }
            _ => {}
        }
    }

    for (block_idx, mut insertions) in slots_by_block {
        insertions.sort_by_key(|&(slot, aid)| (slot, aid));
        let bb = &mut ubody.body[u::BlockId::from_usize(block_idx)];
        let old_stmts = std::mem::take(&mut bb.statements);
        let old_len = old_stmts.len();
        let mut new_stmts = Vec::with_capacity(old_len + insertions.len());
        let mut cursor = 0;

        for (i, stmt) in old_stmts.into_iter().enumerate() {
            while cursor < insertions.len() && insertions[cursor].0 == 2 * i {
                new_stmts.push(mk_nop(insertions[cursor].1));
                cursor += 1;
            }
            new_stmts.push(stmt);
            while cursor < insertions.len() && insertions[cursor].0 == 2 * i + 1 {
                new_stmts.push(mk_nop(insertions[cursor].1));
                cursor += 1;
            }
        }
        while cursor < insertions.len() {
            new_stmts.push(mk_nop(insertions[cursor].1));
            cursor += 1;
        }
        bb.statements = new_stmts;
    }

    for (from_block, to_block, anchor_ids) in split_edges {
        let target_id = u::BlockId::from_usize(to_block);
        let term_span = ubody.body[u::BlockId::from_usize(from_block)]
            .terminator
            .span;
        let tramp_stmts = anchor_ids.into_iter().map(mk_nop).collect();
        let tramp_block = u::BlockData {
            statements: tramp_stmts,
            terminator: u::Terminator {
                span: term_span,
                kind: u::TerminatorKind::Goto { target: target_id },
                comments_before: Vec::new(),
            },
        };
        let tramp_id = ubody.body.push(tramp_block);
        redirect_normal_edge(
            &mut ubody.body[u::BlockId::from_usize(from_block)]
                .terminator
                .kind,
            target_id,
            tramp_id,
        );
    }
}

fn redirect_normal_edge(
    kind: &mut u::TerminatorKind,
    old_target: u::BlockId,
    new_target: u::BlockId,
) {
    match kind {
        u::TerminatorKind::Goto { target }
        | u::TerminatorKind::Call { target, .. }
        | u::TerminatorKind::Drop { target, .. }
        | u::TerminatorKind::Assert { target, .. }
        | u::TerminatorKind::ContractAssert { target, .. }
        | u::TerminatorKind::Quant { target, .. } => {
            if *target == old_target {
                *target = new_target;
            }
        }
        u::TerminatorKind::Switch { targets, .. } => match targets {
            u::SwitchTargets::If(then_bb, else_bb) => {
                if *then_bb == old_target {
                    *then_bb = new_target;
                }
                if *else_bb == old_target {
                    *else_bb = new_target;
                }
            }
            u::SwitchTargets::SwitchInt(_, arms, otherwise) => {
                for (_, bb) in arms {
                    if *bb == old_target {
                        *bb = new_target;
                    }
                }
                if *otherwise == old_target {
                    *otherwise = new_target;
                }
            }
        },
        u::TerminatorKind::InlineAsm { targets, .. } => {
            for bb in targets.iter_mut() {
                if *bb == old_target {
                    *bb = new_target;
                }
            }
        }
        u::TerminatorKind::Abort(..)
        | u::TerminatorKind::Return
        | u::TerminatorKind::UnwindResume => {}
    }
}

/// Walks an anchored structured LLBC statement sequence to summarize where each `PcgAnchor` landed.
fn describe_llbc_placements(
    nodes: &[LlbcStmtNode],
    scope: &str,
    out: &mut HashMap<u32, Vec<Box<str>>>,
) {
    for (idx, node) in nodes.iter().enumerate() {
        match node {
            LlbcStmtNode::PcgAnchor { anchor_id, .. } => {
                let next_real = nodes[idx + 1..].iter().find_map(|n| match n {
                    LlbcStmtNode::Leaf { text, .. } | LlbcStmtNode::SpecOp { text, .. } => {
                        Some(truncate_one_line(text, 34))
                    }
                    LlbcStmtNode::If { cond, .. } => Some(format!("if {cond}")),
                    LlbcStmtNode::Switch { scrutinee, .. } => Some(format!("match {scrutinee}")),
                    LlbcStmtNode::Loop { .. } => Some("loop { ... }".to_owned()),
                    LlbcStmtNode::PcgAnchor { .. } => None,
                });
                let desc = match next_real {
                    Some(next) => format!("{scope}: before `{next}`"),
                    None => format!("{scope}: block end"),
                };
                out.entry(*anchor_id)
                    .or_default()
                    .push(desc.into_boxed_str());
            }
            LlbcStmtNode::If {
                then_body,
                else_body,
                ..
            } => {
                describe_llbc_placements(then_body, "if-then", out);
                describe_llbc_placements(else_body, "if-else", out);
            }
            LlbcStmtNode::Switch { arms, .. } => {
                for arm in arms.iter() {
                    let arm_scope = format!("arm {}", arm.label);
                    describe_llbc_placements(&arm.body, &arm_scope, out);
                }
            }
            LlbcStmtNode::Loop { body, .. } => {
                describe_llbc_placements(body, "loop body", out);
            }
            LlbcStmtNode::Leaf { .. } | LlbcStmtNode::SpecOp { .. } => {}
        }
    }
}

fn truncate_one_line(s: &str, max_chars: usize) -> String {
    let first = s.lines().next().unwrap_or(s).trim();
    if first.chars().count() <= max_chars {
        first.to_owned()
    } else {
        let mut out: String = first.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}
