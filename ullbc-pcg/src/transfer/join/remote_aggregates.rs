use super::*;

/// Remote region supplying a current projection, with the preheader edges that carry it.
type RemoteInputPaths = BTreeMap<LifetimeProjection, Vec<(LifetimeProjection, Vec<usize>)>>;

impl State<'_> {
    /// Cut a carried reference which initially borrows a scalar and is later
    /// redirected through a reference field of an owned argument.
    pub fn summarize_owned_field_reborrows(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        nested: &BTreeSet<Place>,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        if !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty() {
            return None;
        }
        let mut edges = self.graph.edges.iter();
        let seed = edges.find_map(|edge| match *edge {
            Edge::Borrow {
                location,
                borrowed: root @ Place::Local(_),
                borrowed_at: None,
                assigned,
                borrow_kind: BorrowKind::Mutable,
            } => Some((location, root, assigned)),
            _ => None,
        })?;
        let (reserve, root, carried) = seed;
        if self.graph.edges.len() != 2
            || !self.place_projections(root).is_empty()
            || self.graph.capability(root).is_some()
            || !self.initialized(root)
            || self.place_projections(carried.place()) != [carried]
            || loops.requirements[&head].get(&carried.place()) != Some(&false)
        {
            return None;
        }
        let (owner, remote) = self.graph.edges.iter().find_map(|edge| match *edge {
            Edge::InitialBorrowFlow { argument, to } if to.place() == Place::Local(argument) => {
                Some((argument, to))
            }
            _ => None,
        })?;
        if self.references.contains_key(&owner)
            || self.local_projections(owner) != [remote]
            || loops.requirements[&head].get(&remote.place()) != Some(&false)
            || loops.requirements[&head]
                .keys()
                .any(|p| p.local() == root.local())
            || !borrowck.projection_outlives(remote, carried)
        {
            return None;
        }
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let scope = &borrowck.point(at).before;
        let initial_loan = borrowck.loan(reserve)?;
        if !scope.contains(&initial_loan.id)
            || !borrowck.loan_blocks_projection(initial_loan, carried, at)
        {
            return None;
        }
        let mut sources = BTreeSet::new();
        for &id in scope.iter().filter(|id| **id != initial_loan.id) {
            let loan = &loans[id];
            let place = loan.borrowed;
            let parent = place.deref_parent()?;
            if !nested.contains(&place)
                || place.local() != owner
                || self.through_shared(place)
                || !loops.members[&head].contains(&loan.reserve.block)
                || loan.kind != BorrowKind::Mutable
                || !borrowck.loan_blocks_projection(borrowck.loan(loan.reserve)?, carried, at)
                || !self
                    .place_projections(parent)
                    .iter()
                    .any(|&p| borrowck.projection_outlives(remote, p))
            {
                return None;
            }
            sources.insert(place);
        }
        if &sources != nested || sources.is_empty() {
            return None;
        }

        let mut draft = self.clone();
        for place in loops.blockers[&head]
            .iter()
            .copied()
            .filter(|p| p.local() == owner)
        {
            if matches!(place, Place::Field { .. }) {
                draft
                    .expand_to(place, Some(Capability::Exclusive), &mut Vec::new())
                    .ok()?;
            }
        }
        let mut targets = BTreeSet::from([carried, remote]);
        for cap in &draft.graph.capabilities {
            if cap.place.local() == owner {
                if cap.capability != Capability::Exclusive || !draft.initialized(cap.place) {
                    return None;
                }
                targets.extend(draft.place_projections(cap.place));
            }
        }
        if !sources.iter().all(|p| {
            draft.graph.capability(p.deref_parent().unwrap()) == Some(Capability::Exclusive)
        }) {
            return None;
        }
        draft.graph.edges.clear();
        for to in targets {
            if !borrowck.projection_outlives(remote, to) {
                return None;
            }
            draft.graph.edges.push(Edge::LoopAbstraction {
                head,
                argument: owner,
                source_region: Some(remote.region),
                to,
            });
        }
        draft.graph.edges.push(Edge::LocalLoopAbstraction {
            head,
            borrowed: root,
            borrowed_at: None,
            to: carried,
        });
        *self = draft;
        Some(())
    }

    /// Check the dependencies of the loop's next owned value and carried
    /// reference separately. A local seed may supply the reference, while
    /// every projected field of the new owned value must come from its owner.
    pub fn covers_owned_field_reborrows(
        &self,
        head: u::BlockId,
        pred: u::BlockId,
        loops: &loops::Loops,
        program: &Program,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        let reads = self.iteration_read_sources(head, pred, &loops.members[&head], program, traces);
        let mut bounds = BTreeMap::<LifetimeProjection, BTreeSet<Node>>::new();
        for edge in &header.edges {
            let to = match *edge {
                Edge::LoopAbstraction { head: h, to, .. }
                | Edge::LocalLoopAbstraction { head: h, to, .. }
                    if h == head && header.condition(edge).is_none() =>
                {
                    to
                }
                _ => return None,
            };
            bounds.entry(to).or_default().extend(edge.sources());
        }
        let mut available = self.clone();
        for to in bounds.keys() {
            let place = to.place();
            if matches!(place, Place::Field { .. })
                && available.graph.capability(place).is_none()
                && !available.graph.expanded.contains(&place)
            {
                available
                    .expand_owned_with_projections(
                        place,
                        Capability::Exclusive,
                        None,
                        &mut Vec::new(),
                    )
                    .ok()?;
            }
        }
        let mut used = BTreeSet::new();
        for (output, allowed) in bounds {
            let mut current = available
                .graph
                .edges
                .iter()
                .flat_map(Edge::targets)
                .filter_map(|n| {
                    let Node::LifetimeProjection(p) = n else {
                        return None;
                    };
                    (p.place() == output.place()
                        && p.region == output.region
                        && p.base_label.is_none()
                        && matches!(p.label, None | Some(ProjectionLabel::Before(_))))
                    .then_some(p)
                })
                .collect::<BTreeSet<_>>()
                .into_iter();
            let projection = current.next()?;
            if current.next().is_some() {
                return None;
            }
            let path = available.aggregate_backedge_dependencies(
                projection,
                traces,
                reads.as_ref(),
                |edge| {
                    let to = match *edge {
                        Edge::LoopAbstraction { to, .. }
                        | Edge::LocalLoopAbstraction { to, .. } => to,
                        _ => return None,
                    };
                    Some(
                        allowed.contains(&edge.sources()[0])
                            && super::field_backedge::before_loop_labels(edge, to, traces)
                                .is_some_and(|original| header.edges.contains(&original)),
                    )
                },
            )?;
            for edge in path {
                if let Edge::Borrow {
                    location,
                    borrowed,
                    borrow_kind,
                    assigned,
                    ..
                } = edge
                {
                    let fact = borrowck.loan(*location)?;
                    if !renewed.contains(&edge) || *borrow_kind != BorrowKind::Mutable
                        || !matches!(borrowed, Place::DerefField { .. })
                        || !borrowck.loan_blocks_projection(fact, output, Location {block:head,statement_index:0})
                        || !traces.get(&location.block)?.get(location.statement_index)?.phase(EvalStmtPhase::PostMain)
                            .actions.iter().any(|action| matches!(&action.action, Action::AddEdge {edge: Edge::Borrow {
                                location: at, borrowed: place, assigned: pointer, borrowed_at: None, borrow_kind: kind
                            }, ..} if at == location && place == borrowed && pointer.place() == assigned.place()
                                && pointer.region == assigned.region && kind == borrow_kind))
                    {
                        return None;
                    }
                }
                used.insert(edge);
            }
        }
        renewed.iter().all(|edge| used.contains(edge)).then_some(())
    }

    /// Follow whole-value transfers through retired slots to the current loop
    /// input. Only consume a move chain when all its edges describe the same
    /// path and no intermediate projection has another consumer.
    fn owned_loop_inputs(&self, usages: &loops::Usages) -> Option<RemoteInputPaths> {
        let mut inputs = BTreeMap::<_, Vec<_>>::new();
        for (index, edge) in self.graph.edges.iter().enumerate() {
            let Edge::InitialBorrowFlow { argument, to } = *edge else {
                if !matches!(
                    edge,
                    Edge::BorrowFlow {
                        operand: OperandKind::Move,
                        ..
                    }
                ) {
                    return None;
                }
                continue;
            };
            if to.place() != Place::Local(argument) || to.label.is_some() {
                return None;
            }
            let root = LifetimeProjection {
                base_label: None,
                ..to
            };
            let mut at = to;
            let mut path = vec![index];
            while at.base_label.is_some() {
                let node = Node::LifetimeProjection(at);
                let mut uses = self
                    .graph
                    .edges
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.sources().contains(&node));
                let (
                    next,
                    Edge::BorrowFlow {
                        from,
                        to,
                        operand: OperandKind::Move,
                    },
                ) = uses.next()?
                else {
                    return None;
                };
                if uses.next().is_some()
                    || path.contains(&next)
                    || *from != at
                    || to.base != ProjectionBase::Local
                    || to.label.is_some()
                    || self.graph.condition(edge) != self.graph.condition(&self.graph.edges[next])
                    || self
                        .graph
                        .edges
                        .iter()
                        .filter(|e| e.targets().contains(&node))
                        .count()
                        != 1
                {
                    return None;
                }
                path.push(next);
                at = *to;
            }
            if usages.keys().any(|p| p.local() == at.reference) {
                inputs.entry(at).or_default().push((root, path));
            }
        }
        // A guarded current slot must receive a value on every arm. Joining
        // unrelated branch choices would not establish this property.
        for paths in inputs.values() {
            let mut branch = None;
            let mut chosen = BTreeSet::new();
            let mut unconditional = false;
            for (_, path) in paths {
                let Some(condition) = self.graph.condition(&self.graph.edges[path[0]]) else {
                    unconditional = true;
                    continue;
                };
                let [choice] = condition.0.as_slice() else {
                    return None;
                };
                if branch.is_some_and(|b| b != (choice.from, choice.successors)) {
                    return None;
                }
                branch = Some((choice.from, choice.successors));
                chosen.extend(choice.chosen.iter().copied());
            }
            if !unconditional && !branch.is_some_and(|(_, successors)| chosen.len() == successors) {
                return None;
            }
        }
        let covered: BTreeSet<_> = inputs
            .values()
            .flatten()
            .flat_map(|(_, path)| path.iter().copied())
            .collect();
        if self
            .graph
            .edges
            .iter()
            .enumerate()
            .any(|(idx, edge)| matches!(edge, Edge::BorrowFlow { .. }) && !covered.contains(&idx))
        {
            return None;
        }
        Some(inputs)
    }

    /// Build the remote projection part of MIR-PCG's loop abstraction for
    /// initialized owned arguments. Region-bearing fields that the loop
    /// accesses separately remain visible as outputs of the abstraction.
    pub fn summarize_owned_remote_loop(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        let at = Location {
            block: head,
            statement_index: 0,
        };
        if !self.validity.0.is_empty()
            || !borrowck.point(at).before.is_empty()
            || !loops.blockers[&head]
                .iter()
                .any(|p| matches!(p, Place::Field { .. }))
        {
            return None;
        }
        let inputs = self.owned_loop_inputs(&loops.requirements[&head])?;
        let roots: BTreeSet<_> = inputs
            .values()
            .flatten()
            .map(|(source, _)| *source)
            .collect();
        let mut places = BTreeSet::new();
        let mut cuts = Vec::new();
        let mut consumed = BTreeSet::new();
        for &place in &loops.blockers[&head] {
            let local = place.local();
            if !inputs.keys().any(|p| p.reference == local) || self.borrowed(place) {
                continue;
            }
            if self.references.contains_key(&local) {
                return None;
            }
            for output in self.place_projections(place) {
                let before = cuts.len();
                for root in &roots {
                    if borrowck.projection_outlives(*root, output) {
                        cuts.push(Edge::LoopAbstraction {
                            head,
                            argument: root.reference,
                            source_region: Some(root.region),
                            to: output,
                        });
                    }
                }
                if cuts.len() == before {
                    return None;
                }
                places.insert(place);
                for root in inputs
                    .keys()
                    .filter(|root| root.reference == local && root.region == output.region)
                {
                    consumed.insert(*root);
                }
            }
        }
        if !places.iter().any(|p| matches!(p, Place::Field { .. })) {
            return None;
        }

        // Expand only the owned capability tree. Each selected field gets
        // its projection directly from the same remote roots as in MIR-PCG.
        let mut staged = self.clone();
        for &field in places.iter().filter(|p| matches!(p, Place::Field { .. })) {
            staged
                .expand_to(field, Some(Capability::Exclusive), &mut Vec::new())
                .ok()?;
            if staged.graph.capability(field) != Some(Capability::Exclusive) {
                return None;
            }
        }
        if places.iter().any(|&place| !staged.initialized(place)) {
            return None;
        }
        // Removing a field expansion also disconnects siblings produced by that
        // expansion. Trace each exposed projection back through the actual
        // field path. A remote region of another sibling cannot supply it.
        for cap in &staged.graph.capabilities {
            let place = cap.place;
            if self.graph.capability(place).is_some() || places.contains(&place) {
                continue;
            }
            let layout = &self.locals[place.local().index()];
            for to in self.place_projections(place) {
                if !layout.field_prefixes(place).all(|prefix| {
                    self.place_projections(prefix)
                        .iter()
                        .any(|p| p.region == to.region)
                }) {
                    return None;
                }
                let parent = self
                    .local_projections(place.local())
                    .into_iter()
                    .find(|p| p.region == to.region)?;
                for (source, _) in inputs.get(&parent)? {
                    cuts.push(Edge::LoopAbstraction {
                        head,
                        argument: source.reference,
                        source_region: Some(source.region),
                        to,
                    });
                }
            }
        }
        let removed: BTreeSet<_> = consumed
            .into_iter()
            .flat_map(|p| inputs[&p].iter())
            .flat_map(|(_, path)| path.iter().map(|&i| &self.graph.edges[i]))
            .collect();
        staged.graph.edges.retain(|edge| !removed.contains(edge));
        staged
            .graph
            .edge_conditions
            .retain(|c| !removed.contains(&c.edge));
        staged.graph.edges.extend(cuts);
        *self = staged;
        Some(())
    }

    pub fn covers_owned_remote_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> bool {
        let mut outputs = BTreeMap::<LifetimeProjection, BTreeSet<Node>>::new();
        for edge in &header.edges {
            if let Edge::LoopAbstraction { head: h, to, .. } = *edge
                && h == head
            {
                outputs.entry(to).or_default().extend(edge.sources());
            }
        }
        if outputs.is_empty() {
            return false;
        }
        let mut available = self.clone();
        for output in outputs.keys() {
            let field = output.place();
            if matches!(field, Place::Field { .. })
                && available
                    .expand_owned_with_projections(
                        field,
                        Capability::Exclusive,
                        None,
                        &mut Vec::new(),
                    )
                    .is_err()
            {
                return false;
            }
        }
        let mut covered = BTreeSet::new();
        for (output, origins) in outputs {
            let Some(edges) =
                available.aggregate_backedge_dependencies(output, traces, None, |edge| {
                    let Edge::LoopAbstraction { head: h, to, .. } = *edge else {
                        return None;
                    };
                    let mut original = edge.clone();
                    original.rename_projection(
                        to,
                        LifetimeProjection {
                            label: None,
                            base_label: None,
                            ..to
                        },
                    );
                    Some(
                        h == head
                            && header.edges.contains(&original)
                            && origins.contains(&edge.sources()[0]),
                    )
                })
            else {
                return false;
            };
            covered.extend(edges);
        }
        renewed.iter().all(|edge| covered.contains(edge))
    }
}
