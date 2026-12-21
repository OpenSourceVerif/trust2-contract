//! Owned loop blockers whose field operands carry use-site regions.
use super::guarded_loops::Dependencies;
use super::*;

fn field_move_loans(
    members: &BTreeSet<u::BlockId>,
    blockers: &BTreeSet<Place>,
    scope: &BTreeSet<usize>,
    program: &Program,
    borrowck: &borrowck::BorrowContext<'_>,
) -> Option<BTreeMap<Place, BTreeSet<usize>>> {
    let mut fields = BTreeMap::new();
    for &b in members {
        for (i, op) in program.blocks[&b].operations.iter().enumerate() {
            for arg in op.operands() {
                let Operand::Move(p @ Place::Field { local, .. }) = arg else {
                    continue;
                };
                if !blockers.contains(p) {
                    continue;
                }
                let location = Location {
                    block: b,
                    statement_index: i,
                };
                let ids =
                    borrowck.loans_at_field_move(location, *p, &program.locals[local.index()])?;
                let active: BTreeSet<_> = ids
                    .iter()
                    .copied()
                    .filter(|id| scope.contains(id))
                    .collect();
                if fields
                    .insert(*p, active.clone())
                    .is_some_and(|previous| previous != active)
                {
                    return None;
                }
            }
        }
    }
    Some(fields)
}

impl State<'_> {
    /// At an owned aggregate loop header, the list of blockers still includes
    /// individual moved fields even if its capability requirements were
    /// coalesced to the whole local. Query each actual move before projecting
    /// the result back to the field's declared lifetime.
    pub fn summarize_moved_field_preheader(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        program: &Program,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        let blockers = &loops.blockers[&head];
        if !self.validity.0.is_empty()
            || !self.graph.edge_conditions.is_empty()
            || !blockers.iter().any(|p| matches!(p, Place::Field { .. }))
        {
            return None;
        }
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let scope: BTreeSet<_> = borrowck.point(at).before.iter().copied().collect();
        // A directly blocked live loop place requires MIR-PCG's separate
        // blocked-place branch (including capability changes at the root).
        if scope
            .iter()
            .any(|&id| loops.requirements[&head].contains_key(&loans[id].borrowed))
        {
            return None;
        }
        let fields = field_move_loans(&loops.members[&head], blockers, &scope, program, borrowck)?;
        if fields.is_empty() {
            return None;
        }
        let mut allowed = BTreeMap::new();
        let mut whole = BTreeSet::new();
        for &place in blockers {
            let projections = self.place_projections(place);
            if projections.is_empty() {
                continue;
            }
            let distinct: BTreeSet<_> = projections.into_iter().collect();
            if distinct.len() != 1 || self.borrowed(place) {
                return None;
            }
            let projection = *distinct.first()?;
            let ids = match place {
                Place::Local(_) if self.graph.capability(place) == Some(Capability::Exclusive) => {
                    whole.insert(projection);
                    scope
                        .iter()
                        .copied()
                        .filter(|&id| {
                            borrowck.loan(loans[id].reserve).is_some_and(|loan| {
                                borrowck.loan_blocks_projection(loan, projection, at)
                            })
                        })
                        .collect()
                }
                Place::Field { .. } => fields.get(&place)?.clone(),
                _ => return None,
            };
            allowed.insert(projection, ids);
        }
        if fields
            .keys()
            .any(|field| !whole.iter().any(|p| p.reference == field.local()))
        {
            return None;
        }
        let edges = &self.graph.edges;
        let deps = Dependencies::new(edges);
        let mut roots = BTreeMap::<_, BTreeSet<_>>::new();
        for projection in whole {
            let mut pending = vec![projection];
            let mut seen = BTreeSet::new();
            while let Some(p) = pending.pop() {
                if !seen.insert(p) {
                    continue;
                }
                let mut incoming = deps.to(Node::LifetimeProjection(p)).peekable();
                if incoming.peek().is_none() && p.base_label.is_none() {
                    return None;
                }
                for i in incoming {
                    match edges[i] {
                        Edge::BorrowFlow { from, .. } if from.base_label.is_some() => {
                            pending.push(from)
                        }
                        Edge::Borrow {
                            location,
                            borrowed,
                            borrowed_at: None,
                            ..
                        } => {
                            let loan = borrowck.loan(location)?;
                            if !allowed[&projection].contains(&loan.id)
                                || !self.place_projections(borrowed).is_empty()
                                || self.graph.capability(borrowed).is_some()
                                || loops.requirements[&head].contains_key(&borrowed)
                            {
                                return None;
                            }
                            roots.entry(borrowed).or_insert_with(|| {
                                scope
                                    .iter()
                                    .copied()
                                    .filter(|&id| loans[id].borrowed == borrowed)
                                    .collect()
                            });
                        }
                        _ => return None,
                    }
                }
            }
        }
        let mut boundary = BTreeSet::new();
        let mut summary = Vec::new();
        for (to, ids) in allowed {
            for (&root, active) in &roots {
                if !active.is_disjoint(&ids) {
                    boundary.insert(Node::Place(root));
                    boundary.insert(Node::LifetimeProjection(to));
                    summary.push(Edge::LocalLoopAbstraction {
                        head,
                        borrowed: root,
                        borrowed_at: None,
                        to,
                    });
                }
            }
        }
        let cut = deps.cut(edges, &boundary);
        if cut.is_empty() || !deps.escaping_outputs(edges, &boundary, &cut).is_empty() {
            return None;
        }
        let retained: Vec<_> = edges
            .iter()
            .enumerate()
            .filter(|(i, _)| !cut.contains(i))
            .map(|(_, edge)| edge.clone())
            .collect();
        let mut draft = self.clone();
        for &place in fields.keys() {
            draft
                .expand_to(place, Some(Capability::Exclusive), &mut Vec::new())
                .ok()?;
        }
        draft.graph.edges = retained;
        // The preheader aggregate may still receive a field initialized to
        // None. Expansion labels that prior whole-value projection, while
        // the new loop edges name the current projections.
        for place in draft
            .graph
            .expanded
            .difference(&self.graph.expanded)
            .copied()
            .collect::<Vec<_>>()
        {
            for p in self.place_projections(place) {
                let labelled = LifetimeProjection {
                    label: Some(ProjectionLabel::Loop { loop_head: head }),
                    ..p
                };
                draft
                    .graph
                    .relabel_edges(|edge| edge.rename_projection(p, labelled));
            }
        }
        draft.graph.edges.extend(summary);
        *self = draft;
        Some(())
    }
}
