//! Root-local projection of the NLL liveness query used by MIR-PCG.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use rustc_data_structures::fx::FxHashSet;
use rustc_index::bit_set::DenseBitSet;
use rustc_middle::{
    mir::{
        self,
        visit::{MutatingUseContext, NonMutatingUseContext, NonUseContext, PlaceContext, Visitor},
    },
    ty::TyCtxt,
};
use rustc_mir_dataflow::{Analysis, Backward, impls::{MaybeStorageDead, MaybeStorageLive, always_storage_live_locals}};

/// A local absent from every executable MIR statement and terminator has no
/// operation that can expand it. It still occupies its original hash-table slot.
struct MentionedLocals(DenseBitSet<mir::Local>);

impl<'tcx> Visitor<'tcx> for MentionedLocals {
    fn visit_local(&mut self, local: mir::Local, _: PlaceContext, _: mir::Location) {
        self.0.insert(local);
    }
}

pub(crate) fn allocated_local_order<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mir::Body<'tcx>,
) -> Vec<((usize, usize), Vec<(usize, bool)>)> {
    let mut mentioned = MentionedLocals(DenseBitSet::new_empty(body.local_decls.len()));
    for (block, data) in body.basic_blocks.iter_enumerated() {
        mentioned.visit_basic_block_data(block, data);
    }
    let fixed = always_storage_live_locals(body);
    let mut live = MaybeStorageLive::new(Cow::Borrowed(&fixed))
        .iterate_to_fixpoint(tcx, body, None).into_results_cursor(body);
    let mut dead = MaybeStorageDead::new(Cow::Borrowed(&fixed))
        .iterate_to_fixpoint(tcx, body, None).into_results_cursor(body);
    let mut points = Vec::new();
    for (block, data) in body.basic_blocks.iter_enumerated() {
        if data.is_cleanup { continue; }
        for statement_index in 0..=data.statements.len() {
            let at = mir::Location { block, statement_index };
            live.seek_before_primary_effect(at);
            dead.seek_before_primary_effect(at);
            let allocated = live.get();
            if allocated.count() + dead.get().count() != body.local_decls.len()
                || allocated.iter().any(|local| dead.get().contains(local))
            {
                continue;
            }
            // MIR-PCG gathers the owned leaves, then collects its unblocked
            // places into a second table before filtering restorations.
            let owned: FxHashSet<_> = allocated.iter()
                .flat_map(|local| std::iter::once(local).collect::<FxHashSet<_>>()).collect();
            let unblocked: FxHashSet<_> = owned.into_iter().filter(|_| true).collect();
            let order = unblocked.into_iter().map(|local| {
                let ty = body.local_decls[local].ty;
                let unused_temp = local.index() > body.arg_count && !mentioned.0.contains(local);
                (local.index(), ty.is_unit() || ty.is_never() || unused_temp)
            }).collect();
            points.push(((block.index(), statement_index), order));
        }
    }
    points
}

pub(crate) fn before_checkpoints<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mir::Body<'tcx>,
    erased_calls: impl Iterator<Item = mir::Location>,
) -> Vec<((usize, usize), Vec<usize>)> {
    let mut checkpoints = body
        .basic_blocks
        .iter_enumerated()
        .filter_map(|(block, data)| {
            let capture = match data.terminator().kind {
                mir::TerminatorKind::Goto { .. } | mir::TerminatorKind::FalseEdge { .. } => true,
                mir::TerminatorKind::FalseUnwind { .. } => data.statements.is_empty(),
                _ => false,
            };
            capture.then_some(mir::Location { block, statement_index: data.statements.len() })
        })
        .chain(erased_calls)
        .collect::<Vec<_>>();
    if checkpoints.is_empty() {
        return Vec::new();
    }
    checkpoints.sort_unstable_by_key(|point| (point.block.index(), point.statement_index));
    checkpoints.dedup();
    let mut cursor = MirLiveness
        .iterate_to_fixpoint(tcx, body, None)
        .into_results_cursor(body);
    checkpoints
        .into_iter()
        .map(|point| {
            // For backward dataflow this is the state before the MIR instruction.
            cursor.seek_after_primary_effect(point);
            let locals = cursor.get().iter().map(|local| local.index()).collect();
            ((point.block.index(), point.statement_index), locals)
        })
        .collect()
}

/// Use rustc's full CFG, including imaginary and unwind edges, before Charon
/// contracts branches. Those edges can keep an otherwise exiting block in a loop.
pub(crate) fn checkpoint_loop_heads(body: &mir::Body<'_>) -> Vec<(usize, Vec<usize>)> {
    let blocks = &body.basic_blocks;
    let dominators = blocks.dominators();
    let predecessors = blocks.predecessors();
    let mut loops = BTreeMap::<_, BTreeSet<_>>::new();
    for &tail in blocks.reverse_postorder() {
        for head in blocks[tail].terminator().successors().filter(|&head| dominators.dominates(head, tail)) {
            let members = loops.entry(head).or_default();
            members.insert(head);
            let mut pending = vec![tail];
            while let Some(block) = pending.pop() {
                if members.insert(block) {
                    pending.extend(predecessors[block].iter().copied());
                }
            }
        }
    }
    blocks.iter_enumerated().filter_map(|(block, data)| {
        if data.is_cleanup || !matches!(data.terminator().kind,
            mir::TerminatorKind::Goto { .. } | mir::TerminatorKind::FalseEdge { .. }
                | mir::TerminatorKind::FalseUnwind { .. })
        {
            return None;
        }
        let heads = loops.iter().filter_map(|(head, members)| members.contains(&block).then_some(head.index()));
        Some((block.index(), heads.collect()))
    }).collect()
}

struct MirLiveness;

impl<'tcx> Analysis<'tcx> for MirLiveness {
    type Domain = DenseBitSet<mir::Local>;
    type Direction = Backward;
    const NAME: &'static str = "pcg_root_liveness";

    fn bottom_value(&self, body: &mir::Body<'tcx>) -> Self::Domain {
        DenseBitSet::new_empty(body.local_decls.len())
    }

    fn initialize_start_block(&self, _: &mir::Body<'tcx>, _: &mut Self::Domain) {}

    fn apply_primary_statement_effect(
        &self,
        state: &mut Self::Domain,
        statement: &mir::Statement<'tcx>,
        at: mir::Location,
    ) {
        Transfer(state).visit_statement(statement, at);
    }

    fn apply_primary_terminator_effect<'mir>(
        &self,
        state: &mut Self::Domain,
        terminator: &'mir mir::Terminator<'tcx>,
        at: mir::Location,
    ) -> mir::TerminatorEdges<'mir, 'tcx> {
        Transfer(state).visit_terminator(terminator, at);
        // Rustc dataflow sees the original MIR successors, including imaginary ones.
        terminator.edges()
    }

    fn apply_call_return_effect(
        &self,
        _: &mut Self::Domain,
        _: mir::BasicBlock,
        _: mir::CallReturnPlaces<'_, 'tcx>,
    ) {
    }
}

struct Transfer<'a>(&'a mut DenseBitSet<mir::Local>);

impl Transfer<'_> {
    fn apply(&mut self, local: mir::Local, indirect: bool, root: bool, context: PlaceContext) {
        // The pinned MIR-PCG NLL interface queries only the root local. Its
        // place GEN always makes the root live and its only KILL is for a
        // whole local. Projecting to root locals therefore commutes with
        // transfer and union. Retain MIR-PCG's treatment of call destinations.
        match context {
            PlaceContext::NonUse(NonUseContext::StorageDead) => {
                self.0.remove(local);
            }
            PlaceContext::MutatingUse(MutatingUseContext::Store) if root => {
                self.0.remove(local);
            }
            PlaceContext::MutatingUse(
                MutatingUseContext::Call
                | MutatingUseContext::AsmOutput
                | MutatingUseContext::Store
                | MutatingUseContext::SetDiscriminant,
            ) if indirect => {
                self.0.insert(local);
            }
            PlaceContext::MutatingUse(
                MutatingUseContext::Retag
                | MutatingUseContext::RawBorrow
                | MutatingUseContext::Borrow,
            )
            | PlaceContext::NonMutatingUse(
                NonMutatingUseContext::RawBorrow
                | NonMutatingUseContext::Copy
                | NonMutatingUseContext::Inspect
                | NonMutatingUseContext::Move
                | NonMutatingUseContext::PlaceMention
                | NonMutatingUseContext::FakeBorrow
                | NonMutatingUseContext::SharedBorrow,
            ) => {
                self.0.insert(local);
            }
            _ => {}
        }
    }
}

impl<'tcx> Visitor<'tcx> for Transfer<'_> {
    fn visit_place(&mut self, place: &mir::Place<'tcx>, context: PlaceContext, at: mir::Location) {
        if context == PlaceContext::MutatingUse(MutatingUseContext::Yield) {
            return;
        }
        self.apply(
            place.local,
            place.is_indirect(),
            place.projection.is_empty(),
            context,
        );
        self.visit_projection(place.as_ref(), context, at);
    }

    fn visit_local(&mut self, local: mir::Local, context: PlaceContext, _: mir::Location) {
        self.apply(local, false, true, context);
    }
}
