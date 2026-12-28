//! # Micro-pass: merge single-origin gotos into their parent and skip over blocks that consist of
//! only a goto.
use std::collections::{BTreeMap, HashSet};
use std::mem;

use petgraph::algo::dominators::simple_fast;
use petgraph::graphmap::DiGraphMap;

use crate::ast::{BodyBorrowckInfo, BorrowckCheckpoint, BorrowckEdgeCheckpoints};
use crate::ids::IndexVec;
use crate::transform::TransformCtx;
use crate::ullbc_ast::*;

use crate::transform::ctx::UllbcPass;

/// Set of antecedents of a given block. We only care about block ids if there's a single
/// antecedent.
enum Antecedents {
    Zero,
    One {
        id: BlockId,
        /// Whether the antecedent is a goto.
        is_goto: bool,
    },
    Many,
}

impl Antecedents {
    fn add(&mut self, id: BlockId, is_goto: bool) {
        match self {
            Antecedents::Zero => *self = Antecedents::One { id, is_goto },
            Antecedents::One { .. } => *self = Antecedents::Many,
            Antecedents::Many => {}
        }
    }
}

fn checkpoints(body: &ExprBody, info: &BodyBorrowckInfo, route: &[BlockId], protected: &HashSet<BlockId>) -> Option<Vec<BorrowckCheckpoint>> {
    let mut output: Vec<BorrowckCheckpoint> = Vec::new();
    for &block in route {
        let len = body.body[block].statements.len();
        if len == 0 && !protected.contains(&block) { continue; }
        let first = output.len();
        for index in 0..=len {
            let point = info.points.iter().find(|point| {
                point.location.block == block && point.location.statement_index == index
            })?;
            let (mir_block, mir_index) = point.mir_origin?;
            if mir_index != index || (len == 0 && point.mir_goto_target.is_none())
                || point.before != point.after || !point.activates.is_empty()
                || !point.erased_reads_before.is_empty() || !point.erased_local_reads.is_empty()
                || (index != 0 && output[first].mir_origin.0 != mir_block)
            {
                return None;
            }
            output.push(BorrowckCheckpoint {
                mir_origin: (mir_block, index), before: point.before.clone(), terminator: index == len,
            });
        }
    }
    Some(output)
}

pub struct Transform {
    pub preserve_checkpoints: bool,
}
impl UllbcPass for Transform {
    fn transform_body(&self, ctx: &mut TransformCtx, body: &mut ExprBody) {
        let mut facts = super::super::borrowck::take(ctx, body);
        // Compute for each block the set of blocks that points to it.
        let mut antecedents: IndexVec<BlockId, Antecedents> =
            body.body.map_ref(|_| Antecedents::Zero);
        // A switch can lead to a MIR block containing only a terminator.
        // Keep that origin until the final pass can attach its checkpoint
        // to the corresponding shortcut edge.
        let mut protected = HashSet::new();
        let mut loop_headers = HashSet::new();
        if let Some(info) = &facts && info.unsupported.is_none() {
            if info.polonius.is_some() || !info.empty_false_unwinds.is_empty() {
                let mut cfg = DiGraphMap::<_, ()>::new();
                for (id, block) in body.body.iter_enumerated() {
                    cfg.add_node(id);
                    for target in block.targets_ignoring_unwind() {
                        cfg.add_edge(id, target, ());
                    }
                }
                let dominators = simple_fast(&cfg, START_BLOCK_ID);
                // A loop cut is built before executing its header's first
                // transfer, even when that transfer is an empty MIR goto.
                for point in &info.points {
                    let id = point.location.block;
                    if point.location.statement_index == 0
                        && point.mir_origin.is_some_and(|(_, index)| index == 0)
                        && body.body[id].statements.is_empty()
                        && body.body[id].as_trivial_goto().is_some()
                        && cfg.neighbors_directed(id, petgraph::Incoming).any(|pred| {
                            dominators.dominators(pred).is_some_and(|mut chain| chain.any(|node| node == id))
                        })
                    {
                        loop_headers.insert(id);
                    }
                }
            }
            let origins: HashSet<_> = info.points.iter()
                .filter(|p| p.location.statement_index == 0 && p.mir_goto_target.is_some())
                .map(|p| p.location.block)
                .collect();
            let mut visited = HashSet::new();
            let mut pending: Vec<_> = body.body.iter()
                .filter(|b| matches!(b.terminator.kind, TerminatorKind::Switch { .. }))
                .flat_map(|b| b.targets()).collect();
            while let Some(id) = pending.pop() {
                if !visited.insert(id) { continue; }
                let block = &body.body[id];
                if let Some(target) = block.as_trivial_goto() {
                    if block.statements.is_empty() && origins.contains(&id) {
                        protected.insert(id);
                    }
                    pending.push(target);
                }
            }
        }
        let keep_loop_blocks = facts.as_ref().is_some_and(|info| info.polonius.is_some());
        if keep_loop_blocks {
            protected.extend(loop_headers.iter().copied());
        }
        for (block_id, block) in body.body.iter_enumerated() {
            let is_goto = block.terminator.kind.is_goto() && !protected.contains(&block_id);
            for target in block.targets() {
                antecedents.get_mut(target).unwrap().add(block_id, is_goto);
            }
        }
        // Merge blocks with a single antecedent into their antecedent.
        for mut id in body.body.indices() {
            // Go up the chain to find the first parent into which we can merge.
            while let Antecedents::One {
                id: antecedent_id,
                is_goto: true,
            } = antecedents[id]
            {
                id = antecedent_id;
            }
            // While the current block is a straight goto, merge the target block back into this
            // one.
            while let source = &body.body[id]
                && let TerminatorKind::Goto { target } = source.terminator.kind
                && let Antecedents::One { .. } = antecedents[target]
                && !protected.contains(&id)
                && !protected.contains(&target)
            {
                if let Some(info) = facts.as_mut() {
                    let source_len = source.statements.len();
                    // Only the sole-predecessor merge makes this transfer common
                    // to every incoming path. A shortcut on one switch arm does not.
                    if source_len == 0 && loop_headers.contains(&id) {
                        let origin = |block| info.points.iter()
                            .find(|p| p.location.block == block && p.location.statement_index == 0)
                            .and_then(|p| p.mir_origin);
                        let (head, next) = (origin(id), origin(target));
                        if let Some(jump) = info.empty_false_unwinds.iter_mut().find(|jump|
                            head == Some((jump.mir_block, 0)) && next == Some((jump.real_target, 0)))
                        {
                            jump.folded_into = Some(id);
                        }
                    }
                    super::super::borrowck::move_erased_reads(info, |mut p| {
                        if p.block == id && p.statement_index == source_len {
                            p.block = target;
                            p.statement_index = 0;
                        }
                        p
                    });
                    super::super::borrowck::remap(info, |mut p| {
                        if p.block == id && p.statement_index == source_len {
                            return None;
                        }
                        if p.block == target {
                            p.block = id;
                            p.statement_index += source_len;
                        }
                        Some(p)
                    });
                }
                antecedents[target] = Antecedents::Zero;
                let mut target = mem::replace(&mut body.body[target], BlockData::new_unreachable());
                let source = &mut body.body[id];
                source.statements.append(&mut target.statements);
                source.terminator = target.terminator;
            }
        }
        // Skip over trivial gotos.
        let mut visited = HashSet::new(); // detect and skip loops
        for id in body.body.indices() {
            if body.body[id]
                .targets()
                .into_iter()
                .any(|t| body.body[t].as_trivial_goto().is_some())
            {
                // Merge any forward goto chains that start here.
                let mut source = mem::replace(&mut body.body[id], BlockData::new_unreachable());
                let capture = self.preserve_checkpoints && facts.as_ref().is_some_and(|info| info.unsupported.is_none())
                    && matches!(source.terminator.kind, TerminatorKind::Switch { .. });
                let mut routes = BTreeMap::<_, BTreeMap<_, (Vec<_>, bool)>>::new();
                let mut original_targets = Vec::new();
                for target_id in source.terminator.targets_mut() {
                    let original = *target_id;
                    let mut erased = Vec::new();
                    if capture { original_targets.push(original); }
                    visited.clear();
                    visited.insert(id);
                    while let Some(b) = body.body[*target_id].as_trivial_goto()
                        && !(keep_loop_blocks && loop_headers.contains(target_id))
                        && (capture || !protected.contains(target_id))
                        && visited.insert(*target_id)
                    {
                        if capture { erased.push(*target_id); }
                        *target_id = b;
                    }
                    if capture {
                        routes.entry(*target_id).or_default()
                            .insert(original, (erased, !visited.contains(target_id)));
                    }
                }
                let mut retain = HashSet::new();
                if let Some(info) = facts.as_mut() {
                    for (to, candidates) in routes {
                        // Distinct switch arms may share a final target but
                        // do not necessarily share the checkpoints.
                        if candidates.len() == 1
                            && let (route, true) = candidates.values().next().unwrap()
                            && let Some(points) = checkpoints(body, info, route, &protected)
                            && !points.is_empty()
                        {
                            info.edge_checkpoints.push(BorrowckEdgeCheckpoints { from: id, to, points });
                        } else {
                            // Keep original branches when collapsing them
                            // would make their checkpoint paths ambiguous.
                            for (original, (route, _)) in candidates {
                                if route.iter().any(|block| protected.contains(block)) {
                                    retain.insert(original);
                                }
                            }
                        }
                    }
                }
                for (target, original) in source.terminator.targets_mut().into_iter().zip(original_targets) {
                    if retain.contains(&original) {
                        *target = original;
                    }
                }
                body.body[id] = source;
            }
        }
        super::super::borrowck::put(ctx, body, facts);
    }
}
