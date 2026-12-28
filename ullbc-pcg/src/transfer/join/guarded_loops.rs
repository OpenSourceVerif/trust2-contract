//! Retain the outputs of a preheader dependency graph when it is summarized.
use super::*;

pub(super) struct Dependencies {
    from: BTreeMap<Node, Vec<usize>>,
    to: BTreeMap<Node, Vec<usize>>,
}

struct PlainCallBackedge<'a, 'facts> {
    program: &'a input::Program,
    borrowck: &'a borrowck::BorrowContext<'facts>,
    loans: &'a [AnalysisLoan],
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BackedgeNode {
    archive: Option<Location>,
    node: Node,
    output: LifetimeProjection,
    returned: Option<LifetimeProjection>,
}

impl Dependencies {
    pub(super) fn new(edges: &[Edge]) -> Self {
        let mut from = BTreeMap::<_, Vec<_>>::new();
        let mut to = BTreeMap::<_, Vec<_>>::new();
        for (index, edge) in edges.iter().enumerate() {
            for source in edge.sources() {
                from.entry(source).or_default().push(index);
            }
            for target in edge.targets() {
                to.entry(target).or_default().push(index);
            }
        }
        Self { from, to }
    }

    fn from(&self, node: Node) -> impl Iterator<Item = usize> + '_ {
        self.from.get(&node).into_iter().flatten().copied()
    }

    pub(super) fn to(&self, node: Node) -> impl Iterator<Item = usize> + '_ {
        self.to.get(&node).into_iter().flatten().copied()
    }

    /// Retain just the segments that start and end at the new abstraction.
    pub(super) fn cut(&self, edges: &[Edge], boundary: &BTreeSet<Node>) -> BTreeSet<usize> {
        let mut pending: Vec<_> = boundary.iter().flat_map(|&node| self.from(node)).collect();
        let mut reached = BTreeSet::new();
        let mut endings = Vec::new();
        while let Some(index) = pending.pop() {
            if !reached.insert(index) {
                continue;
            }
            let targets = edges[index].targets();
            if targets.iter().any(|node| boundary.contains(node)) {
                endings.push(index);
            } else {
                pending.extend(targets.into_iter().flat_map(|node| self.from(node)));
            }
        }
        let mut cut = BTreeSet::new();
        while let Some(index) = endings.pop() {
            if cut.insert(index) {
                endings.extend(
                    edges[index]
                        .sources()
                        .into_iter()
                        .flat_map(|node| self.to(node).filter(|prior| reached.contains(prior))),
                );
            }
        }
        cut
    }

    pub(super) fn escaping_outputs(
        &self,
        edges: &[Edge],
        boundary: &BTreeSet<Node>,
        cut: &BTreeSet<usize>,
    ) -> BTreeSet<(Node, Node)> {
        let outputs: BTreeSet<_> = cut
            .iter()
            .flat_map(|&index| edges[index].targets())
            .filter(|node| !boundary.contains(node))
            .collect();
        let mut links = BTreeSet::new();
        for output in outputs {
            let outgoing: Vec<_> = self.from(output).collect();
            if !outgoing.is_empty() && outgoing.iter().all(|index| cut.contains(index)) {
                continue;
            }
            let mut pending = vec![output];
            let mut seen = BTreeSet::new();
            while let Some(node) = pending.pop() {
                if !seen.insert(node) {
                    continue;
                }
                let in_summary = boundary.contains(&node);
                let mut incoming = self.to(node).peekable();
                if in_summary
                    || incoming.peek().is_none()
                    || self.to(node).any(|index| !cut.contains(&index))
                {
                    if node != output {
                        links.insert((node, output));
                    }
                }
                if !in_summary {
                    pending.extend(
                        incoming
                            .filter(|index| cut.contains(index))
                            .flat_map(|index| edges[index].sources()),
                    );
                }
            }
        }
        links
    }
}

impl State<'_> {
    /// Cut preheader paths rooted at borrowed places with no region projections
    /// of their own. As in MIR-PCG, an in-scope loan of a reachable root can
    /// block more loop outputs than its concrete preheader path reaches.
    pub fn summarize_plain_call_preheader(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        if !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty() {
            return None;
        }
        let at = Location { block: head, statement_index: 0 };
        let mut outputs = Vec::new();
        for (&place, &read) in usages {
            let projections = self.place_projections(place);
            if read || projections.is_empty() {
                continue;
            }
            let [projection] = projections.as_slice() else { return None };
            if !matches!(place, Place::Local(_))
                || self.graph.capability(place) != Some(Capability::Exclusive)
            {
                return None;
            }
            outputs.push(*projection);
        }
        let edges = &self.graph.edges;
        let deps = Dependencies::new(edges);
        let mut available = BTreeMap::<_, Vec<_>>::new();
        for &id in &borrowck.point(at).before {
            let loan = &loans[id];
            let root = loan.borrowed;
            if matches!(loan.kind, BorrowKind::Mutable | BorrowKind::TwoPhaseMutable)
                && !usages.contains_key(&root)
                && self.graph.capability(root).is_none()
                && self.place_projections(root).is_empty()
                && edges.iter().any(|edge| matches!(edge,
                    Edge::Borrow { location, borrowed_at: None, .. } if *location == loan.reserve))
            {
                available.entry(root).or_default().push(borrowck.loan(loan.reserve)?);
            }
        }
        let mut boundary = BTreeSet::new();
        let mut summary = Vec::new();
        for to in outputs {
            let target = Node::LifetimeProjection(to);
            let mut pending = vec![target];
            let mut seen = BTreeSet::new();
            while let Some(node) = pending.pop() {
                if !seen.insert(node) {
                    continue;
                }
                if let Node::Place(root) = node
                    && let Some(root_loans) = available.get(&root)
                {
                    if !root_loans.iter().any(|loan| borrowck.loan_blocks_projection(loan, to, at)) {
                        return None;
                    }
                    boundary.insert(node);
                } else {
                    let mut incoming = deps.to(node).peekable();
                    if incoming.peek().is_none() {
                        return None;
                    }
                    pending.extend(incoming.flat_map(|index| edges[index].sources()));
                }
            }
            boundary.insert(target);
        }
        for &source in &boundary {
            let Node::Place(root) = source else { continue };
            for &target in &boundary {
                let Node::LifetimeProjection(to) = target else { continue };
                if available[&root].iter().any(|loan| borrowck.loan_blocks_projection(loan, to, at)) {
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
        // A reborrow of a call result can put the call just upstream of the
        // cut. Keep that call and its dereference in the preheader graph.
        let call_supplies_root = |index: &usize| {
            let Edge::Borrow { borrowed, borrowed_at: None, .. } = edges[*index] else { return false };
            deps.to(Node::Place(borrowed)).any(|src| {
                let Edge::Deref { projection, .. } = edges[src] else { return false };
                deps.to(Node::LifetimeProjection(projection)).any(|producer|
                    matches!(edges[producer], Edge::CallAbstraction { .. }))
            })
        };
        let call_in_cut = cut.iter().any(|&index| matches!(edges[index], Edge::CallAbstraction { .. }));
        if cut.is_empty() || (!call_in_cut && !cut.iter().all(call_supplies_root))
            || !deps.escaping_outputs(edges, &boundary, &cut).is_empty()
            || boundary.iter().any(|&node| match node {
                Node::LifetimeProjection(_) => {
                    !summary.iter().any(|edge| edge.targets().contains(&node))
                        || !deps.to(node).any(|index| cut.contains(&index))
                        || deps.to(node).any(|index| !cut.contains(&index))
                }
                Node::Place(_) => !summary.iter().any(|edge| edge.sources().contains(&node)),
                _ => unreachable!("loop cut boundary contains only current places and projections"),
            })
        {
            return None;
        }
        self.graph.edges = edges.iter().enumerate()
            .filter(|(index, _)| !cut.contains(index))
            .map(|(_, edge)| edge.clone())
            .chain(summary)
            .collect();
        Some(())
    }

    pub fn summarize_guarded_preheader(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        // The graph came in along one guarded path. All replacement edges
        // must inherit that path, including edges to historical call outputs.
        if self.validity.0.is_empty()
            || !self
                .graph
                .edges
                .iter()
                .any(|e| matches!(e, Edge::CallAbstraction { .. }))
            || self
                .graph
                .edges
                .iter()
                .any(|edge| self.graph.condition(edge) != Some(&self.validity))
        {
            return None;
        }
        let at = Location {
            block: head,
            statement_index: 0,
        };
        let blockers: Vec<_> = usages
            .iter()
            .filter_map(|(&place, &read)| {
                let projections = self.place_projections(place);
                (!read
                    && matches!(place, Place::Local(_))
                    && self.initialized(place)
                    && !projections.is_empty())
                .then_some(projections)
            })
            .collect();
        let mut available = BTreeMap::<_, Vec<_>>::new();
        for &id in &borrowck.point(at).before {
            let loan = &loans[id];
            if loan.kind == BorrowKind::Mutable
                && matches!(loan.borrowed, Place::Local(_))
                && !usages.contains_key(&loan.borrowed)
                && self.initialized(loan.borrowed)
                && self.graph.capability(loan.borrowed).is_none()
            {
                available
                    .entry(loan.borrowed)
                    .or_default()
                    .push(borrowck.loan(loan.reserve)?);
            }
        }
        let deps = Dependencies::new(&self.graph.edges);
        let mut roots = BTreeSet::new();
        for &output in blockers.iter().flatten() {
            let mut pending = vec![Node::LifetimeProjection(output)];
            let mut seen = BTreeSet::new();
            while let Some(node) = pending.pop() {
                if !seen.insert(node) {
                    continue;
                }
                let place = match node {
                    Node::Place(p) => Some(p),
                    Node::LifetimeProjection(p) if p.base_label.is_none() => Some(p.place()),
                    _ => None,
                };
                if let Some(place) = place
                    && available.contains_key(&place)
                {
                    roots.insert(place);
                    continue;
                }
                pending.extend(
                    deps.to(node)
                        .flat_map(|index| self.graph.edges[index].sources()),
                );
            }
        }
        let mut summary = Vec::new();
        let mut labels = BTreeMap::new();
        for root in roots {
            for outputs in &blockers {
                if !outputs.iter().any(|&p| {
                    available[&root]
                        .iter()
                        .any(|loan| borrowck.loan_blocks_projection(loan, p, at))
                }) {
                    continue;
                }
                summary.push(Edge::LocalLoopAbstraction {
                    head,
                    borrowed: root,
                    borrowed_at: None,
                    to: outputs[0],
                });
                for projection in self.place_projections(root) {
                    let from = LifetimeProjection {
                        label: Some(ProjectionLabel::Loop { loop_head: head }),
                        ..projection
                    };
                    labels.insert(projection, from);
                    let targets: Vec<_> = outputs
                        .iter()
                        .copied()
                        .filter(|&p| borrowck.projection_outlives(projection, p))
                        .collect();
                    let mut writebacks = targets
                        .iter()
                        .copied()
                        .filter(|&to| {
                            self.references.get(&to.reference).is_some_and(|r| {
                                r.kind == BorrowKind::Mutable && r.region != to.region
                            }) && borrowck.projection_outlives(to, projection)
                        })
                        .peekable();
                    if writebacks.peek().is_some() {
                        let future = LifetimeProjection {
                            label: Some(ProjectionLabel::Future),
                            ..projection
                        };
                        summary.push(Edge::BorrowFlow {
                            from,
                            to: future,
                            operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf),
                        });
                        summary.extend(writebacks.map(|p| Edge::BorrowFlow {
                            from: p,
                            to: future,
                            operand: OperandKind::Future(FutureEdgeKind::FromExpansion),
                        }));
                    }
                    summary.extend(
                        targets
                            .into_iter()
                            .map(|to| Edge::ProjectionLoopAbstraction { head, from, to }),
                    );
                }
            }
        }
        if !summary
            .iter()
            .any(|edge| matches!(edge, Edge::ProjectionLoopAbstraction { .. }))
        {
            return None;
        }
        let mut graph = self.graph.clone();
        let found = self.projections();
        graph.relabel_edges(|edge| {
            for &projection in &found {
                let current = LifetimeProjection {
                    label: None,
                    ..projection
                };
                if projection.label != Some(ProjectionLabel::Future)
                    && let Some(&labelled) = labels.get(&current)
                {
                    edge.rename_projection(projection, labelled);
                }
            }
        });
        let boundary = summary
            .iter()
            .flat_map(|edge| edge.sources().into_iter().chain(edge.targets()))
            .collect();
        let deps = Dependencies::new(&graph.edges);
        let cut = deps.cut(&graph.edges, &boundary);
        if cut.is_empty() {
            return None;
        }
        let outputs = deps.escaping_outputs(&graph.edges, &boundary, &cut);
        if outputs.is_empty() {
            return None;
        }
        for (source, target) in outputs {
            let Node::LifetimeProjection(to) = target else {
                return None;
            };
            let Some(ValueSnapshot::Before(Snapshot {
                phase: EvalStmtPhase::PostOperands,
                location: call,
            })) = to.base_label
            else {
                return None;
            };
            if to.label != Some(ProjectionLabel::After { after_block: call.block })
                || !deps.to(target).any(|index| cut.contains(&index) && matches!(
                    graph.edges[index], Edge::CallAbstraction { location, .. } if location == call
                ))
            {
                return None;
            }
            summary.push(match source {
                Node::Place(borrowed) => Edge::LocalLoopAbstraction {
                    head,
                    borrowed,
                    borrowed_at: None,
                    to,
                },
                Node::LifetimeProjection(from) => {
                    Edge::ProjectionLoopAbstraction { head, from, to }
                }
                _ => return None,
            });
        }
        let removed: BTreeSet<_> = cut
            .into_iter()
            .map(|index| graph.edges[index].clone())
            .collect();
        if summary.iter().any(|edge| !edge.sources().iter().all(|node| {
            graph.edges.iter().filter(|edge| removed.contains(edge))
                .any(|edge| edge.sources().contains(node) || edge.targets().contains(node))
            || matches!(node, Node::LifetimeProjection(p) if p.label == Some(ProjectionLabel::Future))
        })) {
            return None;
        }
        graph.edges.retain(|edge| !removed.contains(edge));
        graph
            .edge_conditions
            .retain(|entry| !removed.contains(&entry.edge));
        for edge in summary {
            if !graph.edges.contains(&edge) {
                graph.edge_conditions.push(EdgeCondition {
                    edge: edge.clone(),
                    branch_choices: self.validity.clone(),
                });
                graph.edges.push(edge);
            }
        }
        self.graph = graph;
        Some(())
    }

    pub(super) fn guarded_loop_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> Option<bool> {
        if !header.edges.iter().any(|edge| matches!(edge,
            Edge::ProjectionLoopAbstraction { head: h, to, .. } if *h == head && to.base_label.is_some())
            && header.condition(edge).is_some())
        {
            return None;
        }
        Some(self.covers_multi_region_call_backedge(head, header, renewed, traces))
    }

    pub fn covers_plain_call_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
        program: &input::Program,
        borrowck: &borrowck::BorrowContext<'_>,
        loans: &[AnalysisLoan],
    ) -> bool {
        let plain = PlainCallBackedge { program, borrowck, loans };
        self.check_call_backedge(head, header, renewed, traces, Some(&plain)).is_some()
    }

    pub fn covers_multi_region_call_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> bool {
        self.check_call_backedge(head, header, renewed, traces, None).is_some()
    }

    fn check_call_backedge(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
        plain: Option<&PlainCallBackedge<'_, '_>>,
    ) -> Option<()> {
        let outputs: BTreeSet<_> = header
            .edges
            .iter()
            .filter_map(|edge| match *edge {
                Edge::ProjectionLoopAbstraction { head: h, to, .. }
                | Edge::LocalLoopAbstraction { head: h, to, .. }
                    if h == head && to.base_label.is_none() =>
                {
                    Some(to)
                }
                _ => None,
            })
            .collect();
        let mut pending: Vec<_> = outputs
            .into_iter()
            .map(|output| (BackedgeNode {
                archive: None, node: Node::LifetimeProjection(output), output, returned: None,
            }, false))
            .collect();
        let mut checked = BTreeSet::new();
        let mut visiting = BTreeSet::new();
        let mut covered = BTreeSet::new();
        while let Some((key, done)) = pending.pop() {
            let BackedgeNode { archive, node, output, returned } = key;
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
            pending.push((key, true));
            let graph = if let Some(location) = archive {
                traces
                    .get(&location.block)?
                    .get(location.statement_index)?
                    .after()
            } else {
                &self.graph
            };
            let mut incoming = graph
                .edges
                .iter()
                .filter(|edge| edge.targets().contains(&node))
                .peekable();
            if incoming.peek().is_none() {
                let Node::LifetimeProjection(projection) = node else {
                    return None;
                };
                if projection.base == ProjectionBase::Local
                    && self.independent_referents.contains(&(
                        projection.reference,
                        projection.region,
                        projection.base_label,
                    ))
                {
                    if let Some(plain) = plain {
                        if returned.is_some() {
                            return None;
                        }
                        let (location, writeback) =
                            plain.receiver_writeback(projection, traces)?;
                        pending.push((BackedgeNode {
                            archive: Some(location),
                            node: Node::LifetimeProjection(writeback),
                            returned: Some(projection),
                            ..key
                        }, false));
                    }
                    continue;
                }
                let Some(ValueSnapshot::Before(moved)) = projection.base_label else {
                    return None;
                };
                if moved.phase != EvalStmtPhase::PostOperands || projection.label.is_some() {
                    return None;
                }
                let written_back = LifetimeProjection {
                    label: Some(ProjectionLabel::After {
                        after_block: moved.location.block,
                    }),
                    ..projection
                };
                let point = traces
                    .get(&moved.location.block)?
                    .get(moved.location.statement_index)?;
                if !point.after().edges.iter().any(|edge| {
                    matches!(edge, Edge::CallAbstraction { location, to, .. }
                    if *location == moved.location && to.contains(&written_back))
                }) {
                    return None;
                }
                pending.push((
                    BackedgeNode {
                        archive: Some(moved.location),
                        node: Node::LifetimeProjection(written_back),
                        ..key
                    },
                    false,
                ));
                continue;
            }
            for edge in incoming {
                if !self.dependency_holds(graph, edge) {
                    return None;
                }
                covered.insert(edge);
                match edge {
                    Edge::ProjectionLoopAbstraction { head: h, to, .. }
                    | Edge::LocalLoopAbstraction { head: h, to, .. }
                        if *h == head =>
                    {
                        let mut normalized = edge.clone();
                        if to.base_label.is_none() {
                            normalized
                                .rename_projection(*to, LifetimeProjection { label: None, ..*to });
                        } else if plain.is_some() && !header.edges.contains(edge) {
                            // Reassigning the loop-carried reference labels its previous
                            // value. Follow that value only across the recorded label action.
                            let restored = self.loop_target_before_write(edge, *to, traces)?;
                            normalized.rename_projection(*to, LifetimeProjection { label: None, ..restored });
                        }
                        if !header.edges.contains(&normalized)
                            || !self.dependency_holds(header, &normalized)
                        {
                            return None;
                        }
                        if let Some(plain) = plain {
                            let Edge::LocalLoopAbstraction { borrowed, borrowed_at: None, .. } = normalized
                            else { return None };
                            let cut = Edge::LocalLoopAbstraction {
                                head, borrowed, borrowed_at: None, to: output,
                            };
                            if !header.edges.contains(&cut) {
                                return None;
                            }
                            if let Some(returned) = returned {
                                let at = Location { block: head, statement_index: 0 };
                                if !plain.borrowck.point(at).before.iter().any(|&id| {
                                    let loan = &plain.loans[id];
                                    loan.borrowed == borrowed
                                        && plain.borrowck.compiler_outlives(loan.region, returned)
                                }) {
                                    return None;
                                }
                            }
                        }
                    }
                    Edge::BorrowFlow {
                        from,
                        operand:
                            OperandKind::Copy
                            | OperandKind::Move
                            | OperandKind::Future(_)
                            | OperandKind::BorrowOutlives { .. },
                        ..
                    }
                    | Edge::ProjectionExpansion { from, .. }
                    | Edge::Deref {
                        projection: from, ..
                    } => pending.push((BackedgeNode {
                        node: Node::LifetimeProjection(*from),
                        ..key
                    }, false)),
                    Edge::Borrow { borrowed, .. } if self.borrowed(*borrowed) => {
                        pending.push((BackedgeNode { node: edge.sources()[0], ..key }, false))
                    }
                    Edge::CallAbstraction { from, .. } if !from.is_empty() => {
                        pending.extend(from.iter().map(|source|
                            (BackedgeNode { node: source.node(), ..key }, false)));
                    }
                    _ => return None,
                }
            }
        }
        renewed
            .iter()
            .all(|edge| covered.contains(edge))
            .then_some(())
    }

    pub(super) fn loop_target_before_write(
        &self, edge: &Edge, target: LifetimeProjection, traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> Option<LifetimeProjection> {
        let Some(stamp @ ValueSnapshot::Before(snapshot)) = target.base_label else { return None };
        if snapshot.phase != EvalStmtPhase::PreMain { return None; }
        let point = traces.get(&snapshot.location.block)?.get(snapshot.location.statement_index)?;
        let phase = point.phases.iter().find(|p| p.phase == snapshot.phase)?;
        let current = LifetimeProjection { base_label: None, ..target };
        let mut prior = edge.clone();
        prior.rename_projection(target, current);
        let mut before = &phase.before;
        for action in &phase.actions {
            if matches!(action.action, Action::LabelPlace { place, snapshot } | Action::LabelPlaceForWrite { place, snapshot }
                if place == target.place() && snapshot == stamp)
                && before.edges.contains(&prior) && !before.edges.contains(edge)
                && action.after.edges.contains(edge) && !action.after.edges.contains(&prior)
                && before.condition(&prior) == action.after.condition(edge)
                && self.dependency_holds(before, &prior)
            {
                return Some(current);
            }
            before = &action.after;
        }
        None
    }
}

impl PlainCallBackedge<'_, '_> {
    /// A callee can expose its receiver's region in an associated return type
    /// without generating a call-graph edge to that result. Use the unique
    /// defining call and its archived invariant argument writeback to recover
    /// the receiver's source. The two compiler regions must be equivalent.
    fn receiver_writeback(
        &self,
        result: LifetimeProjection,
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> Option<(Location, LifetimeProjection)> {
        let mut definitions = self.program.blocks.iter().flat_map(|(&block, data)| {
            data.operations.iter().enumerate().filter_map(move |(statement_index, op)| {
                matches!(op, Operation::Assign(place, _) if place.local() == result.reference)
                    .then_some((Location { block, statement_index }, op))
            })
        });
        let (location, Operation::Assign(Place::Local(_), Rhs::Call {
            arguments, shape: input::CallShape::Compiler(signature), ..
        })) = definitions.next()? else { return None };
        let result_region = self.borrowck.compiler_region(result)?;
        if definitions.next().is_some() || !signature.output.contains(&result_region) {
            return None;
        }
        let point = traces.get(&location.block)?.get(location.statement_index)?;
        let mut candidates = point.after().edges.iter().filter_map(|edge| {
            let Edge::CallAbstraction { location: call, to, .. } = edge else { return None };
            (*call == location).then_some(to)
        }).flatten().copied().filter(|&writeback| {
            writeback.label == Some(ProjectionLabel::After { after_block: location.block })
                && writeback.base_label == Some(ValueSnapshot::Before(Snapshot {
                    location, phase: EvalStmtPhase::PostOperands,
                }))
                && arguments.iter().zip(&signature.inputs).any(|(argument, slots)| {
                    matches!(argument, Operand::Move(Place::Local(local)) if *local == writeback.reference)
                        && slots.iter().any(|slot| slot.invariant
                            && Some(slot.region) == self.borrowck.compiler_region(writeback))
                })
                && self.borrowck.projection_outlives(writeback, result)
                && self.borrowck.projection_outlives(result, writeback)
        });
        let writeback = candidates.next()?;
        candidates.next().is_none().then_some((location, writeback))
    }
}
