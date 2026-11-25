//! Compilation and verification pipeline visualization backend for `trust2-contract`.
//!
//! Exposes a strongly-typed Algebraic Data Type (ADT) model ([`model::PipelineRun`]) spanning all
//! six milestones of the `trust2-contract` pipeline:
//! 1. Surface Rust + proc-macro expansion (`rustc -Zunpretty=expanded`).
//! 2. `mir_promoted` pre-borrowck specification extraction, host erasure, and anchor legality.
//! 3. Initial ULLBC vs final ULLBC control-flow graphs and attached `SpecClosure`s.
//! 4. Reconstructed structured LLBC syntax trees and declarations.
//! 5. Dual-mode WhyML translation (`Expr` program statements + pure `Term` specifications).
//! 6. Why3 `split_vc` verification conditions and `why3find` SMT solver proof trees.

pub mod ir_view;
pub mod model;
pub mod presets;
pub mod runner;
pub mod server;
pub mod whyml_view;
