//! Domain Algebraic Data Types (ADTs) modeling the compilation and verification pipeline.

use cargo_verify::whyml_verify::CrateVerification;
use charon_lib::trace::{MirHostBody, MirSpecBody, TraceSpan};
use serde::{Deserialize, Serialize};

/// Compilation input target requested by the user or CLI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompileTarget {
    /// Live Rust source edited in the open-world playground.
    InlineSource {
        /// Rust source code (`src/lib.rs`).
        code: Box<str>,
    },
    /// Existing Cargo package inside the repository workspace.
    WorkspacePackage {
        /// Path to `Cargo.toml` relative to the repository root.
        manifest_path: Box<str>,
    },
}

/// Curated exploration case or workspace package offered in the explorer selector.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum PresetEntry {
    /// Standalone `.rs` showcase file from `pipeline-viz/cases/`.
    Case {
        /// Stable case slug.
        slug: Box<str>,
        /// Human-readable case title.
        title: Box<str>,
        /// Short architectural phenomenon highlighted by this case.
        summary: Box<str>,
        /// Highlighted stage or verification behavior tag.
        focus: Box<str>,
        /// Full Rust source code.
        code: Box<str>,
    },
    /// Existing Cargo package in the repository.
    Package {
        /// Display name of the package.
        name: Box<str>,
        /// Relative path to `Cargo.toml`.
        manifest_path: Box<str>,
        /// Entry source preview (`src/lib.rs` or `src/main.rs`).
        code_preview: Box<str>,
    },
}

/// Identifier of a pipeline stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageKind {
    /// Surface Rust and proc-macro expansion.
    Source,
    /// `mir_promoted` specification extraction, host erasure, and `mir_borrowck` split/reunite.
    Mir,
    /// Initial and normalized ULLBC CFGs with `rustc` borrow-set migration (Slide P5).
    Ullbc,
    /// Pre-structure `ULLBC-PCG` 4-phase capability solver and anchor placement (Slides P4/P6/P7).
    Pcg,
    /// Reconstructed structured LLBC AST.
    Llbc,
    /// WhyML `MlwFile` parse tree and formatted `.mlw`.
    Whyml,
    /// Why3 `split_vc` obligations and SMT proof certificates.
    Verify,
}

/// Severity level of a structured compiler diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagLevel {
    /// Fatal compilation or legality error.
    Error,
    /// Compiler warning.
    Warning,
    /// Secondary note or help message.
    Note,
}

/// Structured diagnostic emitted by `rustc`, `charon-driver`, or `cargo-verify`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompilerDiag {
    /// Error, warning, or note severity.
    pub level: DiagLevel,
    /// Optional `rustc` error code (e.g. `E0382`, `E0502`).
    pub code: Option<Box<str>>,
    /// Primary diagnostic summary message.
    pub message: Box<str>,
    /// Primary source span in the crate, if available.
    pub span: Option<TraceSpan>,
    /// Inline label attached to the primary span.
    pub label: Option<Box<str>>,
    /// Full human-readable rendered diagnostic snippet.
    pub rendered: Box<str>,
}

/// Discriminated union outcome of executing a single pipeline stage.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StageOutcome<T> {
    /// Stage succeeded and produced its typed artifact.
    Ready {
        /// Wall-clock stage duration in milliseconds.
        duration_ms: u64,
        /// Non-fatal warnings emitted during this stage.
        diagnostics: Box<[CompilerDiag]>,
        /// Strongly-typed stage output.
        data: T,
    },
    /// Stage failed with errors, optionally preserving partial artifacts (such as pre-borrowck MIR).
    Failed {
        /// Wall-clock stage duration in milliseconds.
        duration_ms: u64,
        /// Summary error message.
        error: Box<str>,
        /// Structured compiler diagnostics.
        diagnostics: Box<[CompilerDiag]>,
        /// Partial typed artifact recovered prior to failure, if available.
        partial: Option<T>,
    },
    /// Stage did not run because an earlier stage failed.
    Blocked {
        /// Upstream stage whose failure prevented execution.
        upstream: StageKind,
    },
}

/// Single Rust source file belonging to the target crate.
#[derive(Debug, Clone, Serialize)]
pub struct SourceFile {
    /// Relative file path (e.g. `src/lib.rs`).
    pub path: Box<str>,
    /// UTF-8 Rust source text.
    pub content: Box<str>,
}

/// Stage 1 artifact: surface Rust source and real proc-macro expansion.
#[derive(Debug, Clone, Serialize)]
pub struct SourceStage {
    /// Crate name.
    pub crate_name: Box<str>,
    /// Local source files in the crate.
    pub files: Box<[SourceFile]>,
    /// Output of `rustc -Zunpretty=expanded` with `trust2-contract/verify` enabled, if macro
    /// expansion succeeded.
    pub expanded_rust: Option<Box<str>>,
}

/// Host MIR body paired with its downstream Charon `FunDeclId` index when translation succeeded.
#[derive(Debug, Clone, Serialize)]
pub struct LinkedMirHost {
    /// Downstream `FunDeclId` index (`u32`) in ULLBC/LLBC, if reached.
    pub fun_id: Option<u32>,
    /// Pre- and post-erasure MIR blocks, locals, and extracted specification sites.
    #[serde(flatten)]
    pub mir: MirHostBody,
}

/// Stage 2 artifact: `spec_mir` extraction, host MIR erasure, and pure spec stashing.
#[derive(Debug, Clone, Serialize)]
pub struct MirStage {
    /// Crate name.
    pub crate_name: Box<str>,
    /// Host program MIR bodies before and after specification erasure.
    pub host_bodies: Box<[LinkedMirHost]>,
    /// Stashed pure specification MIR bodies (`#[precondition]`, `forall!`, `TypeInvariant`, ...).
    pub spec_bodies: Box<[MirSpecBody]>,
}

/// Variable declaration in a ULLBC or LLBC function/spec body.
#[derive(Debug, Clone, Serialize)]
pub struct IrLocal {
    /// 0-based `LocalId` (`_0` is the return slot).
    pub index: u32,
    /// User-facing variable name, if present.
    pub name: Option<Box<str>>,
    /// Role of this local (`return`, `arg`, or `tmp`).
    pub role: &'static str,
    /// Pretty-printed Charon type.
    pub ty: Box<str>,
    /// Declaration span.
    pub span: Option<TraceSpan>,
}

/// Compact badge linking a ULLBC point, CFG edge, or reconstructed LLBC position to a PCG anchor.
#[derive(Debug, Clone, Serialize)]
pub struct PcgAnchorRef {
    /// 0-based anchor identifier within the function.
    pub anchor_id: u32,
    /// Short alphabetic marker (`A`, `B`, ..., `AA`) matching PPT Slide 6 notation.
    pub code: Box<str>,
    /// Semantic action category (`expand`, `collapse`, `borrow`, `resolve`).
    pub kind: &'static str,
    /// Concise human-readable summary (`Expand p → {p.x, p.y}`, `Resolve r|'0`, ...).
    pub summary: Box<str>,
}

/// Per-point `rustc` NLL borrow-checker scope record adapted to a ULLBC operation (Slide P5).
#[derive(Debug, Clone, Serialize)]
pub struct BorrowPointView {
    /// `true` when inserted by a ULLBC micro-pass with no loan effect (e.g. `StorageLive`),
    /// inheriting the boundary's `before` set (`{bw0} → {bw0}`).
    pub synthetic: bool,
    /// Active `rustc` loan IDs (`bw0`, `bw1`, ...) before the operation's primary effect.
    pub loans_before: Box<[u32]>,
    /// Active `rustc` loan IDs (`bw0`, `bw1`, ...) after the operation's primary effect.
    pub loans_after: Box<[u32]>,
    /// Loan ID reserved at this exact assignment (`bw{id}`), if any.
    pub reserved_loan: Option<u32>,
}

/// Single `rustc` loan entry adapted to ULLBC coordinates.
#[derive(Debug, Clone, Serialize)]
pub struct LoanView {
    /// `rustc` loan index (`bw0`, `bw1`, ...).
    pub id: u32,
    /// Basic block of the reservation assignment in this CFG.
    pub block: u32,
    /// Statement index of the reservation assignment within `block`.
    pub statement_index: u32,
    /// Borrowed root `LocalId` index.
    pub borrowed_local: u32,
    /// Assigned reference `LocalId` index.
    pub assigned_local: u32,
    /// Formatted borrowed place (`p.x`, `x`, `(*r)`).
    pub borrowed_place: Box<str>,
    /// Formatted destination reference place (`r`, `_6`).
    pub assigned_place: Box<str>,
    /// `true` for `&mut`, `false` for shared `&`.
    pub is_mutable: bool,
    /// `rustc` NLL region variable index (`'?region`).
    pub region: u32,
}

/// Binding from a ULLBC reference local to its `rustc` NLL region variable.
#[derive(Debug, Clone, Serialize)]
pub struct RefRegionView {
    /// Reference `LocalId` index.
    pub local: u32,
    /// User-visible variable name, if present.
    pub local_name: Option<Box<str>>,
    /// `rustc` NLL region variable index (`'?region`).
    pub region: u32,
}

/// Evaluated NLL outlives pair (`'?longer : '?shorter`) exported from `rustc`.
#[derive(Debug, Clone, Serialize)]
pub struct OutlivesEdgeView {
    /// Longer-lived `rustc` region variable index.
    pub longer: u32,
    /// Shorter-lived `rustc` region variable index.
    pub shorter: u32,
}

/// Function-level `rustc` borrow-checker metadata attached to an initial or normalized ULLBC CFG.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CfgBorrowckView {
    /// Complete loan reservations and per-point scope sets aligned to this ULLBC CFG.
    Adapted {
        /// Adapter stage identifier (`ullbc-after-mir-translation` or `ullbc-pre-structure-borrowck-v2`).
        stage: Box<str>,
        /// Reserved loans in this function.
        loans: Box<[LoanView]>,
        /// Reference locals and their `rustc` NLL region variables.
        ref_regions: Box<[RefRegionView]>,
        /// Evaluated outlives pairs (`'?longer : '?shorter`).
        outlives: Box<[OutlivesEdgeView]>,
    },
    /// Borrowck adaptation explicitly marked unsupported for this body.
    Unsupported {
        /// Adapter stage identifier.
        stage: Box<str>,
        /// Reason reported by `charon-driver` or `transform::borrowck::audit`.
        reason: Box<str>,
    },
}

/// Outgoing control-flow edge from a ULLBC basic block terminator.
#[derive(Debug, Clone, Serialize)]
pub struct CfgEdge {
    /// Target basic block index.
    pub to_block: u32,
    /// Edge condition or transition label (`goto`, `true`, `false`, `unwind`, `call ->`, ...).
    pub label: Box<str>,
    /// Semantic edge kind (`normal`, `branch`, `unwind`).
    pub kind: &'static str,
    /// Semantic PCG anchors attached to this CFG transition edge (e.g. `bb2 → bb3` join `Expand`).
    pub pcg_anchors: Box<[PcgAnchorRef]>,
}

/// Typed ULLBC statement inside a CFG basic block.
#[derive(Debug, Clone, Serialize)]
pub struct UllbcStmtView {
    /// Statement index within the block.
    pub index: u32,
    /// Discriminant tag (`assign`, `storage_live`, `storage_dead`, `place_mention`, `assert`, ...).
    pub kind: &'static str,
    /// Formatted statement text using Charon's `FmtCtx`.
    pub text: Box<str>,
    /// Originating Rust source span.
    pub span: Option<TraceSpan>,
    /// Adapted `rustc` NLL borrow scope before/after this statement, if available.
    pub borrow_point: Option<BorrowPointView>,
    /// Semantic PCG anchors firing at this statement.
    pub pcg_anchors: Box<[PcgAnchorRef]>,
}

/// Typed ULLBC block terminator.
#[derive(Debug, Clone, Serialize)]
pub struct UllbcTermView {
    /// Discriminant tag (`goto`, `switch`, `call`, `drop`, `assert`, `contract_assert`, `quant`, `return`, `abort`).
    pub kind: &'static str,
    /// Formatted terminator text.
    pub text: Box<str>,
    /// Referenced `SpecClosureId` if this terminator is `ContractAssert` or `Quant`.
    pub spec_closure_id: Option<u32>,
    /// Outgoing CFG edges.
    pub edges: Box<[CfgEdge]>,
    /// Originating Rust source span.
    pub span: Option<TraceSpan>,
    /// Adapted `rustc` NLL borrow scope before/after this terminator, if available.
    pub borrow_point: Option<BorrowPointView>,
    /// Semantic PCG anchors firing at this terminator.
    pub pcg_anchors: Box<[PcgAnchorRef]>,
}

/// Single basic block in a ULLBC CFG.
#[derive(Debug, Clone, Serialize)]
pub struct UllbcBlockView {
    /// `BlockId` index (`bb0`, `bb1`, ...).
    pub id: u32,
    /// Sequential statements in the block.
    pub statements: Box<[UllbcStmtView]>,
    /// Block terminator and outgoing edges.
    pub terminator: UllbcTermView,
}

/// Complete ULLBC control-flow graph for a body.
#[derive(Debug, Clone, Serialize)]
pub struct UllbcCfg {
    /// Local variable declarations (`_0`, arguments, temporaries).
    pub locals: Box<[IrLocal]>,
    /// Contiguous CFG basic blocks.
    pub blocks: Box<[UllbcBlockView]>,
    /// Adapted `rustc` borrow-checker metadata for this CFG snapshot, if present.
    pub borrowck: Option<CfgBorrowckView>,
}

/// Captured host expression bound into a `SpecClosure`.
#[derive(Debug, Clone, Serialize)]
pub struct SpecCaptureView {
    /// Target `LocalId` inside the unpacked `SpecClosure` body.
    pub spec_local: u32,
    /// Name of the local inside the spec body, if any.
    pub spec_local_name: Option<Box<str>>,
    /// Formatted host `Rvalue` expression captured at the specification site.
    pub host_rvalue: Box<str>,
}

/// Extracted `SpecClosure` attached to a function or inline assertion/quantifier.
#[derive(Debug, Clone, Serialize)]
pub struct UllbcSpecClosureView {
    /// Optional `SpecClosureId` when stored in `TranslatedCrate::spec_closures`.
    pub id: Option<u32>,
    /// Role (`precondition`, `postcondition`, `contract_assert`, `contract_assume`, `forall`, `exists`).
    pub role: &'static str,
    /// Source span of the specification body.
    pub span: Option<TraceSpan>,
    /// Host captures bound into the closure environment.
    pub captures: Box<[SpecCaptureView]>,
    /// Unpacked ULLBC CFG of the specification body.
    pub cfg: Option<UllbcCfg>,
}

/// Function entry in Stage 3 comparing initial ULLBC (post-MIR) and final ULLBC (post-`collect_specs`).
#[derive(Debug, Clone, Serialize)]
pub struct UllbcFunctionView {
    /// Charon `FunDeclId` index.
    pub fun_id: u32,
    /// Full item path.
    pub name: Box<str>,
    /// Short display name.
    pub short_name: Box<str>,
    /// Formatted function signature.
    pub signature: Box<str>,
    /// True if this item in initial ULLBC was a synthetic closure method later absorbed by `collect_specs`.
    pub absorbed_spec_closure: bool,
    /// Source span of the function.
    pub span: Option<TraceSpan>,
    /// Initial ULLBC CFG right after MIR translation (before `collect_specs` & resugaring).
    pub initial_cfg: Option<UllbcCfg>,
    /// Final ULLBC CFG right before `ullbc_to_llbc` control-flow reconstruction.
    pub final_cfg: Option<UllbcCfg>,
    /// Preconditions, postconditions, and inline/quantifier `SpecClosure`s attached in final ULLBC.
    pub specs: Box<[UllbcSpecClosureView]>,
}

/// Stage 3 artifact: initial and final ULLBC milestone snapshots.
#[derive(Debug, Clone, Serialize)]
pub struct UllbcStage {
    /// Crate name.
    pub crate_name: Box<str>,
    /// Functions across initial and final ULLBC.
    pub functions: Box<[UllbcFunctionView]>,
    /// Pretty-printed final ULLBC crate text.
    pub final_pretty_text: Box<str>,
}

/// Node in a rendered Place Capability Graph (`ullbc_pcg::Graph`).
#[derive(Debug, Clone, Serialize)]
pub struct PcgNodeView {
    /// Stable node identifier within the graph snapshot.
    pub id: Box<str>,
    /// Node category (`place`, `deref_place`, `lifetime_proj`, `caller_proj`, `prev_ref`).
    pub kind: &'static str,
    /// Display label (`p: E`, `p.x: ∅`, `(*r): E`, `r|'0`).
    pub label: Box<str>,
    /// Access capability symbol (`E`, `e`, `R`, `W`, or `None` for blocked `∅` / projection).
    pub capability: Option<&'static str>,
    /// Whether this place node is currently unpacked into child field places.
    pub expanded: bool,
    /// Detailed explanation shown on hover.
    pub detail: Box<str>,
}

/// Directed edge (or binary arm of a hyperedge) in a rendered Place Capability Graph.
#[derive(Debug, Clone, Serialize)]
pub struct PcgEdgeView {
    /// Source `PcgNodeView::id`.
    pub from: Box<str>,
    /// Target `PcgNodeView::id`.
    pub to: Box<str>,
    /// Edge category (`field`, `borrow_mut`, `borrow_shared`, `deref`, `borrow_flow`, `call_abstraction`, `alias`).
    pub kind: &'static str,
    /// Edge label (`field`, `bw0: mut '?2`, `Move`, `Copy`, `call fn#1`).
    pub label: Box<str>,
    /// Optional join path condition (`bb1→bb3`) when this edge only holds along a subset of incoming paths.
    pub path_condition: Option<Box<str>>,
    /// Detailed explanation shown on hover.
    pub detail: Box<str>,
}

/// Complete typed Place Capability Graph snapshot at a single phase or action boundary.
#[derive(Debug, Clone, Serialize)]
pub struct PcgGraphView {
    /// Graph nodes (owned places, deref places, lifetime projections).
    pub nodes: Box<[PcgNodeView]>,
    /// Directed capability, borrow, expansion, and flow edges.
    pub edges: Box<[PcgEdgeView]>,
}

/// Single ordered PCG action step and its resulting post-action graph.
#[derive(Debug, Clone, Serialize)]
pub struct PcgActionStepView {
    /// Action category (`expand`, `collapse`, `require`, `set_capability`, `allocate`, `deallocate`, `add_edge`, `remove_edge`, `label_projection`).
    pub kind: &'static str,
    /// Formatted action description (`Expand p (p.x, p.y)`, `Remove Borrow &mut: {p.x} → r|'0`, ...).
    pub label: Box<str>,
    /// Optional CFG path condition (`bb1→bb3`) gating this action.
    pub path_condition: Option<Box<str>>,
    /// Optional linked semantic anchor (`A`, `B`, ...) if this action produces a key annotation.
    pub anchor_id: Option<u32>,
    /// Resulting PCG snapshot immediately after applying this action.
    pub after: PcgGraphView,
}

/// Single evaluation phase (`PreOperands`, `PostOperands`, `PreMain`, `PostMain`) at a ULLBC point (Slide P7).
#[derive(Debug, Clone, Serialize)]
pub struct PcgPhaseView {
    /// Phase key (`pre_operands`, `post_operands`, `pre_main`, `post_main`).
    pub phase: &'static str,
    /// PCG state entering this phase.
    pub before: PcgGraphView,
    /// `rustc` NLL borrow-checker queries (`LoanInScope`, `Outlives`) consulted during this phase.
    pub queries: Box<[Box<str>]>,
    /// Ordered PCG update actions executed within this phase.
    pub actions: Box<[PcgActionStepView]>,
    /// PCG state exiting this phase.
    pub after: PcgGraphView,
}

/// Complete 4-phase PCG trace for one ULLBC program point `bb[statement_index]`.
#[derive(Debug, Clone, Serialize)]
pub struct PcgPointView {
    /// Basic block index (`bb0`, `bb1`, ...).
    pub block: u32,
    /// Statement index within `block` (equals `statements.len()` for the terminator).
    pub statement_index: u32,
    /// `true` if this point is the block's terminator.
    pub is_terminator: bool,
    /// Pretty-printed ULLBC statement or terminator text.
    pub stmt_text: Box<str>,
    /// Originating Rust source span.
    pub span: Option<TraceSpan>,
    /// Active `rustc` loan IDs (`bw0`, ...) before the operation.
    pub loans_before: Box<[u32]>,
    /// Active `rustc` loan IDs (`bw0`, ...) after the operation.
    pub loans_after: Box<[u32]>,
    /// Reference locals still live after this point (computed by backward liveness, Slide P7).
    pub live_refs_after: Box<[Box<str>]>,
    /// PCG state before `PreOperands`.
    pub initial_graph: PcgGraphView,
    /// Four sequential evaluation phases (`pre_operands`, `post_operands`, `pre_main`, `post_main`).
    pub phases: Box<[PcgPhaseView]>,
}

/// Repacking and capability adjustment actions attached to an incoming CFG join edge `from_block → block` (Slide P6 & P7).
#[derive(Debug, Clone, Serialize)]
pub struct PcgIncomingView {
    /// Predecessor basic block (`None` denotes function entry into `bb0`).
    pub from_block: Option<u32>,
    /// Ordered join-adaptation actions executed along this incoming edge before entering the block.
    pub actions: Box<[PcgActionStepView]>,
}

/// Block-level PCG entry/exit fixpoint state and incoming join-edge adaptations.
#[derive(Debug, Clone, Serialize)]
pub struct PcgBlockView {
    /// Basic block index.
    pub block: u32,
    /// Normal control-flow successor blocks.
    pub successors: Box<[u32]>,
    /// Incoming edge adaptation records (`from_block → block`).
    pub incoming: Box<[PcgIncomingView]>,
    /// Joined entry PCG at the start of `block`.
    pub entry: PcgGraphView,
    /// Exit PCG after `block`'s terminator.
    pub exit: PcgGraphView,
}

/// Semantic PCG annotation (`A`, `B`, ...) tracked from pre-structure ULLBC into reconstructed LLBC (Slide P4 & P6).
#[derive(Debug, Clone, Serialize)]
pub struct PcgAnchorView {
    /// 0-based anchor identifier within the function.
    pub anchor_id: u32,
    /// Short alphabetic marker (`A`, `B`, ...).
    pub code: Box<str>,
    /// Semantic action category (`expand`, `collapse`, `borrow`, `resolve`).
    pub kind: &'static str,
    /// Human-readable annotation formula/action (`Expand p → {p.x, p.y}`, `Resolve r|'0 → restore p.x`).
    pub summary: Box<str>,
    /// ULLBC location where PCG synthesized this annotation (`bb1[0] PreOperands` or `bb2 → bb3`).
    pub ullbc_origin: Box<str>,
    /// Basic block in ULLBC (`from_block` for incoming-edge anchors).
    pub ullbc_block: u32,
    /// Optional statement index in `ullbc_block` (`None` for incoming-edge anchors).
    pub ullbc_stmt: Option<u32>,
    /// Optional target block if this anchor lives on a CFG edge `ullbc_block → edge_to_block`.
    pub edge_to_block: Option<u32>,
    /// Optional phase key (`pre_operands`, `post_main`, ...; `None` for incoming-edge anchors).
    pub phase: Option<&'static str>,
    /// Optional path condition (`bb1→bb3`).
    pub path_condition: Option<Box<str>>,
    /// Reconstructed structured LLBC placement descriptions (can have >1 when return tails duplicate, Slide P27).
    pub llbc_placements: Box<[Box<str>]>,
    /// Originating Rust source span, if associated with a statement.
    pub span: Option<TraceSpan>,
}

/// Complete `ULLBC-PCG` analysis and LLBC placement projection for a single host function.
#[derive(Debug, Clone, Serialize)]
pub struct PcgFunctionView {
    /// Per-point 4-phase traces across all reachable ULLBC operations.
    pub points: Box<[PcgPointView]>,
    /// Block entry/exit graphs and incoming CFG join-edge actions.
    pub blocks: Box<[PcgBlockView]>,
    /// Key semantic annotations (`A`, `B`, ...) mapped from ULLBC points/edges into structured LLBC.
    pub anchors: Box<[PcgAnchorView]>,
    /// Normalized ULLBC CFG annotated with `pcg_anchors` on statements, terminators, and CFG edges.
    pub annotated_ullbc: UllbcCfg,
    /// Reconstructed structured LLBC body with `LlbcStmtNode::PcgAnchor` placed at exact structural sites.
    pub anchored_llbc: Box<[LlbcStmtNode]>,
}

/// Discriminated `ULLBC-PCG` outcome for one host function in the crate.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PcgFunctionOutcome {
    /// Function lies within `ULLBC-PCG`'s supported subset and reached a fixpoint.
    Analyzed {
        /// Charon `FunDeclId` index.
        fun_id: u32,
        /// Full item path.
        name: Box<str>,
        /// Short display name.
        short_name: Box<str>,
        /// Formatted signature.
        signature: Box<str>,
        /// Function declaration span.
        span: Option<TraceSpan>,
        /// Number of `rustc` loans tracked in this function.
        loan_count: u32,
        /// Complete 4-phase PCG trace and ULLBC-to-LLBC anchor placements.
        data: PcgFunctionView,
    },
    /// Function uses constructs outside `ULLBC-PCG`'s current supported fragment; explicitly reported.
    Unsupported {
        /// Charon `FunDeclId` index.
        fun_id: u32,
        /// Full item path.
        name: Box<str>,
        /// Short display name.
        short_name: Box<str>,
        /// Formatted signature.
        signature: Box<str>,
        /// Function declaration span.
        span: Option<TraceSpan>,
        /// Explicit diagnostic from `borrowck` adaptation or `ullbc-pcg` input validation.
        reason: Box<str>,
    },
}

/// Stage 4 artifact: pre-structure `ULLBC-PCG` solver results and Slide P6 LLBC placement mapping.
#[derive(Debug, Clone, Serialize)]
pub struct PcgStage {
    /// Crate name.
    pub crate_name: Box<str>,
    /// Per-function PCG analysis outcomes for all local host functions.
    pub functions: Box<[PcgFunctionOutcome]>,
}

/// Structured recursive LLBC statement node after `ullbc_to_llbc` control-flow reconstruction.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LlbcStmtNode {
    /// Primitive or non-branching statement (`Assign`, `Call`, `Assert`, `Return`, `Break`, ...).
    Leaf {
        /// Specific LLBC statement tag (`assign`, `call`, `assert`, `return`, `drop`, `storage`, ...).
        op: &'static str,
        /// Formatted statement text.
        text: Box<str>,
        /// Source span.
        span: Option<TraceSpan>,
    },
    /// Inline `contract_assert!` / `contract_assume!` or `forall!` / `exists!` node.
    SpecOp {
        /// Specific spec tag (`contract_assert`, `contract_assume`, `forall`, `exists`).
        op: &'static str,
        /// Formatted summary header.
        text: Box<str>,
        /// Referenced `SpecClosureId`.
        spec_closure_id: u32,
        /// Source span.
        span: Option<TraceSpan>,
    },
    /// Semantic PCG annotation (`Expand`, `Collapse`, `Borrow`, `Resolve`) preserved across `ullbc_to_llbc` (Slide P6).
    PcgAnchor {
        /// 0-based anchor ID linking back to [`PcgAnchorView`].
        anchor_id: u32,
        /// Short alphabetic marker (`A`, `B`, ...).
        code: Box<str>,
        /// Semantic action category (`expand`, `collapse`, `borrow`, `resolve`).
        op: &'static str,
        /// Concise action summary.
        summary: Box<str>,
        /// Originating ULLBC program point or CFG edge (`bb1[0] PreOperands`, `bb2 → bb3`).
        ullbc_origin: Box<str>,
        /// Optional Rust source span.
        span: Option<TraceSpan>,
    },
    /// Reconstructed `if cond { then } else { else }` statement.
    If {
        /// Formatted branch condition operand.
        cond: Box<str>,
        /// `then` block statements.
        then_body: Box<[LlbcStmtNode]>,
        /// `else` block statements.
        else_body: Box<[LlbcStmtNode]>,
        /// Source span.
        span: Option<TraceSpan>,
    },
    /// Reconstructed `switch` / `match` statement.
    Switch {
        /// Formatted scrutinee operand or place.
        scrutinee: Box<str>,
        /// Labeled switch arms.
        arms: Box<[LlbcSwitchArm]>,
        /// Source span.
        span: Option<TraceSpan>,
    },
    /// Reconstructed structured `loop { ... }` body.
    Loop {
        /// Loop body statements.
        body: Box<[LlbcStmtNode]>,
        /// Source span.
        span: Option<TraceSpan>,
    },
}

/// Single arm of a structured LLBC `Switch`.
#[derive(Debug, Clone, Serialize)]
pub struct LlbcSwitchArm {
    /// Match pattern or integer values label (`0`, `Variant`, `_`).
    pub label: Box<str>,
    /// Statements in this arm.
    pub body: Box<[LlbcStmtNode]>,
}

/// Structured LLBC `SpecClosure` (precondition, postcondition, inline assert, or quantifier).
#[derive(Debug, Clone, Serialize)]
pub struct LlbcSpecView {
    /// Optional `SpecClosureId` if stored in `spec_closures`.
    pub id: Option<u32>,
    /// Role (`precondition`, `postcondition`, `contract_assert`, `contract_assume`, `forall`, `exists`, `invariant`).
    pub role: &'static str,
    /// Source span of the specification body.
    pub span: Option<TraceSpan>,
    /// Captured host expressions.
    pub captures: Box<[SpecCaptureView]>,
    /// Local declarations inside the structured spec body.
    pub locals: Box<[IrLocal]>,
    /// Reconstructed structured statements of the pure formula body.
    pub body: Box<[LlbcStmtNode]>,
}

/// Structured LLBC type declaration (`struct` / `enum`) and its `#[invariant]` specifications.
#[derive(Debug, Clone, Serialize)]
pub struct LlbcTypeView {
    /// `TypeDeclId` index.
    pub type_id: u32,
    /// Short type name.
    pub name: Box<str>,
    /// Formatted declaration text.
    pub pretty: Box<str>,
    /// Source span.
    pub span: Option<TraceSpan>,
    /// Attached `#[invariant(...)]` bodies collected by `collect_specs::non_body`.
    pub invariants: Box<[LlbcSpecView]>,
}

/// Structured LLBC function declaration.
#[derive(Debug, Clone, Serialize)]
pub struct LlbcFunctionView {
    /// `FunDeclId` index.
    pub fun_id: u32,
    /// Full item path.
    pub name: Box<str>,
    /// Short display name.
    pub short_name: Box<str>,
    /// Formatted function signature.
    pub signature: Box<str>,
    /// Source span.
    pub span: Option<TraceSpan>,
    /// Local variables table.
    pub locals: Box<[IrLocal]>,
    /// Structured function body statements.
    pub body: Box<[LlbcStmtNode]>,
    /// Structured function body statements interleaved with reconstructed PCG annotations (`A`, `B`, ...), if analyzed.
    pub anchored_body: Option<Box<[LlbcStmtNode]>>,
    /// Attached preconditions, postconditions, and transitively referenced inline/quantifier specs.
    pub specs: Box<[LlbcSpecView]>,
}

/// Stage 4 artifact: final structured LLBC AST.
#[derive(Debug, Clone, Serialize)]
pub struct LlbcStage {
    /// Crate name.
    pub crate_name: Box<str>,
    /// Translated algebraic data types.
    pub types: Box<[LlbcTypeView]>,
    /// Translated functions with reconstructed control flow.
    pub functions: Box<[LlbcFunctionView]>,
    /// Canonical pretty-printed LLBC output.
    pub pretty_text: Box<str>,
}

/// Structured node in a WhyML `Expr` or `Term` syntax tree for interactive inspection.
#[derive(Debug, Clone, Serialize)]
pub struct WhymlAstNode {
    /// Node category (`let`, `assign`, `seq`, `if`, `while`, `assert`, `quant`, `app`, `var`, ...).
    pub kind: &'static str,
    /// Domain mode (`expr` for imperative body vs `term` for pure logical formula).
    pub domain: &'static str,
    /// Concise header summary of the node.
    pub label: Box<str>,
    /// Attached `[@expl:...]` or `[#"..." ...]` attributes, if any.
    pub attrs: Box<[Box<str>]>,
    /// Originating Rust source span converted from `why3_ptree::loc::Position`.
    pub span: Option<TraceSpan>,
    /// Child syntax nodes.
    pub children: Box<[WhymlAstNode]>,
}

/// Contract clause (`requires` or `returns`) on a WhyML function declaration.
#[derive(Debug, Clone, Serialize)]
pub struct WhymlContractClause {
    /// `requires` or `returns`.
    pub kind: &'static str,
    /// Optional return binder pattern (for `returns { r -> ... }`).
    pub binder: Option<Box<str>>,
    /// Explanation tag (`precondition #0`, `postcondition #0`, ...).
    pub explanation: Option<Box<str>>,
    /// Originating Rust source span.
    pub span: Option<TraceSpan>,
    /// Structured `Term` AST of the contract formula.
    pub term: WhymlAstNode,
}

/// Translated WhyML function declaration linked back to LLBC `FunDeclId`.
#[derive(Debug, Clone, Serialize)]
pub struct WhymlFunctionView {
    /// Originating LLBC `FunDeclId` index, if mapped.
    pub fun_id: Option<u32>,
    /// WhyML identifier in theory `Top` (e.g. `strict_sub''_simple`).
    pub whyml_name: Box<str>,
    /// Rust short name, if mapped.
    pub rust_name: Option<Box<str>>,
    /// Formatted parameter binders `(a_1'0 : U32'.t) ...`.
    pub params: Box<[Box<str>]>,
    /// Formatted return type.
    pub ret_type: Box<str>,
    /// Originating Rust source span.
    pub span: Option<TraceSpan>,
    /// Precondition and postcondition clauses (`Term` domain).
    pub contracts: Box<[WhymlContractClause]>,
    /// Imperative function body AST (`Expr` domain), `None` for abstract `val` declarations.
    pub body: Option<WhymlAstNode>,
}

/// Translated WhyML type declaration summary.
#[derive(Debug, Clone, Serialize)]
pub struct WhymlTypeView {
    /// Originating LLBC `TypeDeclId`, if mapped.
    pub type_id: Option<u32>,
    /// WhyML type identifier.
    pub whyml_name: Box<str>,
    /// Kind (`record`, `algebraic`, `alias`).
    pub kind: &'static str,
    /// Field or constructor labels.
    pub members: Box<[Box<str>]>,
    /// Originating Rust source span.
    pub span: Option<TraceSpan>,
}

/// Stage 5 artifact: strongly-typed WhyML translation output.
#[derive(Debug, Clone, Serialize)]
pub struct WhymlStage {
    /// Crate name.
    pub crate_name: Box<str>,
    /// Formatted `.mlw` file text passed to Why3 / `why3find`.
    pub mlw_source: Box<str>,
    /// Translated WhyML type declarations.
    pub types: Box<[WhymlTypeView]>,
    /// Translated WhyML function declarations (`Expr` bodies + `Term` contracts).
    pub functions: Box<[WhymlFunctionView]>,
}

/// Function VC tree linked back to LLBC `FunDeclId`.
#[derive(Debug, Clone, Serialize)]
pub struct LinkedFunctionVc {
    /// Originating LLBC `FunDeclId` index, if resolved via `NameMap`.
    pub fun_id: Option<u32>,
    /// Short Rust function name, if resolved.
    pub rust_name: Option<Box<str>>,
    /// Underlying `why3find` certificate and `why3` split VC subgoals.
    #[serde(flatten)]
    pub vc: cargo_verify::whyml_verify::FunctionVc,
}

/// Stage 6 artifact: Why3 verification condition subgoals and SMT solver outcomes.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VerifyStage {
    /// All VCs in the crate were discharged.
    Verified {
        /// Crate name.
        crate_name: Box<str>,
        /// Prover wall-clock time in seconds.
        elapsed_secs: f64,
        /// Linked per-function VC proof trees and subgoals.
        functions: Box<[LinkedFunctionVc]>,
    },
    /// At least one VC subgoal remained `Stuck`.
    Unproved {
        /// Crate name.
        crate_name: Box<str>,
        /// Prover wall-clock time in seconds.
        elapsed_secs: f64,
        /// Linked per-function VC proof trees and subgoals.
        functions: Box<[LinkedFunctionVc]>,
    },
    /// `why3find` exited before producing updated proof records.
    Aborted {
        /// Crate name.
        crate_name: Box<str>,
        /// Wall-clock time in seconds.
        elapsed_secs: f64,
        /// Raw `why3find` output log.
        log: Box<str>,
    },
}

impl VerifyStage {
    /// Links a [`CrateVerification`] against a `whyml_name -> (fun_id, rust_name)` lookup table.
    pub fn from_verification(
        crate_name: String,
        verification: CrateVerification,
        lookup: &std::collections::HashMap<String, (u32, String)>,
    ) -> Self {
        let crate_name = crate_name.into_boxed_str();
        let link = |fns: Box<[cargo_verify::whyml_verify::FunctionVc]>| -> Box<[LinkedFunctionVc]> {
            fns.into_vec()
                .into_iter()
                .map(|vc| {
                    let (fun_id, rust_name) = match lookup.get(vc.whyml_name.as_ref()) {
                        Some((id, name)) => (Some(*id), Some(name.clone().into_boxed_str())),
                        None => (None, None),
                    };
                    LinkedFunctionVc {
                        fun_id,
                        rust_name,
                        vc,
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice()
        };
        match verification {
            CrateVerification::Verified {
                elapsed_secs,
                functions,
            } => Self::Verified {
                crate_name,
                elapsed_secs,
                functions: link(functions),
            },
            CrateVerification::Unproved {
                elapsed_secs,
                functions,
            } => Self::Unproved {
                crate_name,
                elapsed_secs,
                functions: link(functions),
            },
            CrateVerification::Aborted { elapsed_secs, log } => Self::Aborted {
                crate_name,
                elapsed_secs,
                log,
            },
        }
    }
}

/// Complete strongly-typed snapshot of a single compilation and verification run.
#[derive(Debug, Clone, Serialize)]
pub struct PipelineRun {
    /// Total end-to-end wall-clock runtime in milliseconds.
    pub total_duration_ms: u64,
    /// Stage 1: Surface Rust & macro expansion.
    pub source: StageOutcome<SourceStage>,
    /// Stage 2: `mir_promoted` spec extraction, erasure & `mir_borrowck` split/reunite.
    pub mir: StageOutcome<MirStage>,
    /// Stage 3: Initial & normalized ULLBC CFGs with `rustc` borrow-set migration (Slide P5).
    pub ullbc: StageOutcome<UllbcStage>,
    /// Stage 4: Pre-structure `ULLBC-PCG` 4-phase capability analysis & LLBC anchor placement (Slides P4/P6/P7).
    pub pcg: StageOutcome<PcgStage>,
    /// Stage 5: Structured LLBC AST.
    pub llbc: StageOutcome<LlbcStage>,
    /// Stage 6: WhyML parse tree & `.mlw` code.
    pub whyml: StageOutcome<WhymlStage>,
    /// Stage 7: Why3 split VCs & SMT solver proof trees.
    pub verify: StageOutcome<VerifyStage>,
}
