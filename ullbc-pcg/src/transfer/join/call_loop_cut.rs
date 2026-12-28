//! Loop cuts through calls with several region inputs and outputs.
use super::*;
use crate::borrowck::BorrowContext;

type Incidence = BTreeMap<Node, BTreeSet<usize>>;

fn incidence(edges: &[Edge]) -> (Incidence, Incidence) {
    let mut incoming = Incidence::new();
    let mut outgoing = Incidence::new();
    for (id, edge) in edges.iter().enumerate() {
        for source in edge.sources() {
            outgoing.entry(source).or_default().insert(id);
        }
        for target in edge.targets() {
            incoming.entry(target).or_default().insert(id);
        }
    }
    (incoming, outgoing)
}

impl State<'_> {
    /// Replace paths between the abstraction's seed nodes, then reconnect
    /// outputs of the removed paths that are still used by retained edges.
    pub fn summarize_multi_region_call_loop(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        loans_in_scope: &[usize],
        borrowck: &BorrowContext<'_>,
    ) -> Option<()> {
        if self.graph.edges.iter().any(|edge| {
            matches!(edge,
            Edge::LocalLoopAbstraction { head: at, .. } | Edge::LoopAbstraction { head: at, .. }
            | Edge::ProjectionLoopAbstraction { head: at, .. } if *at == head)
        }) {
            return None;
        }
        let mut carriers = usages.iter().filter_map(|(&p, &read)| {
            (!read && !self.place_projections(p).is_empty()).then_some(p)
        });
        let Place::Local(local) = carriers.next()? else {
            return None;
        };
        if carriers.next().is_some()
            || self.graph.capability(Place::Local(local)) != Some(Capability::Exclusive)
        {
            return None;
        }
        let projections = self.local_projections(local);
        let [first, _, ..] = projections.as_slice() else {
            return None;
        };
        let (mut incoming, mut outgoing) = incidence(&self.graph.edges);
        let mut pending: Vec<_> = projections
            .iter()
            .copied()
            .map(Node::LifetimeProjection)
            .collect();
        let mut visited = BTreeSet::new();
        let mut roots = BTreeSet::new();
        while let Some(node) = pending.pop() {
            if !visited.insert(node) {
                continue;
            }
            for &id in incoming.get(&node).into_iter().flatten() {
                for source in self.graph.edges[id].sources() {
                    match source {
                        Node::Place(place) => {
                            roots.insert(place);
                        }
                        Node::PreviousPlace { .. }
                        | Node::LifetimeProjection(LifetimeProjection {
                            base_label: Some(_),
                            ..
                        }) => pending.push(source),
                        _ => {}
                    }
                }
            }
        }
        let at = Location {
            block: head,
            statement_index: 0,
        };
        roots.retain(|&root| self.graph.edges.iter().any(|edge| {
            matches!(edge, Edge::Borrow { borrowed, borrowed_at: None, location, .. }
                if *borrowed == root && borrowck.loan(*location).is_some_and(|loan|
                    loans_in_scope.contains(&loan.id)
                        && projections.iter().any(|&p| borrowck.loan_blocks_projection(loan, p, at))))
        }));
        let [root] = roots.into_iter().collect::<Vec<_>>()[..] else {
            return None;
        };
        if !self.borrowed(root) {
            return None;
        }
        let root_projections = self.place_projections(root);
        let mutable_carrier = self
            .references
            .get(&local)
            .is_some_and(|info| info.kind == BorrowKind::Mutable);
        if !root_projections.is_empty() && !mutable_carrier {
            return None;
        }
        let mut graph = self.graph.clone();
        let mut additions = BTreeSet::from([Edge::LocalLoopAbstraction {
            head,
            borrowed: root,
            borrowed_at: None,
            to: *first,
        }]);
        let mut seed = BTreeSet::from([Node::Place(root), Node::LifetimeProjection(*first)]);
        let loop_label = Some(ProjectionLabel::Loop { loop_head: head });
        for source in root_projections {
            let from = LifetimeProjection {
                label: loop_label,
                ..source
            };
            let future = LifetimeProjection {
                label: Some(ProjectionLabel::Future),
                ..source
            };
            let earlier: BTreeSet<_> = graph
                .edges
                .iter()
                .flat_map(|edge| edge.sources().into_iter().chain(edge.targets()))
                .filter_map(|node| match node {
                    Node::LifetimeProjection(p)
                        if p.place() == root
                            && p.region == source.region
                            && p.base_label.is_none()
                            && p.label != Some(ProjectionLabel::Future) =>
                    {
                        Some(p)
                    }
                    _ => None,
                })
                .collect();
            if earlier.is_empty() {
                return None;
            }
            graph.relabel_edges(|edge| {
                for &p in &earlier {
                    edge.rename_projection(p, from);
                }
            });
            for (slot, &to) in projections.iter().enumerate() {
                if !borrowck.projection_outlives(source, to) {
                    continue;
                }
                seed.extend([Node::LifetimeProjection(from), Node::LifetimeProjection(to)]);
                additions.insert(Edge::ProjectionLoopAbstraction { head, from, to });
                // Nested regions of the mutable reference are invariant. A
                // mutual outlives relation carries writes back into the root.
                if slot > 0 && borrowck.projection_outlives(to, source) {
                    seed.insert(Node::LifetimeProjection(future));
                    additions.insert(Edge::BorrowFlow {
                        from,
                        to: future,
                        operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf),
                    });
                    additions.insert(Edge::BorrowFlow {
                        from: to,
                        to: future,
                        operand: OperandKind::Future(FutureEdgeKind::FromExpansion),
                    });
                }
            }
        }
        if !graph.edges.iter().eq(self.graph.edges.iter()) {
            (incoming, outgoing) = incidence(&graph.edges);
        }
        let reachable = |index: &Incidence, next: fn(&Edge) -> Vec<Node>| {
            let mut reached = seed.clone();
            let mut pending: Vec<_> = seed.iter().copied().collect();
            while let Some(node) = pending.pop() {
                for &id in index.get(&node).into_iter().flatten() {
                    pending.extend(
                        next(&graph.edges[id])
                            .into_iter()
                            .filter(|n| reached.insert(*n)),
                    );
                }
            }
            reached
        };
        let descendants = reachable(&outgoing, Edge::targets);
        let ancestors = reachable(&incoming, Edge::sources);
        let cut: BTreeSet<_> = graph
            .edges
            .iter()
            .enumerate()
            .filter_map(|(id, edge)| {
                (edge.sources().iter().any(|n| descendants.contains(n))
                    && edge.targets().iter().any(|n| ancestors.contains(n)))
                .then_some(id)
            })
            .collect();
        if !cut.iter().any(|&id| {
            matches!(&graph.edges[id],
            Edge::CallAbstraction { from, to, .. } if from.len() > 1 && to.len() > 1)
        }) || cut.iter().any(|&id| {
            let edge = &graph.edges[id];
            !matches!(
                edge,
                Edge::Borrow { .. }
                    | Edge::CallAbstraction { .. }
                    | Edge::BorrowFlow {
                        operand: OperandKind::Move
                            | OperandKind::Future(_)
                            | OperandKind::BorrowOutlives { .. },
                        ..
                    }
            ) || graph.condition(edge).cloned().unwrap_or_default() != self.validity
        }) {
            return None;
        }
        for (&node, predecessors) in &incoming {
            if seed.contains(&node) || predecessors.is_disjoint(&cut) {
                continue;
            }
            let outputs = outgoing.get(&node).cloned().unwrap_or_default();
            if !outputs.is_empty() && outputs.is_subset(&cut) {
                continue;
            }
            let Node::LifetimeProjection(to) = node else {
                return None;
            };
            let mut visited = BTreeSet::new();
            let mut pending: Vec<_> = predecessors
                .intersection(&cut)
                .flat_map(|&id| graph.edges[id].sources())
                .collect();
            while let Some(source) = pending.pop() {
                if !visited.insert(source) {
                    continue;
                }
                let prefix = incoming.get(&source).cloned().unwrap_or_default();
                let boundary = seed.contains(&source);
                if boundary || prefix.is_disjoint(&cut) || !prefix.is_subset(&cut) {
                    additions.insert(match source {
                        Node::Place(borrowed) => Edge::LocalLoopAbstraction {
                            head,
                            borrowed,
                            borrowed_at: None,
                            to,
                        },
                        Node::LifetimeProjection(from) if from != to => {
                            Edge::ProjectionLoopAbstraction { head, from, to }
                        }
                        _ => return None,
                    });
                }
                if !boundary {
                    pending.extend(
                        prefix
                            .intersection(&cut)
                            .flat_map(|&id| graph.edges[id].sources()),
                    );
                }
            }
        }
        let retained: BTreeSet<_> = graph
            .edges
            .iter()
            .enumerate()
            .filter_map(|(id, edge)| (!cut.contains(&id)).then_some(edge))
            .collect();
        if additions.iter().any(|edge| retained.contains(edge)) {
            return None;
        }
        self.graph = graph;
        let mut id = 0;
        self.graph.edges.retain(|_| {
            let keep = !cut.contains(&id);
            id += 1;
            keep
        });
        self.graph
            .edge_conditions
            .retain(|entry| self.graph.edges.contains(&entry.edge));
        for edge in additions {
            self.add_edge(edge)
                .expect("new loop abstraction edges are disjoint");
        }
        Some(())
    }
}
