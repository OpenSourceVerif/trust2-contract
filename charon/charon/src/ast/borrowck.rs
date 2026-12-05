//! Compiler facts adapted to the final ULLBC after normal transformations.
//! Adapted points and locals use ULLBC identities. Raw call and Polonius facts
//! use their original MIR locations. Compiler region numbers inhabit a separate
//! namespace from `Region::Body`.
pub const PRE_STRUCTURE_BORROWCK_STAGE: &str = "ullbc-pre-structure-borrowck-v2";
pub const FINAL_ULLBC_BORROWCK_STAGE: &str = "ullbc-final-borrowck-v2";

use crate::ast::*;
use crate::ullbc_ast::{BlockId, ExprBody};
use derive_generic_visitor::{Drive, DriveMut, DriveTwo};
use serde::{Deserialize, Serialize};
use serde_state::{DeserializeState, SerializeState};

/// rustc allocates the universal `'static` region before every other NLL region.
pub const NLL_STATIC_REGION_VID: usize = 0;

#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    SerializeState,
    DeserializeState,
    Drive,
    DriveMut,
    DriveTwo,
)]
#[serde_state(stateless)]
pub struct BorrowckData {
    pub schema_version: usize,
    pub producer: String,
    pub stage: String,
    pub bodies: Vec<BodyBorrowckInfo>,
}
#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BodyBorrowckInfo {
    pub function_id: FunDeclId,
    /// Explicit reason when the compiler adapter cannot represent this body.
    pub unsupported: Option<String>,
    /// Detect accidental use with a body modified after extraction.
    pub body_fingerprint: String,
    pub loans: Vec<BorrowckLoan>,
    pub points: Vec<BorrowckPoint>,
    pub reference_regions: Vec<BorrowckReferenceRegion>,
    /// Evaluated NLL outlives relation, restricted to the exported regions and
    /// optionally the universal `'static` anchor for inferred type arguments.
    pub outlives: Vec<BorrowckOutlives>,
    /// Local indices in the borrow-checking MIR, indexed by the current ULLBC local.
    /// A local introduced by Charon has no original MIR index.
    #[serde(default)]
    pub mir_locals: Vec<Option<usize>>,
    /// Free region occurrences inside each local's type, in addition to the
    /// outermost reference already recorded by `reference_regions`.
    #[serde(default)]
    pub nested_type_regions: Vec<BorrowckTypeRegion>,
    #[serde(default)]
    pub polonius: Option<BodyPoloniusFacts>,
    /// Raw MIR call signatures, indexed by the surviving point's MIR origin.
    #[serde(default)]
    pub call_signatures: Vec<BorrowckCallSignature>,
    /// Assignments from a MIR unevaluated promoted constant, keyed by the original operation.
    #[serde(default)]
    pub promoted_constants: Vec<BorrowckPromotedConstant>,
    /// Assignments from a MIR scalar reference to immutable static storage.
    #[serde(default)]
    pub static_constants: Vec<BorrowckStaticConstant>,
    /// Original MIR string slices and their inference regions. The operand
    /// index is None for a direct assignment, or the actual call argument.
    #[serde(default)]
    pub string_operands: Vec<((usize, usize), Option<usize>, usize)>,
    /// MIR program points on a contracted ULLBC branch, in execution order.
    #[serde(default)]
    pub edge_checkpoints: Vec<BorrowckEdgeCheckpoints>,
    /// Root locals live before a MIR Goto, FalseEdge, or call translated to a panic abort.
    /// Local numbers are from the borrow-checking MIR and survive ULLBC renumbering.
    #[serde(default)]
    pub mir_nll_live_locals: Vec<((usize, usize), Vec<usize>)>,
    /// Order of the original allocated locals when all storage states agree.
    /// The flag identifies unit, never, or completely unmentioned temporary slots.
    /// Each remains a single leaf even if Charon removes its local declaration.
    #[serde(default)]
    pub mir_allocated_local_order: Vec<((usize, usize), Vec<(usize, bool)>)>,
    /// Borrow-checking types on direct field moves. MIR may attach a different
    /// inference region to a field use than to the field of its local declaration.
    #[serde(default)]
    pub mir_field_moves: Vec<BorrowckFieldMove>,
    /// Region variables of capture fields as typed at an executable MIR use.
    /// All coordinates refer to the original borrow-checking body.
    #[serde(default)]
    pub mir_capture_uses: Vec<BorrowckCaptureUse>,
    /// Empty MIR false-unwind terminators with unchanged loan scope and no
    /// invalidations. A Charon merge records the surviving block only when
    /// the erased terminator was its shared natural-loop header.
    #[serde(default)]
    pub empty_false_unwinds: Vec<BorrowckFalseUnwind>,
    /// Original MIR loop heads enclosing blocks that can be contracted into an edge.
    #[serde(default)]
    pub mir_checkpoint_loop_heads: Vec<(usize, Vec<usize>)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckFalseUnwind {
    pub mir_block: usize,
    pub real_target: usize,
    pub before: Vec<usize>,
    pub folded_into: Option<BlockId>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckCaptureUse {
    pub mir_origin: (usize, usize),
    pub mir_local: usize,
    /// Prefix from the root through the selected closure field, inclusive.
    pub path: Vec<MirPlaceStep>,
    pub operand_regions: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
#[cfg_attr(feature = "charon_on_charon", charon::variants_prefix("MirPlace"))]
pub enum MirPlaceStep {
    Deref,
    Field(usize),
    Downcast(usize),
    Index(usize),
    ConstantIndex { offset: u64, min_length: u64, from_end: bool },
    Subslice { from: u64, to: u64, from_end: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckFieldMove {
    pub mir_origin: (usize, usize),
    pub mir_local: usize,
    /// Field indices from the local down to the moved place, excluding dereferences and downcasts.
    pub field_path: Vec<usize>,
    pub operand_regions: Vec<usize>,
    /// Loans whose region outlives at least one use region under NLL.
    /// The consumer intersects these ids with the loans in scope at its query point.
    pub nll_loans: Vec<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckEdgeCheckpoints {
    pub from: BlockId,
    pub to: BlockId,
    pub points: Vec<BorrowckCheckpoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckCheckpoint {
    pub mir_origin: (usize, usize),
    pub before: Vec<usize>,
    pub terminator: bool,
}

/// The ordered compiler regions of a promoted operand's own type, in the
/// enclosing function. These can differ from the assigned local's regions.
#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckPromotedConstant {
    pub mir_origin: (usize, usize),
    pub global: GlobalDeclId,
    pub promoted: usize,
    pub regions: Vec<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckStaticConstant {
    pub mir_origin: (usize, usize),
    pub global: GlobalDeclId,
    pub regions: Vec<usize>,
}

/// Region projection slots for one raw MIR Call, independent of ULLBC passes.
#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckCallSignature {
    pub mir_origin: (usize, usize),
    /// Either `callee-signature` or `caller-outlives` for an indirect call.
    pub source: String,
    pub unsupported: Option<String>,
    pub inputs: Vec<Vec<BorrowckCallArgRegion>>,
    pub output: Vec<usize>,
    /// Every proven parameter-to-parameter/return relation, before filtering
    /// destinations by parameter variance.
    pub outlives: Vec<BorrowckCallOutlives>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckCallArgRegion {
    pub region: usize,
    pub invariant: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckCallOutlives {
    pub from_arg: usize,
    pub from_slot: usize,
    /// None identifies the return place; otherwise this is a MIR argument index.
    pub to_arg: Option<usize>,
    pub to_slot: usize,
}

/// Polonius uses the compiler region and loan IDs of this body. Repeated point
/// states are interned, including those for MIR operations erased by Charon.
#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BodyPoloniusFacts {
    pub algorithm: String,
    /// Def-path of the actual rustc body, including closure and const bodies.
    #[serde(default)]
    pub mir_body: String,
    /// Ordered distinct regions carried by each MIR local's value. A
    /// non-inference region has no numeric RegionVid and remains explicit.
    #[serde(default)]
    pub local_regions: Vec<Vec<Option<usize>>>,
    #[serde(default)]
    pub loan_regions: Vec<usize>,
    pub states: Vec<PoloniusState>,
    pub locations: Vec<PoloniusMirPoint>,
    pub outlives: Vec<BorrowckOutlives>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct PoloniusState {
    /// Rustc Borrows scope at this same boundary, distinct from loans_live.
    #[serde(default)]
    pub borrows_scope: Vec<usize>,
    pub origin_live: Vec<usize>,
    pub loans_live: Vec<usize>,
    pub origin_contains_loan: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct PoloniusPoint {
    pub start: usize,
    pub mid: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct PoloniusMirPoint {
    pub mir_origin: (usize, usize),
    pub start: usize,
    pub mid: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckTypeRegion {
    pub local: LocalId,
    /// Child type indices: the referent/element is child 0, tuple components
    /// and generic type arguments use their respective declaration order.
    /// An associated type numbers its trait arguments before its own arguments.
    pub type_arguments: Vec<usize>,
    /// Reference lifetime (slot 0), or index among the node's lifetime arguments.
    /// An associated type numbers trait lifetimes before its own lifetimes.
    pub region_argument: usize,
    /// RegionVid in this function's borrow-checking MIR.
    pub region: usize,
}
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    SerializeState,
    DeserializeState,
    Drive,
    DriveMut,
    DriveTwo,
)]
#[serde_state(stateless)]
pub struct BorrowckLocation {
    pub block: BlockId,
    pub statement_index: usize,
}
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    SerializeState,
    DeserializeState,
    Drive,
    DriveMut,
    DriveTwo,
)]
#[serde_state(stateless)]
pub struct BorrowckLoan {
    pub id: usize,
    pub reserve: BorrowckLocation,
    pub borrowed: LocalId,
    pub assigned: LocalId,
    pub is_mutable: bool,
    pub region: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct ErasedLocalRead {
    pub mir_origin: (usize, usize),
    pub mir_local: usize,
    /// None only for an unused unit slot eliminated by Charon.
    pub local: Option<LocalId>,
    /// Ordered projection path on the translated local. Old and plain-local
    /// reads have an empty path.
    #[serde(default)]
    pub projections: Vec<ErasedPlaceProjection>,
    /// The loan set at this read, which can differ from the next retained operation.
    pub before: Vec<usize>,
    /// A MIR PlaceMention keeps the local live without requiring read permission.
    /// Earlier exports recorded only FakeRead here.
    #[serde(default)]
    pub is_place_mention: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
#[cfg_attr(feature = "charon_on_charon", charon::variants_prefix("ErasedRead"))]
pub enum ErasedPlaceProjection {
    Deref,
    AdtField {
        type_id: TypeDeclId,
        variant: Option<VariantId>,
        field: FieldId,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub struct BorrowckPoint {
    pub location: BorrowckLocation,
    /// True for inserted operations with no loan effect (storage markers and
    /// unit initialization). Both sets equal the before-state at the insertion
    /// boundary; locations always name the final ULLBC.
    pub synthetic: bool,
    /// rustc Borrows state before/after the primary effect, NOT PCG phases.
    pub before: Vec<usize>,
    pub after: Vec<usize>,
    /// Block and operation index in the exact rustc borrow-checking body.
    /// A synthetic operation has no MIR origin. CFG rewrites carry this identity.
    #[serde(default)]
    pub mir_origin: Option<(usize, usize)>,
    /// Normal target in the original MIR of a Goto or FalseEdge terminator.
    #[serde(default)]
    pub mir_goto_target: Option<usize>,
    /// Interned DatafrogOpt states. Synthetic no-effect operations use their
    /// insertion boundary for both states. Actual MIR operations retain both.
    #[serde(default)]
    pub polonius: Option<PoloniusPoint>,
    /// Reference locals used by MIR FakeRead operations erased immediately before
    /// this operation. They affect backwards liveness across the boundary.
    #[serde(default)]
    pub erased_reads_before: Vec<LocalId>,
    /// Ordered MIR FakeRead and local PlaceMention operations at this boundary.
    #[serde(default)]
    pub erased_local_reads: Vec<ErasedLocalRead>,
    /// Loans activated by rustc at this program point (prior to operand effects).
    #[serde(default)]
    pub activates: Vec<usize>,
    /// Interpretation of an original MIR pointer-metadata operation. ULLBC
    /// represents the fake pointer as a shared raw pointer and a metadata
    /// read as a field copy, regardless of how MIR accesses its operand.
    /// Also records when rustc proves an associated-type borrow has a sized
    /// referent even though its layout remains symbolic in ULLBC.
    #[serde(default)]
    pub pointer_metadata: Option<MirPointerMetadata>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Drive, DriveMut, DriveTwo)]
pub enum MirPointerMetadata {
    FakeRawPointer,
    CopyPointer,
    MovePointer,
    SizedAssociatedBorrow,
}
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    SerializeState,
    DeserializeState,
    Drive,
    DriveMut,
    DriveTwo,
)]
#[serde_state(stateless)]
pub struct BorrowckReferenceRegion {
    pub local: LocalId,
    pub region: usize,
}
#[derive(
    Clone,
    Debug,
    Serialize,
    Deserialize,
    SerializeState,
    DeserializeState,
    Drive,
    DriveMut,
    DriveTwo,
)]
#[serde_state(stateless)]
pub struct BorrowckOutlives {
    pub longer: usize,
    pub shorter: usize,
}

/// Versioned, deterministic FNV-1a checksum of the complete, non-deduplicated
/// serialized body. This is an accidental-staleness check, not authentication.
pub fn borrowck_body_fingerprint(body: &ExprBody) -> String {
    let mut bytes = Vec::new();
    body.serialize_state(&(), &mut serde_json::Serializer::new(&mut bytes))
        .expect("serializing a ULLBC body to memory");
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    format!("fnv1a64-v1:{hash:016x}")
}
