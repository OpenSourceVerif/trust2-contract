//! Replay the origins of moved fields and of signature-directed call writebacks
//! along a single iteration that returns to an owned-aggregate loop header.
use super::*;

#[derive(Clone)]
struct Value {
    region: RegionId,
    roots: BTreeSet<Place>,
    calls: BTreeSet<Location>,
    writeback: Option<Place>,
}

struct FieldIteration<'a> {
    bounds: BTreeMap<Place, Value>,
    values: BTreeMap<Place, Value>,
    program: &'a Program,
    renewed: BTreeMap<Location, &'a Edge>,
}

fn additions(point: &PointResult) -> impl Iterator<Item = &Edge> {
    point
        .phase(EvalStmtPhase::PostMain)
        .actions
        .iter()
        .filter_map(|a| {
            if let Action::AddEdge { edge, .. } = &a.action {
                Some(edge)
            } else {
                None
            }
        })
}

impl FieldIteration<'_> {
    fn move_to(&mut self, source: Place, destination: Place, point: &PointResult) -> Option<Value> {
        let stamp = Some(ValueSnapshot::Before(Snapshot {
            location: point.location,
            phase: EvalStmtPhase::PostOperands,
        }));
        let mut flows = additions(point).filter_map(|e| match e {
            Edge::BorrowFlow {
                from,
                to,
                operand: OperandKind::Move,
            } if from.place() == source
                && from.base_label == stamp
                && to.place() == destination
                && to.base_label.is_none()
                && to.label.is_none() =>
            {
                Some((from, to))
            }
            _ => None,
        });
        let (from, to) = flows.next()?;
        if flows.next().is_some() {
            return None;
        }
        let mut value = if let Some(value) = self.values.remove(&source) {
            value
        } else {
            let field = self.program.locals[source.local().index()].field(source)?;
            if field.projection != LayoutProjection::BoxDeref(()) {
                return None;
            }
            self.values.remove(&field.parent)?
        };
        if from.region != value.region {
            return None;
        }
        value.region = to.region;
        Some(value)
    }

    fn borrow(&self, place: Place, destination: Place, point: &PointResult) -> Option<Value> {
        match place {
            Place::Local(_) if self.bounds.contains_key(&place) => {
                let mut value = self.values.get(&place)?.clone();
                // Only the invariant interior slot can write back into the owner.
                let mut invariant = additions(point).filter_map(|edge| match edge {
                    Edge::BorrowFlow {
                        from,
                        to,
                        operand:
                            OperandKind::BorrowOutlives {
                                regions_equal: true,
                            },
                    } if from.place() == place
                        && from.region == value.region
                        && to.place() == destination =>
                    {
                        Some(to.region)
                    }
                    _ => None,
                });
                let region = invariant.next()?;
                if invariant.next().is_some() {
                    return None;
                }
                value.region = region;
                value.writeback = Some(place);
                Some(value)
            }
            Place::Deref(reference) => {
                let mut value = self.values.get(&Place::Local(reference))?.clone();
                let mut borrows = additions(point).filter_map(|edge| match edge {
                    Edge::Borrow {
                        borrowed,
                        assigned,
                        location,
                        borrowed_at: None,
                        ..
                    } if *borrowed == place
                        && assigned.place() == destination
                        && *location == point.location =>
                    {
                        Some(assigned.region)
                    }
                    _ => None,
                });
                value.region = borrows.next()?;
                if borrows.next().is_some() || value.writeback.is_some() {
                    return None;
                }
                Some(value)
            }
            _ => None,
        }
    }

    fn clear(&mut self, place: Place) {
        let layout = &self.program.locals[place.local().index()];
        self.values
            .retain(|&p, _| !(p.local() == place.local() && layout.contains(place, p)));
    }

    fn store(&mut self, destination: Place, value: Value) -> Option<()> {
        if self.bounds.get(&destination).is_some_and(|bound| {
            value.region != bound.region || !value.roots.is_subset(&bound.roots)
        }) {
            return None;
        }
        self.clear(destination);
        self.values.insert(destination, value);
        Some(())
    }

    fn call(
        &mut self,
        point: &PointResult,
        callee: CallTarget,
        arguments: &[Operand],
        result: Place,
    ) -> Option<()> {
        let mut calls = additions(point).filter_map(|e| match e {
            Edge::CallAbstraction {
                location,
                callee: actual,
                from,
                to,
            } if *location == point.location && *actual == callee => Some((from, to)),
            _ => None,
        });
        let (inputs, outputs) = calls.next()?;
        if calls.next().is_some() || outputs.len() != 1 {
            return None;
        }
        let output = outputs.first()?;
        let at = point.location;
        let moved = Some(ValueSnapshot::Before(Snapshot {
            location: at,
            phase: EvalStmtPhase::PostOperands,
        }));
        let used = Some(ProjectionLabel::Before(Snapshot {
            location: at,
            phase: EvalStmtPhase::PostMain,
        }));
        let mut value = Value {
            region: output.region,
            roots: BTreeSet::new(),
            calls: BTreeSet::new(),
            writeback: None,
        };
        let mut owned_receiver = None;
        let mut consumed = BTreeSet::new();
        for input in inputs {
            let CallInput::Place(p) = input else {
                return None;
            };
            if p.base_label != moved || p.label != used || !consumed.insert(p.place()) {
                return None;
            }
            let arg = self.values.get(&p.place())?;
            if p.region != arg.region {
                return None;
            }
            value.roots.extend(&arg.roots);
            value.calls.extend(&arg.calls);
            if let Some(owner) = arg.writeback {
                if owned_receiver
                    .replace((p.place(), p.region, owner))
                    .is_some()
                {
                    return None;
                }
            }
        }
        // All resource-carrying actuals must be accounted for by this signature.
        for arg in arguments {
            match arg {
                Operand::Move(p) if consumed.remove(p) => {
                    self.clear(*p);
                }
                Operand::Constant => {}
                _ => return None,
            }
        }
        if !consumed.is_empty() || value.roots.is_empty() {
            return None;
        }
        if let Some((receiver, region, owner)) = owned_receiver {
            if self.program.carries_regions(result.local())
                || output.place() != receiver
                || output.region != region
                || output.base_label != moved
                || output.label
                    != Some(ProjectionLabel::After {
                        after_block: at.block,
                    })
                || self.renewed.contains_key(&at)
            {
                return None;
            }
            let owner_region = self.bounds.get(&owner)?.region;
            if !additions(point).any(|edge| matches!(edge,
                Edge::BorrowFlow { from, to, operand: OperandKind::Future(FutureEdgeKind::FromExpansion) }
                if from == output && to.place() == owner && to.region == owner_region
                    && to.base_label.is_none() && to.label == Some(ProjectionLabel::Future))) { return None; }
            value.region = owner_region;
            self.store(owner, value)
        } else {
            if output.place() != result || output.label.is_some() || output.base_label.is_some() {
                return None;
            }
            let Edge::CallAbstraction {
                callee: actual,
                from,
                to,
                ..
            } = self.renewed.get(&at)?
            else {
                return None;
            };
            // The returned value can have acquired a history label since the call.
            // The input generations, output place and region must still agree.
            if *actual != callee
                || from != inputs
                || to.len() != 1
                || to.first()?.place() != result
                || to.first()?.region != output.region
            {
                return None;
            }
            value.calls.insert(at);
            self.store(result, value)
        }
    }

    fn step(&mut self, op: &Operation, point: &PointResult) -> Option<()> {
        match op {
            Operation::Assign(
                dst @ Place::Local(_),
                Rhs::Call {
                    callee,
                    shape: input::CallShape::Compiler(signature),
                    arguments,
                    ..
                },
            ) if signature.unsupported.is_none() => self.call(point, *callee, arguments, *dst),
            Operation::Assign(dst, rhs) if self.program.carries_regions(dst.local()) => {
                if !matches!(dst, Place::Local(_)) {
                    return None;
                }
                let value = match rhs {
                    Rhs::Use(Operand::Move(src)) => self.move_to(*src, *dst, point)?,
                    Rhs::Borrow(BorrowKind::Mutable | BorrowKind::TwoPhaseMutable, place) => {
                        self.borrow(*place, *dst, point)?
                    }
                    _ => return None,
                };
                self.store(*dst, value)
            }
            Operation::Assign(_, Rhs::Call { .. }) => None,
            Operation::Allocate(id) | Operation::Deallocate(id) => {
                self.clear(Place::Local(*id));
                Some(())
            }
            Operation::Drop(p) => {
                self.clear(*p);
                Some(())
            }
            Operation::SetDiscriminant(p) if self.program.carries_regions(p.local()) => None,
            _ if op.operands().any(
                |arg| matches!(arg, Operand::Move(p) if self.program.carries_regions(p.local())),
            ) =>
            {
                None
            }
            _ => Some(()),
        }
    }
}

/// Undo only changes actually recorded on this edge. A matching current
/// endpoint by itself does not identify the generation present at loop exit.
fn before_rename(
    edge: &Edge,
    previous: LifetimeProjection,
    current: LifetimeProjection,
    phase: &PhaseResult,
) -> Option<Edge> {
    let mut prior = edge.clone();
    prior.rename_projection(current, previous);
    let mut before = &phase.before;
    for change in &phase.actions {
        let matched = match change.action {
            Action::LabelProjection { from, to, .. } => from == previous && to == current,
            Action::LabelPlace { place, snapshot }
            | Action::LabelPlaceForWrite { place, snapshot } => {
                place == current.place() && current.base_label == Some(snapshot)
            }
            Action::RepackProjection {
                source, snapshot, ..
            } => source == previous && current.base_label == Some(snapshot),
            _ => false,
        };
        if matched
            && before.edges.contains(&prior)
            && !before.edges.contains(edge)
            && change.after.edges.contains(edge)
            && !change.after.edges.contains(&prior)
            && before.condition(&prior) == change.after.condition(edge)
        {
            return Some(prior);
        }
        before = &change.after;
    }
    None
}

pub(super) fn before_loop_labels(
    edge: &Edge,
    mut p: LifetimeProjection,
    traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
) -> Option<Edge> {
    // The preserved and folded forms must both prove the rename by replaying
    // the actual action and its before/after graph at the recorded phase.
    let lookup = |snapshot| match snapshot {
        ValueSnapshot::Before(at) => Some(traces.get(&at.location.block)?
            .get(at.location.statement_index)?.phase(at.phase)),
        ValueSnapshot::BeforeErasedMirPoint { erased_mir_origin, phase } => {
            traces.values().filter_map(|points| points.first()?.folded_loop_header.as_ref())
                .find(|h| h.mir_origin == erased_mir_origin)?.phases.iter().find(|p| p.phase == phase)
        }
        _ => None,
    };
    let mut prior = edge.clone();

    if let Some(snapshot) = p.base_label {
        let before = LifetimeProjection {
            base_label: None,
            ..p
        };
        prior = before_rename(&prior, before, p, lookup(snapshot)?)?;
        p = before;
    }
    if let Some(label) = p.label {
        let snapshot = match label {
            ProjectionLabel::Before(at) => ValueSnapshot::Before(at),
            ProjectionLabel::BeforeErasedMirPoint { erased_mir_origin, phase } =>
                ValueSnapshot::BeforeErasedMirPoint { erased_mir_origin, phase },
            _ => return None,
        };
        prior = before_rename(
            &prior,
            LifetimeProjection { label: None, ..p },
            p,
            lookup(snapshot)?,
        )?;
    }
    Some(prior)
}

impl State<'_> {
    pub fn covers_moved_field_backedge(
        &self,
        head: u::BlockId,
        predecessor: u::BlockId,
        header: &Graph,
        renewed: &[&Edge],
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
        program: &Program,
        loops: &loops::Loops,
    ) -> Option<()> {
        let mut bounds = BTreeMap::<Place, Value>::new();
        for edge in &header.edges {
            if let Edge::LocalLoopAbstraction {
                head: h,
                borrowed,
                borrowed_at: None,
                to,
            } = edge
            {
                if *h != head || to.base_label.is_some() || to.label.is_some() {
                    return None;
                }
                let value = bounds.entry(to.place()).or_insert_with(|| Value {
                    region: to.region,
                    roots: BTreeSet::new(),
                    calls: BTreeSet::new(),
                    writeback: None,
                });
                if value.region != to.region || !value.roots.insert(*borrowed) {
                    return None;
                }
            }
        }
        if !bounds.keys().any(|p| matches!(p, Place::Field { .. })) {
            return None;
        }
        let mut target_edges = BTreeSet::new();
        for edge in &self.graph.edges {
            if let Edge::LocalLoopAbstraction { head: h, to, .. } = edge {
                if *h != head || !self.dependency_holds(&self.graph, edge) {
                    return None;
                }
                let prior = before_loop_labels(edge, *to, traces)?;
                if !header.edges.contains(&prior) || !target_edges.insert(prior) {
                    return None;
                }
            }
        }
        if target_edges.len()
            != header
                .edges
                .iter()
                .filter(|e| matches!(e, Edge::LocalLoopAbstraction { .. }))
                .count()
        {
            return None;
        }
        let mut calls = BTreeMap::new();
        for &edge in renewed {
            let Edge::CallAbstraction { location, .. } = edge else {
                return None;
            };
            if !self.dependency_holds(&self.graph, edge) || calls.insert(*location, edge).is_some()
            {
                return None;
            }
        }
        let mut iteration = FieldIteration {
            values: bounds.clone(),
            bounds,
            program,
            renewed: calls,
        };
        let members = &loops.members[&head];
        let mut visited = BTreeSet::new();
        let mut block = head;
        loop {
            if !visited.insert(block) {
                return None;
            }
            let body = &program.blocks[&block];
            let points = traces.get(&block)?;
            if body.operations.len() != points.len() {
                return None;
            }
            for (op, point) in body.operations.iter().zip(points) {
                iteration.step(op, point)?;
            }
            let mut successors = body.successors.iter().filter(|s| members.contains(s));
            let next = *successors.next()?;
            if successors.next().is_some() {
                return None;
            }
            if next == head {
                if block != predecessor || &visited != members {
                    return None;
                }
                break;
            }
            block = next;
        }
        let mut carried = BTreeSet::new();
        for (&owner, bound) in &iteration.bounds {
            if !matches!(owner, Place::Local(_)) {
                continue;
            }
            let returned = iteration.values.get(&owner)?;
            if !self.initialized(owner) || !returned.roots.is_subset(&bound.roots) {
                return None;
            }
            carried.extend(returned.calls.iter().copied());
        }
        (carried == iteration.renewed.keys().copied().collect()).then_some(())
    }
}
