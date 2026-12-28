//! A loop whose carried reference can reach a stack slot directly or through a reborrow.
use super::*;

impl State<'_> {
    pub fn summarize_polonius_reborrow(
        &mut self,
        head: u::BlockId,
        loops: &loops::Loops,
        loans: &[AnalysisLoan],
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<()> {
        if !self.settings.polonius || !self.validity.0.is_empty() || !self.graph.edge_conditions.is_empty() {
            return None;
        }
        let usages = &loops.requirements[&head];
        let at = Location { block: head, statement_index: 0 };
        let edges = &self.graph.edges;
        let [concrete, expansion, current] = edges.as_slice() else { return None };
        let Edge::Borrow { borrowed: owner @ Place::Local(_), borrowed_at: None,
            assigned: input, borrow_kind: BorrowKind::Mutable, .. } = *concrete else { return None };
        let Edge::Deref { reference: base, projection } = *expansion else { return None };
        let Edge::Borrow { location, borrowed: deref @ Place::Deref(parent), borrowed_at: None,
            assigned: output, borrow_kind: BorrowKind::Mutable } = *current else { return None };
        if projection != input || base != parent || input.base_label.is_some()
            || output.base_label.is_some() || output.label.is_some()
            || usages.get(&output.place()) != Some(&false) || usages.contains_key(&input.place())
            || self.place_projections(output.place()) != [output] || self.through_shared(deref)
            || self.graph.capability(output.place()) != Some(Capability::Exclusive)
            || !self.graph.is_leaf(Node::LifetimeProjection(output))
            || !borrowck.loan(location).is_some_and(|loan| borrowck.loan_blocks_projection(loan, output, at))
        {
            return None;
        }
        let mut stack_roots = BTreeSet::new();
        for &id in &borrowck.point(at).before {
            let loan = &loans[id];
            if !loops.members[&head].contains(&loan.reserve.block)
                || !borrowck.loan(loan.reserve).is_some_and(|fact| borrowck.loan_blocks_projection(fact, output, at))
            {
                continue;
            }
            if loan.kind != BorrowKind::Mutable { return None; }
            match loan.borrowed {
                root @ Place::Local(_) if usages.get(&root) == Some(&false)
                    && self.place_projections(root).is_empty() && self.initialized(root) => { stack_roots.insert(root); }
                root if root == deref => {}
                _ => return None,
            }
        }
        let [stack] = stack_roots.into_iter().collect::<Vec<_>>()[..] else { return None };
        if self.graph.capability(stack) != Some(Capability::Exclusive) {
            return None;
        }

        let output = LifetimeProjection { label: Some(ProjectionLabel::Loop { loop_head: head }), ..output };
        let mut retained = concrete.clone();
        retained.rename_projection(input, LifetimeProjection { base_label: Some(ValueSnapshot::BeforeJoin { before_join: head }), ..input });
        // Collapse still needs to know the initialized owner of the old
        // dereference after it has packed the historical concrete loan.
        self.packed_borrows.entry(LifetimeProjection { label: None, ..input })
            .or_default().insert(Node::Place(owner));
        self.graph.edges = vec![retained, expansion.clone(),
            Edge::Deref { reference: output.reference, projection: output },
            Edge::LocalLoopAbstraction { head, borrowed: stack, borrowed_at: None, to: output },
            Edge::LocalLoopAbstraction { head, borrowed: deref, borrowed_at: None, to: output },
        ];
        self.graph.set_capability(stack, None);
        self.graph.set_capability(output.place(), Some(Capability::ShallowExclusive));
        self.graph.set_capability(output.referent(), Some(Capability::Exclusive));
        Some(())
    }

    pub fn covers_polonius_reborrow(
        &self,
        head: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
    ) -> Option<()> {
        let cuts: Vec<_> = header.edges.iter().filter_map(|edge| match *edge {
            Edge::LocalLoopAbstraction { head: origin, borrowed, borrowed_at: None, to } if origin == head => Some((borrowed, to)),
            _ => None,
        }).collect();
        let [(stack @ Place::Local(_), output), (deref @ Place::Deref(_), other)] = cuts.as_slice() else { return None };
        if output != other { return None; }
        let target = Node::LifetimeProjection(self.current_projection(output.reference));
        // Partition by one branch that covers all of its successors. A
        // dependency may only be used when its guard holds in that partition.
        let mut split = None;
        for entry in &self.graph.edge_conditions {
            if !self.validity.0.iter().all(|choice| entry.branch_choices.0.contains(choice)) { return None; }
            let extra: Vec<_> = entry.branch_choices.0.iter().filter(|choice| !self.validity.0.contains(choice)).collect();
            let [extra] = extra.as_slice() else { return None };
            if split.replace(extra.from).is_some_and(|id| id != extra.from) { return None; }
        }
        let split = split?;
        let choices: BTreeSet<_> = self.graph.edge_conditions.iter().filter_map(|entry| {
            entry.branch_choices.0.iter().find(|choice| choice.from == split)
        }).flat_map(|choice| choice.chosen.iter().copied()).collect();
        let arity = self.graph.edge_conditions.iter().find_map(|entry| entry.branch_choices.0.iter().find(|c| c.from == split))?.successors;
        if choices.len() != arity { return None; }

        let mut covered = BTreeSet::new();
        let mut roots = BTreeSet::new();
        for choice in choices {
            let mut node = target;
            let mut root = None;
            let mut visited = BTreeSet::new();
            while visited.insert(node) {
                if let Node::Place(place) = node {
                    if root.is_none() {
                        if ![*stack, *deref].contains(&place) { return None; }
                        root = Some(place);
                    }
                    if place == *stack {
                        roots.insert(root?);
                        break;
                    }
                }
                let mut incoming = self.graph.edges.iter().filter(|edge| edge.targets().contains(&node)
                    && self.graph.condition(edge).is_none_or(|condition| condition.0.iter()
                        .any(|guard| guard.from == split && guard.chosen.contains(&choice))));
                let edge = incoming.next()?;
                if incoming.next().is_some() { return None; }
                covered.insert(edge);
                node = match *edge {
                    Edge::Deref { projection, .. } => Node::LifetimeProjection(projection),
                    Edge::Borrow { borrow_kind: BorrowKind::Mutable, borrowed, borrowed_at, .. } => Node::at(borrowed, borrowed_at),
                    Edge::BorrowFlow { from, operand: OperandKind::Move, .. } => Node::LifetimeProjection(from),
                    _ => return None,
                };
            }
            if node != Node::Place(*stack) { return None; }
        }
        (roots == BTreeSet::from([*stack, *deref]) && renewed.iter().all(|edge| covered.contains(edge))).then_some(())
    }
}
