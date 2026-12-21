//! Borrow facts follow explicit transformations of final ULLBC. This sidecar
//! never changes a body or decides whether a normal Charon pass runs.
use crate::{ast::*, transform::TransformCtx, ullbc_ast as u};

pub(crate) fn take(ctx: &mut TransformCtx, body: &u::ExprBody) -> Option<BodyBorrowckInfo> {
    if ctx.in_spec_body {
        return None;
    }
    let ItemId::Fun(id) = ctx.errors.borrow().def_id? else {
        return None;
    };
    let bodies = &mut ctx.translated.borrowck.as_mut()?.bodies;
    let index = bodies.iter().position(|b| b.function_id == id)?;
    let mut info = bodies.remove(index);
    if info.body_fingerprint != borrowck_body_fingerprint(body) {
        info.unsupported
            .get_or_insert("borrowck: body changed without adapting its facts".into());
    }
    Some(info)
}

pub(crate) fn put(ctx: &mut TransformCtx, body: &u::ExprBody, info: Option<BodyBorrowckInfo>) {
    if let Some(mut info) = info {
        info.body_fingerprint = borrowck_body_fingerprint(body);
        info.points.sort_by_key(|p| p.location);
        ctx.translated.borrowck.as_mut().unwrap().bodies.push(info);
    }
}

/// Insert operations with no loan effect at a boundary of the current ULLBC.
/// Their scope is the existing next operation's before-state, not a guessed
/// empty set and not the previous operation's after-state (NLL may kill loans
/// between those two boundaries).
pub fn insert(info: &mut BodyBorrowckInfo, block: u::BlockId, index: usize, count: usize) {
    insert_at(info, block, index, count, false);
}

/// Entry storage declarations and unit initialization precede even the first
/// MIR operation. A use erased from the start of MIR stays after that prologue.
pub(crate) fn prepend_entry_prologue(info: &mut BodyBorrowckInfo, count: usize) {
    insert_at(info, u::BlockId::ZERO, 0, count, true);
}

fn insert_at(info: &mut BodyBorrowckInfo, block: u::BlockId, index: usize, count: usize, entry_prologue: bool) {
    if count == 0 || info.unsupported.is_some() {
        return;
    }
    let Some(boundary) = info
        .points
        .iter_mut()
        .find(|p| p.location.block == block && p.location.statement_index == index)
    else {
        info.unsupported = Some("borrowck: missing insertion boundary".into());
        return;
    };
    let mut scope = boundary.before.clone();
    let mut polonius = boundary.polonius.map(|p| PoloniusPoint { start: p.start, mid: p.start });
    let (mut reads, mut ordered) = if entry_prologue {
        if let Some(first) = boundary.erased_local_reads.first() {
            scope.clone_from(&first.before);
            if let Some(bundle) = &info.polonius {
                let Some(at) = bundle.locations.iter().find(|p| p.mir_origin == first.mir_origin) else {
                    info.unsupported = Some("borrowck: missing first erased MIR point for entry prologue".into());
                    return;
                };
                polonius = Some(PoloniusPoint { start: at.start, mid: at.start });
            }
        }
        (vec![], vec![])
    } else {
        (
            std::mem::take(&mut boundary.erased_reads_before),
            std::mem::take(&mut boundary.erased_local_reads),
        )
    };
    for point in &mut info.points {
        if point.location.block == block && point.location.statement_index >= index {
            point.location.statement_index += count;
        }
    }
    for loan in &mut info.loans {
        if loan.reserve.block == block && loan.reserve.statement_index >= index {
            loan.reserve.statement_index += count;
        }
    }
    for offset in 0..count {
        info.points.push(BorrowckPoint {
            location: BorrowckLocation {
                block,
                statement_index: index + offset,
            },
            synthetic: true,
            polonius,
            mir_origin: None,
            mir_goto_target: None,
            erased_reads_before: std::mem::take(&mut reads),
            erased_local_reads: std::mem::take(&mut ordered),
            activates: vec![],
            pointer_metadata: None,
            before: scope.clone(),
            after: scope.clone(),
        });
    }
}

/// Preserve a backwards use when a pass removes its no-effect operation.
/// The callback names the next boundary in the CFG before renumbering.
pub(crate) fn move_erased_reads(
    info: &mut BodyBorrowckInfo,
    next: impl Fn(BorrowckLocation) -> BorrowckLocation,
) {
    let mut moved = std::collections::BTreeMap::<_, Vec<LocalId>>::new();
    let mut ordered = std::collections::BTreeMap::<_, Vec<ErasedLocalRead>>::new();
    info.points.sort_by_key(|p| p.location);
    for point in &mut info.points {
        if !point.erased_reads_before.is_empty() || !point.erased_local_reads.is_empty() {
            let target = next(point.location);
            if target != point.location {
                moved
                    .entry(target)
                    .or_default()
                    .append(&mut point.erased_reads_before);
                ordered
                    .entry(target)
                    .or_default()
                    .append(&mut point.erased_local_reads);
            }
        }
    }
    for point in &mut info.points {
        if let Some(mut reads) = ordered.remove(&point.location) {
            reads.append(&mut point.erased_local_reads);
            point.erased_local_reads = reads;
        }
        if let Some(reads) = moved.remove(&point.location) {
            point.erased_reads_before.extend(reads);
            point.erased_reads_before.sort_unstable();
            point.erased_reads_before.dedup();
        }
    }
    if !moved.is_empty() || !ordered.is_empty() {
        info.unsupported = Some("borrowck: erased reference read has no surviving boundary".into());
    }
}

/// Apply a transformation's exact old->new position map. Deleted locations
/// disappear; removing a loan creation is unsupported until loan elimination
/// has an explicit semantic adapter.
pub(crate) fn remap(
    info: &mut BodyBorrowckInfo,
    map: impl Fn(BorrowckLocation) -> Option<BorrowckLocation>,
) {
    if info.unsupported.is_some() {
        return;
    }
    let mut lost_activation = false;
    let mut lost_reference_read = false;
    info.points.retain_mut(|p| {
        if let Some(location) = map(p.location) {
            p.location = location;
            true
        } else {
            lost_reference_read |=
                !p.erased_reads_before.is_empty() || !p.erased_local_reads.is_empty();
            lost_activation |= !p.activates.is_empty();
            false
        }
    });
    if lost_reference_read {
        info.unsupported = Some("borrowck: transformation removed an erased-read boundary".into());
    }
    if lost_activation {
        info.unsupported = Some("borrowck: transformation removed a two-phase activation".into());
    }
    for loan in &mut info.loans {
        if let Some(location) = map(loan.reserve) {
            loan.reserve = location;
        } else {
            info.unsupported = Some("borrowck: transformation removed a loan creation".into());
        }
    }
}

pub(crate) fn remap_edge_checkpoints(
    info: &mut BodyBorrowckInfo,
    map: impl Fn(u::BlockId) -> Option<u::BlockId>,
) {
    for jump in &mut info.empty_false_unwinds {
        jump.folded_into = jump.folded_into.and_then(&map);
    }
    info.edge_checkpoints.retain_mut(|edge| {
        let (Some(from), Some(to)) = (map(edge.from), map(edge.to)) else { return false };
        edge.from = from;
        edge.to = to;
        true
    });
}

pub(crate) fn audit_function(ctx: &mut TransformCtx, decl: &FunDecl, pass: &str) {
    let Some(bundle) = ctx.translated.borrowck.as_mut() else {
        return;
    };
    let Some(info) = bundle
        .bodies
        .iter_mut()
        .find(|b| b.function_id == decl.def_id)
    else {
        return;
    };
    if let Body::Unstructured(body) = &decl.body {
        let fingerprint = borrowck_body_fingerprint(body);
        // These passes update type region representatives, trait-clause
        // references, or comments. They keep the same program points and
        // local identities.
        let preserves_points = pass.ends_with("typecheck_and_unify::Check")
            || pass.ends_with("lift_associated_item_clauses::Transform")
            || pass.ends_with("add_missing_info::recover_body_comments::Transform");
        if fingerprint != info.body_fingerprint && !preserves_points {
            info.unsupported
                .get_or_insert_with(|| format!("borrowck: unsupported adaptation through {pass}"));
        }
        info.body_fingerprint = fingerprint;
    } else {
        info.unsupported = Some(
            "borrowck: LLBC facts are not yet adapted; normal LLBC reconstruction was performed"
                .into(),
        );
        info.points.clear();
        info.mir_locals.clear();
        info.loans.clear();
        info.reference_regions.clear();
        info.nested_type_regions.clear();
        info.outlives.clear();
        info.polonius = None;
        info.call_signatures.clear();
        info.promoted_constants.clear();
        info.static_constants.clear();
        info.string_operands.clear();
        info.edge_checkpoints.clear();
        info.empty_false_unwinds.clear();
        info.mir_nll_live_locals.clear();
        info.mir_allocated_local_order.clear();
        info.mir_field_moves.clear();
        info.mir_capture_uses.clear();
        info.body_fingerprint.clear();
    }
}

pub(crate) fn audit(ctx: &mut TransformCtx, pass: &str) {
    if ctx.translated.borrowck.is_some() {
        ctx.for_each_fun_decl(|ctx, decl| audit_function(ctx, decl, pass));
    }
}
