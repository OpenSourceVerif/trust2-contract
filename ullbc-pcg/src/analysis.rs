//! CFG worklist, block entry/exit states, and four-phase transfer.
use crate::{
    borrowck::BorrowContext, input, liveness, pcg::triple::TripleWalker, transfer::{ErasedMirPoint, State}, *,
};
use charon_lib::{ast::{BodyBorrowckInfo, BorrowckCheckpoint, LocalId, NLL_STATIC_REGION_VID}, ullbc_ast as u};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

fn replay_edge<'a>(
    state: &mut State<'a>,
    (from, to): (u::BlockId, u::BlockId),
    points: &[BorrowckCheckpoint],
    live: &BTreeSet<LocalId>,
    borrowck: &BorrowContext<'_>,
    loops: &'a loops::Loops,
) -> Result<Vec<AppliedAction>, AnalysisError> {
    let location = Location { block: to, statement_index: 0 };
    let op = input::Operation::Nop;
    let triples = TripleWalker::for_operation(&op);
    let mut actions = Vec::new();
    for point in points {
        state.enter_edge(from, to, point.mir_origin.0, loops);
        let erased = ErasedMirPoint { mir_origin: point.mir_origin, before: &point.before };
        let mir_live = borrowck.checkpoint_liveness(point.mir_origin, live);
        for phase in [EvalStmtPhase::PreOperands, EvalStmtPhase::PostMain] {
            if phase == EvalStmtPhase::PostMain && !point.terminator { continue; }
            actions.extend(state.phase(&op, &triples, Snapshot { location, phase }, mir_live.as_ref().unwrap_or(live),
                borrowck, Some(erased), point.terminator)?.actions);
        }
    }
    state.finish_block();
    Ok(actions)
}

pub(crate) fn run(
    body: &u::ExprBody,
    facts: &BodyBorrowckInfo,
    krate: Option<&charon_lib::ast::TranslatedCrate>,
    settings: crate::SolverSettings,
) -> Result<Analysis, AnalysisError> {
    let program = input::lower(body, krate, facts)?;
    let borrowck = BorrowContext::new(body, facts, &program, settings)?;
    let nll_live = (!settings.polonius || !program.raw_pointers.is_empty()).then(|| {
        let erased_calls = body.body.iter_enumerated().filter_map(|(block, data)| {
            if !matches!(data.terminator.kind, u::TerminatorKind::Abort(charon_lib::ast::AbortKind::Panic(_)))
                || !program.blocks.contains_key(&block)
            {
                return None;
            }
            let mut boundary = Location { block, statement_index: data.statements.len() };
            let inputs = borrowck.mir_live_before(boundary)?;
            // Charon inserts storage deaths directly before Abort. The original
            // call consumed its arguments while these locals were still allocated.
            while boundary.statement_index > 0 {
                let previous = Location { block, statement_index: boundary.statement_index - 1 };
                let point = borrowck.point(previous);
                if !point.synthetic || point.mir_origin.is_some()
                    || !matches!(program.blocks[&block].operations[previous.statement_index],
                        input::Operation::Deallocate(_) | input::Operation::Nop)
                {
                    break;
                }
                boundary = previous;
            }
            Some((boundary, inputs))
        }).collect();
        liveness::compute(&program, &erased_calls, |loc, set| {
            let point = borrowck.point(loc);
            set.extend(&point.erased_reads_before);
            set.extend(
                point.erased_local_reads.iter().filter_map(|r| r.local)
                    .filter(|&id| program.tracks_pointer_use(id)),
            );
        })
    });
    let empty_live = BTreeSet::new();
    let read_expansions = borrowck::ReadExpansionLabels::new(&program, &borrowck, facts);
    let capture_uses = borrowck::CaptureUses::new(facts, &program, &borrowck)?;
    let mut initial = State::new(body, &program, settings)?;
    initial.read_expansions = Some(&read_expansions);
    initial.capture_uses = Some(&capture_uses);
    initial.enable_compiler_order(&program, &facts.mir_locals, &borrowck);
    let loans = borrowck.loans(&program);
    let mut entries: BTreeMap<u::BlockId, State> = BTreeMap::new();
    let mut incoming_traces = BTreeMap::new();
    let mut loops = loops::Loops::new(&program, body.locals.arg_count, &borrowck)?;
    let mut folded_headers = BTreeMap::new();
    let mut header_origins = BTreeSet::new();
    for header in &facts.empty_false_unwinds {
        let Some(block) = header.folded_into else { continue };
        let at = Location { block, statement_index: 0 };
        let origin = (header.mir_block, 0);
        let point = facts.points.iter().find(|p| Location::from(p.location) == at);
        if !loops.members.contains_key(&block)
            || !point.is_some_and(|p| p.mir_origin == Some((header.real_target, 0)))
            || header.mir_block == header.real_target
            || !header_origins.insert(origin) || folded_headers.insert(block, header).is_some()
            || facts.points.iter().any(|p| p.mir_origin == Some(origin))
            || header.before.iter().any(|&id| id >= facts.loans.len())
            || !header.before.windows(2).all(|ids| ids[0] < ids[1])
            || !facts.mir_nll_live_locals.iter().any(|(o, _)| *o == origin)
        {
            return Err(AnalysisError::new(ErrorKind::InvalidInput, "invalid folded MIR loop header").at(at));
        }
    }
    let mut original_heads = BTreeMap::new();
    for &head in loops.requirements.keys() {
        let original = folded_headers.get(&head).map(|header| header.mir_block).or_else(|| {
            let point = borrowck.point(Location { block: head, statement_index: 0 });
            point.mir_origin.filter(|&(_, index)| index == 0).map(|(block, _)| block)
        });
        if let Some(original) = original {
            original_heads.entry(original).and_modify(|mapped| *mapped = None).or_insert(Some(head));
        }
    }
    for &(origin, ref heads) in &facts.mir_checkpoint_loop_heads {
        // Use the original membership only if every head has a unique
        // surviving loop invariant. Older sidecars use the ULLBC edge context.
        if let Some(mapped) = heads.iter().map(|head| original_heads.get(head).copied().flatten())
            .collect::<Option<Vec<_>>>()
        {
            loops.checkpoint_heads.insert(origin, mapped);
        }
    }
    let mut exits: BTreeMap<u::BlockId, State> = BTreeMap::new();
    let mut traces = BTreeMap::new();
    let mut call_carried_aggregates = BTreeMap::new();
    let mut multi_region_calls = BTreeSet::new();
    let mut moved_field_loops = BTreeSet::new();
    let mut plain_call_loops = BTreeSet::new();
    let mut cursor_loops = BTreeSet::new();
    let mut guarded_remote_loops = BTreeMap::new();
    let mut owned_remote_loops = BTreeSet::new();
    let mut layered_reborrow_loops = BTreeSet::new();
    let mut polonius_reborrow_loops = BTreeSet::new();
    let checkpoints = facts.edge_checkpoints.iter().map(|edge| ((edge.from, edge.to), &edge.points))
        .collect::<BTreeMap<_, _>>();
    let live_on_erased_edge = |to| {
        // Erased no-ops have no uses or definitions of surviving locals.
        nll_live.as_ref().map_or(&empty_live, |live| &live.before[&Location { block: to, statement_index: 0 }])
    };
    let mut pending = VecDeque::from([u::START_BLOCK_ID]);
    let mut queued = BTreeSet::from([u::START_BLOCK_ID]);
    while let Some(block_id) = pending.pop_front() {
        queued.remove(&block_id);
        let block = &program.blocks[&block_id];
        let mut inputs = Vec::new();
        let mut cleanup = BTreeMap::new();
        if block_id == u::START_BLOCK_ID {
            inputs.push((None, initial.clone()));
        }
        for pred in &block.predecessors {
            if let Some(exit) = exits.get(pred) {
                if loops.backedges.contains(&(*pred, block_id)) {
                    // Backedges are bridged against the computed loop
                    // invariant after transfer (MIR-PCG should_join_from).
                    continue;
                }
                let mut edge_state = exit.clone();
                edge_state.take_branch(*pred, block_id, program.blocks[pred].successors.len());
                let edge = (*pred, block_id);
                if let Some(points) = checkpoints.get(&edge) {
                    let actions = replay_edge(&mut edge_state, edge, points, live_on_erased_edge(block_id), &borrowck, &loops)?;
                    if !actions.is_empty() { cleanup.insert(*pred, actions); }
                }
                inputs.push((Some(*pred), edge_state));
            }
        }
        let complete_acyclic_inputs = !loops.members.contains_key(&block_id)
            && inputs.len() == block.predecessors.len() + usize::from(block_id == u::START_BLOCK_ID);
        let ordinary_join = inputs.len() > 1 && !loops.members.contains_key(&block_id);
        let (mut state, mut incoming) = State::merge(inputs, &loops, complete_acyclic_inputs).map_err(|e| {
            e.at(Location {
                block: block_id,
                statement_index: 0,
            })
        })?;
        for trace in &mut incoming {
            if let Some(mut actions) = trace.predecessor.and_then(|pred| cleanup.remove(&pred)) {
                actions.append(&mut trace.actions);
                trace.actions = actions;
            }
        }
        if ordinary_join {
            state.apply_placeholder_labels();
        }
        state.enter_block(block_id, &loops);
        if let Some(usages) = loops.requirements.get(&block_id) {
            state.label_owned_projections_before_loop_join(block_id, &loops.mutations[&block_id]);
            state.unpack_loop_head(block_id, usages, &mut Vec::new())?;
            let head = Location {
                block: block_id,
                statement_index: 0,
            };
            let directly_blocked = borrowck
                .point(head)
                .before
                .iter()
                .map(|&id| (id, loans[id].borrowed));
            state.rebuild_loop_derefs(block_id, usages, directly_blocked, &borrowck);
            if let Some(nested) = loops.owned_field_reborrows.get(&block_id) {
                state.summarize_owned_field_reborrows(block_id, &loops, nested, &loans, &borrowck)
                    .ok_or_else(|| input::unsupported("nested reborrow in loop needs nested projection reconstruction").at(head))?;
            }
            let fields = state.summarize_moved_field_preheader(block_id, &loops, &program, &loans, &borrowck).is_some();
            if fields { moved_field_loops.insert(block_id); } else { moved_field_loops.remove(&block_id); }
            if !fields && state.summarize_plain_call_preheader(block_id, usages, &loans, &borrowck).is_some() {
                plain_call_loops.insert(block_id);
            } else {
                plain_call_loops.remove(&block_id);
            }
            state.summarize_guarded_preheader(block_id, usages, &loans, &borrowck);
            state.summarize_loop_borrowed_referents(block_id, &loops, &program, &loans, &borrowck);
            state.summarize_two_local_roots(block_id, &loops, &program, body.locals.arg_count, &loans, &borrowck);
            state.summarize_local_loop(block_id, usages, &borrowck);
            state.summarize_single_borrowed_root(block_id, usages, &borrowck);
            if state.summarize_polonius_reborrow(block_id, &loops, &loans, &borrowck).is_some() {
                polonius_reborrow_loops.insert(block_id);
            } else {
                polonius_reborrow_loops.remove(&block_id);
            }
            if state.summarize_layered_reborrows(block_id, &loops, &loans, &borrowck).is_some() {
                layered_reborrow_loops.insert(block_id);
            } else {
                layered_reborrow_loops.remove(&block_id);
            }
            if state.summarize_cursor_loop(block_id, &loops, &loans, &borrowck).is_some() {
                cursor_loops.insert(block_id);
            } else {
                cursor_loops.remove(&block_id);
            }
            match state.summarize_call_borrowed_aggregate(block_id, usages, &borrowck) {
                Some(output) => { call_carried_aggregates.insert(block_id, output); }
                None if loops.transient_shared_reborrows.contains(&block_id) => {
                    return Err(input::unsupported("nested reborrow in loop needs nested projection reconstruction")
                        .at(head));
                }
                None => { call_carried_aggregates.remove(&block_id); }
            }
            if loops.transient_nested_derefs.contains(&block_id) {
                guarded_remote_loops.remove(&block_id);
                if state.summarize_carried_aggregate_loan(block_id, &loops, &loans, &borrowck).is_none() {
                    let cut = state.summarize_guarded_remote(block_id, usages, &borrowck)
                        .ok_or_else(|| input::unsupported("nested reborrow in loop needs nested projection reconstruction").at(head))?;
                    guarded_remote_loops.insert(block_id, cut);
                }
            }
            state.summarize_loop_carried_field(block_id, &loops, &loans, &borrowck);
            state.summarize_moved_remote_loop(block_id, usages, &program, &initial, &borrowck);
            state.summarize_remote_loop(block_id, usages, &borrowck);
            let loans_at_header = folded_headers.get(&block_id)
                .map_or(borrowck.point(head).before.as_slice(), |header| &header.before);
            if state.summarize_multi_region_call_loop(block_id, usages, loans_at_header, &borrowck).is_some() {
                multi_region_calls.insert(block_id);
            } else {
                multi_region_calls.remove(&block_id);
            }
            if state.summarize_owned_remote_loop(block_id, &loops, &borrowck).is_some() {
                owned_remote_loops.insert(block_id);
            } else {
                owned_remote_loops.remove(&block_id);
            }
        }
        incoming_traces.insert(block_id, incoming);
        if entries.get(&block_id) == Some(&state) {
            continue;
        }
        entries.insert(block_id, state.clone());
        let mut points = Vec::new();
        for (statement_index, op) in block.operations.iter().enumerate() {
            let location = Location {
                block: block_id,
                statement_index,
            };
            let point = borrowck.point(location);
            let live_at_op = nll_live.as_ref().map_or(&empty_live, |live| &live.before[&location]);
            let mut read_liveness = Vec::with_capacity(point.erased_local_reads.len());
            for read in point.erased_local_reads.iter().rev() {
                let mut suffix_live = read_liveness.last().unwrap_or(live_at_op).clone();
                if nll_live.is_some()
                    && let Some(local) = read.local
                    && program.tracks_pointer_use(local)
                {
                    suffix_live.insert(local);
                }
                read_liveness.push(suffix_live);
            }
            let mut evaluate = |op: &input::Operation, live: &BTreeSet<_>, erased, terminator| {
                let tw = TripleWalker::for_operation(op);
                EvalStmtPhase::phases()
                    .into_iter()
                    .map(|phase| {
                        state
                            .phase(
                                op,
                                &tw,
                                Snapshot { location, phase },
                                live,
                                &borrowck,
                                erased,
                                terminator,
                            )
                            .map_err(|mut e| {
                                e.phase = Some(phase);
                                e.at(location)
                            })
                    })
                    .collect::<Result<Vec<_>, AnalysisError>>()
            };
            let folded_loop_header = if statement_index == 0 && let Some(header) = folded_headers.get(&block_id) {
                let origin = (header.mir_block, 0);
                let live = borrowck.checkpoint_liveness(origin, live_at_op);
                let phases = evaluate(
                    &input::Operation::Nop, live.as_ref().unwrap_or(live_at_op),
                    Some(ErasedMirPoint { mir_origin: origin, before: &header.before }), true,
                )?;
                Some(FoldedLoopHeaderResult {
                    mir_origin: origin, real_target: header.real_target, loans_before: header.before.clone(), phases,
                })
            } else {
                None
            };
            let mut erased_reads = Vec::new();
            for (read, live) in point
                .erased_local_reads
                .iter()
                .zip(read_liveness.iter().rev())
            {
                let place = borrowck.erased_place(read.mir_origin);
                let op = match place {
                    Some(place) if read.is_place_mention => input::Operation::Mention(place),
                    Some(place) => input::Operation::ErasedRead(place),
                    None => input::Operation::Nop,
                };
                erased_reads.push(ErasedReadResult {
                    is_place_mention: read.is_place_mention,
                    projected_place: place.filter(|p| !matches!(p, Place::Local(_))),
                    local: read.local,
                    mir_local: read.mir_local,
                    mir_origin: read.mir_origin,
                    loans_before: read.before.clone(),
                    phases: evaluate(
                        &op,
                        live,
                        Some(ErasedMirPoint { mir_origin: read.mir_origin, before: &read.before }),
                        false,
                    )?,
                });
            }
            let phases = evaluate(
                op,
                live_at_op,
                None,
                statement_index + 1 == block.operations.len(),
            )?;
            let initial = phases[0].before.clone();
            points.push(PointResult {
                folded_loop_header,
                callee: match op {
                    input::Operation::Assign(_, input::Rhs::Call { callee, .. }) => Some(*callee),
                    _ => None,
                },
                location,
                erased_reads,
                initial,
                phases,
                live_references_after: nll_live.as_ref().map_or_else(
                    || borrowck.polonius_live_locals(location),
                    |live| live.after[&location].iter().copied().collect(),
                ),
                loans_before: point.before.clone(),
                loans_after: point.after.clone(),
            });
        }
        state.finish_block();
        traces.insert(block_id, points);
        if exits.get(&block_id) == Some(&state) {
            continue;
        }
        exits.insert(block_id, state.clone());
        for &successor in &block.successors {
            if queued.insert(successor) {
                pending.push_back(successor);
            }
        }
    }
    // A preheader can acquire another incoming path after the first visit.
    // Prove each final backedge against the invariant that produced its exit.
    for &(pred, block_id) in &loops.backedges {
        let exit = &exits[&pred];
        let replayed;
        let edge = (pred, block_id);
        let exit = if let Some(points) = checkpoints.get(&edge) {
            let mut state = exit.clone();
            state.take_branch(pred, block_id, program.blocks[&pred].successors.len());
            replay_edge(&mut state, edge, points, live_on_erased_edge(block_id), &borrowck, &loops)?;
            replayed = state;
            &replayed
        } else {
            exit
        };
        let graph = exit.graph();
        // Summarizing borrows re-created across iterations requires
        // the upstream loop abstraction. Never reuse a static loan
        // location as the identity of several dynamic loans.
        let renewed: Vec<_> = graph.edges.iter().filter(|e| {
            matches!(e, Edge::Borrow { location, .. } | Edge::CallAbstraction {location, ..}
            if loops.members[&block_id].contains(&location.block))
        }).collect();
        let covered = if multi_region_calls.contains(&block_id) {
            exit.covers_multi_region_call_backedge(block_id, &entries[&block_id].graph(), &renewed, &traces)
        } else if let Some(cut) = guarded_remote_loops.get(&block_id) {
            exit.covers_guarded_remote(block_id, &entries[&block_id], cut, &renewed, &traces).is_some()
        } else if loops.transient_nested_derefs.contains(&block_id) {
            exit.covers_carried_aggregate_loan(block_id, &entries[&block_id].graph(), &renewed, &traces, &borrowck).is_some()
        } else if polonius_reborrow_loops.contains(&block_id) {
            exit.covers_polonius_reborrow(block_id, &entries[&block_id].graph(), &renewed).is_some()
        } else if loops.owned_field_reborrows.contains_key(&block_id) {
            exit.covers_owned_field_reborrows(block_id, pred, &loops, &program, &entries[&block_id].graph(), &renewed, &traces, &borrowck).is_some()
        } else if owned_remote_loops.contains(&block_id) {
            exit.covers_owned_remote_backedge(block_id, &entries[&block_id].graph(), &renewed, &traces)
        } else if layered_reborrow_loops.contains(&block_id) {
            exit.covers_layered_reborrow_backedge(block_id, &entries[&block_id].graph(), &renewed, &borrowck)
        } else if cursor_loops.contains(&block_id) {
            exit.covers_cursor_loop_backedge(block_id, &entries[&block_id].graph(), &renewed, &borrowck, &program)
        } else if moved_field_loops.contains(&block_id) {
            exit.covers_moved_field_backedge(block_id, pred, &entries[&block_id].graph(), &renewed, &traces, &program, &loops).is_some()
        } else if plain_call_loops.contains(&block_id) {
            exit.covers_plain_call_backedge(
                block_id, &entries[&block_id].graph(), &renewed, &traces,
                &program, &borrowck, &loans,
            )
        } else { exit.covers_loop_backedge(
            block_id, &entries[&block_id].graph(), &renewed, &borrowck, &traces,
            call_carried_aggregates.get(&block_id).copied(),
        ) };
        if !covered {
            return Err(input::unsupported(
                "loop-carried borrow requires a loop abstraction",
            )
            .at(Location {
                block: block_id,
                statement_index: 0,
            }));
        }
    }
    let selected_checkpoint_arm = |pred, target| {
        let successors = program.blocks[&pred].successors.len();
        let erased_jump = successors > 1 && program.blocks[&target].predecessors.len() == 1
            && matches!(checkpoints.get(&(pred, target)).map(|points| points.as_slice()),
                Some([point]) if point.terminator && point.mir_origin.1 == 0);
        erased_jump.then(|| BranchChoices { from: pred, chosen: BTreeSet::from([target]), successors })
    };
    for (target, incoming) in &mut incoming_traces {
        if loops.requirements.contains_key(target) {
            incoming.retain(|edge| edge.predecessor.is_none());
            for &pred in &program.blocks[target].predecessors {
                let route = (pred, *target);
                let (mut bridge, exit) = if let Some(points) = checkpoints.get(&route) {
                    let mut edge_state = exits[&pred].clone();
                    edge_state.take_branch(pred, *target, program.blocks[&pred].successors.len());
                    let mut prefix = replay_edge(&mut edge_state, route, points, live_on_erased_edge(*target), &borrowck, &loops)?;
                    let (mut bridge, exit) = edge_state.loop_bridge(pred, *target, &entries[target])?;
                    prefix.append(&mut bridge.actions);
                    bridge.actions = prefix;
                    (bridge, exit)
                } else {
                    exits[&pred].loop_bridge(pred, *target, &entries[target])?
                };
                let arm = selected_checkpoint_arm(pred, *target);
                exits[&pred].bridge_loop_abstractions(&entries[target], &mut bridge, arm.as_ref(), exit);
                incoming.push(bridge);
            }
        } else {
            for edge in incoming {
                if let Some(pred) = edge.predecessor {
                    let arm = selected_checkpoint_arm(pred, *target);
                    exits[&pred].bridge_loop_abstractions(&entries[target], edge, arm.as_ref(), None);
                }
            }
        }
    }
    let blocks = program
        .blocks
        .iter()
        .map(|(&id, block)| BlockResult {
            unwind: match body.body[id].terminator.kind {
                u::TerminatorKind::Drop { on_unwind, .. }
                | u::TerminatorKind::Assert { on_unwind, .. }
                | u::TerminatorKind::Call { on_unwind, .. } => Some(on_unwind),
                _ => None,
            },
            block: id,
            successors: block.successors.clone(),
            incoming: incoming_traces.remove(&id).unwrap(),
            entry: entries[&id].graph(),
            exit: exits[&id].graph(),
        })
        .collect();
    Ok(Analysis {
        arguments: (1..=body.locals.arg_count)
            .map(charon_lib::ast::LocalId::from)
            .collect(),
        return_place: Place::Local(charon_lib::ast::LocalId::ZERO),
        loans,
        unindexed_shared_reborrows: borrowck.unindexed_shared_reborrows,
        reference_regions: facts.reference_regions.clone(),
        outlives: facts.outlives.iter().filter(|pair| {
            !borrowck.auxiliary_static_anchor
                || pair.longer != NLL_STATIC_REGION_VID && pair.shorter != NLL_STATIC_REGION_VID
        }).cloned().collect(),
        locals: program.locals.clone(),
        strings: program.strings.clone(),
        byte_strings: program.byte_strings.clone(),
        points: traces.into_values().flatten().collect(),
        blocks,
    })
}
