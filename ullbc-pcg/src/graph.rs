//! Owned place trees, capabilities, lifetime projections and path-conditioned borrow edges.
pub use crate::pcg::Capability;
use crate::{EvalStmtPhase, Location};
use charon_lib::ast::{LocalId, RegionId};
use serde::Serialize;
use std::{collections::BTreeSet, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Place {
    Local(LocalId),
    Deref(LocalId),
    /// The referent of a reference stored in a projected field.
    DerefField { local: LocalId, projection: usize },
    /// Two or more consecutive dereferences of a projected field.
    DerefFieldPath { local: LocalId, projection: usize, depth: usize },
    /// Two or more consecutive dereferences of the local.
    DerefPath { local: LocalId, depth: usize },
    /// Index into this local's field table. Each entry identifies its parent
    /// and the declared field index, including for nested tuples and structs.
    Field {
        local: LocalId,
        projection: usize,
    },
}
impl Place {
    pub fn deref_parent(self) -> Option<Self> {
        match self {
            Self::Deref(id) => Some(Self::Local(id)),
            Self::DerefField { local, projection } => Some(Self::Field { local, projection }),
            Self::DerefFieldPath { local, projection, depth } if depth >= 2 =>
                Some(Self::field_deref(local, projection, depth - 1)),
            Self::DerefPath { local, depth: 2 } => Some(Self::Deref(local)),
            Self::DerefPath { local, depth } if depth > 2 => Some(Self::DerefPath { local, depth: depth - 1 }),
            _ => None,
        }
    }

    pub fn local(self) -> LocalId {
        match self {
            Self::Local(id) | Self::Deref(id) | Self::DerefField { local: id, .. }
            | Self::DerefFieldPath { local: id, .. } | Self::Field { local: id, .. }
            | Self::DerefPath { local: id, .. } => id,
        }
    }

    pub(crate) fn field_deref(local: LocalId, projection: usize, depth: usize) -> Self {
        if depth == 1 {
            Self::DerefField { local, projection }
        } else {
            Self::DerefFieldPath { local, projection, depth }
        }
    }

    pub(crate) fn deref_child(self) -> Self {
        match self {
            Self::Local(local) => Self::Deref(local),
            Self::Deref(local) => Self::DerefPath { local, depth: 2 },
            Self::DerefPath { local, depth } => Self::DerefPath { local, depth: depth + 1 },
            Self::Field { local, projection } => Self::field_deref(local, projection, 1),
            Self::DerefField { local, projection } => Self::field_deref(local, projection, 2),
            Self::DerefFieldPath { local, projection, depth } =>
                Self::field_deref(local, projection, depth + 1),
        }
    }
}
impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(id) => write!(f, "_{id}"),
            Self::Deref(id) => write!(f, "*_{id}"),
            Self::DerefField { local, projection } => write!(f, "*(_{local}[projection {projection}])"),
            Self::DerefFieldPath { local, projection, depth } =>
                write!(f, "{}(_{local}[projection {projection}])", "*".repeat(*depth)),
            Self::DerefPath { local, depth } => write!(f, "{}_{local}", "*".repeat(*depth)),
            Self::Field { local, projection } => write!(f, "_{local}[projection {projection}]"),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(untagged)]
pub enum RawPointerPlace {
    Local(LocalId),
    Field { local: LocalId, projection: usize },
    Projected { place: Place },
}
impl RawPointerPlace {
    pub(crate) fn from_pointee(place: Place) -> Option<Self> {
        Some(match place.deref_parent()? {
            Place::Local(id) => Self::Local(id),
            Place::Field { local, projection } => Self::Field { local, projection },
            place => Self::Projected { place },
        })
    }
    pub(crate) fn pointer(self) -> Place {
        match self {
            Self::Local(id) => Place::Local(id),
            Self::Field { local, projection } => Place::Field { local, projection },
            Self::Projected { place } => place,
        }
    }
    pub(crate) fn pointee(self) -> Place {
        self.pointer().deref_child()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum BorrowKind {
    TwoPhaseMutable,
    Shared,
    Mutable,
    /// Present in compiler scope facts, but never used to construct a borrow edge.
    FakeShallow,
}
/// Snapshot before the named phase, matching upstream SnapshotLocation::Before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Snapshot {
    pub location: Location,
    pub phase: EvalStmtPhase,
}
/// A value may be made old within an operation or on an incoming CFG edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(untagged)]
pub enum ValueSnapshot {
    Before(Snapshot),
    BeforeErasedMirPoint {
        erased_mir_origin: (usize, usize),
        phase: EvalStmtPhase,
    },
    BeforeJoin {
        before_join: charon_lib::ullbc_ast::BlockId,
    },
    After {
        after_block: charon_lib::ullbc_ast::BlockId,
    },
}
impl fmt::Display for ValueSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Before(s) => write!(f, "{} {:?}", s.location, s.phase),
            Self::BeforeErasedMirPoint { erased_mir_origin: (block, index), phase } => {
                write!(f, "before erased MIR bb{block}[{index}] {phase:?}")
            }
            Self::BeforeJoin { before_join } => write!(f, "before join bb{before_join}"),
            Self::After { after_block } => write!(f, "after bb{after_block}"),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum ProjectionLabel {
    Future,
    #[serde(untagged)]
    Before(Snapshot),
    #[serde(untagged)]
    BeforeErasedMirPoint {
        erased_mir_origin: (usize, usize),
        phase: EvalStmtPhase,
    },
    #[serde(untagged)]
    After { after_block: charon_lib::ullbc_ast::BlockId },
    #[serde(untagged)]
    Loop {
        loop_head: charon_lib::ullbc_ast::BlockId,
    },
}
impl From<Snapshot> for ProjectionLabel {
    fn from(value: Snapshot) -> Self {
        Self::Before(value)
    }
}
impl fmt::Display for ProjectionLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Before(s) => write!(f, "before {} {:?}", s.location, s.phase),
            Self::BeforeErasedMirPoint { erased_mir_origin: (block, index), phase } => {
                write!(f, "before MIR bb{block}[{index}] {phase:?}")
            }
            Self::Future => write!(f, "FUTURE"),
            Self::After { after_block } => write!(f, "after bb{after_block}"),
            Self::Loop { loop_head } => write!(f, "loop bb{loop_head}"),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum ProjectionBase {
    Local,
    Deref,
    DerefPath(usize),
    Field(usize),
    DerefField { projection: usize, depth: usize },
}
impl ProjectionBase {
    fn is_local(&self) -> bool { *self == Self::Local }
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct LifetimeProjection {
    #[serde(skip_serializing_if = "ProjectionBase::is_local")]
    pub base: ProjectionBase,
    pub reference: LocalId,
    pub region: RegionId,
    /// The MIR operand can use a fresh compiler region for the same slot of
    /// a closure capture. Like the field type in a MIR place, it is carried
    /// for type queries and does not participate in graph identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operand_region: Option<usize>,
    /// Old reference value (move/overwrite); distinct from an expansion label.
    pub base_label: Option<ValueSnapshot>,
    /// Temporary label while a mutable reference is expanded.
    pub label: Option<ProjectionLabel>,
}
/// A lifetime of an original MIR constant reference outside the local stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ConstantProjection {
    pub global: charon_lib::ast::GlobalDeclId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promoted: Option<usize>,
    pub slot: usize,
    pub compiler_region: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct StringProjection {
    pub literal: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bytes: bool,
    pub compiler_region: usize,
    pub label: Option<ProjectionLabel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(untagged)]
pub enum CallInput {
    Place(LifetimeProjection),
    String(StringProjection),
}

impl CallInput {
    pub fn node(self) -> Node {
        match self {
            Self::Place(p) => Node::LifetimeProjection(p),
            Self::String(p) => Node::StringProjection(p),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Node {
    /// The value of a reference before its stack slot was retired.
    PreviousPlace {
        place: Place,
        snapshot: ValueSnapshot,
    },
    ArgumentProjection {
        argument: LocalId,
        region: RegionId,
    },
    Place(Place),
    ConstantProjection(ConstantProjection),
    StringProjection(StringProjection),
    LifetimeProjection(LifetimeProjection),
}
impl Node {
    pub(crate) fn names_current_local(self, local: LocalId) -> bool {
        match self {
            Node::Place(place) => place.local() == local,
            Node::LifetimeProjection(projection) =>
                projection.reference == local && projection.base_label.is_none(),
            _ => false,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum FutureEdgeKind { ToFutureSelf, FromExpansion }
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum OperandKind {
    BorrowOutlives { regions_equal: bool },
    Future(FutureEdgeKind),
    Copy,
    Move,
    Unsize { moved: bool },
    /// The field being initialized and its operand's lifetime-projection index.
    Aggregate {
        field_idx: usize,
        target_rp_index: usize,
    },
}
/// Charon callee identity, retaining the historical integer for direct calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(untagged)]
pub enum CallTarget {
    Direct(charon_lib::ast::FunDeclId),
    Method { trait_id: charon_lib::ast::TraitDeclId, method: charon_lib::ast::TraitMethodId },
    Dynamic { function_pointer: Place },
}

impl fmt::Display for CallTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Direct(id) => write!(f, "fn#{id}"),
            Self::Method { trait_id, method } => write!(f, "trait#{trait_id} method#{method}"),
            Self::Dynamic { function_pointer } => write!(f, "fn pointer {function_pointer}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind")]
pub enum Edge {
    /// A single borrow-PCG hyperedge from a borrowed aggregate to all its fields.
    BorrowExpansion {
        base: Place,
        fields: Vec<Place>,
        at: Option<ValueSnapshot>,
    },
    /// Dependency specified by a callee signature. The result may alias another
    /// value with that lifetime; the call is not a concrete borrow of its input.
    CallAbstraction {
        location: Location,
        callee: CallTarget,
        from: BTreeSet<CallInput>,
        #[serde(serialize_with = "serialize_projection_targets")]
        to: BTreeSet<LifetimeProjection>,
    },
    /// A loop-header dependency from the caller-owned root of a reference.
    LoopAbstraction {
        head: charon_lib::ullbc_ast::BlockId,
        argument: LocalId,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_region: Option<RegionId>,
        to: LifetimeProjection,
    },
    /// Loop cut rooted at a place in the current function, possibly a projection.
    LocalLoopAbstraction {
        head: charon_lib::ullbc_ast::BlockId,
        borrowed: Place,
        borrowed_at: Option<ValueSnapshot>,
        to: LifetimeProjection,
    },
    /// A region of a local value can remain blocked by a loop-carried region.
    ProjectionLoopAbstraction {
        head: charon_lib::ullbc_ast::BlockId,
        from: LifetimeProjection,
        to: LifetimeProjection,
    },
    /// Upstream BorrowFlow(InitialBorrows): the caller supplies the referent.
    InitialBorrowFlow {
        argument: LocalId,
        to: LifetimeProjection,
    },
    Borrow {
        location: Location,
        borrowed: Place,
        #[serde(skip_serializing_if = "Option::is_none")]
        borrowed_at: Option<ValueSnapshot>,
        assigned: LifetimeProjection,
        borrow_kind: BorrowKind,
    },
    /// {reference, projection} -> deref: both source nodes are blocked.
    Deref {
        reference: LocalId,
        projection: LifetimeProjection,
    },
    /// The accessible source of a raw address. The raw pointee has no capability.
    Delegation {
        source: Place,
        source_at: Option<ValueSnapshot>,
        pointer: LocalId,
    },
    /// Expansion of the raw pointer's place, without a lifetime projection.
    RawDeref {
        pointer: RawPointerPlace,
        pointer_at: Option<ValueSnapshot>,
        pointee_at: Option<ValueSnapshot>,
    },
    ProjectionExpansion {
        from: LifetimeProjection,
        #[serde(serialize_with = "serialize_projection_targets")]
        to: BTreeSet<LifetimeProjection>,
    },
    StringFlow {
        from: StringProjection,
        to: LifetimeProjection,
    },
    ConstantFlow {
        from: ConstantProjection,
        to: LifetimeProjection,
    },
    BorrowFlow {
        from: LifetimeProjection,
        to: LifetimeProjection,
        operand: OperandKind,
    },
}
impl LifetimeProjection {
    fn identity(&self) -> (ProjectionBase, LocalId, RegionId, Option<ValueSnapshot>, Option<ProjectionLabel>) {
        (self.base, self.reference, self.region, self.base_label, self.label)
    }

    pub fn referent(self) -> Place {
        match self.base {
            ProjectionBase::Field(projection) => Place::DerefField { local: self.reference, projection },
            ProjectionBase::DerefField { projection, depth } =>
                Place::field_deref(self.reference, projection, depth + 1),
            ProjectionBase::Local => Place::Deref(self.reference),
            ProjectionBase::Deref => Place::DerefPath { local: self.reference, depth: 2 },
            ProjectionBase::DerefPath(depth) => Place::DerefPath { local: self.reference, depth: depth + 1 },
        }
    }

    pub fn place(self) -> Place {
        match self.base {
            ProjectionBase::Field(projection) => Place::Field { local: self.reference, projection },
            ProjectionBase::DerefField { projection, depth } =>
                Place::field_deref(self.reference, projection, depth),
            ProjectionBase::Local => Place::Local(self.reference),
            ProjectionBase::Deref => Place::Deref(self.reference),
            ProjectionBase::DerefPath(depth) => Place::DerefPath { local: self.reference, depth },
        }
    }
}
impl PartialEq for LifetimeProjection {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}
impl Eq for LifetimeProjection {}
impl PartialOrd for LifetimeProjection {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for LifetimeProjection {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.identity().cmp(&other.identity())
    }
}
impl Node {
    pub(crate) fn at(place: Place, snapshot: Option<ValueSnapshot>) -> Self {
        snapshot.map_or(Node::Place(place), |snapshot| Node::PreviousPlace {
            place,
            snapshot,
        })
    }
}
impl Edge {
    pub fn sources(&self) -> Vec<Node> {
        match self {
            Self::BorrowExpansion { base, at, .. } => vec![Node::at(*base, *at)],
            Self::LoopAbstraction { argument, source_region, to, .. } => vec![Node::ArgumentProjection {
                argument: *argument,
                region: source_region.unwrap_or(to.region),
            }],
            Self::InitialBorrowFlow { argument, to } => vec![Node::ArgumentProjection {
                argument: *argument,
                region: to.region,
            }],
            Self::LocalLoopAbstraction { borrowed, borrowed_at, .. } | Self::Borrow {
                borrowed,
                borrowed_at,
                ..
            } => vec![Node::at(*borrowed, *borrowed_at)],
            Self::ProjectionLoopAbstraction { from, .. } => vec![Node::LifetimeProjection(*from)],
            Self::Deref {
                projection, ..
            } => vec![
                Node::at(projection.place(), projection.base_label),
                Node::LifetimeProjection(*projection),
            ],
            Self::Delegation { source, source_at, .. } => vec![Node::at(*source, *source_at)],
            Self::RawDeref { pointer, pointer_at, .. } => vec![Node::at(pointer.pointer(), *pointer_at)],
            Self::CallAbstraction { from, .. } => {
                from.iter().copied().map(CallInput::node).collect()
            }
            Self::StringFlow { from, .. } => vec![Node::StringProjection(*from)],
            Self::ConstantFlow { from, .. } => vec![Node::ConstantProjection(*from)],
            Self::ProjectionExpansion { from, .. } | Self::BorrowFlow { from, .. } => {
                vec![Node::LifetimeProjection(*from)]
            }
        }
    }
    pub fn targets(&self) -> Vec<Node> {
        vec![match self {
            Self::BorrowExpansion { fields, at, .. } => {
                return fields.iter().map(|&p| Node::at(p, *at)).collect();
            }
            Self::CallAbstraction { to, .. } | Self::ProjectionExpansion { to, .. } => return to.iter().copied().map(Node::LifetimeProjection).collect(),
            Self::LocalLoopAbstraction { to, .. } | Self::LoopAbstraction { to, .. }
            | Self::ProjectionLoopAbstraction { to, .. } | Self::InitialBorrowFlow { to, .. } => Node::LifetimeProjection(*to),
            Self::Borrow { assigned, .. } => Node::LifetimeProjection(*assigned),
            Self::Deref {
                projection, ..
            } => Node::at(projection.referent(), projection.base_label),
            Self::Delegation { pointer, .. } => Node::Place(Place::Deref(*pointer)),
            Self::RawDeref { pointer, pointee_at, .. } => Node::at(pointer.pointee(), *pointee_at),
            Self::StringFlow { to, .. } | Self::ConstantFlow { to, .. } | Self::BorrowFlow { to, .. } => {
                Node::LifetimeProjection(*to)
            }
        }]
    }
    pub(crate) fn rename_projection(&mut self, from: LifetimeProjection, to: LifetimeProjection) {
        let rename = |p: &mut LifetimeProjection| {
            if *p == from {
                // MIR relabels the existing projection, keeping the field
                // type from the edge that already contains it.
                *p = if from.base == to.base && from.reference == to.reference && from.region == to.region {
                    LifetimeProjection { operand_region: p.operand_region, ..to }
                } else {
                    to
                };
            }
        };
        match self {
            Self::BorrowExpansion { .. } | Self::Delegation { .. } | Self::RawDeref { .. } => {}
            Self::LocalLoopAbstraction { to: target, .. } | Self::LoopAbstraction { to: target, .. } | Self::InitialBorrowFlow { to: target, .. } => rename(target),
            Self::Borrow { assigned, .. } => rename(assigned),
            Self::Deref { projection, .. } => rename(projection),
            Self::CallAbstraction {
                from: inputs,
                to: output,
                ..
            } => {
                if let Some(CallInput::Place(mut existing)) = inputs.take(&CallInput::Place(from)) {
                    rename(&mut existing);
                    inputs.insert(CallInput::Place(existing));
                }
                if let Some(mut existing) = output.take(&from) {
                    rename(&mut existing);
                    output.insert(existing);
                }
            }
            Self::ProjectionExpansion { from: input, to: outputs } => {
                rename(input);
                if let Some(mut existing) = outputs.take(&from) {
                    rename(&mut existing);
                    outputs.insert(existing);
                }
            }
            Self::ProjectionLoopAbstraction { from: input, to: output, .. } => {
                rename(input);
                rename(output);
            }
            Self::StringFlow { to, .. } | Self::ConstantFlow { to, .. } => rename(to),
            Self::BorrowFlow { from, to, .. } => {
                rename(from);
                rename(to);
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlaceCapability {
    pub place: Place,
    pub capability: Capability,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OwnedLocal {
    pub local: LocalId,
    pub allocated: bool,
    pub initialized: bool,
}
/// MIR-PCG validity conditions constrain the allowed successors of each
/// branch. Conditions from two paths join by retaining common constraints and
/// taking the union of their allowed successors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BranchChoices {
    pub from: charon_lib::ullbc_ast::BlockId,
    pub chosen: BTreeSet<charon_lib::ullbc_ast::BlockId>,
    #[serde(skip)]
    pub(crate) successors: usize,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ValidityConditions(pub Vec<BranchChoices>);
impl ValidityConditions {
    pub(crate) fn select(&mut self, branch: &BranchChoices) {
        self.0.retain(|choice| choice.from != branch.from);
        self.0.push(branch.clone());
        self.0.sort_by_key(|choice| choice.from);
    }
    pub(crate) fn join(&mut self, other: &Self) {
        self.0.retain_mut(|choice| {
            if let Some(rhs) = other.0.iter().find(|c| c.from == choice.from) {
                choice.chosen.extend(&rhs.chosen);
                choice.chosen.len() < choice.successors
            } else {
                false
            }
        });
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EdgeCondition {
    pub edge: Edge,
    pub branch_choices: ValidityConditions,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Graph {
    /// Edges absent from this list hold on every incoming path.
    pub edge_conditions: Vec<EdgeCondition>,
    /// Definitely initialized caller-owned referents of scalar reference arguments.
    pub initialized_referents: BTreeSet<LocalId>,
    pub owned: Vec<OwnedLocal>,
    pub expanded: std::collections::BTreeSet<Place>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub active_downcasts: BTreeSet<Place>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub active_indices: BTreeSet<Place>,
    pub initialized_fields: std::collections::BTreeSet<Place>,
    pub capabilities: Vec<PlaceCapability>,
    pub edges: Vec<Edge>,
}
impl Graph {
    pub fn expanded_children(&self, base: Place, layout: &crate::LocalInfo) -> Vec<Place> {
        layout.children(base).filter(|p| match layout.field(*p).unwrap().projection {
            crate::LayoutProjection::Downcast(_) => self.active_downcasts.contains(p),
            crate::LayoutProjection::Field(_) | crate::LayoutProjection::BoxDeref(()) => true,
            crate::LayoutProjection::DynamicIndex(_) | crate::LayoutProjection::ConstantIndex { .. } |
            crate::LayoutProjection::Subslice { .. } => self.active_indices.contains(p),
        }).collect()
    }

    pub fn condition(&self, edge: &Edge) -> Option<&ValidityConditions> {
        self.edge_conditions
            .iter()
            .find(|c| &c.edge == edge)
            .map(|c| &c.branch_choices)
    }
    pub(crate) fn relabel_edges(&mut self, mut relabel: impl FnMut(&mut Edge)) {
        // Two path-specific edges may become identical when a label is removed.
        // A single resulting edge holds on the union of their paths.
        let mut conditions: std::collections::BTreeMap<_, _> = self
            .edge_conditions
            .drain(..)
            .map(|c| (c.edge, c.branch_choices))
            .collect();
        let mut merged = std::collections::BTreeMap::<Edge, Option<ValidityConditions>>::new();
        self.edges.retain_mut(|edge| {
            let condition = conditions.remove(edge);
            relabel(edge);
            match merged.entry(edge.clone()) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(condition);
                    true
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if let Some(previous) = slot.get_mut() {
                        if let Some(paths) = condition {
                            previous.join(&paths);
                            if previous.0.is_empty() {
                                *slot.get_mut() = None;
                            }
                        } else {
                            *slot.get_mut() = None;
                        }
                    }
                    false
                }
            }
        });
        self.edge_conditions = merged
            .into_iter()
            .filter_map(|(edge, c)| {
                c.map(|branch_choices| EdgeCondition {
                    edge,
                    branch_choices,
                })
            })
            .collect();
    }
    pub fn capability(&self, place: Place) -> Option<Capability> {
        self.capabilities
            .iter()
            .find(|entry| entry.place == place)
            .map(|entry| entry.capability)
    }
    pub fn borrows(&self) -> impl Iterator<Item = &Edge> {
        self.edges
            .iter()
            .filter(|e| matches!(e, Edge::Borrow { .. }))
    }
    pub fn is_leaf(&self, node: Node) -> bool {
        !self.edges.iter().any(|e| e.sources().contains(&node))
    }
    pub(crate) fn set_capability(&mut self, place: Place, capability: Option<Capability>) {
        self.capabilities.retain(|c| c.place != place);
        if let Some(capability) = capability {
            self.capabilities
                .push(PlaceCapability { place, capability });
        }
        self.capabilities.sort_by_key(|c| c.place);
    }
}

fn serialize_projection_targets<S: serde::Serializer>(targets: &BTreeSet<LifetimeProjection>, serializer: S) -> Result<S::Ok, S::Error> {
    if targets.len() == 1 { targets.first().unwrap().serialize(serializer) } else { targets.serialize(serializer) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relabeling_a_capture_projection_keeps_the_operand_region() {
        let declared = LifetimeProjection {
            base: ProjectionBase::Field(0),
            reference: LocalId::from(1),
            region: RegionId::from(4),
            operand_region: None,
            base_label: None,
            label: None,
        };
        let operand = LifetimeProjection { operand_region: Some(9), ..declared };
        assert_eq!(BTreeSet::from([operand, declared]).len(), 1);
        let mut deref = Edge::Deref { reference: operand.reference, projection: operand };
        deref.rename_projection(declared, LifetimeProjection { label: Some(ProjectionLabel::Future), ..declared });
        let Edge::Deref { projection, .. } = deref else { unreachable!() };
        assert_eq!(projection.label, Some(ProjectionLabel::Future));
        assert_eq!(projection.operand_region, Some(9));
    }
}
