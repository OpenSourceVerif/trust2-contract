//! Subset port of PCG's visitor/{mod,triple,stmt,assign,pack,obtain}.rs.
//! Rule order follows upstream; see ALGORITHM.md for exact correspondence.
mod join;
mod call_order;
use call_order::packing::{Mutation as TableMutation, PackOrder};
mod calls;
use crate::{
    input::{Operand, Operation, Program, Rhs},
    pcg::triple::{PlaceCondition, TripleWalker},
    *,
};
use charon_lib::{
    ast::{LocalId, RefKind, Region, RegionId, TyKind},
    ullbc_ast as u,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    Local(Place),
    Previous(Place, ValueSnapshot),
    Caller(Place),
    CallerFieldReferent(Place),
    CallerProjection(LocalId, RegionId),
    ExternalReferent,
    OpaqueRawPointee,
    LoopReferent,
    ImmutableConstant(Node),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExpansionLabel {
    Fresh(ProjectionLabel),
    ReadAt(ProjectionLabel),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ObtainMode {
    Access,
    Reservation,
    StorageDead,
}

#[derive(Clone, Copy)]
pub(crate) struct ErasedMirPoint<'a> {
    pub mir_origin: (usize, usize),
    pub before: &'a [usize],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReferenceInfo {
    region: RegionId,
    kind: BorrowKind,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum RawAddressOrigin {
    Delegated,
    Opaque,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct State<'a> {
    pub(super) read_expansions: Option<&'a borrowck::ReadExpansionLabels>,
    pub(super) capture_uses: Option<&'a borrowck::CaptureUses>,
    settings: SolverSettings,
    locals: &'a [LocalInfo],
    graph: Graph,
    references: BTreeMap<LocalId, ReferenceInfo>,
    raw_pointer_kinds: BTreeMap<LocalId, RefKind>,
    raw_deref_fields: &'a BTreeMap<Place, RefKind>,
    raw_compiler_order: Option<call_order::RawCompilerOrder<'a>>,
    pack_order: Option<PackOrder<'a>>,
    next_pack_initial_order: Option<Vec<Edge>>,
    // Delegation edges label their sources only. Track the current value
    // separately so a later assignment cannot inherit a stale delegation.
    current_raw_addresses: BTreeMap<LocalId, RawAddressOrigin>,
    // Initialization of owned borrow sources at the instant they were labelled.
    // Their stack slots can be absent or hold a different value after a join.
    deref_types: &'a BTreeMap<Place, crate::places::DerefType>,
    nested_input_referents: &'a BTreeMap<(LocalId, RegionId), BTreeSet<Place>>,
    uninitialized_nested_inputs: BTreeSet<Place>,
    previous_initialized: BTreeMap<(Place, ValueSnapshot), bool>,
    // Overapproximates the paths where a joined local is uninitialized.
    // Absence gives no path restriction. This does not affect owned capability.
    maybe_uninitialized_paths: BTreeMap<LocalId, ValidityConditions>,
    // External references with no incoming dependency: thread-local shared
    // references and call results independent of the call arguments.
    independent_referents: BTreeSet<(LocalId, RegionId, Option<ValueSnapshot>)>,
    // A loop can retain the dereference of a cursor while the concrete
    // preheader loan becomes historical. Every backedge must lead to this
    // cursor generation through its reborrows.
    loop_referents: BTreeSet<(u::BlockId, LocalId, Option<ValueSnapshot>)>,
    // Packing a dead initial edge does not deinitialize its caller-owned
    // referent. Keep the argument's storage generation for pending restores.
    packed_arguments: BTreeSet<(LocalId, RegionId, Option<ValueSnapshot>)>,
    // Pointer sources needed for initialization even when no visible PCG edge
    // connects them, after packing or after opening a typed capture field.
    packed_borrows: BTreeMap<LifetimeProjection, BTreeSet<Node>>,
    // Caller referents whose graph paths were packed. Keep the projection's
    // storage generation so a later write does not inherit these origins.
    repacked_caller_referents: BTreeMap<LifetimeProjection, Option<BTreeSet<Place>>>,
    // Polonius can pack a constant flow while its shared pointer is still
    // readable. Only the owner lookup needs the immutable source afterwards.
    packed_constants: BTreeMap<(LocalId, RegionId, Option<ValueSnapshot>), BTreeSet<Node>>,
    /// Operand's value is evaluated before the destination is overwritten.
    operand_projections: BTreeMap<(Place, RegionId), LifetimeProjection>,
    validity: ValidityConditions,
    loop_move_order: Option<(u::BlockId, Location, [LocalId; 2])>,
    enclosing_loops: Vec<&'a loops::Usages>,
}
fn invalid(message: impl Into<String>) -> AnalysisError {
    AnalysisError::new(ErrorKind::InvalidInput, message)
}
fn denied(place: Place, cap: Capability) -> AnalysisError {
    AnalysisError::new(
        ErrorKind::CapabilityUnavailable,
        format!("cannot obtain {cap:?} for {place}"),
    )
}
type CallGroup = (BTreeSet<CallInput>, BTreeSet<LifetimeProjection>);

fn add_call_pair(groups: &mut Vec<CallGroup>, from: CallInput, to: LifetimeProjection, coupling: bool) {
    let mut inputs = BTreeSet::from([from]);
    let mut outputs = BTreeSet::from([to]);
    if coupling {
        // Prior components are disjoint on both sides. This pair
        // joins exactly those containing either endpoint.
        groups.retain(|(prior_inputs, prior_outputs)| {
            if prior_inputs.contains(&from) || prior_outputs.contains(&to) {
                inputs.extend(prior_inputs);
                outputs.extend(prior_outputs);
                false
            } else { true }
        });
    }
    groups.push((inputs, outputs));
}
impl<'a> State<'a> {
    pub fn enable_compiler_order(&mut self, program: &Program, mir_locals: &'a [Option<usize>], borrowck: &'a borrowck::BorrowContext<'a>) {
        self.pack_order = PackOrder::new(program, self, borrowck);
        let track_raw_edges = program.blocks.len() == 1 && !program.raw_deref_fields.is_empty();
        self.raw_compiler_order = Some(call_order::RawCompilerOrder::new(self, mir_locals, track_raw_edges));
    }

    fn update_pack_order(&mut self, mutation: TableMutation) {
        if let Some(mut order) = self.pack_order.take() {
            order.update(self, mutation);
            self.pack_order = Some(order);
        }
    }
    pub fn finish_block(&mut self) {
        self.operand_projections.clear();
        self.enclosing_loops.clear();
    }
    pub fn new(body: &u::ExprBody, program: &'a Program, settings: SolverSettings) -> Result<Self, AnalysisError> {
        let mut references = BTreeMap::new();
        let mut raw_pointer_kinds = BTreeMap::new();
        for (id, local) in body.locals.locals.iter_enumerated() {
            if let TyKind::RawPtr(_, kind) = local.ty.kind() {
                raw_pointer_kinds.insert(id, *kind);
            }
            if let TyKind::Ref(region, _, kind) = local.ty.kind() {
                let Region::Body(region) = region else {
                    return Err(input::unsupported(
                        "reference with non-body region requires region adapter",
                    ));
                };
                if region.index() >= body.bound_body_regions {
                    return Err(invalid("reference region outside body binder"));
                }
                references.insert(
                    id,
                    ReferenceInfo {
                        region: *region,
                        kind: if *kind == RefKind::Mut {
                            BorrowKind::Mutable
                        } else {
                            BorrowKind::Shared
                        },
                    },
                );
            }
        }
        let owned: Vec<_> = body
            .locals
            .locals
            .iter_enumerated()
            .map(|(id, _)| OwnedLocal {
                local: id,
                allocated: !program.explicit_storage.contains(&id),
                initialized: id.index() > 0 && id.index() <= body.locals.arg_count,
            })
            .collect();
        let capabilities = owned
            .iter()
            .filter(|l| l.allocated)
            .map(|l| PlaceCapability {
                place: Place::Local(l.local),
                capability: if l.initialized {
                    Capability::Exclusive
                } else {
                    Capability::Write
                },
            })
            .collect();
        let initialized_fields = owned
            .iter()
            .filter(|l| l.initialized)
            .flat_map(|l| {
                (0..program.locals[l.local.index()].fields.len()).map(move |projection| {
                    Place::Field {
                        local: l.local,
                        projection,
                    }
                })
            })
            .collect();
        let mut edges = Vec::new();
        let mut initialized_referents = BTreeSet::new();
        for (&arg, info) in &references {
            if arg.index() > 0 && arg.index() <= body.locals.arg_count {
                initialized_referents.insert(arg);
                edges.push(Edge::InitialBorrowFlow {
                    argument: arg,
                    to: LifetimeProjection {
                        operand_region: None,
                        base: ProjectionBase::Local,
                        reference: arg,
                        region: info.region,
                        base_label: None,
                        label: None,
                    },
                });
            }
        }
        for local in program.locals.iter().skip(1).take(body.locals.arg_count) {
            for binding in &local.type_regions {
                let projection = LifetimeProjection {
                    operand_region: None,
                    base: ProjectionBase::Local,
                    reference: local.id,
                    region: binding.body_region,
                    base_label: None,
                    label: None,
                };
                let edge = Edge::InitialBorrowFlow {
                    argument: local.id,
                    to: projection,
                };
                if !edges.contains(&edge) {
                    edges.push(edge);
                }
            }
        }
        Ok(Self {
            read_expansions: None,
            capture_uses: None,
            settings,
            locals: &program.locals,
            graph: Graph {
                edge_conditions: Vec::new(),
                initialized_fields,
                expanded: BTreeSet::new(),
                active_downcasts: BTreeSet::new(),
                active_indices: BTreeSet::new(),
                owned,
                capabilities,
                edges,
                initialized_referents,
            },
            references,
            raw_pointer_kinds,
            raw_deref_fields: &program.raw_deref_fields,
            raw_compiler_order: None,
            pack_order: None,
            next_pack_initial_order: None,
            current_raw_addresses: (1..=body.locals.arg_count).map(LocalId::new)
                .filter(|id| program.raw_pointers.contains(id))
                .map(|id| (id, RawAddressOrigin::Opaque)).collect(),
            deref_types: &program.deref_types,
            nested_input_referents: &program.nested_input_referents,
            uninitialized_nested_inputs: BTreeSet::new(),
            previous_initialized: BTreeMap::new(),
            maybe_uninitialized_paths: BTreeMap::new(),
            independent_referents: BTreeSet::new(),
            loop_referents: BTreeSet::new(),
            packed_arguments: BTreeSet::new(),
            packed_borrows: BTreeMap::new(),
            repacked_caller_referents: BTreeMap::new(),
            packed_constants: BTreeMap::new(),
            operand_projections: BTreeMap::new(),
            validity: ValidityConditions::default(),
            loop_move_order: None,
            enclosing_loops: Vec::new(),
        })
    }
    pub fn take_branch(&mut self, from: u::BlockId, to: u::BlockId, successors: usize) {
        if successors < 2 {
            return;
        }
        let branch = BranchChoices {
            from,
            chosen: BTreeSet::from([to]),
            successors,
        };
        self.validity.select(&branch);
        for edge in &self.graph.edges {
            if let Some(cond) = self
                .graph
                .edge_conditions
                .iter_mut()
                .find(|c| c.edge == *edge)
            {
                cond.branch_choices.select(&branch);
            } else {
                self.graph.edge_conditions.push(EdgeCondition {
                    edge: edge.clone(),
                    branch_choices: ValidityConditions(vec![branch.clone()]),
                });
            }
        }
    }
    pub fn graph(&self) -> Graph {
        self.graph.clone()
    }
    fn owned(&self, id: LocalId) -> &OwnedLocal {
        &self.graph.owned[id.index()]
    }
    fn current_projection(&self, id: LocalId) -> LifetimeProjection {
        LifetimeProjection {
            operand_region: None,
            base: ProjectionBase::Local,
            reference: id,
            region: self.references[&id].region,
            base_label: None,
            label: None,
        }
    }
    fn local_projections(&self, id: LocalId) -> Vec<LifetimeProjection> {
        let additional = self.locals[id.index()]
            .type_regions
            .iter()
            .map(|r| LifetimeProjection {
                operand_region: None,
                base: ProjectionBase::Local,
                reference: id,
                region: r.body_region,
                base_label: None,
                label: None,
            });
        let outer = self
            .references
            .get(&id)
            .map(|_| self.current_projection(id));
        outer
            .into_iter()
            .chain(additional.filter(|p| Some(*p) != outer))
            .collect()
    }

    fn pointer_projection(&self, base: Place) -> Result<LifetimeProjection, AnalysisError> {
        if let Place::Local(id) = base {
            return Ok(self.current_projection(id));
        }
        if let Some((region, _)) = self.deref_types.get(&base).and_then(|ty| ty.pointer) {
            return self.place_projections(base).into_iter().find(|p| p.region == region)
                .ok_or_else(|| invalid("pointer region missing from its declared type"));
        }
        if let Some(region) = self.locals[base.local().index()].field(base).and_then(|field| field.region) {
            return self.place_projections(base).into_iter().find(|p| p.region == region)
                .ok_or_else(|| invalid("field pointer region missing from its declaration"));
        }
        if let [only] = self.place_projections(base).as_slice() {
            return Ok(*only);
        }
        Err(input::unsupported("nested dereference requires a unique pointer lifetime on its base"))
    }

    fn place_projections(&self, place: Place) -> Vec<LifetimeProjection> {
        if let Some(ty) = self.deref_types.get(&place) {
            let base = match place {
                Place::DerefPath { depth, .. } => ProjectionBase::DerefPath(depth),
                Place::Deref(_) => ProjectionBase::Deref,
                Place::DerefField { projection, .. } => ProjectionBase::DerefField { projection, depth: 1 },
                Place::DerefFieldPath { projection, depth, .. } => ProjectionBase::DerefField { projection, depth },
                _ => unreachable!("deref layout indexed by non-dereference"),
            };
            return ty.projections.iter().map(|&region| LifetimeProjection {
                operand_region: None,
                base, reference: place.local(), region, base_label: None, label: None,
            }).collect();
        }
        match place {
            Place::Local(id) => self.local_projections(id),
            Place::Deref(id) => self.locals[id.index()].type_regions.iter().map(|binding| LifetimeProjection {
                operand_region: None,
                base: ProjectionBase::Deref, reference: id, region: binding.body_region,
                base_label: None, label: None,
            }).collect(),
            Place::Field { local, projection } => self.locals[local.index()].fields[projection].region.into_iter().chain(self.locals[local.index()].fields[projection].type_regions.iter().copied()).map(|region| LifetimeProjection {
                operand_region: None,
                base: ProjectionBase::Field(projection), reference: local, region, base_label: None, label: None,
            }).into_iter().collect(),
            Place::DerefPath { .. } | Place::DerefField { .. } | Place::DerefFieldPath { .. } => Vec::new(),
        }
    }

    fn capture_operand_projection(
        &self, projection: LifetimeProjection, at: ProjectionLabel,
    ) -> Result<LifetimeProjection, AnalysisError> {
        let Some(uses) = self.capture_uses else { return Ok(projection); };
        let index = match projection.base {
            ProjectionBase::Field(index) | ProjectionBase::DerefField { projection: index, .. } => index,
            _ => return Ok(projection),
        };
        let field = &self.locals[projection.reference.index()].fields[index];
        uses.with_operand_region(projection, field, at)
    }
    fn projections(&self) -> BTreeSet<LifetimeProjection> {
        self.graph
            .edges
            .iter()
            .flat_map(|e| e.sources().into_iter().chain(e.targets()))
            .filter_map(|n| {
                if let Node::LifetimeProjection(p) = n {
                    Some(p)
                } else {
                    None
                }
            })
            .collect()
    }

    fn borrow_projection_postfixes(
        &self,
        source: LifetimeProjection,
        borrowck: &borrowck::BorrowContext<'_>,
    ) -> Vec<LifetimeProjection> {
        // MIR's predicate compares the lifetime index within each place's
        // type. Equal inferred regions alone do not establish that index.
        let index = |projection: LifetimeProjection| {
            let identity = |p: LifetimeProjection| match borrowck.compiler_region(p) {
                Some(region) => (Some(region), None),
                None => (None, Some(p.region)),
            };
            let mut seen = BTreeSet::new();
            self.place_projections(projection.place()).into_iter()
                .map(identity).filter(|key| seen.insert(*key))
                .position(|key| key == identity(projection))
        };
        let Some(source_index) = index(source) else { return Vec::new() };
        let layout = &self.locals[source.reference.index()];
        self.projections().into_iter().filter(|p| {
            p.place() != source.place()
                && layout.contains(source.place(), p.place())
                && p.base_label == source.base_label && p.label == source.label
                && index(*p) == Some(source_index)
        }).collect()
    }
    fn clear_referent_capabilities(&mut self, local: LocalId) {
        let layout = &self.locals[local.index()];
        self.graph
            .capabilities
            .retain(|c| !layout.is_borrowed(c.place));
    }
    fn label_place(&mut self, place: Place, snapshot: ValueSnapshot, include_fields: bool, for_write: bool) {
        if let Place::Local(id) = place {
            self.loop_referents = self.loop_referents.iter().map(|&(head, local, at)| {
                let at = if local == id && at.is_none() { Some(snapshot) } else { at };
                (head, local, at)
            }).collect();
            for p in self.local_projections(id) {
                if self.packed_arguments.remove(&(id, p.region, None)) {
                    self.packed_arguments.insert((id, p.region, Some(snapshot)));
                }
                if self.independent_referents.remove(&(id, p.region, None)) {
                    self.independent_referents.insert((id, p.region, Some(snapshot)));
                }
                if let Some(sources) = self.packed_constants.remove(&(id, p.region, None)) {
                    self.packed_constants.entry((id, p.region, Some(snapshot))).or_default().extend(sources);
                }
            }
        }
        let projections = self.projections();
        let layout = &self.locals[place.local().index()];
        let matches = |child| child == place || (include_fields && layout.contains(place, child));
        let retired: Vec<_> = self.repacked_caller_referents.keys().copied()
            .filter(|p| p.base_label.is_none() && matches(p.place())).collect();
        for p in retired {
            let fields = self.repacked_caller_referents.remove(&p).unwrap();
            self.repacked_caller_referents.insert(LifetimeProjection { base_label: Some(snapshot), ..p }, fields);
        }
        let borrow_sources = self.graph.edges.iter().filter_map(|edge| match edge {
            Edge::LocalLoopAbstraction { borrowed, borrowed_at, .. } | Edge::Borrow { borrowed, borrowed_at, .. } =>
                Some(Node::at(*borrowed, *borrowed_at)),
            _ => None,
        }).chain(self.packed_borrows.values().flatten().copied());
        for source in borrow_sources {
            if let Node::Place(borrowed) = source
                && borrowed.local() == place.local()
                && matches(borrowed)
                && !layout.is_borrowed(borrowed)
            {
                // A later reborrow may select a field of this historical
                // aggregate after its original stack slot has been reused.
                let mut descendants = vec![borrowed];
                while let Some(child) = descendants.pop() {
                    let initialized = self.initialized(child);
                    self.previous_initialized
                        .entry((child, snapshot))
                        .and_modify(|old| *old &= initialized)
                        .or_insert(initialized);
                    descendants.extend(layout.children(child));
                }
            }
        }
        if !self.packed_borrows.is_empty() {
            let previous = std::mem::take(&mut self.packed_borrows);
            for (mut target, sources) in previous {
                if target.base_label.is_none() && matches(target.place()) {
                    target.base_label = Some(snapshot);
                }
                self.packed_borrows.entry(target).or_default().extend(sources.into_iter().map(|source| {
                    match source {
                        Node::Place(source) if matches(source) => Node::at(source, Some(snapshot)),
                        Node::LifetimeProjection(p) if p.base_label.is_none() && matches(p.place()) =>
                            Node::LifetimeProjection(LifetimeProjection { base_label: Some(snapshot), ..p }),
                        _ => source,
                    }
                }));
            }
        }
        self.graph.relabel_edges(|edge| {
            if let Edge::RawDeref { pointer, pointer_at, pointee_at } = edge {
                if pointer_at.is_none() && matches(pointer.pointer()) {
                    *pointer_at = Some(snapshot);
                }
                if pointee_at.is_none() && matches(pointer.pointee()) {
                    *pointee_at = Some(snapshot);
                }
            }
            if let Edge::Delegation { source, source_at, .. } = edge
                && source_at.is_none() && matches(*source)
            {
                *source_at = Some(snapshot);
            }
            if let Edge::BorrowExpansion { base, at, .. } = edge
                && at.is_none()
                && base.local() == place.local()
                && matches(*base)
            {
                *at = Some(snapshot);
            }
            if let Edge::LocalLoopAbstraction { borrowed, borrowed_at, .. } | Edge::Borrow {
                borrowed,
                borrowed_at,
                ..
            } = edge
                && borrowed_at.is_none()
                && borrowed.local() == place.local()
                && matches(*borrowed)
            {
                *borrowed_at = Some(snapshot);
            }
            for &projection in &projections {
                if matches(projection.place()) && projection.base_label.is_none() {
                    if for_write && projection.place() == place
                        && let Edge::BorrowFlow { from, to, operand: OperandKind::Future(FutureEdgeKind::FromExpansion) } = edge
                        && *from == projection
                    {
                        if *to == projection { to.base_label = Some(snapshot); }
                        continue;
                    }
                    edge.rename_projection(
                        projection,
                        LifetimeProjection {
                            base_label: Some(snapshot),
                            ..projection
                        },
                    );
                }
            }
        });
        {
            for p in self.operand_projections.values_mut().filter(|p| matches(p.place()) && p.base_label.is_none()) {
                p.base_label = Some(snapshot);
            }
        }
    }

    /// Apply one observable action and capture its resulting graph.
    fn emit(
        &mut self,
        action: Action,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let condition = match &action {
            Action::RemoveEdge { edge } => self.graph.condition(edge).cloned(),
            _ => None,
        };
        match &action {
            Action::Expand {
                base,
                fields,
                capability,
            } => {
                self.graph.expanded.insert(*base);
                for &child in fields {
                    match self.locals[child.local().index()].field(child).map(|f| f.projection) {
                        Some(LayoutProjection::Downcast(_)) => { self.graph.active_downcasts.insert(child); }
                        Some(projection) if projection.is_index() => { self.graph.active_indices.insert(child); }
                        _ => {}
                    }
                }
                self.graph.set_capability(
                    *base,
                    (*capability == Capability::Read).then_some(Capability::Read),
                );
                for field in fields {
                    self.graph.set_capability(*field, Some(*capability));
                }
            }
            Action::Collapse {
                base,
                fields,
                capability,
            } => {
                self.graph.expanded.remove(base);
                for child in fields {
                    self.graph.active_downcasts.remove(child);
                    self.graph.active_indices.remove(child);
                }
                for field in fields {
                    self.graph.set_capability(*field, None);
                }
                self.graph.set_capability(*base, Some(*capability));
            }
            Action::Require { place, capability } => {
                if !self
                    .graph
                    .capability(*place)
                    .is_some_and(|k| k.permits(*capability))
                    && !(*capability == Capability::Read && self.readable(*place))
                {
                    return Err(denied(*place, *capability));
                }
            }
            Action::SetCapability { place, from, to, reason } => {
                self.update_capability(place, from, to, reason)?;
            }
            Action::MoveProjectedValue { place, additional_places, snapshot } => {
                // MIR applies all move postconditions before visiting the first
                // operand to label its old value.
                for moved in std::iter::once(place).chain(additional_places) {
                    let before = if self.can_move_packed_shared_reference(*moved) {
                        Some(Capability::Write)
                    } else {
                        Some(Capability::Exclusive)
                    };
                    self.update_capability(
                        moved, &before, &Some(Capability::Write),
                        &CapabilityReason::TriplePostcondition,
                    )?;
                }
                self.label_place(*place, *snapshot, true, false);
                if let Place::Local(id) = place && !self.raw_pointer_kinds.contains_key(id) {
                    self.clear_referent_capabilities(*id);
                }
            }
            Action::Allocate { local } => {
                if self.owned(*local).allocated {
                    return Err(invalid("allocate requires unallocated storage"));
                }
                self.maybe_uninitialized_paths.remove(local);
                self.graph.owned[local.index()] = OwnedLocal {
                    local: *local,
                    allocated: true,
                    initialized: false,
                };
                self.graph
                    .set_capability(Place::Local(*local), Some(Capability::Write));
            }
            Action::Deallocate { local } => {
                self.current_raw_addresses.remove(local);
                self.independent_referents.retain(|&(id, _, version)| id != *local || version.is_some());
                self.loop_referents.retain(|&(_, id, at)| id != *local || at.is_some());
                self.packed_arguments.retain(|&(id, _, version)| id != *local || version.is_some());
                self.packed_borrows.retain(|p, _| p.reference != *local || p.base_label.is_some());
                self.repacked_caller_referents.retain(|p, _| p.reference != *local || p.base_label.is_some());
                self.packed_constants.retain(|&(id, _, at), _| id != *local || at.is_some());
                self.graph.owned[local.index()] = OwnedLocal {
                    local: *local,
                    allocated: false,
                    initialized: false,
                };
                self.set_initialized(Place::Local(*local), false);
                self.graph.set_capability(Place::Local(*local), None);
                self.clear_referent_capabilities(*local);
            }
            Action::AddEdge { edge, initializes_reference } => {
                if *initializes_reference {
                    let Edge::Borrow {
                        assigned: assigned @ LifetimeProjection {
                            base: ProjectionBase::Local, base_label: None, label: None, ..
                        },
                        borrowed_at: None,
                        ..
                    } = edge else {
                        return Err(invalid("only a new borrow can initialize a reference"));
                    };
                    self.update_capability(
                        &assigned.place(),
                        &Some(Capability::Write),
                        &Some(Capability::Exclusive),
                        &CapabilityReason::TriplePostcondition,
                    )?;
                }
                self.add_edge(edge.clone())?;
            }
            Action::RepackProjection { source, target, snapshot, field_idx } => {
                let old_source = LifetimeProjection { base_label: Some(*snapshot), ..*source };
                if matches!(source.base, ProjectionBase::Field(_))
                    && self.deref_types.contains_key(&source.referent())
                    && self.pointer_projection(source.place()).is_ok_and(|pointer| pointer == *source)
                {
                    let fields = self.place_owners(source.referent()).ok().and_then(|owners| {
                        owners.into_iter().map(|owner| match owner {
                            Owner::CallerFieldReferent(field) => Some(field),
                            _ => None,
                        }).collect::<Option<BTreeSet<_>>>()
                    });
                    self.repacked_caller_referents.insert(old_source, fields);
                }
                // MIR-PCG labels this exact child while constructing the flow.
                // Its new historical source and the relabelled incoming edges
                // are visible together in the snapshot for the new edge.
                self.label_place(source.place(), *snapshot, false, false);
                self.add_edge(Edge::BorrowFlow {
                    from: old_source,
                    to: *target,
                    operand: OperandKind::Aggregate { field_idx: *field_idx, target_rp_index: 0 },
                })?;
            }
            Action::RemoveEdge { edge } => {
                // Polonius may pack a dead lifetime flow before a later read
                // of the shared reference. Preserve provable caller referents
                // independently of the observable graph edge.
                if self.settings.polonius
                    && let Edge::BorrowFlow { from, to, operand: OperandKind::Move | OperandKind::Copy } = edge
                    && to.base == ProjectionBase::Local && to.label.is_none()
                    && (matches!(from.base, ProjectionBase::Field(_))
                        || self.repacked_caller_referents.contains_key(from)
                        || self.packed_argument(*from, from.base_label))
                    && to.base_label.is_none()
                    && let Some(referents) = self.packed_caller_sources(*to)
                {
                    self.repacked_caller_referents.insert(*to, Some(referents));
                }
                let index = self
                    .graph
                    .edges
                    .iter()
                    .position(|e| e == edge)
                    .ok_or_else(|| invalid("missing PCG edge"))?;
                self.graph.edges.remove(index);
                if let Edge::Borrow { borrowed, borrowed_at, assigned, .. } = edge {
                    let target = LifetimeProjection { label: None, ..*assigned };
                    let surviving_sources = self.graph.edges.iter().filter_map(|edge| match edge {
                        Edge::Borrow { borrowed, borrowed_at, .. } | Edge::LocalLoopAbstraction { borrowed, borrowed_at, .. } =>
                            Some(Node::at(*borrowed, *borrowed_at)),
                        _ => None,
                    }).chain(self.packed_borrows.values().flatten().copied());
                    let has_reborrow = surviving_sources.into_iter().any(|source| {
                        let (place, generation) = match source {
                            Node::Place(place) => (place, None),
                            Node::PreviousPlace { place, snapshot } => (place, Some(snapshot)),
                            _ => return false,
                        };
                        if place.local() != target.reference || generation != target.base_label {
                            return false;
                        }
                        self.locals[place.local().index()].field_prefixes(place).last()
                            .and_then(Place::deref_parent) == Some(target.place())
                    });
                    if has_reborrow {
                        self.packed_borrows.entry(target).or_default().insert(Node::at(*borrowed, *borrowed_at));
                    }
                }
                if let Edge::InitialBorrowFlow { argument, to } = edge {
                    let direct = self.references.get(argument).is_some_and(|info| {
                        info.region == to.region
                            && (self.settings.polonius && info.kind == BorrowKind::Shared
                                || info.kind == BorrowKind::Mutable && to.base_label.is_none())
                    });
                    // Polonius can remove an entry flow before the first use
                    // of a caller's reference field. Keep its typed origin
                    // for owner lookup without retaining the observable edge.
                    let nested_inputs = self.settings.polonius
                        && (self.locals[argument.index()].fields.iter().enumerate().any(|(projection, field)| {
                            field.region == Some(to.region)
                                && self.deref_types.contains_key(&Place::DerefField { local: *argument, projection })
                        }) || self.nested_input_referents.get(&(*argument, to.region)).is_some_and(|referents| {
                            referents.iter().all(|p| self.deref_types.get(p).is_some_and(|ty| ty.through_shared))
                        }));
                    if direct || nested_inputs {
                        self.packed_arguments.insert((*argument, to.region, to.base_label));
                    }
                }
                if self.settings.polonius {
                    let immutable_source = match edge {
                        Edge::ConstantFlow { from, to } => Some((Node::ConstantProjection(*from), to)),
                        Edge::StringFlow { from, to } => Some((Node::StringProjection(*from), to)),
                        _ => None,
                    };
                    if let Some((from, to)) = immutable_source
                        && to.base == ProjectionBase::Local
                        && self.references.get(&to.reference).is_some_and(|r| {
                            r.kind == BorrowKind::Shared && r.region == to.region
                        })
                    {
                        self.packed_constants.entry((to.reference, to.region, to.base_label)).or_default().insert(from);
                    }
                }
                // The capability of a current target disappears in the same
                // action as its last incident borrow-graph edge (MIR-PCG State::remove).
                for target in edge.targets() {
                    if let Node::Place(place) = target
                        && !self.graph.edges.iter().any(|e| {
                            e.sources().contains(&target) || e.targets().contains(&target)
                        })
                    {
                        self.graph.set_capability(place, None);
                    }
                }
                self.graph.edge_conditions.retain(|c| &c.edge != edge);
                if let Edge::LocalLoopAbstraction { borrowed, borrowed_at: Some(at), .. } | Edge::Borrow {
                    borrowed,
                    borrowed_at: Some(at),
                    ..
                } = edge
                {
                    let layout = &self.locals[borrowed.local().index()];
                    self.previous_initialized.retain(|&(p, label), _| {
                        label != *at
                            || !layout.contains(*borrowed, p)
                            || self.graph.edges.iter().any(|other| {
                                matches!(other,
                                Edge::LocalLoopAbstraction {borrowed: source, borrowed_at:Some(stamp), ..}
                                | Edge::Borrow {borrowed: source, borrowed_at:Some(stamp), ..}
                                if *stamp == label && layout.contains(*source, p))
                            })
                            || self.packed_borrows.values().flatten().any(|node| {
                                matches!(*node, Node::PreviousPlace { place, snapshot }
                                    if snapshot == label && layout.contains(place, p))
                            })
                    });
                }
            }
            Action::LabelPlace { place, snapshot } | Action::LabelPlaceForWrite { place, snapshot } => {
                // Collapse labels exactly the dereference that was packed. Storage
                // death and move-out also retire its descendant projections.
                let for_write = matches!(action, Action::LabelPlaceForWrite { .. });
                self.label_place(*place, *snapshot, for_write || place.deref_parent().is_none(), for_write);
                if let Place::Local(id) = place {
                    if !self.raw_pointer_kinds.contains_key(id) {
                        self.clear_referent_capabilities(*id);
                    }
                } else if for_write {
                    let layout = &self.locals[place.local().index()];
                    self.graph.capabilities.retain(|c| {
                        let mut anchor = c.place;
                        while let Some(field) = layout.field(anchor) {
                            anchor = field.parent;
                        }
                        anchor == *place || !layout.contains(*place, anchor) || anchor.deref_parent().is_none()
                    });
                }
            }
            Action::ClearExpansionSourceLabels { place } => {
                self.graph.relabel_edges(|e| {
                    if let Edge::BorrowFlow { from, operand: OperandKind::Future(FutureEdgeKind::FromExpansion), .. } = e
                        && from.place() == *place
                    {
                        from.label = None;
                    }
                });
            }
            Action::LabelProjection { from, to, postfixes, deref_capability } => {
                if let Some(capability) = deref_capability {
                    let reference_capability = match capability {
                        Capability::Read => Capability::Read,
                        Capability::Exclusive => Capability::ShallowExclusive,
                        _ => return Err(invalid("dereference expansion requires read or exclusive access")),
                    };
                    if to.label.is_none()
                        || *from != (LifetimeProjection { label: None, ..*to })
                        || !self.graph.edges.iter().any(|edge| matches!(edge,
                            Edge::Deref { projection, .. } if projection == to))
                    {
                        return Err(invalid("dereference capabilities require a newly labelled edge"));
                    }
                    self.graph.set_capability(from.place(), Some(reference_capability));
                    self.graph.set_capability(from.referent(), Some(*capability));
                }
                let replacements = std::iter::once((*from, *to)).chain(
                    postfixes.iter().map(|&p| (p, LifetimeProjection { label: to.label, ..p })),
                );
                self.graph.relabel_edges(|edge| {
                    for (old, new) in replacements.clone() {
                        edge.rename_projection(old, new);
                    }
                });
                for (old, new) in replacements {
                    if let Some(projection) = self.operand_projections.get_mut(&(old.place(), old.region))
                        && *projection == old
                    {
                        *projection = new;
                    }
                }
            }
            Action::UpdateRawDerefCapabilities { pointer, capability } => {
                let pointer_capability = match capability {
                    Capability::Read => Capability::Read,
                    Capability::Exclusive => Capability::ShallowExclusive,
                    _ => return Err(invalid("raw dereference expansion requires read or exclusive access")),
                };
                if !self.graph.edges.contains(&Edge::RawDeref {
                    pointer: *pointer,
                    pointer_at: None,
                    pointee_at: None,
                }) {
                    return Err(invalid("raw dereference capabilities require a current expansion"));
                }
                self.graph.set_capability(pointer.pointer(), Some(pointer_capability));
                self.graph.set_capability(pointer.pointee(), Some(*capability));
            }
        }
        match &action {
            Action::AddEdge { .. } => self.update_pack_order(TableMutation::Add),
            Action::RemoveEdge { .. } => self.update_pack_order(TableMutation::Remove),
            Action::LabelProjection { .. } | Action::LabelPlace { .. } | Action::LabelPlaceForWrite { .. }
            | Action::ClearExpansionSourceLabels { .. } | Action::MoveProjectedValue { .. }
            | Action::Deallocate { .. }
            | Action::SetCapability { to: Some(Capability::Exclusive),
                reason: CapabilityReason::RestoreUnblocked | CapabilityReason::CollapseDeref, .. } =>
                self.update_pack_order(TableMutation::Relabel),
            _ => {}
        }
        if let Some(order) = &mut self.raw_compiler_order {
            order.observe(self.locals, &self.graph, &action);
        }
        actions.push(AppliedAction {
            before_action: Vec::new(),
            destination_initialization: None,
            condition,
            action,
            after: self.graph(),
        });
        Ok(())
    }
    fn update_capability(
        &mut self,
        place: &Place,
        from: &Option<Capability>,
        to: &Option<Capability>,
        reason: &CapabilityReason,
    ) -> Result<(), AnalysisError> {
        if self.graph.capability(*place) != *from {
            return Err(invalid("capability transition has a stale precondition"));
        }
        if let Place::Local(id) = *place
            && self.raw_pointer_kinds.contains_key(&id)
            && *to == Some(Capability::Write)
            && matches!(reason, CapabilityReason::PrepareWrite | CapabilityReason::StorageDead
                | CapabilityReason::TriplePostcondition)
        {
            // MIR's LabelPlace clears projections through references. Raw
            // pointees stay live in that action snapshot and are discarded
            // when the pointer's storage is prepared for a write or a move.
            self.clear_referent_capabilities(id);
        }
        // Owned initialization is separate from borrowed capabilities, as in
        // OwnedPcg::ensures. Merely weakening for overwrite does not move a value.
        if *reason == CapabilityReason::TriplePostcondition
            && matches!(to, Some(Capability::Exclusive | Capability::Write))
        {
            let initialized = *to == Some(Capability::Exclusive);
            if self.borrowed(*place) {
                let owners = self.place_owners(*place)?;
                if owners.iter().any(|owner| matches!(owner, Owner::ImmutableConstant(_))) {
                    return Err(input::unsupported("write or move through a promoted constant"));
                }
                // A write through a conditional reference initializes just
                // one owner. A move can invalidate any of the alternatives.
                if owners.len() == 1 || !initialized {
                    for owner in owners {
                        match owner {
                            Owner::ExternalReferent if !initialized => {
                                return Err(input::unsupported(
                                    "move through a reference with an abstract call origin",
                                ));
                            }
                            Owner::ExternalReferent => {}
                            Owner::OpaqueRawPointee if !initialized => {
                                return Err(input::unsupported("move out of an opaque raw pointee"));
                            }
                            Owner::OpaqueRawPointee => {}
                            Owner::LoopReferent if !initialized => {
                                return Err(input::unsupported("move out of an abstract loop referent"));
                            }
                            Owner::LoopReferent => {}
                            Owner::CallerProjection(..) if !initialized => {
                                return Err(input::unsupported("move out of an unmaterialized caller projection"));
                            }
                            Owner::CallerProjection(..) => {}
                            Owner::ImmutableConstant(_) => unreachable!("constant owner rejected above"),
                            Owner::Local(p) => {
                                if let Place::Local(id) = p {
                                    self.current_raw_addresses.remove(&id);
                                }
                                self.set_initialized(p, initialized);
                            }
                            Owner::Previous(place, at) => {
                                self.set_previous_initialized(place, at, initialized);
                            }
                            Owner::CallerFieldReferent(field) => {
                                if initialized { self.uninitialized_nested_inputs.remove(&field); }
                                else { self.uninitialized_nested_inputs.insert(field); }
                            }
                            Owner::Caller(p) => self.set_initialized(p, initialized),
                        }
                    }
                }
            } else {
                self.set_initialized(*place, initialized);
            }
        }
        if *to == Some(Capability::Read) && *reason == CapabilityReason::TriplePostcondition {
            let layout = &self.locals[place.local().index()];
            for entry in &mut self.graph.capabilities {
                if layout.contains(*place, entry.place) {
                    entry.capability = Capability::Read;
                }
            }
        }
        self.graph.set_capability(*place, *to);
        // RegainLoanedCapability also clears FUTURE labels on the
        // current place and its descendants in the same action.
        if *to == Some(Capability::Exclusive)
            && matches!(reason, CapabilityReason::RestoreUnblocked | CapabilityReason::CollapseDeref)
        {
            let layout = &self.locals[place.local().index()];
            for future in self.projections().into_iter().filter(|p| {
                p.label == Some(ProjectionLabel::Future) && p.base_label.is_none()
                    && layout.contains(*place, p.place())
            }) {
                self.graph.relabel_edges(|edge| edge.rename_projection(
                    future, LifetimeProjection { label: None, ..future },
                ));
            }
        }
        Ok(())
    }

    fn add_edge(&mut self, edge: Edge) -> Result<(), AnalysisError> {
        if self.graph.edges.contains(&edge) {
            if !matches!(edge, Edge::ProjectionExpansion { .. } | Edge::RawDeref { .. }) {
                return Err(invalid("duplicate PCG edge"));
            }
            // Reopening a projection can reuse its existing expansion edge.
            // MIR-PCG stores the edge once, with the union of its conditions.
            self.graph.edge_conditions.retain_mut(|entry| {
                if entry.edge != edge {
                    return true;
                }
                entry.branch_choices.join(&self.validity);
                !entry.branch_choices.0.is_empty()
            });
            return Ok(());
        }
        if !self.validity.0.is_empty() {
            self.graph.edge_conditions.push(EdgeCondition {
                edge: edge.clone(),
                branch_choices: self.validity.clone(),
            });
        }
        self.graph.edges.push(edge);
        Ok(())
    }
    fn set(
        &mut self,
        place: Place,
        to: Option<Capability>,
        reason: CapabilityReason,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let from = self.graph.capability(place);
        let weaken_existing_postfixes = to == Some(Capability::Read)
            && reason == CapabilityReason::TriplePostcondition
            && self.graph.capabilities.iter().any(|entry| {
                entry.capability != Capability::Read
                    && self.locals[place.local().index()].contains(place, entry.place)
            });
        let mut change = (from != to || weaken_existing_postfixes)
            .then_some(Action::SetCapability { place, from, to, reason });
        if matches!(to, Some(Capability::Exclusive | Capability::Write))
            && matches!(place, Place::Field { .. })
            && !self.borrowed(place)
        {
            let layout = &self.locals[place.local().index()];
            let ancestors: Vec<_> = layout.field_prefixes(place).skip(1)
                .filter(|&p| self.graph.capability(p) == Some(Capability::Read)).collect();
            if ancestors.iter().any(|&p| !self.graph.is_leaf(Node::Place(p))) {
                return Err(denied(place, to.unwrap()));
            }
            // MIR-PCG regains E on the accessed field and then removes read
            // access from its strict ancestors.
            if reason == CapabilityReason::RestoreUnblocked
                && from == Some(Capability::Read) && to == Some(Capability::Exclusive)
                && let Some(action) = change.take()
            {
                self.emit(action, actions)?;
            }
            for ancestor in ancestors {
                self.emit(Action::SetCapability {
                    place: ancestor,
                    from: Some(Capability::Read),
                    to: None,
                    reason: CapabilityReason::PrepareExclusive,
                }, actions)?;
            }
        }
        if let Some(action) = change {
            self.emit(action, actions)?;
        }
        Ok(())
    }
    fn referents(&self, reference: LocalId) -> Result<BTreeSet<Owner>, AnalysisError> {
        self.place_owners(Place::Deref(reference))
    }

    fn through_shared(&self, place: Place) -> bool {
        let layout = &self.locals[place.local().index()];
        if let Some(kind) = layout.field_prefixes(place).find_map(|p| self.raw_deref_fields.get(&p))
        {
            return *kind == RefKind::Shared;
        }
        layout.field_prefixes(place)
            .find_map(|p| self.deref_types.get(&p)).map_or_else(|| {
            matches!(place, Place::DerefField { .. }) ||
                layout.field_prefixes(place).any(|p| matches!(p, Place::Deref(id)
                    if self.raw_pointer_kinds.get(&id) == Some(&RefKind::Shared))) ||
                (self.borrowed(place) && self.references.get(&place.local()).is_some_and(|r| r.kind == BorrowKind::Shared))
        }, |ty| ty.through_shared)
    }
    fn borrowed(&self, p: Place) -> bool {
        self.locals[p.local().index()].is_borrowed(p)
    }

    fn place_owners(&self, place: Place) -> Result<BTreeSet<Owner>, AnalysisError> {
        let owners = self.resolve_owners(Node::Place(place))?;
        if owners.is_empty() {
            return Err(denied(place, Capability::Read));
        }
        Ok(owners)
    }

    fn borrowed_field_referent(
        &self,
        source: LifetimeProjection,
        target: LifetimeProjection,
        exact: Option<Place>,
    ) -> Option<Place> {
        let mut field = source.place();
        if let Some(referent) = exact {
            let Place::DerefField { local, projection } = referent else { return None; };
            if local != target.reference || target.base != ProjectionBase::Local {
                return None;
            }
            let target_layout = &self.locals[local.index()];
            let mut slot = Place::Field { local, projection };
            let mut path = Vec::new();
            while let Some(info) = target_layout.field(slot) {
                path.push(info.projection);
                slot = info.parent;
            }
            if slot != Place::Deref(local) {
                return None;
            }
            let source_layout = &self.locals[source.reference.index()];
            for projection in path.into_iter().rev() {
                field = source_layout.children(field).find(|&child| {
                    source_layout.field(child).unwrap().projection == projection
                })?;
            }
        }
        let Place::Field { local, projection } = field else { return None; };
        let referent = Place::DerefField { local, projection };
        (self.deref_types.contains_key(&referent)
            && self.locals[local.index()].field(field)?.region == Some(source.region))
            .then_some(referent)
    }

    fn packed_caller_sources(&self, projection: LifetimeProjection) -> Option<BTreeSet<Place>> {
        let info = self.references.get(&projection.reference)?;
        if info.kind != BorrowKind::Shared
            || (info.region != projection.region
                && !self.deref_types.iter().any(|(p, ty)| {
                    matches!(*p, Place::Deref(id) | Place::DerefPath { local: id, .. }
                        if id == projection.reference)
                        && ty.pointer.is_some_and(|(region, _)| region == projection.region)
                }))
        {
            return None;
        }
        // At this point the inner pointer need not have been expanded yet.
        // Its region is carried by the whole reference value.
        let owners = self.resolve_owners(Node::LifetimeProjection(projection)).ok()?;
        if owners.is_empty() {
            return None;
        }
        owners.into_iter().map(|owner| match owner {
            Owner::CallerFieldReferent(field) => Some(field),
            Owner::Caller(place) if self.deref_types.get(&place).is_some_and(|ty| ty.through_shared) => Some(place),
            _ => None,
        }).collect()
    }

    fn resolve_owners(&self, origin: Node) -> Result<BTreeSet<Owner>, AnalysisError> {
        self.resolve_owners_for_referent(origin, None)
    }

    fn resolve_owners_for_referent(&self, origin: Node, referent: Option<Place>) -> Result<BTreeSet<Owner>, AnalysisError> {
        // Carry field indices through reborrows so e.g. (&mut pair).x
        // resolves to the owner's x, not to the entire pair.
        let mut work = vec![(origin, Vec::new(), referent)];
        let mut visited = BTreeSet::new();
        let mut owners = BTreeSet::new();
        while let Some((node, mut path, exact_referent)) = work.pop() {
            if !visited.insert((node, path.clone(), exact_referent)) {
                continue;
            }
            let project = |mut p: Place, fields: &[LayoutProjection]| {
                let layout = &self.locals[p.local().index()];
                for &i in fields.iter().rev() {
                    p = layout
                        .children(p)
                        .find(|&f| layout.field(f).unwrap().projection == i)
                        .ok_or_else(|| {
                            invalid("borrow source and projected field layout differ")
                        })?;
                }
                Ok::<_, AnalysisError>(p)
            };
            match node {
                Node::Place(p) | Node::PreviousPlace { place: p, .. } if self.borrowed(p) => {
                    let at = match node {
                        Node::PreviousPlace { snapshot, .. } => Some(snapshot),
                        _ => None,
                    };
                    let layout = &self.locals[p.local().index()];
                    let mut base = p;
                    while let Some(field) = layout.field(base) {
                        path.push(field.projection);
                        base = field.parent;
                    }
                    if let Place::Deref(pointer) = base
                        && self.raw_pointer_kinds.contains_key(&pointer)
                    {
                        if at.is_some() {
                            return Err(input::unsupported("raw-pointer dereference needs its historical delegation"));
                        }
                        if self.current_raw_addresses.get(&pointer) == Some(&RawAddressOrigin::Opaque) {
                            owners.insert(Owner::OpaqueRawPointee);
                        } else {
                            let source = self.delegated_raw_source(pointer)?;
                            work.push((source, path, None));
                        }
                        continue;
                    }
                    if self.raw_deref_fields.contains_key(&base) {
                        owners.insert(Owner::OpaqueRawPointee);
                        continue;
                    }
                    let pointer = self.pointer_projection(base.deref_parent().ok_or_else(|| invalid("borrowed place has no pointer"))?)?;
                    let exact_referent = matches!(base, Place::DerefField { .. } | Place::DerefFieldPath { .. }).then_some(base);
                    if pointer.base == ProjectionBase::Local && self.independent_referents.contains(&(pointer.reference, pointer.region, at)) {
                        owners.insert(Owner::ExternalReferent);
                    }
                    // Storage generations distinguish pointer values. A label on
                    // a lifetime projection identifies an expansion, including
                    // one reconstructed at a loop head, of that same value.
                    let original = LifetimeProjection { base_label: at, ..pointer };
                    if self.is_loop_referent(original) {
                        owners.insert(Owner::LoopReferent);
                    }
                    if self.packed_argument(pointer, at) || self.repacked_caller_referents.contains_key(&original)
                        || self.packed_borrows.contains_key(&original)
                    {
                        work.push((Node::LifetimeProjection(original), path.clone(), exact_referent));
                    }
                    owners.extend(self.packed_constant_owners(pointer, at));
                    for projection in self.graph.edges.iter().flat_map(Edge::targets) {
                        if let Node::LifetimeProjection(rp) = projection
                            && rp.place() == pointer.place()
                            && rp.region == pointer.region
                            && rp.base_label == at
                        {
                            work.push((projection, path.clone(), exact_referent));
                        }
                    }
                }
                Node::Place(p) => {
                    owners.insert(Owner::Local(project(p, &path)?));
                }
                Node::PreviousPlace { place, snapshot } => {
                    owners.insert(Owner::Previous(project(place, &path)?, snapshot));
                }
                Node::ArgumentProjection { argument, region } => {
                    let layout = &self.locals[argument.index()];
                    if let Some(referent) = exact_referent.filter(|p| p.local() == argument) {
                        // A projection expansion preserves the selected field
                        // even when another field has the same region.
                        if let Place::DerefField { projection, .. } = referent
                            && path.is_empty()
                        {
                            owners.insert(Owner::CallerFieldReferent(Place::Field { local: argument, projection }));
                        } else {
                            owners.insert(Owner::Caller(project(referent, &path)?));
                        }
                        continue;
                    }
                    if !path.is_empty()
                        && self.references.get(&argument).is_some_and(|r| r.region == region)
                    {
                        owners.insert(Owner::Caller(project(Place::Deref(argument), &path)?));
                        continue;
                    }
                    let fields: Vec<_> = layout.fields.iter().enumerate().filter_map(|(projection, field)| {
                        let referent = Place::DerefField { local: argument, projection };
                        (field.region == Some(region) && self.deref_types.contains_key(&referent))
                            .then_some(Place::Field { local: argument, projection })
                    }).collect();
                    let enum_fields: Vec<_> = layout.fields.iter().enumerate().filter_map(|(projection, field)| {
                        let place = Place::Field { local: argument, projection };
                        (field.region == Some(region) && layout.is_variant_field(place)).then_some(place)
                    }).collect();
                    if !enum_fields.is_empty() {
                        if !path.is_empty() || enum_fields.len() != 1 {
                            return Err(input::unsupported("enum argument region has ambiguous referent fields"));
                        }
                        owners.insert(Owner::CallerFieldReferent(enum_fields[0]));
                    } else if !fields.is_empty() {
                        for field in fields {
                            if path.is_empty() {
                                owners.insert(Owner::CallerFieldReferent(field));
                            } else {
                                let Place::Field { projection, .. } = field else { unreachable!() };
                                let referent = Place::DerefField { local: argument, projection };
                                owners.insert(Owner::Caller(project(referent, &path)?));
                            }
                        }
                    } else if let Some(inputs) = self.nested_input_referents.get(&(argument, region)) {
                        for &input in inputs {
                            owners.insert(Owner::Caller(project(input, &path)?));
                        }
                    } else if !self.references.contains_key(&argument)
                        && layout.type_regions.iter().any(|binding| binding.body_region == region)
                    {
                        // A typed caller region can outlive this projection
                        // even when no concrete field of the argument is used.
                        owners.insert(Owner::CallerProjection(argument, region));
                    } else {
                        owners.insert(Owner::Caller(project(Place::Deref(argument), &path)?));
                    }
                }
                Node::ConstantProjection(_) | Node::StringProjection(_) => {
                    owners.insert(Owner::ImmutableConstant(node));
                }
                Node::LifetimeProjection(p) => {
                    if let Some(sources) = self.packed_borrows.get(&LifetimeProjection { label: None, ..p }) {
                        work.extend(sources.iter().map(|&source| {
                            let exact = matches!(source, Node::LifetimeProjection(_)).then_some(exact_referent).flatten();
                            (source, path.clone(), exact)
                        }));
                    }
                    if self.is_loop_referent(p) {
                        owners.insert(Owner::LoopReferent);
                    }
                    owners.extend(self.packed_constant_owners(p, p.base_label));
                    if let Some(Some(referents)) = self.repacked_caller_referents.get(&p) {
                        for &referent in referents {
                            let owner = match referent {
                                Place::Field { .. } if path.is_empty() => Owner::CallerFieldReferent(referent),
                                Place::Field { local, projection } =>
                                    Owner::Caller(project(Place::DerefField { local, projection }, &path)?),
                                _ => Owner::Caller(project(referent, &path)?),
                            };
                            owners.insert(owner);
                        }
                    }
                    if p.base == ProjectionBase::Local && self.independent_referents.contains(&(p.reference, p.region, p.base_label)) {
                        owners.insert(Owner::ExternalReferent);
                    }
                    if self.packed_argument(p, p.base_label) {
                        let argument = Node::ArgumentProjection {
                            argument: p.reference,
                            region: p.region,
                        };
                        work.push((argument, path.clone(), exact_referent));
                    }
                    for e in &self.graph.edges {
                        match e {
                            Edge::CallAbstraction { to, .. } if to.contains(&p) => {
                                owners.insert(Owner::ExternalReferent);
                            }
                            Edge::ProjectionExpansion { from, to } if to.contains(&p) => {
                                let exact = exact_referent.filter(|_| from.reference == p.reference)
                                    .or_else(|| {
                                        let ProjectionBase::Field(projection) = p.base else { return None };
                                        let referent = Place::DerefField { local: p.reference, projection };
                                        let layout = &self.locals[p.reference.index()];
                                        // A copied enum field still identifies its variant,
                                        // even when only the copy is ever dereferenced.
                                        (from.reference == p.reference
                                            && layout.field(p.place()).is_some_and(|field| field.region == Some(p.region))
                                            && (self.settings.polonius && self.deref_types.contains_key(&referent)
                                                || path.is_empty() && layout.is_variant_field(p.place())))
                                            .then_some(referent)
                                    });
                                work.push((Node::LifetimeProjection(*from), path.clone(), exact));
                            }
                            Edge::InitialBorrowFlow { to, .. } if *to == p => {
                                work.extend(e.sources().into_iter().map(|n| (n, path.clone(), exact_referent)));
                            }
                            // The outer projection points to the borrowed stack slot.
                            // Its outlives constraint is not a second pointer target.
                            Edge::BorrowFlow { to, operand: OperandKind::BorrowOutlives { .. }, .. }
                                if *to == p && self.references.get(&p.reference).is_some_and(|r| r.region == p.region) => {}
                            Edge::BorrowFlow { from, to, operand: OperandKind::BorrowOutlives { .. } }
                                if *to == p =>
                            {
                                // A borrow of an aggregate carries the identity of
                                // the selected reference field along with its region.
                                let exact = self.borrowed_field_referent(*from, *to, exact_referent);
                                work.push((Node::LifetimeProjection(*from), path.clone(), exact));
                            }
                            // Region dependencies can span several tuple slots or nested
                            // lifetimes. Dereferencing a slot follows its operand's pointer.
                            Edge::BorrowFlow { from, to, operand: OperandKind::Aggregate { field_idx, .. } }
                                if *to == p
                                    && from.base == ProjectionBase::Local
                                    && let Some(slot) = exact_referent.and_then(Place::deref_parent)
                                    && slot.local() == p.reference
                                    && let Some(slot) = self.locals[p.reference.index()].field(slot)
                                    && slot.parent == Place::Local(p.reference)
                                    && let LayoutProjection::Field(index) = slot.projection
                                    && let Some(source) = self.references.get(&from.reference) =>
                            {
                                if index.index() == *field_idx && source.region == from.region {
                                    work.push((Node::LifetimeProjection(*from), path.clone(), None));
                                }
                            }
                            Edge::BorrowFlow { from, to, operand: OperandKind::Copy | OperandKind::Move }
                                if *to == p
                                    && p.base == ProjectionBase::Local
                                    && from.base == ProjectionBase::Local
                                    && self.references.get(&p.reference).is_some_and(|r| r.region == p.region)
                                    && self.references.get(&from.reference).is_some_and(|r| r.region != from.region) => {}
                            Edge::BorrowFlow { from, to, operand: OperandKind::Future(_) } if *to == p => {
                                // Future edges inside an expansion carry the selected
                                // pointee back through its ancestors (or descendants).
                                // A different reference still needs its own owner lookup.
                                let exact = exact_referent.filter(|&referent| {
                                    let layout = &self.locals[p.reference.index()];
                                    from.reference == p.reference && (layout.contains(from.place(), referent)
                                        || layout.contains(referent, from.place()))
                                });
                                work.push((Node::LifetimeProjection(*from), path.clone(), exact));
                            }
                            Edge::LocalLoopAbstraction { to, .. } | Edge::LoopAbstraction { to, .. }
                            | Edge::Borrow { assigned: to, .. }
                            | Edge::BorrowFlow { to, .. } | Edge::ConstantFlow { to, .. } | Edge::StringFlow { to, .. }
                                if *to == p =>
                            {
                                work.extend(e.sources().into_iter().map(|n| (n, path.clone(), None)));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(owners)
    }

    fn packed_argument(
        &self,
        projection: LifetimeProjection,
        at: Option<ValueSnapshot>,
    ) -> bool {
        projection.base == ProjectionBase::Local
            && self.packed_arguments.contains(&(projection.reference, projection.region, at))
    }

    fn packed_constant_owners(
        &self,
        projection: LifetimeProjection,
        at: Option<ValueSnapshot>,
    ) -> impl Iterator<Item = Owner> + use<'_> {
        (projection.base == ProjectionBase::Local)
            .then(|| self.packed_constants.get(&(projection.reference, projection.region, at)))
            .flatten()
            .into_iter()
            .flatten()
            .map(|&source| Owner::ImmutableConstant(source))
    }

    fn is_loop_referent(&self, projection: LifetimeProjection) -> bool {
        projection.base == ProjectionBase::Local
            && self.references.get(&projection.reference)
                .is_some_and(|info| info.region == projection.region)
            && self.loop_referents.iter().any(|&(_, id, at)| {
                id == projection.reference && at == projection.base_label
            })
    }

    fn owner_initialized(&self, owner: Owner) -> bool {
        match owner {
            Owner::Local(p) => self.initialized(p),
            Owner::Previous(p, at) => self.previous_initialized.get(&(p, at)) == Some(&true),
            Owner::Caller(p) => self.initialized(p),
            Owner::CallerFieldReferent(field) => !self.uninitialized_nested_inputs.contains(&field),
            Owner::ExternalReferent | Owner::OpaqueRawPointee | Owner::LoopReferent | Owner::CallerProjection(..) | Owner::ImmutableConstant(_) => true,
        }
    }

    fn borrowed_value_initialized(&self, place: Place) -> Result<bool, AnalysisError> {
        for owner in self.place_owners(place)? {
            if self.owner_initialized(owner) {
                continue;
            }
            let Owner::Local(Place::Local(id)) = owner else { return Ok(false) };
            let Some(paths) = self.maybe_uninitialized_paths.get(&id) else { return Ok(false) };
            // An owner can be uninitialized on exactly the paths on which
            // the reference points somewhere else. Exclude only graph edges
            // with a guard proven disjoint from all its uninitialized paths.
            let mut state = self.clone();
            state.graph.edges.retain(|edge| {
                self.graph.condition(edge).is_none_or(|condition| {
                    !paths.0.iter().any(|path| condition.0.iter().any(|choice| {
                        path.from == choice.from && path.chosen.is_disjoint(&choice.chosen)
                    }))
                })
            });
            let possible = state.resolve_owners(Node::Place(place))?;
            if possible.is_empty() || possible.contains(&owner) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn can_move_packed_shared_reference(&self, place: Place) -> bool {
        self.settings.polonius && matches!(place, Place::Local(id)
            if self.references.get(&id).is_some_and(|info| info.kind == BorrowKind::Shared)
                && self.initialized(place) && self.graph.capability(place) == Some(Capability::Write)
                && self.graph.is_leaf(Node::Place(place)))
    }

    fn initialized(&self, p: Place) -> bool {
        match p {
            Place::Local(id) => self.owned(id).initialized,
            Place::Field { .. } => self.graph.initialized_fields.contains(&p),
            Place::Deref(id) => self.graph.initialized_referents.contains(&id),
            Place::DerefPath { .. } | Place::DerefField { .. } | Place::DerefFieldPath { .. } => !self.uninitialized_nested_inputs.contains(&p),
        }
    }
    fn set_previous_initialized(&mut self, place: Place, at: ValueSnapshot, initialized: bool) {
        let layout = &self.locals[place.local().index()];
        for (&(other, label), value) in &mut self.previous_initialized {
            if label != at || other.local() != place.local() {
                continue;
            }
            if layout.contains(place, other) {
                *value = initialized;
            }
        }
        let mut child = place;
        while let Some(field) = layout.field(child) {
            let parent = field.parent;
            if !self.previous_initialized.contains_key(&(parent, at)) {
                break;
            }
            let full = layout
                .children(parent)
                .all(|p| self.previous_initialized.get(&(p, at)) == Some(&true));
            self.previous_initialized.insert((parent, at), full);
            child = parent;
        }
    }

    fn set_initialized(&mut self, place: Place, value: bool) {
        let local = place.local();
        if !self.borrowed(place) {
            self.maybe_uninitialized_paths.remove(&local);
        }
        let layout = &self.locals[local.index()];
        let mut work = vec![place];
        while let Some(p) = work.pop() {
            match p {
                Place::Local(id) => self.graph.owned[id.index()].initialized = value,
                Place::Field { .. } => {
                    if value {
                        self.graph.initialized_fields.insert(p);
                    } else {
                        self.graph.initialized_fields.remove(&p);
                    }
                }
                Place::DerefPath { .. } | Place::DerefField { .. } | Place::DerefFieldPath { .. } => {
                    if value { self.uninitialized_nested_inputs.remove(&p); }
                    else { self.uninitialized_nested_inputs.insert(p); }
                }
                Place::Deref(id) => {
                    if value {
                        self.graph.initialized_referents.insert(id);
                    } else {
                        self.graph.initialized_referents.remove(&id);
                    }
                }
            }
            work.extend(layout.children(p));
        }
        let mut p = place;
        while let Some(field) = layout.field(p) {
            p = field.parent;
            let full = layout
                .children(p)
                .all(|f| self.graph.initialized_fields.contains(&f));
            match p {
                Place::Local(id) => self.graph.owned[id.index()].initialized = full,
                Place::Deref(id) => {
                    if full {
                        self.graph.initialized_referents.insert(id);
                    } else {
                        self.graph.initialized_referents.remove(&id);
                    }
                }
                _ if full => {
                    self.graph.initialized_fields.insert(p);
                }
                _ => {
                    self.graph.initialized_fields.remove(&p);
                }
            }
        }
    }

    fn expand_to(
        &mut self,
        place: Place,
        required: Option<Capability>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let layout = &self.locals[place.local().index()];
        let Some(field) = layout.field(place) else {
            return Ok(());
        };
        let base = field.parent;
        if !self.graph.expanded.contains(&base) {
            self.expand_to(base, required, actions)?;
            let capability = self
                .graph
                .capability(base)
                .ok_or_else(|| denied(base, Capability::Exclusive))?;
            if !self.graph.is_leaf(Node::Place(base)) {
                return Err(denied(base, Capability::Exclusive));
            }
            let capability =
                if required == Some(Capability::Read) && capability.permits(Capability::Read) {
                    Capability::Read
                } else {
                    capability
                };
            let fields = layout.expansion_children(base, place);
            self.emit(
                Action::Expand {
                    base,
                    fields,
                    capability,
                },
                actions,
            )?;
        }
        Ok(())
    }

    fn expansion_targets(
        &mut self,
        base: LifetimeProjection,
        children: &[Place],
        guide: Option<(Place, ProjectionLabel)>,
    ) -> Result<Vec<LifetimeProjection>, AnalysisError> {
        let mut targets = Vec::new();
        for &child in children {
            let slots = self.place_projections(child);
            if let Some((selected, at)) = guide && selected == child
                && let Some(uses) = self.capture_uses
                && let Some(regions) = uses.operand_regions(child, at)?
            {
                let Some(parent) = uses.region(base) else {
                    return Err(input::unsupported("closure expansion needs the parent compiler region"));
                };
                // The pointer value still comes from this capture even if the
                // instruction gives it a fresh region. Preserve that origin for
                // initialization queries independently of region-equality edges.
                for slot in slots.iter().filter(|slot| slot.region == base.region) {
                    if !regions.contains(&parent) {
                        let origin = Node::LifetimeProjection(base);
                        let owners = self.resolve_owners_for_referent(origin, Some(slot.referent()))?;
                        let inputs: Option<BTreeSet<_>> = owners.into_iter().map(|owner| match owner {
                            Owner::CallerFieldReferent(field) => Some(field),
                            _ => None,
                        }).collect();
                        if let Some(fields) = inputs.filter(|fields| !fields.is_empty()) {
                            self.repacked_caller_referents.insert(*slot, Some(fields));
                        } else {
                            self.packed_borrows.entry(*slot).or_default().insert(origin);
                        }
                    }
                }
                if let Some(slot) = regions.iter().position(|&r| r == parent) {
                    if slots.len() != regions.len() {
                        return Err(input::unsupported("closure-field use changes the number of lifetime projections"));
                    }
                    targets.push(uses.with_operand_region(slots[slot], self.locals[child.local().index()]
                        .field(child).ok_or_else(|| invalid("missing capture field layout"))?, at)?);
                }
            } else {
                targets.extend(slots.into_iter().filter(|p| p.region == base.region));
            }
        }
        Ok(targets)
    }

    fn expand_owned_with_projections(
        &mut self,
        place: Place,
        required: Capability,
        label: Option<ExpansionLabel>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let id = place.local();
        let mut path = Vec::new();
        let mut guide = place;
        while let Some(field) = self.locals[id.index()].field(guide) {
            if self.graph.expanded.contains(&field.parent) {
                break;
            }
            path.push((field.parent, guide));
            guide = field.parent;
        }
        for (base, guide) in path.into_iter().rev() {
            self.expand_to(guide, Some(required), actions)?;
            let children = self.locals[id.index()].expansion_children(base, guide);
            let at = label.map(|l| match l { ExpansionLabel::Fresh(at) | ExpansionLabel::ReadAt(at) => (guide, at) });
            for current in self.place_projections(base) {
                let to = self.expansion_targets(current, &children, at)?.into_iter().collect::<BTreeSet<_>>();
                if to.is_empty() {
                    continue;
                }
                let source_label = match label {
                    Some(ExpansionLabel::Fresh(stamp)) => Some(stamp),
                    Some(ExpansionLabel::ReadAt(at)) => self.read_expansions.and_then(|index| index.at(base, at)),
                    None => None,
                };
                let from = LifetimeProjection { label: source_label, ..current };
                self.emit(Action::add_edge(Edge::ProjectionExpansion { from, to }), actions)?;
                if matches!(label, Some(ExpansionLabel::Fresh(_))) && from != current {
                    self.emit(Action::label_projection(current, from), actions)?;
                }
            }
        }
        Ok(())
    }

    fn collapse(
        &mut self,
        base: Place,
        required: Capability,
        snapshot: Option<ValueSnapshot>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        if !self.graph.expanded.contains(&base) {
            return Ok(());
        }
        if required == Capability::Read {
            let layout = &self.locals[base.local().index()];
            let blocked: Vec<_> = self.graph.edges.iter().filter_map(|edge| match edge {
                Edge::Borrow { borrowed, borrowed_at: None, .. } => Some(*borrowed),
                Edge::Deref { projection, .. } if projection.base_label.is_none() => Some(projection.place()),
                _ => None,
            }).filter(|p| *p != base && layout.contains(base, *p) && !layout.is_borrowed(*p)).collect();
            if !blocked.is_empty() {
                return self.read_blocked_expansion(base, &blocked, snapshot, actions);
            }
        }
        let fields = self.graph.expanded_children(base, &self.locals[base.local().index()]);
        for &field in &fields {
            self.collapse(field, required, snapshot, actions)?;
            if !self.graph.is_leaf(Node::Place(field)) {
                return Err(denied(field, required));
            }
            if self.graph.capability(field) == Some(Capability::Read) && self.initialized(field) {
                self.set(
                    field,
                    Some(Capability::Exclusive),
                    CapabilityReason::RestoreUnblocked,
                    actions,
                )?;
            }
        }
        let capability = if fields
            .iter()
            .all(|f| self.graph.capability(*f) == Some(Capability::Exclusive))
        {
            Capability::Exclusive
        } else if fields.iter().all(|f| {
            self.graph
                .capability(*f)
                .is_some_and(|c| c.permits(Capability::Write))
        }) {
            Capability::Write
        } else {
            return Err(denied(base, required));
        };
        if !capability.permits(required) {
            return Err(denied(base, required));
        }
        self.repack_owned(base, fields, capability, required, snapshot, actions)
    }

    fn read_blocked_expansion(
        &mut self,
        base: Place,
        blocked: &[Place],
        snapshot: Option<ValueSnapshot>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let layout = &self.locals[base.local().index()];
        let mut expansions: Vec<_> = self.graph.expanded.iter().copied()
            .filter(|&place| layout.contains(base, place)).collect();
        expansions.sort_by_key(|&place| std::cmp::Reverse(layout.field_prefixes(place).count()));
        let (collapsible, retained): (Vec<_>, Vec<_>) = expansions.into_iter().partition(|&place| {
            !blocked.iter().any(|&blocked| place != blocked && layout.contains(place, blocked))
        });
        for place in collapsible {
            self.collapse(place, Capability::Read, snapshot, actions)?;
        }
        for place in retained {
            let mut descendants = self.graph.expanded_children(place, layout);
            let mut next = 0;
            while let Some(&child) = descendants.get(next) {
                match self.graph.capability(child) {
                    Some(Capability::Exclusive) => self.set(child, Some(Capability::Read),
                        CapabilityReason::DowngradeExpansionRead, actions)?,
                    Some(Capability::Read) => {},
                    None if self.graph.expanded.contains(&child) => {},
                    _ => return Err(denied(child, Capability::Read)),
                }
                if self.graph.expanded.contains(&child) {
                    descendants.extend(self.graph.expanded_children(child, layout));
                }
                next += 1;
            }
            self.set(place, Some(Capability::Read), CapabilityReason::DowngradeExpansionRead, actions)?;
        }
        Ok(())
    }

    fn repack_owned(
        &mut self,
        base: Place,
        fields: Vec<Place>,
        capability: Capability,
        obtain: Capability,
        snapshot: Option<ValueSnapshot>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let projections = if obtain == Capability::Exclusive {
            fields.iter().flat_map(|&field| self.place_projections(field)).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        self.emit(
            Action::Collapse {
                base,
                fields,
                capability,
            },
            actions,
        )?;
        if !projections.is_empty() {
            let version = snapshot.ok_or_else(|| input::unsupported("projection repacking requires a statement snapshot"))?;
            for target in self.place_projections(base) {
                for (field_idx, source) in projections.iter().copied().filter(|p| p.region == target.region).enumerate() {
                    self.emit(Action::RepackProjection { source, target, snapshot: version, field_idx }, actions)?;
                }
            }
        }
        Ok(())
    }
    pub fn enter_block(&mut self, block: u::BlockId, loops: &'a loops::Loops) {
        self.enclosing_loops = loops
            .members
            .iter()
            .filter(|(_, members)| members.contains(&block))
            .map(|(head, _)| &loops.requirements[head])
            .collect();
    }

    pub fn enter_edge(&mut self, from: u::BlockId, to: u::BlockId, mir_block: usize, loops: &'a loops::Loops) {
        if let Some(heads) = loops.checkpoint_heads.get(&mir_block) {
            self.enclosing_loops = heads.iter().map(|head| &loops.requirements[head]).collect();
            return;
        }
        self.enclosing_loops = loops.members.iter()
            .filter(|(_, members)| members.contains(&from) && members.contains(&to))
            .map(|(head, _)| &loops.requirements[head])
            .collect();
    }

    fn loop_read_only(&self, place: Place) -> bool {
        let layout = &self.locals[place.local().index()];
        self.enclosing_loops.iter().any(|usages| {
            let mut matches = usages
                .iter()
                .filter(|(p, _)| {
                    p.local() == place.local()
                        && (layout.contains(**p, place) || layout.contains(place, **p))
                })
                .peekable();
            matches.peek().is_some() && matches.all(|(_, read)| *read)
        })
    }

    /// The loop abstraction rebuilds expansion paths to directly blocked,
    /// live-and-initialized places (MIR-PCG AbsExpander::expand_to_places).
    /// For a projected plain value, the deref in this subgraph is stamped
    /// at the loop head. Incoming reference-flow edges retain their own labels.
    pub fn rebuild_loop_derefs(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        blocked: impl Iterator<Item = (usize, Place)>,
        borrowck: &borrowck::BorrowContext<'_>,
    ) {
        let location = Location { block: head, statement_index: 0 };
        let references: BTreeSet<_> = blocked
            .filter(|(_, place)| self.borrowed(*place) && usages.contains_key(place))
            .filter(|(loan, blocked)| {
                !self.settings.polonius
                    || usages.keys().copied().any(|candidate| {
                        candidate.local() != blocked.local() && self.place_projections(candidate).into_iter()
                            .any(|projection| {
                                borrowck.origin_contains_loan(projection, *loan, location) == Some(true)
                            })
                    })
            })
            .map(|(_, place)| place.local())
            .filter(|id| self.references.get(id).is_some_and(|r| r.kind == BorrowKind::Mutable))
            .collect();
        if references.is_empty() {
            return;
        }
        self.graph.relabel_edges(|edge| {
            if let Edge::Deref {
                reference,
                projection,
            } = edge
                && references.contains(reference)
                && projection.base_label.is_none()
            {
                projection.label = Some(ProjectionLabel::Loop { loop_head: head });
            }
        });
    }
    /// Keep the old projection of a mutated non-leaf place when the loop
    /// invariant materializes its new projection during expansion.
    pub fn label_owned_projections_before_loop_join(
        &mut self,
        head: u::BlockId,
        mutations: &BTreeSet<Place>,
    ) {
        // Deref currently shares a storage stamp between its projection and
        // its concrete Place nodes. A loop join changes only the projection.
        let deref_sources: BTreeSet<_> = self.graph.edges.iter().filter_map(|edge| match edge {
            Edge::Deref { projection, .. } => Some(*projection),
            _ => None,
        }).collect();
        let nonleaves: Vec<_> = mutations.iter().copied().filter(|&place| {
            !self.borrowed(place) && (self.graph.expanded.contains(&place)
                || self.graph.capability(place).is_none()
                || !self.graph.is_leaf(Node::Place(place)))
        }).collect();
        let projections: Vec<_> = self.projections().into_iter().filter(|p| {
            p.base_label.is_none() && !deref_sources.contains(p) && nonleaves.iter().any(|&place| {
                self.locals[place.local().index()].contains(place, p.place())
            })
        }).collect();
        self.graph.relabel_edges(|edge| {
            for &from in &projections {
                let to = LifetimeProjection { base_label: Some(ValueSnapshot::BeforeJoin { before_join: head }), ..from };
                edge.rename_projection(from, to);
            }
        });
    }

    pub fn unpack_loop_head(
        &mut self,
        head: u::BlockId,
        usages: &loops::Usages,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let mut places: Vec<_> = usages.iter().collect();
        places.sort_by_key(|(p, read)| (**read, **p));
        let snapshot = ProjectionLabel::Loop { loop_head: head };
        for (&place, &read) in places {
            let required = if read { Capability::Read } else { Capability::Exclusive };
            if self.borrowed(place) {
                if let Place::Deref(local) = place
                    && !read
                    && self.graph.capability(place) == Some(Capability::Read)
                    && !self.through_shared(place)
                    && self.place_owners(place)?.iter().all(|&owner| self.owner_initialized(owner))
                {
                    // Obtaining the whole mutable referent transfers the
                    // descendants' read permissions to the referent.
                    let root = Place::Local(local);
                    if self.graph.capability(root) == Some(Capability::Read)
                        && self.expansion_fields(place).next().is_some()
                    {
                        self.reopen_loop_referent_projections(head, root, place, actions)?;
                    }
                    self.set(place, Some(Capability::Exclusive), CapabilityReason::RestoreUnblocked, actions)?;
                    let layout = &self.locals[local.index()];
                    let descendants: Vec<_> = self.graph.capabilities.iter()
                        .map(|cap| cap.place)
                        .filter(|&child| child != place && layout.contains(place, child))
                        .collect();
                    for child in descendants {
                        self.set(child, None, CapabilityReason::PrepareExclusive, actions)?;
                    }
                    let base = root;
                    if self.graph.capability(base) == Some(Capability::Read) {
                        self.set(base, Some(Capability::ShallowExclusive), CapabilityReason::PrepareExclusive, actions)?;
                        let referent_regions: BTreeSet<_> = self.place_projections(place).iter()
                            .map(|p| p.region).collect();
                        for from in self.place_projections(base) {
                            if referent_regions.contains(&from.region)
                                && self.graph.edges.iter().any(|edge| edge.sources().contains(&Node::LifetimeProjection(from)))
                            {
                                let to = LifetimeProjection { label: Some(snapshot), ..from };
                                self.emit(Action::label_projection(from, to), actions)?;
                            }
                        }
                    }
                    // Rebuild the current dereference at the loop head. The
                    // incoming loan projection still identifies its old value.
                    self.graph.relabel_edges(|edge| {
                        if let Edge::Deref { projection, .. } = edge
                            && projection.referent() == place
                            && projection.base_label.is_none()
                        {
                            projection.label = Some(snapshot);
                        }
                    });
                }
                self.obtain(place, required, snapshot, actions)?;
            } else {
                // An owned prefix is mutable for LoopInvariant's projection-label rule.
                self.expand_owned_with_projections(place, required, Some(ExpansionLabel::Fresh(snapshot)), actions)?;
            }
        }
        for c in self.graph.capabilities.clone() {
            if c.capability == Capability::Exclusive
                && usages.iter().any(|(p, read)| {
                    *read
                        && p.local() == c.place.local()
                        && self.locals[p.local().index()].contains(*p, c.place)
                })
            {
                self.set(
                    c.place,
                    Some(Capability::Read),
                    CapabilityReason::ControlFlowJoin,
                    actions,
                )?;
            }
        }
        Ok(())
    }

    fn reopen_loop_referent_projections(
        &mut self, head: u::BlockId, root: Place, referent: Place, actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let expansions: Vec<_> = self.graph.edges.iter().filter_map(|edge| {
            let Edge::ProjectionExpansion { from, to } = edge else { return None };
            let &child = to.first()?;
            (to.len() == 1 && from.place() == root && from.base_label.is_none() && from.label.is_none()
                && child.place() == referent && child.base_label.is_none() && child.label.is_none())
                .then_some((*from, child))
        }).collect();
        if expansions.is_empty() {
            return Ok(());
        }
        // JoinLoop retires the mutable referent's lifetime projections.
        // Concrete dereference and field-place edges still name current places.
        let layout = &self.locals[root.local().index()];
        let mut retained_referents = Vec::new();
        for edge in &self.graph.edges {
            let Edge::Deref { projection, .. } = *edge else { continue };
            if projection.base_label.is_some() || !layout.contains(referent, projection.place()) {
                continue;
            }
            // A live shared dereference can outlast its old projection
            // expansion. Preserve a proven caller referent for initialization
            // queries until the current pointer value is overwritten.
            let pointee = projection.referent();
            let owners = self.resolve_owners_for_referent(Node::LifetimeProjection(projection), Some(pointee))?;
            let Some(fields) = owners.into_iter().map(|owner| match owner {
                Owner::CallerFieldReferent(field) => Some(field),
                Owner::Caller(place) if self.through_shared(place) => Some(place),
                _ => None,
            }).collect::<Option<BTreeSet<_>>>().filter(|owners| !owners.is_empty()) else {
                return Ok(());
            };
            retained_referents.push((projection, fields));
        }
        for (projection, fields) in retained_referents {
            self.repacked_caller_referents.insert(projection, Some(fields));
        }
        let old: Vec<_> = self.projections().into_iter().filter(|p| {
            p.base_label.is_none() && layout.contains(referent, p.place())
        }).collect();
        self.graph.relabel_edges(|edge| {
            if matches!(edge, Edge::Deref { .. }) { return; }
            for &from in &old {
                edge.rename_projection(from, LifetimeProjection {
                    base_label: Some(ValueSnapshot::BeforeJoin { before_join: head }), ..from
                });
            }
        });
        let label = ProjectionLabel::Loop { loop_head: head };
        for (from, child) in expansions {
            self.expand_borrowed_projections(from, &[child], Some(label), actions)?;
        }
        Ok(())
    }

    /// MIR-PCG visits allocated locals in declaration order and finishes each
    /// local before visiting the next. Candidate leaves are frozen per round.
    fn collapse_owned_leaves(
        &mut self,
        snapshot: ValueSnapshot,
        borrowck: &borrowck::BorrowContext<'_>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        if self.graph.expanded.is_empty() {
            return Ok(());
        }
        let mut by_local = BTreeMap::<_, Vec<Place>>::new();
        for &place in &self.graph.expanded {
            by_local.entry(place.local()).or_default().push(place);
        }
        let mut locals: Vec<_> = by_local.into_iter().collect();
        locals.sort_by_key(|(local, _)| {
            (borrowck.unique_mir_local(*local).unwrap_or(u32::MAX), *local)
        });
        for (local, bases) in locals {
            let layout = &self.locals[local.index()];
            loop {
                let mut candidates = Vec::new();
                for &base in &bases {
                    if !self.graph.expanded.contains(&base) || self.enclosing_loops.iter().any(|uses| {
                        uses.keys().any(|p| p.local() == local && *p != base && layout.contains(base, *p))
                    }) {
                        continue;
                    }
                    let fields = self.graph.expanded_children(base, layout);
                    let Some(capability) = fields.first().and_then(|p| self.graph.capability(*p)) else {
                        continue;
                    };
                    if fields.iter().all(|p| {
                        !self.graph.expanded.contains(p)
                            && self.graph.capability(*p) == Some(capability)
                            && self.graph.is_leaf(Node::Place(*p))
                            && !self.graph.edges.iter().any(|e| e.targets().contains(&Node::Place(*p)))
                    }) {
                        candidates.push((base, fields, capability));
                    }
                }
                if candidates.is_empty() {
                    break;
                }
                for (base, fields, capability) in candidates {
                    self.repack_owned(base, fields, capability, capability, Some(snapshot), actions)?;
                    if matches!(base, Place::Local(_)) && capability == Capability::Read && !self.loop_read_only(base) {
                        self.set(base, Some(Capability::Exclusive), CapabilityReason::RestoreAfterOwnedCollapse, actions)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn label_local_for_write(
        &mut self,
        id: LocalId,
        snapshot: Snapshot,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let place = Place::Local(id);
        let version = ValueSnapshot::Before(snapshot);
        let before_label = actions.len();
        if self.graph.edges.iter().any(|edge| edge.sources().into_iter().chain(edge.targets())
            .any(|node| node.names_current_local(id)))
            || self.operand_projections.values().any(|p| p.reference == id && p.base_label.is_none())
            || self.packed_constants.keys().any(|&(local, _, at)| local == id && at.is_none()) {
            let preserve_source = self.graph.edges.iter().any(|e|
                matches!(e, Edge::BorrowFlow { from, operand: OperandKind::Future(FutureEdgeKind::FromExpansion), .. }
                    if from.place() == place && from.base_label.is_none()));
            self.emit(if preserve_source { Action::LabelPlaceForWrite { place, snapshot: version } }
                else { Action::LabelPlace { place, snapshot: version } }, actions)?;
        } else if self.packed_borrows.iter().any(|(target, sources)| {
            target.reference == id && target.base_label.is_none()
                || sources.iter().any(|source| matches!(source, Node::Place(p) if p.local() == id))
        }) {
            // Retire the stored provenance without adding an action to the
            // visible graph when no edge still mentions this generation.
            self.label_place(place, version, true, false);
        }
        if actions.len() == before_label {
            self.update_pack_order(TableMutation::Relabel);
        }
        if self.references.contains_key(&id) {
            self.set(
                Place::Deref(id),
                None,
                CapabilityReason::LabelOldValue,
                actions,
            )?;
        }
        Ok(())
    }
    fn restore_place(
        &mut self,
        p: Place,
        reason: CapabilityReason,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        // A restoration to E may itself clear the placeholder. Keep the following
        // explicit unlabel in the action trace when the slot was present on entry.
        let before_restore = self.projections();
        // An existing R is retained even when its old source has already
        // retired during this pack. Only consult initialization for a restore.
        if self.owned(p.local()).allocated
            && self.graph.is_leaf(Node::Place(p))
            && self.graph.capability(p) != Some(Capability::Read)
        {
            let initialized = if self.borrowed(p) {
                self.place_owners(p)?
                    .iter()
                    .all(|p| self.owner_initialized(*p))
            } else {
                self.initialized(p)
            };
            let cap = if self.loop_read_only(p)
                || self.through_shared(p)
            {
                Capability::Read
            } else if initialized {
                Capability::Exclusive
            } else {
                Capability::Write
            };
            self.set(p, Some(cap), reason, actions)?;
        }
        if self.owned(p.local()).allocated && self.graph.is_leaf(Node::Place(p)) {
            self.clear_restored_projections(p, &before_restore, actions)?;
        }
        Ok(())
    }

    // restore_place visits every lifetime slot after restoring the capability. Even an
    // unlabel that matches no edge drains and rebuilds MIR-PCG's hash table.
    fn clear_restored_projections(
        &mut self, place: Place, previously_present: &BTreeSet<LifetimeProjection>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let projections = self.projections();
        for current in self.place_projections(place) {
            let future = LifetimeProjection { label: Some(ProjectionLabel::Future), ..current };
            if projections.contains(&future) || previously_present.contains(&future) {
                self.emit(Action::label_projection(future, current), actions)?;
            } else {
                self.update_pack_order(TableMutation::Relabel);
            }
        }
        Ok(())
    }

    /// A ready outgoing Future into an inner region of the pointer can be
    /// retired before an adjacent field fold renames its source. Neither the
    /// outer pointer nor the ownership check for the fold may depend on it.
    fn ready_future_before_field_fold(&self, fold: &Edge, next: &Edge) -> bool {
        let Edge::BorrowExpansion { base: place @ Place::Deref(local), at: None, .. } = *fold else {
            return false;
        };
        let Edge::BorrowFlow { from, to, operand: OperandKind::Future(FutureEdgeKind::FromExpansion) } = *next else {
            return false;
        };
        if to.reference != local || to.base != ProjectionBase::Local || to.base_label.is_some()
            || to.label != Some(ProjectionLabel::Future)
            || from != (LifetimeProjection { base: ProjectionBase::Deref, ..to })
            || !self.references.get(&local).is_some_and(|reference| reference.region != to.region)
            || !self.graph.edges.contains(next) || !self.graph.is_leaf(Node::LifetimeProjection(to))
            || self.graph.capability(place).is_some() || self.graph.condition(fold) != self.graph.condition(next)
        {
            return false;
        }

        // Check the same post-fold lookup with and without the lifetime leaf.
        // This probe does not change the active graph or its packing table.
        let mut probe = self.clone();
        probe.pack_order = None;
        let mut unobserved = Vec::new();
        if probe.emit(Action::RemoveEdge { edge: fold.clone() }, &mut unobserved).is_err() {
            return false;
        }
        let Ok(owners) = probe.place_owners(place) else { return false; };
        probe.emit(Action::RemoveEdge { edge: next.clone() }, &mut unobserved).is_ok()
            && probe.place_owners(place).is_ok_and(|remaining| remaining == owners)
    }

    /// pack_old_and_dead_borrow_leaves: repeatedly remove eligible LEAF edges.
    /// A dead local alone is not enough if another reference depends on it.
    fn pack(
        &mut self,
        live: &BTreeSet<LocalId>,
        actions: &mut Vec<AppliedAction>,
        borrowck: &borrowck::BorrowContext<'_>,
        location: Location,
        erased_origin: Option<(usize, usize)>,
        loans_before: &[usize],
        queries: &mut Vec<BorrowckQuery>,
    ) -> Result<(), AnalysisError> {
        for edge in &self.graph.edges {
            if let Edge::Borrow {
                location: creation, ..
            } = edge
                && let Some(loan) = borrowck.loan(*creation)
            {
                let loan = loan.id;
                let result = loans_before.contains(&loan);
                queries.push(BorrowckQuery::LoanInScope {
                    loan,
                    location,
                    result,
                });
            }
        }
        let mut read_leaves: Vec<_> = self
            .graph
            .capabilities
            .iter()
            .filter_map(|c| match c.place {
                Place::Local(_) | Place::Field { .. }
                    if c.capability == Capability::Read
                        && (!self.borrowed(c.place)
                            || !self.through_shared(c.place))
                        // MIR's owned_places excludes loop abstractions and raw
                        // dereferences: the owned pointer slot can regain E.
                        && self.graph.edges.iter().all(|edge| {
                            matches!(edge, Edge::LocalLoopAbstraction { .. } | Edge::RawDeref { .. })
                                || !edge.sources().contains(&Node::Place(c.place))
                        })
                        && !self.graph.expanded.contains(&c.place)
                        && self.locals[c.place.local().index()]
                            .field(c.place)
                            .is_none_or(|f| self.graph.capability(f.parent).is_none()) =>
                {
                    (!self.loop_read_only(c.place)
                        && (erased_origin.is_some() || !borrowck.restore_at_later_exit_death(location, c.place)))
                        .then_some(c.place)
                }
                _ => None,
            })
            .collect();
        // Initial argument flows contain only lifetime nodes, so they do
        // not add or block any of the owned places in MIR's leaf traversal.
        if read_leaves.len() > 1
            && let Some(origin) = erased_origin.or(borrowck.point(location).mir_origin)
        {
            if self.graph.expanded.is_empty() && self.graph.edges.iter().all(|edge| matches!(edge, Edge::InitialBorrowFlow { .. })) {
                let _ = borrowck.order_whole_local_restorations(origin, &self.graph.owned, &mut read_leaves);
            } else {
                let _ = call_order::order_leaf_restorations(self, borrowck, origin, &mut read_leaves);
            }
        }
        for p in read_leaves {
            let initialized = if self.borrowed(p) {
                self.place_owners(p)?
                    .into_iter()
                    .all(|o| self.owner_initialized(o))
            } else {
                self.initialized(p)
            };
            if !initialized {
                continue;
            }
            self.set(
                p,
                Some(Capability::Exclusive),
                CapabilityReason::RestoreUnblocked,
                actions,
            )?;
        }
        let rebuilt_order = self.next_pack_initial_order.take().filter(|order| {
            (erased_origin.is_some() || borrowck.point(location).mir_origin.is_some())
                && order.len() == self.graph.edges.len()
                && order.iter().all(|edge| self.graph.edges.contains(edge))
        });
        let mut retiring_dereferences = BTreeSet::new();
        loop {
            // Freeze the leaves for this round. A parent exposed by a removal
            // becomes eligible only after all leaves of the current round.
            let mut derefs = BTreeMap::<_, Vec<_>>::new();
            let mut others = Vec::new();
            for edge in self
                .graph
                .edges
                .iter()
                .filter(|edge| {
                    self.packable_leaf(edge, live, borrowck, location, erased_origin)
                })
            {
                match edge {
                    Edge::Deref {
                        projection, ..
                    } => {
                        derefs
                            .entry((projection.place(), projection.base_label))
                            .or_default()
                            .push(*projection);
                    }
                    _ => others.push(edge.clone()),
                }
            }
            if derefs.is_empty() && others.is_empty() {
                break;
            }
            if location.block.index() == 0 && location.statement_index == 0
                && erased_origin.is_none() && derefs.is_empty()
                && borrowck.point(location).erased_local_reads.is_empty() {
                call_order::order_initial_leaves(&self.graph.edges, &mut others, |projection| {
                    let (argument, slot) = if let Some(arg) = borrowck.closure_entry_argument(projection) {
                        let region = borrowck.compiler_region(projection)?;
                        let slots = self.local_projections(arg);
                        let mut matches = slots.iter().enumerate()
                            .filter(|&(_, &p)| borrowck.compiler_region(p) == Some(region));
                        let (slot, _) = matches.next()?;
                        if matches.next().is_some() { return None; }
                        (arg, slot)
                    } else {
                        let slot = self.local_projections(projection.reference).iter().position(|p| *p == projection)?;
                        (projection.reference, slot)
                    };
                    let local = borrowck.unique_mir_local(argument)?;
                    Some((local, slot))
                });
            }
            let frozen_order = self.pack_order.as_ref().and_then(|order| order.frozen_order(&self.graph, &others));
            // pack.rs fills each conditioned dereference set before any of
            // this round's removals can change the guards on a later group.
            for members in derefs.values_mut() {
                call_order::packing::order_deref_members(self, borrowck, members);
            }
            let deref_leaves = || {
                let order = self.pack_order.as_ref()?;
                let leaves: Vec<_> = self.graph.edges.iter().filter(|edge| {
                    matches!(edge, Edge::Deref { .. })
                        && self.packable_leaf(edge, live, borrowck, location, erased_origin)
                }).cloned().collect();
                order.frozen_order(&self.graph, &leaves)?.into_exact()
            };
            for ((base, version), projections) in call_order::deref_groups(derefs, self.locals, borrowck, deref_leaves) {
                let reference = base.local();
                let place = projections[0].referent();
                for projection in projections {
                    let edge = Edge::Deref {
                        reference,
                        projection,
                    };
                    self.emit(Action::RemoveEdge { edge }, actions)?;
                    if version.is_none() && self.place_projections(place).is_empty() {
                        if projection.label.is_some() {
                            self.emit(
                                Action::label_projection(projection, LifetimeProjection { label: None, ..projection }),
                                actions,
                            )?;
                        } else {
                            // remove_deref_edges_to also unlabels a current, unlabelled source.
                            self.update_pack_order(TableMutation::Relabel);
                        }
                    }
                }
                if version.is_none() {
                    if self.projections().iter().any(|p| p.place() == place && p.base_label.is_none()) {
                        let phase = EvalStmtPhase::PreOperands;
                        let snapshot = match erased_origin {
                            Some(erased_mir_origin) => ValueSnapshot::BeforeErasedMirPoint { erased_mir_origin, phase },
                            None => ValueSnapshot::Before(Snapshot { location, phase }),
                        };
                        self.emit(Action::LabelPlace { place, snapshot }, actions)?;
                    } else {
                        // The reference labels the current pointee even when no edge mentions it.
                        self.update_pack_order(TableMutation::Relabel);
                    }
                    // A nested mutable pointer may outlive its origin edge by
                    // one round of packing. Its shallow capability witnesses
                    // the pointer value until the enclosing dereference is
                    // packed. This restoration is local to this pack.
                    let node = Node::Place(base);
                    let retiring = self.borrowed(base)
                        && self.owned(reference).allocated
                        && self.graph.capability(base) == Some(Capability::ShallowExclusive)
                        && !self.loop_read_only(base) && !self.through_shared(base)
                        && self.local_projections(reference).iter().all(|p|
                            Self::projection_dead(*p, live, borrowck, location, erased_origin))
                        && {
                            let mut incident = self.graph.edges.iter().filter(|edge|
                                edge.sources().contains(&node) || edge.targets().contains(&node));
                            matches!(incident.next(), Some(parent @ Edge::Deref { projection, .. })
                                if projection.base_label.is_none() && projection.referent() == base
                                    && self.graph.condition(parent).is_none()
                                    && Self::projection_dead(*projection, live, borrowck, location, erased_origin))
                                && incident.next().is_none()
                        }
                        && self.resolve_owners(node)?.is_empty();
                    if retiring {
                        let before_restore = self.projections();
                        self.set(base, Some(Capability::Exclusive), CapabilityReason::CollapseDeref, actions)?;
                        retiring_dereferences.insert(base);
                        self.clear_restored_projections(base, &before_restore, actions)?;
                    } else {
                        self.restore_place(base, CapabilityReason::CollapseDeref, actions)?;
                    }
                }
            }
            if let [Edge::LocalLoopAbstraction { head, borrowed: Place::Local(a), to, .. },
                    Edge::LocalLoopAbstraction { head: other_head, borrowed: Place::Local(b), to: other_to, .. }] = others.as_slice() {
                let Some((loop_head, moved, order)) = self.loop_move_order else {
                    return Err(input::unsupported("two loop leaves require a verified historical table order"));
                };
                if *head != loop_head || other_head != head || to != other_to || to.label.is_some()
                    || to.base_label != Some(ValueSnapshot::Before(Snapshot { location: moved, phase: EvalStmtPhase::PostOperands }))
                    || !order.contains(a) || !order.contains(b) || self.graph.edges.len() != 2
                {
                    return Err(input::unsupported("two loop leaves have an unverified hash-table history"));
                }
                if *a != order[0] { others.swap(0,1); }
            }
            if let Some(order) = &rebuilt_order
                && others.len() > 1 && others.iter().all(|edge| order.contains(edge))
            {
                others.sort_by_key(|edge| order.iter().position(|candidate| candidate == edge));
            }
            if let Some(order) = &self.raw_compiler_order {
                order.order_packing(&self.graph, &mut others);
            }
            let locally_tracked_order = !self.settings.polonius && frozen_order.is_none() && rebuilt_order.is_none()
                && self.pack_order.as_ref().is_some_and(|order| order.source_point);
            if let Some(order) = frozen_order {
                order.apply(&mut others);
            } else if rebuilt_order.is_none() {
                call_order::packing::retire_ready_future_before_collapse(&mut others);
            }
            let mut pending = others.into_iter().peekable();
            while let Some(edge) = pending.next() {
                // Unlabelling a dereference may already have rewritten this
                // edge. The next round examines its current identity.
                if !self.graph.edges.contains(&edge) {
                    continue;
                }
                // Both operations were selected in this frozen round. Use
                // the fallback only on a tracked MIR segment without a
                // recovered order. Loop joins can lack that tracking.
                if locally_tracked_order && pending.peek().is_some_and(|next| self.ready_future_before_field_fold(&edge, next)) {
                    let next = pending.next().expect("matched the next ready leaf");
                    self.emit(Action::RemoveEdge { edge: next }, actions)?;
                }
                self.emit(Action::RemoveEdge { edge: edge.clone() }, actions)?;
                match edge {
                    Edge::BorrowExpansion { base, fields, at } => {
                        if at.is_none() {
                            let phase = EvalStmtPhase::PreOperands;
                            let snapshot = match erased_origin {
                                Some(erased_mir_origin) => ProjectionLabel::BeforeErasedMirPoint { erased_mir_origin, phase },
                                None => ProjectionLabel::Before(Snapshot { location, phase }),
                            };
                            self.finish_borrowed_expansion(base, &fields, snapshot, actions)?;
                        }
                    }
                    Edge::Borrow {
                        borrowed: owner,
                        borrowed_at,
                        assigned,
                        ..
                    } => {
                        if borrowed_at.is_none() {
                            self.restore_place(owner, CapabilityReason::RestoreUnblocked, actions)?;
                        }
                        if assigned.base_label.is_none()
                            && Self::projection_dead(assigned, live, borrowck, location, erased_origin)
                            && self
                                .graph
                                .capability(Place::Local(assigned.reference))
                                .is_some()
                        {
                            self.set(
                                Place::Local(assigned.reference),
                                Some(Capability::Write),
                                CapabilityReason::DeadReference,
                                actions,
                            )?;
                        }
                    }
                    Edge::LocalLoopAbstraction { borrowed, borrowed_at, .. } => {
                        if borrowed_at.is_none() { self.restore_place(borrowed, CapabilityReason::RestoreUnblocked, actions)?; }
                    }
                    Edge::ProjectionExpansion { .. } | Edge::BorrowFlow { .. } | Edge::ConstantFlow { .. } | Edge::StringFlow { .. }
                    | Edge::LoopAbstraction { .. } | Edge::ProjectionLoopAbstraction { .. } | Edge::InitialBorrowFlow { .. }
                    | Edge::CallAbstraction { .. } | Edge::Delegation { .. } => {}
                    Edge::RawDeref { pointer, pointer_at: None, .. } => {
                        self.restore_place(pointer.pointer(), CapabilityReason::RestoreUnblocked, actions)?;
                    }
                    Edge::RawDeref { .. } => {}
                    Edge::Deref { .. } => unreachable!("deref leaves were grouped by their target"),
                }
            }
        }
        if retiring_dereferences.into_iter().any(|p| self.graph.capability(p).is_some()) {
            return Err(invalid("a retired dereference retained a capability after packing"));
        }
        Ok(())
    }

    fn packable_leaf(
        &self,
        edge: &Edge,
        live: &BTreeSet<LocalId>,
        borrowck: &borrowck::BorrowContext<'_>,
        location: Location,
        erased_origin: Option<(usize, usize)>,
    ) -> bool {
        // MIR-PCG kills old/dead leaf nodes using place liveness.
        // A rustc in-scope loan can outlive the PCG edge for this value.
        if !edge.targets().iter().all(|&n| self.graph.is_leaf(n)) {
            return false;
        }
        if let Edge::Delegation { pointer, .. } = edge {
            return !live.contains(pointer);
        }
        if let Edge::RawDeref { pointer, pointee_at, .. } = edge {
            let root = pointer.pointer().local();
            return pointee_at.is_some() || (!live.contains(&root)
                && !matches!(pointer, RawPointerPlace::Local(id) if self.graph.edges.iter().any(|other|
                    matches!(other, Edge::Delegation { pointer: delegated, .. } if delegated == id))));
        }
        if let Edge::BorrowExpansion { base, fields, at } = edge {
            let dead = if self.settings.polonius {
                fields.iter().all(|&field| {
                    self.place_projections(field).into_iter().all(|projection| {
                        borrowck.projection_is_live(projection, location, erased_origin, false)
                            == Some(false)
                    })
                })
            } else {
                !live.contains(&base.local())
            };
            return at.is_some()
                || dead
                || (self.settings.pack_strategy == PackStrategy::Eager && self.can_pack_fields(fields));
        }
        edge.targets().into_iter().all(|n| match n {
            Node::Place(p) if p.deref_parent().is_some() => true,
            Node::PreviousPlace { .. } => true,
            Node::LifetimeProjection(p) => {
                borrowck.projection_base_is_old(p, location, erased_origin)
                    || Self::projection_dead(p, live, borrowck, location, erased_origin)
            }
            _ => false,
        })
    }
    fn projection_dead(
        projection: LifetimeProjection,
        live: &BTreeSet<LocalId>,
        borrowck: &borrowck::BorrowContext<'_>,
        location: Location,
        erased_origin: Option<(usize, usize)>,
    ) -> bool {
        borrowck
            .projection_is_live(projection, location, erased_origin, false)
            .map_or_else(
                || projection.reference != LocalId::ZERO && !live.contains(&projection.reference),
                |is_live| !is_live,
            )
    }

    fn can_pack_fields(&self, fields: &[Place]) -> bool {
        fields.first().is_some_and(|first| {
            let cap = self.graph.capability(*first);
            cap != Some(Capability::Write) && fields.iter().all(|&p| self.graph.capability(p) == cap)
        })
    }

    /// Removing an expansion restores the base first. Projections of fields
    /// exposed for mutation retain the generation just before the collapse.
    fn finish_borrowed_expansion(
        &mut self, base: Place, fields: &[Place], snapshot: ProjectionLabel,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let was_mutable = matches!(self.graph.capability(base), None | Some(Capability::Write));
        self.restore_place(base, CapabilityReason::RestoreUnblocked, actions)?;
        if was_mutable {
            for &field in fields {
                for rp in self.place_projections(field) {
                    if self.projections().contains(&rp) {
                        self.emit(Action::label_projection(rp, LifetimeProjection { label: Some(snapshot), ..rp }), actions)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn pack_for_obtain(&mut self, place: Place, snapshot: ProjectionLabel, actions: &mut Vec<AppliedAction>) -> Result<(), AnalysisError> {
        let layout = &self.locals[place.local().index()];
        loop {
            let leaves: Vec<_> = self.graph.edges.iter().filter_map(|edge| {
                let Edge::BorrowExpansion { base, fields, at: None } = edge else { return None };
                (layout.contains(place, *base) && self.can_pack_fields(fields)
                    && fields.iter().all(|&p| self.graph.is_leaf(Node::Place(p))))
                    .then(|| (*base, edge.clone()))
            }).collect();
            if leaves.is_empty() {
                return Ok(());
            }
            for (base, edge) in leaves {
                self.emit(Action::RemoveEdge { edge: edge.clone() }, actions)?;
                let Edge::BorrowExpansion { fields, .. } = edge else { unreachable!() };
                self.finish_borrowed_expansion(base, &fields, snapshot, actions)?;
            }
        }
    }

    fn expansion_fields(&self, p: Place) -> impl Iterator<Item = Place> + '_ {
        self.graph.edges.iter().filter_map(move |edge| match edge {
            Edge::BorrowExpansion {
                base,
                fields,
                at: None,
            } if *base == p => Some(fields.as_slice()),
            _ => None,
        }).flatten().copied()
    }
    fn readable(&self, place: Place) -> bool {
        self.graph
            .capability(place)
            .is_some_and(|c| c.permits(Capability::Read) ||
                c == Capability::ShallowExclusive && self.raw_pointer_slot(place))
            || {
                let mut fields = self.expansion_fields(place).peekable();
                fields.peek().is_some() && fields.all(|f| self.readable(f))
            }
    }

    fn raw_pointer_slot(&self, place: Place) -> bool {
        self.raw_pointee(place.deref_child())
    }

    fn raw_pointee(&self, place: Place) -> bool {
        matches!(place, Place::Deref(id) if self.raw_pointer_kinds.contains_key(&id))
            || self.raw_deref_fields.contains_key(&place)
    }

    fn reference_kind_at(&self, place: Place) -> Option<BorrowKind> {
        match place {
            Place::Local(id) => self.references.get(&id).map(|r| r.kind),
            _ => self.deref_types.get(&place.deref_child()).map(|ty| ty.dereferenced_kind)
                .or_else(|| self.deref_types.get(&place)?.pointer.map(|(_, kind)| kind)),
        }
    }

    /// MIR-PCG removes read permission from consecutive readable prefixes. An
    /// already expanded region can change through its children, so preserve
    /// its previous generation before exposing the exclusive subplace.
    fn remove_read_upwards(
        &mut self, start: Place, snapshot: ProjectionLabel, reason: CapabilityReason,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let layout = &self.locals[start.local().index()];
        let regions = self.place_projections(start);
        let mut previous = None;
        let mut current = Some(start);
        while let Some(place) = current {
            if self.graph.capability(place) != Some(Capability::Read) {
                break;
            }
            let pointer = self.reference_kind_at(place);
            let retained = (pointer == Some(BorrowKind::Mutable)).then_some(Capability::ShallowExclusive);
            self.set(place, retained, reason, actions)?;
            let mut leaves: Vec<_> = self.graph.capabilities.iter().filter_map(|cap| {
                let child = cap.place;
                (Some(child) != previous && cap.capability == Capability::Read
                    && layout.contains(place, child) && !self.through_shared(child)
                    && self.graph.is_leaf(Node::Place(child))
                    && self.graph.edges.iter().any(|e| e.targets().contains(&Node::Place(child))))
                    .then_some(child)
            }).collect();
            if let Some(order) = &self.raw_compiler_order {
                let _ = order.order_restorations(self.locals, &self.graph, &mut leaves);
            }
            for leaf in leaves {
                self.set(leaf, Some(Capability::Exclusive), if reason == CapabilityReason::TwoPhaseActivation {
                    reason
                } else { CapabilityReason::RestoreUnblocked }, actions)?;
            }
            let projections = self.place_projections(place);
            let dereferenced = pointer.map(|_| self.place_projections(place.deref_child()));
            for region in &regions {
                let Some(&rp) = projections.iter().find(|p| p.region == region.region) else { continue };
                if dereferenced.as_ref().is_some_and(|children| !children.iter().any(|p| p.region == rp.region))
                    || self.graph.is_leaf(Node::LifetimeProjection(rp))
                {
                    continue;
                }
                let expanded: BTreeSet<_> = self.graph.edges.iter().filter_map(|edge| match edge {
                    Edge::ProjectionExpansion { from, to } if *from == rp => Some(to),
                    _ => None,
                }).flatten().filter(|p| p.base_label.is_none()).copied().collect();
                let labelled = LifetimeProjection { label: Some(snapshot), ..rp };
                self.emit(Action::label_projection(rp, labelled), actions)?;
                if self.borrowed(place) {
                    let future = LifetimeProjection { label: Some(ProjectionLabel::Future), ..rp };
                    self.emit(Action::add_edge(Edge::BorrowFlow {
                        from: labelled, to: future, operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf),
                    }), actions)?;
                    for child in expanded {
                        let from = if child.label.is_some() {
                            LifetimeProjection { label: Some(ProjectionLabel::Future), ..child }
                        } else { child };
                        self.emit(Action::add_edge(Edge::BorrowFlow {
                            from, to: future, operand: OperandKind::Future(FutureEdgeKind::FromExpansion),
                        }), actions)?;
                    }
                }
            }
            previous = Some(place);
            current = place.deref_parent().or_else(|| layout.field(place).map(|f| f.parent));
        }
        Ok(())
    }

    fn upgrade_borrowed_leaf(
        &mut self, place: Place, snapshot: ProjectionLabel, actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        if self.through_shared(place)
            || !self.graph.is_leaf(Node::Place(place))
            || !self.place_owners(place)?.into_iter().all(|o| self.owner_initialized(o))
        {
            return Err(denied(place, Capability::Exclusive));
        }
        self.set(place, Some(Capability::Exclusive), CapabilityReason::RestoreUnblocked, actions)?;
        let layout = &self.locals[place.local().index()];
        let descendants: Vec<_> = self.graph.capabilities.iter().map(|entry| entry.place)
            .filter(|&child| child != place && layout.contains(place, child)).collect();
        for child in descendants {
            self.set(child, None, CapabilityReason::PrepareExclusive, actions)?;
        }
        if let Some(parent) = place.deref_parent().or_else(|| layout.field(place).map(|f| f.parent)) {
            self.remove_read_upwards(parent, snapshot, CapabilityReason::PrepareExclusive, actions)?;
        }
        Ok(())
    }
    fn obtain(
        &mut self,
        place: Place,
        required: Capability,
        snapshot: impl Into<ProjectionLabel> + Copy,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        self.obtain_with_mode(place, required, snapshot.into(), ObtainMode::Access, actions)
    }

    fn expand_borrowed_projections(
        &mut self,
        current: LifetimeProjection,
        children: &[LifetimeProjection],
        label: Option<ProjectionLabel>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let source = LifetimeProjection { label, ..current };
        self.emit(Action::add_edge(Edge::ProjectionExpansion {
            from: source, to: children.iter().copied().collect(),
        }), actions)?;
        if label.is_some() {
            self.emit(Action::label_projection(current, source), actions)?;
            // A loop labels the owned pointer slot even when it holds a
            // shared reference. Expanding that slot creates no future node.
            if matches!(label, Some(ProjectionLabel::Loop { .. }))
                && !self.borrowed(current.place())
                && self.dereferenced_kind(current.referent()) != BorrowKind::Mutable
            {
                return Ok(());
            }
            let future = LifetimeProjection { label: Some(ProjectionLabel::Future), ..current };
            for (from, kind) in std::iter::once((source, FutureEdgeKind::ToFutureSelf))
                .chain(children.iter().copied().map(|p| (p, FutureEdgeKind::FromExpansion))) {
                self.emit(Action::add_edge(Edge::BorrowFlow {
                    from, to: future, operand: OperandKind::Future(kind),
                }), actions)?;
            }
            self.redirect_future_edges(source, future, actions)?;
        }
        Ok(())
    }

    fn dereferenced_kind(&self, referent: Place) -> BorrowKind {
        if let Some(ty) = self.deref_types.get(&referent) {
            return ty.dereferenced_kind;
        }
        if let Place::Deref(id) = referent {
            return self.references[&id].kind;
        }
        BorrowKind::Shared
    }

    fn expand_borrowed_region_children(
        &mut self,
        base: Place,
        children: &[Place],
        guide: Option<(Place, ProjectionLabel)>,
        label: Option<ProjectionLabel>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        for current in self.place_projections(base) {
            let children = self.expansion_targets(current, children, guide)?;
            if !children.is_empty() {
                self.expand_borrowed_projections(current, &children, label, actions)?;
            }
        }
        Ok(())
    }

    fn obtain_with_mode(
        &mut self, place: Place, required: Capability, snapshot: ProjectionLabel,
        mode: ObtainMode, actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        if self.settings.pack_strategy == PackStrategy::Lazy
            && !self.graph.capability(place).is_some_and(|cap| cap.permits(required))
        {
            self.pack_for_obtain(place, snapshot, actions)?;
            if self.borrowed(place) && self.graph.capability(place) == Some(Capability::Read)
                && required != Capability::Read
            {
                self.upgrade_borrowed_leaf(place, snapshot, actions)?;
            }
        }
        if required == Capability::Write && !matches!(place, Place::Local(_)) {
            if let ProjectionLabel::Before(point) = snapshot {
                let already_labelled = actions.iter().rev().take_while(|step| !matches!(step.action, Action::Require { .. }))
                    .any(|step| matches!(step.action, Action::LabelPlaceForWrite { place: labelled, snapshot: when }
                        if labelled == place && when == ValueSnapshot::Before(point)));
                if !already_labelled {
                    self.update_pack_order(TableMutation::Relabel);
                }
            }
            self.clear_write_expansion_labels(place, actions)?;
        }
        if self.borrowed(place)
            && let Some(field) = self.locals[place.local().index()].field(place)
        {
            let base = field.parent;
            if required == Capability::Read && self.raw_pointee(base)
                && self.expansion_fields(base).any(|child| child == place)
            {
                // MIR's raw dereference refreshes the prefix even when the
                // requested field is already present in the expansion.
                self.obtain_with_mode(base, required, snapshot, mode, actions)?;
            }
            if !self
                .graph
                .capability(place)
                .is_some_and(|c| c.permits(required))
            {
                let layout = &self.locals[base.local().index()];
                // A readable slice can retain an indexed expansion while it
                // expands to a second index or subslice. These expansions do
                // not transfer exclusive capability away from the slice.
                let read_index = required == Capability::Read && field.projection.is_index()
                    && self.graph.capability(base).is_some_and(|c| c.permits(Capability::Read));
                let expansion = self.expansion_fields(base).any(|child| {
                    !read_index || child == place || !layout.field(child).is_some_and(|f| f.projection.is_index())
                });
                if expansion
                    && required != Capability::Read
                    && self.graph.capability(place) == Some(Capability::Read)
                {
                    self.upgrade_borrowed_leaf(place, snapshot, actions)?;
                }
                if !expansion {
                    let cap = if required == Capability::Read {
                        Capability::Read
                    } else {
                        Capability::Exclusive
                    };
                    self.obtain_with_mode(base, cap, snapshot, mode, actions)?;
                    let fields = self.locals[base.local().index()].expansion_children(base, place);
                    self.graph
                        .set_capability(base, (cap == Capability::Read).then_some(cap));
                    for &child in &fields {
                        self.graph.set_capability(child, Some(cap));
                    }
                    self.emit(
                        Action::add_edge(Edge::BorrowExpansion {
                            base,
                            fields: fields.clone(),
                            at: None,
                        }),
                        actions,
                    )?;
                    let label = if matches!(snapshot, ProjectionLabel::Loop { .. }) {
                        !self.through_shared(base)
                    } else {
                        cap != Capability::Read || mode == ObtainMode::Reservation
                    };
                    self.expand_borrowed_region_children(base, &fields, Some((place, snapshot)), label.then_some(snapshot), actions)?;
                }
            }
            return self.emit(
                Action::Require {
                    place,
                    capability: required,
                },
                actions,
            );
        }
        if let Some(base) = place.deref_parent() {
            let id = place.local();
            if self.raw_pointee(place) {
                let pointer = RawPointerPlace::from_pointee(place).unwrap();
                return self.obtain_raw_deref(pointer, required, snapshot, mode, actions);
            }
            let pointer_kind = self.deref_types.get(&place).map_or_else(
                || if matches!(place, Place::DerefField { .. }) { BorrowKind::Shared } else { self.references[&id].kind },
                |ty| ty.dereferenced_kind,
            );
            if (pointer_kind == BorrowKind::Shared || self.through_shared(place)) && required != Capability::Read {
                return Err(denied(place, required));
            }
            let nested = base.deref_parent().is_some();
            if nested {
                if !matches!(snapshot, ProjectionLabel::Before(_) | ProjectionLabel::BeforeErasedMirPoint { .. }) {
                    return Err(input::unsupported("loop reconstruction of nested dereferences"));
                }
                if !self.graph.edges.iter().any(|e| matches!(e, Edge::Deref { projection, .. }
                    if projection.referent() == place && projection.base_label.is_none())) {
                    let access = if required == Capability::Read { Capability::Read } else { Capability::Exclusive };
                    self.obtain_with_mode(base, access, snapshot, mode, actions)?;
                }
            }
            if matches!(place, Place::DerefField { .. }) && !self.graph.edges.iter().any(|e|
                matches!(e, Edge::Deref { projection, .. } if projection.referent() == place && projection.base_label.is_none())) {
                let access = if required == Capability::Read { Capability::Read } else { Capability::Exclusive };
                self.obtain_with_mode(base, access, snapshot, mode, actions)?;
            }
            if required == Capability::Write {
                self.place_owners(place)?;
            } else if !self.borrowed_value_initialized(place)? {
                return Err(denied(place, required));
            }
            if !self
                .graph
                .edges
                .iter()
                .any(|e| matches!(e, Edge::Deref { projection, .. } if projection.referent() == place && projection.base_label.is_none()))
            {
                let access = if required == Capability::Read {
                    Capability::Read
                } else {
                    Capability::Exclusive
                };
                if matches!(base, Place::Local(_))
                    && access == Capability::Exclusive
                    && self.graph.capability(base) == Some(Capability::Read)
                {
                    self.obtain(base, access, snapshot, actions)?;
                } else {
                    self.emit(Action::Require { place: base, capability: access }, actions)?;
                }
                let from = self.capture_operand_projection(self.pointer_projection(base)?, snapshot)?;
                let projection = if pointer_kind == BorrowKind::Mutable {
                    LifetimeProjection {
                        label: Some(snapshot),
                        ..from
                    }
                } else {
                    from
                };
                // PCG adds a deref edge, updates caps, then labels the blocked RP.
                self.emit(
                    Action::add_edge(Edge::Deref {
                        reference: id,
                        projection,
                    }),
                    actions,
                )?;
                let reading = required == Capability::Read || pointer_kind == BorrowKind::Shared;
                if projection != from {
                    // MIR applies the capability changes after adding the
                    // dereference edge, then snapshots them with its label.
                    self.emit(
                        Action::LabelProjection {
                            from,
                            to: projection,
                            postfixes: Vec::new(),
                            deref_capability: Some(if reading { Capability::Read } else { Capability::Exclusive }),
                        },
                        actions,
                    )?;
                } else {
                    self.set(base, Some(Capability::Read), CapabilityReason::DerefExpansion, actions)?;
                    self.set(place, Some(Capability::Read), CapabilityReason::DerefExpansion, actions)?;
                }
                if matches!(snapshot, ProjectionLabel::Loop { .. }) {
                    let label = (!self.through_shared(base)).then_some(snapshot);
                    self.expand_borrowed_region_children(base, &[place], None, label, actions)?;
                } else {
                    for child in self.place_projections(place) {
                        if !matches!(snapshot, ProjectionLabel::Before(_) | ProjectionLabel::BeforeErasedMirPoint { .. }) {
                            return Err(input::unsupported("nested projection needs a statement snapshot"));
                        }
                        let child = self.capture_operand_projection(child, snapshot)?;
                        let current = LifetimeProjection { base: from.base, ..child };
                        let label = (!reading || mode == ObtainMode::Reservation).then_some(snapshot);
                        self.expand_borrowed_projections(current, &[child], label, actions)?;
                    }
                }
            } else if required == Capability::Write
                && self.graph.capability(place) == Some(Capability::Read)
                && self.deref_types.get(&place).is_some_and(|ty| ty.pointer.is_some())
            {
                // After the old pointer value is labelled, its live reborrows
                // can keep using that generation while the slot is overwritten.
                self.upgrade_borrowed_leaf(place, snapshot, actions)?;
            }
        } else {
            let id = place.local();
            if required == Capability::Write
                && matches!(place, Place::Local(_))
                && let ProjectionLabel::Before(point) = snapshot
            {
                // Graph dependencies can still name the current value after
                // rustc has ended its loans. Save that generation before
                // restoring, weakening, or collapsing its owned capabilities.
                self.label_local_for_write(id, point, actions)?;
            }
            let label = if required == Capability::Read && mode != ObtainMode::Reservation {
                ExpansionLabel::ReadAt(snapshot)
            } else {
                ExpansionLabel::Fresh(snapshot)
            };
            self.expand_owned_with_projections(place, required, Some(label), actions)?;
            if required != Capability::Read
                || self.graph.capability(place) != Some(Capability::Read)
            {
                if required == Capability::Write
                    && self.graph.expanded.contains(&place)
                    && self.graph.capability(place).is_none()
                {
                    // MIR's obtain weakens each owned descendant before collapsing
                    // a partly moved value. Consumers must see the intermediate W.
                    let layout = &self.locals[id.index()];
                    for cap in self.graph.capabilities.clone() {
                        if layout.contains(place, cap.place)
                            && !self.borrowed(cap.place)
                            && matches!(cap.capability, Capability::Exclusive | Capability::ShallowExclusive)
                        {
                            let reason = if mode == ObtainMode::StorageDead {
                                CapabilityReason::StorageDead
                            } else {
                                CapabilityReason::PrepareWrite
                            };
                            self.set(cap.place, Some(Capability::Write), reason, actions)?;
                        }
                    }
                }
                let version = match snapshot {
                    ProjectionLabel::Before(point) => Some(ValueSnapshot::Before(point)),
                    ProjectionLabel::BeforeErasedMirPoint { erased_mir_origin, phase } =>
                        Some(ValueSnapshot::BeforeErasedMirPoint { erased_mir_origin, phase }),
                    ProjectionLabel::After { after_block } => Some(ValueSnapshot::After { after_block }),
                    ProjectionLabel::Loop { .. } | ProjectionLabel::Future => None,
                };
                self.collapse(place, required, version, actions)?;
            }
            if !self.owned(id).allocated {
                return Err(denied(place, required));
            }
            if required != Capability::Read
                && self.graph.capability(place) == Some(Capability::Read)
                && self.graph.is_leaf(Node::Place(place))
                && self.initialized(place)
            {
                self.set(
                    place,
                    Some(Capability::Exclusive),
                    CapabilityReason::RestoreUnblocked,
                    actions,
                )?;
            }
        }
        if required == Capability::Write && matches!(place, Place::Local(_)) {
            self.clear_write_expansion_labels(place, actions)?;
        }
        self.emit(
            Action::Require {
                place,
                capability: required,
            },
            actions,
        )
    }

    fn clear_write_expansion_labels(&mut self, place: Place, actions: &mut Vec<AppliedAction>) -> Result<(), AnalysisError> {
        if self.graph.edges.iter().any(|e|
            matches!(e, Edge::BorrowFlow { from, operand: OperandKind::Future(FutureEdgeKind::FromExpansion), .. }
                if from.place() == place && from.label.is_some()))
        {
            self.emit(Action::ClearExpansionSourceLabels { place }, actions)?;
        } else {
            self.update_pack_order(TableMutation::Relabel);
        }
        Ok(())
    }

    fn retired_field_write_loan(
        &self, place: Place, snapshot: Snapshot, borrowck: &borrowck::BorrowContext<'_>,
    ) -> Option<usize> {
        let layout = &self.locals[place.local().index()];
        let field = layout.field(place)?;
        if !matches!(field.projection, LayoutProjection::Field(_))
            || !layout.is_borrowed(place)
            || self.through_shared(place)
            || self.graph.capability(place).is_some()
            || !self.expansion_fields(field.parent).any(|child| child == place)
            || !self.graph.is_leaf(Node::Place(place))
            || borrowck.has_live_loan_in_place_tree(place, layout, snapshot.location)
        {
            return None;
        }
        self.graph.borrows().find_map(|edge| match edge {
            Edge::Borrow { borrowed, borrowed_at: Some(at), location, .. }
                if *borrowed == place && *at == ValueSnapshot::Before(snapshot) =>
            {
                borrowck.loan(*location).map(|loan| loan.id)
            }
            _ => None,
        })
    }

    fn delegated_raw_source(&self, pointer: LocalId) -> Result<Node, AnalysisError> {
        let unsupported = || input::unsupported("raw-pointer dereference needs a unique live delegation");
        if self.current_raw_addresses.get(&pointer) != Some(&RawAddressOrigin::Delegated) {
            return Err(unsupported());
        }
        let mut delegations = self.graph.edges.iter().filter_map(|edge| match edge {
            Edge::Delegation { pointer: target, source, source_at } if *target == pointer =>
                Some((edge, Node::at(*source, *source_at))),
            _ => None,
        });
        let (edge, source) = delegations.next().ok_or_else(unsupported)?;
        if delegations.next().is_some() || self.graph.condition(edge).is_some_and(|conditions| {
            conditions.0.iter().any(|guard| !self.validity.0.iter().any(|choice|
                guard.from == choice.from && choice.chosen.is_subset(&guard.chosen)))
        }) {
            return Err(unsupported());
        }
        Ok(source)
    }

    fn obtain_raw_deref(
        &mut self, pointer: RawPointerPlace, required: Capability, snapshot: ProjectionLabel,
        mode: ObtainMode, actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let place = pointer.pointee();
        let base = pointer.pointer();
        let source = match pointer {
            RawPointerPlace::Local(id) if self.current_raw_addresses.get(&id) != Some(&RawAddressOrigin::Opaque) =>
                Some(self.delegated_raw_source(id)?),
            _ => None,
        };
        let access = if required == Capability::Read { Capability::Read } else { Capability::Exclusive };
        if access == Capability::Exclusive && (self.through_shared(place)
            || matches!(source, Some(Node::Place(source) | Node::PreviousPlace { place: source, .. }) if self.through_shared(source)))
        {
            return Err(denied(place, required));
        }
        if required != Capability::Write && !self.place_owners(place)?.iter().all(|owner| self.owner_initialized(*owner)) {
            return Err(denied(place, required));
        }
        let edge = Edge::RawDeref { pointer, pointer_at: None, pointee_at: None };
        let expanded = self.graph.edges.contains(&edge);
        let previous = self.graph.capability(place);
        if !expanded {
            // Getting the stored address only requires reading it. A shared
            // reference to a *mut pointer does not make its pointee shared.
            let base_access = if self.through_shared(base) { Capability::Read } else { access };
            if let Some(field) = self.locals[base.local().index()].field(base)
                && self.raw_pointee(field.parent)
                && base_access == Capability::Exclusive
                && self.graph.capability(base).is_some_and(|cap| cap.permits(base_access))
                && self.expansion_fields(field.parent).any(|child| child == base)
            {
                // MIR re-expands the raw prefix on the way to the inner
                // pointer even when its field already has exclusive access.
                let prefix = RawPointerPlace::from_pointee(field.parent).unwrap();
                let prefix_edge = Edge::RawDeref {
                    pointer: prefix, pointer_at: None, pointee_at: None,
                };
                if self.graph.edges.contains(&prefix_edge)
                    && (self.graph.capability(prefix.pointer()) != Some(Capability::ShallowExclusive)
                        || self.graph.capability(prefix.pointee()) != Some(Capability::Exclusive))
                {
                    self.emit(Action::add_edge(prefix_edge), actions)?;
                    self.emit(Action::UpdateRawDerefCapabilities { pointer: prefix, capability: base_access }, actions)?;
                }
            }
            self.obtain_with_mode(base, base_access, snapshot, mode, actions)?;
            self.emit(Action::add_edge(edge), actions)?;
            self.emit(Action::UpdateRawDerefCapabilities { pointer, capability: access }, actions)?;
        } else if previous != Some(access) {
            if access == Capability::Exclusive && previous == Some(Capability::Read) {
                self.upgrade_borrowed_leaf(place, snapshot, actions)?;
            }
            self.emit(Action::add_edge(edge), actions)?;
            self.emit(Action::UpdateRawDerefCapabilities { pointer, capability: access }, actions)?;
        }
        self.emit(Action::Require { place, capability: required }, actions)
    }
    fn require(
        &mut self,
        c: PlaceCondition,
        snapshot: Snapshot,
        borrowck: &borrowck::BorrowContext<'_>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        match c {
            PlaceCondition::Capability(p, k) => self.obtain(p, k, snapshot, actions),
            PlaceCondition::Return => {
                let ret = LocalId::ZERO;
                self.obtain(Place::Local(ret), Capability::Exclusive, snapshot, actions)?;
                if self.references.contains_key(&ret)
                    && self
                        .referents(ret)?
                        .iter()
                        .any(|owner| matches!(owner, Owner::Local(_) | Owner::Previous(..)))
                {
                    return Err(invalid("returned reference has no caller-owned source"));
                }
                Ok(())
            }
            PlaceCondition::AllocateOrDeallocate(id) => {
                if self.owned(id).allocated {
                    let slot = Place::Local(id);
                    if self.references.contains_key(&id) && self.graph.capability(slot).is_none()
                        && !self.graph.expanded.contains(&slot)
                    {
                        // An incoming CFG join can leave the slot allocated with no
                        // capability. StorageDead labels the old reference and ends
                        // its storage. ForStorageDead weakens E/e only when present.
                        if borrowck.directly_blocked(slot, &borrowck.point(snapshot.location).before) {
                            return Err(denied(slot, Capability::Write));
                        }
                        self.label_local_for_write(id, snapshot, actions)?;
                        if self.graph.edges.iter().any(|edge| edge.sources().into_iter()
                            .chain(edge.targets()).any(|node| node.names_current_local(id))) {
                            return Err(denied(slot, Capability::Write));
                        }
                        return Ok(());
                    }
                    // A reborrow of the pointee can outlive the reference's
                    // stack slot. Preserve its old value as the Deref source.
                    if self.references.contains_key(&id)
                        && !self.graph.is_leaf(Node::Place(Place::Deref(id)))
                    {
                        self.label_local_for_write(id, snapshot, actions)?;
                    }
                    let held_field = self.graph.edges.iter().any(|edge| matches!(edge,
                        Edge::Deref { projection, .. } if projection.reference == id
                            && matches!(projection.base, ProjectionBase::Field(_)) && projection.base_label.is_none()));
                    if held_field {
                        let base = Place::Local(id);
                        self.emit(Action::LabelPlace { place: base, snapshot: ValueSnapshot::Before(snapshot) }, actions)?;
                        let fields = self.graph.expanded_children(base, &self.locals[id.index()]);
                        if self.graph.expanded.contains(&base) && !fields.is_empty() && fields.iter().all(|&field|
                            self.graph.capability(field) == Some(Capability::Read)
                                && !self.graph.expanded.contains(&field) && self.graph.is_leaf(Node::Place(field))) {
                            self.emit(Action::Collapse { base, fields, capability: Capability::Read }, actions)?;
                        }
                    }
                    self.obtain_with_mode(Place::Local(id), Capability::Write, snapshot.into(), ObtainMode::StorageDead, actions)?;
                    self.set(
                        Place::Local(id),
                        Some(Capability::Write),
                        CapabilityReason::PrepareWrite,
                        actions,
                    )?;
                    let place = Place::Local(id);
                    if self.graph.edges.iter().any(|edge| matches!(edge,
                        Edge::BorrowFlow { from, operand: OperandKind::Future(FutureEdgeKind::FromExpansion), .. }
                        if from.place() == place && from.base_label.is_none()))
                    {
                        // Obtaining write permission preserves expansion sources
                        // across a store, but storage death retires that value.
                        self.emit(Action::LabelPlace { place, snapshot: ValueSnapshot::Before(snapshot) }, actions)?;
                    }
                }
                Ok(())
            }
            PlaceCondition::Unalloc(id) => {
                // ULLBC StorageLive explicitly frees/reallocates already-live storage.
                // Keep this adapter difference separate from MIR-PCG's Unalloc rule.
                if self.owned(id).allocated {
                    self.obtain(Place::Local(id), Capability::Write, snapshot, actions)?;
                    self.emit(Action::Deallocate { local: id }, actions)?;
                }
                Ok(())
            }
            PlaceCondition::RemoveCapability(_) => {
                Err(invalid("RemoveCapability is a postcondition"))
            }
        }
    }
    fn ensure(
        &mut self,
        c: PlaceCondition,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        match c {
            PlaceCondition::Capability(p, k) => {
                self.set(p, Some(k), CapabilityReason::TriplePostcondition, actions)
            }
            PlaceCondition::RemoveCapability(p) => {
                self.set(p, None, CapabilityReason::TriplePostcondition, actions)
            }
            PlaceCondition::AllocateOrDeallocate(id) => {
                self.emit(Action::Allocate { local: id }, actions)
            }
            PlaceCondition::Unalloc(id) => self.emit(Action::Deallocate { local: id }, actions),
            PlaceCondition::Return => Err(invalid("Return is a precondition")),
        }
    }
    /// Resolve saved operand values against the destination's current projections.
    /// Aggregate field indices distinguish two fields initialized from the same place.
    fn connect_assignment(
        &mut self,
        target: Place,
        rhs: &Rhs,
        borrowck: &borrowck::BorrowContext<'_>,
        queries: &mut Vec<BorrowckQuery>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let (operands, aggregate, unsize) = match rhs {
            Rhs::Use(operand) => (std::slice::from_ref(operand), false, false),
            Rhs::Unsize(operand) => (std::slice::from_ref(operand), false, true),
            Rhs::Aggregate(operands) => (operands.as_slice(), true, false),
            _ => unreachable!("not a projection-flow assignment"),
        };
        let destinations = self.place_projections(target);
        if destinations.is_empty() {
            return Ok(());
        }
        for (field_idx, operand) in operands.iter().enumerate() {
            let (Operand::Move(place) | Operand::Copy(place)) = operand else {
                if !aggregate { return Err(invalid("missing reference operands")); }
                continue;
            };
            let id = place.local();
            let sources = self.place_projections(*place);
            if !aggregate && !unsize && sources.is_empty() {
                return Err(invalid("missing reference operands"));
            }
            for (target_rp_index, source) in sources.into_iter().enumerate() {
                let from = self.operand_projections[&(*place, source.region)];
                let kind = if aggregate {
                    OperandKind::Aggregate {
                        field_idx,
                        target_rp_index,
                    }
                } else if unsize {
                    OperandKind::Unsize { moved: matches!(operand, Operand::Move(_)) }
                } else if matches!(operand, Operand::Move(_)) {
                    OperandKind::Move
                } else {
                    OperandKind::Copy
                };
                let direct_reference = !aggregate && !unsize
                    && self.locals[id.index()].type_regions.is_empty()
                    && matches!(target, Place::Local(_))
                    && self.locals[target.local().index()].type_regions.is_empty();
                for &to in &destinations {
                    let result = borrowck.projection_outlives(from, to);
                    if direct_reference {
                        queries.push(BorrowckQuery::Outlives {
                            from: id,
                            to: target.local(),
                            result,
                        });
                        if !result {
                            return Err(invalid("rustc outlives does not justify reference flow"));
                        }
                    } else {
                        queries.push(BorrowckQuery::ProjectionOutlives { from, to, result });
                    }
                    if result {
                        let edge = Edge::BorrowFlow {
                            from,
                            to,
                            operand: kind,
                        };
                        self.emit(Action::add_edge(edge), actions)?;
                    }
                    // MIR connects the ordinary flow first, then redirects
                    // the saved source's existing FUTURE flows for this slot,
                    // even when the outlives query did not justify a new edge.
                    self.redirect_future_edges(from, to, actions)?;
                }
            }
        }
        Ok(())
    }
    pub fn phase(
        &mut self,
        op: &Operation,
        tw: &TripleWalker,
        snapshot: Snapshot,
        live: &BTreeSet<LocalId>,
        borrowck: &borrowck::BorrowContext<'_>,
        erased: Option<ErasedMirPoint<'_>>,
        terminator: bool,
    ) -> Result<PhaseResult, AnalysisError> {
        if let Some(order) = &mut self.pack_order {
            order.source_point = erased.is_some() || borrowck.point(snapshot.location).mir_origin.is_some()
                || snapshot.phase == EvalStmtPhase::PreOperands
                    && borrowck.synthetic_exit_pack_origin(snapshot.location).is_some();
        }
        let before = self.graph();
        let mut borrowck_queries = Vec::new();
        let Snapshot { location, phase } = snapshot;
        let version = erased.map_or(ValueSnapshot::Before(snapshot), |read|
            ValueSnapshot::BeforeErasedMirPoint { erased_mir_origin: read.mir_origin, phase });
        let mut actions = Vec::new();
        let triples = if phase.is_operands_stage() {
            &tw.operand_triples
        } else {
            &tw.main_triples
        };
        if phase == EvalStmtPhase::PreOperands {
            self.operand_projections.clear();
            let point = borrowck.point(location);
            let loans_before = erased.map_or(point.before.as_slice(), |read| read.before);
            self.pack(
                live,
                &mut actions,
                borrowck,
                location,
                erased.map(|read| read.mir_origin),
                loans_before,
                &mut borrowck_queries,
            )?;
            // The adapter requires any activation to have its own surviving anchor.
            for &loan in if erased.is_some() {
                &[][..]
            } else {
                &point.activates
            } {
                let blocked = self.graph.edges.iter().find_map(|edge| match edge {
                    Edge::Borrow {
                        location,
                        borrowed,
                        borrowed_at: None,
                        ..
                    } if borrowck.loan(*location).is_some_and(|l| l.id == loan) => Some(*borrowed),
                    _ => None,
                });
                if let Some(place) = blocked {
                    self.remove_read_upwards(place, snapshot.into(), CapabilityReason::TwoPhaseActivation, &mut actions)?;
                }
            }
            // A FUTURE projection can outlive the loan itself. An expansion
            // leaf regains E even if historical edges still mention the loan.
            let future_leaves: BTreeSet<_> = self.projections().into_iter()
                .filter(|p| p.label == Some(ProjectionLabel::Future) && p.base_label.is_none()
                    && self.graph.is_leaf(Node::LifetimeProjection(*p)))
                .map(|p| p.place())
                .collect();
            for place in future_leaves {
                let layout = &self.locals[place.local().index()];
                let owned_leaf = self.owned(place.local()).allocated
                    && !self.graph.expanded.contains(&place)
                    && layout.field(place).is_none_or(|field|
                        self.graph.expanded.contains(&field.parent)
                        && self.graph.expanded_children(field.parent, layout).contains(&place));
                if (self.borrowed(place) || owned_leaf)
                    && self.expansion_fields(place).next().is_none()
                    && !borrowck.directly_blocked(place, loans_before)
                    && self.graph.capability(place).is_none()
                {
                    self.set(place, Some(Capability::Exclusive), CapabilityReason::RestoreUnblocked, &mut actions)?;
                }
            }
            self.collapse_owned_leaves(version, borrowck, &mut actions)?;
        }
        let mut moved = (phase == EvalStmtPhase::PostOperands).then(|| {
            op.operands().filter_map(|operand| match operand {
                Operand::Move(place) => Some(*place),
                _ => None,
            }).collect::<Vec<_>>()
        }).unwrap_or_default().into_iter();
        let mut overwrite_without_capability = None;
        match phase {
            EvalStmtPhase::PreOperands | EvalStmtPhase::PreMain => {
                if let (EvalStmtPhase::PreMain, Operation::Assign(place, _)) = (phase, op)
                    && (matches!(place, Place::Field { .. } | Place::DerefField { .. } | Place::DerefFieldPath { .. })
                        && !self.place_projections(*place).is_empty()
                        || self.deref_types.get(place).is_some_and(|ty| ty.pointer.is_some())
                            && self.projections().iter().any(|p| p.place() == *place && p.base_label.is_none()))
                {
                    // An overwrite retires the previous value before obtain
                    // can expand the destination for the write.
                    self.emit(Action::LabelPlaceForWrite { place: *place, snapshot: version }, &mut actions)?;
                    // MIR-PCG leaves the capability absent when the expanded
                    // field's expired loan still supplies historical dependents.
                    if let Some(loan) = self.retired_field_write_loan(*place, snapshot, borrowck) {
                        self.clear_write_expansion_labels(*place, &mut actions)?;
                        borrowck_queries.push(BorrowckQuery::LoanInScope { loan, location, result: false });
                        overwrite_without_capability = Some(*place);
                    }
                }
                for triple in triples {
                    if overwrite_without_capability.is_some_and(|place| triple.pre ==
                        PlaceCondition::Capability(place, Capability::Write)) {
                        continue;
                    }
                    if let (EvalStmtPhase::PreOperands, PlaceCondition::Capability(place, Capability::Exclusive)) =
                        (phase, triple.pre)
                        && self.can_move_packed_shared_reference(place)
                        && op.operands().any(|operand| matches!(operand, Operand::Move(moved) if *moved == place))
                    {
                        // Packing may have weakened this initialized slot at
                        // an earlier MIR point. The move consumes the value
                        // without regaining E on the slot or its referent.
                        continue;
                    }
                    if let (Some(read), PlaceCondition::Capability(place, cap)) = (erased, triple.pre) {
                        self.obtain(
                            place,
                            cap,
                            ProjectionLabel::BeforeErasedMirPoint {
                                erased_mir_origin: read.mir_origin,
                                phase,
                            },
                            &mut actions,
                        )?;
                    } else if let (EvalStmtPhase::PreOperands, Operation::Assign(_, Rhs::Borrow(BorrowKind::TwoPhaseMutable, borrowed)), PlaceCondition::Capability(place, cap))
                        = (phase, op, triple.pre) && *borrowed == place {
                        self.obtain_with_mode(place, cap, snapshot.into(), ObtainMode::Reservation, &mut actions)?;
                    } else {
                        self.require(triple.pre, snapshot, borrowck, &mut actions)?;
                    }
                }
            }
            EvalStmtPhase::PostOperands if !moved.as_slice().is_empty() => {
                let first = moved.next().unwrap();
                let additional_places = moved.as_slice().to_vec();
                self.emit(Action::MoveProjectedValue {
                    place: first, additional_places, snapshot: version,
                }, &mut actions)?;
            }
            EvalStmtPhase::PostOperands | EvalStmtPhase::PostMain => {
                for triple in triples {
                    if let Some(post) = triple.post {
                        if matches!((phase, op, post),
                            (EvalStmtPhase::PostMain, Operation::Assign(target @ Place::Local(_), Rhs::Borrow(..)),
                             PlaceCondition::Capability(place, Capability::Exclusive)) if *target == place)
                        {
                            // Record the reference initialization with creation of its loan edge.
                            continue;
                        }
                        self.ensure(post, &mut actions)?;
                    }
                }
            }
        }
        match phase {
            EvalStmtPhase::PreOperands => {
                for operand in op.operands() {
                    if let Operand::Copy(place) | Operand::Move(place) =
                        operand
                    {
                        for p in self.place_projections(*place) {
                            self.operand_projections.insert((*place, p.region), p);
                        }
                    }
                }
            }
            EvalStmtPhase::PostOperands => {
                for place in moved {
                    self.emit(Action::LabelPlace { place, snapshot: version }, &mut actions)?;
                }
            }
            EvalStmtPhase::PreMain => {
                if let Operation::Assign(target, _) = *op
                    && overwrite_without_capability != Some(target)
                {
                    // stmt_pre_main: materialize E/e -> W before overwriting.
                    self.set(
                        target,
                        Some(Capability::Write),
                        CapabilityReason::PrepareWrite,
                        &mut actions,
                    )?;
                }
            }
            EvalStmtPhase::PostMain => {
                if let Operation::Assign(_, Rhs::Call {arguments, ..}) = op {
                    self.prepare_call_projections(arguments, snapshot, &mut actions)?;
                }
                if let Operation::Assign(target, rhs @ (Rhs::Use(_) | Rhs::Unsize(_) | Rhs::Aggregate(_))) = op
                    && !matches!(target, Place::Local(_))
                {
                    self.connect_assignment(*target, rhs, borrowck, &mut borrowck_queries, &mut actions)?;
                }
                let mut copied_raw_address = None;
                if let Operation::Assign(target, Rhs::Use(Operand::Copy(Place::Local(from)) | Operand::Move(Place::Local(from)))
                    | Rhs::RawPointerCast(Operand::Copy(Place::Local(from)) | Operand::Move(Place::Local(from)))) = op
                {
                    if self.current_raw_addresses.get(from) == Some(&RawAddressOrigin::Opaque) {
                        copied_raw_address = Some(RawAddressOrigin::Opaque);
                    }
                    let mut sources = self.graph.edges.iter().filter_map(|edge| match edge {
                        Edge::Delegation { source, source_at, pointer } if pointer == from => Some((*source, *source_at)),
                        _ => None,
                    });
                    if let Some((source, source_at)) = sources.next() {
                        let Place::Local(pointer) = *target else {
                            return Err(input::unsupported("projected destination of a delegated raw address"));
                        };
                        if sources.next().is_some() {
                            return Err(input::unsupported("multiple sources of a delegated raw address"));
                        }
                        if self.delegated_raw_source(*from).is_ok() {
                            copied_raw_address = Some(RawAddressOrigin::Delegated);
                        }
                        self.emit(Action::add_edge(Edge::Delegation { source, source_at, pointer }), &mut actions)?;
                    }
                }
                for operand in op.operands() {
                    if let Operand::Move(Place::Local(id)) = operand {
                        self.current_raw_addresses.remove(id);
                    }
                }
                if let Operation::Assign(Place::Local(target), ref rhs) = *op {
                    self.current_raw_addresses.remove(&target);
                    if let Some(origin) = copied_raw_address {
                        self.current_raw_addresses.insert(target, origin);
                    }
                    self.independent_referents.retain(|&(id, _, version)| id != target || version.is_some());
                    self.loop_referents.retain(|&(_, id, at)| id != target || at.is_some());
                    self.packed_arguments.retain(|&(id, _, version)| id != target || version.is_some());
                    self.packed_borrows.retain(|p, _| p.reference != target || p.base_label.is_some());
                    self.repacked_caller_referents.retain(|p, _| p.reference != target || p.base_label.is_some());
                    self.packed_constants.retain(|&(id, _, at), _| id != target || at.is_some());
                    match rhs {
                        Rhs::RawAddress { place, .. } => {
                            if let Place::Local(source) = place {
                                self.current_raw_addresses.remove(source);
                            }
                            self.emit(Action::add_edge(Edge::Delegation {
                                source: *place, source_at: None, pointer: target,
                            }), &mut actions)?;
                            self.current_raw_addresses.insert(target, RawAddressOrigin::Delegated);
                        }
                        Rhs::Borrow(kind, owner) => {
                            if *kind != BorrowKind::Shared && let Place::Local(source) = owner {
                                self.current_raw_addresses.remove(source);
                            }
                            self.emit(
                                Action::AddEdge {
                                    edge: Edge::Borrow {
                                        location,
                                        borrowed: *owner,
                                        borrowed_at: None,
                                        assigned: self.current_projection(target),
                                        borrow_kind: *kind,
                                    },
                                    initializes_reference: true,
                                },
                                &mut actions,
                            )?;
                            let sources = self.place_projections(*owner);
                            if !sources.is_empty() {
                                if !self.place_owners(*owner)?.iter().all(|owner| self.owner_initialized(*owner)) {
                                    return Err(denied(*owner, Capability::Read));
                                }
                                let layout = &self.locals[owner.local().index()];
                                let statically_bound = sources.iter().all(|p| layout.is_static_region(p.region));
                                // A loan of a distinct field cannot label this declared region.
                                let existing_loan = if statically_bound && matches!(owner, Place::Field { .. })
                                    && layout.field_prefixes(*owner).all(|place| layout.field(place).is_none_or(|field|
                                        matches!(field.projection, LayoutProjection::Field(_) | LayoutProjection::BoxDeref(()))))
                                {
                                    borrowck.has_live_loan_in_place_tree(*owner, layout, location)
                                } else {
                                    borrowck.has_live_loan_on_local(owner.local(), location)
                                };
                                if existing_loan {
                                    return Err(input::unsupported("borrowing an already borrowed reference slot needs its reservation label"));
                                }
                                let destinations = self.local_projections(target);
                                for current in sources {
                                    let mut from = current;
                                    if *kind != BorrowKind::Shared {
                                        from.label = Some(snapshot.into());
                                        let postfixes = self.borrow_projection_postfixes(current, borrowck);
                                        self.emit(Action::LabelProjection {
                                            from: current, to: from, postfixes, deref_capability: None,
                                        }, &mut actions)?;
                                    }
                                    let mut mut_targets = Vec::new();
                                    for &to in &destinations {
                                        let result = borrowck.projection_outlives(from, to);
                                        borrowck_queries.push(BorrowckQuery::ProjectionOutlives { from, to, result });
                                        if result {
                                            let regions_equal = borrowck.projection_outlives(to, from);
                                            self.emit(Action::add_edge(Edge::BorrowFlow {
                                                from, to, operand: OperandKind::BorrowOutlives { regions_equal },
                                            }), &mut actions)?;
                                            if *kind != BorrowKind::Shared && regions_equal {
                                                mut_targets.push(to);
                                            }
                                        }
                                    }
                                    if !mut_targets.is_empty() {
                                        let future = LifetimeProjection { label: Some(ProjectionLabel::Future), ..from };
                                        for (source, kind) in std::iter::once((from, FutureEdgeKind::ToFutureSelf))
                                            .chain(mut_targets.into_iter().map(|to| (to, FutureEdgeKind::FromExpansion))) {
                                            self.emit(Action::add_edge(Edge::BorrowFlow {
                                                from: source, to: future, operand: OperandKind::Future(kind),
                                            }), &mut actions)?;
                                        }
                                        self.redirect_future_edges(from, future, &mut actions)?;
                                    }
                                }
                            }
                        }
                        Rhs::ThreadLocalRef => {
                            let region = self.current_projection(target).region;
                            self.independent_referents.insert((target, region, None));
                        }
                        Rhs::StringLiteral { literal, compiler_region } => {
                            let from = StringProjection { literal: literal.index, bytes: literal.bytes, compiler_region: *compiler_region, label: None };
                            for to in self.place_projections(Place::Local(target)) {
                                let result = borrowck.compiler_outlives(from.compiler_region, to);
                                borrowck_queries.push(BorrowckQuery::StringOutlives { from, to, result });
                                if result {
                                    self.emit(Action::add_edge(Edge::StringFlow { from, to }), &mut actions)?;
                                }
                            }
                        }
                        Rhs::ConstantReference { global, promoted, regions } => {
                            let destinations = self.place_projections(Place::Local(target));
                            for (slot, &compiler_region) in regions.iter().enumerate() {
                                let from = ConstantProjection {
                                    global: *global,
                                    promoted: *promoted,
                                    slot,
                                    compiler_region,
                                };
                                for &to in &destinations {
                                    let result = borrowck.constant_outlives(from, to);
                                    borrowck_queries.push(BorrowckQuery::ConstantOutlives { from, to, result });
                                    if result {
                                        self.emit(Action::add_edge(Edge::ConstantFlow { from, to }), &mut actions)?;
                                    }
                                }
                            }
                        }
                        Rhs::Use(_) | Rhs::Unsize(_) | Rhs::Aggregate(_) => self.connect_assignment(
                            Place::Local(target), rhs, borrowck, &mut borrowck_queries, &mut actions,
                        )?,
                        Rhs::Call { callee, shape, arguments, .. } => {
                            self.apply_call_shape(*callee, shape, arguments, target, location,
                                borrowck, &mut borrowck_queries, &mut actions)?;
                            if self.raw_pointer_kinds.contains_key(&target) {
                                self.current_raw_addresses.insert(target, RawAddressOrigin::Opaque);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if terminator && phase == EvalStmtPhase::PostMain {
            self.collapse_owned_leaves(version, borrowck, &mut actions)?;
        }
        if phase == EvalStmtPhase::PostMain
            && let Operation::Assign(target, _) = op
            && let [initialization, first_action, ..] = actions.as_mut_slice()
            && let Action::SetCapability {
                place, from, to: Some(Capability::Exclusive),
                reason: CapabilityReason::TriplePostcondition,
            } = &initialization.action
            && place == target
        {
            // The transfer has already applied the postcondition before the
            // visitor action. MIR first snapshots it with that action.
            if *from == Some(Capability::Write) {
                first_action.destination_initialization = Some(*target);
                actions.remove(0);
            } else if from.is_none() && self.borrowed(*target) {
                first_action.before_action.insert(0, initialization.action.clone());
                actions.remove(0);
            }
        }
        if phase == EvalStmtPhase::PostMain
            && let [creation, first_projection_action, ..] = actions.as_mut_slice()
            && matches!(creation.action, Action::AddEdge { initializes_reference: true, .. })
        {
            // MIR adds the borrow directly, before recording an action on
            // the lifetime projections of the borrowed place.
            first_projection_action.before_action.push(creation.action.clone());
            actions.remove(0);
        }
        if matches!(phase, EvalStmtPhase::PreOperands | EvalStmtPhase::PreMain | EvalStmtPhase::PostMain) {
            // MIR writes dereference capabilities and restored owned bases
            // directly. They first appear at the next graph action or at
            // the end of the phase.
            let last = actions.len().saturating_sub(1);
            let last_graph_action = actions.iter().rposition(|step| !matches!(step.action, Action::Require { .. }));
            let mut index = 0;
            let mut preceding = Vec::new();
            actions.retain_mut(|step| {
                let final_step = index == last;
                index += 1;
                let direct_update = matches!(step.action, Action::SetCapability {
                    reason: CapabilityReason::DerefExpansion | CapabilityReason::RestoreAfterOwnedCollapse, ..
                }) || matches!(step.action, Action::UpdateRawDerefCapabilities { .. })
                    && last_graph_action.is_some_and(|last| last >= index);
                let check_after_update = !preceding.is_empty() && matches!(step.action, Action::Require { .. });
                preceding.append(&mut step.before_action);
                if !final_step && (direct_update || check_after_update) {
                    preceding.push(step.action.clone());
                    false
                } else {
                    step.before_action = std::mem::take(&mut preceding);
                    true
                }
            });
        }
        if phase == EvalStmtPhase::PostMain && terminator && erased.is_none()
            && matches!(op, Operation::Inspect(Operand::Move(Place::Local(_))))
            && borrowck.point(location).mir_origin.is_some()
        {
            self.next_pack_initial_order = call_order::rebuilt_initial_order(&self.graph.edges, |projection| {
                let local = borrowck.unique_mir_local(projection.reference)?;
                let slot = self.local_projections(projection.reference).iter().position(|p| *p == projection)?;
                Some((local, slot))
            });
        }
        Ok(PhaseResult {
            borrowck_queries,
            phase,
            before,
            actions,
            after: self.graph(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_bridge_expands_borrowed_box_with_the_incoming_capability() {
        use charon_lib::ast::{BuiltinTy, GenericArgs, Locals, Span, Ty, TypeDeclRef, TypeId};

        let mut locals = Locals::default();
        locals.new_var(None, Ty::mk_unit());
        let boxed = TyKind::Adt(TypeDeclRef {
            id: TypeId::Builtin(BuiltinTy::Box),
            generics: Box::new(GenericArgs::new_types(vec![Ty::mk_bool()].into())),
        }).into_ty();
        let arg = locals.new_var(None, TyKind::Ref(
            Region::Body(RegionId::ZERO), Ty::mk_tuple(vec![boxed]), RefKind::Mut,
        ).into_ty()).as_local().unwrap();
        locals.arg_count = 1;
        let body = u::ExprBody { span: Span::dummy(), bound_body_regions: 1, locals,
            body: Default::default(), comments: vec![] };
        let base = Place::Field { local: arg, projection: 0 };
        let child = Place::Field { local: arg, projection: 1 };
        let field = |parent, projection| FieldInfo {
            parent, projection, type_regions: vec![], region: None, static_region: None, name: None,
        };
        let program = Program {
            union_places: Default::default(),
            blocks: BTreeMap::new(),
            locals: vec![
                LocalInfo { id: LocalId::ZERO, name: None, fields: vec![], type_regions: vec![] },
                LocalInfo { id: arg, name: None, type_regions: vec![], fields: vec![
                    field(Place::Deref(arg), LayoutProjection::Field(0.into())),
                    field(base, LayoutProjection::BoxDeref(())),
                ] },
            ],
            references: BTreeSet::from([arg]),
            raw_pointers: BTreeSet::new(),
            raw_deref_fields: BTreeMap::new(),
            explicit_storage: BTreeSet::new(),
            nested_input_referents: BTreeMap::new(),
            deref_types: BTreeMap::new(),
            strings: Vec::new(),
            byte_strings: Vec::new(),
        };
        let initial = State::new(&body, &program, SolverSettings::default()).unwrap();
        let expansion = Edge::BorrowExpansion { base, fields: vec![child], at: None };
        let mut header = initial.clone();
        header.graph.edges.push(expansion.clone());
        header.graph.set_capability(child, Some(Capability::Exclusive));

        for inherited in [Some(Capability::Read), Some(Capability::Exclusive), None] {
            let mut incoming = initial.clone();
            incoming.graph.set_capability(base, inherited);
            let (trace, _) = incoming.loop_bridge(u::START_BLOCK_ID, 1.into(), &header).unwrap();
            let step = trace.actions.iter().find(|step| matches!(
                &step.action, Action::AddEdge { edge, .. } if *edge == expansion
            )).unwrap();
            assert_eq!(step.after.capability(base), None);
            assert_eq!(step.after.capability(child), inherited);
        }
    }

    fn projection(local: usize, region: usize) -> LifetimeProjection {
        LifetimeProjection {
            operand_region: None,
            base: ProjectionBase::Local,
            reference: LocalId::from(local),
            region: RegionId::from(region),
            base_label: None,
            label: None,
        }
    }

    #[test]
    fn packed_shared_argument_can_expand_but_storage_reuse_does_not_recover_its_referent() {
        let arg = LocalId::from(1);
        let deref = Place::Deref(arg);
        let projection = projection(arg.index(), 0);
        let initial = Edge::InitialBorrowFlow { argument: arg, to: projection };
        let locals: Vec<_> = [LocalId::ZERO, arg].into_iter().map(|id| LocalInfo {
            id, name: None, fields: vec![], type_regions: vec![],
        }).collect();
        let mut state = State {
            read_expansions: None,
            capture_uses: None,
            settings: SolverSettings { polonius: true, ..SolverSettings::default() },
            locals: &locals,
            graph: Graph {
                edge_conditions: vec![],
                initialized_referents: BTreeSet::from([arg]),
                owned: locals.iter().map(|local| OwnedLocal {
                    local: local.id, allocated: true, initialized: local.id == arg,
                }).collect(),
                expanded: BTreeSet::new(),
                active_downcasts: BTreeSet::new(),
                active_indices: BTreeSet::new(),
                initialized_fields: BTreeSet::new(),
                capabilities: vec![PlaceCapability {
                    place: Place::Local(arg), capability: Capability::Exclusive,
                }],
                edges: vec![initial.clone()],
            },
            references: BTreeMap::from([(arg, ReferenceInfo {
                region: projection.region, kind: BorrowKind::Shared,
            })]),
            raw_pointer_kinds: BTreeMap::new(),
            raw_deref_fields: &BTreeMap::new(),
            raw_compiler_order: None,
            pack_order: None,
            next_pack_initial_order: None,
            current_raw_addresses: BTreeMap::new(),
            deref_types: &BTreeMap::new(),
            nested_input_referents: &BTreeMap::new(),
            uninitialized_nested_inputs: BTreeSet::new(),
            previous_initialized: BTreeMap::new(),
            maybe_uninitialized_paths: BTreeMap::new(),
            independent_referents: BTreeSet::new(),
            loop_referents: BTreeSet::new(),
            packed_arguments: BTreeSet::new(),
            packed_borrows: BTreeMap::new(),
            repacked_caller_referents: BTreeMap::new(),
            packed_constants: BTreeMap::new(),
            operand_projections: BTreeMap::new(),
            validity: ValidityConditions::default(),
            loop_move_order: None,
            enclosing_loops: vec![],
        };
        let snapshot = Snapshot {
            location: Location { block: u::START_BLOCK_ID, statement_index: 0 },
            phase: EvalStmtPhase::PreOperands,
        };
        let mut actions = Vec::new();
        state.emit(Action::RemoveEdge { edge: initial.clone() }, &mut actions).unwrap();

        let mut reused = state.clone();
        reused.emit(Action::Deallocate { local: arg }, &mut actions).unwrap();
        reused.emit(Action::Allocate { local: arg }, &mut actions).unwrap();
        // The slot may hold a new value, but no caller referent was established.
        reused.graph.set_capability(Place::Local(arg), Some(Capability::Exclusive));
        let reused_read = reused.obtain(deref, Capability::Read, snapshot, &mut actions);
        assert_eq!(reused_read.unwrap_err().kind, ErrorKind::CapabilityUnavailable);

        let shared_write = state.obtain(deref, Capability::Write, snapshot, &mut actions);
        assert_eq!(shared_write.unwrap_err().kind, ErrorKind::CapabilityUnavailable);
        state.obtain(deref, Capability::Read, snapshot, &mut actions).unwrap();
        assert_eq!(state.graph.capability(deref), Some(Capability::Read));
        assert!(!state.graph.edges.contains(&initial));
        assert!(state.graph.edges.iter().any(|e| matches!(e, Edge::Deref {reference, ..} if *reference == arg)));
    }

    #[test]
    fn immutable_sources_grant_read_but_no_write_or_move() {
        use charon_lib::ast::{Locals, Span, Ty};
        let mut locals = Locals::default();
        locals.new_var(None, Ty::mk_unit());
        let reference = locals.new_var(None, TyKind::Ref(
            Region::Body(RegionId::ZERO), Ty::mk_bool(), RefKind::Shared,
        ).into_ty()).as_local().unwrap();
        let body = u::ExprBody { span: Span::dummy(), bound_body_regions: 1, locals,
            body: Default::default(), comments: vec![] };
        let program = Program {
            union_places: Default::default(),
            blocks: BTreeMap::new(),
            locals: [LocalId::ZERO, reference].into_iter().map(|id| LocalInfo {
                id, name: None, fields: vec![], type_regions: vec![],
            }).collect(),
            references: BTreeSet::from([reference]),
            raw_pointers: BTreeSet::new(),
            raw_deref_fields: BTreeMap::new(),
            explicit_storage: BTreeSet::new(),
            nested_input_referents: BTreeMap::new(),
            deref_types: BTreeMap::new(),
            strings: Vec::new(),
            byte_strings: Vec::new(),
        };
        let place = Place::Local(reference);
        let deref = Place::Deref(reference);
        let snapshot = Snapshot {
            location: Location { block: u::START_BLOCK_ID, statement_index: 0 },
            phase: EvalStmtPhase::PreOperands,
        };
        let to = projection(reference.index(), 0);
        for edge in [
            Edge::ConstantFlow { from: ConstantProjection { global: 0.into(), promoted: Some(0), slot: 0, compiler_region: 1 }, to },
            Edge::StringFlow { from: StringProjection { literal: 0, bytes: false, compiler_region: 1, label: None }, to },
        ] {
            let mut state = State::new(&body, &program, SolverSettings::default()).unwrap();
            let mut actions = Vec::new();
            state.ensure(PlaceCondition::Capability(place, Capability::Exclusive), &mut actions).unwrap();
            state.emit(Action::add_edge(edge.clone()), &mut actions).unwrap();

            let mut packed = state.clone();
            packed.settings.polonius = true;
            packed.emit(Action::RemoveEdge { edge: edge.clone() }, &mut actions).unwrap();
            packed.obtain(deref, Capability::Read, snapshot, &mut actions).unwrap();
            assert!(!packed.graph.edges.contains(&edge));
            assert!(packed.place_owners(deref).unwrap() == BTreeSet::from([Owner::ImmutableConstant(edge.sources()[0])]));
            for current in [&mut state, &mut packed] {
                current.obtain(deref, Capability::Read, snapshot, &mut actions).unwrap();
                assert_eq!(current.graph.capability(deref), Some(Capability::Read));
                for capability in [Capability::Write, Capability::Exclusive] {
                    let error = current.clone().obtain(deref, capability, snapshot, &mut vec![]).unwrap_err();
                    assert_eq!(error.kind, ErrorKind::CapabilityUnavailable);
                }
            }
            packed.emit(Action::Deallocate { local: reference }, &mut actions).unwrap();
            packed.emit(Action::Allocate { local: reference }, &mut actions).unwrap();
            packed.ensure(PlaceCondition::Capability(place, Capability::Exclusive), &mut actions).unwrap();
            let error = packed.obtain(deref, Capability::Read, snapshot, &mut actions).unwrap_err();
            assert_eq!(error.kind, ErrorKind::CapabilityUnavailable);
        }
    }

    #[test]
    fn tuple_outputs_couple_only_when_connected_through_inputs() {
        let [a, b, c] = [projection(10, 22), projection(11, 23), projection(12, 24)];
        let [x, y] = [projection(9, 20), projection(9, 21)];
        for coupling in [false, true] {
            let mut groups = Vec::new();
            add_call_pair(&mut groups, CallInput::Place(a), x, coupling);
            add_call_pair(&mut groups, CallInput::Place(c), y, coupling);
            assert_eq!(groups.len(), 2);
            add_call_pair(&mut groups, CallInput::Place(b), x, coupling);
            add_call_pair(&mut groups, CallInput::Place(b), y, coupling);
            if coupling {
                assert_eq!(groups, [(BTreeSet::from([a, b, c].map(CallInput::Place)), BTreeSet::from([x, y]))]);
            } else {
                assert_eq!(groups.len(), 4);
                assert!(groups.iter().all(|(inputs, outputs)| inputs.len() == 1 && outputs.len() == 1));
            }
        }
    }
}
