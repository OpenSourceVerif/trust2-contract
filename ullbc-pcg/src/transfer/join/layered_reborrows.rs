use super::*;

impl State<'_> {
    /// Keep an unmodified reference's concrete loan while abstracting the
    /// stack origins and directly borrowed referents of the updated references.
    pub fn summarize_layered_reborrows(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        if !self.graph.edge_conditions.is_empty() || !self.validity.0.is_empty() {
            return None;
        }
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let in_loop = |location: Location| loops.members[&head].contains(&location.block);
        let scope = &borrowck.point(at).before;
        let mut seeds = BTreeMap::new();
        for (index, edge) in self.graph.edges.iter().enumerate() {
            match *edge {
                Edge::Borrow {
                    location,
                    borrowed: place @ Place::Local(_),
                    borrowed_at: None,
                    assigned,
                    borrow_kind: BorrowKind::Mutable,
                } if !in_loop(location)
                    && assigned.base_label.is_none()
                    && !self.references.contains_key(&place.local())
                    && self.place_projections(place).is_empty()
                    && self.place_projections(assigned.place()).as_slice()
                        == [LifetimeProjection {
                            label: None,
                            ..assigned
                        }]
                    && self.initialized(place) =>
                {
                    let fact = borrowck.loan(location)?;
                    if !scope.contains(&fact.id)
                        || seeds
                            .insert(assigned.reference, (index, place, fact))
                            .is_some()
                    {
                        return None;
                    }
                }
                Edge::Deref { projection, .. } if projection.base_label.is_none() => {}
                _ => return None,
            }
        }
        let outputs: BTreeMap<_, _> = seeds
            .keys()
            .copied()
            .filter_map(|id| {
                (loops.requirements[&head].get(&Place::Local(id)) == Some(&false)
                    && loops.mutations[&head].contains(&Place::Local(id)))
                .then(|| (id, self.current_projection(id)))
            })
            .collect();
        let mut renewed = BTreeMap::<Place, BTreeSet<LocalId>>::new();
        for &id in scope {
            let loan = &loans[id];
            if !in_loop(loan.reserve) {
                continue;
            }
            let Place::Deref(reference) = loan.borrowed else {
                return None;
            };
            if loan.kind != BorrowKind::Mutable
                || !seeds.contains_key(&reference)
                || self.through_shared(loan.borrowed)
                || !self.place_projections(loan.borrowed).is_empty()
                || (loops.mutations[&head].contains(&Place::Local(reference))
                    && !outputs.contains_key(&reference))
            {
                return None;
            }
            let fact = borrowck.loan(loan.reserve)?;
            let targets = renewed.entry(loan.borrowed).or_default();
            targets.extend(outputs.iter().filter_map(|(&output, &projection)| {
                (output != reference && borrowck.loan_blocks_projection(fact, projection, at))
                    .then_some(output)
            }));
        }
        if renewed.values().any(BTreeSet::is_empty)
            || !renewed.keys().any(|p| outputs.contains_key(&p.local()))
            || !outputs
                .keys()
                .all(|out| renewed.values().any(|targets| targets.contains(out)))
        {
            return None;
        }
        // Every renewed source must ultimately be justified by a retained
        // seed, rather than by a cycle involving only abstract references.
        let mut levels: BTreeSet<_> = outputs.keys().copied().collect();
        while !levels.is_empty() {
            let next = levels.iter().copied().find(|out| {
                !renewed.iter().any(|(source, targets)| {
                    levels.contains(&source.local()) && targets.contains(out)
                })
            })?;
            levels.remove(&next);
        }

        let loop_label = Some(ProjectionLabel::Loop { loop_head: head });
        let deref_ids: BTreeSet<_> = renewed.keys().map(|place| place.local()).collect();
        let mut cuts = Vec::new();
        for (&id, &projection) in &outputs {
            let to = LifetimeProjection {
                label: deref_ids.contains(&id).then_some(loop_label).flatten(),
                ..projection
            };
            for (&origin, targets) in &renewed {
                if targets.contains(&id) {
                    cuts.push(Edge::LocalLoopAbstraction {
                        head,
                        borrowed: origin,
                        borrowed_at: None,
                        to,
                    });
                }
            }
            for (origin, &(_, place, fact)) in &seeds {
                if outputs.contains_key(origin) && borrowck.loan_blocks_projection(fact, to, at) {
                    cuts.push(Edge::LocalLoopAbstraction {
                        head,
                        borrowed: place,
                        borrowed_at: None,
                        to,
                    });
                }
            }
            if !cuts.iter().any(|edge| {
                matches!(edge, Edge::LocalLoopAbstraction { borrowed, to: p, .. }
                if *p == to && *borrowed == seeds[&id].1)
            }) {
                return None;
            }
        }

        let replaced: BTreeSet<_> = outputs.keys().map(|id| seeds[id].0).collect();
        let graph = &mut self.graph;
        graph.edges = graph
            .edges
            .iter()
            .enumerate()
            .filter(|(index, _)| !replaced.contains(index))
            .map(|(_, edge)| edge.clone())
            .collect();
        for id in deref_ids {
            let projection = LifetimeProjection {
                label: loop_label,
                ..self.current_projection(id)
            };
            self.graph.relabel_edges(|edge| {
                if let Edge::Borrow { assigned, .. } = edge
                    && assigned.reference == id
                {
                    assigned.label = loop_label;
                }
            });
            if !self
                .graph
                .edges
                .iter()
                .any(|e| matches!(e, Edge::Deref {reference, ..} if *reference == id))
            {
                self.graph.edges.push(Edge::Deref {
                    reference: id,
                    projection,
                });
            } else {
                self.graph.relabel_edges(|e| {
                    if let Edge::Deref {
                        reference,
                        projection: p,
                    } = e
                        && *reference == id
                    {
                        *p = projection;
                    }
                });
            }
            self.graph.initialized_referents.insert(id);
            self.graph
                .set_capability(Place::Local(id), Some(Capability::ShallowExclusive));
            self.graph.set_capability(Place::Deref(id), None);
        }
        self.graph.edges.extend(cuts);
        Some(())
    }

    pub fn covers_layered_reborrow_backedge(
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
        let mut covered = BTreeSet::new();
        for (output, roots) in outputs {
            let mut projections = self.projections().into_iter().filter(|p| {
                p.place() == output.place()
                    && p.region == output.region
                    && p.base_label.is_none()
                    && p.label != Some(ProjectionLabel::Future)
                    && self
                        .graph
                        .edges
                        .iter()
                        .any(|e| e.targets().contains(&Node::LifetimeProjection(*p)))
            });
            let Some(mut node) = projections.next().map(Node::LifetimeProjection) else {
                return false;
            };
            if projections.next().is_some() {
                return false;
            }
            let mut visited = BTreeSet::new();
            loop {
                if !visited.insert(node) {
                    return false;
                }
                let Some(edge) = self.unique_backedge_dependency(node) else {
                    return false;
                };
                covered.insert(edge);
                node = match *edge {
                    Edge::Borrow { location, borrowed, borrowed_at: None, borrow_kind: BorrowKind::Mutable, .. }
                        if roots.contains(&borrowed)
                            && borrowck.loan(location).is_some_and(|fact| {
                                borrowck.point(at).before.contains(&fact.id) && borrowck.loan_blocks_projection(fact, output, at)
                            }) => break,
                    Edge::Borrow { borrowed, borrow_kind: BorrowKind::Mutable, .. }
                        if borrowed.deref_parent().is_some() => edge.sources()[0],
                    Edge::Deref { projection, .. } => Node::LifetimeProjection(projection),
                    Edge::BorrowFlow { from, operand: OperandKind::Move, .. } => Node::LifetimeProjection(from),
                    Edge::LocalLoopAbstraction { head: h, borrowed, borrowed_at: None, to }
                        if h == head && roots.contains(&borrowed)
                            && header.edges.iter().any(|invariant| matches!(invariant,
                                Edge::LocalLoopAbstraction { head: origin, borrowed: root, borrowed_at: None, to: from }
                                    if *origin == head && *root == borrowed && from.place() == to.place() && from.region == to.region
                            )) => break,
                    _ => return false,
                };
            }
        }
        renewed.iter().all(|edge| covered.contains(edge))
    }
}
