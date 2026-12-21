//! End-to-end integration tests for dual-track borrow migration, ULLBC-PCG analysis,
//! and structured LLBC anchor placement reconstruction.

use pipeline_viz::{
    model::{
        CfgBorrowckView, CompileTarget, LlbcStmtNode, PcgFunctionOutcome, PresetEntry, StageOutcome,
    },
    presets::discover_presets,
    runner::PipelineRunner,
};
use std::path::PathBuf;

/// Returns the workspace root directory above `pipeline-viz/`.
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("pipeline-viz resides inside workspace root")
        .to_path_buf()
}

/// Checks recursively whether `nodes` contains `LlbcStmtNode::PcgAnchor` with `target_anchor_id`.
fn contains_anchor(nodes: &[LlbcStmtNode], target_anchor_id: u32) -> bool {
    nodes.iter().any(|node| match node {
        LlbcStmtNode::PcgAnchor { anchor_id, .. } => *anchor_id == target_anchor_id,
        LlbcStmtNode::If {
            then_body,
            else_body,
            ..
        } => {
            contains_anchor(then_body, target_anchor_id)
                || contains_anchor(else_body, target_anchor_id)
        }
        LlbcStmtNode::Switch { arms, .. } => arms
            .iter()
            .any(|a| contains_anchor(&a.body, target_anchor_id)),
        LlbcStmtNode::Loop { body, .. } => contains_anchor(body, target_anchor_id),
        LlbcStmtNode::Leaf { .. } | LlbcStmtNode::SpecOp { .. } => false,
    })
}

/// Checks recursively whether `nodes` contains an inline `SpecOp` (`contract_assert` / `contract_assume`).
fn contains_spec_op(nodes: &[LlbcStmtNode]) -> bool {
    nodes.iter().any(|node| match node {
        LlbcStmtNode::SpecOp { .. } => true,
        LlbcStmtNode::If {
            then_body,
            else_body,
            ..
        } => contains_spec_op(then_body) || contains_spec_op(else_body),
        LlbcStmtNode::Switch { arms, .. } => arms.iter().any(|a| contains_spec_op(&a.body)),
        LlbcStmtNode::Loop { body, .. } => contains_spec_op(body),
        LlbcStmtNode::Leaf { .. } | LlbcStmtNode::PcgAnchor { .. } => false,
    })
}

/// Verifies dual-track borrow migration, PCG phase traces, and LLBC anchor placement end-to-end.
#[test]
fn pcg_roadmap_alignment_end_to_end() {
    let root = workspace_root();
    let presets = discover_presets(&root);
    let find_case = |slug_target: &str| -> Box<str> {
        presets
            .iter()
            .find_map(|p| match p {
                PresetEntry::Case { slug, code, .. } if slug.as_ref() == slug_target => {
                    Some(code.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing showcase preset {slug_target}"))
    };

    let runner = PipelineRunner::new(root).expect("failed to initialize PipelineRunner");

    // 1. Dual-track reunion + `choose_write` branch join-edge `Expand(p)` -> `if-else` LLBC placement.
    let run06 = runner
        .execute(&CompileTarget::InlineSource {
            code: find_case("06_choose_write_pcg"),
        })
        .expect("06_choose_write_pcg execution failed");

    let StageOutcome::Ready { data: ullbc06, .. } = &run06.ullbc else {
        panic!("expected ULLBC Ready on 06_choose_write_pcg");
    };
    let cw_ullbc = ullbc06
        .functions
        .iter()
        .find(|f| f.short_name.as_ref() == "choose_write")
        .expect("choose_write missing in ULLBC");
    assert_eq!(
        cw_ullbc.specs.len(),
        1,
        "Dual-track [R | S] reunion must preserve choose_write postcondition alongside borrowck export"
    );
    assert!(
        matches!(
            cw_ullbc.final_cfg.as_ref().and_then(|c| c.borrowck.as_ref()),
            Some(CfgBorrowckView::Adapted { loans, .. }) if !loans.is_empty()
        ),
        "choose_write normalized ULLBC must carry adapted NLL loans"
    );

    let StageOutcome::Ready { data: pcg06, .. } = &run06.pcg else {
        panic!("expected PCG Ready on 06_choose_write_pcg");
    };
    let cw_pcg = pcg06
        .functions
        .iter()
        .find_map(|f| match f {
            PcgFunctionOutcome::Analyzed {
                short_name, data, ..
            } if short_name.as_ref() == "choose_write" => Some(data),
            _ => None,
        })
        .expect("choose_write must be analyzed by ullbc-pcg");

    let join_expand = cw_pcg
        .anchors
        .iter()
        .find(|a| a.kind == "expand" && a.edge_to_block.is_some())
        .expect("expected incoming join-edge Expand(p) anchor on choose_write");

    let placed_in_else = cw_pcg
        .anchored_llbc
        .as_ref()
        .expect("anchor reconstruction")
        .iter()
        .any(|node| match node {
            LlbcStmtNode::If { else_body, .. } => contains_anchor(else_body, join_expand.anchor_id),
            _ => false,
        });
    assert!(
        placed_in_else,
        "join-edge Expand(p) anchor [{}] must reconstruct inside structured LLBC `if-else` branch",
        join_expand.code
    );

    // 2. Synthetic borrow migration, 4-phase trace, and early NLL expiry before `contract_assert!`.
    let run07 = runner
        .execute(&CompileTarget::InlineSource {
            code: find_case("07_borrow_migration_and_resolve"),
        })
        .expect("07_borrow_migration_and_resolve execution failed");

    let StageOutcome::Ready { data: ullbc07, .. } = &run07.ullbc else {
        panic!("expected ULLBC Ready on 07_borrow_migration_and_resolve");
    };
    let ta_ullbc = ullbc07
        .functions
        .iter()
        .find(|f| f.short_name.as_ref() == "transfer_and_assert")
        .expect("transfer_and_assert missing in ULLBC");
    let final_cfg07 = ta_ullbc.final_cfg.as_ref().expect("missing final_cfg");
    let has_synthetic_migrated_point = final_cfg07.blocks.iter().any(|b| {
        b.statements
            .iter()
            .any(|s| s.borrow_point.as_ref().is_some_and(|bp| bp.synthetic))
    });
    assert!(
        has_synthetic_migrated_point,
        "Normalized ULLBC must track synthetic inserted points in migrated borrow sets"
    );

    let StageOutcome::Ready { data: pcg07, .. } = &run07.pcg else {
        panic!("expected PCG Ready on 07_borrow_migration_and_resolve");
    };
    let ta_pcg = pcg07
        .functions
        .iter()
        .find_map(|f| match f {
            PcgFunctionOutcome::Analyzed {
                short_name, data, ..
            } if short_name.as_ref() == "transfer_and_assert" => Some(data),
            _ => None,
        })
        .expect("transfer_and_assert must be analyzed by ullbc-pcg");

    assert!(
        ta_pcg.points.iter().all(|pt| pt.phases.len() == 4),
        "Every analyzed point must expose all 4 PCG phases"
    );
    assert!(
        ta_pcg.anchors.iter().any(|a| a.kind == "resolve"),
        "early NLL borrow expiry before contract_assert! must synthesize a Resolve anchor"
    );
    assert!(
        contains_spec_op(
            ta_pcg
                .anchored_llbc
                .as_ref()
                .expect("anchor reconstruction")
        ),
        "inline contract_assert! SpecOp must be preserved inside anchored structured LLBC"
    );
}

#[test]
fn ordinary_inputs_survive_tracing_and_reference_reads() {
    let runner = PipelineRunner::new(workspace_root()).unwrap();
    for code in [
        "use trust2_contract::prelude::*; /* 中文 */ #[postcondition(|r| r == x)] pub fn f(x: i32) -> i32 { x }",
        "pub fn f(mut x: i32) -> i32 { let r = &mut x; *r = *(&10); x }",
        "use trust2_contract::prelude::*; pub fn f(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32, h: i32) { contract_assert!(h == 0); }",
        "pub fn f(r: &mut i32) { let _x = *r; *r = 7; }",
        "pub fn f(b: &mut bool) { *b = !*b; }",
        "pub fn f(x: i32) -> i32 { let mut r = &x; r = &*r; *r }",
        "use trust2_contract::prelude::*; pub fn f(x: i32) { let r = &x; contract_assert!(*r == x); }",
    ] {
        let run = runner
            .execute(&CompileTarget::InlineSource { code: code.into() })
            .unwrap();
        assert!(
            matches!(run.mir, StageOutcome::Ready { .. }),
            "{code}: {:?}",
            run.mir
        );
        assert!(
            matches!(run.llbc, StageOutcome::Ready { .. }),
            "{code}: {:?}",
            run.llbc
        );
        if code.contains("中文") {
            let StageOutcome::Ready {
                data: pipeline_viz::model::VerifyStage::Verified { functions, .. },
                ..
            } = &run.verify
            else {
                panic!("verification failed: {:?}", run.verify);
            };
            let spans: Vec<_> = functions
                .iter()
                .flat_map(|f| f.vc.subgoals.iter())
                .filter_map(|s| s.span.as_ref())
                .collect();
            assert!(!spans.is_empty());
            for span in spans {
                assert_eq!(span.file.as_ref(), "src/lib.rs");
                assert!(span.beg.col < code.chars().count() as u32);
            }
        }
        if !code.contains("&10") {
            let StageOutcome::Ready { data, .. } = &run.pcg else {
                panic!("{code}: {:?}", run.pcg)
            };
            let function = data
                .functions
                .iter()
                .find(|f| match f {
                    PcgFunctionOutcome::Analyzed { short_name, .. }
                    | PcgFunctionOutcome::Unsupported { short_name, .. } => {
                        short_name.as_ref() == "f"
                    }
                })
                .unwrap();
            assert!(
                matches!(function, PcgFunctionOutcome::Analyzed { .. }),
                "{code}: {function:?}"
            );
        }
        if code.contains("contract_assert!") {
            let StageOutcome::Ready { data, .. } = run.source else {
                panic!("source failed")
            };
            let expanded = data.expanded_rust.unwrap();
            assert_eq!(
                expanded.chars().filter(|c| *c == '{').count(),
                expanded.chars().filter(|c| *c == '}').count(),
                "{expanded}"
            );
        }
    }
}

#[test]
fn package_traces_are_fresh_across_runner_restarts() {
    for _ in 0..2 {
        let runner = PipelineRunner::new(workspace_root()).unwrap();
        let run = runner
            .execute(&CompileTarget::WorkspacePackage {
                manifest_path: "examples/readme/Cargo.toml".into(),
            })
            .unwrap();
        assert!(
            matches!(run.mir, StageOutcome::Ready { .. }),
            "{:?}",
            run.mir
        );
        assert!(
            matches!(run.llbc, StageOutcome::Ready { .. }),
            "{:?}",
            run.llbc
        );
    }
}

#[test]
fn coupled_call_keeps_both_inputs_in_one_dependency() {
    let runner = PipelineRunner::new(workspace_root()).unwrap();
    let run = runner
        .execute(&CompileTarget::InlineSource {
            code: r#"
                fn choose<'a>(left: bool, a: &'a mut i32, b: &'a mut i32) -> &'a mut i32 {
                    if left { a } else { b }
                }
                pub fn write(left: bool) -> (i32, i32) {
                    let mut a = 1;
                    let mut b = 2;
                    *choose(left, &mut a, &mut b) = 3;
                    (a, b)
                }
            "#
            .into(),
        })
        .unwrap();
    let StageOutcome::Ready { data, .. } = &run.pcg else {
        panic!("PCG stage failed: {:?}", run.pcg);
    };
    let write = data
        .functions
        .iter()
        .find_map(|function| match function {
            PcgFunctionOutcome::Analyzed {
                short_name, data, ..
            } if short_name.as_ref() == "write" => Some(data),
            _ => None,
        })
        .expect("write must be analyzed");
    let (graph, call) = write
        .points
        .iter()
        .flat_map(|point| &point.phases)
        .filter(|phase| phase.phase == "post_main")
        .find_map(|phase| {
            phase
                .after
                .nodes
                .iter()
                .find(|node| node.kind == "call")
                .map(|node| (&phase.after, node))
        })
        .expect("missing coupled call");
    let ids: std::collections::BTreeSet<_> = graph.nodes.iter().map(|node| &node.id).collect();
    assert_eq!(ids.len(), graph.nodes.len());
    assert!(
        graph
            .edges
            .iter()
            .all(|edge| ids.contains(&edge.from) && ids.contains(&edge.to))
    );
    let inputs: std::collections::BTreeSet<_> = graph
        .edges
        .iter()
        .filter(|edge| edge.kind == "call_abstraction" && edge.to == call.id)
        .map(|edge| &edge.from)
        .collect();
    assert_eq!(inputs.len(), 2);
    assert_eq!(
        graph
            .edges
            .iter()
            .filter(|edge| edge.kind == "call_abstraction" && edge.from == call.id)
            .count(),
        1
    );
}
