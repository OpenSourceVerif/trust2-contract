//! Owned projection trees must agree before their capabilities can be compared.
//! A borrow graph is a may-state. Remember the incoming CFG edges that make each
//! non-universal edge valid, so the next consumer can recover the borrow's origin.
use super::*;

mod borrowed_referents;
mod call_loop_cut;
mod carried_aggregate;
mod guarded_remote;
mod cursor_loops;
mod guarded_loops;
mod layered_reborrows;
mod moved_fields;
mod field_backedge;
mod polonius_reborrow;
mod remote_aggregates;
mod read_sources;
use read_sources::{DependencyFrame, ReadSources};

fn mir_loop_head(
    head: u::BlockId,
    program: &input::Program,
    borrowck: &borrowck::BorrowContext<'_>,
) -> Option<u32> {
    let mut predecessors = program.blocks[&head].predecessors.iter().map(|&block| {
        let statement_index = program.blocks[&block].operations.len() - 1;
        u32::try_from(borrowck.point(Location { block, statement_index }).mir_goto_target?).ok()
    });
    let target = predecessors.next()??;
    predecessors.all(|other| other == Some(target)).then_some(target)
}

/// A single argument flow followed by a whole-local move needs at most two
/// borrow edges before the cut. Deeper preheaders may have grown the MIR map.
fn has_small_remote_preheader(
    program: &input::Program,
    entry_edges: &[Edge],
    head: u::BlockId,
    argument: LocalId,
    destination: Place,
) -> bool {
    let entry = &program.blocks[&u::START_BLOCK_ID];
    if entry.successors != [head]
        || !matches!(entry_edges, [Edge::InitialBorrowFlow { argument: root, .. }] if *root == argument)
    {
        return false;
    }
    let mut moves = 0;
    let simple = entry.operations.iter().all(|op| match op {
        Operation::Allocate(_) | Operation::Nop | Operation::Goto => true,
        Operation::Assign(Place::Local(_), Rhs::Aggregate(operands) | Rhs::Closure(operands)) => operands.is_empty(),
        Operation::Assign(to, Rhs::Use(Operand::Move(Place::Local(from))))
            if *to == destination && *from == argument => {
                moves += 1;
                true
            }
        _ => false,
    });
    simple && moves == 1
}

impl<'a> State<'a> {
    /// Replace a unique remote-root cut at a live, mutated reference slot.
    /// Keep more complex cuts for the general loop abstraction.
    pub fn summarize_remote_loop(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        let location = Location { block: head, statement_index: 0 };
        if !borrowck.point(location).before.is_empty()
            || !self.graph.edge_conditions.is_empty()
            || !self.validity.0.is_empty()
            || self.graph.edges.iter().any(|e| !matches!(e, Edge::InitialBorrowFlow { .. }))
        {
            return;
        }
        let mut roots = BTreeMap::new();
        for (&place, &read) in usages {
            if read { continue; }
            let Place::Local(argument) = place else { return };
            if !self.references.contains_key(&argument) { return; }
            let to = self.current_projection(argument);
            if self.place_projections(place) != [to]
                || !borrowck.projection_outlives(to, to)
                || self.graph.capability(place) != Some(Capability::Exclusive)
                || !self.graph.is_leaf(Node::Place(place))
            {
                return;
            }
            let initial = Edge::InitialBorrowFlow { argument, to };
            if !self.graph.edges.contains(&initial)
                || self.graph.edges.iter().any(|edge| edge != &initial &&
                    (edge.sources().contains(&Node::LifetimeProjection(to))
                    || edge.targets().contains(&Node::LifetimeProjection(to))))
            { return; }
            // Another live remote root that outlives this blocker requires
            // an additional RP-to-RP edge in the abstraction.
            if self.graph.edges.iter().any(|edge| {
                matches!(edge, Edge::InitialBorrowFlow { argument: other, to: projection }
                    if *other != argument && usages.keys().any(|p| p.local() == *other)
                    && borrowck.projection_outlives(*projection, to))
            }) { return; }
            roots.insert(argument, to);
        }
        if roots.len() != 1 { return; }
        self.graph.relabel_edges(|edge| {
            if let Edge::InitialBorrowFlow { argument, to } = *edge
                && roots.get(&argument) == Some(&to)
            {
                *edge = Edge::LoopAbstraction { head, argument, source_region: None, to };
            }
        });
    }

    /// Replace each isolated chain from a moved argument with a loop cut.
    /// Independent dependencies elsewhere in the header stay in place.
    pub fn summarize_moved_remote_loop(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        program: &input::Program,
        entry: &Self,
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        let location = Location { block: head, statement_index: 0 };
        if !self.validity.0.is_empty() {
            return;
        }
        let mut cuts_by_source = BTreeMap::new();
        let mut consumed = BTreeSet::new();
        for (index, edge) in self.graph.edges.iter().enumerate() {
            let Edge::InitialBorrowFlow { argument, to: root } = *edge else {
                continue;
            };
            if root.reference != argument
                || root.base != ProjectionBase::Local
                || root.base_label.is_none() || root.label.is_some()
                || self.graph.condition(edge).is_some()
                || !self.references.get(&argument).is_some_and(|info| info.kind == BorrowKind::Mutable)
                || self.place_projections(Place::Local(argument)).len() != 1
            {
                continue;
            }
            let Some((current, path)) = self.isolated_remote_moves(index, root) else {
                continue;
            };
            if usages.get(&current.place()) != Some(&false)
                || current.reference == argument
                || self.place_projections(current.place()) != [current]
                || self.graph.capability(current.place()) != Some(Capability::Exclusive)
                || !borrowck.projection_outlives(root, current)
                || borrowck.projection_has_live_loan(current, location)
            {
                continue;
            }
            let cut = |to| Edge::LoopAbstraction { head, argument, source_region: Some(root.region), to };
            let mut cuts = Vec::new();
            if path.len() == self.graph.edges.len() {
                // Preserve the additional outlives outputs of the existing
                // isolated graph rule. With separate components, each source
                // proves its own output and leaves the other edges intact.
                for (&place, &read) in usages {
                    if read { continue; }
                    for output in self.place_projections(place) {
                        if !matches!(place, Place::Local(_))
                            || self.graph.capability(place) != Some(Capability::Exclusive)
                        {
                            return;
                        }
                        if borrowck.projection_outlives(root, output)
                            && !borrowck.projection_has_live_loan(output, location)
                        {
                            cuts.push(cut(output));
                        }
                    }
                }
                if path.len() == 2
                    && has_small_remote_preheader(program, &entry.graph.edges, head, argument, current.place())
                    && let Ok(pair) = <&mut [Edge; 2]>::try_from(cuts.as_mut_slice())
                    && let Some(mir_head) = mir_loop_head(head, program, borrowck)
                    && let Some(argument) = borrowck.unique_mir_local(argument)
                {
                    let _ = call_order::order_isolated_remote_cut(pair, mir_head, argument, |edge| {
                        let Edge::LoopAbstraction { to, .. } = edge else { return None };
                        let local = borrowck.unique_mir_local(to.reference)?;
                        let slot = self.place_projections(to.place()).iter().position(|p| p == to)?;
                        Some((local, slot))
                    });
                }
            } else {
                cuts.push(cut(current));
            }
            consumed.extend(path);
            cuts_by_source.insert(index, cuts);
        }
        if !consumed.is_empty() {
            self.graph.edges = self.graph.edges.iter().enumerate().flat_map(|(index, edge)| {
                cuts_by_source.remove(&index).unwrap_or_else(|| {
                    if consumed.contains(&index) { vec![] } else { vec![edge.clone()] }
                })
            }).collect();
        }
    }

    fn isolated_remote_moves(
        &self,
        initial: usize,
        root: LifetimeProjection,
    ) -> Option<(LifetimeProjection, BTreeSet<usize>)> {
        let mut path = BTreeSet::from([initial]);
        let mut previous = initial;
        let mut current = root;
        loop {
            let place_node = Node::at(current.place(), current.base_label);
            let mut adjacent = self.graph.edges.iter().enumerate().filter(|(i, edge)| {
                *i != previous
                    && edge.sources().into_iter().chain(edge.targets()).any(|node| {
                        if let Node::LifetimeProjection(p) = node {
                            // An expansion label can change without changing
                            // the identity of the stored reference value.
                            p.place() == current.place()
                                && p.region == current.region
                                && p.base_label == current.base_label
                        } else {
                            node == place_node
                        }
                    })
            });
            if current.base_label.is_none() {
                return (path.len() > 1 && adjacent.next().is_none()).then_some((current, path));
            }
            let (index, Edge::BorrowFlow { from, to, operand: OperandKind::Move }) = adjacent.next()? else {
                return None;
            };
            if *from != current || to.label.is_some() || to.base != ProjectionBase::Local
                || self.graph.condition(&self.graph.edges[index]).is_some()
                || adjacent.next().is_some() || !path.insert(index)
            {
                return None;
            }
            previous = index;
            current = *to;
        }
    }

    /// For a single loan of a region-free local, MIR place conflict
    /// reduces to identity. Its only candidate blocker must contain that loan.
    pub fn summarize_local_loop(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        let at = Location { block: head, statement_index: 0 };
        let [Edge::Borrow { location, borrowed: borrowed @ Place::Local(owner),
            assigned, borrowed_at: None, borrow_kind }] = self.graph.edges.as_slice() else { return };
        let (borrowed, assigned) = (*borrowed, *assigned);
        let expected_cap = match borrow_kind {
            BorrowKind::Mutable => None,
            BorrowKind::Shared => Some(Capability::Read),
            BorrowKind::TwoPhaseMutable | BorrowKind::FakeShallow => return,
        };
        let Some(loan) = borrowck.loan(*location) else { return };
        if self.graph.edge_conditions.is_empty() && self.validity.0.is_empty()
            && borrowck.point(at).before.as_slice() == [loan.id]
            && borrowck.loan_blocks_projection(loan, assigned, at)
            && !self.references.contains_key(owner) && self.place_projections(borrowed).is_empty()
            && self.graph.capability(borrowed) == expected_cap && self.initialized(borrowed)
            && !usages.keys().any(|place| place.local() == *owner)
            && usages.iter().filter(|(_, read)| !**read).map(|(p, _)| *p).eq([assigned.place()])
            && self.graph.capability(assigned.place()) == Some(Capability::Exclusive)
            && self.place_projections(assigned.place()) == [assigned]
        {
            self.graph.edges[0] = Edge::LocalLoopAbstraction { head, borrowed, borrowed_at: None, to: assigned };
        }
    }

    /// Preserve the expansion that reaches a live borrowed place, but cut
    /// the concrete loan when the same place supplies the next iteration.
    pub fn summarize_single_borrowed_root(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        let at = Location { block: head, statement_index: 0 };
        let [index] = borrowck.point(at).before.as_slice() else { return };
        if !self.graph.edge_conditions.is_empty() || !self.validity.0.is_empty() {
            return;
        }
        let mut borrows = self.graph.edges.iter().enumerate().filter(|(_, e)| matches!(e, Edge::Borrow { .. }));
        let Some((position, Edge::Borrow {
            location, borrowed, borrowed_at: None, assigned, borrow_kind: BorrowKind::Mutable,
        })) = borrows.next() else { return };
        let (borrowed, assigned) = (*borrowed, *assigned);
        let Some(loan) = borrowck.loan(*location) else { return };
        if borrows.next().is_some() || *index != loan.id
            || !self.borrowed(borrowed) || self.through_shared(borrowed)
            || !self.place_projections(borrowed).is_empty()
            || usages.keys().any(|place| place.local() == borrowed.local())
            || assigned.base_label.is_some() || assigned.label.is_some()
            || usages.get(&assigned.place()) != Some(&false)
            || self.place_projections(assigned.place()) != [assigned]
        {
            return;
        }
        let mut cuts = Vec::new();
        for (place, read) in usages {
            if *read { continue; }
            let projections = self.place_projections(*place);
            if projections.iter().any(|p| borrowck.loan_blocks_projection(loan, *p, at)) {
                if !matches!(place, Place::Local(_)) || projections.len() != 1
                    || self.graph.capability(*place) != Some(Capability::Exclusive)
                {
                    return;
                }
                cuts.push(Edge::LocalLoopAbstraction {
                    head, borrowed, borrowed_at: None, to: projections[0],
                });
            }
        }
        if cuts.iter().any(|edge| edge.targets().contains(&Node::LifetimeProjection(assigned))) {
            self.graph.edges.splice(position..position + 1, cuts);
        }
    }

    /// The preheader contributes one stack root and a later iteration a second
    /// one. Both loans have to block the same reference at the actual header.
    pub fn summarize_two_local_roots(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        program: &input::Program,
        arguments: usize,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        let at = Location { block: head, statement_index: 0 };
        let scope = &borrowck.point(at).before;
        let [first, second] = scope.as_slice() else { return };
        let [Edge::Borrow { location, borrowed: Place::Local(owner), assigned,
            borrowed_at: None, borrow_kind: BorrowKind::Mutable }] = self.graph.edges.as_slice() else { return };
        let assigned = *assigned;
        let (prior, next) = if loans[*first].reserve == *location { (&loans[*first], &loans[*second]) }
            else if loans[*second].reserve == *location { (&loans[*second], &loans[*first]) }
            else { return };
        let Place::Local(other) = next.borrowed else { return };
        let usages = &loops.requirements[&head];
        if !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty()
            || loops.members[&head].contains(&prior.reserve.block)
            || !loops.members[&head].contains(&next.reserve.block)
            || *owner == other || [*owner, other].contains(&assigned.reference)
            || next.kind != BorrowKind::Mutable
            || self.graph.capability(prior.borrowed).is_some()
            || self.graph.capability(next.borrowed) != Some(Capability::Exclusive)
            || self.graph.capability(assigned.place()) != Some(Capability::Exclusive)
            || self.place_projections(assigned.place()) != [assigned]
            || usages.len() != 2 || usages.get(&assigned.place()) != Some(&false)
            || usages.get(&next.borrowed) != Some(&false)
            || [prior, next].iter().any(|loan| !self.initialized(loan.borrowed)
                || !self.place_projections(loan.borrowed).is_empty()
                || !borrowck.loan(loan.reserve).is_some_and(|l| borrowck.loan_blocks_projection(l, assigned, at)))
        { return; }
        // The upstream cut reuses the preheader graph's hash table. Prove it
        // started empty and contained only the concrete loan before the cut.
        let entry = u::START_BLOCK_ID;
        let preheaders = program.blocks[&head].predecessors.iter().copied()
            .filter(|p| !loops.members[&head].contains(p));
        if !preheaders.eq([entry]) || prior.reserve.block != entry
            || (1..=arguments).any(|index| program.carries_regions(LocalId::from(index)))
            || program.blocks[&entry].operations.iter().enumerate().any(|(index, op)| {
                if index == prior.reserve.statement_index { return false; }
                match op {
                    Operation::Allocate(_) | Operation::Nop | Operation::Goto => false,
                    Operation::Assign(Place::Local(id), rhs) if !program.carries_regions(*id) =>
                        !matches!(rhs, Rhs::Use(Operand::Constant) | Rhs::Operands(_) | Rhs::Aggregate(_) | Rhs::Closure(_))
                        || op.operands().any(|arg| !matches!(arg, Operand::Constant)),
                    _ => true,
                }
            })
        { return; }
        let Some(mir_head) = mir_loop_head(head, program, borrowck) else { return };
        let owners = [*owner, other];
        let Some(roots) = call_order::ordered_local_loop_roots(owners, assigned.reference, mir_head, None, borrowck)
            else { return };
        // At the header only the two loop edges exist. Moving the reference
        // first labels both, then adds its Move edge. A singleton call adds the
        // fourth edge. No other graph insertions can perturb this table.
        let mut steps = program.blocks[&head].operations.iter().enumerate()
            .filter(|(_, op)| !matches!(op, Operation::Allocate(_) | Operation::Nop));
        let Some((index, Operation::Assign(Place::Local(temp), Rhs::Use(Operand::Move(source))))) = steps.next()
            else { return };
        let Some((_, Operation::Assign(Place::Local(output), Rhs::Call { arguments, .. }))) = steps.next()
            else { return };
        if *source != assigned.place() || steps.next().is_some()
            || !matches!(arguments.as_slice(), [Operand::Move(Place::Local(arg))] if arg == temp)
            || [*temp,*output].iter().any(|id| self.place_projections(Place::Local(*id)).len() != 1)
            || program.blocks[&head].successors.len() != 1
        { return; }
        let moved = Location { block: head, statement_index: index };
        let Some(pack_order) = call_order::ordered_local_loop_roots(owners, assigned.reference, mir_head, Some(moved), borrowck)
            else { return };
        self.loop_move_order = Some((head, moved, pack_order));
        self.graph.set_capability(next.borrowed, None);
        self.graph.edges = roots.into_iter().map(|root| Edge::LocalLoopAbstraction {
            head, borrowed: Place::Local(root), borrowed_at: None, to: assigned,
        }).collect();
    }

    /// Replace a chain from a mutable cursor's field to a loop-carried reference.
    /// The header keeps the cursor dereference and the sibling fields.
    pub fn summarize_loop_carried_field(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        if !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty() {
            return;
        }
        let at = Location { block: head, statement_index: 0 };
        let usages = &loops.requirements[&head];
        for (&place, &read) in usages {
            if read || !matches!(place, Place::Local(_))
                || self.graph.capability(place) != Some(Capability::Exclusive)
            {
                continue;
            }
            let [output] = self.place_projections(place)[..] else { continue };
            let Some((field, root, path)) = self.loop_field_loan_chain(output) else { continue };
            let parent = field.local();
            let referent = Place::Deref(parent);
            if output.reference == parent
                || usages.get(&Place::Local(parent)) != Some(&false)
                || self.through_shared(referent)
                || !self.place_projections(referent).is_empty()
                || self.locals[parent.index()].field(field).map(|f| f.parent) != Some(referent)
                || !self.place_projections(field).is_empty()
            {
                continue;
            }
            let Edge::Borrow { location, .. } = self.graph.edges[root] else { unreachable!() };
            let scope = &borrowck.point(at).before;
            let blocks_output = |loan: &AnalysisLoan| {
                borrowck.loan(loan.reserve)
                    .is_some_and(|fact| borrowck.loan_blocks_projection(fact, output, at))
            };
            if !scope.iter().any(|&id| {
                loans[id].reserve == location && blocks_output(&loans[id])
                    && !loops.members[&head].contains(&location.block)
            }) || !scope.iter().any(|&id| {
                let loan = &loans[id];
                loan.kind == BorrowKind::Mutable && loan.borrowed == field
                    && loops.members[&head].contains(&loan.reserve.block) && blocks_output(loan)
            }) {
                continue;
            }
            let Some(parent_node) = self.graph.edges.iter().find_map(|edge| match edge {
                Edge::Deref { projection, .. } if projection.place() == Place::Local(parent)
                    && projection.base_label.is_none() => Some(Node::LifetimeProjection(*projection)),
                _ => None,
            }) else { continue };
            let Some(Edge::Borrow { assigned, borrow_kind: BorrowKind::Mutable, .. }) =
                self.unique_backedge_dependency(parent_node)
            else { continue };
            let old_parent = *assigned;
            if self.graph.edges.iter().filter(|edge| edge.sources().contains(&parent_node)).count() != 1 {
                continue;
            }
            let Ok(owners) = self.place_owners(referent) else { continue };
            if owners.len() != 1 || !owners.iter().all(|owner| {
                matches!(owner, Owner::Caller(_)) && self.owner_initialized(*owner)
            }) {
                continue;
            }
            // Label the predecessor's pointer only. The deref is the view of
            // the cursor in the next iteration, with its own storage identity.
            self.loop_referents.insert((head, parent, None));
            self.graph.relabel_edges(|edge| {
                if let Edge::Borrow { assigned, .. } = edge
                    && *assigned == old_parent
                {
                    assigned.base_label = Some(ValueSnapshot::BeforeJoin { before_join: head });
                }
            });
            self.graph.edges = self.graph.edges.iter().enumerate().filter_map(|(index, edge)| {
                if index == root {
                    Some(Edge::LocalLoopAbstraction { head, borrowed: field, borrowed_at: None, to: output })
                } else {
                    (!path.contains(&index)).then(|| edge.clone())
                }
            }).collect();
        }
    }

    fn loop_field_loan_chain(&self, output: LifetimeProjection) -> Option<(Place, usize, BTreeSet<usize>)> {
        let target = Node::LifetimeProjection(output);
        let mut node = target;
        let mut path = BTreeSet::new();
        loop {
            let edge = self.unique_backedge_dependency(node)?;
            let index = self.graph.edges.iter().position(|candidate| candidate == edge)?;
            if !path.insert(index) {
                return None;
            }
            node = match edge {
                Edge::Borrow { borrowed: field @ Place::Field { .. }, borrowed_at: None,
                    borrow_kind: BorrowKind::Mutable, .. } if self.borrowed(*field) => {
                    // Every removed node except the retained endpoints belongs
                    // exclusively to this chain, including the local slot on
                    // a historical dereference.
                    let root = Node::Place(*field);
                    let isolated = path.iter().all(|&position| {
                        let removed = &self.graph.edges[position];
                        removed.sources().into_iter().chain(removed.targets()).all(|node| {
                            (position == index && node == root) ||
                            self.graph.edges.iter().enumerate().all(|(other, edge)| {
                                path.contains(&other)
                                    || !edge.sources().contains(&node)
                                    && (node == target || !edge.targets().contains(&node))
                            })
                        })
                    });
                    return isolated.then_some((*field, index, path));
                }
                Edge::Borrow { borrowed, borrow_kind: BorrowKind::Mutable, .. }
                    if self.borrowed(*borrowed) => edge.sources()[0],
                Edge::Deref { projection, .. } => Node::LifetimeProjection(*projection),
                Edge::BorrowFlow { from, operand: OperandKind::Move, .. } => Node::LifetimeProjection(*from),
                _ => return None,
            };
        }
    }

    /// A preheader may feed an aggregate slot through call summaries and moves.
    /// Retain the borrowed place as the loop source and remove only that path.
    pub fn summarize_call_borrowed_aggregate(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<LifetimeProjection> {
        if !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty() {
            return None;
        }
        let at = Location { block: head, statement_index: 0 };
        let [active_loan] = borrowck.point(at).before.as_slice() else { return None };
        let mut outputs = usages.iter().filter(|(_, read)| !**read)
            .flat_map(|(&place, _)| self.place_projections(place));
        let output = outputs.next()?;
        if outputs.next().is_some() || output.base != ProjectionBase::Local
            || self.references.contains_key(&output.reference)
            || self.graph.capability(output.place()) != Some(Capability::Exclusive)
        {
            return None;
        }
        let target = Node::LifetimeProjection(output);
        let mut node = target;
        let mut path = BTreeSet::new();
        let mut saw_call = false;
        let (borrowed, cut_index) = loop {
            let edge = self.unique_backedge_dependency(node)?;
            let index = self.graph.edges.iter().position(|e| e == edge).unwrap();
            if !path.insert(index) {
                return None;
            }
            match edge {
                Edge::BorrowFlow { from, operand: OperandKind::Move, .. } =>
                    node = Node::LifetimeProjection(*from),
                Edge::CallAbstraction { from, to, .. } if from.len() == 1 && to.len() == 1 => {
                    let Some(CallInput::Place(input)) = from.first() else { return None };
                    node = Node::LifetimeProjection(*input);
                    saw_call = true;
                }
                Edge::Borrow { location, borrowed, borrowed_at: None, borrow_kind: BorrowKind::Shared, .. } => {
                    if !saw_call || !self.borrowed(*borrowed)
                        || self.graph.capability(*borrowed) != Some(Capability::Read)
                        || !self.place_projections(*borrowed).is_empty()
                        || usages.keys().any(|p| p.local() == borrowed.local())
                        || !borrowck.loan(*location).is_some_and(|loan| {
                            loan.id == *active_loan && borrowck.loan_blocks_projection(loan, output, at)
                        })
                    {
                        return None;
                    }
                    break (*borrowed, index);
                }
                _ => return None,
            }
        };
        let root = Node::Place(borrowed);
        let internal: BTreeSet<_> = path.iter().flat_map(|&i| {
            let edge = &self.graph.edges[i];
            edge.sources().into_iter().chain(edge.targets())
        }).filter(|node| *node != root && *node != target).collect();
        if self.graph.edges.iter().enumerate().any(|(i, edge)| {
            !path.contains(&i) && edge.sources().into_iter().chain(edge.targets())
                .any(|node| internal.contains(&node) || node == target)
        }) {
            return None;
        }
        let cut = Edge::LocalLoopAbstraction { head, borrowed, borrowed_at: None, to: output };
        self.graph.edges = self.graph.edges.iter().enumerate().filter_map(|(i, edge)| {
            if i == cut_index {
                Some(cut.clone())
            } else {
                (!path.contains(&i)).then(|| edge.clone())
            }
        }).collect();
        Some(output)
    }

    /// Check the cut against the actual backedge. Every regenerated dependency
    /// must lie on the chain from the header root to its next reference value.
    pub fn covers_loop_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        borrowck: &borrowck::BorrowContext<'_>,
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
        call_carried_aggregate: Option<LifetimeProjection>,
    ) -> bool {
        if let Some(covered) = self.guarded_loop_backedge(head, header, renewed, traces) {
            return covered;
        }
        if self.covers_shared_traversal(head, header, renewed, borrowck) {
            return true;
        }
        let Some((referent_outputs, mut covered)) =
            self.borrowed_referent_backedge_dependencies(head, header, borrowck)
        else { return false };
        for invariant in &header.edges {
            let expected = match invariant {
                Edge::LoopAbstraction { head: at, to, .. } | Edge::LocalLoopAbstraction { head: at, to, .. }
                    if *at == head => *to,
                _ => continue,
            };
            if referent_outputs.contains(&expected) { continue; }
            if call_carried_aggregate == Some(expected) {
                let Some(edges) = self.aggregate_backedge_dependencies(expected, traces, None, |edge| {
                    let Edge::LocalLoopAbstraction { to, .. } = edge else { return None };
                    let mut normalized = edge.clone();
                    normalized.rename_projection(*to, LifetimeProjection { label: None, ..*to });
                    Some(&normalized == invariant)
                })
                else { return false };
                covered.extend(edges);
                continue;
            }
            let mut node = Node::LifetimeProjection(expected);
            let mut chain = BTreeSet::new();
            let projected_root = match invariant {
                Edge::LocalLoopAbstraction { borrowed: field @ Place::Field { .. }, borrowed_at: None, .. }
                    if self.loop_referents.iter().any(|&(h, id, _)| h == head && id == field.local()) =>
                        Some(*field),
                _ => None,
            };
            let mut crossed_projected_root = false;
            loop {
                if !chain.insert(node) { return false; }
                if crossed_projected_root
                    && let Node::LifetimeProjection(projection) = node
                    && projection.reference == projected_root.unwrap().local()
                    && projection.base_label.is_some()
                    && self.is_loop_referent(projection)
                    && self.loop_referents.contains(&(head, projection.reference, projection.base_label))
                {
                    break;
                }
                let Some(next) = self.unique_backedge_dependency(node) else { return false };
                let mut current = next.clone();
                if let Edge::LoopAbstraction { to, .. } | Edge::LocalLoopAbstraction { to, .. } = &mut current {
                    // Only snapshots on the reference value may advance during one iteration.
                    to.label = None;
                    to.base_label = None;
                    // Another loop output may reach the same root through a move
                    // or reborrow. The original cut and its source must agree.
                    if crossed_projected_root || !header.edges.contains(&current)
                        || current.sources() != invariant.sources()
                    {
                        return false;
                    }
                    break;
                }
                covered.insert(next);
                if let Some(root) = projected_root
                    && let Edge::Borrow { borrowed, borrowed_at: None, location, borrow_kind: BorrowKind::Mutable, .. } = next
                    && *borrowed == root
                {
                    let at = Location { block: head, statement_index: 0 };
                    if crossed_projected_root || !borrowck.loan(*location).is_some_and(|loan| {
                        borrowck.point(at).before.contains(&loan.id)
                            && borrowck.loan_blocks_projection(loan, expected, at)
                    }) {
                        return false;
                    }
                    crossed_projected_root = true;
                }
                if let Edge::Borrow { borrowed: place @ Place::Local(_), borrowed_at: None, location, .. } = next {
                    // This execution can return through a different root from
                    // the preheader. The concrete loan witnesses that root.
                    let at = Location { block: head, statement_index: 0 };
                    let accepted = header.edges.iter().any(|edge| matches!(edge,
                        Edge::LocalLoopAbstraction { head: h, borrowed, borrowed_at: None, to }
                        if *h == head && borrowed == place && *to == expected));
                    if projected_root.is_some() || !accepted || !borrowck.loan(*location).is_some_and(|loan|
                        borrowck.point(at).before.contains(&loan.id)
                        && borrowck.loan_blocks_projection(loan, expected, at))
                    { return false; }
                    break;
                }
                node = match next {
                    Edge::Deref { projection, .. } => Node::LifetimeProjection(*projection),
                    Edge::BorrowFlow { from, operand: OperandKind::Copy | OperandKind::Move | OperandKind::Aggregate { .. }, .. } =>
                        Node::LifetimeProjection(*from),
                    Edge::Borrow { borrowed, .. } if self.borrowed(*borrowed) => next.sources()[0],
                    Edge::BorrowExpansion { base, .. } if self.borrowed(*base) => {
                        // The target's exact place and historical stamp selected
                        // this edge. Projecting into a field or box keeps its owner.
                        next.sources()[0]
                    }
                    Edge::CallAbstraction { from, to, .. } if from.len() == 1 && to.len() == 1 =>
                        from.first().unwrap().node(),
                    _ => return false,
                };
            }
        }
        renewed.iter().all(|e| covered.contains(e))
    }

    /// Validate every contributor to the updated aggregate projection against
    /// the same invariant. A call's consumed operand may remain as a future
    /// source after the call edge is packed. When that happens, check the
    /// writeback in the saved post-call state for that precise operand value.
    fn aggregate_backedge_dependencies<'proof>(
        &'proof self,
        output: LifetimeProjection,
        traces: &'proof BTreeMap<u::BlockId, Vec<PointResult>>,
        read_sources: Option<&ReadSources>,
        accepts_cut: impl Fn(&Edge) -> Option<bool>,
    ) -> Option<BTreeSet<&'proof Edge>> {
        let mut pending = vec![(None::<DependencyFrame>, output, false)];
        let mut visiting = BTreeSet::new();
        let mut checked = BTreeSet::new();
        let mut used = BTreeSet::new();
        while let Some((archive, projection, done)) = pending.pop() {
            let key = (archive, projection);
            if done {
                visiting.remove(&key);
                checked.insert(key);
                continue;
            }
            if checked.contains(&key) {
                continue;
            }
            if !visiting.insert(key) {
                return None;
            }
            pending.push((archive, projection, true));
            let graph = if let Some(frame) = archive {
                frame.graph(traces)?
            } else {
                &self.graph
            };
            let node = Node::LifetimeProjection(projection);
            let mut incoming = graph.edges.iter().filter(|edge| edge.targets().contains(&node)).peekable();
            if incoming.peek().is_none() {
                if archive.is_none() && let Some(&(frame, supplier)) = read_sources.and_then(|r| r.get(&projection)) {
                    pending.push((Some(frame), supplier, false));
                    continue;
                }
                let Some(ValueSnapshot::Before(moved)) = projection.base_label else { return None };
                if moved.phase != EvalStmtPhase::PostOperands || projection.label.is_some() {
                    return None;
                }
                let point = traces.get(&moved.location.block)?.get(moved.location.statement_index)?;
                let written_back = LifetimeProjection {
                    label: Some(ProjectionLabel::After { after_block: moved.location.block }),
                    ..projection
                };
                if !point.after().edges.iter().any(|edge| matches!(edge,
                    Edge::CallAbstraction { location, to, .. }
                    if *location == moved.location && to.contains(&written_back)))
                {
                    return None;
                }
                pending.push((Some(DependencyFrame::AfterCall(moved.location)), written_back, false));
                continue;
            }
            for edge in incoming {
                if !self.dependency_holds(graph, edge) {
                    return None;
                }
                used.insert(edge);
                if let Some(accepted) = accepts_cut(edge) {
                    if !accepted {
                        return None;
                    }
                    continue;
                }
                match edge {
                    Edge::BorrowFlow {
                        from,
                        operand: OperandKind::Move | OperandKind::Copy | OperandKind::Future(_)
                            | OperandKind::Aggregate { .. }
                            | OperandKind::BorrowOutlives { regions_equal: true },
                        ..
                    } | Edge::ProjectionExpansion { from, .. } => {
                        pending.push((archive, *from, false));
                    }
                    Edge::Borrow { borrowed, borrowed_at, .. } if borrowed.deref_parent().is_some() => {
                        let mut dereferences = graph.edges.iter().filter_map(|edge| match edge {
                            Edge::Deref { projection, .. }
                                if projection.referent() == *borrowed
                                    && projection.base_label == *borrowed_at
                                    && self.dependency_holds(graph, edge) => Some(*projection),
                            _ => None,
                        });
                        let source = dereferences.next()?;
                        if dereferences.next().is_some() {
                            return None;
                        }
                        pending.push((archive, source, false));
                    }
                    Edge::CallAbstraction { from, .. } if !from.is_empty() => {
                        for input in from {
                            let CallInput::Place(input) = input else { return None };
                            pending.push((archive, *input, false));
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(used)
    }

    // Each execution reaching this backedge must satisfy the chosen dependency.
    fn unique_backedge_dependency(&self, node: Node) -> Option<&Edge> {
        let mut incoming = self.graph.edges.iter().filter(|e| e.targets().contains(&node));
        let edge = incoming.next()?;
        (incoming.next().is_none() && self.dependency_holds(&self.graph, edge)).then_some(edge)
    }

    fn dependency_holds(&self, graph: &Graph, edge: &Edge) -> bool {
        graph.condition(edge).is_none_or(|conditions| {
            conditions.0.iter().all(|guard| self.validity.0.iter().any(|path| {
                path.from == guard.from && path.chosen.is_subset(&guard.chosen)
            }))
        })
    }

    /// A shared traversal preserves its preheader origin. A backedge can
    /// advance the value through a field or a call without changing that
    /// origin. Check the concrete path and its guards before reusing the cut.
    fn covers_shared_traversal(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> bool {
        let at = Location {
            block: head,
            statement_index: 0,
        };
        if renewed.is_empty()
            || !borrowck.point(at).before.is_empty()
            || !header.edge_conditions.is_empty()
        {
            return false;
        }
        let mut covered = BTreeSet::new();
        for edge in &header.edges {
            let Edge::BorrowFlow {
                from,
                to,
                operand: OperandKind::Copy,
            } = edge
            else {
                continue;
            };
            let current = Node::LifetimeProjection(*to);
            if to.base != ProjectionBase::Local
                || to.base_label.is_some()
                || to.label.is_some()
                || !self.shared_traversal_pointer(*to)
                || !self.shared_traversal_pointer(*from)
                || self.place_projections(to.place()) != [*to]
                || self.graph.capability(to.place()) != Some(Capability::Exclusive)
                || !borrowck.projection_outlives(*from, *to)
                || !header
                    .edges
                    .iter()
                    .filter(|e| e.targets().contains(&current))
                    .eq([edge])
                || !self.shared_traversal_source_is_stable(header, *from)
            {
                continue;
            }
            if let Some(path) = self.shared_traversal_backedge(*from, *to) {
                covered.extend(path);
            }
        }
        renewed.iter().all(|edge| covered.contains(edge))
    }

    fn shared_traversal_pointer(&self, projection: LifetimeProjection) -> bool {
        match projection.place() {
            Place::Local(id) => self
                .references
                .get(&id)
                .is_some_and(|r| r.kind == BorrowKind::Shared && r.region == projection.region),
            place @ Place::Field {
                local,
                projection: field,
            } => {
                self.locals[local.index()]
                    .field(place)
                    .is_some_and(|f| f.region == Some(projection.region))
                    && self
                        .deref_types
                        .get(&Place::DerefField {
                            local,
                            projection: field,
                        })
                        .is_some_and(|ty| ty.dereferenced_kind == BorrowKind::Shared)
            }
            _ => false,
        }
    }

    fn shared_traversal_source_is_stable(
        &self,
        header: &Graph,
        source: LifetimeProjection,
    ) -> bool {
        let mut node = Node::LifetimeProjection(source);
        let mut visited = BTreeSet::new();
        while visited.insert(node) {
            let Some(edge) = self.unique_backedge_dependency(node) else {
                return false;
            };
            if !header
                .edges
                .iter()
                .filter(|e| e.targets().contains(&node))
                .eq([edge])
            {
                return false;
            }
            match edge {
                Edge::InitialBorrowFlow { argument, to } => return *argument == to.reference,
                Edge::ProjectionExpansion { from, .. } => node = Node::LifetimeProjection(*from),
                _ => return false,
            }
        }
        false
    }

    fn shared_traversal_backedge(
        &self,
        source: LifetimeProjection,
        current: LifetimeProjection,
    ) -> Option<BTreeSet<&Edge>> {
        let mut node = Node::LifetimeProjection(current);
        let mut visited = BTreeSet::new();
        let mut covered = BTreeSet::new();
        while visited.insert(node) {
            let next = self.unique_backedge_dependency(node)?;
            if let Edge::BorrowFlow {
                from,
                to,
                operand: OperandKind::Copy,
            } = next
                && *from == source
                && (LifetimeProjection {
                    base_label: None,
                    ..*to
                }) == current
            {
                return Some(covered);
            }
            covered.insert(next);
            node = match next {
                Edge::BorrowFlow {
                    from,
                    operand: OperandKind::Copy | OperandKind::Move,
                    ..
                } if self.shared_traversal_pointer(*from) => Node::LifetimeProjection(*from),
                Edge::Deref { projection, .. } if self.through_shared(projection.referent()) => {
                    Node::LifetimeProjection(*projection)
                }
                Edge::BorrowExpansion { base, .. } if self.through_shared(*base) => {
                    next.sources()[0]
                }
                Edge::Borrow {
                    borrow_kind: BorrowKind::Shared,
                    borrowed,
                    ..
                } if self.through_shared(*borrowed) => next.sources()[0],
                Edge::CallAbstraction { from, to, .. }
                    if from.len() == 1
                        && to.len() == 1
                        && matches!(from.first(), Some(CallInput::Place(p)) if self.shared_traversal_pointer(*p))
                        && to
                            .first()
                            .is_some_and(|p| self.shared_traversal_pointer(*p)) =>
                {
                    from.first()?.node()
                }
                _ => return None,
            };
        }
        None
    }

    /// Allocated -> Unallocated in MIR-PCG's owned join. Only the allocating
    /// predecessor retires its storage. Borrowed values survive under its label.
    fn retire_join_local(
        &mut self,
        local: LocalId,
        predecessor: u::BlockId,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let root = Place::Local(local);
        self.label_place(
            root,
            ValueSnapshot::After {
                after_block: predecessor,
            },
            true,
            false,
        );
        self.clear_referent_capabilities(local);
        for cap in self.graph.capabilities.clone() {
            if cap.place.local() == local && cap.capability > Capability::Write {
                self.emit(
                    Action::SetCapability {
                        place: cap.place,
                        from: Some(cap.capability),
                        to: Some(Capability::Write),
                        reason: CapabilityReason::StorageDead,
                    },
                    actions,
                )?;
            }
        }
        // LocalExpansions::collapse folds deepest first using the minimum
        // child capability, including R when every field is readable.
        let layout = &self.locals[local.index()];
        let mut expanded: Vec<_> = self
            .graph
            .expanded
            .iter()
            .copied()
            .filter(|p| p.local() == local)
            .collect();
        expanded.sort_by_key(|&base| {
            std::cmp::Reverse(
                std::iter::successors(Some(base), |&p| layout.field(p).map(|f| f.parent)).count(),
            )
        });
        for base in expanded {
            let fields = self.graph.expanded_children(base, layout);
            let mut capability = Capability::Exclusive;
            for field in &fields {
                let child = self
                    .graph
                    .capability(*field)
                    .ok_or_else(|| denied(*field, Capability::Write))?;
                if capability.permits(child) {
                    capability = child;
                } else if !child.permits(capability) {
                    return Err(input::unsupported(
                        "incomparable field capabilities at storage-dead join",
                    ));
                }
            }
            self.emit(
                Action::Collapse {
                    base,
                    fields,
                    capability,
                },
                actions,
            )?;
        }
        self.emit(Action::Deallocate { local }, actions)
    }

    fn align_shared_reads(incoming: &mut [(Option<u::BlockId>, Self)]) {
        // join_owned_places copies a leaf's shared-read permissions, including
        // its readable projections, onto every incoming side that permits a read.
        // This normalizes the states before their capability intersection.
        let mut read_projections: BTreeMap<Place, BTreeSet<Place>> = BTreeMap::new();
        for (_, state) in incoming.iter() {
            for c in &state.graph.capabilities {
                if c.capability != Capability::Read
                    || state.borrowed(c.place)
                    || state.graph.expanded.contains(&c.place)
                {
                    continue;
                }
                let layout = &state.locals[c.place.local().index()];
                let reads = read_projections.entry(c.place).or_default();
                reads.extend(state.graph.capabilities.iter().filter_map(|child| {
                    (child.capability == Capability::Read
                        && child.place.local() == c.place.local()
                        && layout.contains(c.place, child.place))
                    .then_some(child.place)
                }));
            }
        }
        for (_, state) in incoming {
            for (base, reads) in &read_projections {
                if !state.graph.expanded.contains(base)
                    && state
                        .graph
                        .capability(*base)
                        .is_some_and(|c| c.permits(Capability::Read))
                {
                    for &place in reads {
                        if state.graph.capability(place) != Some(Capability::Read) {
                            state.graph.set_capability(place, Some(Capability::Read));
                        }
                    }
                }
            }
        }
    }

    fn align_allocated_local(
        local: LocalId,
        incoming: &mut [(Option<u::BlockId>, Self)],
        traces: &mut [Incoming],
    ) -> Result<(), AnalysisError> {
        let shapes: BTreeSet<_> = incoming
            .iter()
            .flat_map(|(_, s)| &s.graph.expanded)
            .filter(|p| p.local() == local)
            .copied()
            .collect();
        let layout = &incoming[0].1.locals[local.index()];
        let mut collapsed = Vec::new();
        for base in shapes {
            if collapsed.iter().any(|root| layout.contains(*root, base)) {
                continue;
            }
            let guides: BTreeSet<_> = incoming
                .iter()
                .flat_map(|(_, state)| &state.graph.active_downcasts)
                .filter(|child| layout.field(**child).is_some_and(|f| f.parent == base))
                .copied()
                .collect();
            if guides.len() > 1 {
                return Err(input::unsupported("join of distinct active enum variants"));
            }
            let packed = incoming.iter().any(|(_, state)| !state.graph.expanded.contains(&base));
            let index_shapes: BTreeSet<_> = incoming.iter()
                .map(|(_, state)| state.graph.active_indices.iter()
                    .filter(|child| layout.field(**child).is_some_and(|f| f.parent == base))
                    .collect::<BTreeSet<_>>())
                .collect();
            if index_shapes.len() > 1 {
                return Err(input::unsupported("join needs reconciliation of owned index expansions"));
            }
            if !guides.is_empty() && packed && incoming.iter().any(|(_, state)| {
                state.graph.expanded.contains(&base) && state.graph.capability(base).is_none()
            }) {
                // A packed predecessor cannot promise which variant is initialized.
                // MIR-PCG weakens the exposed leaves on the expanded predecessor
                // before packing them; the other edge weakens the packed value.
                for ((_, state), trace) in incoming.iter_mut().zip(traces.iter_mut()) {
                    if !state.graph.expanded.contains(&base) {
                        if !state.graph.capability(base).is_some_and(|cap| cap.permits(Capability::Write)) {
                            return Err(input::unsupported("packed enum at join lacks write access"));
                        }
                        continue;
                    }
                    if state.graph.capability(base).is_some() {
                        return Err(input::unsupported("mixed borrowed and owned enum expansions at join"));
                    }
                    for cap in state.graph.capabilities.clone() {
                        if !layout.contains(base, cap.place) || state.borrowed(cap.place) {
                            continue;
                        }
                        if !cap.capability.permits(Capability::Write) {
                            return Err(input::unsupported("variant collapse at join requires a writable subtree"));
                        }
                        if cap.capability != Capability::Write {
                            state.set(cap.place, Some(Capability::Write), CapabilityReason::ControlFlowJoin, &mut trace.actions)?;
                        }
                    }
                    state.collapse(base, Capability::Write, None, &mut trace.actions)?;
                }
                collapsed.push(base);
                continue;
            }
            // A readable base can coexist with its readable owned expansion.
            // MIR-PCG joins against that base capability when expanding the
            // other side (JoinOwnedData::expand_from_place_with_caps).
            let read_target = incoming.iter().any(|(_, state)| {
                state.graph.expanded.contains(&base)
                    && state.graph.capability(base) == Some(Capability::Read)
            });
            for ((_, s), trace) in incoming.iter_mut().zip(traces.iter_mut()) {
                if !s.graph.expanded.contains(&base) {
                    let child = guides.first().copied().or_else(|| layout.children(base).next())
                        .ok_or_else(|| invalid("expanded place has no fields"))?;
                    s.expand_to(
                        child,
                        read_target.then_some(Capability::Read),
                        &mut trace.actions,
                    )?;
                }
            }
        }
        // Upstream join_owned_places preserves the old lent value on the
        // predecessor that still has R/e when another predecessor has W.
        let written: BTreeSet<_> = incoming
            .iter()
            .flat_map(|(_, state)| &state.graph.capabilities)
            .filter(|cap| {
                cap.place.local() == local
                    && cap.capability == Capability::Write
                    && !incoming[0].1.borrowed(cap.place)
            })
            .map(|cap| cap.place)
            .collect();
        for ((pred, state), trace) in incoming.iter_mut().zip(traces.iter_mut()) {
            for &place in &written {
                let current = state.graph.capability(place);
                if !matches!(
                    current,
                    Some(Capability::Read | Capability::ShallowExclusive)
                ) || state.graph.expanded.contains(&place)
                {
                    continue;
                }
                let Some(after_block) = *pred else {
                    continue;
                };
                // JoinObtainer labels borrowed values internally. The outgoing
                // resource actions are the regain (for R) and weakening.
                state.label_place(place, ValueSnapshot::After { after_block }, true, false);
                if current == Some(Capability::Read) {
                    state.set(
                        place,
                        Some(Capability::Exclusive),
                        CapabilityReason::RestoreUnblocked,
                        &mut trace.actions,
                    )?;
                }
                state.set(
                    place,
                    Some(Capability::Write),
                    CapabilityReason::ControlFlowJoin,
                    &mut trace.actions,
                )?;
            }
        }
        Ok(())
    }

    fn normalize_owned(
        incoming: &mut [(Option<u::BlockId>, Self)],
        traces: &mut [Incoming],
    ) -> Result<(), AnalysisError> {
        // Upstream emits structural repacks in local declaration order. A
        // residual capability weakening is computed only after all locals join.
        for index in 0..incoming[0].1.graph.owned.len() {
            let local = LocalId::from(index);
            if incoming.iter().all(|(_, s)| s.owned(local).allocated) {
                Self::align_allocated_local(local, incoming, traces)?;
            } else {
                for ((pred, state), trace) in incoming.iter_mut().zip(traces.iter_mut()) {
                    if state.owned(local).allocated {
                        let pred = pred.ok_or_else(|| {
                            input::unsupported(
                                "retiring entry storage requires a predecessor snapshot",
                            )
                        })?;
                        state.retire_join_local(local, pred, &mut trace.actions)?;
                    }
                }
            }
        }
        Self::align_shared_reads(incoming);
        Ok(())
    }

    fn weaken_owned_to(
        &mut self,
        target: &Graph,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        for c in self.graph.capabilities.clone() {
            if !self.borrowed(c.place)
                && let Some(to) = target.capability(c.place)
                && c.capability > to
            {
                self.set(
                    c.place,
                    Some(to),
                    CapabilityReason::ControlFlowJoin,
                    actions,
                )?;
            }
        }
        Ok(())
    }

    /// Emit the resource operations on the edge to the converged loop head.
    /// Preparing the invariant during fixpoint iteration also does internal
    /// capability checks; these checks are not successor actions in MIR-PCG.
    pub fn loop_bridge(
        &self,
        pred: u::BlockId,
        head: u::BlockId,
        target: &Self,
    ) -> Result<(Incoming, Option<Graph>), AnalysisError> {
        let mut sides = [(Some(pred), self.clone()), (Some(head), target.clone())];
        let mut traces = [pred, head].map(|b| Incoming {
            predecessor: Some(b),
            actions: vec![],
        });
        // Project products needed by the invariant before comparing owned
        // trees. Opening an enum on this edge would assume a variant the
        // predecessor has not selected; let normalization fold that subtree.
        let field_outputs: BTreeSet<_> = target.graph.edges.iter().filter_map(|edge| {
            let (Edge::LoopAbstraction { head: at, to, .. }
                | Edge::LocalLoopAbstraction { head: at, to, .. }) = *edge else { return None };
            let place = to.place();
            let layout = &self.locals[place.local().index()];
            let unopened_variant = layout.field_prefixes(place).any(|prefix| {
                layout.field(prefix).is_some_and(|field| matches!(field.projection, LayoutProjection::Downcast(_)))
                    && !self.graph.active_downcasts.contains(&prefix)
            });
            (at == head && matches!(place, Place::Field { .. }) && !target.borrowed(place) && !unopened_variant)
                .then_some(place)
        }).collect();
        for field in field_outputs {
            sides[0].1.expand_to(field, Some(Capability::Exclusive), &mut traces[0].actions)?;
        }
        Self::normalize_owned(&mut sides, &mut traces)?;
        let [(_, mut source), (_, normalized_target)] = sides;
        let [mut trace, _] = traces;
        source.weaken_owned_to(&normalized_target.graph, &mut trace.actions)?;

        let mut expansions = Vec::new();
        for edge in &target.graph.edges {
            let base = match edge {
                Edge::Deref {
                    projection, ..
                } if projection.base_label.is_none() => projection.place(),
                Edge::BorrowExpansion { base, at: None, .. } => *base,
                _ => continue,
            };
            let layout = &target.locals[base.local().index()];
            let depth = std::iter::successors(Some(base), |&p| {
                p.deref_parent().or_else(|| layout.field(p).map(|f| f.parent))
            })
            .count();
            expansions.push((depth, base, edge));
        }
        // MIR-PCG visits parents first and preserves the header graph's edge
        // traversal order for expansions at the same projection depth.
        expansions.sort_by_key(|(depth, _, _)| *depth);
        for (_, base, edge) in expansions {
            let reading = target.graph.capability(base) == Some(Capability::Read);
            let child_cap = if reading {
                Capability::Read
            } else {
                Capability::Exclusive
            };
            let mut when = target.graph.condition(edge).cloned().unwrap_or_default();
            when.0.retain(|b| b.from != pred);
            source.validity = when.clone();
            let first = trace.actions.len();
            let loop_label = ProjectionLabel::Loop { loop_head: head };
            let children = match edge {
                Edge::Deref { reference, projection: target_projection } => {
                    if source.graph.edges.iter().any(|e| matches!(e, Edge::Deref {projection, ..} if projection.place() == base && projection.base_label.is_none())) {continue;}
                    let referent = target_projection.referent();
                    let from = source.pointer_projection(base)?;
                    let mut projection = from;
                    if source.dereferenced_kind(referent) == BorrowKind::Mutable {
                        projection.label = Some(loop_label);
                    }
                    source.emit(
                        Action::add_edge(Edge::Deref {
                            reference: *reference,
                            projection,
                        }),
                        &mut trace.actions,
                    )?;
                    // PlaceObtainer records the new dereference edge before
                    // updating the capabilities of the reference and referent.
                    source.graph.set_capability(
                        base,
                        Some(if reading {
                            Capability::Read
                        } else {
                            Capability::ShallowExclusive
                        }),
                    );
                    source
                        .graph
                        .set_capability(referent, Some(child_cap));
                    if projection != from {
                        source.emit(
                            Action::label_projection(from, projection),
                            &mut trace.actions,
                        )?;
                    }
                    vec![referent]
                }
                Edge::BorrowExpansion { fields, .. } => {
                    if source.expansion_fields(base).next().is_some() {
                        continue;
                    }
                    if let Some(base_cap) = source.graph.capability(base) {
                        // The reference visitor's non-reference expansion
                        // inherits its source capability unless it is read-only.
                        let expanded = if reading { Capability::Read } else { base_cap };
                        source.graph.set_capability(base, reading.then_some(Capability::Read));
                        for &p in fields {
                            source.graph.set_capability(p, Some(expanded));
                        }
                    }
                    source.emit(Action::add_edge(edge.clone()), &mut trace.actions)?;
                    fields.clone()
                }
                _ => unreachable!(),
            };
            let label = (!source.through_shared(base)).then_some(loop_label);
            source.expand_borrowed_region_children(base, &children, None, label, &mut trace.actions)?;
            for applied in &mut trace.actions[first..] {
                if !when.0.is_empty() {
                    applied.condition = Some(when.clone());
                }
            }
        }
        // results::terminator appends abstractions independently of bridge().
        // Only a trailing dereference has a capability update between its
        // recorded insertion and that next action. A silent owned join in a
        // bridge with no actions must not change the abstraction's snapshot.
        let trailing_deref = trace.actions.last().is_some_and(|step| matches!(
            step.action, Action::AddEdge { edge: Edge::Deref { .. }, .. }
        ));
        Ok((trace, trailing_deref.then_some(source.graph)))
    }

    /// MIR-PCG results::terminator compares abstraction edges including their
    /// validity conditions after the ordinary owned/expansion bridge. When an
    /// empty jump is folded into the edge, selecting its arm precedes replaying
    /// that jump's own effects.
    pub fn bridge_loop_abstractions(
        &self,
        target: &Self,
        trace: &mut Incoming,
        arm_before_checkpoint: Option<&BranchChoices>,
        mut bridge_exit: Option<Graph>,
    ) {
        let record = |graph: &mut Graph, edge: &Edge, condition: Option<&ValidityConditions>| {
            if !graph.edges.contains(edge) {
                graph.edges.push(edge.clone());
            }
            graph.edge_conditions.retain(|old| &old.edge != edge);
            if let Some(branch_choices) = condition {
                graph.edge_conditions.push(EdgeCondition { edge: edge.clone(), branch_choices: branch_choices.clone() });
            }
            AppliedAction {
                before_action: Vec::new(),
                destination_initialization: None,
                condition: condition.cloned(),
                action: Action::add_edge(edge.clone()),
                after: graph.clone(),
            }
        };
        let mut prefix = Vec::new();
        let mut suffix = Vec::new();
        let mut before_checkpoint = arm_before_checkpoint.filter(|_| !trace.actions.is_empty()).map(|_| self.graph());
        let mut after_checkpoint = None;
        for edge in &target.graph.edges {
            if !matches!(edge, Edge::LoopAbstraction { .. } | Edge::LocalLoopAbstraction { .. } | Edge::ProjectionLoopAbstraction { .. }) {
                continue;
            }
            let condition = target.graph.condition(edge);
            if self.graph.edges.contains(edge) && self.graph.condition(edge) == condition {
                continue;
            }
            if let (Some(arm), Some(graph)) = (arm_before_checkpoint, &mut before_checkpoint)
                && self.graph.edges.contains(edge)
            {
                let mut selected = self.graph.condition(edge).cloned().unwrap_or_default();
                selected.select(arm);
                if condition == Some(&selected) && trace.actions.iter().all(|step| {
                    step.after.edges.contains(edge) && step.after.condition(edge) == condition
                }) {
                    prefix.push(record(graph, edge, condition));
                    continue;
                }
            }
            let graph = after_checkpoint.get_or_insert_with(|| {
                bridge_exit.take().unwrap_or_else(|| trace.actions.last().map_or_else(|| self.graph(), |step| step.after.clone()))
            });
            suffix.push(record(graph, edge, condition));
        }
        if !prefix.is_empty() {
            prefix.append(&mut trace.actions);
            trace.actions = prefix;
        }
        trace.actions.append(&mut suffix);
    }

    /// MIR-PCG's finish_join reconciles the local lifetime projections after
    /// merging the incoming borrow graphs. The incoming edges keep their own labels.
    pub fn apply_placeholder_labels(&mut self) {
        let projections = self.projections();
        for &future in &projections {
            if future.label == Some(ProjectionLabel::Future) {
                let current = LifetimeProjection { label: None, ..future };
                if projections.contains(&current) {
                    self.graph.relabel_edges(|edge| edge.rename_projection(current, future));
                }
            }
        }
    }

    pub fn merge(
        mut incoming: Vec<(Option<u::BlockId>, Self)>,
        loops: &loops::Loops,
        complete_acyclic_inputs: bool,
    ) -> Result<(Self, Vec<Incoming>), AnalysisError> {
        let mut traces: Vec<_> = incoming
            .iter()
            .map(|(predecessor, _)| Incoming {
                predecessor: *predecessor,
                actions: Vec::new(),
            })
            .collect();
        if incoming.len() == 1 {
            let mut state = incoming.pop().unwrap().1;
            if !complete_acyclic_inputs {
                state.pack_order = None;
            }
            return Ok((state, traces));
        }
        for (_, state) in &mut incoming {
            state.next_pack_initial_order = None;
        }
        Self::normalize_owned(&mut incoming, &mut traces)?;

        let mut result = incoming[0].1.clone();
        for (_, s) in &incoming[1..] {
            result.current_raw_addresses.retain(|id, origin| s.current_raw_addresses.get(id) == Some(origin));
            result.loop_referents.retain(|key| key.2.is_some() || s.loop_referents.contains(key));
            result.loop_referents.extend(s.loop_referents.iter().filter(|key| key.2.is_some()));
            result.independent_referents.extend(&s.independent_referents);
            result.packed_arguments.extend(&s.packed_arguments);
            for (&target, sources) in &s.packed_borrows {
                result.packed_borrows.entry(target).or_default().extend(sources);
            }
            for (&projection, fields) in &s.repacked_caller_referents {
                result.repacked_caller_referents.entry(projection).and_modify(|previous| {
                    if let (Some(previous), Some(fields)) = (&mut *previous, fields) {
                        previous.extend(fields);
                    } else {
                        *previous = None;
                    }
                }).or_insert_with(|| fields.clone());
            }
            for (target, sources) in &s.packed_constants {
                result.packed_constants.entry(*target).or_default().extend(sources);
            }
            // Only paths with this particular historical source contribute to it.
            for (&key, &initialized) in &s.previous_initialized {
                result
                    .previous_initialized
                    .entry(key)
                    .and_modify(|old| *old &= initialized)
                    .or_insert(initialized);
            }
            for (owned, other) in result.graph.owned.iter_mut().zip(&s.graph.owned) {
                owned.allocated &= other.allocated;
                owned.initialized &= other.initialized;
            }
            result
                .graph
                .initialized_referents
                .retain(|id| s.graph.initialized_referents.contains(id));
            result
                .graph
                .initialized_fields
                .retain(|p| s.graph.initialized_fields.contains(p));
            result.uninitialized_nested_inputs.extend(&s.uninitialized_nested_inputs);
            result.graph.capabilities.retain_mut(|c| {
                let Some(other) = s.graph.capability(c.place) else {
                    return false;
                };
                if c.capability.permits(other) {
                    c.capability = other;
                    true
                } else {
                    other.permits(c.capability)
                }
            });
        }
        for ((_, state), trace) in incoming.iter_mut().zip(&mut traces) {
            state.weaken_owned_to(&result.graph, &mut trace.actions)?;
        }
        let edges: BTreeSet<_> = incoming
            .iter()
            .flat_map(|(_, s)| s.graph.edges.iter().cloned())
            .collect();
        result.graph.edge_conditions.clear();
        for (_, s) in &incoming[1..] {
            result.validity.join(&s.validity);
        }
        for edge in &edges {
            let mut sources = incoming
                .iter()
                .filter(|(_, s)| s.graph.edges.contains(edge))
                .map(|(_, s)| s.graph.condition(edge).cloned().unwrap_or_default());
            let mut branch_choices = sources.next().unwrap();
            for cond in sources {
                branch_choices.join(&cond);
            }
            if !branch_choices.0.is_empty() {
                result.graph.edge_conditions.push(EdgeCondition {
                    edge: edge.clone(),
                    branch_choices,
                });
            }
        }
        result.graph.edges = edges.into_iter().collect();
        result.pack_order = if complete_acyclic_inputs && traces.iter().all(|trace| trace.actions.is_empty()) {
            PackOrder::merge(&incoming, &result)
        } else {
            None
        };
        result.maybe_uninitialized_paths.clear();
        for local in result.graph.owned.iter().filter(|local| local.allocated && !local.initialized) {
            if !incoming.iter().any(|(_, state)| state.owned(local.local).initialized
                || state.maybe_uninitialized_paths.contains_key(&local.local))
            {
                continue;
            }
            let mut paths = incoming.iter().filter_map(|(_, state)| {
                (!state.owned(local.local).initialized).then(|| {
                    state.maybe_uninitialized_paths.get(&local.local)
                        .unwrap_or(&state.validity).clone()
                })
            });
            let Some(mut paths_union) = paths.next() else { continue };
            for path in paths {
                paths_union.join(&path);
            }
            // A syntactic branch inside a loop may have selected different
            // successors on earlier iterations of the same execution.
            paths_union.0.retain(|choice| !loops.members.values().any(|members| members.contains(&choice.from)));
            if !paths_union.0.is_empty() {
                result.maybe_uninitialized_paths.insert(local.local, paths_union);
            }
        }
        Ok((result, traces))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use charon_lib::{ast::Body, export::CrateData};

    #[test]
    fn join_placeholder_respects_histories_and_combines_only_matching_guards() {
        let data: CrateData =
            serde_json::from_str(include_str!("../../tests/fixtures/mutable_borrow.ullbc")).unwrap();
        let f = data.translated.fun_decls.iter().next().unwrap();
        let Body::Unstructured(body) = &f.body else { panic!("expected ULLBC") };
        let program = input::lower(
            body, Some(&data.translated), &data.translated.borrowck.as_ref().unwrap().bodies[0],
        ).unwrap();
        let mut state = State::new(body, &program, Default::default()).unwrap();
        let split = u::BlockId::ZERO;
        let left = u::BlockId::from(1);
        let right = u::BlockId::from(2);
        let current = state.current_projection(LocalId::from(2));
        let future = LifetimeProjection { label: Some(ProjectionLabel::Future), ..current };
        let historical = LifetimeProjection {
            base_label: Some(ValueSnapshot::After { after_block: left }), ..current
        };
        let other_region = LifetimeProjection { region: RegionId::from(current.region.index() + 1), ..current };
        let stamped = LifetimeProjection { label: Some(ProjectionLabel::After { after_block: left }), ..current };
        let source = LifetimeProjection { reference: LocalId::from(1), ..current };
        let flow = |to, operand| Edge::BorrowFlow { from: source, to, operand };
        let guard = |target| ValidityConditions(vec![BranchChoices {
            from: split, chosen: BTreeSet::from([target]), successors: 2,
        }]);
        for (target, operand, branch) in [
            (current, OperandKind::Move, left), (future, OperandKind::Move, right),
            (current, OperandKind::Copy, left), (historical, OperandKind::Move, right),
            (other_region, OperandKind::Move, right), (stamped, OperandKind::Move, right),
        ] {
            state.validity = guard(branch);
            state.add_edge(flow(target, operand)).unwrap();
        }
        state.apply_placeholder_labels();
        let graph = state.graph();
        let merged = flow(future, OperandKind::Move);
        assert_eq!(graph.edges.iter().filter(|edge| *edge == &merged).count(), 1);
        assert_eq!(graph.condition(&merged), None);
        assert!(!graph.edges.contains(&flow(current, OperandKind::Move)));
        assert!(!graph.edges.contains(&flow(current, OperandKind::Copy)));
        assert_eq!(graph.condition(&flow(future, OperandKind::Copy)), Some(&guard(left)));
        for untouched in [historical, other_region, stamped] {
            assert_eq!(graph.condition(&flow(untouched, OperandKind::Move)), Some(&guard(right)));
        }
        state.apply_placeholder_labels();
        assert_eq!(state.graph(), graph);
    }

    #[test]
    fn guarded_borrow_keeps_referent_initialization_separate_from_owned_join() {
        let data: CrateData =
            serde_json::from_str(include_str!("../../tests/fixtures/mutable_borrow.ullbc")).unwrap();
        let f = data.translated.fun_decls.iter().next().unwrap();
        let Body::Unstructured(body) = &f.body else { panic!("expected ULLBC") };
        let program = input::lower(
            body, Some(&data.translated), &data.translated.borrowck.as_ref().unwrap().bodies[0],
        ).unwrap();
        let mut entry = State::new(body, &program, Default::default()).unwrap();
        let x = Place::Local(LocalId::from(1));
        let y = Place::Local(LocalId::ZERO);
        let r = LocalId::from(2);
        let referent = Place::Deref(r);
        let split = u::BlockId::from(0);
        let left = u::BlockId::from(1);
        let right = u::BlockId::from(2);
        let mut actions = Vec::new();
        for local in [x.local(), y.local()] {
            if !entry.owned(local).allocated {
                entry.emit(Action::Allocate { local }, &mut actions).unwrap();
            }
        }
        let make_predecessor = |block, initialized, borrowed| {
            let mut state = entry.clone();
            state.take_branch(split, block, 2);
            state.set_initialized(initialized, true);
            state.add_edge(Edge::Borrow {
                location: Location { block, statement_index: 0 },
                borrowed,
                borrowed_at: None,
                assigned: state.current_projection(r),
                borrow_kind: BorrowKind::Mutable,
            }).unwrap();
            (Some(block), state)
        };
        let inputs = vec![make_predecessor(left, x, x), make_predecessor(right, y, y)];
        let (mut joined, _) = State::merge(inputs.clone(), &Default::default(), true).unwrap();
        assert!(!joined.initialized(x) && !joined.initialized(y));
        assert!(joined.borrowed_value_initialized(referent).unwrap());

        let mut wrong_target = inputs.clone();
        wrong_target[1] = make_predecessor(right, y, x);
        let (wrong_target, _) = State::merge(wrong_target, &Default::default(), true).unwrap();
        assert!(!wrong_target.borrowed_value_initialized(referent).unwrap());

        let loops = loops::Loops {
            members: BTreeMap::from([(split, BTreeSet::from([split, left, right]))]),
            ..Default::default()
        };
        let (repeated_split, _) = State::merge(inputs, &loops, false).unwrap();
        assert!(!repeated_split.borrowed_value_initialized(referent).unwrap());

        joined.set_initialized(x, false);
        assert!(!joined.borrowed_value_initialized(referent).unwrap());
    }

    #[test]
    fn retired_storage_and_its_historical_borrow_have_separate_initialization() {
        let data: CrateData =
            serde_json::from_str(include_str!("../../tests/fixtures/mutable_borrow.ullbc"))
                .unwrap();
        let f = data.translated.fun_decls.iter().next().unwrap();
        let Body::Unstructured(body) = &f.body else {
            panic!("expected ULLBC")
        };
        let program = input::lower(body, Some(&data.translated), &data.translated.borrowck.as_ref().unwrap().bodies[0]).unwrap();
        let mut state = State::new(body, &program, Default::default()).unwrap();
        let x = LocalId::from(1);
        let r = LocalId::from(2);
        let place = Place::Local(x);
        let after_block = u::BlockId::from(1);
        let snapshot = ValueSnapshot::After { after_block };
        let mut actions = Vec::new();
        state
            .emit(Action::Allocate { local: x }, &mut actions)
            .unwrap();
        state
            .set(
                place,
                Some(Capability::Exclusive),
                CapabilityReason::TriplePostcondition,
                &mut actions,
            )
            .unwrap();

        // An owned, exclusive value with no borrower must weaken before retirement.
        let mut unborrowed = state.clone();
        actions.clear();
        unborrowed
            .retire_join_local(x, after_block, &mut actions)
            .unwrap();
        assert!(matches!(actions.as_slice(), [
            AppliedAction { action: Action::SetCapability { place: p, from: Some(Capability::Exclusive), to: Some(Capability::Write), reason: CapabilityReason::StorageDead }, .. },
            AppliedAction { action: Action::Deallocate { local }, .. }
        ] if *p == place && *local == x));

        // Keep a live borrow of the previous value, then reuse the same slot.
        state
            .set(
                place,
                Some(Capability::Read),
                CapabilityReason::TriplePostcondition,
                &mut actions,
            )
            .unwrap();
        state
            .emit(
                Action::add_edge(Edge::Borrow {
                    location: Location {
                        block: after_block,
                        statement_index: 0,
                    },
                    borrowed: place,
                    borrowed_at: None,
                    assigned: state.current_projection(r),
                    borrow_kind: BorrowKind::Shared,
                }),
                &mut actions,
            )
            .unwrap();
        state
            .retire_join_local(x, after_block, &mut actions)
            .unwrap();
        state
            .emit(Action::Allocate { local: x }, &mut actions)
            .unwrap();
        let history = Owner::Previous(place, snapshot);
        assert!(state.referents(r).unwrap() == BTreeSet::from([history]));
        assert!(state.owner_initialized(history));
        assert!(!state.initialized(place));
        state.set_initialized(place, true);
        state.set_previous_initialized(place, snapshot, false);
        assert!(!state.owner_initialized(history));
        assert!(state.initialized(place));
    }
}

fn recorded_additions(point: &PointResult) -> impl Iterator<Item = &Edge> {
    point
        .phase(EvalStmtPhase::PostMain)
        .actions
        .iter()
        .flat_map(|step| {
            step.before_action
                .iter()
                .chain(std::iter::once(&step.action))
        })
        .filter_map(|action| match action {
            Action::AddEdge { edge, .. } => Some(edge),
            _ => None,
        })
}

/// Match the reservation or signature-directed call as emitted at its own
/// program point. Later relabels change generations while preserving slots.
fn created_at(point: &PointResult, edge: &Edge) -> bool {
    let slot = |p: &LifetimeProjection| (p.place(), p.region);
    let inputs = |from: &BTreeSet<CallInput>| {
        from.iter().map(|source| match source {
            CallInput::Place(p) => Some(slot(p)),
            _ => None,
        }).collect::<Option<BTreeSet<_>>>()
    };
    recorded_additions(point).any(|action| match (edge, action) {
        (
            Edge::Borrow { location, borrowed, assigned, borrow_kind, .. },
            Edge::Borrow { location: at, borrowed: source, assigned: target, borrow_kind: kind, .. },
        ) => location == at && borrowed == source && borrow_kind == kind && slot(assigned) == slot(target),
        (
            Edge::CallAbstraction { location, callee, from, to },
            Edge::CallAbstraction { location: at, callee: target, from: actual, to: results },
        ) => location == at && callee == target && !from.is_empty()
            && inputs(from).is_some_and(|expected| inputs(actual).as_ref() == Some(&expected))
            && to.iter().map(slot).collect::<BTreeSet<_>>() == results.iter().map(slot).collect(),
        _ => false,
    })
}
