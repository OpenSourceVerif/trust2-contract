use super::*;

impl State<'_> {
    /// Cut the original reference loan and the loan of a loop-carried aggregate.
    /// The latter can block another local through both its storage and its region.
    pub fn summarize_carried_aggregate_loan(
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
        let scope = &borrowck.point(at).before;
        let (inner, outer): (Vec<_>, Vec<_>) = scope
            .iter()
            .map(|&id| &loans[id])
            .partition(|l| loops.members[&head].contains(&l.reserve.block));
        let ([carried], [seed]) = (inner.as_slice(), outer.as_slice()) else {
            return None;
        };
        let (Place::Local(owner), Place::Deref(root)) = (carried.borrowed, seed.borrowed) else {
            return None;
        };
        if !matches!(
            carried.kind,
            BorrowKind::Mutable | BorrowKind::TwoPhaseMutable
        ) || seed.kind != BorrowKind::Mutable
            || self.references.contains_key(&owner)
            || self.through_shared(seed.borrowed)
            || !self.place_projections(seed.borrowed).is_empty()
        {
            return None;
        }
        let owner_regions = self.place_projections(carried.borrowed);
        let [internal] = owner_regions.as_slice() else {
            return None;
        };
        let mut candidates = Vec::new();
        for (&p, &read) in &loops.requirements[&head] {
            let Place::Local(_) = p else { return None };
            if read
                || !self.initialized(p)
                || self.graph.capability(p) != Some(Capability::Exclusive)
            {
                return None;
            }
            let projections = self.place_projections(p);
            let [projection] = projections.as_slice() else {
                return None;
            };
            candidates.push(*projection);
        }
        let seed_fact = borrowck.loan(seed.reserve)?;
        let carried_fact = borrowck.loan(carried.reserve)?;
        let version = |p: LifetimeProjection| LifetimeProjection {
            label: (p == *internal).then_some(ProjectionLabel::Loop { loop_head: head }),
            ..p
        };
        let mut cuts = Vec::new();
        for p in candidates.iter().copied() {
            if !borrowck.loan_blocks_projection(seed_fact, p, at) {
                return None;
            }
            cuts.push(Edge::LocalLoopAbstraction {
                head,
                borrowed: seed.borrowed,
                borrowed_at: None,
                to: version(p),
            });
            if p.reference != owner && borrowck.loan_blocks_projection(carried_fact, p, at) {
                cuts.push(Edge::LocalLoopAbstraction {
                    head,
                    borrowed: carried.borrowed,
                    borrowed_at: None,
                    to: p,
                });
                if !borrowck.projection_outlives(*internal, p)
                    || borrowck.projection_outlives(p, *internal)
                {
                    return None;
                }
                cuts.push(Edge::ProjectionLoopAbstraction {
                    head,
                    from: version(*internal),
                    to: p,
                });
            }
        }
        if !candidates.contains(internal)
            || !cuts
                .iter()
                .any(|e| matches!(e, Edge::ProjectionLoopAbstraction { .. }))
        {
            return None;
        }
        let first = self.graph.edges.iter().position(|edge| match edge {
            Edge::Borrow {
                location,
                borrowed,
                borrowed_at: None,
                assigned,
                borrow_kind: BorrowKind::Mutable,
            } => {
                *location == seed.reserve
                    && *borrowed == seed.borrowed
                    && candidates.contains(assigned)
            }
            _ => false,
        })?;
        for (index, edge) in self.graph.edges.iter().enumerate() {
            let supplies_root = match edge {
                Edge::Deref { reference, .. } => *reference == root,
                Edge::InitialBorrowFlow { argument, .. } => *argument == root,
                _ => false,
            };
            if index != first && !supplies_root {
                return None;
            }
        }
        self.graph.edges.splice(first..=first, cuts);
        self.graph.set_capability(carried.borrowed, None);
        Some(())
    }
}

/// Reconstruct each exit projection from concrete loan creation, calls, and the
/// original header. Memoization keys include the graph version used for a call writeback.
struct IterationProof<'a, 'state, 'bc> {
    exit: &'a State<'state>,
    header: &'a Graph,
    head: u::BlockId,
    owner: LifetimeProjection,
    traces: &'a BTreeMap<u::BlockId, Vec<PointResult>>,
    borrowck: &'a borrowck::BorrowContext<'bc>,
    roots: BTreeMap<(Option<Location>, Node), BTreeSet<Node>>,
    visiting: BTreeSet<(Option<Location>, Node)>,
    used: BTreeSet<&'a Edge>,
}

impl IterationProof<'_, '_, '_> {
    fn check_header_generation(&self, edge: &Edge, target: LifetimeProjection) -> Option<()> {
        let mut observed = edge.clone();
        let mut p = target;
        if p.base_label.is_some() {
            let prior = self
                .exit
                .loop_target_before_write(&observed, p, self.traces)?;
            observed.rename_projection(p, prior);
            p = prior;
        }
        if let Some(ProjectionLabel::Before(s)) = p.label {
            let phase = self
                .traces
                .get(&s.location.block)?
                .get(s.location.statement_index)?
                .phase(s.phase);
            let mut before = &phase.before;
            let mut witnessed = None;
            for a in &phase.actions {
                if let Action::LabelProjection { from, to, .. } = a.action
                    && to == p
                {
                    let mut prior = observed.clone();
                    prior.rename_projection(to, from);
                    if before.edges.contains(&prior)
                        && !before.edges.contains(&observed)
                        && a.after.edges.contains(&observed)
                        && before.condition(&prior) == a.after.condition(&observed)
                    {
                        witnessed = Some(prior);
                    }
                }
                before = &a.after;
            }
            observed = witnessed?;
        }
        if !self.header.edges.contains(&observed) {
            return None;
        }
        Some(())
    }

    fn inputs(&mut self, archive: Option<Location>, node: Node) -> Option<BTreeSet<Node>> {
        let key = (archive, node);
        if let Some(set) = self.roots.get(&key) {
            return Some(set.clone());
        }
        if !self.visiting.insert(key) {
            return None;
        }
        let graph = if let Some(p) = archive {
            self.traces.get(&p.block)?.get(p.statement_index)?.after()
        } else {
            &self.exit.graph
        };
        let mut roots = BTreeSet::new();
        for edge in graph.edges.iter().filter(|e| e.targets().contains(&node)) {
            if !self.exit.dependency_holds(graph, edge) {
                return None;
            }
            self.used.insert(edge);
            match edge {
                Edge::LocalLoopAbstraction {
                    head,
                    borrowed,
                    borrowed_at: None,
                    to,
                } if *head == self.head => {
                    self.check_header_generation(edge, *to)?;
                    roots.insert(Node::Place(*borrowed));
                }
                Edge::Borrow {
                    location,
                    borrowed,
                    ..
                } => {
                    let point = self
                        .traces
                        .get(&location.block)?
                        .get(location.statement_index)?;
                    let created = created_at(point, edge);
                    if !created {
                        return None;
                    }
                    if *borrowed == self.owner.place() {
                        let fact = self.borrowck.loan(*location)?;
                        if !self
                            .borrowck
                            .point(Location {
                                block: self.head,
                                statement_index: 0,
                            })
                            .before
                            .contains(&fact.id)
                            || edge.sources() != [Node::Place(*borrowed)]
                        {
                            return None;
                        }
                        roots.insert(Node::Place(*borrowed));
                    } else {
                        roots.extend(self.inputs(archive, edge.sources()[0])?);
                    }
                }
                Edge::BorrowFlow {
                    from,
                    to,
                    operand: OperandKind::BorrowOutlives { .. },
                } if from.place() == self.owner.place() => {
                    let Some(ProjectionLabel::Before(s)) = from.label else {
                        return None;
                    };
                    if s.phase != EvalStmtPhase::PostMain
                        || from.base_label.is_some()
                        || from.region != self.owner.region
                    {
                        return None;
                    }
                    let fact = self.borrowck.loan(s.location)?;
                    let point = self
                        .traces
                        .get(&s.location.block)?
                        .get(s.location.statement_index)?;
                    let recorded = recorded_additions(point).any(|action| match (action, edge) {
                        (
                            Edge::BorrowFlow {
                                from: initial,
                                to: receiver,
                                operand,
                            },
                            Edge::BorrowFlow { operand: kind, .. },
                        ) => {
                            initial == from
                                && receiver.place() == to.place()
                                && receiver.region == to.region
                                && operand == kind
                        }
                        _ => false,
                    });
                    if !recorded
                        || fact.borrowed != self.owner.reference
                        || !fact.is_mutable
                        || !self
                            .borrowck
                            .point(Location {
                                block: self.head,
                                statement_index: 0,
                            })
                            .before
                            .contains(&fact.id)
                    {
                        return None;
                    }
                    roots.insert(Node::LifetimeProjection(self.owner));
                    roots.extend(self.inputs(archive, Node::LifetimeProjection(*from))?);
                }
                Edge::Deref { projection, .. } => {
                    roots.extend(self.inputs(archive, Node::LifetimeProjection(*projection))?);
                }
                Edge::BorrowFlow {
                    operand:
                        OperandKind::Move
                        | OperandKind::Copy
                        | OperandKind::Aggregate { .. }
                        | OperandKind::Future(_),
                    ..
                }
                | Edge::BorrowExpansion { .. }
                | Edge::ProjectionExpansion { .. } => {
                    for source in edge.sources() {
                        roots.extend(self.inputs(archive, source)?);
                    }
                }
                Edge::CallAbstraction {
                    location,
                    from,
                    ..
                } => {
                    let point = self
                        .traces
                        .get(&location.block)?
                        .get(location.statement_index)?;
                    if !created_at(point, edge) {
                        return None;
                    }
                    for source in from {
                        roots.extend(self.inputs(archive, source.node())?);
                    }
                }
                _ => return None,
            }
        }
        if roots.is_empty() {
            let Node::LifetimeProjection(p) = node else {
                return None;
            };
            let Some(ValueSnapshot::Before(moved)) = p.base_label else {
                return None;
            };
            if moved.phase != EvalStmtPhase::PostOperands || p.label.is_some() {
                return None;
            }
            let q = LifetimeProjection {
                label: Some(ProjectionLabel::After {
                    after_block: moved.location.block,
                }),
                ..p
            };
            let after = self
                .traces
                .get(&moved.location.block)?
                .get(moved.location.statement_index)?
                .after();
            if !after.edges.iter().any(|e|matches!(e,Edge::CallAbstraction{location,to,..} if *location==moved.location && to.contains(&q))) {return None;}
            roots.extend(self.inputs(Some(moved.location), Node::LifetimeProjection(q))?);
        }
        self.visiting.remove(&key);
        self.roots.insert(key, roots.clone());
        Some(roots)
    }
}

impl State<'_> {
    pub fn covers_carried_aggregate_loan(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        let mut bounds = BTreeMap::<LifetimeProjection, BTreeSet<Node>>::new();
        let mut carriers = BTreeSet::new();
        for e in &header.edges {
            let to = match e {
                Edge::ProjectionLoopAbstraction { head: h, from, to } if *h == head => {
                    carriers.insert(*from);
                    *to
                }
                Edge::LocalLoopAbstraction { head: h, to, .. } if *h == head => *to,
                _ => continue,
            };
            bounds.entry(to).or_default().extend(e.sources());
        }
        let mut iter = carriers.into_iter();
        let owner = iter.next()?;
        if iter.next().is_some() {
            return None;
        }
        let mut proof = IterationProof {
            exit: self,
            header,
            head,
            owner,
            traces,
            borrowck,
            roots: BTreeMap::new(),
            visiting: BTreeSet::new(),
            used: BTreeSet::new(),
        };
        for (output, allowed) in bounds {
            let versions: BTreeSet<_> = self
                .graph
                .edges
                .iter()
                .flat_map(Edge::targets)
                .filter_map(|n| match n {
                    Node::LifetimeProjection(p)
                        if p.place() == output.place()
                            && p.region == output.region
                            && p.base_label.is_none() =>
                    {
                        Some(p)
                    }
                    _ => None,
                })
                .collect();
            if versions.is_empty() {
                return None;
            }
            if output == owner {
                let current: Vec<_> = versions
                    .iter()
                    .copied()
                    .filter(|p| p.label != Some(ProjectionLabel::Future))
                    .collect();
                let [value] = current.as_slice() else {
                    return None;
                };
                if proof.inputs(None, Node::LifetimeProjection(*value))? != allowed {
                    return None;
                }
            }
            for p in versions {
                let roots = proof.inputs(None, Node::LifetimeProjection(p))?;
                if p.label == Some(ProjectionLabel::Future) {
                    // Identity writeback of this same owned slot. Its current value
                    // has already been proved independently against the entry roots.
                    if output != owner {
                        return None;
                    }
                    let incoming: Vec<_> = self
                        .graph
                        .edges
                        .iter()
                        .filter(|e| e.targets().contains(&Node::LifetimeProjection(p)))
                        .collect();
                    let mut values = incoming.iter().filter_map(|e| match e {
                        Edge::BorrowFlow {
                            from,
                            operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf),
                            ..
                        } if from.place() == p.place()
                            && from.region == p.region
                            && from.base_label.is_none() =>
                        {
                            Some(*from)
                        }
                        _ => None,
                    });
                    let source = values.next()?;
                    if values.next().is_some()
                        || proof.inputs(None, Node::LifetimeProjection(source))? != allowed
                        || !incoming.iter().any(|e| {
                            matches!(
                                e,
                                Edge::BorrowFlow {
                                    operand: OperandKind::Future(FutureEdgeKind::FromExpansion),
                                    ..
                                }
                            )
                        })
                        || !incoming.iter().all(|e| {
                            matches!(
                                e,
                                Edge::BorrowFlow {
                                    operand: OperandKind::Future(
                                        FutureEdgeKind::FromExpansion
                                            | FutureEdgeKind::ToFutureSelf
                                    ),
                                    ..
                                }
                            )
                        })
                    {
                        return None;
                    }
                    let mut via_self = allowed.clone();
                    via_self.insert(Node::LifetimeProjection(owner));
                    if roots != via_self {
                        return None;
                    }
                } else if roots != allowed {
                    return None;
                }
            }
        }
        renewed
            .iter()
            .all(|e| proof.used.contains(*e))
            .then_some(())
    }
}
