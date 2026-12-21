//! Loop abstraction for references that carry both an outer and an interior region.
use super::*;

impl<'a> State<'a> {
    /// Keep the regions of an owned referent distinct from its place. A
    /// loop-carried reference can redirect to a different referent while the
    /// referents' interior regions still constrain the next iteration.
    pub fn summarize_loop_borrowed_referents(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        program: &input::Program,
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
        let mut references = usages.iter().filter_map(|(&place, &read)| {
            let Place::Local(id) = place else { return None };
            (!read
                && self
                    .references
                    .get(&id)
                    .is_some_and(|r| r.kind == BorrowKind::Mutable)
                && self.graph.capability(place) == Some(Capability::Exclusive)
                && self.local_projections(id).len() > 1)
                .then_some(id)
        });
        let reference = references.next()?;
        if references.next().is_some() {
            return None;
        }
        let outer = self.current_projection(reference);
        let outputs = self.local_projections(reference);
        let mut roots = BTreeSet::new();
        let mut preheader_roots = BTreeSet::new();
        let mut renewed = false;
        for &id in &borrowck.point(at).before {
            let loan = &loans[id];
            let Place::Local(owner) = loan.borrowed else {
                return None;
            };
            if loan.kind != BorrowKind::Mutable
                || owner == reference
                || !self.initialized(loan.borrowed)
                || self.references.contains_key(&owner)
                || self.place_projections(loan.borrowed).is_empty()
                || !borrowck
                    .loan(loan.reserve)
                    .is_some_and(|fact| borrowck.loan_blocks_projection(fact, outer, at))
            {
                return None;
            }
            roots.insert(loan.borrowed);
            if loops.members[&head].contains(&loan.reserve.block) {
                if usages.get(&loan.borrowed) != Some(&false) {
                    return None;
                }
                renewed = true;
            } else {
                preheader_roots.insert(loan.borrowed);
            }
        }
        if preheader_roots.is_empty() || !renewed {
            return None;
        }

        let loop_label = Some(ProjectionLabel::Loop { loop_head: head });
        let mut cut = Vec::new();
        let mut allowed = BTreeMap::<_, BTreeSet<Node>>::new();
        // MIR visits roots of the preheader graph first, then the places
        // directly blocked by borrows carried by the loop.
        for &root in preheader_roots
            .iter()
            .chain(roots.difference(&preheader_roots))
        {
            cut.push(Edge::LocalLoopAbstraction {
                head,
                borrowed: root,
                borrowed_at: None,
                to: outer,
            });
            allowed.entry(outer).or_default().insert(Node::Place(root));
            for source in self.place_projections(root) {
                let from = LifetimeProjection {
                    label: loop_label,
                    ..source
                };
                let targets: Vec<_> = outputs
                    .iter()
                    .copied()
                    .filter(|&output| borrowck.projection_outlives(source, output))
                    .collect();
                // Every interior region of a mutable reference is invariant.
                // Mutual outlives makes updates visible to the source.
                let mut writes = targets
                    .iter()
                    .copied()
                    .filter(|&output| {
                        output != outer && borrowck.projection_outlives(output, source)
                    })
                    .peekable();
                if writes.peek().is_some() {
                    let future = LifetimeProjection {
                        label: Some(ProjectionLabel::Future),
                        ..source
                    };
                    cut.push(Edge::BorrowFlow {
                        from,
                        to: future,
                        operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf),
                    });
                    cut.extend(writes.map(|output| Edge::BorrowFlow {
                        from: output,
                        to: future,
                        operand: OperandKind::Future(FutureEdgeKind::FromExpansion),
                    }));
                }
                for to in targets {
                    cut.push(Edge::ProjectionLoopAbstraction { head, from, to });
                    allowed
                        .entry(to)
                        .or_default()
                        .insert(Node::LifetimeProjection(source));
                }
            }
        }
        let mut removed = BTreeSet::new();
        for &output in &outputs {
            let (origins, used) = self.loop_referent_dependencies(output, at, &roots, borrowck)?;
            removed.extend(used);
            if origins.is_empty() || !origins.is_subset(allowed.get(&output)?) {
                return None;
            }
            if output == outer
                && !preheader_roots
                    .iter()
                    .all(|&root| origins.contains(&Node::Place(root)))
            {
                return None;
            }
        }
        let interior: BTreeSet<_> = removed
            .iter()
            .flat_map(|edge| edge.sources().into_iter().chain(edge.targets()))
            .filter(|node| match node {
                Node::Place(place) => !roots.contains(place),
                Node::LifetimeProjection(p) => !roots.contains(&p.place()) && !outputs.contains(p),
                _ => true,
            })
            .collect();
        let retained: Vec<_> = self
            .graph
            .edges
            .iter()
            .filter(|edge| !removed.contains(edge))
            .cloned()
            .collect();
        if retained
            .iter()
            .flat_map(|edge| edge.sources().into_iter().chain(edge.targets()))
            .any(|node| {
                interior.contains(&node)
                    || matches!(node, Node::LifetimeProjection(p)
                        if p.base_label.is_none() && roots.contains(&p.place()))
                    || outputs.iter().any(|&p| node == Node::LifetimeProjection(p))
            })
        {
            return None;
        }
        // With one root in each scan and no surviving edge, the insertion
        // sequence and the final use of the emptied preheader table are known.
        if retained.is_empty()
            && preheader_roots.len() == 1
            && roots.len() == 2
            && preheader_roots
                .iter()
                .all(|root| !usages.contains_key(root))
            && usages.keys().all(|&place| {
                place == outer.place()
                    || roots.contains(&place)
                    || self.place_projections(place).is_empty()
            })
            && let Some(mir_head) = mir_loop_head(head, program, borrowck)
            && let Some(order) = call_order::order_isolated_referent_loop(
                &cut,
                preheader_roots
                    .iter()
                    .chain(roots.difference(&preheader_roots))
                    .flat_map(|&place| self.place_projections(place))
                    .map(|p| LifetimeProjection {
                        label: loop_label,
                        ..p
                    }),
                mir_head,
                self.graph.edges.len(),
                |p| {
                    let slot = self
                        .local_projections(p.reference)
                        .iter()
                        .position(|q| q.region == p.region)?;
                    Some((borrowck.unique_mir_local(p.reference)?, slot))
                },
                |local| borrowck.unique_mir_local(local),
            )
        {
            cut = order.into_iter().map(|index| cut[index].clone()).collect();
        }
        self.graph.edges = retained;
        for root in roots {
            self.graph.set_capability(root, None);
        }
        self.graph.edges.extend(cut);
        Some(())
    }

    fn loop_referent_dependencies(
        &self,
        output: LifetimeProjection,
        at: Location,
        roots: &BTreeSet<Place>,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<(BTreeSet<Node>, BTreeSet<&Edge>)> {
        let mut pending = vec![(Node::LifetimeProjection(output), false)];
        let mut checking = BTreeSet::new();
        let mut checked = BTreeSet::new();
        let mut origins = BTreeSet::new();
        let mut used = BTreeSet::new();
        while let Some((node, done)) = pending.pop() {
            if done {
                checking.remove(&node);
                checked.insert(node);
                continue;
            }
            if checked.contains(&node) {
                continue;
            }
            if !checking.insert(node) {
                return None;
            }
            pending.push((node, true));
            if let Node::LifetimeProjection(p) = node
                && p.base_label.is_none()
                && p.label != Some(ProjectionLabel::Future)
                && roots.contains(&p.place())
            {
                origins.insert(Node::LifetimeProjection(LifetimeProjection {
                    label: None,
                    ..p
                }));
                continue;
            }
            let mut incoming = self
                .graph
                .edges
                .iter()
                .filter(|edge| edge.targets().contains(&node))
                .peekable();
            incoming.peek()?;
            for edge in incoming {
                if !self.dependency_holds(&self.graph, edge) {
                    return None;
                }
                used.insert(edge);
                let source = match edge {
                    Edge::Borrow {
                        borrowed,
                        borrowed_at: None,
                        location,
                        borrow_kind: BorrowKind::Mutable,
                        ..
                    } if roots.contains(borrowed) => {
                        let loan = borrowck.loan(*location)?;
                        if !borrowck.point(at).before.contains(&loan.id) {
                            return None;
                        }
                        origins.insert(Node::Place(*borrowed));
                        continue;
                    }
                    Edge::Borrow {
                        borrowed,
                        borrow_kind: BorrowKind::Mutable,
                        ..
                    } if self.borrowed(*borrowed) => edge.sources()[0],
                    Edge::Deref { projection, .. } => Node::LifetimeProjection(*projection),
                    Edge::BorrowFlow {
                        from,
                        operand: OperandKind::Move | OperandKind::BorrowOutlives { .. },
                        ..
                    }
                    | Edge::ProjectionExpansion { from, .. } => Node::LifetimeProjection(*from),
                    _ => return None,
                };
                pending.push((source, false));
            }
        }
        Some((origins, used))
    }

    pub(super) fn borrowed_referent_backedge_dependencies(
        &self,
        head: u::BlockId,
        header: &Graph,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<(BTreeSet<LifetimeProjection>, BTreeSet<&Edge>)> {
        let mut expected: BTreeMap<LifetimeProjection, BTreeSet<Node>> = BTreeMap::new();
        for edge in &header.edges {
            if let Edge::ProjectionLoopAbstraction { head: h, from, to } = *edge
                && h == head
            {
                expected
                    .entry(to)
                    .or_default()
                    .insert(Node::LifetimeProjection(LifetimeProjection {
                        label: None,
                        ..from
                    }));
            }
        }
        let references: BTreeSet<_> = expected.keys().map(|p| p.reference).collect();
        let mut roots = BTreeSet::new();
        for edge in &header.edges {
            if let Edge::LocalLoopAbstraction {
                head: h,
                borrowed,
                borrowed_at: None,
                to,
            } = *edge
                && h == head
                && references.contains(&to.reference)
            {
                roots.insert(borrowed);
                expected
                    .entry(to)
                    .or_default()
                    .insert(Node::Place(borrowed));
            }
        }
        let mut covered = BTreeSet::new();
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let outputs = expected.keys().copied().collect();
        for (output, allowed) in expected {
            let (origins, used) = self.loop_referent_dependencies(output, at, &roots, borrowck)?;
            if origins.is_empty()
                || !origins.is_subset(&allowed)
                || (output == self.current_projection(output.reference)
                    && !origins.iter().any(|node| matches!(node, Node::Place(_))))
            {
                return None;
            }
            covered.extend(used);
        }
        Some((outputs, covered))
    }
}
