//! Loop summaries for a mutable cursor and an aggregate carrying alternatives
//! borrowed from fields of that cursor or of other references.
use super::*;

impl State<'_> {
    pub fn summarize_cursor_loop(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        if !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty() {
            return None;
        }
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let usages = &loops.requirements[&head];
        let scope = &borrowck.point(at).before;
        let mut cursors = usages.iter().filter_map(|(&place, &read)| {
            let Place::Local(id) = place else { return None };
            if read
                || !self
                    .references
                    .get(&id)
                    .is_some_and(|r| r.kind == BorrowKind::Mutable)
            {
                return None;
            }
            let cursor = self.current_projection(id);
            if self.place_projections(place) != [cursor] {
                return None;
            }
            let (root, seed, path) = self.cursor_seed(cursor, loops, head, borrowck)?;
            Some((root, cursor, borrowck.loan(seed)?, path))
        });
        let (root, cursor, seed_loan, path) = cursors.next()?;
        if cursors.next().is_some() || !self.place_projections(root).is_empty() {
            return None;
        }
        let carried: Vec<_> = scope
            .iter()
            .map(|&id| &loans[id])
            .filter(|loan| loops.members[&head].contains(&loan.reserve.block))
            .collect();
        let mut fields = BTreeSet::new();
        for loan in &carried {
            let borrowed = loan.borrowed;
            if loan.kind != BorrowKind::Mutable
                || self.through_shared(borrowed)
                || self.locals[borrowed.local().index()]
                    .field(borrowed)?
                    .parent
                    != Place::Deref(borrowed.local())
                || !self.place_projections(borrowed).is_empty()
            {
                return None;
            }
            fields.insert(borrowed);
        }
        if !fields.iter().any(|p| p.local() == cursor.reference)
            || !fields.iter().any(|p| p.local() != cursor.reference)
        {
            return None;
        }
        let mut outputs = usages.iter().filter_map(|(&place, &read)| {
            let Place::Local(id) = place else { return None };
            let [output] = self.place_projections(place)[..] else {
                return None;
            };
            (!read
                && !self.references.contains_key(&id)
                && self.initialized(place)
                && self.graph.capability(place) == Some(Capability::Exclusive)
                && !self
                    .independent_referents
                    .contains(&(id, output.region, None))
                && !self.packed_argument(output, None)
                && self.packed_constant_owners(output, None).next().is_none()
                && borrowck.loan_blocks_projection(seed_loan, output, at)
                && carried.iter().all(|loan| {
                    borrowck
                        .loan(loan.reserve)
                        .is_some_and(|l| borrowck.loan_blocks_projection(l, output, at))
                })
                && !self.graph.edges.iter().any(|edge| {
                    edge.sources()
                        .into_iter()
                        .chain(edge.targets())
                        .any(|node| node == Node::LifetimeProjection(output))
                }))
            .then_some(output)
        });
        let output = outputs.next()?;
        if outputs.next().is_some() {
            return None;
        }

        // Unpack the blocked fields in the same region generation as the
        // cursor, then replace its preheader borrow with the loop cut.
        let mut draft = self.clone();
        let label = ProjectionLabel::Loop { loop_head: head };
        let first = *path.first()?;
        draft.graph.edges = draft
            .graph
            .edges
            .into_iter()
            .enumerate()
            .filter_map(|(index, edge)| {
                if index == first {
                    Some(Edge::LocalLoopAbstraction {
                        head,
                        borrowed: root,
                        borrowed_at: None,
                        to: cursor,
                    })
                } else {
                    (!path.contains(&index)).then_some(edge)
                }
            })
            .collect();
        for &field in &fields {
            draft
                .obtain(field, Capability::Exclusive, label, &mut Vec::new())
                .ok()?;
        }
        let cursor_at_head = LifetimeProjection {
            label: Some(label),
            ..cursor
        };
        if !draft.graph.edges.contains(&Edge::LocalLoopAbstraction {
            head,
            borrowed: root,
            borrowed_at: None,
            to: cursor_at_head,
        }) {
            return None;
        }
        draft.loop_referents.insert((head, cursor.reference, None));
        for source in std::iter::once(root).chain(fields) {
            draft.graph.set_capability(source, None);
            draft.graph.edges.push(Edge::LocalLoopAbstraction {
                head,
                borrowed: source,
                borrowed_at: None,
                to: output,
            });
        }
        *self = draft;
        Some(())
    }

    /// Follow the current cursor back through temporary reborrows and cut
    /// only a preheader path with no other consumers.
    fn cursor_seed(
        &self,
        cursor: LifetimeProjection,
        loops: &loops::Loops,
        head: u::BlockId,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<(Place, Location, BTreeSet<usize>)> {
        let mut current = Node::LifetimeProjection(cursor);
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let mut path = BTreeSet::new();
        let (root, seed) = loop {
            let edge = self.unique_backedge_dependency(current)?;
            if !path.insert(
                self.graph
                    .edges
                    .iter()
                    .position(|candidate| candidate == edge)?,
            ) {
                return None;
            }
            match edge {
                Edge::Borrow {
                    borrowed: root @ Place::Deref(_),
                    borrowed_at: None,
                    location,
                    borrow_kind: BorrowKind::Mutable,
                    ..
                } if !loops.members[&head].contains(&location.block)
                    && borrowck.loan(*location).is_some_and(|loan| {
                        borrowck.point(at).before.contains(&loan.id)
                            && borrowck.loan_blocks_projection(loan, cursor, at)
                    }) =>
                {
                    break (*root, *location);
                }
                Edge::Borrow {
                    borrowed,
                    borrow_kind: BorrowKind::Mutable,
                    ..
                } if self.borrowed(*borrowed) => current = edge.sources()[0],
                Edge::Deref { projection, .. } => current = Node::LifetimeProjection(*projection),
                Edge::BorrowFlow {
                    from,
                    operand: OperandKind::Move,
                    ..
                } => current = Node::LifetimeProjection(*from),
                _ => return None,
            }
        };
        let internal: BTreeSet<_> = path
            .iter()
            .flat_map(|&index| {
                let edge = &self.graph.edges[index];
                edge.sources().into_iter().chain(edge.targets())
            })
            .filter(|node| *node != Node::Place(root) && *node != Node::LifetimeProjection(cursor))
            .collect();
        if self.graph.edges.iter().enumerate().any(|(index, edge)| {
            !path.contains(&index)
                && edge
                    .sources()
                    .into_iter()
                    .chain(edge.targets())
                    .any(|node| internal.contains(&node))
        }) {
            return None;
        }
        Some((root, seed, path))
    }

    pub fn covers_cursor_loop_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        borrowck: &borrowck::BorrowContext<'_>,
        program: &input::Program,
    ) -> bool {
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let mut outputs = BTreeMap::<LifetimeProjection, BTreeSet<Place>>::new();
        for edge in &header.edges {
            if let Edge::LocalLoopAbstraction {
                head: h,
                borrowed,
                borrowed_at: None,
                to,
            } = *edge
                && h == head
            {
                outputs.entry(to).or_default().insert(borrowed);
            }
        }
        // The supported merge has at most one unresolved branch dimension.
        // Refine the joined graph on its actual CFG successors before tracing
        // a value so no dependency is borrowed from the other branch.
        let splits: BTreeSet<_> = self
            .graph
            .edge_conditions
            .iter()
            .flat_map(|edge| &edge.branch_choices.0)
            .filter(|guard| {
                !self
                    .validity
                    .0
                    .iter()
                    .any(|path| path.from == guard.from && path.chosen.is_subset(&guard.chosen))
            })
            .map(|guard| guard.from)
            .collect();
        let mut paths = Vec::new();
        match splits.iter().copied().collect::<Vec<_>>().as_slice() {
            [] => paths.push(self.validity.clone()),
            &[from] => {
                let successors = &program.blocks[&from].successors;
                for &to in successors {
                    if self
                        .validity
                        .0
                        .iter()
                        .any(|p| p.from == from && !p.chosen.contains(&to))
                    {
                        continue;
                    }
                    let mut path = self.validity.clone();
                    path.select(&BranchChoices {
                        from,
                        chosen: BTreeSet::from([to]),
                        successors: successors.len(),
                    });
                    paths.push(path);
                }
            }
            _ => return false,
        }
        if paths.is_empty() {
            return false;
        }
        let mut covered = BTreeSet::new();
        for path in paths {
            let holds = |edge: &Edge| {
                self.graph.condition(edge).is_none_or(|c| {
                    c.0.iter().all(|guard| {
                        path.0.iter().any(|choice| {
                            choice.from == guard.from && choice.chosen.is_subset(&guard.chosen)
                        })
                    })
                })
            };
            for (&output, roots) in &outputs {
                let incoming: BTreeSet<_> = self.graph.edges.iter().filter(|edge| holds(edge))
                    .flat_map(Edge::targets).filter(|node| matches!(node, Node::LifetimeProjection(p)
                        if p.base_label.is_none() && p.label != Some(ProjectionLabel::Future)
                            && p.reference == output.reference && p.region == output.region && p.base == output.base))
                    .collect();
                if incoming.is_empty() {
                    return false;
                }
                let mut pending: Vec<_> = incoming.into_iter().map(|node| (node, false)).collect();
                let mut visiting = BTreeSet::new();
                let mut checked = BTreeSet::new();
                while let Some((node, done)) = pending.pop() {
                    if done {
                        visiting.remove(&node);
                        checked.insert(node);
                        continue;
                    }
                    if checked.contains(&node) {
                        continue;
                    }
                    if !visiting.insert(node) {
                        return false;
                    }
                    let mut edges = self
                        .graph
                        .edges
                        .iter()
                        .filter(|edge| holds(edge) && edge.targets().contains(&node))
                        .peekable();
                    if edges.peek().is_none() {
                        return false;
                    }
                    pending.push((node, true));
                    for edge in edges {
                        covered.insert(edge);
                        let source = match edge {
                            Edge::LocalLoopAbstraction {
                                head: h,
                                borrowed,
                                borrowed_at: None,
                                to,
                            } if *h == head
                                && roots.contains(borrowed)
                                && (to.reference, to.region, to.base)
                                    == (output.reference, output.region, output.base) =>
                            {
                                continue;
                            }
                            Edge::Borrow {
                                location,
                                borrowed,
                                borrowed_at: None,
                                borrow_kind: BorrowKind::Mutable,
                                ..
                            } if roots.contains(borrowed)
                                && borrowck.loan(*location).is_some_and(|loan| {
                                    borrowck.point(at).before.contains(&loan.id)
                                        && borrowck.loan_blocks_projection(loan, output, at)
                                }) =>
                            {
                                continue;
                            }
                            Edge::Borrow { borrowed, .. } if self.borrowed(*borrowed) => {
                                edge.sources()[0]
                            }
                            Edge::BorrowExpansion { base, .. } if self.borrowed(*base) => {
                                edge.sources()[0]
                            }
                            Edge::Deref { projection, .. } => Node::LifetimeProjection(*projection),
                            Edge::BorrowFlow {
                                from,
                                operand: OperandKind::Move | OperandKind::Aggregate { .. },
                                ..
                            } => Node::LifetimeProjection(*from),
                            Edge::CallAbstraction { from, to, .. }
                                if from.len() == 1 && to.len() == 1 =>
                            {
                                from.first().unwrap().node()
                            }
                            _ => return false,
                        };
                        pending.push((source, false));
                    }
                }
            }
        }
        !outputs.is_empty() && renewed.iter().all(|edge| covered.contains(edge))
    }
}
