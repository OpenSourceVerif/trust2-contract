//! Compilation and verification pipeline visualization backend for `trust2-contract`.
//!
//! Exposes a strongly-typed Algebraic Data Type (ADT) model ([`model::PipelineRun`]) spanning all
//! seven milestones of the dual-track specification & capability pipeline:
//! 1. Surface Rust + proc-macro expansion (`rustc -Zunpretty=expanded`).
//! 2. `mir_promoted` pre-borrowck specification extraction, host erasure, and `mir_borrowck` split/reunite.
//! 3. Initial ULLBC vs normalized ULLBC control-flow graphs and `rustc` per-point borrow-set migration.
//! 4. Pre-structure `ULLBC-PCG` 4-phase capability analysis and semantic anchor synthesis.
//! 5. Reconstructed structured LLBC syntax trees with preserved PCG anchor placements.
//! 6. Dual-mode WhyML translation (`Expr` program statements + pure `Term` specifications).
//! 7. Why3 `split_vc` verification conditions and `why3find` SMT solver proof trees.

pub mod ir_view;
pub mod model;
pub mod pcg_view;
pub mod presets;
pub mod runner;
pub mod server;
pub mod whyml_view;
