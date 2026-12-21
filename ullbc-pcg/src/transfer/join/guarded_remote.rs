//! Project guarded dependencies through historical values at a loop header.
//! A move whose origin lies outside the remote-root cut stays in the graph.
use super::guarded_loops::Dependencies;
use super::*;

/// Required sources at entry, kept independently of the backedge under test.
pub(crate) struct GuardedRemoteCut {
    sources: BTreeMap<LifetimeProjection, BTreeSet<Edge>>,
}

impl State<'_> {
    pub fn summarize_guarded_remote(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<GuardedRemoteCut> {
        let at = Location {
            block: head,
            statement_index: 0,
        };
        if !borrowck.point(at).before.is_empty()
            || self.validity.0.is_empty()
            || self
                .graph
                .edges
                .iter()
                .any(|e| self.graph.condition(e) != Some(&self.validity))
        {
            return None;
        }
        let mut outputs = BTreeSet::new();
        for (&place, &read) in usages {
            let regions = self.place_projections(place);
            if regions.is_empty() {
                continue;
            }
            if read
                || !self.initialized(place)
                || self.graph.capability(place) != Some(Capability::Exclusive)
            {
                return None;
            }
            let [p] = regions.as_slice() else { return None };
            outputs.insert(*p);
        }
        if outputs.is_empty() {
            return None;
        }
        // Walk back through retired generations; current live places delimit the cut.
        let deps = Dependencies::new(&self.graph.edges);
        let mut work: Vec<_> = outputs
            .iter()
            .copied()
            .map(Node::LifetimeProjection)
            .collect();
        let mut visited = BTreeSet::new();
        let mut roots = BTreeSet::new();
        while let Some(node) = work.pop() {
            if !visited.insert(node) {
                continue;
            }
            for idx in deps.to(node) {
                for src in self.graph.edges[idx].sources() {
                    match src {
                        Node::ArgumentProjection { .. } => {
                            roots.insert(src);
                        }
                        Node::PreviousPlace { .. } => work.push(src),
                        Node::LifetimeProjection(p) if p.base_label.is_some() => work.push(src),
                        Node::Place(p) if usages.contains_key(&p) => {}
                        Node::LifetimeProjection(p) if usages.contains_key(&p.place()) => {}
                        _ => return None,
                    }
                }
            }
        }
        let mut boundary = roots.clone();
        let mut summary = Vec::new();
        for node in &roots {
            let Node::ArgumentProjection { argument, region } = *node else {
                return None;
            };
            let source = LifetimeProjection {
                operand_region: None,
                base: ProjectionBase::Local,
                reference: argument,
                region,
                base_label: None,
                label: None,
            };
            for &to in &outputs {
                if borrowck.projection_outlives(source, to) {
                    boundary.insert(Node::LifetimeProjection(to));
                    summary.push(Edge::LoopAbstraction {
                        head,
                        argument,
                        source_region: Some(region),
                        to,
                    });
                }
            }
        }
        if !outputs
            .iter()
            .all(|p| boundary.contains(&Node::LifetimeProjection(*p)))
        {
            return None;
        }
        // A cut with escaping intermediate outputs also needs reconnection.
        let cut = deps.cut(&self.graph.edges, &boundary);
        let escaped = deps.escaping_outputs(&self.graph.edges, &boundary, &cut);
        if cut.is_empty() || !escaped.is_empty() {
            return None;
        }
        let removed: BTreeSet<_> = cut.iter().map(|&i| self.graph.edges[i].clone()).collect();
        self.graph.edges.retain(|e| !removed.contains(e));
        self.graph
            .edge_conditions
            .retain(|cond| !removed.contains(&cond.edge));
        let mut sources: BTreeMap<_, BTreeSet<_>> = outputs
            .iter()
            .map(|&output| (output, BTreeSet::new()))
            .collect();
        for edge in &self.graph.edges {
            if let Edge::BorrowFlow {
                to,
                operand: OperandKind::Move,
                ..
            } = edge
                && let Some(required) = sources.get_mut(to)
            {
                required.insert(edge.clone());
            }
        }
        for edge in summary {
            let Edge::LoopAbstraction { to, .. } = edge else {
                unreachable!()
            };
            sources.get_mut(&to)?.insert(edge.clone());
            self.graph.edge_conditions.push(EdgeCondition {
                edge: edge.clone(),
                branch_choices: self.validity.clone(),
            });
            self.graph.edges.push(edge);
        }
        Some(GuardedRemoteCut { sources })
    }
}

impl State<'_> {
    pub fn covers_guarded_remote(
        &self,
        head: u::BlockId,
        entry: &State<'_>,
        cut: &GuardedRemoteCut,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> Option<()> {
        let header = &entry.graph;
        let guard = &entry.validity;
        if guard.0.is_empty() {
            return None;
        }
        for (output, required) in &cut.sources {
            for edge in required {
                if !header.edges.contains(edge)
                    || header.condition(edge) != Some(guard)
                    || !self.dependency_holds(header, edge)
                {
                    return None;
                }
            }
            if !header.edges.iter().all(|edge| match edge {
                Edge::LoopAbstraction { to, .. }
                | Edge::BorrowFlow {
                    to,
                    operand: OperandKind::Move,
                    ..
                } if to == output => required.contains(edge),
                _ => true,
            }) {
                return None;
            }
        }
        // Prove each output separately so a move reaching one cannot justify another.
        let mut visited = BTreeSet::new();
        for (output, allowed) in &cut.sources {
            let original = |edge: &Edge| {
                let to = match *edge {
                    Edge::LoopAbstraction { head: h, to, .. } if h == head => to,
                    Edge::BorrowFlow {
                        to,
                        operand: OperandKind::Move,
                        ..
                    } if to.place() == output.place() => to,
                    _ => return None,
                };
                let original = field_backedge::before_loop_labels(edge, to, traces)?;
                allowed.contains(&original).then_some(original)
            };
            let used = self.aggregate_backedge_dependencies(*output, traces, None, |e| {
                if original(e).is_some() {
                    Some(true)
                } else if matches!(e, Edge::LoopAbstraction { .. }) {
                    Some(false)
                } else {
                    None
                }
            })?;
            if used
                .iter()
                .filter_map(|e| original(e))
                .collect::<BTreeSet<_>>()
                != *allowed
            {
                return None;
            }
            for e in &used {
                if let Edge::Borrow { location, .. } | Edge::CallAbstraction { location, .. } = e {
                    let point = traces.get(&location.block)?.get(location.statement_index)?;
                    if !created_at(point, e) {
                        return None;
                    }
                }
            }
            visited.extend(used);
        }
        renewed.iter().all(|e| visited.contains(*e)).then_some(())
    }
}
