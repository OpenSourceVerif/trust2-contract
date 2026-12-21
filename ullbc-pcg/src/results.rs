use crate::{Capability, Edge, EvalStmtPhase, Graph, LifetimeProjection, Place};
use charon_lib::{ast::LocalId, ullbc_ast as u};
use serde::Serialize;
use std::fmt;

/// Statement index equal to the block's statement count denotes its terminator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Location {
    pub block: u::BlockId,
    pub statement_index: usize,
}
impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bb{}:{}", self.block.index(), self.statement_index)
    }
}

/// Semantic source of a capability transition, retained in exported traces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CapabilityReason {
    TriplePostcondition,
    PrepareWrite,
    PrepareExclusive,
    ControlFlowJoin,
    /// MIR-PCG's Weaken with for_storage_dead on an incoming edge.
    StorageDead,
    DerefExpansion,
    DowngradeExpansionRead,
    CollapseDeref,
    RestoreUnblocked,
    /// The raw capability write after MIR-PCG's owned collapse iteration.
    RestoreAfterOwnedCollapse,
    DeadReference,
    LabelOldValue,
    TwoPhaseActivation,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Action {
    /// Owned-PCG repacking operations. Their field sets come from the type declaration.
    Expand {
        base: Place,
        fields: Vec<Place>,
        capability: Capability,
    },
    Collapse {
        base: Place,
        fields: Vec<Place>,
        capability: Capability,
    },
    Require {
        place: Place,
        capability: Capability,
    },
    SetCapability {
        place: Place,
        from: Option<Capability>,
        to: Option<Capability>,
        reason: CapabilityReason,
    },
    Allocate {
        local: LocalId,
    },
    Deallocate {
        local: LocalId,
    },
    AddEdge {
        edge: Edge,
        /// A new borrow initializes its destination reference from W to E.
        /// Moving or restoring an existing edge does not initialize it.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        initializes_reference: bool,
    },
    RepackProjection {
        source: LifetimeProjection,
        target: LifetimeProjection,
        snapshot: crate::ValueSnapshot,
        field_idx: usize,
    },
    RemoveEdge {
        edge: Edge,
    },
    LabelPlace {
        place: Place,
        snapshot: crate::ValueSnapshot,
    },
    MoveProjectedValue {
        place: Place,
        /// These operands are also moved before the first old value is labelled.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        additional_places: Vec<Place>,
        snapshot: crate::ValueSnapshot,
    },
    LabelPlaceForWrite {
        place: Place,
        snapshot: crate::ValueSnapshot,
    },
    ClearExpansionSourceLabels {
        place: Place,
    },
    LabelProjection {
        from: LifetimeProjection,
        to: LifetimeProjection,
        /// Projections with the same region index on strict postfixes.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        postfixes: Vec<LifetimeProjection>,
        /// Capability granted to the referent when completing an expansion.
        /// The reference retains R for a read and e for exclusive access.
        #[serde(skip_serializing_if = "Option::is_none")]
        deref_capability: Option<Capability>,
    },
    UpdateRawDerefCapabilities {
        pointer: crate::RawPointerPlace,
        capability: Capability,
    },
}

impl Action {
    pub(crate) fn add_edge(edge: Edge) -> Self {
        Self::AddEdge { edge, initializes_reference: false }
    }

    pub(crate) fn label_projection(from: LifetimeProjection, to: LifetimeProjection) -> Self {
        Self::LabelProjection { from, to, postfixes: Vec::new(), deref_capability: None }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct AppliedAction {
    /// Unconditional operations performed before this action, sharing its
    /// snapshot. A path condition on the action never guards this prefix.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before_action: Vec<Action>,
    /// A preceding W → E assignment postcondition, applied unconditionally
    /// before this action even when the action itself is path-conditional.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_initialization: Option<Place>,
    /// An edge removal only executes on paths where that edge exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<crate::ValidityConditions>,
    pub action: Action,
    pub after: Graph,
}
#[derive(Clone, Debug, Serialize)]
pub struct PhaseResult {
    pub phase: EvalStmtPhase,
    pub before: Graph,
    pub borrowck_queries: Vec<BorrowckQuery>,
    pub actions: Vec<AppliedAction>,
    pub after: Graph,
}
#[derive(Clone, Debug, Serialize)]
pub struct ErasedReadResult {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_place_mention: bool,
    pub mir_origin: (usize, usize),
    pub mir_local: usize,
    pub local: Option<LocalId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projected_place: Option<Place>,
    pub loans_before: Vec<usize>,
    pub phases: Vec<PhaseResult>,
}
#[derive(Clone, Debug, Serialize)]
pub struct FoldedLoopHeaderResult {
    pub mir_origin: (usize, usize),
    pub real_target: usize,
    pub loans_before: Vec<usize>,
    pub phases: Vec<PhaseResult>,
}
#[derive(Clone, Debug, Serialize)]
pub struct PointResult {
    /// Executed once after joining incoming paths, before any retained operation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folded_loop_header: Option<FoldedLoopHeaderResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callee: Option<crate::CallTarget>,
    pub location: Location,
    /// These transfers precede the initial graph of the retained ULLBC operation.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub erased_reads: Vec<ErasedReadResult>,
    pub initial: Graph,
    pub phases: Vec<PhaseResult>,
    pub live_references_after: Vec<LocalId>,
    pub loans_before: Vec<usize>,
    pub loans_after: Vec<usize>,
}
impl PointResult {
    pub fn phase(&self, phase: EvalStmtPhase) -> &PhaseResult {
        self.phases
            .iter()
            .find(|p| p.phase == phase)
            .expect("all four phases are recorded")
    }
    pub fn after(&self) -> &Graph {
        &self.phase(EvalStmtPhase::PostMain).after
    }
    pub fn actions(&self) -> impl Iterator<Item = &AppliedAction> {
        self.folded_loop_header.iter().flat_map(|h| &h.phases)
            .chain(self.erased_reads.iter().flat_map(|r| &r.phases))
            .chain(&self.phases)
            .flat_map(|p| &p.actions)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LocalInfo {
    pub id: LocalId,
    pub name: Option<String>,
    pub fields: Vec<FieldInfo>,
    /// Extra free lifetime projections of this whole value. An outer reference
    /// continues to use the existing reference-region binding.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub type_regions: Vec<TypeRegionBinding>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TypeRegionBinding {
    pub body_region: charon_lib::ast::RegionId,
    pub compiler_region: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum LayoutProjection {
    /// The typed child of an owning box, independent of rustc loan regions.
    #[serde(rename = "box_deref")]
    BoxDeref(()),
    #[serde(rename = "index")]
    Field(charon_lib::ast::FieldId),
    #[serde(rename = "variant")]
    Downcast(charon_lib::ast::VariantId),
    /// A MIR dynamic index. Its children are selected by one index local.
    #[serde(rename = "dynamic_index")]
    DynamicIndex(charon_lib::ast::LocalId),
    #[serde(rename = "constant_index")]
    ConstantIndex { offset: u64, min_length: u64, from_end: bool },
    #[serde(rename = "subslice")]
    Subslice { from: u64, to: u64, from_end: bool },
}
impl LayoutProjection {
    pub(crate) fn is_index(self) -> bool {
        matches!(self, Self::DynamicIndex(_) | Self::ConstantIndex { .. } | Self::Subslice { .. })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FieldInfo {
    /// Visible lifetime slots of an aggregate field or a downcast place.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub type_regions: Vec<charon_lib::ast::RegionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<charon_lib::ast::RegionId>,
    /// Rigid `'static` in a field declaration, distinct from any inferred RegionVid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub static_region: Option<charon_lib::ast::RegionId>,
    pub parent: Place,
    #[serde(flatten)]
    pub projection: LayoutProjection,
    pub name: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub strings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub byte_strings: Vec<Vec<u8>>,
    pub arguments: Vec<LocalId>,
    pub return_place: Place,
    pub locals: Vec<LocalInfo>,
    pub loans: Vec<AnalysisLoan>,
    /// Shared reborrows of *(&T) omitted by rustc BorrowSet::ignore_borrow.
    pub unindexed_shared_reborrows: Vec<Location>,
    /// ULLBC reference locals mapped to the original rustc RegionVids.
    pub reference_regions: Vec<charon_lib::ast::BorrowckReferenceRegion>,
    pub outlives: Vec<charon_lib::ast::BorrowckOutlives>,
    pub points: Vec<PointResult>,
    pub blocks: Vec<BlockResult>,
}
#[derive(Clone, Debug, Serialize)]
pub struct AnalysisLoan {
    pub id: usize,
    pub reserve: Location,
    pub borrowed: Place,
    pub assigned: charon_lib::ast::LocalId,
    pub kind: crate::BorrowKind,
    pub region: usize,
}
impl Analysis {
    pub fn at(&self, location: Location) -> Option<&PointResult> {
        self.points.iter().find(|point| point.location == location)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum ErrorKind {
    Unsupported,
    InvalidInput,
    CapabilityUnavailable,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnalysisError {
    pub location: Option<Location>,
    pub kind: ErrorKind,
    pub phase: Option<EvalStmtPhase>,
    pub message: String,
}
impl AnalysisError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            location: None,
            phase: None,
            kind,
            message: message.into(),
        }
    }
    pub(crate) fn at(mut self, location: Location) -> Self {
        self.location = Some(location);
        self
    }
}
impl fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(location) = self.location {
            write!(f, "{location}: ")?;
        }
        if let Some(phase) = self.phase {
            write!(f, "{phase:?}: ")?;
        }
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}
impl std::error::Error for AnalysisError {}

#[derive(Clone, Debug, Serialize)]
pub struct Incoming {
    /// None identifies the function entry, including when bb0 has a backedge.
    pub predecessor: Option<u::BlockId>,
    /// Actions on erased MIR points, followed by repacking or weakening for this predecessor.
    /// The predecessor's block exit is the graph before these actions.
    pub actions: Vec<AppliedAction>,
}
#[derive(Clone, Debug, Serialize)]
pub struct BlockResult {
    /// Original exceptional successor, excluded from normal-flow PCG transfer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwind: Option<u::BlockId>,
    pub incoming: Vec<Incoming>,
    pub block: u::BlockId,
    pub successors: Vec<u::BlockId>,
    pub entry: Graph,
    pub exit: Graph,
}
/// Reason call-edge actions used deterministic ULLBC insertion order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum CallOrderFallback {
    ConstantOperand,
    NonUniquePointOrigin,
    NonUniqueLocalOrigin,
    NonUniqueArgument,
    UnmappedProjection,
}

#[derive(Clone, Debug, Serialize)]
pub enum BorrowckQuery {
    CallOrderFallback { reason: CallOrderFallback },
    ProjectionOutlives { from: LifetimeProjection, to: LifetimeProjection, result: bool },
    StringOutlives { from: crate::StringProjection, to: LifetimeProjection, result: bool },
    ConstantOutlives { from: crate::ConstantProjection, to: LifetimeProjection, result: bool },
    LoanInScope {
        loan: usize,
        location: Location,
        result: bool,
    },
    Outlives {
        from: LocalId,
        to: LocalId,
        result: bool,
    },
}
