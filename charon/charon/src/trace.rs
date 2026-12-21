//! Strongly-typed compilation pipeline trace artifacts for visualization and inspection.
//!
//! When the [`CHARON_TRACE_DIR`] environment variable is set during a `charon` / `charon-driver`
//! invocation, `charon-driver` emits two sidecar JSON files per translated crate without altering
//! [`CrateData`] or [`crate::options::CliOpts`]:
//! - `<crate_name>.mir.json` ([`MirTrace`]): pre- and post-erasure `mir_promoted` CFGs, extracted
//!   specification sites, captured host places, stripped runtime drops on specification bodies,
//!   and anchor legality diagnostics (emitted even if borrow/legality checking fails).
//! - `<crate_name>.ullbc_trace.json` ([`UllbcTrace`]): snapshots of initial ULLBC (right after MIR
//!   translation) and final ULLBC (after `collect_specs` and ULLBC micro-passes, right before
//!   `ullbc_to_llbc` control-flow reconstruction), together with `LocalDefId` to [`FunDeclId`]
//!   mappings.

use crate::{
    ast::{ContractAssertKind, FunDeclId},
    export::CrateData,
};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufReader, BufWriter},
    path::Path,
};

/// Environment variable specifying the directory where `charon-driver` writes pipeline traces.
pub const CHARON_TRACE_DIR: &str = "CHARON_TRACE_DIR";

/// 1-based line and 0-based Unicode scalar column in a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceLoc {
    /// 1-based line number.
    pub line: u32,
    /// 0-based character column.
    pub col: u32,
}

/// Source span resolved to a displayable file path and start/end character positions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceSpan {
    /// Source file path relative to the crate workspace when local.
    pub file: Box<str>,
    /// Inclusive start location.
    pub beg: TraceLoc,
    /// Exclusive end location.
    pub end: TraceLoc,
}

/// Semantic role of a MIR statement or terminator with respect to specification erasure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirRole {
    /// Ordinary host program instruction preserved across specification erasure.
    Host,
    /// Delimiter or anchor marker (`internal::entry`, `internal::anchor`, or replacement `Goto`).
    SpecDelimiter,
    /// Specification closure construction or helper call erased before `mir_borrowck`.
    SpecClosure,
    /// Storage marker or temporary assignment erased alongside a specification closure.
    ErasedTemp,
    /// `PlaceMention` inserted during erasure to keep spec-only host variables live for warnings.
    PlaceMention,
}

/// Metadata for a MIR local variable declaration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirLocal {
    /// MIR `Local` index (`_0`, `_1`, ...).
    pub index: u32,
    /// User-visible variable name from `var_debug_info`, if any.
    pub name: Option<Box<str>>,
    /// Pretty-printed MIR type.
    pub ty: Box<str>,
    /// Whether this local was erased from the host body prior to `mir_borrowck`.
    pub erased: bool,
    /// Declaration span.
    pub span: Option<TraceSpan>,
}

/// Single MIR statement inside a basic block snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirStmt {
    /// Pretty-printed MIR statement text.
    pub text: Box<str>,
    /// Role in specification extraction/erasure.
    pub role: MirRole,
    /// Source span of the statement.
    pub span: Option<TraceSpan>,
}

/// Terminator of a MIR basic block snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirTerm {
    /// Pretty-printed MIR terminator text.
    pub text: Box<str>,
    /// Role in specification extraction/erasure.
    pub role: MirRole,
    /// Outgoing successor block indices in the CFG.
    pub targets: Box<[u32]>,
    /// Source span of the terminator.
    pub span: Option<TraceSpan>,
}

/// Snapshot of a single MIR basic block.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirBlock {
    /// Basic block index (`bb0`, `bb1`, ...).
    pub index: u32,
    /// Whether this block is an unwind cleanup block.
    pub is_cleanup: bool,
    /// Sequential statements in the block.
    pub statements: Box<[MirStmt]>,
    /// Block terminator, if present.
    pub terminator: Option<MirTerm>,
}

/// Capture mode of a host place referenced by a specification closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirCaptureMode {
    /// Captured via shared reference (`&place`).
    SharedRef,
    /// Captured by value (`move place` / `copy place`).
    ByValue,
}

/// Legality violation detected at a specification anchor after `mir_borrowck`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirLegalityIssue {
    /// Captured place (or a sub-place) may be uninitialized or moved at the anchor.
    MovedOrUninit,
    /// Captured place conflicts with an active `&mut` borrow reserved at `loan_span`.
    ActiveMutBorrow {
        /// Span where the conflicting mutable borrow was reserved.
        loan_span: Option<TraceSpan>,
    },
}

/// Host place captured by an extracted specification closure.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirCapture {
    /// How the closure captured the host place.
    pub mode: MirCaptureMode,
    /// Root MIR `Local` index in the host body.
    pub root_local: u32,
    /// Formatted host place expression (using source variable names when available).
    pub place: Box<str>,
    /// Source span of the capture expression.
    pub span: Option<TraceSpan>,
    /// Legality violation detected at the specification anchor, if any.
    pub issue: Option<MirLegalityIssue>,
}

/// Kind of inline specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirAssertKind {
    /// `contract_assert!(...)`: checked obligation.
    Assert,
    /// `contract_assume!(...)`: assumed hypothesis.
    Assume,
    /// `loop_invariant!` annotation.
    LoopInvariant,
    /// `split_case!` annotation.
    SplitCase,
}

impl From<ContractAssertKind> for MirAssertKind {
    fn from(kind: ContractAssertKind) -> Self {
        match kind {
            ContractAssertKind::Assert => Self::Assert,
            ContractAssertKind::Assume => Self::Assume,
            ContractAssertKind::SplitCase => Self::SplitCase,
            ContractAssertKind::LoopInvariant => Self::LoopInvariant,
        }
    }
}

/// Kind of host-level specification site extracted in `mir_promoted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirSiteKind {
    /// Function precondition (`#[precondition(...)]`).
    Precondition,
    /// Function postcondition (`#[postcondition(...)]`).
    Postcondition,
    /// Inline assertion or assumption (`contract_assert!` / `contract_assume!`).
    InlineAssert {
        /// Assert vs Assume.
        kind: MirAssertKind,
        /// 0-based anchor ID passed to `internal::anchor(anchor)`.
        anchor: u32,
        /// Promoted MIR basic block of the anchor terminator.
        block: u32,
        /// Statement index of the anchor terminator within `block`.
        statement_index: u32,
    },
}

/// Extracted specification site attached to a host MIR body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirSite {
    /// Precondition, postcondition, or anchored inline assertion/assumption.
    pub kind: MirSiteKind,
    /// Crate-local `DefIndex` of the extracted specification closure.
    pub closure_def_index: u32,
    /// Canonical `DefPath` of the specification closure.
    pub closure_path: Box<str>,
    /// Source span of the specification site.
    pub span: Option<TraceSpan>,
    /// Captured host places in closure upvar order.
    pub captures: Box<[MirCapture]>,
}

/// Pre- and post-erasure `mir_promoted` trace for a single host body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirHostBody {
    /// Crate-local `DefIndex` of this host item.
    pub def_index: u32,
    /// Canonical `DefPath` (e.g. `strict_sub` or `Impl::method`).
    pub def_path: Box<str>,
    /// Source span of the host item.
    pub span: Option<TraceSpan>,
    /// Local declarations (marking which temporaries were erased).
    pub locals: Box<[MirLocal]>,
    /// Promoted MIR basic blocks before specification extraction and erasure.
    pub before_blocks: Box<[MirBlock]>,
    /// Promoted MIR basic blocks handed to `mir_borrowck` and Charon after erasure.
    pub after_blocks: Box<[MirBlock]>,
    /// Specification sites extracted from this host body.
    pub sites: Box<[MirSite]>,
}

/// Kind of pure specification body processed by `spec_mir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirSpecBodyKind {
    /// Specification or quantifier closure (`#[precondition]`, `#[postcondition]`, `forall!`, ...).
    Closure,
    /// `TypeInvariant::invariant` implementation generated by `#[invariant(...)]`.
    TypeInvariant,
}

/// Pure specification MIR trace stashed prior to `mir_borrowck`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirSpecBody {
    /// Crate-local `DefIndex` of the specification body.
    pub def_index: u32,
    /// Canonical `DefPath` of the closure or `TypeInvariant::invariant` method.
    pub def_path: Box<str>,
    /// Closure vs type invariant method.
    pub kind: MirSpecBodyKind,
    /// Source span of the specification body.
    pub span: Option<TraceSpan>,
    /// Count of implicit runtime `Drop` terminators converted into pure `Goto`s.
    pub stripped_drops: u32,
    /// Crate-local `DefIndex`es of nested quantifier closures discovered inside this spec.
    pub nested_closures: Box<[u32]>,
    /// Local declarations in the stashed specification MIR body.
    pub locals: Box<[MirLocal]>,
    /// Pure pre-borrowck MIR blocks stashed in `tcx.arena` for Charon (while `rustc` receives a
    /// 2-block `bb0 -> bb1 -> bb1` placeholder loop).
    pub stashed_blocks: Box<[MirBlock]>,
}

/// Complete `spec_mir` stage trace for a local crate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MirTrace {
    /// Name of the local crate.
    pub crate_name: Box<str>,
    /// Whether `rustc` or anchor legality checking reported errors during `prepare_crate_specs`.
    pub has_errors: bool,
    /// Host program bodies in deterministic `DefIndex` order.
    pub host_bodies: Box<[MirHostBody]>,
    /// Stashed pure specification bodies in deterministic `DefIndex` order.
    pub spec_bodies: Box<[MirSpecBody]>,
}

impl MirTrace {
    /// Writes `<dir>/<crate_name>.mir.json`.
    pub fn write_to_dir(&self, dir: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create trace dir {}", dir.display()))?;
        let path = dir.join(format!("{}.mir.json", self.crate_name));
        let writer = BufWriter::new(
            File::create(&path)
                .with_context(|| format!("failed to create MIR trace {}", path.display()))?,
        );
        serde_json::to_writer(writer, self)
            .with_context(|| format!("failed to serialize MIR trace {}", path.display()))
    }

    /// Reads a [`MirTrace`] JSON file produced by [`Self::write_to_dir`].
    pub fn read_from_file(path: &Path) -> anyhow::Result<Self> {
        let reader = BufReader::new(
            File::open(path)
                .with_context(|| format!("failed to open MIR trace {}", path.display()))?,
        );
        serde_json::from_reader(reader)
            .with_context(|| format!("failed to parse MIR trace {}", path.display()))
    }
}

/// Join entry linking a crate-local `DefIndex` (`MirHostBody::def_index`) to Charon's [`FunDeclId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunDefEntry {
    /// Crate-local `DefIndex` of the Rust function/method.
    pub def_index: u32,
    /// Translated [`FunDeclId`] in Charon's `TranslatedCrate`.
    pub fun_id: FunDeclId,
}

/// Intermediate ULLBC milestone snapshots captured before control-flow reconstruction to LLBC.
#[derive(Serialize, Deserialize)]
pub struct UllbcTrace {
    /// Name of the translated crate.
    pub crate_name: Box<str>,
    /// Mapping from `rustc` local `DefIndex` to Charon [`FunDeclId`].
    pub fun_defs: Box<[FunDefEntry]>,
    /// Initial ULLBC right after MIR translation and short-name computation (before `collect_specs`).
    pub initial_ullbc: CrateData,
    /// Final ULLBC after `collect_specs` and CFG cleanup micro-passes, right before `ullbc_to_llbc`.
    pub final_ullbc: CrateData,
}

impl UllbcTrace {
    /// Writes `<dir>/<crate_name>.ullbc_trace.json`.
    pub fn write_to_dir(&self, dir: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create trace dir {}", dir.display()))?;
        let path = dir.join(format!("{}.ullbc_trace.json", self.crate_name));
        let writer = BufWriter::new(
            File::create(&path)
                .with_context(|| format!("failed to create ULLBC trace {}", path.display()))?,
        );
        serde_json::to_writer(writer, self)
            .with_context(|| format!("failed to serialize ULLBC trace {}", path.display()))
    }

    /// Reads a [`UllbcTrace`] JSON file using unbounded recursion depth via `serde_stacker`.
    pub fn read_from_file(path: &Path) -> anyhow::Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("failed to open ULLBC trace {}", path.display()))?;
        let reader = BufReader::new(file);
        let mut deserializer = serde_json::Deserializer::from_reader(reader);
        deserializer.disable_recursion_limit();
        let deserializer = serde_stacker::Deserializer::new(&mut deserializer);
        UllbcTrace::deserialize(deserializer)
            .with_context(|| format!("failed to parse ULLBC trace {}", path.display()))
    }
}
