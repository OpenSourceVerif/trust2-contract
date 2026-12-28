#![cfg(feature = "driver")]
use charon_lib::{ast::Body, export::CrateData, options::SerializationFormat};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

fn run(fixture: &str, function: &str, output: &Path, llbc: &Path) -> Output {
    run_with_options(fixture, function, output, llbc, &[])
}

fn run_with_options(
    fixture: &str,
    function: &str,
    output: &Path,
    llbc: &Path,
    options: &[&str],
) -> Output {
    static CHARON: OnceLock<PathBuf> = OnceLock::new();
    let charon = CHARON.get_or_init(|| {
        std::env::var_os("CHARON_BIN")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../charon/charon/Cargo.toml");
                let built = Command::new(env!("CARGO"))
                    .args([
                        "build",
                        "--locked",
                        "--manifest-path",
                        manifest,
                        "--bin",
                        "charon",
                        "--message-format=json",
                    ])
                    .output()
                    .unwrap();
                assert!(
                    built.status.success(),
                    "{}",
                    String::from_utf8_lossy(&built.stderr)
                );
                String::from_utf8(built.stdout)
                    .unwrap()
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .find_map(|record| record["executable"].as_str().map(std::path::PathBuf::from))
                    .expect("Cargo must report the Charon executable")
            })
    });
    Command::new(charon)
        .args([
            "rustc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--sysroot",
            "default",
            "--dest-file",
        ])
        .arg(llbc)
        .args(options)
        .args([
            "--",
            "--crate-type",
            "lib",
            "--crate-name",
            "placement",
            fixture,
        ])
        .env("CHARON_DRIVER", env!("CARGO_BIN_EXE_ullbc-pcg-driver"))
        .env("ULLBC_PCG_OUTPUT", output)
        .env("ULLBC_PCG_FUNCTION", function)
        .output()
        .unwrap()
}

#[test]
fn dead_nested_pointer_restores_only_during_collapse() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("viewer");
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/nested_call_restoration.rs");
    let result = run(fixture, "restore_after_call", &output, &temp.path().join("out.llbc"));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let graph: Value = serde_json::from_slice(&std::fs::read(output.join("analysis.json")).unwrap()).unwrap();
    let root = graph["locals"].as_array().unwrap().iter().find(|l| l["name"] == "rrra").unwrap()["id"].clone();
    let point = graph["points"].as_array().unwrap().iter().find(|p| {
        p["statement"].as_str().unwrap().contains("(*(*rrb)) =")
    }).unwrap();
    let phase = &point["phases"][0];
    let place = serde_json::json!({"Deref": root});
    let actions = phase["actions"].as_array().unwrap();
    let index = actions.iter().position(|step| {
        let change = &step["action"]["SetCapability"];
        change["place"] == place && change["from"] == "ShallowExclusive"
            && change["to"] == "Exclusive" && change["reason"] == "CollapseDeref"
    }).unwrap();
    assert!(!actions[index]["after"]["edges"].as_array().unwrap().iter().any(|edge| {
        edge["kind"] == "Borrow" && edge["assigned"]["reference"] == root && edge["assigned"]["base_label"].is_null()
    }));
    assert!(actions[index + 1..].iter().any(|step| {
        let edge = &step["action"]["RemoveEdge"]["edge"];
        edge["kind"] == "Deref" && edge["reference"] == root
            && edge["projection"].get("base").is_none() && edge["projection"]["base_label"].is_null()
    }));
    assert!(!phase["after"]["capabilities"].as_array().unwrap().iter().any(|c| c["place"] == place));
}

#[test]
fn live_analysis_precedes_nop_removal_and_llbc_reconstruction() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("viewer");
    let llbc = temp.path().join("out.llbc");
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/cfg_borrows.rs");
    let result = run(fixture, "goto_borrow", &output, &llbc);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("analysis.json")).unwrap()).unwrap();
    assert_eq!(json["analysis_stage"], "before-control-flow-reconstruction");
    let points = json["points"].as_array().unwrap();
    let core: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("pcg.json")).unwrap()).unwrap();
    assert_eq!(core["schema_version"], 2);
    assert_eq!(core["function_id"], json["function_id"]);
    assert_eq!(core["body_fingerprint"], json["body_fingerprint"]);
    assert_eq!(core["blocks"], json["blocks"]);
    assert_eq!(core["points"].as_array().unwrap().len(), points.len());
    for (point, viewer) in core["points"].as_array().unwrap().iter().zip(points) {
        assert_eq!(point["location"], viewer["location"]);
        assert_eq!(point["phases"], viewer["phases"]);
    }
    assert_eq!(points.len(), 13);
    assert!(points.iter().any(|p| {
        p["statement"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("nop")
            && p["phases"][0]["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"].get("RemoveEdge").is_some())
    }));
    let data = CrateData::deserialize_from_file(&llbc, SerializationFormat::Json).unwrap();
    assert!(!data.has_errors);
    assert!(
        data.translated
            .fun_decls
            .iter()
            .any(|f| matches!(f.body, Body::Structured(_)))
    );
}

const PROJECTED: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/projected_borrows.rs"
);

fn live_case(name: &str) -> (Value, Value) {
    live_fixture(PROJECTED, name)
}

fn live_fixture(fixture: &str, name: &str) -> (Value, Value) {
    let tmp = tempfile::tempdir().unwrap();
    let result = run(fixture, name, tmp.path(), &tmp.path().join("case.llbc"));
    assert!(
        result.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let read = |file: &str| {
        serde_json::from_slice(&std::fs::read(tmp.path().join(file)).unwrap()).unwrap()
    };
    (read("pcg.json"), read("analysis.json"))
}

#[test]
fn panic_arguments_keep_reborrows_until_the_inserted_storage_deaths() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("panic_arguments.rs");
    std::fs::write(&source, "pub fn check(left: &str, right: &str) { assert_eq!(left, right); }").unwrap();
    let (graph, viewer) = live_fixture(source.to_str().unwrap(), "check");
    let points = viewer["points"].as_array().unwrap();
    let setup = points.iter().find(|p| p["statement"].as_str().unwrap().contains("= Option::None "))
        .expect("the assertion supplies an optional panic message");
    let block = &setup["location"]["block"];
    let reborrows: Vec<_> = points.iter().filter(|p| {
        &p["location"]["block"] == block && p["statement"].as_str().unwrap().contains("= &(*")
    }).map(|p| &p["location"]).collect();
    assert_eq!(reborrows.len(), 4);
    let point = graph["points"].as_array().unwrap().iter()
        .find(|p| p["location"] == setup["location"]).unwrap();
    for phase in point["phases"].as_array().unwrap() {
        let edges = phase["after"]["edges"].as_array().unwrap();
        for location in &reborrows {
            assert!(edges.iter().any(|edge| edge["kind"] == "Borrow" && &edge["location"] == *location));
        }
    }
}

#[test]
fn owned_base_restoration_is_recorded_with_the_next_repack() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("owned_collapse.rs");
    std::fs::write(&source, r#"
        pub fn run() -> i32 {
            let mut pair = (0, 0);
            pair.0 += 1;
            pair.1 += 1;
            pair.0
        }
    "#).unwrap();
    let (_, viewer) = live_fixture(source.to_str().unwrap(), "run");
    let points = viewer["points"].as_array().unwrap();
    let is_restoration = |action: &Value| {
        action["SetCapability"]["reason"] == "RestoreAfterOwnedCollapse"
    };
    let (phase, index) = points.iter().flat_map(|p| p["phases"].as_array().unwrap()).find_map(|phase| {
        let actions = phase["actions"].as_array().unwrap();
        let index = actions.iter().position(|action|
            action["action"].get("Expand").is_some()
            && action["before_action"].as_array().is_some_and(|previous| previous.iter().any(is_restoration))
        )?;
        Some((phase, index))
    }).expect("the checked addition should fold the old tuple before expanding its result");
    let actions = phase["actions"].as_array().unwrap();
    let collapse = &actions[index - 1]["action"]["Collapse"];
    let expansion = &actions[index];
    let restoration = expansion["before_action"].as_array().unwrap().iter()
        .find(|action| is_restoration(action)).unwrap();
    assert_eq!(collapse["base"], restoration["SetCapability"]["place"]);
    assert_eq!(restoration["SetCapability"]["from"], "Read");
    assert_eq!(restoration["SetCapability"]["to"], "Exclusive");
}

#[test]
fn field_join_repacks_at_the_same_phases_as_mir_pcg() {
    let (analysis, viewer) = live_case("field_join");
    let points = viewer["points"].as_array().unwrap();
    let step = |stmt: &str, phase: usize, kind: &str| {
        let p = points
            .iter()
            .find(|p| p["statement"].as_str().unwrap().starts_with(stmt))
            .unwrap();
        assert!(
            p["phases"][phase]["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"][kind]["base"]["Local"] == 1
                    && a["action"][kind]["capability"] == "Exclusive"),
            "missing {kind} at {stmt}"
        );
    };
    step("(p).x =", 2, "Expand");
    step("v = const 1", 0, "Collapse");
    step("(p).y =", 2, "Expand");
    let join = analysis["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2)
        .unwrap();
    assert!(
        join["incoming"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["actions"].as_array().unwrap().is_empty())
    );
}

#[test]
fn pair_returns_loan_and_collapses_before_evaluating_whole_value_move() {
    let (core, viewer) = live_case("change");
    let points = viewer["points"].as_array().unwrap();
    let point = |text: &str| {
        points
            .iter()
            .position(|p| p["statement"].as_str().unwrap().contains(text))
            .unwrap()
    };
    let borrow = point(" = &mut");
    let write = point("(*r) =");
    let moved = point("= move p");
    assert!(borrow < write && write < moved && moved < point("storage_dead(r)"));
    let fields = &core["locals"][1]["fields"];
    assert_eq!(fields[0]["name"], "x");
    assert_eq!(fields[1]["name"], "y");
    let loan = &core["loans"][0];
    assert_eq!(loan["borrowed"]["Field"]["projection"], 0);
    assert_eq!(loan["reserve"], points[borrow]["location"]);
    assert_eq!(
        points[borrow]["phases"][0]["actions"][0]["action"]["Expand"]["fields"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let after = &points[borrow]["phases"][3]["after"];
    assert!(
        after["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["place"]["Field"]["projection"] == 1 && c["capability"] == "Exclusive")
    );
    assert!(
        after["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "Borrow" && e["borrowed"] == loan["borrowed"])
    );
    let pm = &points[write]["phases"][2]["actions"];
    assert!(
        pm.as_array()
            .unwrap()
            .iter()
            .any(|a| a["action"]["AddEdge"]["edge"]["kind"] == "Deref")
    );
    let actions = points[moved]["phases"][0]["actions"].as_array().unwrap();
    let pos = |test: &dyn Fn(&Value) -> bool| {
        actions.iter().map(|a| &a["action"]).position(test).unwrap()
    };
    let deref = pos(&|a| a["RemoveEdge"]["edge"]["kind"] == "Deref");
    let release = pos(&|a| a["RemoveEdge"]["edge"]["kind"] == "Borrow");
    let regain = pos(&|a| {
        a["SetCapability"]["place"] == loan["borrowed"] && a["SetCapability"]["to"] == "Exclusive"
    });
    let collapse = pos(&|a| a.get("Collapse").is_some());
    assert!(deref < release && release < regain && regain < collapse);
    assert_eq!(core["points"][moved]["phases"], points[moved]["phases"]);
    let ret = &points[point("return")];
    let return_cap = |graph: &Value| {
        graph["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["place"] == core["return_place"])
            .unwrap()["capability"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(return_cap(&ret["phases"][2]["after"]), "Exclusive");
    assert_eq!(return_cap(&ret["phases"][3]["after"]), "Write");
}

#[test]
fn mutually_exclusive_field_loans_retain_guards_through_their_release() {
    let (core, viewer) = live_case("borrow_choice");
    let join = core["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2)
        .unwrap();
    let guarded = join["entry"]["edge_conditions"].as_array().unwrap();
    let mut predecessors = std::collections::BTreeSet::new();
    for p in guarded
        .iter()
        .filter(|c| c["edge"]["kind"] == "Borrow" && c["edge"]["borrowed"].get("Field").is_some())
    {
        let choices = p["branch_choices"].as_array().unwrap();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0]["from"], 0);
        let chosen = choices[0]["chosen"].as_array().unwrap();
        assert_eq!(chosen.len(), 1);
        predecessors.insert(chosen[0].as_u64().unwrap());
    }
    assert_eq!(predecessors.len(), 2);
    let moved = viewer["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["statement"] == "_0 = move p")
        .unwrap();
    let releases: Vec<_> = moved["phases"][0]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| {
            a["action"]["RemoveEdge"]["edge"]["borrowed"]
                .get("Field")
                .is_some()
        })
        .collect();
    assert_eq!(releases.len(), 2);
    assert_ne!(releases[0]["condition"], releases[1]["condition"]);
}

#[test]
fn independent_fields_reborrows_input_lifetimes_and_loop_backedge() {
    let (disjoint, _) = live_case("disjoint");
    assert!(disjoint["points"].as_array().unwrap().iter().any(|p| {
        p["phases"][3]["after"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "Borrow")
            .count()
            == 2
    }));
    let (nested, _) = live_case("nested");
    assert!(
        nested["loans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["borrowed"].get("Deref").is_some())
    );
    let (shared, _) = live_case("shared_field");
    assert!(
        shared["points"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|p| p["phases"][0]["actions"].as_array().unwrap())
            .any(|a| a["action"]["Expand"]["capability"] == "Read")
    );
    let (returned, _) = live_case("return_arg");
    let exit = returned["blocks"][0]["exit"]["edges"].as_array().unwrap();
    assert!(
        exit.iter()
            .any(|e| e["kind"] == "InitialBorrowFlow" && e["argument"] == 1)
    );
    assert!(
        exit.iter()
            .any(|e| e["kind"] == "Borrow" && e["assigned"]["reference"] == 0)
    );
    let (cycled, _) = live_case("loop_fields");
    let header = cycled["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| {
            b["incoming"].as_array().unwrap().iter().any(|pred| {
                pred["predecessor"]
                    .as_u64()
                    .is_some_and(|p| p > b["block"].as_u64().unwrap())
            })
        })
        .unwrap();
    assert!(header["entry"]["edges"].as_array().unwrap().is_empty());
    assert!(header["incoming"].as_array().unwrap().iter().any(|pred| {
        pred["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["action"].get("Expand").is_some())
    }));
    let tmp = tempfile::tempdir().unwrap();
    let unsupported = run(
        PROJECTED,
        "loop_borrow",
        tmp.path(),
        &tmp.path().join("case.llbc"),
    );
    assert!(!unsupported.status.success());
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("loop abstraction"));
    assert!(!tmp.path().join("pcg.json").exists());
}

#[test]
fn a_call_without_a_mir_return_target_has_no_normal_pcg_successor() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("diverging_call.rs");
    std::fs::write(&fixture,
        "extern \"Rust\" { fn halt() -> !; }
         pub fn diverge(x: &mut i32) { *x = 1; unsafe { halt() } }").unwrap();
    let output = temp.path().join("viewer");
    let result = run(fixture.to_str().unwrap(), "diverge", &output, &temp.path().join("out.llbc"));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let analysis: Value = serde_json::from_slice(&std::fs::read(output.join("analysis.json")).unwrap()).unwrap();
    let call = analysis["points"].as_array().unwrap().iter()
        .find(|p| p.get("callee").is_some()).unwrap();
    let block = analysis["blocks"].as_array().unwrap().iter()
        .find(|b| b["block"] == call["location"]["block"]).unwrap();
    assert!(block["successors"].as_array().unwrap().is_empty());
    assert!(!block["unwind"].is_null());
}

#[test]
fn direct_call_lifetime_dependency_is_anchored_to_its_normal_return() {
    let (result, _) = live_case("call_ref");
    let p = result["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p.get("callee").is_some())
        .unwrap();
    let block = result["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["block"] == p["location"]["block"])
        .unwrap();
    assert!(!block["unwind"].is_null());
    assert!(
        !block["successors"]
            .as_array()
            .unwrap()
            .contains(&block["unwind"])
    );
    let edge = p["phases"][3]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["action"]["AddEdge"]["edge"])
        .find(|e| e["kind"] == "CallAbstraction")
        .unwrap();
    assert_eq!(edge["callee"], p["callee"]);
    assert_eq!(edge["location"], p["location"]);
    assert!(
        p["phases"][3]["borrowck_queries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|q| q["Outlives"]["result"] == true)
    );
    let skipped = result["unindexed_shared_reborrows"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert!(
        result["loans"]
            .as_array()
            .unwrap()
            .iter()
            .all(|loan| loan["reserve"] != skipped[0])
    );
    let (value, _) = live_case("call_value");
    assert!(
        value["points"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p.get("callee").is_some())
            .all(|p| p["phases"][3]["after"]["edges"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["kind"] != "CallAbstraction"))
    );
}

#[test]
fn shared_reborrow_of_referent_field_keeps_a_pcg_edge_without_a_compiler_loan() {
    let (core, viewer) = live_case("shared_field_reborrow");
    let point = viewer["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["statement"].as_str().unwrap().contains(" = &"))
        .unwrap();
    assert_eq!(
        core["unindexed_shared_reborrows"],
        serde_json::json!([point["location"]]),
    );
    assert_eq!(core["loans"], serde_json::json!([]));
    let creation = point["phases"][3]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["action"]["AddEdge"])
        .find(|action| action["edge"]["kind"] == "Borrow")
        .unwrap();
    assert_eq!(creation["initializes_reference"], true);
    let edge = &creation["edge"];
    assert_eq!(edge["borrow_kind"], "Shared");
    assert_eq!(edge["location"], point["location"]);
    assert_eq!(edge["borrowed"]["Field"]["local"], 1);

    let (indexed, _) = live_case("shared_field");
    assert_eq!(indexed["unindexed_shared_reborrows"], serde_json::json!([]));
    assert_eq!(indexed["loans"].as_array().unwrap().len(), 2);
}

#[test]
fn raw_pointer_values_are_copied_without_accessing_their_targets() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_pointer_values.rs");
    let (core, viewer) = live_fixture(fixture, "same");
    let compare = viewer["points"].as_array().unwrap().iter().find(|point|
        point["statement"].as_str().is_some_and(|text| text.contains(" == "))
    ).unwrap();
    let action = &compare["phases"][1]["actions"][0]["action"]["MoveProjectedValue"];
    assert!(action["place"].get("Local").is_some());
    assert!(action["additional_places"][0].get("Local").is_some());
    assert!(core["loans"].as_array().unwrap().is_empty());
    assert!(core["points"].as_array().unwrap().iter().all(|point| {
        point["phases"].as_array().unwrap().iter().all(|phase| {
            phase["after"]["edges"].as_array().unwrap().iter().all(|edge| edge["kind"] != "Borrow")
        })
    }));

    for (function, capability) in [("take_const", "Read"), ("take_mut", "Exclusive")] {
        let (core, viewer) = live_fixture(fixture, function);
        let point = viewer["points"].as_array().unwrap().iter().find(|point|
            point["statement"].as_str().is_some_and(|text| text.contains("&raw"))
        ).unwrap();
        let operands = &point["phases"][0];
        assert!(operands["actions"].as_array().unwrap().iter().any(|a|
            a["action"]["Require"] == serde_json::json!({"place":{"Local":1}, "capability":capability})
        ));
        assert_eq!(operands["before"], operands["after"]);
        assert_eq!(core["loans"], serde_json::json!([]));
        assert_eq!(point["phases"][3]["after"]["edges"],
            serde_json::json!([{"kind":"Delegation", "source":{"Local":1}, "source_at":null, "pointer":0}]));
    }

    let (core, viewer) = live_fixture(fixture, "dereference");
    assert_eq!(core["loans"], serde_json::json!([]));
    let read = viewer["points"].as_array().unwrap().iter().find(|point|
        point["statement"].as_str().unwrap().contains("copy (*pointer)")
    ).unwrap();
    assert_eq!(read["phases"][0]["after"]["edges"], serde_json::json!([
        {"kind":"RawDeref","pointer":1,"pointer_at":null,"pointee_at":null}
    ]));
}

#[test]
fn opaque_type_with_a_raw_pointer_argument_can_be_borrowed() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_pointer_values.rs");
    let (core, viewer) = live_fixture(fixture, "load_atomic_pointer");
    assert!(viewer["locals"][1].get("type_regions").is_none());
    assert_eq!(core["loans"], serde_json::json!([]));
    let point = viewer["points"].as_array().unwrap().iter().find(|point|
        point["phases"][3]["after"]["edges"].as_array().unwrap().iter().any(|edge|
            edge["kind"] == "Borrow" && edge["borrowed"]["Field"]["local"] == 1)
    ).unwrap();
    assert_eq!(core["unindexed_shared_reborrows"], serde_json::json!([point["location"]]));
}

#[test]
fn raw_reborrow_needs_the_current_delegation() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_pointer_values.rs");
    let (core, viewer) = live_fixture(fixture, "reborrow_raw");
    let point = viewer["points"].as_array().unwrap().iter().find(|p|
        p["statement"].as_str().unwrap().contains("&mut (*pointer)")
    ).unwrap();
    let phases = point["phases"].as_array().unwrap();
    let pre = phases[0]["actions"].as_array().unwrap();
    let expansion = pre.iter().position(|a|
        a["action"]["AddEdge"]["edge"]["kind"] == "RawDeref"
    ).unwrap();
    assert!(pre[expansion + 1]["action"].get("UpdateRawDerefCapabilities").is_some());
    assert!(core["loans"].as_array().unwrap().iter().all(|loan| loan["reserve"] != point["location"]));
    assert!(phases[3]["after"]["edges"].as_array().unwrap().iter().any(|e|
        e["kind"] == "Borrow" && e["borrow_kind"] == "Mutable"
    ));

    let (_, viewer) = live_fixture(fixture, "replace_address");
    let reads: Vec<_> = viewer["points"].as_array().unwrap().iter().filter(|point|
        point["statement"].as_str().unwrap().contains("copy (*pointer)")
    ).collect();
    assert_eq!(reads.len(), 2);
    let edges = |i: usize| reads[i]["phases"][0]["after"]["edges"].as_array().unwrap();
    assert!(edges(0).iter().any(|edge| edge["kind"] == "Delegation"));
    assert!(edges(1).iter().all(|edge| edge["kind"] != "Delegation"));
    assert!(edges(1).iter().any(|edge| edge["kind"] == "RawDeref"));
}

#[test]
fn raw_projection_expands_each_layer_of_a_recursive_type() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_pointer_values.rs");
    let (core, viewer) = live_fixture(fixture, "update_next");
    assert_eq!(core["loans"], serde_json::json!([]));
    let write = viewer["points"].as_array().unwrap().iter().find(|point|
        point["statement"].as_str().unwrap().contains(".value =")
    ).unwrap();
    let before_write = &write["phases"][2];
    let edges = before_write["after"]["edges"].as_array().unwrap();
    assert!(edges.iter().any(|edge| edge["kind"] == "Deref"));
    assert!(edges.iter().any(|edge| edge["kind"] == "RawDeref"
        && edge["pointer"]["place"] == serde_json::json!({"Deref":1})));
    assert!(edges.iter().any(|edge| edge["kind"] == "RawDeref"
        && edge["pointer"]["projection"].is_number()));
    assert!(edges.iter().all(|edge| edge["kind"] != "Delegation"));
    assert!(before_write["after"]["capabilities"].as_array().unwrap().iter().any(|entry|
        entry["capability"] == "Write" && entry["place"]["Field"].is_object()));
}

#[test]
fn opaque_raw_dereferences_do_not_invent_a_delegation_or_rustc_loan() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_pointer_values.rs");
    for (function, borrow_kind, projected) in [
        ("drop_from_cell", "TwoPhaseMutable", false),
        ("borrow_raw_field", "Shared", true),
    ] {
        let (core, viewer) = live_fixture(fixture, function);
        let raw_point = viewer["points"].as_array().unwrap().iter().find(|point|
            point["phases"][0]["actions"].as_array().unwrap().iter().any(|action|
                action["action"]["AddEdge"]["edge"]["kind"] == "RawDeref")
        ).unwrap();
        let phases = raw_point["phases"].as_array().unwrap();
        let edge = phases[0]["after"]["edges"].as_array().unwrap().iter().find(|edge|
            edge["kind"] == "RawDeref"
        ).unwrap();
        assert_eq!(edge["pointer"].is_object(), projected);
        assert!(phases[3]["after"]["edges"].as_array().unwrap().iter().any(|edge|
            edge["kind"] == "Borrow" && edge["borrow_kind"] == borrow_kind
        ));
        assert!(phases.iter().all(|phase| phase["after"]["edges"].as_array().unwrap().iter().all(|edge|
            edge["kind"] != "Delegation"
        )));
        assert!(core["loans"].as_array().unwrap().iter().all(|loan| loan["reserve"] != raw_point["location"]));
    }
}

#[test]
fn a_whole_owned_read_preserves_the_expansion_of_a_shared_borrowed_field() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("blocked_field.rs");
    std::fs::write(&source, r#"
        pub struct Pair { pub x: u32, pub y: bool }
        pub fn read() -> u32 {
            let mut pair = Pair { x: 7, y: true };
            let x = &pair.x;
            pair.y = false;
            let _whole = &pair;
            *x
        }
    "#).unwrap();
    let (core, viewer) = live_fixture(source.to_str().unwrap(), "read");
    let local = core["locals"].as_array().unwrap().iter()
        .find(|l| l["name"] == "pair").unwrap();
    let base = serde_json::json!({"Local":local["id"]});
    let left = serde_json::json!({"Field":{"local":local["id"],"projection":0}});
    let right = serde_json::json!({"Field":{"local":local["id"],"projection":1}});
    let before_write = &viewer["points"].as_array().unwrap().iter().find(|point|
        point["statement"].as_str().is_some_and(|text| text.contains(".y ="))
    ).unwrap()["phases"][2];
    let changes: Vec<_> = before_write["actions"].as_array().unwrap().iter()
        .filter_map(|row| row["action"].get("SetCapability")).collect();
    assert_eq!(changes[0]["place"], right);
    assert_eq!(changes[0]["from"], "Read");
    assert_eq!(changes[0]["to"], "Exclusive");
    assert_eq!(changes[1]["place"], base);
    assert_eq!(changes[1]["from"], "Read");
    assert!(changes[1]["to"].is_null());
    let before_borrow = &viewer["points"].as_array().unwrap().iter().find(|point|
        point["statement"].as_str().is_some_and(|text| text.contains("= &pair"))
            && !point["statement"].as_str().unwrap().contains(".x")
    ).unwrap()["phases"][0];
    let changes: Vec<_> = before_borrow["actions"].as_array().unwrap().iter()
        .map(|row| &row["action"]).filter_map(|action| action.get("SetCapability"))
        .collect();
    assert_eq!(changes.iter().map(|change| &change["place"]).collect::<Vec<_>>(), vec![&right, &base]);
    assert!(changes.iter().all(|change| change["to"] == "Read"));
    assert!(before_borrow["actions"].as_array().unwrap().iter().all(|row| row["action"].get("Collapse").is_none()));
    assert!(before_borrow["after"]["edges"].as_array().unwrap().iter().any(|edge|
        edge["kind"] == "Borrow" && edge["borrowed"] == left));
}

#[test]
fn two_phase_repack_preserves_the_reference_field_for_a_later_read() {
    let (_, viewer) = live_case("two_phase_through_field");
    let points = viewer["points"].as_array().unwrap();
    let reservation = points.iter().find(|point| {
        point["statement"].as_str().unwrap().contains("&two-phase-mut")
    }).unwrap();
    let expansions: Vec<_> = reservation["phases"][0]["actions"]
        .as_array().unwrap().iter().filter_map(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            (edge["kind"] == "ProjectionExpansion" && edge["from"].get("base").is_none())
                .then_some(edge)
        }).collect();
    assert_eq!(expansions.len(), 2);
    for edge in expansions {
        assert_eq!(edge["from"]["label"]["location"], reservation["location"]);
        assert_eq!(edge["from"]["label"]["phase"], "pre_operands");
    }
    let has_action = |point: &Value, matches: fn(&Value) -> bool| {
        point["phases"].as_array().unwrap().iter()
            .flat_map(|phase| phase["actions"].as_array().unwrap().iter())
            .any(|action| matches(&action["action"]))
    };
    let repack = points.iter().position(|point| {
        has_action(point, |action| action.get("RepackProjection").is_some())
    }).unwrap();
    assert!(points[repack + 1..].iter().any(|point| {
        has_action(point, |action| {
            let required = &action["Require"];
            required["capability"] == "Read" && required["place"].get("DerefField").is_some()
        })
    }));
    let result = points.iter().find_map(|point| point.get("return_unblock")).unwrap();
    assert!(result.get("stalled").is_none());
}

#[test]
fn two_phase_reservation_retains_read_until_rustc_activation() {
    let (result, viewer) = live_case("two_phase_call");
    let points = viewer["points"].as_array().unwrap();
    let reserve = points
        .iter()
        .find(|p| {
            p["phases"][3]["after"]["edges"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["borrow_kind"] == "TwoPhaseMutable")
        })
        .unwrap();
    let is_read = |p: &Value| {
        p["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["place"]["Local"] == 1 && c["capability"] == "Read")
    };
    assert!(is_read(&reserve["phases"][3]["after"]));
    let events: Vec<_> = points
        .iter()
        .filter(|p| {
            p["phases"][0]["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"]["SetCapability"]["reason"] == "TwoPhaseActivation")
        })
        .collect();
    assert_eq!(events.len(), 1);
    assert!(events[0]["statement"].as_str().unwrap().contains("write"));
    assert!(!is_read(&events[0]["phases"][0]["after"]));
    assert!(!result["loans"].as_array().unwrap().is_empty());
}

#[test]
fn direct_call_edges_follow_transitive_bounds_only_in_the_declared_direction() {
    for (name, expected) in [("transitive_call", 1), ("independent_call", 0)] {
        let (_, viewer) = live_case(name);
        let call = viewer["points"].as_array().unwrap().iter()
            .find(|point| point.get("callee").is_some()).unwrap();
        let edges = call["phases"][3]["after"]["edges"].as_array().unwrap();
        assert_eq!(edges.iter().filter(|edge| edge["kind"] == "CallAbstraction").count(), expected, "{name}");
    }
}

#[test]
fn reference_inputs_with_one_result_form_one_coupled_call_edge() {
    let (_, viewer) = live_case("call_choose");
    let point = viewer["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p.get("callee").is_some())
        .unwrap();
    let moving = point["phases"][1]["actions"].as_array().unwrap();
    let creation = &moving[0]["action"]["MoveProjectedValue"];
    let rest = creation["additional_places"].as_array().unwrap();
    assert!(!rest.is_empty());
    for place in std::iter::once(&creation["place"]).chain(rest) {
        assert!(moving[0]["after"]["capabilities"].as_array().unwrap().iter().any(|cap|
            cap["place"] == *place && cap["capability"] == "Write"));
    }
    assert_eq!(moving.len(), rest.len() + 1);
    for (step, place) in moving[1..].iter().zip(rest) {
        assert_eq!(step["action"]["LabelPlace"]["place"], *place);
    }
    let post = &point["phases"][3];
    let first = &post["actions"][0];
    assert!(first["action"].get("LabelProjection").is_some());
    let destination = &first["destination_initialization"];
    assert!(destination.get("Local").is_some());
    for (state, letter) in [(&post["before"], "Write"), (&first["after"], "Exclusive")] {
        assert!(state["capabilities"].as_array().unwrap().iter().any(|cap|
            cap["place"] == *destination && cap["capability"] == letter));
    }
    let edges: Vec<_> = point["phases"][3]["after"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "CallAbstraction")
        .collect();
    assert_eq!(edges.len(), 1);
    let inputs = edges[0]["from"].as_array().unwrap();
    assert_eq!(inputs.len(), 2);
    assert_ne!(inputs[0]["reference"], inputs[1]["reference"]);
    assert!(
        inputs
            .iter()
            .all(|p| p["label"]["phase"] == "post_main"
                && p["base_label"]["phase"] == "post_operands")
    );
}

#[test]
fn erased_fake_read_keeps_call_result_live_through_argument_cleanup() {
    let (_, viewer) = live_case("erased_reference_read");
    let points = viewer["points"].as_array().unwrap();
    let call = points.iter().find(|p| p.get("callee").is_some()).unwrap();
    let call_block = call["location"]["block"].as_u64().unwrap();
    let succ = viewer["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["block"] == call_block)
        .unwrap()["successors"][0]
        .as_u64()
        .unwrap();
    let cleanup: Vec<_> = points
        .iter()
        .filter(|p| p["location"]["block"] == succ)
        .take_while(|p| {
            p["statement"]
                .as_str()
                .unwrap()
                .starts_with("storage_dead(_")
                && !p["statement"].as_str().unwrap().contains("unused")
        })
        .collect();
    assert!(!cleanup.is_empty());
    for op in cleanup {
        assert!(
            op["phases"][0]["after"]["edges"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["kind"] == "CallAbstraction")
        );
    }
    let dead = points
        .iter()
        .find(|p| p["statement"] == "storage_dead(_unused)")
        .unwrap();
    assert!(
        dead["phases"][0]["after"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["kind"] != "CallAbstraction")
    );
}

fn join_block(name: &str) -> Value {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/join_bridges.rs"
    );
    let (analysis, _) = live_fixture(fixture, name);
    let mut joins = analysis["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["incoming"].as_array().unwrap().len() == 2);
    let join = joins.next().unwrap().clone();
    assert!(joins.next().is_none());
    join
}

#[test]
fn scalar_storage_death_preserves_both_conditional_borrow_sources() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("conditional_storage.rs");
    std::fs::write(
        &source,
        "pub fn conditional_storage(left: bool) {
             let x = 0;
             let ra: &i32;
             let rb: &i32;
             if left { ra = &x; rb = &*ra; }
             else { rb = &x; ra = &*rb; }
             let _y = *ra;
             let _z = *rb;
         }",
    ).unwrap();
    let (core, viewer) = live_fixture(source.to_str().unwrap(), "conditional_storage");
    let local = core["locals"].as_array().unwrap().iter()
        .find(|local| local["name"] == "x").unwrap()["id"].clone();
    let death = viewer["points"].as_array().unwrap().iter()
        .find(|p| p["statement"] == "storage_dead(x)").unwrap();
    assert_eq!(death["loans_before"], serde_json::json!([]));
    let phase = &death["phases"][2];
    let actions = phase["actions"].as_array().unwrap();
    let label = &actions[0];
    let location = serde_json::json!({"location": death["location"], "phase": "pre_main"});
    assert_eq!(label["action"]["LabelPlace"]["snapshot"], location);
    assert_eq!(label["action"]["LabelPlace"]["place"]["Local"], local);
    let loan_conditions = |graph: &Value, historical: bool| {
        graph["edge_conditions"].as_array().unwrap().iter()
            .filter_map(|condition| {
                let edge = &condition["edge"];
                if edge["kind"] != "Borrow" || edge["borrowed"]["Local"] != local {
                    return None;
                }
                if historical {
                    assert_eq!(edge["borrowed_at"], location);
                } else {
                    assert!(edge["borrowed_at"].is_null());
                }
                Some((edge["location"].clone(), condition["branch_choices"].clone()))
            }).collect::<Vec<_>>()
    };
    let before = loan_conditions(&phase["before"], false);
    assert_eq!(before.len(), 2);
    assert_ne!(before[0].1, before[1].1);
    assert_eq!(loan_conditions(&label["after"], true), before);
    let transitions: Vec<_> = actions.iter().filter_map(|action| {
        let transition = action["action"].get("SetCapability")?;
        (transition["place"]["Local"] == local)
            .then(|| (transition["from"].as_str().unwrap(), transition["to"].as_str().unwrap()))
    }).collect();
    assert_eq!(transitions, [("Read", "Exclusive"), ("Exclusive", "Write")]);
    let final_actions = death["phases"][3]["actions"].as_array().unwrap();
    assert_eq!(final_actions.last().unwrap()["action"]["Deallocate"]["local"], local);
}

#[test]
fn conditional_loans_merge_without_repacking_the_unborrowed_owner() {
    for (name, expected) in [
        ("conditional_unique", None),
        ("conditional_shared", Some("Read")),
    ] {
        let join = join_block(name);
        assert!(
            join["incoming"]
                .as_array()
                .unwrap()
                .iter()
                .all(|edge| edge["actions"].as_array().unwrap().is_empty())
        );
        let caps = join["entry"]["capabilities"].as_array().unwrap();
        for owner in [2, 3] {
            let cap = caps
                .iter()
                .find(|c| c["place"]["Local"] == owner)
                .and_then(|c| c["capability"].as_str());
            assert_eq!(cap, expected, "{name}, owner _{owner}");
        }
    }
}

fn only_nonempty_bridge(join: &Value) -> &Value {
    let mut edges = join["incoming"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|edge| !edge["actions"].as_array().unwrap().is_empty());
    let edge = edges.next().unwrap();
    assert!(edges.next().is_none());
    edge
}

#[test]
fn intact_predecessor_expands_before_weakening_the_moved_field() {
    let join = join_block("partial_move");
    let steps = only_nonempty_bridge(&join)["actions"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    let expand = &steps[0]["action"]["Expand"];
    assert_eq!(expand["base"]["Local"], 1);
    assert_eq!(expand["capability"], "Exclusive");
    let weaken = &steps[1]["action"]["SetCapability"];
    assert_eq!(weaken["place"], expand["fields"][0]);
    assert_eq!(weaken["from"], "Exclusive");
    assert_eq!(weaken["to"], "Write");
    assert_eq!(weaken["reason"], "ControlFlowJoin");
    for (field, expected) in [(0, "Write"), (1, "Exclusive")] {
        assert!(
            join["entry"]["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["place"] == expand["fields"][field] && c["capability"] == expected)
        );
    }
}

#[test]
fn shared_loan_is_labelled_in_state_and_regained_before_weakening() {
    let join = join_block("shared_or_moved");
    let edge = only_nonempty_bridge(&join);
    let steps = edge["actions"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    for (step, (from, to, reason)) in steps.iter().zip([
        ("Read", "Exclusive", "RestoreUnblocked"),
        ("Exclusive", "Write", "ControlFlowJoin"),
    ]) {
        let change = &step["action"]["SetCapability"];
        assert_eq!(change["place"]["Local"], 1);
        assert_eq!(change["from"], from);
        assert_eq!(change["to"], to);
        assert_eq!(change["reason"], reason);
    }
    assert!(join["entry"]["edges"].as_array().unwrap().iter().any(|e| {
        e["kind"] == "Borrow"
            && e["borrowed"]["Local"] == 1
            && e["borrowed_at"]["after_block"] == edge["predecessor"]
    }));
}

#[test]
fn shared_read_at_join_preserves_the_referent_capability() {
    let join = join_block("read_projection");
    assert!(
        join["incoming"]
            .as_array()
            .unwrap()
            .iter()
            .all(|edge| edge["actions"].as_array().unwrap().is_empty())
    );
    let caps = join["entry"]["capabilities"].as_array().unwrap();
    for place in [
        serde_json::json!({"Local": 1}),
        serde_json::json!({"Deref": 1}),
    ] {
        assert!(
            caps.iter()
                .any(|c| c["place"] == place && c["capability"] == "Read")
        );
    }
}

const BRANCH_STORAGE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/branch_storage.rs"
);

fn storage_join(analysis: &Value) -> &Value {
    analysis["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2)
        .unwrap()
}

#[test]
fn each_branch_retires_only_its_temporary_and_keeps_the_borrow_source() {
    for (name, expected) in [("one", 1), ("two", 2)] {
        let (analysis, _) = live_fixture(BRANCH_STORAGE, name);
        let join = storage_join(&analysis);
        let mut retired = std::collections::BTreeSet::new();
        for path in join["incoming"].as_array().unwrap() {
            let actions = path["actions"].as_array().unwrap();
            if actions.is_empty() {
                continue;
            }
            assert_eq!(actions.len(), 1);
            let local = actions[0]["action"]["Deallocate"]["local"]
                .as_u64()
                .unwrap();
            assert!(retired.insert(local));
            let entry = &join["entry"];
            assert_eq!(entry["owned"][local as usize]["allocated"], false);
            assert!(
                entry["capabilities"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|c| c["place"]["Local"] != local)
            );
            assert!(
                entry["edge_conditions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|guard| {
                        let edge = &guard["edge"];
                        edge["kind"] == "Borrow"
                            && edge["borrowed"]["Local"] == local
                            && edge["borrowed_at"]["after_block"] == path["predecessor"]
                            && !guard["branch_choices"].as_array().unwrap().is_empty()
                    })
            );
        }
        assert_eq!(retired.len(), expected, "{name}");
    }
}

#[test]
fn borrowed_temporary_field_folds_before_its_storage_is_retired() {
    let (analysis, _) = live_fixture(BRANCH_STORAGE, "field");
    let join = storage_join(&analysis);
    let path = only_nonempty_bridge(join);
    let actions = path["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2);
    let collapse = &actions[0]["action"]["Collapse"];
    let local = actions[1]["action"]["Deallocate"]["local"]
        .as_u64()
        .unwrap();
    assert_eq!(collapse["base"]["Local"], local);
    assert_eq!(collapse["capability"], "Read");
    assert!(
        join["entry"]["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "Borrow"
                && e["borrowed"] == collapse["fields"][0]
                && e["borrowed_at"]["after_block"] == path["predecessor"])
    );
}

#[test]
fn write_through_conditional_reference_does_not_reallocate_temporary() {
    let (analysis, viewer) = live_fixture(BRANCH_STORAGE, "write");
    let join = storage_join(&analysis);
    let local = only_nonempty_bridge(join)["actions"][0]["action"]["Deallocate"]["local"]
        .as_u64()
        .unwrap() as usize;
    let write = viewer["points"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["statement"].as_str().unwrap().starts_with("(*r) ="))
        .unwrap();
    let after = &write["phases"][3]["after"];
    assert_eq!(after["owned"][local]["allocated"], false);
    assert_eq!(after["owned"][local]["initialized"], false);
    assert!(
        after["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["place"]["Deref"].is_number() && c["capability"] == "Exclusive")
    );
}

const BORROWED_FIELDS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/borrowed_fields.rs"
);

#[test]
fn borrowed_aggregate_expands_as_one_edge_and_preserves_sibling_permissions() {
    let point = |name: &str, text: &str| {
        let (_, view) = live_fixture(BORROWED_FIELDS, name);
        view["points"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["statement"].as_str().unwrap().contains(text))
            .unwrap()
            .clone()
    };
    let shared = point("shared", "copy ((*token)).0");
    let write = point("write", "x = const 7");
    for (graph, children, caps) in [
        (&shared["phases"][0]["after"], 1, vec!["Read"]),
        (&write["phases"][2]["after"], 2, vec!["Write", "Exclusive"]),
        (
            &write["phases"][3]["after"],
            2,
            vec!["Exclusive", "Exclusive"],
        ),
    ] {
        let expansions: Vec<_> = graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "BorrowExpansion")
            .collect();
        assert_eq!(expansions.len(), 1);
        let edge = expansions[0];
        assert_eq!(edge["base"]["Deref"], 1);
        let fields = edge["fields"].as_array().unwrap();
        assert_eq!(fields.len(), children);
        for (field, expected) in fields.iter().zip(caps) {
            let cap = graph["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| &c["place"] == field)
                .unwrap();
            assert_eq!(cap["capability"], expected);
        }
    }
    let nested = point("nested", "r = &mut");
    let edges = nested["phases"][3]["after"]["edges"].as_array().unwrap();
    let outer = edges
        .iter()
        .find(|e| e["kind"] == "BorrowExpansion" && e["base"]["Deref"] == 1)
        .unwrap();
    let inner = edges
        .iter()
        .find(|e| e["kind"] == "BorrowExpansion" && e["base"] == outer["fields"][0])
        .unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e["kind"] == "Borrow" && e["borrowed"] == inner["fields"][0])
    );
}

#[test]
fn field_borrows_preserve_the_originating_branch_and_loop_entry() {
    let (branch, _) = live_fixture(BORROWED_FIELDS, "branch");
    let join = branch["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2)
        .unwrap();
    let mut witnesses = std::collections::BTreeSet::new();
    for guard in join["entry"]["edge_conditions"].as_array().unwrap() {
        let edge = &guard["edge"];
        if edge["kind"] == "Borrow" && edge["borrowed"].get("Field").is_some() {
            let choice = &guard["branch_choices"][0];
            assert_eq!(choice["from"], 0);
            witnesses.insert((
                edge["borrowed"]["Field"]["projection"].as_u64().unwrap(),
                choice["chosen"][0].as_u64().unwrap(),
            ));
        }
    }
    assert_eq!(witnesses, [(0, 1), (1, 2)].into_iter().collect());
    let (loops, _) = live_fixture(BORROWED_FIELDS, "read_in_loop");
    let head = loops["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2)
        .unwrap();
    for incoming in head["incoming"].as_array().unwrap() {
        let added: Vec<_> = incoming["actions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| a["action"].get("AddEdge"))
            .collect();
        assert!(added.iter().any(|a| a["edge"]["kind"] == "Deref"
            && a["edge"]["projection"]["label"]["loop_head"] == head["block"]));
        assert!(added.iter().any(|a| a["edge"]["kind"] == "BorrowExpansion"
            && a["edge"]["fields"].as_array().unwrap().len() == 2));
    }
}

#[test]
fn retiring_a_reference_keeps_the_returned_loan_and_removes_current_sibling_capabilities() {
    let (_, viewer) = live_fixture(BORROWED_FIELDS, "return_field");
    let points = viewer["points"].as_array().unwrap();
    let dead = points
        .iter()
        .find(|p| p["statement"] == "storage_dead(pair)")
        .unwrap();
    let after = &dead["phases"][3]["after"];
    assert_eq!(after["owned"][1]["allocated"], false);
    assert!(
        after["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| { c["place"]["Deref"] != 1 && c["place"]["Field"]["local"] != 1 })
    );
    assert!(after["edges"].as_array().unwrap().iter().any(|e| {
        e["kind"] == "Borrow"
            && e["borrowed"]["Field"]["local"] == 1
            && e["borrowed_at"].is_object()
    }));
}

#[test]
fn loop_stamps_only_the_deref_rebuilt_for_a_directly_blocked_field() {
    for (name, blocked) in [("held_field_in_loop", true), ("other_field_in_loop", false)] {
        let (core, _) = live_fixture(BORROWED_FIELDS, name);
        let head = core["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["incoming"].as_array().unwrap().len() == 2)
            .unwrap();
        let edges = head["entry"]["edges"].as_array().unwrap();
        let deref = edges
            .iter()
            .find(|e| e["kind"] == "Deref" && e["reference"] == 1)
            .unwrap();
        let flow = edges
            .iter()
            .find(|e| e["kind"] == "InitialBorrowFlow" && e["argument"] == 1)
            .unwrap();
        assert_eq!(flow["to"]["label"]["phase"], "pre_operands");
        if blocked {
            assert_eq!(deref["projection"]["label"]["loop_head"], head["block"]);
        } else {
            assert_eq!(deref["projection"]["label"], flow["to"]["label"]);
        }
        for incoming in head["incoming"].as_array().unwrap() {
            assert!(
                incoming["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|a| a["action"].get("AddEdge").is_none()),
                "existing field expansions remain available on both edges"
            );
        }
    }
}

#[test]
fn packing_finishes_both_field_loans_before_the_next_layer() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/field_comparison.rs"
    );
    let (_, viewer) = live_fixture(fixture, "field_comparison");
    let mut witnessed = false;
    for point in viewer["points"].as_array().unwrap() {
        let actions = point["phases"][0]["actions"].as_array().unwrap();
        let mut field_loans = Vec::new();
        let mut expansions = Vec::new();
        let mut parent_derefs = Vec::new();
        for (index, applied) in actions.iter().enumerate() {
            let edge = &applied["action"]["RemoveEdge"]["edge"];
            match edge["kind"].as_str() {
                Some("Borrow") if edge["borrowed"].get("Field").is_some() => {
                    field_loans.push(index)
                }
                Some("BorrowExpansion") => expansions.push(index),
                Some("Deref") if matches!(edge["reference"].as_u64(), Some(1 | 2)) => {
                    parent_derefs.push(index)
                }
                _ => {}
            }
        }
        if field_loans.len() == 2 {
            assert_eq!((expansions.len(), parent_derefs.len()), (2, 2));
            assert!(field_loans[1] < expansions[0] && expansions[1] < parent_derefs[0]);
            witnessed = true;
        }
    }
    assert!(
        witnessed,
        "expected both field loans to expire at one program point"
    );
}

#[test]
fn dropping_owned_storage_preserves_the_reference_returned_from_a_field() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("drop_reborrowed_list.rs");
    std::fs::write(
        &fixture,
        "struct List<'a> { head: &'a mut str, tail: Option<Box<List<'a>>> }
         fn drop_reborrowed_list<'a>(list: List<'a>) -> &'a mut str { return list.head; }",
    ).unwrap();
    let (_, viewer) = live_fixture(fixture.to_str().unwrap(), "drop_reborrowed_list");
    let drop = viewer["points"].as_array().unwrap().iter()
        .find(|point| point["statement"].as_str().unwrap().starts_with("conditional_drop"))
        .expect("the owned list must be dropped");
    let phase = &drop["phases"][2];
    assert_eq!(phase["phase"], "pre_main");
    let actions = phase["actions"].as_array().unwrap();
    let label = actions.iter().position(|applied| {
        applied["action"]["LabelPlace"]["place"]["Local"] == 1
    }).expect("save the old field borrow before preparing the drop");
    let weaken: Vec<_> = actions.iter().enumerate().filter_map(|(index, applied)| {
        let transition = &applied["action"]["SetCapability"];
        (transition["place"]["Field"]["local"] == 1 && transition["to"] == "Write")
            .then(|| (index, transition["from"].as_str().unwrap().to_owned()))
    }).collect();
    let collapse = actions.iter().position(|applied| {
        applied["action"]["Collapse"]["base"]["Local"] == 1
            && applied["action"]["Collapse"]["capability"] == "Write"
    }).expect("restore the write capability for the whole list");
    assert_eq!(weaken.len(), 2);
    assert!(label < weaken[0].0 && weaken[1].0 < collapse);
    assert_eq!((&*weaken[0].1, &*weaken[1].1), ("ShallowExclusive", "Exclusive"));
    let historical = |graph: &Value| {
        graph["edges"].as_array().unwrap().iter().find_map(|edge| {
            (edge["kind"] == "Borrow" && edge["assigned"]["reference"] == 0
                && edge["borrowed"]["DerefField"]["local"] == 1)
                .then(|| edge["borrowed_at"].clone())
        }).unwrap()
    };
    let history = historical(&phase["after"]);
    assert_eq!(history["location"], drop["location"]);
    assert_eq!(history["phase"], "pre_main");
    let ret = viewer["points"].as_array().unwrap().iter()
        .find(|point| point["statement"] == "return").unwrap();
    assert_eq!(historical(&ret["phases"][0]["before"]), history);
}

#[test]
fn field_overwrite_routes_new_and_unchanged_projections_into_the_packed_value() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/field_overwrite.rs");
    let (core, _) = live_fixture(fixture, "replace_head");
    let points = core["points"].as_array().unwrap();
    let assignment = points.iter().find(|p| {
        p["phases"][2]["actions"].as_array().unwrap().iter().any(|a| {
            a["action"]["LabelPlaceForWrite"]["place"].get("Field").is_some()
        })
    }).unwrap();
    let replacement = assignment["phases"][3]["after"]["edges"].as_array().unwrap().iter()
        .find(|edge| edge["kind"] == "BorrowFlow" && edge["operand"] == "Move"
            && edge["to"]["reference"] == 1 && edge["to"]["base"]["Field"] == 0
            && edge["to"]["base_label"].is_null()).unwrap();
    assert_eq!(replacement["from"]["base_label"]["location"], assignment["location"]);
    assert_eq!(replacement["from"]["base_label"]["phase"], "post_operands");

    let packed: Vec<_> = points.iter().flat_map(|p| p["phases"][0]["actions"].as_array().unwrap())
        .filter_map(|a| a["action"].get("RepackProjection"))
        .map(|a| {
            assert_eq!(a["target"]["reference"], 1);
            a["source"]["base"]["Field"].as_u64().unwrap()
        }).collect();
    assert_eq!(packed, [0, 1]);

    let (borrowed, _) = live_fixture(fixture, "advance");
    let phase = borrowed["points"].as_array().unwrap().iter()
        .map(|point| &point["phases"][2])
        .find(|phase| phase["actions"].as_array().unwrap().iter()
            .any(|step| step["action"]["LabelPlaceForWrite"]["place"].get("Field").is_some()))
        .unwrap();
    let actions = phase["actions"].as_array().unwrap();
    let labels: Vec<_> = actions.iter().filter_map(|step| step["action"].get("LabelProjection"))
        .filter(|action| action["from"]["reference"] == 1 && action["from"]["label"].is_null()
            && action["to"]["label"]["phase"] == "pre_main")
        .collect();
    let [referent, owner] = labels.as_slice() else { panic!("expected both readable prefixes to be labelled") };
    assert_eq!(referent["from"]["base"], "Deref");
    assert!(owner["from"]["base"].is_null());
    assert_eq!(referent["from"]["region"], owner["from"]["region"]);
    let futures: Vec<_> = actions.iter().filter_map(|step| step["action"]["AddEdge"].get("edge"))
        .filter(|edge| edge["operand"]["Future"] == "ToFutureSelf").collect();
    let [future] = futures.as_slice() else { panic!("only the borrowed prefix has a future") };
    assert_eq!(future["from"], referent["to"]);
    assert_eq!(future["to"]["label"], "Future");
    assert_eq!(future["to"]["region"], referent["from"]["region"]);
    assert!(borrowed["points"].as_array().unwrap().iter().any(|p| {
        p["phases"][0]["actions"].as_array().unwrap().iter().any(|a| {
            let transition = &a["action"]["SetCapability"];
            transition["place"]["Deref"] == 1 && transition["to"] == "Exclusive"
        })
    }));
    let (read_only, _) = live_fixture(fixture, "remaining_bytes");
    assert!(read_only["points"].as_array().unwrap().iter()
        .flat_map(|point| point["phases"].as_array().unwrap())
        .flat_map(|phase| phase["actions"].as_array().unwrap()).all(|step|
            step["action"]["AddEdge"]["edge"]["operand"]["Future"] != "ToFutureSelf"));
}

#[test]
fn field_dereferences_keep_each_pointer_region_and_the_new_value() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/deref_field_paths.rs");
    let (core, _) = live_fixture(fixture, "read_through_field");
    let edges: Vec<_> = core["points"].as_array().unwrap().iter()
        .flat_map(|p| p["phases"][0]["actions"].as_array().unwrap())
        .map(|a| &a["action"]["AddEdge"]["edge"])
        .filter(|edge| edge["kind"] == "Deref").collect();
    let [outer, inner] = edges.as_slice() else { panic!("expected two dereferences") };
    assert_eq!(outer["projection"]["base"]["Field"], 0);
    assert_eq!(inner["projection"]["base"]["DerefField"], serde_json::json!({ "projection": 0, "depth": 1 }));
    assert_ne!(outer["projection"]["region"], inner["projection"]["region"]);
    assert!(core["points"].as_array().unwrap().iter().any(|point| {
        point["phases"][0]["actions"].as_array().unwrap().iter().any(|a| {
            a["action"]["Require"]["place"]["DerefFieldPath"]["depth"] == 2
        })
    }));

    let (core, _) = live_fixture(fixture, "replace_nested");
    let written = core["points"].as_array().unwrap().iter()
        .find(|point| point["phases"][2]["actions"].as_array().unwrap().iter().any(|step| {
            step["action"]["LabelPlaceForWrite"]["place"]["DerefField"]["projection"] == 0
        })).unwrap();
    assert!(written["phases"][3]["actions"].as_array().unwrap().iter().any(|step| {
        let edge = &step["action"]["AddEdge"]["edge"];
        edge["kind"] == "BorrowFlow" && edge["operand"] == "Move"
            && edge["to"]["base"]["DerefField"] == serde_json::json!({ "projection": 0, "depth": 1 })
            && edge["from"]["base_label"]["phase"] == "post_operands"
    }));

    let (core, _) = live_fixture(fixture, "write_two_fields");
    let local = &core["locals"][1];
    let siblings: Vec<_> = local["fields"].as_array().unwrap().iter().enumerate()
        .filter(|(_, field)| field["parent"]["Local"] == 1).collect();
    let [(pair_index, pair), (scalar_index, scalar)] = siblings.as_slice()
        else { panic!("expected two sibling reference fields") };
    assert_eq!(pair["region"], scalar["region"]);
    let fields: Vec<_> = core["points"].as_array().unwrap().iter()
        .flat_map(|point| point["phases"][2]["actions"].as_array().unwrap())
        .filter_map(|step| step["action"]["AddEdge"]["edge"]["projection"]["base"]["Field"].as_u64())
        .collect();
    assert_eq!(fields, [*pair_index as u64, *scalar_index as u64]);
}

#[test]
fn erased_reads_pack_fields_before_the_next_ullbc_operation() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/erased_reads.rs"
    );
    let (_, viewer) = live_fixture(fixture, "read_then_overwrite");
    let mut origins = Vec::new();
    for point in viewer["points"].as_array().unwrap() {
        for read in point["erased_reads"].as_array().into_iter().flatten() {
            origins.push(read["mir_origin"].clone());
            let phases = read["phases"].as_array().unwrap();
            assert_eq!(phases.len(), 4);
            let removed: Vec<_> = phases[0]["actions"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|a| a["action"]["RemoveEdge"]["edge"]["kind"].as_str())
                .collect();
            assert_eq!(removed, ["BorrowExpansion", "Deref"]);
            assert!(phases[2]["actions"].as_array().unwrap().iter().any(|a| {
                let req = &a["action"]["Require"];
                req["place"]["Local"] == read["local"] && req["capability"] == "Read"
            }));
            assert_eq!(phases[3]["after"], point["initial"]);
            assert!(
                point["phases"][0]["after"]["capabilities"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["place"]["Local"] == 1 && c["capability"] == "Exclusive")
            );
        }
    }
    assert_eq!(
        origins,
        vec![serde_json::json!([0, 2]), serde_json::json!([0, 5])]
    );
}

#[test]
fn loop_head_rebuilds_owned_region_projections_before_repack() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/boxed_region_values.rs");
    let (result, viewer) = live_fixture(fixture, "owned_box_repack");
    let head = result["blocks"].as_array().unwrap().iter().find(|block| {
        block["entry"]["edges"].as_array().unwrap().iter().any(|edge| {
            edge["kind"] == "InitialBorrowFlow" && edge["argument"] == 1
                && edge["to"]["label"]["loop_head"].as_u64().is_some()
                && edge["to"]["label"]["loop_head"] == block["block"]
        })
    }).expect("the caller's projection should enter the loop at its loop label");
    let expansions: Vec<_> = head["entry"]["edges"].as_array().unwrap().iter().filter(|edge| {
        edge["kind"] == "ProjectionExpansion" && edge["from"]["reference"] == 1
    }).collect();
    assert_eq!(expansions.len(), 3);
    assert!(expansions.iter().all(|edge| edge["from"]["label"]["loop_head"] == head["block"]));
    let stack_projections: Vec<_> = expansions.iter().filter_map(|edge| {
        edge["to"].as_array()?.iter().find(|target| target["base"]["Field"] == 2)
    }).collect();
    assert_eq!(stack_projections.len(), 2);
    assert!(stack_projections.iter().any(|projection| projection["base_label"].is_null()));
    assert!(stack_projections.iter().any(|projection| projection["base_label"]["before_join"] == head["block"]));

    let block = result["blocks"].as_array().unwrap().iter().find(|block| {
        block["incoming"].as_array().unwrap().iter().any(|edge| {
            edge["actions"].as_array().unwrap().iter().any(|step| {
                step["action"]["RepackProjection"]["snapshot"].get("erased_mir_origin").is_some()
            })
        })
    }).expect("the erased switch arm should perform its cleanup before merging");
    let incoming = block["incoming"].as_array().unwrap();
    assert_eq!(incoming.len(), 2);
    let actions = incoming.iter().find(|r| !r["actions"].as_array().unwrap().is_empty()).unwrap();
    let steps = actions["actions"].as_array().unwrap();
    assert_eq!(steps.len(), 7);
    for step in steps.iter().filter(|step| step["action"].get("RepackProjection").is_some()) {
        let snapshot = &step["action"]["RepackProjection"]["snapshot"];
        assert_eq!(snapshot["erased_mir_origin"], serde_json::json!([10, 0]));
        assert!(step["after"]["edge_conditions"].as_array().unwrap().iter().any(|entry| {
            entry["edge"]["from"]["base_label"] == *snapshot
                && entry["branch_choices"].as_array().unwrap().iter().any(|guard| {
                    guard["from"] == actions["predecessor"]
                        && guard["chosen"] == serde_json::json!([block["block"]])
                })
        }));
    }
    assert_eq!(incoming.iter().filter(|edge| edge["actions"].as_array().unwrap().is_empty()).count(), 1);
    let diagnostic = viewer["points"].as_array().unwrap().iter()
        .find_map(|point| point.get("return_unblock")).expect("normal return");
    assert!(!diagnostic["leaf_batches"].as_array().unwrap().is_empty());
    assert!(diagnostic.get("stalled").is_none());
}

#[test]
fn loop_head_reads_owned_fields_before_the_previous_value_is_replaced() {
    let (_, view) = live_fixture(BORROWED_FIELDS, "replace_in_loop");
    let head = view["blocks"].as_array().unwrap().iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let root = serde_json::json!({"Local": 1});
    let entry = head["entry"]["capabilities"].as_array().unwrap();
    let pair_caps: Vec<_> = entry.iter().filter(|row|
        row["place"] == root || row["place"]["Field"]["local"] == 1).collect();
    assert_eq!(pair_caps.len(), 3);
    assert!(pair_caps.iter().all(|row| row["capability"] == "Read"));
    let incoming = head["incoming"].as_array().unwrap();
    let entry_edge = incoming.iter().find(|edge| edge["predecessor"] == 0).unwrap();
    let owned = &entry_edge["actions"][0]["action"]["Expand"];
    assert_eq!(owned["base"], root);
    assert_eq!(owned["capability"], "Read");
    assert!(incoming.iter().all(|edge| edge["actions"].as_array().unwrap().iter()
        .any(|row| row["action"]["AddEdge"]["edge"]["kind"] == "BorrowExpansion")));
}

#[test]
fn whole_value_assignment_transports_each_distinct_type_region() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/aggregate_regions.rs"
    );
    for (f, movement) in [("copy_pair", "Copy"), ("move_pair", "Move")] {
        let (result, _) = live_fixture(fixture, f);
        let edge_kind = |e: &&Value| e["kind"] == "InitialBorrowFlow";
        let entry = &result["blocks"][0]["entry"];
        let initial: Vec<_> = entry["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(edge_kind)
            .collect();
        assert_eq!(initial.len(), 2);
        assert_ne!(initial[0]["to"]["region"], initial[1]["to"]["region"]);
        let main = result["points"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|p| p["phases"].as_array().unwrap())
            .find(|ph| {
                ph["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|a| a["action"]["AddEdge"]["edge"]["kind"] == "BorrowFlow")
            })
            .unwrap();
        let flows: Vec<_> = main["actions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|a| a["action"]["AddEdge"].get("edge"))
            .collect();
        assert_eq!(flows.len(), 2);
        assert_ne!(flows[0]["to"]["region"], flows[1]["to"]["region"]);
        assert_ne!(flows[0]["from"]["region"], flows[1]["from"]["region"]);
        for flow in flows {
            assert_eq!(flow["operand"], movement);
            assert_eq!(flow["from"]["reference"], 1);
            assert_eq!(flow["to"]["reference"], 0);
            assert_eq!(flow["from"]["base_label"].is_null(), movement == "Copy");
        }
        let q = main["borrowck_queries"].as_array().unwrap();
        assert_eq!(
            q.iter()
                .filter(|r| r["ProjectionOutlives"]["result"] == true)
                .count(),
            2
        );
        assert_eq!(
            q.iter()
                .filter(|r| r["ProjectionOutlives"]["result"] == false)
                .count(),
            2
        );
    }
}

#[test]
fn constructors_link_each_operand_projection_to_its_outlived_result_regions() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/aggregate_regions.rs"
    );
    for (function, expected, rejected) in [
        ("assemble_pair", vec![(0, 0), (1, 0)], 2),
        ("duplicate_field", vec![(0, 0), (0, 0), (1, 0), (1, 0)], 0),
        ("assemble_tuple", vec![(1, 0), (1, 1)], 2),
        ("choose_left", vec![(0, 0)], 1),
        ("wrap_generic", vec![(0, 0)], 0),
        ("assemble_array", vec![(0, 0), (1, 0)], 0),
    ] {
        let (result, _) = live_fixture(fixture, function);
        let mut observed = Vec::new();
        for point in result["points"].as_array().unwrap() {
            for phase in point["phases"].as_array().unwrap() {
                let edges: Vec<_> = phase["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|a| a["action"]["AddEdge"]["edge"]["operand"].get("Aggregate"))
                    .collect();
                if edges.is_empty() {
                    continue;
                }
                assert_eq!(phase["phase"], "post_main", "{function}");
                let queries = phase["borrowck_queries"].as_array().unwrap();
                assert_eq!(
                    queries
                        .iter()
                        .filter(|q| q["ProjectionOutlives"]["result"] == true)
                        .count(),
                    edges.len(),
                    "{function}"
                );
                assert_eq!(
                    queries
                        .iter()
                        .filter(|q| q["ProjectionOutlives"]["result"] == false)
                        .count(),
                    rejected,
                    "{function}"
                );
                for edge in edges {
                    observed.push((
                        edge["field_idx"].as_u64().unwrap(),
                        edge["target_rp_index"].as_u64().unwrap(),
                    ));
                }
            }
        }
        assert_eq!(observed, expected, "{function}");
    }
}

#[test]
fn whole_slice_reborrows_use_the_original_loan_at_each_reservation() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/slice_reborrow.rs");
    let (result, _) = live_fixture(fixture, "reborrow_slice");
    let mut sites = Vec::new();
    for point in result["points"].as_array().unwrap() {
        for phase in point["phases"].as_array().unwrap() {
            for action in phase["actions"].as_array().unwrap() {
                let edge = &action["action"]["AddEdge"]["edge"];
                if edge["kind"] == "Borrow" {
                    assert_eq!(phase["phase"], "post_main");
                    assert_eq!(edge["borrow_kind"], "Mutable");
                    assert_eq!(edge["location"], point["location"]);
                    sites.push(edge["location"].clone());
                }
            }
        }
    }
    let loans = result["loans"].as_array().unwrap();
    assert_eq!(sites.len(), 3);
    assert_eq!(loans.len(), sites.len());
    assert!(loans.iter().all(|l| sites.contains(&l["reserve"])));
}

#[test]
fn displayed_aliases_follow_the_historical_reborrow_chain() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/slice_reborrow.rs");
    let output = run(fixture, "reborrow_slice", temp.path(), &temp.path().join("case.llbc"));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let viewer: Value = serde_json::from_slice(&std::fs::read(temp.path().join("analysis.json")).unwrap()).unwrap();
    let death = viewer["points"].as_array().unwrap().iter()
        .find(|point| point["statement"] == "storage_dead(x)").unwrap();
    let end = death["steps"].as_array().unwrap().last().unwrap();
    let dot = std::fs::read_to_string(temp.path().join(end["dot"].as_str().unwrap())).unwrap();
    let old_deref = |reference: &str| {
        let prefix = format!(" [label=\"(*{reference}) [old @ ");
        dot.lines().find_map(|line| line.trim().split_once(&prefix).map(|(id, _)| id)).unwrap()
    };
    let alias = |source, target| format!("{source} -> {target} [color=grey, style=dashed");
    assert_eq!(dot.matches("[color=grey, style=dashed").count(), 2);
    assert!(dot.contains(&alias(old_deref("x"), old_deref("_3"))));
    assert!(dot.contains(&alias(old_deref("_3"), old_deref("_2"))));
}

#[test]
fn copied_shared_referent_flows_from_the_expanded_place() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shared_copy.rs");
    let (_, viewer) = live_fixture(fixture, "read_inner");
    let point = viewer["points"].as_array().unwrap().iter()
        .find(|p| p["statement"] == "_0 = copy (*x)").unwrap();
    let edges = |phase: usize| -> Vec<&Value> {
        point["phases"][phase]["actions"].as_array().unwrap().iter()
            .filter_map(|a| a["action"]["AddEdge"].get("edge")).collect()
    };
    let expansion = edges(0);
    assert_eq!(expansion.len(), 2);
    assert_eq!(expansion[0]["kind"], "Deref");
    assert_eq!(expansion[1]["kind"], "ProjectionExpansion");
    let child = &expansion[1]["to"];
    assert_eq!(child["base"], "Deref");
    assert_ne!(child["region"], expansion[0]["projection"]["region"]);
    assert_eq!(child["region"], expansion[1]["from"]["region"]);
    let assignment = edges(3);
    assert_eq!(assignment.len(), 1);
    assert_eq!(assignment[0]["operand"], "Copy");
    assert_eq!(&assignment[0]["from"], child);
    assert_eq!(assignment[0]["to"]["reference"], 0);
}

#[test]
fn mutable_reference_slot_expands_and_reclaims_both_future_flows() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mutable_reference_slot.rs");
    let (_, viewer) = live_fixture(fixture, "store_read");
    let points = viewer["points"].as_array().unwrap();
    let pos = points.iter().position(|p| p["statement"] == "(*x) = move _3").unwrap();
    let write = &points[pos]["phases"];
    let added: Vec<_> = write[2]["actions"].as_array().unwrap().iter()
        .filter_map(|a| a["action"]["AddEdge"].get("edge")).collect();
    let kinds: Vec<_> = added.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["Deref", "ProjectionExpansion", "BorrowFlow", "BorrowFlow"]);
    let expansion = added[1];
    let (previous, child) = (added[2], added[3]);
    assert_eq!(previous["operand"]["Future"], "ToFutureSelf");
    assert_eq!(child["operand"]["Future"], "FromExpansion");
    assert_eq!(previous["from"], expansion["from"]);
    assert_eq!(child["from"], expansion["to"]);
    assert_eq!(child["to"], previous["to"]);
    assert_eq!(child["to"]["label"], "Future");
    let destination = write[3]["actions"].as_array().unwrap().iter()
        .find_map(|a| a["action"]["AddEdge"].get("edge")).unwrap();
    assert_eq!(destination["operand"], "Move");
    assert_eq!(destination["to"], expansion["to"]);
    let packed = &points[pos + 1]["phases"][0];
    assert!(packed["actions"].as_array().unwrap().iter().any(|a|
        a["action"]["LabelProjection"]["from"] == child["to"]
            && a["action"]["LabelProjection"]["to"]["label"].is_null()));
    assert!(packed["after"]["edges"].as_array().unwrap().iter().all(|e| e["to"]["label"] != "Future"));

    let (core, deeper) = live_fixture(fixture, "reborrow_deeper");
    let loan = &core["loans"][0];
    let leaf = &loan["borrowed"];
    assert_eq!(leaf["DerefPath"]["depth"], 3);
    let point = deeper["points"].as_array().unwrap().iter()
        .find(|p| p["location"] == loan["reserve"]).unwrap();
    let edges = point["phases"][0]["after"]["edges"].as_array().unwrap();
    let levels: Vec<_> = edges.iter().filter(|e| e["kind"] == "Deref")
        .map(|e| e["projection"].get("base").cloned().unwrap_or(Value::Null)).collect();
    assert_eq!(levels, [Value::Null, serde_json::json!("Deref"), serde_json::json!({"DerefPath": 2})]);
    assert!(point["phases"][3]["after"]["edges"].as_array().unwrap().iter()
        .any(|e| e["kind"] == "Borrow" && e["borrowed"] == *leaf));
}

#[test]
fn nested_mutable_reborrow_keeps_each_dereference_and_its_loan() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mutable_reference_slot.rs");
    let (core, viewer) = live_fixture(fixture, "reborrow_nested");
    let loans = core["loans"].as_array().unwrap();
    assert_eq!(loans.len(), 2);
    let leaf = &loans[0]["borrowed"];
    assert_eq!(leaf["DerefPath"]["depth"], 2);
    let local = &leaf["DerefPath"]["local"];
    let points = viewer["points"].as_array().unwrap();
    let point = points.iter().find(|p| p["location"] == loans[0]["reserve"]).unwrap();
    let graph = &point["phases"][0]["after"]["edges"].as_array().unwrap();
    let derefs: Vec<_> = graph.iter().filter(|e| e["kind"] == "Deref").collect();
    assert_eq!(derefs.len(), 2);
    assert_eq!(&derefs[0]["reference"], local);
    assert_eq!(&derefs[1]["reference"], local);
    assert!(derefs[0]["projection"]["base"].is_null());
    assert_eq!(derefs[1]["projection"]["base"], "Deref");
    let projection = &derefs[1]["projection"];
    assert!(graph.iter().any(|e| e["kind"] == "ProjectionExpansion" && e["to"] == *projection));
    assert!(graph.iter().any(|e| e["operand"]["Future"] == "FromExpansion" && e["from"] == *projection));
    let after = point["phases"][3]["after"]["edges"].as_array().unwrap();
    assert!(after.iter().any(|e| e["kind"] == "Borrow" && e["borrowed"] == *leaf
        && e["location"] == loans[0]["reserve"] && e["assigned"]["reference"] == loans[0]["assigned"]));
    let second = points.iter().find(|p| p["location"] == loans[1]["reserve"]).unwrap();
    let packed = second["phases"][0]["after"]["edges"].as_array().unwrap();
    assert!(packed.iter().all(|e| e["to"]["label"] != "Future"));
    assert_eq!(loans[1]["borrowed"]["Deref"], loans[0]["assigned"]);
}

#[test]
fn removing_the_last_deref_edge_releases_its_target_in_the_same_snapshot() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/downcast_fields.rs");
    let (_, viewer) = live_fixture(fixture, "set");
    let switch = viewer["points"].as_array().unwrap().iter()
        .find(|point| point["statement"].as_str().unwrap().starts_with("switch ")).unwrap();
    let phase = &switch["phases"][0];
    let first = &phase["actions"][0];
    let edge = &first["action"]["RemoveEdge"]["edge"];
    assert_eq!(edge["kind"], "Deref");
    let child = serde_json::json!({ "Deref": edge["reference"] });
    let contains_child = |graph: &Value| graph["capabilities"].as_array().unwrap()
        .iter().any(|entry| entry["place"] == child);
    assert!(contains_child(&phase["before"]));
    assert!(!contains_child(&first["after"]));
}

#[test]
fn downcast_expands_only_the_selected_variant_then_all_its_fields() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/downcast_fields.rs");
    for (name, borrowed) in [("read", false), ("shared", true)] {
        let (_, viewer) = live_fixture(fixture, name);
        let layout = viewer["locals"].as_array().unwrap().iter()
            .find(|local| local["name"] == "x").unwrap()["fields"].as_array().unwrap();
        let mut seen = Vec::new();
        for point in viewer["points"].as_array().unwrap() {
            let phase = &point["phases"][0];
            let expansions: Vec<_> = phase["actions"].as_array().unwrap().iter().filter_map(|a| {
                if borrowed {
                    a["action"]["AddEdge"].get("edge").filter(|e| e["kind"] == "BorrowExpansion")
                } else {
                    a["action"].get("Expand")
                }
            }).collect();
            if expansions.is_empty() { continue; }
            assert_eq!(expansions.len(), 2);
            let variants = expansions[0]["fields"].as_array().unwrap();
            assert_eq!(variants.len(), 1);
            let cast = &variants[0];
            assert_eq!(expansions[1]["base"], *cast);
            let variant = &layout[cast["Field"]["projection"].as_u64().unwrap() as usize];
            let expected: Vec<_> = layout.iter().filter(|f| f["parent"] == *cast).collect();
            let children = expansions[1]["fields"].as_array().unwrap();
            assert_eq!(children.len(), expected.len());
            for (child, declared) in children.iter().zip(expected) {
                assert_eq!(&layout[child["Field"]["projection"].as_u64().unwrap() as usize], declared);
            }
            seen.push((variant["name"].as_str().unwrap().to_owned(), children.len()));
        }
        seen.sort();
        assert_eq!(seen, [("Left".into(), 2), ("Right".into(), 1)]);
    }

    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/downcast_reference_field.rs");
    let (_, viewer) = live_fixture(fixture, "project_ref");
    let region = &viewer["locals"][1]["type_regions"][0]["body_region"];
    let fields = &viewer["locals"][1]["fields"];
    assert_eq!(fields[0]["name"], "One");
    assert_eq!(fields[0]["type_regions"][0], *region);
    assert_eq!(fields[1]["region"], *region);
    let point = viewer["points"].as_array().unwrap().iter()
        .find(|p| p["statement"].as_str().unwrap().contains("variant Borrowed::One")).unwrap();
    let edges: Vec<_> = point["phases"][0]["actions"].as_array().unwrap().iter()
        .map(|a| &a["action"]["AddEdge"]["edge"]).filter(|edge| edge["kind"] == "ProjectionExpansion").collect();
    assert_eq!(edges.len(), 2);
    assert!(edges[0]["from"].get("base").is_none());
    assert_eq!(edges[0]["to"], edges[1]["from"]);
    assert_eq!(edges[1]["to"]["base"]["Field"], 1);
    assert_eq!(edges[1]["to"]["region"], *region);

    let (_, viewer) = live_fixture(fixture, "choose");
    let point = viewer["points"].as_array().unwrap().iter()
        .find(|p| p["statement"].as_str().unwrap().contains("variant Choices::Pair")).unwrap();
    let edges: Vec<_> = point["phases"][0]["actions"].as_array().unwrap().iter()
        .map(|a| &a["action"]["AddEdge"]["edge"]).filter(|edge| edge["kind"] == "ProjectionExpansion").collect();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0]["to"], edges[1]["from"]);
    let fields = edges[1]["to"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["region"], fields[1]["region"]);
    assert_ne!(fields[0]["base"], fields[1]["base"]);

    let (borrowed, _) = live_fixture(fixture, "borrowed_variant");
    let layout = borrowed["locals"][1]["fields"].as_array().unwrap();
    let cast = layout.iter().position(|field| field["name"] == "One").unwrap();
    assert_eq!(layout[cast]["parent"]["Deref"], 1);
    assert!(borrowed["points"].as_array().unwrap().iter().any(|point|
        point["phases"][0]["actions"].as_array().unwrap().iter().any(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            edge["kind"] == "BorrowExpansion" && edge["base"]["Deref"] == 1
                && edge["fields"][0]["Field"]["projection"] == cast
        })));
}

#[test]
fn copied_enum_fields_with_one_region_keep_their_variant_identity() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/downcast_reference_field.rs");
    let (analysis, _) = live_fixture(fixture, "read_copied_variant");
    let layout = analysis["locals"][1]["fields"].as_array().unwrap();
    let points = analysis["points"].as_array().unwrap();
    let mut variants = Vec::new();
    for point in points {
        for step in point["phases"][3]["actions"].as_array().unwrap() {
            let edge = &step["action"]["AddEdge"]["edge"];
            if edge["kind"] != "BorrowFlow" || edge["operand"] != "Copy" || edge["from"]["reference"] != 1 {
                continue;
            }
            let field = &layout[edge["from"]["base"]["Field"].as_u64().unwrap() as usize];
            let variant = &layout[field["parent"]["Field"]["projection"].as_u64().unwrap() as usize];
            variants.push((variant["name"].as_str().unwrap(), field["region"].clone()));
        }
    }
    variants.sort_by_key(|&(name, _)| name);
    assert_eq!(variants.len(), 2);
    assert_eq!((variants[0].0, variants[1].0), ("Left", "Right"));
    assert_eq!(variants[0].1, variants[1].1);
}

#[test]
fn whole_referent_copy_preserves_each_nested_region() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/whole_referent_copy.rs");
    for name in ["through_shared", "through_mut"] {
        let (_, viewer) = live_fixture(fixture, name);
        let point = viewer["points"].as_array().unwrap().iter()
            .find(|p| p["statement"] == "_0 = copy (*p)").unwrap();
        let edges = |phase: usize, kind: &str| -> Vec<&Value> {
            point["phases"][phase]["actions"].as_array().unwrap().iter()
                .filter_map(|a| a["action"]["AddEdge"].get("edge"))
                .filter(|edge| edge["kind"] == kind).collect()
        };
        let expansions = edges(0, "ProjectionExpansion");
        let copies = edges(3, "BorrowFlow");
        assert_eq!(expansions.len(), 2);
        assert_eq!(copies.len(), 2);
        assert_ne!(copies[0]["to"]["region"], copies[1]["to"]["region"]);
        for expansion in expansions {
            assert!(copies.iter().any(|edge| edge["from"] == expansion["to"]
                && edge["operand"] == "Copy" && edge["to"]["reference"] == 0));
        }
    }
    // Both formal lifetime arguments are 'a, but rustc still assigns two
    // body regions to this operand. The selected field supplies the source.
    let (core, _) = live_fixture(fixture, "project_field");
    let fields = core["locals"][1]["fields"].as_array().unwrap();
    assert_ne!(fields[0]["region"], fields[1]["region"]);
}

#[test]
fn shared_struct_field_uses_its_declared_region() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shared_reference_fields.rs");
    let (core, _) = live_fixture(fixture, "second");
    let fields = core["locals"][1]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_ne!(fields[0]["region"], fields[1]["region"]);
    let copy = core["points"].as_array().unwrap().iter().find_map(|point| {
        point["phases"][3]["actions"].as_array().unwrap().iter().find_map(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            (edge["operand"] == "Copy").then_some(edge)
        })
    }).unwrap();
    assert_eq!(copy["from"]["base"]["Field"], 1);
    assert_eq!(copy["from"]["region"], fields[1]["region"]);

    let (repeated, _) = live_fixture(fixture, "repeated");
    let groups: Vec<_> = repeated["points"].as_array().unwrap().iter().flat_map(|p| {
        p["phases"][0]["actions"].as_array().unwrap()
    }).filter_map(|a| {
        let edge = &a["action"]["AddEdge"]["edge"];
        if edge["kind"] == "ProjectionExpansion" { edge["to"].as_array() } else { None }
    }).collect();
    assert_eq!(groups.len(), 1);
    let targets = groups[0];
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0]["base"]["Field"], 0);
    assert_eq!(targets[1]["base"]["Field"], 1);
    assert_eq!(targets[0]["region"], targets[1]["region"]);

    let (nested, _) = live_fixture(fixture, "nested");
    let field = &nested["locals"][1]["fields"][0];
    let regions = [field["region"].clone(), field["type_regions"][0].clone()];
    assert_ne!(regions[0], regions[1]);
    for region in regions {
        assert!(nested["points"].as_array().unwrap().iter().any(|point|
            point["phases"][3]["actions"].as_array().unwrap().iter().any(|action| {
                let edge = &action["action"]["AddEdge"]["edge"];
                edge["operand"] == "Copy" && edge["from"]["base"]["Field"] == 0
                    && edge["from"]["region"] == region
            })));
    }
}

#[test]
fn declared_static_field_flows_without_an_inferred_source_region() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shared_reference_fields.rs");
    let (core, _) = live_fixture(fixture, "borrow_declared_static");
    let field = &core["locals"][1]["fields"][0];
    let region = &field["static_region"];
    assert!(region.is_number());
    assert_eq!(*region, field["region"]);
    assert!(core["locals"][1].get("type_regions").is_none());
    let destinations: std::collections::BTreeSet<_> = core["points"].as_array().unwrap().iter()
        .flat_map(|point| point["phases"][3]["actions"].as_array().unwrap())
        .filter_map(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            (edge["kind"] == "BorrowFlow" && edge["from"]["base"]["Field"] == 0
                && edge["from"]["reference"] == 1 && edge["from"]["region"] == *region)
                .then(|| (edge["to"]["reference"].as_u64().unwrap(), edge["to"]["region"].as_u64().unwrap()))
        }).collect();
    assert_eq!(destinations.len(), 2);
}

#[test]
fn collapse_labels_the_multi_target_source_and_removes_the_group_once() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shared_reference_fields.rs");
    let (core, _) = live_fixture(fixture, "consume");
    let mut removed = 0;
    for point in core["points"].as_array().unwrap() {
        for phase in point["phases"].as_array().unwrap() {
            for action in phase["actions"].as_array().unwrap() {
                let edge = &action["action"]["RemoveEdge"]["edge"];
                if edge["kind"] == "ProjectionExpansion" && let Some(fields) = edge["to"].as_array() {
                    removed += 1;
                    assert_eq!(phase["phase"], "pre_operands");
                    assert_eq!(fields.len(), 2);
                    assert!(fields.iter().all(|field| field["base_label"].is_null()));
                    let stamp = &edge["from"]["base_label"];
                    assert_eq!(stamp["phase"], "pre_operands");
                    assert!(core["points"].as_array().unwrap().iter().any(|p|
                        p["erased_reads"].as_array().is_some_and(|reads| reads.iter().any(|r|
                            r["mir_origin"] == stamp["erased_mir_origin"]))));
                }
            }
        }
    }
    assert_eq!(removed, 1);
}

#[test]
fn shallow_fake_borrow_keeps_rustc_scope_without_a_pcg_edge() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("guarded.rs");
    std::fs::write(&source, r"
        pub enum Choice { A, B }
        pub fn guarded(choice: Choice, flag: bool) -> i32 {
            match choice {
                Choice::A if flag => 1,
                Choice::A => 2,
                Choice::B => 0,
            }
        }
    ").unwrap();
    let (core, _) = live_fixture(source.to_str().unwrap(), "guarded");
    let [loan] = core["loans"].as_array().unwrap().as_slice() else {
        panic!("expected one rustc loan for the guard");
    };
    assert_eq!(loan["kind"], "FakeShallow");
    let point = core["points"].as_array().unwrap().iter()
        .find(|point| point["location"] == loan["reserve"]).unwrap();
    assert!(!point["loans_before"].as_array().unwrap().contains(&loan["id"]));
    assert!(point["loans_after"].as_array().unwrap().contains(&loan["id"]));
    let phases = point["phases"].as_array().unwrap();
    for phase in &phases[..2] {
        assert_eq!(phase["before"], phase["after"]);
    }
    let post = &phases[3];
    assert_eq!(post["before"]["edges"], post["after"]["edges"]);
    let capability = |frame: &Value, place: &Value| {
        frame["capabilities"].as_array().unwrap().iter()
            .find(|entry| entry["place"] == *place).unwrap()["capability"]
            .as_str().unwrap().to_owned()
    };
    let target = serde_json::json!({"Local": loan["assigned"]});
    assert_eq!(capability(&post["before"], &target), "Write");
    assert_eq!(capability(&post["after"], &target), "Exclusive");
    assert_eq!(capability(&post["before"], &loan["borrowed"]),
               capability(&post["after"], &loan["borrowed"]));
}

#[test]
fn shared_reference_slot_records_the_loan_and_its_outlives_inputs() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shared_reference_slot.rs");
    let (core, _) = live_fixture(fixture, "shared_slot");
    let points = core["points"].as_array().unwrap();
    let actions = points.iter().map(|point| point["phases"][3]["actions"].as_array().unwrap())
        .find(|actions| {
            actions.iter().any(|step| step["before_action"][0]["AddEdge"]["edge"]["kind"] == "Borrow")
        }).unwrap();
    assert_eq!(actions[0]["action"]["AddEdge"]["edge"]["kind"], "BorrowFlow");
    let edges: Vec<_> = actions.iter()
        .flat_map(|step| step["before_action"].as_array().into_iter().flatten()
            .chain(std::iter::once(&step["action"])))
        .filter_map(|action| action["AddEdge"].get("edge")).collect();
    assert_eq!(edges.len(), 3);
    assert_eq!(edges[0]["borrowed"]["Local"], 2);
    assert_eq!(edges[0]["assigned"], edges[1]["to"]);
    assert_ne!(edges[1]["to"]["region"], edges[2]["to"]["region"]);
    for edge in &edges[1..] {
        assert_eq!(edge["from"]["reference"], 2);
        assert_eq!(edge["to"]["reference"], 3);
        assert_eq!(edge["operand"]["BorrowOutlives"]["regions_equal"], false);
    }
    let removed: Vec<_> = points.iter().flat_map(|p| p["phases"][0]["actions"].as_array().unwrap())
        .filter_map(|a| a["action"]["RemoveEdge"].get("edge")).collect();
    for edge in edges {
        assert_eq!(removed.iter().filter(|&&e| e == edge).count(), 1);
    }
    for (name, mutable) in [("exclusive_slot", true), ("mutable_value", false)] {
        let (_, view) = live_fixture(fixture, name);
        let edges: Vec<_> = view["points"].as_array().unwrap().iter()
            .flat_map(|p| p["phases"][3]["actions"].as_array().unwrap())
            .filter_map(|a| a["action"]["AddEdge"].get("edge")).collect();
        let equal_regions = edges.iter().filter(|e| e["operand"]["BorrowOutlives"]["regions_equal"] == true).count();
        let future = edges.iter().filter(|e| e["operand"].get("Future").is_some()).count();
        assert_eq!(equal_regions, usize::from(mutable));
        assert_eq!(future, if mutable { 2 } else { 0 });
    }
}

const INDIRECT_CALLS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/indirect_calls.rs");

#[test]
fn indirect_calls_select_only_reference_arguments_that_reach_the_result() {
    for (function, target, source, destination) in [
        ("via_pointer", serde_json::json!({"function_pointer": {"Local": 4}}), 5, 3),
        ("via_method", serde_json::json!({"trait_id": 0, "method": 0}), 6, 4),
    ] {
        let (core, _) = live_fixture(INDIRECT_CALLS, function);
        let calls: Vec<_> = core["points"].as_array().unwrap().iter()
            .filter(|point| point.get("callee").is_some()).collect();
        assert_eq!(calls.len(), 1);
        let point = calls[0];
        assert_eq!(point["callee"], target);
        let post = &point["phases"][3];
        assert_eq!(post["phase"], "post_main");
        let edges: Vec<_> = post["actions"].as_array().unwrap().iter()
            .map(|row| &row["action"]["AddEdge"]["edge"])
            .filter(|edge| edge["kind"] == "CallAbstraction").collect();
        assert_eq!(edges.len(), 1);
        let edge = edges[0];
        assert_eq!(edge["callee"], target);
        assert_eq!(edge["location"], point["location"]);
        let from = edge["from"].as_array().unwrap();
        assert_eq!(from.len(), 1);
        assert_eq!(from[0]["reference"], source);
        assert_eq!(from[0]["base_label"]["phase"], "post_operands");
        assert_eq!(from[0]["label"]["phase"], "post_main");
        assert_eq!(edge["to"]["reference"], destination);
        assert!(edge["to"]["label"].is_null());
    }
}

#[test]
fn vtable_dispatch_keeps_the_mir_call_signature() {
    use charon_lib::ast::{FnOperand, Operand, PlaceKind, ProjectionElem, borrowck_body_fingerprint};
    use charon_lib::ullbc_ast::TerminatorKind;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("dispatch.rs");
    std::fs::write(&source, r#"
        trait View { fn view(&self) -> &u32; }
        fn dispatch(x: &(dyn View + Send)) -> &u32 { x.view() }
    "#).unwrap();
    let archive = temp.path().join("case.ullbc");
    let result = run_with_options(source.to_str().unwrap(), "dispatch", temp.path(), &archive, &["--ullbc"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = ullbc_pcg::select_function(&data.translated, Some("dispatch")).unwrap().def_id;
    let core: Value = serde_json::from_slice(&std::fs::read(temp.path().join("pcg.json")).unwrap()).unwrap();
    let point = core["points"].as_array().unwrap().iter()
        .find(|point| point.get("callee").is_some()).unwrap();
    let target = serde_json::json!({"trait_id": 0, "method": 0});
    assert_eq!(point["callee"], target);
    let edges = point["phases"][3]["actions"].as_array().unwrap();
    assert!(edges.iter().any(|step| step["action"]["AddEdge"]["edge"]["callee"] == target));

    let decl = &mut data.translated.fun_decls[function];
    let Body::Unstructured(body) = &mut decl.body else { panic!("expected ULLBC") };
    let call = body.body.iter_mut().find_map(|block| match &mut block.terminator.kind {
        TerminatorKind::Call { call, .. } => Some(call),
        _ => None,
    }).unwrap();
    let FnOperand::Dynamic(Operand::Copy(place)) = &mut call.func else {
        panic!("expected a vtable function pointer");
    };
    let PlaceKind::Projection(_, ProjectionElem::Field(_, slot)) = &mut place.kind else {
        panic!("expected a vtable method field");
    };
    // Slot zero is vtable size, so even an otherwise well-formed fingerprint
    // cannot turn an arbitrary metadata load into a MIR method call.
    *slot = charon_lib::ast::FieldId::ZERO;
    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function).unwrap();
    assert!(facts.call_signatures.iter().any(|row| row.source == "callee-signature"));
    facts.body_fingerprint = borrowck_body_fingerprint(body);
    let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[function]).err().unwrap();
    assert!(error.to_string().contains("projection"), "{error}");
}

#[test]
fn variadic_function_pointer_call_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let result = run(INDIRECT_CALLS, "via_variadic", tmp.path(), &tmp.path().join("case.llbc"));
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("variadic call"), "{stderr}");
    assert!(!tmp.path().join("pcg.json").exists());
}

#[test]
fn partial_variant_move_collapses_only_on_the_expanded_predecessor() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/downcast_fields.rs");
    let (_, viewer) = live_fixture(fixture, "replace_after_partial_move");
    let root = serde_json::json!({"Local": 1});
    let join = viewer["blocks"].as_array().unwrap().iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let mut edges: Vec<_> = join["incoming"].as_array().unwrap().iter()
        .map(|edge| edge["actions"].as_array().unwrap()).collect();
    edges.sort_by_key(|actions| actions.len());
    assert_eq!(edges[0].len(), 1);
    let packed = &edges[0][0]["action"]["SetCapability"];
    assert_eq!(packed["place"], root);
    assert_eq!(packed["to"], "Write");
    assert_eq!(edges[1].len(), 3);
    let weaken = &edges[1][0]["action"]["SetCapability"];
    let fields = &edges[1][1]["action"]["Collapse"];
    let variant = &edges[1][2]["action"]["Collapse"];
    assert_eq!(weaken["from"], "Exclusive");
    assert_eq!(weaken["to"], "Write");
    assert!(fields["fields"].as_array().unwrap().contains(&weaken["place"]));
    assert_eq!(variant["fields"], serde_json::json!([fields["base"]]));
    assert_eq!(variant["base"], root);
    assert_eq!(variant["capability"], "Write");
}

#[test]
fn shared_reborrows_expand_each_referent_region_and_query_each_destination_slot() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shared_region_value.rs");
    for (name, slots, destinations) in [("named", 2, 3), ("dynamic_local", 1, 2)] {
        let (_, viewer) = live_fixture(fixture, name);
        let p = viewer["points"].as_array().unwrap().iter().find(|p| {
            p["phases"][0]["actions"].as_array().unwrap().iter().any(|a|
                a["action"]["AddEdge"]["edge"]["kind"] == "ProjectionExpansion")
        }).unwrap();
        let edges: Vec<_> = p["phases"][0]["actions"].as_array().unwrap().iter()
            .filter_map(|a| a["action"]["AddEdge"].get("edge")).collect();
        assert_eq!(edges.len(), 1 + slots);
        assert_eq!(edges[0]["kind"], "Deref");
        for (index, e) in edges[1..].iter().enumerate() {
            assert_eq!(e["kind"], "ProjectionExpansion");
            assert_eq!(e["from"]["base"], Value::Null);
            assert_eq!(e["to"]["base"], "Deref");
            assert_eq!(e["from"]["region"],viewer["locals"][1]["type_regions"][index]["body_region"]);
            assert_eq!(e["to"]["region"],e["from"]["region"]);
            assert!(e["from"]["label"].is_null() && e["to"]["label"].is_null());
        }
        let phase = &p["phases"][3];
        let qs: Vec<_> = phase["borrowck_queries"].as_array().unwrap().iter()
            .filter_map(|q| q.get("ProjectionOutlives")).collect();
        assert_eq!(qs.len(), slots * destinations);
        let emitted: Vec<_> = phase["actions"].as_array().unwrap().iter()
            .filter_map(|a| a["action"]["AddEdge"].get("edge"))
            .filter(|e| e["kind"] == "BorrowFlow").collect();
        let hits: Vec<_> = qs.into_iter().filter(|q| q["result"] == true).collect();
        assert_eq!(emitted.len(), hits.len());
        for (e, q) in emitted.iter().zip(hits) {
            assert_eq!(e["from"], q["from"]);
            assert_eq!(e["to"], q["to"]);
            assert!(e["operand"].get("BorrowOutlives").is_some());
        }
    }
    // A mutable reborrow has two source regions and three assignment targets.
    // Each invariant field creates its own FUTURE resource.
    let (_, mutable) = live_fixture(fixture, "mutable");
    let borrows: Vec<_> = mutable["points"].as_array().unwrap().iter()
        .filter(|p| p["statement"].as_str().unwrap().contains("= &mut")).collect();
    assert_eq!(borrows.len(), 3);
    for p in borrows {
        let phase = &p["phases"][3];
        assert_eq!(phase["borrowck_queries"].as_array().unwrap().len(), 6);
        let future_owners: Vec<_> = phase["actions"].as_array().unwrap().iter()
            .filter_map(|a| a["action"]["AddEdge"].get("edge"))
            .filter(|e| e["operand"]["Future"] == "ToFutureSelf").collect();
        assert_eq!(future_owners.len(), 2);
        assert_ne!(future_owners[0]["from"]["region"], future_owners[1]["from"]["region"]);
        for e in future_owners {
            assert_eq!(e["from"]["base"], "Deref");
            assert_eq!(e["from"]["region"], e["to"]["region"]);
            assert_eq!(e["from"]["label"]["phase"], "post_main");
            assert_eq!(e["to"]["label"], "Future");
        }
    }
}

#[test]
fn pointer_unsizing_uses_compiler_outlives_with_the_saved_move_label() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("unsize.rs");
    std::fs::write(
        &fixture,
        r#"
        pub trait Marker {}
        impl Marker for i32 {}
        pub trait Child: Marker {}
        pub fn as_object(value: &i32) -> &dyn Marker { value }
        pub fn as_slice(array: &[u8; 2]) -> &[u8] { array }
        pub fn upcast_object(value: &dyn Child) -> &dyn Marker { value }
        "#,
    ).unwrap();

    for (name, expected) in [
        ("as_object", &[2, 4][..]),
        ("as_slice", &[1][..]),
        ("upcast_object", &[4, 4][..]),
    ] {
        let output = temp.path().join(name);
        let llbc = temp.path().join(format!("{name}.llbc"));
        let result = run(fixture.to_str().unwrap(), name, &output, &llbc);
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        let graph: Value = serde_json::from_slice(
            &std::fs::read(output.join("pcg.json")).unwrap(),
        ).unwrap();
        let mut cast_counts = Vec::new();
        for point in graph["points"].as_array().unwrap() {
            let post_main = &point["phases"][3];
            let cast_edges: Vec<_> = post_main["actions"].as_array().unwrap().iter()
                .filter_map(|step| step["action"]["AddEdge"].get("edge"))
                .filter(|edge| !edge["operand"]["Unsize"].is_null())
                .collect();
            if cast_edges.is_empty() {
                continue;
            }
            assert!(cast_edges.iter().all(|edge| {
                edge["kind"] == "BorrowFlow"
                    && edge["operand"]["Unsize"]["moved"] == true
                    && edge["from"]["base_label"]["phase"] == "post_operands"
                    && edge["to"]["base_label"].is_null()
            }));
            cast_counts.push(cast_edges.len());
        }
        assert_eq!(cast_counts, expected, "{name}");
    }
}

#[test]
fn pointer_unsizing_overwrites_the_slot_without_retargeting_an_old_reborrow() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("unsize_into_reference.rs");
    std::fs::write(&fixture, r#"
        pub fn replace<'a, 'b>(slot: &'a mut &'b [u8]) -> &'a [u8] {
            let previous = &**slot;
            *slot = &[];
            previous
        }
    "#).unwrap();
    let output = temp.path().join("replace");
    let result = run(fixture.to_str().unwrap(), "replace", &output, &temp.path().join("replace.llbc"));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let graph: Value = serde_json::from_slice(&std::fs::read(output.join("pcg.json")).unwrap()).unwrap();
    let cast = graph["points"].as_array().unwrap().iter().find(|point| {
        point["phases"][3]["actions"].as_array().unwrap().iter().any(|step| {
            !step["action"]["AddEdge"]["edge"]["operand"]["Unsize"].is_null()
        })
    }).unwrap();
    let preparation = &cast["phases"][2];
    let steps = preparation["actions"].as_array().unwrap();
    assert!(steps[0]["action"]["LabelPlaceForWrite"]["place"]["Deref"] == 1);
    assert!(steps.iter().any(|step| {
        let capability = &step["action"]["SetCapability"];
        capability["place"]["Deref"] == 1 && capability["from"] == "Read" && capability["to"] == "Exclusive"
    }));
    let parent_label = steps.iter().find_map(|step| step["action"].get("LabelProjection")).unwrap();
    assert_eq!(parent_label["from"]["reference"], 1);
    assert!(parent_label["from"]["base_label"].is_null() && parent_label["from"]["label"].is_null());
    assert_eq!(parent_label["to"]["label"]["location"], cast["location"]);
    assert_eq!(parent_label["to"]["label"]["phase"], "pre_main");
    let post_main = &cast["phases"][3];
    let edges = post_main["after"]["edges"].as_array().unwrap();
    assert!(edges.iter().any(|edge| {
        edge["kind"] == "Borrow" && edge["borrowed"]["DerefPath"]["local"] == 1
            && edge["borrowed_at"]["location"] == cast["location"] && edge["borrowed_at"]["phase"] == "pre_main"
    }));
    assert!(edges.iter().any(|edge| {
        edge["kind"] == "BorrowFlow" && edge["operand"]["Unsize"]["moved"] == true
            && edge["from"]["base_label"]["phase"] == "post_operands"
            && edge["to"]["base"] == "Deref" && edge["to"]["reference"] == 1 && edge["to"]["base_label"].is_null()
            && edge["to"]["region"] == parent_label["from"]["region"]
    }));
}

#[test]
fn unsized_slice_index_resolves_through_reborrow_to_the_array() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("indexed_unsize.rs");
    std::fs::write(&fixture, r#"
        pub fn change(i: usize) -> [u8; 4] {
            let mut array = [0; 4];
            let original = &mut array;
            let slice: &mut [u8] = &mut *original;
            slice[i] = 7;
            array
        }
    "#).unwrap();
    let (core, viewer) = live_fixture(fixture.to_str().unwrap(), "change");
    let index_guide = |name| {
        let local = viewer["locals"].as_array().unwrap().iter()
            .find(|l| l["name"] == name).unwrap();
        let [field] = local["fields"].as_array().unwrap().as_slice() else {
            panic!("expected one observed index for {name}");
        };
        assert!(field["dynamic_index"].is_number());
        (local["id"].clone(), field["dynamic_index"].clone())
    };
    let (array, array_index) = index_guide("array");
    let (slice, slice_index) = index_guide("slice");
    assert_eq!(array_index, slice_index);
    let field = serde_json::json!({"Field": {"local": slice, "projection": 0}});
    assert!(core["points"].as_array().unwrap().iter().any(|point| {
        let after = &point["phases"][3]["after"]["capabilities"];
        after.as_array().unwrap().iter().any(|cap|
            cap["place"] == field && cap["capability"] == "Exclusive")
    }));
    assert!(core["points"].as_array().unwrap().iter().flat_map(|p| p["phases"].as_array().unwrap())
        .flat_map(|phase| phase["actions"].as_array().unwrap()).any(|step|
            step["action"]["Require"] == serde_json::json!({
                "place": {"Local": array}, "capability": "Exclusive"
            })));
}

#[test]
fn shared_reborrow_through_a_tuple_field_materializes_the_pointer_endpoint() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/reborrow_tuple_field.rs");
    let (_, viewer) = live_fixture(fixture, "shared");
    let point = viewer["points"].as_array().unwrap().iter().find(|p| {
        p["phases"][3]["actions"].as_array().unwrap().iter()
            .any(|a| a["action"]["AddEdge"]["edge"]["borrowed"].get("DerefField").is_some())
    }).unwrap();
    let phases = point["phases"].as_array().unwrap();
    let pre = phases[0]["actions"].as_array().unwrap();
    let edges: Vec<_> = pre.iter().filter_map(|a| a["action"]["AddEdge"].get("edge")).collect();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0]["kind"], "ProjectionExpansion");
    assert_eq!(edges[1]["kind"], "Deref");
    assert_eq!(edges[0]["to"], edges[1]["projection"]);
    assert_eq!(edges[1]["projection"]["base"], serde_json::json!({"Field": 0}));
    let target = serde_json::json!({"DerefField": {"local": 1, "projection": 0}});
    assert!(phases[0]["after"]["capabilities"].as_array().unwrap().iter().any(|c|
        c["place"] == target && c["capability"] == "Read"));
    assert!(phases[3]["actions"].as_array().unwrap().iter().any(|a|
        a["action"]["AddEdge"]["edge"]["borrowed"] == target));
    let (_, viewer) = live_fixture(fixture, "exclusive");
    let point = viewer["points"].as_array().unwrap().iter().find(|point| {
        point["phases"][3]["actions"].as_array().unwrap().iter().any(|action|
            action["action"]["AddEdge"]["edge"]["borrowed"] == target)
    }).unwrap();
    let stages = point["phases"].as_array().unwrap();
    let obtain = stages[0]["after"]["capabilities"].as_array().unwrap();
    assert!(obtain.iter().any(|cap|
        cap["place"] == target && cap["capability"] == "Exclusive"));
    assert!(stages[3]["after"]["capabilities"].as_array().unwrap().iter().all(|cap|
        cap["place"] != target || cap["capability"] != "Exclusive"));
}


#[test]
fn consecutive_exit_deaths_restore_the_argument_at_its_own_slot() {
    use charon_lib::{ast::{AbortKind, FunDeclId}, ullbc_ast::{StatementKind, TerminatorKind}};
    use ullbc_pcg::{Action, Capability, CapabilityReason, EvalStmtPhase, Place, SolverSettings};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("entry.rs");
    std::fs::write(&source, r#"
        struct Entries { data: Vec<i32> }
        fn first(data: &Vec<i32>) -> Option<&i32> { data.first() }
        pub fn inspect(entries: &mut Entries, fallback: &i32) -> i32 {
            match first(&entries.data) { Some(value) => *value, None => *fallback }
        }
    "#).unwrap();
    let archive = temp.path().join("body.ullbc");
    let viewer = temp.path().join("viewer");
    let generated = run_with_options(source.to_str().unwrap(), "inspect", &viewer, &archive, &["--ullbc"]);
    assert!(generated.status.success(), "{}", String::from_utf8_lossy(&generated.stderr));
    let result: Value = serde_json::from_slice(&std::fs::read(viewer.join("pcg.json")).unwrap()).unwrap();
    let id: FunDeclId = serde_json::from_value(result["function_id"].clone()).unwrap();
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let krate = &mut data.translated;
    let body = krate.fun_decls[id].body.as_unstructured().unwrap();
    let (block, terminal) = body.body.iter_enumerated().find(|(_, b)|
        matches!(b.terminator.kind, TerminatorKind::Abort(AbortKind::UndefinedBehavior))).unwrap();
    let entries = body.locals.locals.iter_enumerated().find(|(_, l)| l.name.as_deref()==Some("entries")).unwrap().0;
    let own = terminal.statements.iter().position(|s| matches!(s.kind, StatementKind::StorageDead(id) if id == entries)).unwrap();
    let end = terminal.statements.len();
    let restoration_sites = |analysis: &ullbc_pcg::Analysis| {
        analysis.points.iter().filter(|p| p.location.block == block && p.phase(EvalStmtPhase::PreOperands).actions.iter().any(|s|
            matches!(s.action, Action::SetCapability { place: Place::Local(id), from: Some(Capability::Read),
                to: Some(Capability::Exclusive), reason: CapabilityReason::RestoreUnblocked } if id == entries)))
            .map(|p| p.location.statement_index).collect::<Vec<_>>()
    };
    let settings = SolverSettings::default();
    let normal = ullbc_pcg::analyze_function_with_settings(krate, &krate.fun_decls[id], settings).unwrap();
    assert_eq!(restoration_sites(&normal.analysis), vec![own]);

    // Without evidence that the argument remains allocated at the MIR exit,
    // use the ordinary eager visit on the intermediate synthetic operation.
    let facts = krate.borrowck.as_mut().unwrap().bodies.iter_mut().find(|f| f.function_id == id).unwrap();
    let exit = facts.points.iter().find(|p| p.location.block == block && p.location.statement_index == end).unwrap();
    let origin = exit.mir_origin.unwrap();
    let mir_arg = facts.mir_locals[entries.index()].unwrap();
    let (_, allocated) = facts.mir_allocated_local_order.iter_mut().find(|(at, _)| *at == origin).unwrap();
    assert!(allocated.iter().any(|&(l, _)| l == mir_arg));
    allocated.retain(|&(l, _)| l != mir_arg);
    let altered = ullbc_pcg::analyze_function_with_settings(krate, &krate.fun_decls[id], settings).unwrap();
    assert!(matches!(restoration_sites(&altered.analysis).as_slice(), [site] if *site < own));
}

#[test]
fn synthetic_exit_storage_preserves_live_polonius_future_edges() {
    use charon_lib::ullbc_ast::TerminatorKind;
    use ullbc_pcg::{Action, Edge, EvalStmtPhase, Location, OperandKind, SolverSettings};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("exchange.rs");
    std::fs::write(&source, r#"
        pub struct Slot<'a, T> { item: &'a mut T }
        pub fn exchange<'a, 'b: 'a, T>(x: &'b mut Slot<'a, T>, y: &'b mut Slot<'a, T>) -> &'a mut T {
            std::mem::swap(x.item, y.item);
            x.item
        }
    "#).unwrap();
    let archive = temp.path().join("out.ullbc");
    let output = run_with_options(source.to_str().unwrap(), "exchange", &temp.path().join("viewer"),
                                  &archive, &["--ullbc", "--export-polonius"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let krate = &mut data.translated;
    let facts = krate.borrowck.as_ref().unwrap().bodies.iter().find(|facts| {
        facts.polonius.as_ref().is_some_and(|p| p.mir_body == "exchange")
    }).unwrap();
    let id = facts.function_id;
    let body = krate.fun_decls[id].body.as_unstructured().unwrap();
    let (block, exit) = body.body.iter_enumerated().find(|(_, b)| matches!(b.terminator.kind, TerminatorKind::Return)).unwrap();
    let at = Location { block, statement_index: exit.statements.len() };
    let origin = facts.points.iter().find(|p| Location::from(p.location) == at).unwrap().mir_origin.unwrap();
    let settings = SolverSettings { polonius: true, ..Default::default() };
    let run = ullbc_pcg::analyze_function_with_settings(krate, &krate.fun_decls[id], settings).unwrap();
    let phase = run.analysis.at(at).unwrap().phase(EvalStmtPhase::PreOperands);
    let is_future = |edge: &Edge| matches!(edge, Edge::BorrowFlow { operand: OperandKind::Future(_), .. });
    assert!(phase.before.edges.iter().filter(|edge| is_future(edge)).count() >= 4);
    assert_eq!(phase.before, phase.after);
    assert!(phase.actions.is_empty());

    // Contradict the storage correspondence for x, keeping the loan and region
    // facts identical. Its old projections must then follow ordinary packing.
    let facts = krate.borrowck.as_mut().unwrap().bodies.iter_mut().find(|f| f.function_id == id).unwrap();
    let (_, allocated) = facts.mir_allocated_local_order.iter_mut().find(|(loc, _)| *loc == origin).unwrap();
    let x = facts.mir_locals[1].unwrap();
    assert!(allocated.iter().any(|&(local, _)| local == x));
    allocated.retain(|&(local, _)| local != x);
    let run = ullbc_pcg::analyze_function_with_settings(krate, &krate.fun_decls[id], settings).unwrap();
    let altered = run.analysis.at(at).unwrap().phase(EvalStmtPhase::PreOperands);
    assert_eq!(altered.before, phase.before);
    assert_eq!(altered.actions.len(), 4);
    assert!(altered.actions.iter().all(|step| matches!(&step.action, Action::RemoveEdge { edge } if is_future(edge))));
}

#[test]
fn polonius_can_read_a_shared_reference_moved_from_a_caller_field() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("packed.rs");
    std::fs::write(
        &fixture,
        r#"
        pub fn from_tuple(pair: (&i32, &i32)) -> i32 {
            let reference = pair.1;
            *reference
        }
        pub fn from_closure(input: &i32) -> i32 {
            let read = |reference: &i32| *reference;
            read(input)
        }
        "#,
    ).unwrap();
    let archive = temp.path().join("out.ullbc");
    let result = run_with_options(
        fixture.to_str().unwrap(),
        "from_tuple",
        &temp.path().join("viewer"),
        &archive,
        &["--ullbc", "--export-polonius"],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let krate = &data.translated;
    let settings = ullbc_pcg::SolverSettings { polonius: true, ..Default::default() };
    for mir_body in ["from_tuple", "from_closure::{closure#0}"] {
        let facts = krate.borrowck.as_ref().unwrap().bodies.iter().find(|facts| {
            facts.polonius.as_ref().is_some_and(|data| data.mir_body == mir_body)
        }).unwrap();
        let result = ullbc_pcg::analyze_function_with_settings(
            krate, &krate.fun_decls[facts.function_id], settings,
        ).unwrap_or_else(|error| panic!("{mir_body}: {error}"));
        let actions = result.analysis.points.iter()
            .flat_map(|point| &point.phases)
            .flat_map(|phase| &phase.actions)
            .map(|step| &step.action);
        let read = actions.clone().position(|action| {
            matches!(action, ullbc_pcg::Action::Require {
                place: ullbc_pcg::Place::Deref(_), capability: ullbc_pcg::Capability::Read,
            })
        }).unwrap_or_else(|| panic!("missing dereference in {mir_body}"));
        assert!(actions.clone().take(read).any(|action| matches!(
            action, ullbc_pcg::Action::RemoveEdge { edge: ullbc_pcg::Edge::InitialBorrowFlow { .. } }
        )));
        if mir_body.contains("closure#0") {
            assert!(actions.take(read).any(|action| matches!(
                action,
                ullbc_pcg::Action::RemoveEdge { edge: ullbc_pcg::Edge::BorrowFlow {
                    from: ullbc_pcg::LifetimeProjection { base: ullbc_pcg::ProjectionBase::Field(_), .. },
                    ..
                } }
            )));
        }
    }
}

#[test]
fn polonius_can_pass_a_reborrow_of_a_packed_string_literal() {
    use ullbc_pcg::{Action, Capability, CapabilityReason, Edge, Place, SolverSettings};

    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("literal.rs");
    std::fs::write(&fixture, r#"
        pub fn handoff() -> u8 { take_message("literal") }
        fn take_message(_: &str) -> u8 { 0 }
    "#).unwrap();
    let archive = temp.path().join("case.ullbc");
    let output = run_with_options(fixture.to_str().unwrap(), "handoff", &temp.path().join("viewer"),
        &archive, &["--ullbc", "--export-polonius"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = ullbc_pcg::select_function(&data.translated, Some("handoff")).unwrap();
    let settings = SolverSettings { polonius: true, ..Default::default() };
    let result = ullbc_pcg::analyze_function_with_settings(&data.translated, function, settings).unwrap();
    let points = &result.analysis.points;
    let reborrow = points.iter().find(|p| p.phases[0].actions.iter().any(|step| matches!(step.action,
        Action::RemoveEdge { edge: Edge::StringFlow { .. } }))).unwrap();
    let root = reborrow.phases[0].actions.iter().find_map(|step| match step.action {
        Action::RemoveEdge { edge: Edge::StringFlow { to, .. } } => Some(to.reference),
        _ => None,
    }).unwrap();
    assert_eq!(reborrow.phases[0].after.capability(Place::Deref(root)), Some(Capability::Read));
    assert!(!reborrow.phases[0].after.edges.iter().any(|edge| matches!(edge, Edge::StringFlow { .. })));

    let call = points.iter().find(|p| p.callee.is_some()).unwrap();
    let slot = call.phases[0].actions.iter().find_map(|step| match step.action {
        Action::SetCapability { place, to: Some(Capability::Write), reason: CapabilityReason::DeadReference, .. } => Some(place),
        _ => None,
    }).unwrap();
    assert_eq!(call.phases[0].after.capability(slot), Some(Capability::Write));
    assert!(call.phases[1].actions.iter().any(|step| matches!(step.action,
        Action::MoveProjectedValue { place, .. } if place == slot)));
    assert_eq!(call.phases[1].after.capability(slot), Some(Capability::Write));
}

#[test]
fn polonius_consumes_a_shared_receiver_packed_before_a_later_argument() {
    use ullbc_pcg::{Action, Capability, CapabilityReason, EvalStmtPhase, Place, SolverSettings};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("receiver.rs");
    std::fs::write(&source, "use std::cell::Cell;\n\
        pub fn update(cell: &Cell<u32>, n: u32) { cell.set(n + 1); }").unwrap();
    let archive = temp.path().join("receiver.ullbc");
    let output = run_with_options(source.to_str().unwrap(), "update", &temp.path().join("viewer"),
        &archive, &["--ullbc", "--export-polonius"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = ullbc_pcg::select_function(&data.translated, Some("update")).unwrap();
    let settings = SolverSettings { polonius: true, ..Default::default() };
    let result = ullbc_pcg::analyze_function_with_settings(&data.translated, function, settings).unwrap();
    let call = result.analysis.points.iter().find(|point| point.callee.is_some()).unwrap();
    let consume = call.phase(EvalStmtPhase::PostOperands);
    let receiver = consume.actions.iter().find_map(|step| match step.action {
        Action::MoveProjectedValue { place: Place::Local(id), .. } => Some(id),
        _ => None,
    }).expect("the call moves its receiver");
    let pre = call.phase(EvalStmtPhase::PreOperands);
    let slot = Place::Local(receiver);
    assert!(result.analysis.points.iter().any(|point| point.location != call.location
        && point.actions().any(|step| matches!(step.action, Action::SetCapability {
            place, to: Some(Capability::Write), reason: CapabilityReason::DeadReference, ..
        } if place == slot))));
    assert_eq!(pre.before.capability(slot), Some(Capability::Write));
    assert_eq!(pre.after.capability(slot), Some(Capability::Write));
    assert!(pre.after.owned[receiver.index()].initialized);
    assert!(!consume.after.owned[receiver.index()].initialized);
    assert_eq!(consume.after.capability(slot), Some(Capability::Write));
}

#[test]
fn polonius_can_reborrow_a_packed_mutable_caller_field() {
    use ullbc_pcg::{Action, Capability, Edge, Place, SolverSettings};

    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("swap.rs");
    std::fs::write(&fixture, r#"
        pub struct Slot<'a, T> { value: &'a mut T }
        pub fn swap_fields<'a, 'b: 'a, T>(x: &'b mut Slot<'a, T>, y: &'b mut Slot<'a, T>) -> &'a mut T {
            std::mem::swap(x.value, y.value);
            x.value
        }
    "#).unwrap();
    let archive = temp.path().join("case.ullbc");
    let run = run_with_options(fixture.to_str().unwrap(), "swap_fields", &temp.path().join("viewer"),
        &archive, &["--ullbc", "--export-polonius"]);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let id = ullbc_pcg::select_function(&data.translated, Some("swap_fields")).unwrap().def_id;
    let settings = SolverSettings { polonius: true, ..Default::default() };
    let run = ullbc_pcg::analyze_function_with_settings(&data.translated, &data.translated.fun_decls[id], settings).unwrap();
    for local_index in [1, 2] {
        let layout = &run.analysis.locals[local_index];
        let projection = layout.fields.iter().position(|f| f.name.as_deref() == Some("value")).unwrap();
        let region = layout.fields[projection].region.unwrap();
        let referent = Place::DerefField { local: layout.id, projection };
        let points = &run.analysis.points;
        let reborrow = points.iter().position(|point| point.phases[0].actions.iter().any(|step|
            matches!(step.action, Action::Require { place, capability: Capability::Read } if place == referent)
        )).expect("first reservation through the field");
        assert!(points[..reborrow].iter().flat_map(|point| point.actions()).any(|step| matches!(step.action,
            Action::RemoveEdge { edge: Edge::InitialBorrowFlow { argument, to } }
                if argument == layout.id && to.region == region)));
        let graph = &points[reborrow].phases[0].after;
        assert_eq!(graph.capability(referent), Some(Capability::Read));
        assert!(!graph.edges.iter().any(|edge| matches!(edge,
            Edge::InitialBorrowFlow { argument, to } if *argument == layout.id && to.region == region)));
    }

    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == id).unwrap();
    let count = facts.nested_type_regions.len();
    facts.nested_type_regions.retain(|r| r.local.index() != 1);
    assert!(facts.nested_type_regions.len() < count);
    let error = ullbc_pcg::analyze_function_with_settings(
        &data.translated, &data.translated.fun_decls[id], settings).err().unwrap();
    assert!(error.to_string().contains("missing nested type-region binding"), "{error}");
}

#[test]
fn nested_caller_reference_paths_survive_field_moves_and_packing() {
    use ullbc_pcg::{Action, Capability, Place, SolverSettings};

    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/nested_caller_args.rs");
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("out.ullbc");
    let result = run_with_options(
        fixture,
        "tuple_chain",
        &temp.path().join("viewer"),
        &archive,
        &["--ullbc", "--export-polonius"],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let krate = &data.translated;
    for mir_body in ["tuple_chain", "closure_chain::{closure#0}", "direct_chain"] {
        let facts = krate.borrowck.as_ref().unwrap().bodies.iter().find(|facts| {
            facts.polonius.as_ref().is_some_and(|data| data.mir_body == mir_body)
        }).unwrap();
        for polonius in [false, true] {
            let settings = SolverSettings { polonius, ..Default::default() };
            let result = ullbc_pcg::analyze_function_with_settings(
                krate, &krate.fun_decls[facts.function_id], settings,
            ).unwrap_or_else(|error| panic!("{mir_body}, Polonius={polonius}: {error}"));
            let point = result.analysis.points.iter().find(|point| {
                point.phases[0].actions.iter().any(|step| matches!(
                    step.action, Action::Require {
                        place: Place::DerefPath { depth: 2, .. }, capability: Capability::Read,
                    }
                ))
            }).expect("second dereference");
            assert!(point.phases[0].actions.iter().any(|step| matches!(
                step.action, Action::Require {
                    place: Place::Deref(_), capability: Capability::Read,
                }
            )));
        }
    }
}

#[test]
fn nested_mutable_field_write_keeps_the_selected_caller_pointee() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("nested_mutable_field.rs");
    std::fs::write(&fixture, r#"
        pub struct Buffer<'a> {
            pub spare: &'a mut [u8],
            pub filled: usize,
            pub initialized: usize,
        }
        pub struct Cursor<'a> { pub buffer: &'a mut Buffer<'a> }
        pub fn advance(cursor: &mut Cursor<'_>, n: usize) {
            cursor.buffer.filled = cursor.buffer.filled.checked_add(n).expect("overflow");
            cursor.buffer.initialized = cursor.buffer.filled.max(cursor.buffer.initialized);
        }
    "#).unwrap();
    let (core, viewer) = live_fixture(fixture.to_str().unwrap(), "advance");
    let layout = viewer["locals"][1]["fields"].as_array().unwrap();
    let buffer = layout.iter().position(|f| f["name"] == "buffer").unwrap();
    let spare = layout.iter().position(|f| f["name"] == "spare").unwrap();
    for name in ["filled", "initialized"] {
        let field = layout.iter().position(|f| f["name"] == name).unwrap();
        assert_eq!(layout[field]["parent"], serde_json::json!({"DerefField": {"local": 1, "projection": buffer}}));
        let place = serde_json::json!({"Field": {"local": 1, "projection": field}});
        let point = viewer["points"].as_array().unwrap().iter().find(|p|
            p["statement"].as_str().unwrap().contains(&format!(".{name} = move "))).unwrap();
        assert!(point["phases"][2]["actions"].as_array().unwrap().iter().any(|step|
            step["action"]["Require"] == serde_json::json!({"place": place, "capability": "Write"})));
        let after = &core["points"].as_array().unwrap().iter().find(|p| p["location"] == point["location"])
            .unwrap()["phases"][3]["after"]["capabilities"];
        let after = after.as_array().unwrap();
        assert!(after.iter().any(|c| c["place"] == place && c["capability"] == "Exclusive"));
        let spare = serde_json::json!({"DerefField": {"local": 1, "projection": spare}});
        assert!(after.iter().all(|c| c["place"] != spare));
    }
}

#[test]
fn constant_index_expands_the_elements_proved_by_mir() {
    use charon_lib::ast::{Operand, PlaceKind, ProjectionElem, Rvalue};
    use charon_lib::ullbc_ast::StatementKind;
    use ullbc_pcg::{Action, LayoutProjection};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("constant_index.rs");
    std::fs::write(&source, "pub fn first(a: [u8; 4]) -> u8 { let [first, _, _, _] = a; first }")
        .unwrap();
    let archive = temp.path().join("out.ullbc");
    let result = run_with_options(
        source.to_str().unwrap(), "first", &temp.path().join("viewer"), &archive, &["--ullbc"],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let id = data.translated.borrowck.as_ref().unwrap().bodies[0].function_id;
    let analyzed = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).unwrap();
    let array = &analyzed.analysis.locals[1];
    assert_eq!(array.fields.iter().map(|field| field.projection).collect::<Vec<_>>(),
        (0..4).map(|offset| LayoutProjection::ConstantIndex { offset, min_length: 4, from_end: false })
            .collect::<Vec<_>>());
    assert!(analyzed.analysis.points.iter().flat_map(|p| &p.phases).flat_map(|p| &p.actions)
        .any(|step| matches!(&step.action, Action::Expand { fields, .. } if fields.len() == 4)));
    let Body::Unstructured(body) = &mut data.translated.fun_decls[id].body else {
        panic!("expected index ULLBC");
    };
    let length = body.body.iter_mut().flat_map(|block| &mut block.statements).find_map(|stmt| {
        if let StatementKind::Assign(_, Rvalue::Use(Operand::Copy(p) | Operand::Move(p), _)) = &mut stmt.kind
            && let PlaceKind::Projection(_, ProjectionElem::ConstantIndex { min_length, .. }) = &mut p.kind
        {
            Some(min_length)
        } else {
            None
        }
    }).unwrap();
    *length = 5;
    let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).err()
        .expect("claimed lower bound exceeds the array length");
    assert!(error.to_string().contains("constant index exceeds its MIR bounds"), "{error}");
}

#[test]
fn element_reborrow_projects_through_the_source_variant() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/slice_reborrow.rs");
    let (result, _) = live_fixture(fixture, "compare_projected_array");
    let input = result["locals"].as_array().unwrap().iter()
        .find(|local| local["name"] == "record").unwrap();
    let fields = input["fields"].as_array().unwrap();
    let mut indices = std::collections::BTreeSet::new();
    for field in fields {
        let data = &field["constant_index"];
        if let Some(offset) = data["offset"].as_u64() {
            assert_eq!(data["min_length"], 2);
            indices.insert(offset);
            let mut parent = &field["parent"];
            let mut downcast = false;
            while let Some(index) = parent["Field"]["projection"].as_u64() {
                let projected = &fields[index as usize];
                downcast |= projected.get("variant").is_some();
                parent = &projected["parent"];
            }
            assert!(downcast);
            assert_eq!(parent["Deref"], input["id"]);
        }
    }
    assert_eq!(indices, [0, 1].into_iter().collect());
}

#[test]
fn slice_index_write_uses_pointer_metadata_and_a_single_element_expansion() {
    use charon_lib::ast::MirPointerMetadata;
    use ullbc_pcg::{Action, Edge, LayoutProjection, Place};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("slice_index.rs");
    std::fs::write(&source, "pub fn write(s: &mut [u8], i: usize) { s[i] = 7; }").unwrap();
    let archive = temp.path().join("out.ullbc");
    let result = run_with_options(
        source.to_str().unwrap(), "write", &temp.path().join("viewer"), &archive, &["--ullbc"],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let facts = &data.translated.borrowck.as_ref().unwrap().bodies[0];
    let id = facts.function_id;
    let raw_location = facts.points.iter().find(|p|
        p.pointer_metadata == Some(MirPointerMetadata::MovePointer)).unwrap().location;
    let metadata_location = raw_location.into();
    let analyzed = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).unwrap();
    let point = analyzed.analysis.points.iter().find(|p| p.location == metadata_location).unwrap();
    assert!(point.phases.iter().flat_map(|p| &p.actions).any(|step|
        matches!(step.action, Action::MoveProjectedValue { place: place @ Place::Local(_), .. }
            if step.after.capability(place) == Some(ullbc_pcg::Capability::Write))));
    let local = &analyzed.analysis.locals[1];
    let (projection, slot) = local.fields.iter().enumerate().find(|(_, slot)|
        matches!(slot.projection, LayoutProjection::DynamicIndex(_))).unwrap();
    assert!(matches!(slot.parent, Place::Deref(_)));
    let element = Place::Field { local: local.id, projection };
    assert!(analyzed.analysis.points.iter().flat_map(|p| &p.phases).flat_map(|p| &p.actions).any(|step|
        matches!(&step.action, Action::AddEdge { edge: Edge::BorrowExpansion { base, fields, .. }, .. }
            if *base == slot.parent && fields.as_slice() == [element])));

    let facts = &mut data.translated.borrowck.as_mut().unwrap().bodies[0];
    let metadata = facts.points.iter_mut().find(|p| p.location == raw_location).unwrap();
    metadata.pointer_metadata = Some(MirPointerMetadata::FakeRawPointer);
    let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id])
        .err().expect("MIR metadata marker must match the ULLBC assignment");
    assert!(error.to_string().contains("pointer metadata operation differs"), "{error}");
}

#[test]
fn subslice_metadata_reads_the_exact_slice_and_checks_its_endpoints() {
    use charon_lib::{ast::{ConstantExprKind, Literal, Operand, Rvalue, ScalarValue, UIntTy},
        ullbc_ast::StatementKind};
    use ullbc_pcg::{Action, Capability, Place};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("slice_pattern.rs");
    std::fs::write(&source, "
        pub fn has_head(slice: &&[u8]) -> bool {
            match **slice { [_, ref _rest @ ..] => true, [] => false }
        }
    ").unwrap();
    let archive = temp.path().join("out.ullbc");
    let result = run_with_options(
        source.to_str().unwrap(), "has_head", &temp.path().join("viewer"), &archive, &["--ullbc"],
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let facts = &data.translated.borrowck.as_ref().unwrap().bodies[0];
    let id = facts.function_id;
    let body = data.translated.fun_decls[id].body.as_unstructured().unwrap();
    let length_site = facts.points.iter().find(|point| {
        body.body[point.location.block].statements.get(point.location.statement_index)
            .is_some_and(|stmt| matches!(stmt.kind, StatementKind::Assign(_, Rvalue::Len(..))))
    }).unwrap();
    assert!(length_site.synthetic && length_site.mir_origin.is_none());
    assert_eq!(length_site.before, length_site.after);

    let analysis = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).unwrap();
    let point = analysis.analysis.points.iter().find(|point| point.location == length_site.location.into()).unwrap();
    assert!(point.phases[0].actions.iter().any(|step|
        matches!(step.action, Action::Require { place: Place::DerefPath { depth: 2, .. },
            capability: Capability::Read })));

    let body = data.translated.fun_decls[id].body.as_unstructured_mut().unwrap();
    let subtraction = &mut body.body[length_site.location.block].statements[length_site.location.statement_index + 2];
    let StatementKind::Assign(_, Rvalue::BinaryOp(_, _, Operand::Const(offset))) = &mut subtraction.kind
    else { panic!("expected the subtraction that computes the end of the slice"); };
    offset.kind = ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Unsigned(UIntTy::Usize, 1)));
    let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).err().unwrap();
    assert!(error.to_string().contains("borrow metadata does not match"), "{error}");
}

#[test]
fn reborrow_after_packing_keeps_the_reference_field_and_both_slice_projections() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("packed_sink.rs");
    std::fs::write(&source, r#"
        pub enum Members<'a> { Current(&'a [u32]), Other }
        pub struct Archive<'a> { pub members: Members<'a>, pub names: &'a [u32] }
        fn read(value: &u32) -> u32 { *value }
        pub fn read_first(archive: &mut Archive<'_>) -> Option<u32> {
            match &mut archive.members {
                Members::Current(ref mut index) => match **index {
                    [ref first, ref _rest @ ..] => Some(read(first)),
                    [] => None,
                },
                Members::Other => Some(archive.names[0]),
            }
        }
    "#).unwrap();
    let (analysis, _) = live_fixture(source.to_str().unwrap(), "read_first");
    let local = analysis["locals"].as_array().unwrap().iter()
        .find(|local| local["name"] == "index").unwrap();
    let slots = local["fields"].as_array().unwrap();
    let projection = |name: &str| {
        let slot = slots.iter().position(|slot| slot.get(name).is_some()).unwrap();
        serde_json::json!({"Field": {"local": local["id"], "projection": slot}})
    };
    let indexed = projection("constant_index");
    let remaining = projection("subslice");
    assert!(analysis["points"].as_array().unwrap().iter().any(|point| {
        let after = &point["phases"][0]["after"];
        [indexed.clone(), remaining.clone()].iter().all(|place| {
            after["capabilities"].as_array().unwrap().iter().any(|cap| {
                cap["place"] == *place && cap["capability"] == "Read"
            })
        })
    }));
}

#[test]
fn boxed_slice_index_reads_the_metadata_of_its_box() {
    use charon_lib::ast::MirPointerMetadata;
    use ullbc_pcg::{Action, Edge, LayoutProjection, Place};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("boxed_slice_index.rs");
    std::fs::write(&source, "
        pub struct Entry(pub u8);
        pub struct Table { pub entries: Box<[Entry]> }
        pub fn put(table: &mut Table, i: usize) { table.entries[i].0 = 7; }
    ").unwrap();
    let archive = temp.path().join("out.ullbc");
    let status = run_with_options(
        source.to_str().unwrap(), "put", &temp.path().join("viewer"), &archive, &["--ullbc"],
    );
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let facts = &data.translated.borrowck.as_ref().unwrap().bodies[0];
    let analyzed = ullbc_pcg::analyze_function(
        &data.translated, &data.translated.fun_decls[facts.function_id],
    ).unwrap();
    let raw = facts.points.iter().find(|p| p.pointer_metadata == Some(MirPointerMetadata::FakeRawPointer)).unwrap();
    let point = analyzed.analysis.points.iter().find(|p| p.location == raw.location.into()).unwrap();
    let layout = &analyzed.analysis.locals[1];
    let [(projection, field)] = layout.fields.iter().enumerate()
        .filter(|(_, field)| field.projection == LayoutProjection::BoxDeref(()))
        .collect::<Vec<_>>()[..]
    else {
        panic!("expected one pointee for the indexed Box");
    };
    let pointee = Place::Field { local: layout.id, projection };
    assert!(point.phases.iter().flat_map(|p| &p.actions).any(|step|
        matches!(step.action, Action::Require { place, .. } if place == pointee)));
    assert!(point.phases.iter().flat_map(|p| &p.actions).any(|step|
        matches!(&step.action, Action::AddEdge { edge: Edge::BorrowExpansion { base, fields, .. }, .. }
            if *base == field.parent && fields.as_slice() == [pointee])));
}

#[test]
fn associated_output_uses_the_selected_impl_and_rejects_a_different_destination() {
    use charon_lib::{ast::PathElem, ullbc_ast::TerminatorKind};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("associated_output.rs");
    std::fs::write(
        &source,
        r#"
        pub fn index_range(v: &[u8]) -> &[u8] { &v[1..] }
        pub fn array_range_mut(v: &mut [u8; 2]) -> &mut [u8] { &mut v[..1] }
        pub fn arg_ref(v: &u8) -> &u8 { v }
        pub fn arg_mut_ref(v: &mut u8) -> &mut u8 { v }

        pub struct Wrapper<'outer>(pub &'outer u8);
        pub trait Pair {
            type Output<'inner> where Self: 'inner;
            fn call<'inner>(&'inner self) -> Self::Output<'inner>;
        }
        impl<'outer> Pair for Wrapper<'outer> {
            type Output<'inner> = (&'inner u8, &'outer u8) where Self: 'inner;
            fn call<'inner>(&'inner self) -> Self::Output<'inner> { (self.0, self.0) }
        }
        fn through<'inner, T: Pair>(v: &'inner T) -> T::Output<'inner> { v.call() }
        pub fn two_scopes<'inner, 'outer>(v: &'inner Wrapper<'outer>) -> (&'inner u8, &'outer u8) {
            through(v)
        }
        "#,
    )
    .unwrap();

    let archive = temp.path().join("out.ullbc");
    let status = run_with_options(
        source.to_str().unwrap(),
        "index_range",
        &temp.path().join("viewer"),
        &archive,
        &["--ullbc"],
    );
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let find = |name: &str| {
        data.translated.fun_decls.iter().find(|fun| {
            matches!(fun.item_meta.name.name.last(), Some(PathElem::Ident(ident, _)) if ident == name)
        }).unwrap().def_id
    };
    let scoped = find("two_scopes");
    let argument = find("arg_ref");
    let argument_mut = find("arg_mut_ref");
    let indexed = find("index_range");
    let indexed_mut = find("array_range_mut");

    let scoped_result = ullbc_pcg::analyze_function(
        &data.translated,
        &data.translated.fun_decls[scoped],
    ).unwrap();
    assert_eq!(scoped_result.analysis.points.iter().filter(|point| point.callee.is_some()).count(), 1);

    // Array IndexMut inherits Output from Index, which in turn uses SliceIndex.
    let indexed_mut_result = ullbc_pcg::analyze_function(
        &data.translated,
        &data.translated.fun_decls[indexed_mut],
    ).unwrap();
    assert_eq!(indexed_mut_result.analysis.points.iter().filter(|point| point.callee.is_some()).count(), 1);

    for (id, wrong_output) in [(indexed, argument), (indexed_mut, argument_mut)] {
        let wrong_type = data.translated.fun_decls[wrong_output].signature.output.clone();
        let Body::Unstructured(body) = &mut data.translated.fun_decls[id].body else {
            panic!("expected index ULLBC");
        };
        let call = body.body.iter_mut().find_map(|block| match &mut block.terminator.kind {
            TerminatorKind::Call { call, .. } => Some(call),
            _ => None,
        }).unwrap();
        call.dest.ty = wrong_type;
        let error = ullbc_pcg::analyze_function(
            &data.translated,
            &data.translated.fun_decls[id],
        ).err().expect("same callee has an incompatible destination");
        assert!(error.to_string().contains("call does not match callee signature"), "{error}");
    }
}

#[test]
fn associated_call_outputs_follow_nested_types_and_scoped_trait_equalities() {
    use charon_lib::{ast::PathElem, ullbc_ast::TerminatorKind};

    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/associated_call_outputs.rs"
    );
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("out.ullbc");
    for name in ["nominal", "generic", "existential", "dyn_parent"] {
        let viewer = temp.path().join(name);
        let status = run_with_options(fixture, name, &viewer, &archive, &["--ullbc"]);
        assert!(
            status.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        let analysis: Value =
            serde_json::from_slice(&std::fs::read(viewer.join("analysis.json")).unwrap()).unwrap();
        let calls = analysis["points"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|point| !point["callee"].is_null())
            .count();
        assert_eq!(calls, 1, "{name}");
    }
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let krate = &mut data.translated;
    for (name, wrong) in [("nominal", "wrong_nominal"), ("generic", "wrong_scalar")] {
        let find = |name: &str| {
            krate.fun_decls.iter().find(|decl| matches!(
                decl.item_meta.name.name.last(), Some(PathElem::Ident(ident, _)) if ident == name
            )).unwrap().def_id
        };
        let id = find(name);
        let other = krate.fun_decls[find(wrong)].signature.output.clone();
        let Body::Unstructured(body) = &mut krate.fun_decls[id].body else {
            panic!("expected ULLBC");
        };
        let call = body
            .body
            .iter_mut()
            .find_map(|block| match &mut block.terminator.kind {
                TerminatorKind::Call { call, .. } => Some(call),
                _ => None,
            })
            .unwrap();
        call.dest.ty = other;
        let error = ullbc_pcg::analyze_function(krate, &krate.fun_decls[id])
            .err()
            .expect("a different result type must be rejected");
        assert!(
            error
                .to_string()
                .contains("call does not match callee signature"),
            "{name}: {error}"
        );
    }
}

#[test]
fn boxed_pointee_uses_its_owners_expansion_kind() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/boxed_places.rs");
    for name in ["owned_read", "shared_read", "whole_move"] {
        let (_, view) = live_fixture(fixture, name);
        let local = &view["locals"][1];
        let fields = local["fields"].as_array().unwrap();
        let base = if name == "shared_read" { serde_json::json!({"Deref":1}) }
                   else { serde_json::json!({"Local":1}) };
        let index = fields.iter().position(|f| f["parent"] == base && f.get("box_deref").is_some()).unwrap();
        let child = serde_json::json!({"Field":{"local":1,"projection":index}});
        let actions = view["points"].as_array().unwrap().iter()
            .flat_map(|p| p["phases"].as_array().unwrap())
            .flat_map(|ph| ph["actions"].as_array().unwrap());
        let found = actions.filter(|a| {
            let action = &a["action"];
            let expand = if name == "shared_read" { &action["AddEdge"]["edge"] } else { &action["Expand"] };
            expand["base"] == base && (name != "shared_read" || expand["kind"] == "BorrowExpansion")
        }).collect::<Vec<_>>();
        assert_eq!(found.len(), 1, "{name}");
        let action = &found[0]["action"];
        let expand = action.get("Expand").unwrap_or(&action["AddEdge"]["edge"]);
        assert_eq!(expand["fields"], serde_json::json!([child]));
        if name != "shared_read" {
            assert_eq!(expand["capability"], if name == "whole_move" {"Exclusive"} else {"Read"});
        }
    }
}

#[test]
fn promoted_vec_payload_expands_the_compiler_wrapper_fields() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("vec_payload.rs");
    std::fs::write(&fixture, "pub fn build() -> Vec<i32> { vec![1, 2, 3] }").unwrap();
    let (_, viewer) = live_fixture(fixture.to_str().unwrap(), "build");
    let point = viewer["points"].as_array().unwrap().iter()
        .find(|p| p["statement"].as_str().unwrap().contains(".value).0 = ["))
        .expect("promoted MIR array payload write");
    let actions = point["phases"][2]["actions"].as_array().unwrap();
    let expansions: Vec<_> = actions.iter().filter_map(|a| a["action"].get("Expand")).collect();
    let [boxed, union, manual, payload] = expansions.as_slice() else { panic!("expected four typed expansions") };
    assert_eq!(boxed["fields"][0], union["base"]);
    let local = union["base"]["Field"]["local"].as_u64().unwrap() as usize;
    let local_fields = &viewer["locals"][local]["fields"];
    let field_name = |field: &Value| {
        let position = field["Field"]["projection"].as_u64().unwrap() as usize;
        local_fields[position]["name"].as_str()
    };
    assert_eq!(field_name(&union["fields"][0]), Some("uninit"));
    assert_eq!(field_name(&union["fields"][1]), Some("value"));
    assert_eq!(union["fields"][1], manual["base"]);
    assert_eq!(manual["fields"][0], payload["base"]);
    let written = &payload["fields"][0];
    assert!(actions.iter().any(|a| a["action"]["Require"] == serde_json::json!({"place": written, "capability": "Write"})));
    assert!(point["phases"][3]["after"]["capabilities"].as_array().unwrap().iter().any(|c|
        c["place"] == *written && c["capability"] == "Exclusive"));
}

#[test]
fn erased_projected_read_obtains_the_exact_field_at_its_mir_location() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("projected_read.rs");
    std::fs::write(
        &fixture,
        r#"
        pub struct Node { next: Option<u8> }
        pub fn match_field(node: &mut Node) -> bool {
            match node.next { Some(_) => true, None => false }
        }
        pub struct Nested { outer: Node }
        pub fn nested_field(node: &mut Nested) -> bool {
            match node.outer.next { Some(_) => true, None => false }
        }
        pub fn read_array(values: &[u8; 4], i: usize) -> u8 {
            values[i]
        }
        pub fn read_nested_array(values: &&[u8; 4], i: usize) -> u8 {
            values[i]
        }
        pub struct Buffer<const N: usize>(pub [u8; N], pub bool);
        pub fn read_owned<const N: usize>(buffer: Buffer<N>, i: usize) -> u8 {
            buffer.0[i]
        }
        pub fn read_box_array(values: Box<[u8; 4]>, i: usize) -> u8 {
            values[i]
        }
        "#,
    ).unwrap();
    let output = temp.path().join("viewer");
    let result = run(
        fixture.to_str().unwrap(), "match_field", &output, &temp.path().join("out.llbc"),
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let core: Value = serde_json::from_slice(&std::fs::read(output.join("pcg.json")).unwrap()).unwrap();
    let projected: Vec<_> = core["points"].as_array().unwrap().iter()
        .filter_map(|point| point["erased_reads"].as_array())
        .flatten()
        .filter(|read| !read["projected_place"].is_null())
        .collect();
    let [read] = projected.as_slice() else { panic!("expected one projected erased read"); };
    assert_eq!(read["mir_origin"], serde_json::json!([1, 0]));
    let pre_main = read["phases"][2]["actions"].as_array().unwrap();
    assert!(pre_main.iter().any(|step| {
        step["action"]["Require"]["place"] == read["projected_place"]
            && step["action"]["Require"]["capability"] == "Read"
    }));
    assert!(pre_main.iter().any(|step| {
        step["action"]["LabelProjection"]["to"]["label"]["erased_mir_origin"] == read["mir_origin"]
    }));

    let output = temp.path().join("array-viewer");
    let array = run(
        fixture.to_str().unwrap(), "read_array", &output, &temp.path().join("array.llbc"),
    );
    assert!(array.status.success(), "{}", String::from_utf8_lossy(&array.stderr));
    let core: Value = serde_json::from_slice(&std::fs::read(output.join("pcg.json")).unwrap()).unwrap();
    let reads: Vec<_> = core["points"].as_array().unwrap().iter()
        .filter_map(|point| point["erased_reads"].as_array())
        .flatten()
        .filter(|read| read["projected_place"] == serde_json::json!({"Deref": 1}))
        .collect();
    let [read] = reads.as_slice() else { panic!("expected the erased read of the array referent") };
    assert!(read["phases"][2]["actions"].as_array().unwrap().iter().any(|step|
        step["action"]["Require"] == serde_json::json!({
            "place": {"Deref": 1}, "capability": "Read"
        })));

    let (core, _) = live_fixture(fixture.to_str().unwrap(), "read_nested_array");
    let path = serde_json::json!({"DerefPath": {"local": 1, "depth": 2}});
    let [nested] = core["points"].as_array().unwrap().iter()
        .filter_map(|point| point["erased_reads"].as_array())
        .flatten()
        .filter(|read| read["projected_place"] == path)
        .collect::<Vec<_>>()[..]
    else {
        panic!("expected the erased read through both references");
    };
    assert!(nested["phases"][2]["actions"].as_array().unwrap().iter().any(|step|
        step["action"]["Require"] == serde_json::json!({
            "place": path, "capability": "Read"
        })));

    let (core, viewer) = live_fixture(fixture.to_str().unwrap(), "read_owned");
    let reads: Vec<_> = core["points"].as_array().unwrap().iter()
        .filter_map(|point| point["erased_reads"].as_array())
        .flatten()
        .filter(|read| read["projected_place"].get("Field").is_some())
        .collect();
    let [read] = reads.as_slice() else { panic!("expected the erased read of the owned array field") };
    let field = &read["projected_place"]["Field"];
    let slot = field["projection"].as_u64().unwrap() as usize;
    assert_eq!(field["local"], 1);
    assert_eq!(viewer["locals"][1]["fields"][slot]["parent"], serde_json::json!({"Local": 1}));
    assert_eq!(viewer["locals"][1]["fields"][slot]["index"], 0);
    assert!(read["phases"][2]["actions"].as_array().unwrap().iter().any(|step|
        step["action"]["Require"] == serde_json::json!({
            "place": read["projected_place"], "capability": "Read"
        })));

    let (core, viewer) = live_fixture(fixture.to_str().unwrap(), "read_box_array");
    let reads: Vec<_> = core["points"].as_array().unwrap().iter()
        .filter_map(|point| point["erased_reads"].as_array())
        .flatten()
        .filter(|read| read["projected_place"].get("Field").is_some())
        .collect();
    let [read] = reads.as_slice() else { panic!("expected the erased read of the owned box pointee") };
    let field = &read["projected_place"]["Field"];
    let slot = field["projection"].as_u64().unwrap() as usize;
    assert_eq!(field["local"], 1);
    let layout = &viewer["locals"][1]["fields"][slot];
    assert_eq!(layout["parent"], serde_json::json!({"Local": 1}));
    assert!(layout.get("box_deref").is_some());
    assert!(read["phases"][2]["actions"].as_array().unwrap().iter().any(|step|
        step["action"]["Require"] == serde_json::json!({
            "place": read["projected_place"], "capability": "Read"
        })));

    let negative = run(
        fixture.to_str().unwrap(), "nested_field", &output, &temp.path().join("nested.llbc"),
    );
    assert!(!negative.status.success());
    assert!(String::from_utf8_lossy(&negative.stderr)
        .contains("projected erased MIR FakeRead has no verified ULLBC place"));
}

#[test]
fn erased_array_read_keeps_the_whole_referent_in_the_loop_requirement() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("indexed_loop.rs");
    std::fs::write(&fixture, r#"
        pub fn scan(data: &[u8; 4], mut value: u8) -> u8 {
            let mut i = 0;
            while i < 4 {
                value ^= data[i];
                i += 1;
            }
            value
        }
    "#).unwrap();
    let (core, _) = live_fixture(fixture.to_str().unwrap(), "scan");
    let blocks = core["blocks"].as_array().unwrap();
    let head = blocks.iter().find(|head| blocks.iter().any(|block| {
        block["block"].as_u64() > head["block"].as_u64()
            && block["successors"].as_array().unwrap().contains(&head["block"])
    })).unwrap();
    let entry = &head["entry"];
    assert!(entry["capabilities"].as_array().unwrap().iter().any(|cap|
        cap["place"] == serde_json::json!({"Deref": 1}) && cap["capability"] == "Read"));
    assert!(entry["edges"].as_array().unwrap().iter().all(|edge| edge["kind"] != "BorrowExpansion"));
    assert!(core["points"].as_array().unwrap().iter().flat_map(|p| p["phases"].as_array().unwrap())
        .flat_map(|phase| phase["actions"].as_array().unwrap()).any(|step|
            step["action"]["AddEdge"]["edge"]["kind"] == "BorrowExpansion"
            && step["action"]["AddEdge"]["edge"]["base"] == serde_json::json!({"Deref": 1})));
}

#[test]
fn local_loop_cut_tracks_its_referent_across_the_backedge() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/local_loop_roots.rs");
    let (core, _) = live_fixture(fixture, "shared_local");
    let head = core["blocks"].as_array().unwrap().iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["kind"], "LocalLoopAbstraction");
    assert_eq!(edges[0]["borrowed"]["Local"], 1);
    assert_eq!(edges[0]["to"]["reference"], 2);
    for incoming in head["incoming"].as_array().unwrap() {
        let actions = incoming["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0]["action"]["AddEdge"]["edge"], edges[0]);
    }
    let temp = tempfile::tempdir().unwrap();
    let (changed, _) = live_fixture(fixture, "changed_root");
    let head = changed["blocks"].as_array().unwrap().iter()
        .find(|b| b["incoming"].as_array().unwrap().len() == 2).unwrap();
    for edge in head["incoming"].as_array().unwrap() {
        let roots: Vec<_> = edge["actions"].as_array().unwrap().iter()
            .map(|step| {
                let added = &step["action"]["AddEdge"]["edge"];
                assert_eq!(added["to"]["reference"], 3);
                added["borrowed"]["Local"].as_u64().unwrap()
            }).collect();
        assert_eq!(roots, [2, 1]);
    }
    let third = run(fixture, "three_roots", temp.path(), &temp.path().join("case.llbc"));
    assert!(!third.status.success());
    assert!(String::from_utf8_lossy(&third.stderr).contains("loop-carried borrow requires a loop abstraction"));
}

#[test]
fn loop_cut_preserves_the_original_region_and_projected_borrow_root() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (moved, _) = live_fixture(fixture, "moved_input");
    let blocks = moved["blocks"].as_array().unwrap();
    let entry = blocks[0]["entry"]["edges"].as_array().unwrap();
    let original = entry.iter().find(|edge| edge["kind"] == "InitialBorrowFlow").unwrap();
    let head = blocks.iter().find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let edge = head["entry"]["edges"].as_array().unwrap().iter()
        .find(|edge| edge["kind"] == "LoopAbstraction").unwrap();
    assert_eq!(edge["argument"], original["argument"]);
    assert_eq!(edge["source_region"], original["to"]["region"]);
    assert_ne!(edge["source_region"], edge["to"]["region"]);
    assert_eq!(edge["to"]["reference"], 2);

    let (borrowed, _) = live_fixture(fixture, "borrowed_field");
    let head = borrowed["blocks"].as_array().unwrap().iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    let edge = edges.iter().find(|edge| edge["kind"] == "LocalLoopAbstraction").unwrap();
    let expansion = edges.iter().find(|edge| edge["kind"] == "BorrowExpansion").unwrap();
    assert_eq!(expansion["base"]["Deref"], 1);
    assert_eq!(edge["borrowed"]["Field"]["local"], 1);
    assert!(expansion["fields"].as_array().unwrap().contains(&edge["borrowed"]));
    assert_eq!(edge["to"]["reference"], 2);
    for incoming in head["incoming"].as_array().unwrap() {
        let actions = incoming["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0]["action"]["AddEdge"]["edge"], *edge);
    }
}

#[test]
fn moved_input_loop_preserves_independent_header_borrows() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (core, _) = live_fixture(fixture, "moved_input_with_live_reborrow");
    let head = core["blocks"].as_array().unwrap().iter().find(|block| {
        block["entry"]["edges"].as_array().unwrap().iter()
            .any(|edge| edge["kind"] == "LoopAbstraction")
    }).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 4);
    assert_eq!(edges.iter().filter(|edge| edge["kind"] == "Borrow").count(), 2);
    assert_eq!(edges.iter().filter(|edge| edge["kind"] == "Deref").count(), 1);
    let cut = edges.iter().find(|edge| edge["kind"] == "LoopAbstraction").unwrap();
    assert_eq!(cut["argument"], 1);
    assert_ne!(cut["source_region"], cut["to"]["region"]);
    let incoming = head["incoming"].as_array().unwrap();
    assert_eq!(incoming.len(), 2);
    for edge in incoming {
        assert!(edge["actions"].as_array().unwrap().iter()
            .any(|step| step["action"]["AddEdge"]["edge"] == *cut));
    }

    let temp = tempfile::tempdir().unwrap();
    let result = run(fixture, "moved_input_with_competing_root", temp.path(), &temp.path().join("case.llbc"));
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(diagnostic.contains("loop-carried borrow requires a loop abstraction"), "{diagnostic}");
}

#[test]
fn cursor_loop_keeps_the_other_reference_and_summarizes_both_field_origins() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (core, _) = live_fixture(fixture, "cursor_stores_either_tail");
    let local = |name| core["locals"].as_array().unwrap().iter()
        .find(|l| l["name"] == name).unwrap()["id"].clone();
    let (cursor, stationary, chosen) = (local("cursor"), local("stationary"), local("chosen"));
    let first = local("first");
    let second = local("second");
    let head = core["blocks"].as_array().unwrap().iter().find(|b|
        b["entry"]["edges"].as_array().unwrap().iter()
            .any(|edge| edge["kind"] == "LocalLoopAbstraction")).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    assert!(edges.iter().any(|edge| edge["kind"] == "Borrow"
        && edge["borrowed"]["Deref"] == second && edge["assigned"]["reference"] == stationary));
    let preheader = head["incoming"].as_array().unwrap().iter()
        .find(|incoming| incoming["predecessor"] == 0).unwrap();
    let steps = preheader["actions"].as_array().unwrap();
    let mut expected = Vec::new();
    for (kind, field) in [("Deref", "reference"), ("BorrowExpansion", "base")] {
        let group: Vec<_> = edges.iter().filter(|edge| {
            let local = if kind == "Deref" { &edge[field] } else { &edge[field]["Deref"] };
            edge["kind"] == kind && (local == &cursor || local == &stationary)
                && edge["projection"]["base_label"].is_null() && edge["at"].is_null()
        })
            .map(|edge| (kind, &edge[field])).collect();
        assert_eq!(group.len(), 2);
        expected.extend(group);
    }
    let actual: Vec<_> = steps.iter().filter_map(|step| {
        let edge = &step["action"]["AddEdge"]["edge"];
        match edge["kind"].as_str()? {
            "Deref" => Some(("Deref", &edge["reference"])),
            "BorrowExpansion" => Some(("BorrowExpansion", &edge["base"])),
            _ => None,
        }
    }).collect();
    assert_eq!(actual, expected);
    let cuts: Vec<_> = edges.iter().filter(|edge| edge["kind"] == "LocalLoopAbstraction").collect();
    assert_eq!(cuts.len(), 4);
    assert!(cuts.iter().any(|edge| edge["borrowed"]["Deref"] == first
        && edge["to"]["reference"] == cursor && edge["to"]["label"]["loop_head"] == head["block"]));
    assert!(cuts.iter().any(|edge| edge["borrowed"]["Deref"] == first
        && edge["to"]["reference"] == chosen && edge["to"]["label"].is_null()));
    for source in [cursor, stationary] {
        assert!(cuts.iter().any(|edge| edge["borrowed"]["Field"]["local"] == source
            && edge["to"]["reference"] == chosen && edge["to"]["label"].is_null()));
    }
}

#[test]
fn owned_aggregate_loop_connects_only_regions_that_outlive_its_outputs() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/loop_roots_through_moves.rs"
    );
    let (core, _) = live_fixture(fixture, "independent_aggregate_regions");
    let head = core["blocks"].as_array().unwrap().iter().find(|block| {
        block["entry"]["edges"].as_array().unwrap().iter()
            .any(|edge| edge["kind"] == "LoopAbstraction")
    }).unwrap();
    let cuts = head["entry"]["edges"].as_array().unwrap();
    assert_eq!(cuts.len(), 6);
    for argument in [1, 2] {
        let targets: Vec<_> = cuts.iter().filter(|edge| edge["argument"] == argument)
            .map(|edge| {
                assert_eq!(edge["kind"], "LoopAbstraction");
                assert_eq!(edge["to"]["reference"], argument);
                edge["to"]["base"]["Field"].as_u64()
            }).collect();
        assert_eq!(targets, [None, Some(0), Some(1)]);
    }
    for incoming in head["incoming"].as_array().unwrap() {
        let steps = incoming["actions"].as_array().unwrap();
        let expansions: Vec<_> = steps.iter()
            .filter_map(|step| step["action"]["Expand"]["base"]["Local"].as_u64())
            .collect();
        assert_eq!(expansions, [1, 2]);
        assert!(steps[0]["action"].get("Expand").is_some());
        assert!(steps[1]["action"].get("Expand").is_some());
    }
}

#[test]
fn layered_reborrow_cut_preserves_the_fixed_loan_and_both_reference_levels() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/loop_roots_through_moves.rs"
    );
    let (core, _) = live_fixture(fixture, "layered_reference_chain");
    let local = |name| core["locals"].as_array().unwrap().iter()
        .find(|local| local["name"] == name).unwrap()["id"].clone();
    let (first, second, third) = (local("first"), local("second"), local("third"));
    let (root, middle, tail) = (local("root"), local("middle"), local("tail"));
    let head = core["blocks"].as_array().unwrap().iter().find(|block| {
        block["entry"]["edges"].as_array().unwrap().iter()
            .any(|edge| edge["kind"] == "LocalLoopAbstraction")
    }).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    let concrete: Vec<_> = edges.iter().filter(|edge| edge["kind"] == "Borrow").collect();
    assert_eq!(concrete.len(), 1);
    assert_eq!(concrete[0]["borrowed"]["Local"], first);
    assert_eq!(concrete[0]["assigned"]["reference"], root);
    assert_eq!(concrete[0]["assigned"]["label"]["loop_head"], head["block"]);
    let cuts: Vec<_> = edges.iter().filter(|edge| edge["kind"] == "LocalLoopAbstraction").collect();
    assert_eq!(cuts.len(), 6);
    for (source, target, labelled) in [
        (serde_json::json!({"Local":second}), &middle, true),
        (serde_json::json!({"Deref":root}), &middle, true),
        (serde_json::json!({"Local":second}), &tail, false),
        (serde_json::json!({"Local":third}), &tail, false),
        (serde_json::json!({"Deref":root}), &tail, false),
        (serde_json::json!({"Deref":middle}), &tail, false),
    ] {
        assert!(cuts.iter().any(|cut| cut["borrowed"] == source
            && cut["to"]["reference"] == *target
            && if labelled { cut["to"]["label"]["loop_head"] == head["block"] }
               else { cut["to"]["label"].is_null() }));
    }
}

#[test]
fn loop_bridges_expand_region_projections_before_dereferencing_the_selected_field() {
    let (core, _) = live_fixture(BORROWED_FIELDS, "shared_reference_field_in_loop");
    let header = core["blocks"].as_array().unwrap().iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    for incoming in header["incoming"].as_array().unwrap() {
        let actions = incoming["actions"].as_array().unwrap();
        let names: Vec<_> = actions.iter()
            .filter_map(|step| {
                let action = &step["action"];
                if !action["LabelProjection"].is_null() {
                    Some("LabelProjection")
                } else {
                    action["AddEdge"]["edge"]["kind"].as_str()
                }
            })
            .collect();
        assert_eq!(names, [
            "Deref",
            "ProjectionExpansion", "LabelProjection",
            "ProjectionExpansion", "LabelProjection",
            "BorrowExpansion",
            "ProjectionExpansion", "ProjectionExpansion",
            "Deref",
        ]);
        let derefs: Vec<_> = actions.iter().filter_map(|step| {
            let edge = &step["action"]["AddEdge"]["edge"];
            (edge["kind"] == "Deref").then_some(&edge["projection"])
        }).collect();
        assert_eq!(derefs[1]["base"]["Field"], 1);
        assert!(derefs[1]["label"].is_null());
        let expansions = actions.iter().filter_map(|step| {
            let edge = &step["action"]["AddEdge"]["edge"];
            (edge["kind"] == "ProjectionExpansion" && edge["from"]["base"] == "Deref")
                .then_some(&edge["to"])
        });
        assert!(expansions.into_iter().any(|target| *target == *derefs[1]));
    }
}

#[test]
fn call_borrowed_aggregate_verifies_the_loop_writeback_origin() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (core, _) = live_fixture(fixture, "iterator_keeps_source");
    let blocks = core["blocks"].as_array().unwrap();
    let head = blocks.iter().find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let cut = head["entry"]["edges"].as_array().unwrap().iter()
        .find(|edge| edge["kind"] == "LocalLoopAbstraction").unwrap();
    assert_eq!(cut["borrowed"]["Deref"], 1);
    assert_eq!(cut["head"], head["block"]);
    for incoming in head["incoming"].as_array().unwrap() {
        let actions = incoming["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0]["action"]["AddEdge"]["edge"], *cut);
    }
    let feedback = blocks.iter().filter(|block| {
        block["successors"].as_array().unwrap().contains(&head["block"])
    }).flat_map(|block| block["exit"]["edges"].as_array().unwrap());
    assert!(feedback.into_iter().any(|edge| {
        edge["kind"] == "BorrowFlow" && edge["operand"]["Future"] == "FromExpansion"
            && edge["to"] == cut["to"] && edge["from"]["base_label"].is_object()
    }));

    let temp = tempfile::tempdir().unwrap();
    let denied = run(
        fixture,
        "iterator_changes_source",
        temp.path(),
        &temp.path().join("case.llbc"),
    );
    let diagnostic = String::from_utf8_lossy(&denied.stderr);
    assert!(!denied.status.success());
    assert!(diagnostic.contains("loop-carried borrow requires a loop abstraction"), "{diagnostic}");
}

#[test]
fn loop_cut_connects_an_iterator_and_its_stored_item_to_the_slice() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (core, _) = live_fixture(fixture, "iterator_stores_item");
    let cuts: Vec<_> = core["blocks"].as_array().unwrap().iter().flat_map(|block| {
        block["entry"]["edges"].as_array().unwrap().iter()
            .filter(|edge| edge["kind"] == "LocalLoopAbstraction" && edge["head"] == block["block"])
    }).collect();
    let initial: Vec<_> = cuts.iter().copied()
        .filter(|edge| edge["borrowed"]["Local"].is_number()).collect();
    let slice: Vec<_> = cuts.iter().copied()
        .filter(|edge| edge["borrowed"]["Deref"].is_number()).collect();
    assert_eq!((initial.len(), slice.len()), (1, 2));
    assert_eq!(slice[0]["borrowed"], slice[1]["borrowed"]);
    assert_ne!(slice[0]["to"]["reference"], slice[1]["to"]["reference"]);
    assert!(slice.iter().any(|edge| edge["to"] == initial[0]["to"]));

    let temp = tempfile::tempdir().unwrap();
    let denied = run(fixture, "iterator_stores_item_or_unrelated_local",
        temp.path(), &temp.path().join("case.llbc"));
    let diagnostic = String::from_utf8_lossy(&denied.stderr);
    assert!(!denied.status.success());
    assert!(diagnostic.contains("loop-carried borrow requires a loop abstraction"), "{diagnostic}");
}

#[test]
fn mutable_loop_cursor_keeps_its_field_and_historical_value_separate() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (core, _) = live_fixture(fixture, "borrowed_value_at_end");
    let head = core["blocks"].as_array().unwrap().iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    let cut = edges.iter().find(|edge| edge["kind"] == "LocalLoopAbstraction").unwrap();
    let cursor = &cut["borrowed"]["Field"]["local"];
    assert_eq!(cut["head"], head["block"]);
    assert_eq!(cut["borrowed"]["Field"]["projection"], 0);
    let historical = edges.iter().find(|edge| {
        edge["kind"] == "Borrow" && edge["assigned"]["reference"] == *cursor
    }).unwrap();
    let current = edges.iter().find(|edge| {
        edge["kind"] == "Deref" && edge["reference"] == *cursor
    }).unwrap();
    assert_eq!(historical["assigned"]["base_label"]["before_join"], head["block"]);
    assert!(current["projection"]["base_label"].is_null());
    assert_eq!(historical["assigned"]["label"], current["projection"]["label"]);
    for incoming in head["incoming"].as_array().unwrap() {
        let actions = incoming["actions"].as_array().unwrap();
        assert!(actions.iter().any(|step| step["action"]["AddEdge"]["edge"] == *cut));
    }

    let temp = tempfile::tempdir().unwrap();
    let denied = run(
        fixture,
        "borrowed_different_field_at_end",
        temp.path(),
        &temp.path().join("case.llbc"),
    );
    let diagnostic = String::from_utf8_lossy(&denied.stderr);
    assert!(!denied.status.success());
    assert!(diagnostic.contains("loop-carried borrow requires a loop abstraction"), "{diagnostic}");
}

#[test]
fn shared_traversal_checks_backedge_provenance_without_creating_an_abstraction() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_roots_through_moves.rs");
    let (core, _) = live_fixture(fixture, "count_shared");
    let head = core["blocks"].as_array().unwrap().iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2).unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0]["kind"], "InitialBorrowFlow");
    assert_eq!(edges[1]["kind"], "BorrowFlow");
    assert_eq!(edges[1]["operand"], "Copy");
    assert_eq!(edges[0]["to"], edges[1]["from"]);
    for incoming in head["incoming"].as_array().unwrap() {
        assert!(incoming["actions"].as_array().unwrap().is_empty());
    }

    let temp = tempfile::tempdir().unwrap();
    let result = run(fixture, "count_with_another_root", temp.path(), &temp.path().join("case.llbc"));
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("loop-carried borrow requires a loop abstraction"));
}

#[test]
fn shared_slice_traversal_preserves_its_projected_caller_root() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/shared_slice_loop.rs"
    );
    let (core, _) = live_fixture(fixture, "same_field");
    let head = core["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["incoming"].as_array().unwrap().len() == 2)
        .unwrap();
    let edges = head["entry"]["edges"].as_array().unwrap();
    assert_eq!(
        edges
            .iter()
            .map(|edge| edge["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "InitialBorrowFlow",
            "ProjectionExpansion",
            "ProjectionExpansion",
            "BorrowFlow"
        ]
    );
    assert_eq!(edges[3]["operand"], "Copy");
    assert_eq!(edges[3]["from"]["base"], serde_json::json!({"Field": 0}));
    assert!(
        head["incoming"]
            .as_array()
            .unwrap()
            .iter()
            .all(|incoming| incoming["actions"].as_array().unwrap().is_empty())
    );
    assert!(
        core["points"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|point| point["phases"].as_array().unwrap())
            .flat_map(|phase| phase["actions"].as_array().unwrap())
            .any(|step| step["action"]["AddEdge"]["edge"]["kind"] == "CallAbstraction")
    );

    let temp = tempfile::tempdir().unwrap();
    let denied = run(
        fixture,
        "different_field",
        temp.path(),
        &temp.path().join("case.llbc"),
    );
    let diagnostic = String::from_utf8_lossy(&denied.stderr);
    assert!(!denied.status.success());
    assert!(
        diagnostic.contains("loop-carried borrow requires a loop abstraction"),
        "{diagnostic}"
    );
}

#[test]
fn capture_field_expansion_uses_the_region_on_the_operand() {
    use charon_lib::ast::MirPlaceStep;
    use ullbc_pcg::{Action, Edge, ProjectionBase, SolverSettings};

    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("capture.rs");
    std::fs::write(&src, "
        pub fn control() {}
        fn invoke(f: impl FnOnce() -> usize) -> usize { f() }
        pub fn read(n: &usize) -> usize { invoke(move || *n) }
    ").unwrap();
    let file = temp.path().join("out.ullbc");
    let run = run_with_options(src.to_str().unwrap(), "control", &temp.path().join("viewer"), &file, &["--ullbc"]);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let mut data = CrateData::deserialize_from_file(&file, SerializationFormat::Json).unwrap();
    let krate = &mut data.translated;
    let info = krate.borrowck.as_ref().unwrap().bodies.iter().find(|b| !b.mir_capture_uses.is_empty()).unwrap();
    let [read] = info.mir_capture_uses.as_slice() else { panic!("expected one executable capture use") };
    assert_eq!(read.path, [MirPlaceStep::Field(0)]);
    let local = info.mir_locals.iter().position(|&n| n == Some(read.mir_local)).unwrap();
    let decl = info.nested_type_regions.iter().find(|r| r.local.index() == local).unwrap().region;
    assert_eq!(read.operand_regions.len(), 1);
    let operand_region = read.operand_regions[0];
    assert_ne!(operand_region, decl);
    assert!(info.outlives.iter().any(|pair| pair.longer == operand_region && pair.shorter == operand_region));
    let at = info.points.iter().find(|p| p.mir_origin == Some(read.mir_origin)).unwrap().location;
    let function = info.function_id;
    let actions = |krate: &charon_lib::ast::TranslatedCrate| {
        let result = ullbc_pcg::analyze_function_with_settings(krate, &krate.fun_decls[function], SolverSettings::default()).unwrap();
        let point = result.analysis.at(at.into()).unwrap();
        let mut expansions = 0;
        let mut deref_regions = Vec::new();
        for step in &point.phases[0].actions {
            match &step.action {
                Action::AddEdge { edge: Edge::ProjectionExpansion { from, to }, .. }
                    if from.reference.index() == local && from.base == ProjectionBase::Local
                        && to.iter().any(|p| matches!(p.base, ProjectionBase::Field(_))) => expansions += 1,
                Action::AddEdge { edge: Edge::Deref { projection, .. }, .. }
                    if projection.reference.index() == local && matches!(projection.base, ProjectionBase::Field(_)) =>
                        deref_regions.push(projection.operand_region),
                _ => {}
            }
        }
        (expansions, deref_regions)
    };
    assert_eq!(actions(krate), (0, vec![Some(operand_region)]));
    // Change the compiler input, keeping the ULLBC layout and the slot fixed.
    // Equal regions require a projection edge; both inputs require dereference.
    let info = krate.borrowck.as_mut().unwrap().bodies.iter_mut().find(|b| b.function_id == function).unwrap();
    info.mir_capture_uses[0].operand_regions[0] = decl;
    info.outlives.retain(|pair| pair.longer != operand_region && pair.shorter != operand_region);
    assert_eq!(actions(krate), (1, vec![None]));
}

#[test]
fn closure_projects_captures_and_skips_inherited_lifetimes() {
    use ullbc_pcg::{Action, Edge, OperandKind};
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("capture.rs");
    std::fs::write(
        &source,
        r#"
        fn run<F: FnOnce()>(_: F) {}
        pub fn inherited<'a: 'a>(x: &'a i32) {
            let captured = || { std::hint::black_box(x); };
            run(captured);
        }
        pub struct Holder<'a> { value: &'a i32 }
        pub fn ordinary(x: &i32) -> Holder<'_> { Holder { value: x } }
        "#,
    )
    .unwrap();
    let archive = temp.path().join("out.ullbc");
    let result = run_with_options(
        source.to_str().unwrap(),
        "inherited",
        &temp.path().join("viewer"),
        &archive,
        &["--ullbc"],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr),
    );

    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(), Some(charon_lib::ast::PathElem::Ident(name, _)) if name == "inherited")
    }).unwrap();
    let Body::Unstructured(body) = &function.body else { panic!("expected ULLBC") };
    let capture = body.locals.locals.iter().find(|local| local.name.as_deref() == Some("captured")).unwrap().index;
    let facts = data.translated.borrowck.as_ref().unwrap().bodies.iter()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let slots: Vec<_> = facts.nested_type_regions.iter().filter(|slot| slot.local == capture).collect();
    let [outer, inner] = slots.as_slice() else { panic!("expected two captured regions") };
    assert_eq!((outer.region_argument, inner.region_argument), (1, 2));
    let expected = [outer.region, inner.region];
    let analysis = ullbc_pcg::analyze_function(&data.translated, function).unwrap();
    let adds_aggregate_edge = |step: &ullbc_pcg::AppliedAction| {
        matches!(step.action, Action::AddEdge {
            edge: Edge::BorrowFlow { operand: OperandKind::Aggregate { .. }, .. }, ..
        })
    };
    assert!(!analysis.analysis.points.iter().flat_map(|p| p.actions()).any(adds_aggregate_edge));
    let x = body.locals.locals.iter().find(|local| local.name.as_deref() == Some("x")).unwrap().index;
    assert!(analysis.analysis.points.iter().flat_map(|p| p.actions()).any(|step| {
        matches!(step.action, Action::AddEdge {
            edge: Edge::BorrowFlow { from, operand: OperandKind::BorrowOutlives { .. }, .. }, ..
        } if from.reference == x)
    }));
    let ordinary = data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(), Some(charon_lib::ast::PathElem::Ident(name, _)) if name == "ordinary")
    }).unwrap();
    let holder = ullbc_pcg::analyze_function(&data.translated, ordinary).unwrap();
    assert!(holder.analysis.points.iter().flat_map(|p| p.actions()).any(adds_aggregate_edge));
    assert_eq!(
        analysis.analysis.locals[capture.index()].type_regions.iter()
            .map(|binding| binding.compiler_region).collect::<Vec<_>>(),
        expected,
    );

    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let outer = facts.nested_type_regions.iter_mut()
        .find(|slot| slot.local == capture && slot.region_argument == 1).unwrap();
    outer.region_argument = 0;
    let error = ullbc_pcg::analyze_function(&data.translated, function).err().unwrap();
    assert!(error.to_string().contains("missing nested type-region binding"), "{error}");
}

#[test]
fn associated_value_regions_follow_trait_and_item_arguments() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/associated_call_outputs.rs");
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("case.ullbc");
    let run = run_with_options(fixture, "pass_gat", temp.path(), &archive, &["--ullbc"]);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(),
            Some(charon_lib::ast::PathElem::Ident(name, _)) if name == "pass_gat")
    }).unwrap();
    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let argument = charon_lib::ast::LocalId::from(1);
    let regions: Vec<_> = [(&[][..], 0), (&[1][..], 0), (&[][..], 1)]
        .into_iter().map(|(path, slot)| {
            facts.nested_type_regions.iter().find(|region| {
                region.local == argument && region.type_arguments == path && region.region_argument == slot
            }).unwrap().region
        }).collect();
    let analysis = ullbc_pcg::analyze_function(&data.translated, function).unwrap();
    let actual: Vec<_> = analysis.analysis.locals[argument.index()].type_regions.iter()
        .map(|binding| binding.compiler_region).collect();
    assert_eq!(actual, regions);

    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    facts.nested_type_regions.retain(|region| {
        region.local != argument || !region.type_arguments.is_empty() || region.region_argument != 1
    });
    let error = ullbc_pcg::analyze_function(&data.translated, function).err().unwrap();
    assert!(error.to_string().contains("missing nested type-region binding"), "{error}");
}

#[test]
fn associated_borrow_accepts_unit_metadata_with_the_compiler_sized_fact() {
    use charon_lib::ast::MirPointerMetadata;
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/associated_call_outputs.rs");
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("case.ullbc");
    let result = run_with_options(fixture, "borrow_iterator_item", temp.path(), &archive, &["--ullbc"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let find = |name: &str| data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(),
            Some(charon_lib::ast::PathElem::Ident(ident, _)) if ident == name)
    }).unwrap();
    let sized = find("borrow_iterator_item");
    let unsized_alias = find("reborrow_unsized_alias");
    let facts = &mut data.translated.borrowck.as_mut().unwrap().bodies;
    let marker = Some(MirPointerMetadata::SizedAssociatedBorrow);
    let unsized_facts = facts.iter().find(|facts| facts.function_id == unsized_alias.def_id).unwrap();
    assert!(unsized_facts.points.iter().all(|point| point.pointer_metadata != marker));
    let sized_facts = facts.iter_mut().find(|facts| facts.function_id == sized.def_id).unwrap();
    let mut removed = 0;
    for point in &mut sized_facts.points {
        if point.pointer_metadata == marker {
            assert!(point.mir_origin.is_some());
            point.pointer_metadata = None;
            removed += 1;
        }
    }
    assert!(removed > 0);
    let error = ullbc_pcg::analyze_function(&data.translated, sized).err().unwrap();
    assert!(error.to_string().contains("borrow metadata does not match the source pointer"), "{error}");
}

#[test]
fn function_item_lifetime_is_elided_only_when_no_call_edge_uses_it() {
    use charon_lib::ast::BorrowckCallOutlives;
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/associated_call_outputs.rs");
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("case.ullbc");
    let result = run_with_options(fixture, "wrap_alias_by_map", temp.path(), &archive, &["--ullbc"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(),
            Some(charon_lib::ast::PathElem::Ident(name, _)) if name == "wrap_alias_by_map")
    }).unwrap();
    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let call = facts.call_signatures.iter_mut()
        .find(|call| call.inputs.get(1).is_some_and(|slots| !slots.is_empty())).unwrap();
    assert!(!call.output.is_empty());
    assert!(!call.outlives.iter().any(|edge| edge.from_arg == 1 && edge.to_arg.is_none()));
    call.outlives.push(BorrowckCallOutlives {
        from_arg: 1, from_slot: 0, to_arg: None, to_slot: 0,
    });
    let error = ullbc_pcg::analyze_function(&data.translated, function).err().unwrap();
    assert!(error.to_string().contains("call edge uses a function item lifetime projection"), "{error}");
}

#[test]
fn aggregate_uses_the_compiler_equivalence_of_a_nested_static_region() {
    use charon_lib::ast::{NLL_STATIC_REGION_VID, PathElem};

    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("static_field.rs");
    std::fs::write(&fixture, r#"
        use std::cell::RefCell;
        pub struct Holder<'a> { cursor: &'a str, entries: RefCell<Vec<&'static str>> }
        pub fn new(cursor: &str) -> Holder<'_> {
            Holder { cursor, entries: RefCell::new(Vec::new()) }
        }
    "#).unwrap();
    let archive = temp.path().join("case.ullbc");
    let result = run_with_options(fixture.to_str().unwrap(), "new", temp.path(), &archive, &["--ullbc"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(), Some(PathElem::Ident(name, _)) if name == "new")
    }).unwrap();
    assert!(ullbc_pcg::analyze_function(&data.translated, function).is_ok());

    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let static_vid = NLL_STATIC_REGION_VID;
    let has_relation = |longer, shorter| facts.outlives.iter().any(|r| r.longer == longer && r.shorter == shorter);
    assert!(facts.nested_type_regions.iter().any(|region| region.region != static_vid
        && has_relation(region.region, static_vid) && has_relation(static_vid, region.region)));
    facts.outlives.retain(|r| r.longer != static_vid && r.shorter != static_vid);
    let error = ullbc_pcg::analyze_function(&data.translated, function).err().unwrap();
    assert!(error.to_string().contains("operand constant/type/operation"), "{error}");
}

#[test]
fn overwrite_of_a_borrowed_field_leaves_its_retired_loan_on_the_old_value() {
    let temp = tempfile::tempdir().unwrap();
    let fixture = temp.path().join("overwrite.rs");
    std::fs::write(&fixture, r#"
        pub struct Buffer<'a> { data: &'a mut [u8], len: usize }

        pub fn split_overwrite<'a>(buffer: &mut Buffer<'a>, at: usize) -> &'a mut [u8] {
            let backing: &'a mut [u8] = core::mem::take(&mut buffer.data);
            let (left, right) = backing.split_at_mut(at);
            buffer.len = left.len();
            buffer.data = left;
            right
        }
    "#).unwrap();
    let archive = temp.path().join("case.ullbc");
    let result = run_with_options(fixture.to_str().unwrap(), "split_overwrite", temp.path(), &archive, &["--ullbc"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let graph: Value = serde_json::from_slice(&std::fs::read(temp.path().join("pcg.json")).unwrap()).unwrap();
    let point = graph["points"].as_array().unwrap().iter().find(|point| {
        !point["phases"][2]["borrowck_queries"].as_array().unwrap().is_empty()
    }).unwrap();
    let pre = &point["phases"][2];
    let [query] = pre["borrowck_queries"].as_array().unwrap().as_slice() else { panic!("expected one loan query") };
    assert_eq!(query["LoanInScope"]["result"], false);
    let [retire, unlabel] = pre["actions"].as_array().unwrap().as_slice() else { panic!("expected overwrite actions") };
    let destination = &retire["action"]["LabelPlaceForWrite"]["place"];
    assert_eq!(destination, &unlabel["action"]["ClearExpansionSourceLabels"]["place"]);
    assert!(pre["after"]["capabilities"].as_array().unwrap().iter().all(|cap| &cap["place"] != destination));
    assert!(pre["after"]["edges"].as_array().unwrap().iter().any(|edge|
        &edge["borrowed"] == destination && edge["kind"] == "Borrow"
            && edge["borrowed_at"] == retire["action"]["LabelPlaceForWrite"]["snapshot"]));
    let post = &point["phases"][3];
    assert!(post["after"]["capabilities"].as_array().unwrap().iter().any(|cap|
        &cap["place"] == destination && cap["capability"] == "Exclusive"));
    let [flow] = post["actions"].as_array().unwrap().as_slice() else { panic!("expected one write snapshot") };
    let cap = &flow["before_action"][0]["SetCapability"];
    assert_eq!(&cap["place"], destination);
    assert!(cap["from"].is_null());
    assert_eq!(cap["to"], "Exclusive");
    assert_eq!(flow["action"]["AddEdge"]["edge"]["kind"], "BorrowFlow");

    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let id = ullbc_pcg::select_function(&data.translated, Some("split_overwrite")).unwrap().def_id;
    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == id).unwrap();
    let location = &point["location"];
    let borrowck_point = facts.points.iter_mut().find(|point|
        location["block"] == point.location.block.index()
            && location["statement_index"] == point.location.statement_index).unwrap();
    let loan = query["LoanInScope"]["loan"].as_u64().unwrap() as usize;
    borrowck_point.before.push(loan);
    borrowck_point.before.sort_unstable();
    let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).err().unwrap();
    assert!(error.to_string().contains("PreMain: CapabilityUnavailable: cannot obtain W"), "{error}");
}

#[test]
fn aggregate_borrow_reclaims_the_owner_while_the_call_edge_is_still_present() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/aggregate_borrow.rs");
    let (_, view) = live_fixture(fixture, "mut_holder");
    let points = view["points"].as_array().unwrap();
    let recovery = points.iter().find(|p|
        p["phases"][0]["actions"].as_array().unwrap().iter().any(|a| {
            let cap = &a["action"]["SetCapability"];
            cap["place"]["Local"] == 1 && cap["to"] == "Exclusive" && cap["from"].is_null()
        })).unwrap();
    assert!(recovery["loans_before"].as_array().unwrap().is_empty());
    let phase = &recovery["phases"][0];
    let edges = phase["after"]["edges"].as_array().unwrap();
    assert!(edges.iter().any(|e| e["kind"] == "CallAbstraction"));
    assert!(edges.iter().all(|e| !(e["to"]["reference"] == 1 && e["to"]["label"] == "Future")));
    let clear = &recovery["phases"][2]["actions"];
    assert!(clear.as_array().unwrap().iter().any(|a| a["action"]["ClearExpansionSourceLabels"]["place"]["Local"] == 3));
}

#[test]
fn raw_promoted_read_uses_the_compiler_constant_projection() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("promoted.rs");
    let archive = temp.path().join("out.ullbc");
    let viewer = temp.path().join("viewer");
    std::fs::write(&source, "pub fn read() -> i32 { let p = &7; *p }").unwrap();
    let status = run_with_options(
        source.to_str().unwrap(),
        "read",
        &viewer,
        &archive,
        &["--ullbc", "--raw-consts"],
    );
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));

    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = data.translated.fun_decls.iter().find(|decl| {
        matches!(decl.item_meta.name.name.last(), Some(charon_lib::ast::PathElem::Ident(name, _)) if name == "read")
    }).unwrap();
    let facts = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let [source] = facts.promoted_constants.as_mut_slice() else { panic!("expected one constant") };
    let core: Value = serde_json::from_slice(&std::fs::read(viewer.join("pcg.json")).unwrap()).unwrap();
    let points = core["points"].as_array().unwrap();
    let edge_actions = points.iter().flat_map(|point| point["phases"].as_array().unwrap())
        .flat_map(|phase| phase["actions"].as_array().unwrap().iter().map(move |action| (phase, action)));
    let flows: Vec<_> = edge_actions.filter(|(_, step)| step["action"]["AddEdge"]["edge"]["kind"] == "ConstantFlow").collect();
    let [(phase, flow)] = flows.as_slice() else { panic!("expected one constant-flow action") };
    assert_eq!(phase["phase"], "post_main");
    let from = &flow["action"]["AddEdge"]["edge"]["from"];
    assert_eq!(from["global"], source.global.index());
    assert_eq!(from["compiler_region"], source.regions[0]);
    assert!(points.iter().flat_map(|point| point["phases"].as_array().unwrap())
        .flat_map(|phase| phase["actions"].as_array().unwrap()).any(|step| {
            let require = &step["action"]["Require"];
            require["capability"] == "Read" && require["place"].get("Deref").is_some()
        }));

    source.promoted += 1;
    let error = ullbc_pcg::analyze_function(&data.translated, function).err().unwrap();
    assert!(error.to_string().contains("identity or type differs"), "{error}");
}

#[test]
fn named_value_constants_and_const_parameters_have_no_local_operand_place() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/named_const_operands.rs");
    let (core, viewer) = live_fixture(fixture, "generic_named");
    assert!(core["loans"].as_array().unwrap().is_empty());
    let points = viewer["points"].as_array().unwrap();
    let named = points.iter().find(|p| {
        p["statement"].as_str().unwrap().starts_with("holder = copy VALUES")
    }).unwrap();
    let operands = named["phases"].as_array().unwrap().iter()
        .find(|phase| phase["phase"] == "pre_operands").unwrap();
    assert!(operands["actions"].as_array().unwrap().iter().all(|step| {
        step["action"]["Require"].is_null() && step["action"]["AddEdge"].is_null()
    }));
    assert!(points.iter().any(|p| {
        p["statement"].as_str().unwrap().contains("< const @ConstGenericBound")
    }));
    assert!(points.iter().any(|p| p["statement"] == "(*input) = copy LIMIT"));

    let temp = tempfile::tempdir().unwrap();
    let result = run(fixture, "reference_const", temp.path(), &temp.path().join("case.llbc"));
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(diagnostic.contains("index, raw-pointer or global projection"), "{diagnostic}");
}

#[test]
fn static_read_uses_the_compiler_constant_projection_without_creating_a_loan() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/named_const_operands.rs");
    for options in [&["--ullbc"][..], &["--ullbc", "--raw-consts"][..]] {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("static.ullbc");
        let viewer = temp.path().join("viewer");
        let output = run_with_options(fixture, "static_read", &viewer, &archive, options);
        assert!(output.status.success(), "{options:?}: {}", String::from_utf8_lossy(&output.stderr));
        let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
        let function = ullbc_pcg::select_function(&data.translated, Some("static_read")).unwrap().def_id;
        let body = data.translated.borrowck.as_mut().unwrap().bodies.iter_mut()
            .find(|facts| facts.function_id == function).unwrap();
        let [constant] = body.static_constants.as_mut_slice() else {
            panic!("expected a single compiler static constant")
        };
        let location = body.points.iter().find(|point| point.mir_origin == Some(constant.mir_origin))
            .expect("the original assignment must keep its source point").location;
        assert!(body.loans.iter().all(|loan| loan.reserve != location));

        let graph: Value = serde_json::from_slice(&std::fs::read(viewer.join("pcg.json")).unwrap()).unwrap();
        let additions = graph["points"].as_array().unwrap().iter()
            .flat_map(|point| point["phases"].as_array().unwrap())
            .flat_map(|phase| phase["actions"].as_array().unwrap().iter().map(move |action| (phase, action)));
        let flows: Vec<_> = additions.filter_map(|(phase, action)| {
            let edge = &action["action"]["AddEdge"]["edge"];
            (edge["kind"] == "ConstantFlow").then_some((phase, &edge["from"]))
        }).collect();
        let [(phase, source)] = flows.as_slice() else { panic!("expected one constant-flow action") };
        assert_eq!(phase["phase"], "post_main");
        assert_eq!(source["global"], constant.global.index());
        assert_eq!(source["compiler_region"], constant.regions[0]);
        assert!(source.get("promoted").is_none());

        constant.global = charon_lib::ast::GlobalDeclId::new(constant.global.index() + 1);
        let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[function]).err().unwrap();
        assert!(error.to_string().contains("static MIR constant identity or type differs"), "{error}");
    }
}

#[test]
fn shared_thread_local_reference_initializes_its_slot_without_creating_a_loan() {
    use charon_lib::ast::{GlobalKind, PlaceKind, Rvalue};
    use charon_lib::ullbc_ast::StatementKind;
    use ullbc_pcg::{Capability, EvalStmtPhase, Location, Place};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("case.rs");
    std::fs::write(&source, "#![feature(thread_local)]\n\
        use std::cell::Cell;\n\
        #[thread_local] static CELL: Cell<u32> = const { Cell::new(7) };\n\
        pub fn read() -> u32 { CELL.get() }").unwrap();
    let archive = temp.path().join("case.ullbc");
    let viewer = temp.path().join("viewer");
    let output = run_with_options(source.to_str().unwrap(), "read", &viewer, &archive, &["--ullbc"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = ullbc_pcg::select_function(&data.translated, Some("read")).unwrap();
    let Body::Unstructured(body) = &function.body else { panic!("expected ULLBC") };
    let (location, local, global) = body.body.iter_enumerated().find_map(|(block, data)| {
        data.statements.iter().enumerate().find_map(|(statement_index, stmt)| {
            let StatementKind::Assign(dst, Rvalue::Ref { place, .. }) = &stmt.kind else { return None };
            let (PlaceKind::Local(local), PlaceKind::Global(global)) = (&dst.kind, &place.kind) else { return None };
            Some((Location { block, statement_index }, *local, global.id))
        })
    }).expect("a reference to a thread-local global");
    assert_eq!(data.translated.global_decls[global].global_kind, GlobalKind::ThreadLocal);
    let solved = ullbc_pcg::analyze_function(&data.translated, function).unwrap();
    let point = solved.analysis.points.iter().find(|point| point.location == location).unwrap();
    assert!(!solved.analysis.loans.iter().any(|loan| loan.reserve == location));
    let phase = point.phase(EvalStmtPhase::PostMain);
    assert_eq!(phase.before.edges, phase.after.edges);
    assert_eq!(phase.before.capability(Place::Local(local)), Some(Capability::Write));
    assert_eq!(phase.after.capability(Place::Local(local)), Some(Capability::Exclusive));

    let id = function.def_id;
    data.translated.global_decls[global].global_kind = GlobalKind::Static;
    let error = ullbc_pcg::analyze_function(&data.translated, &data.translated.fun_decls[id]).err().unwrap();
    assert!(error.to_string().contains("global projection"), "{error}");
}

#[test]
fn normal_translation_preserves_the_promoted_constant_and_its_initializer() {
    use charon_lib::ast::{Operand, PlaceKind, Rvalue};
    use charon_lib::ullbc_ast::StatementKind;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("case.rs");
    std::fs::write(&source, "pub fn read() -> i32 { let p = &7; *p }").unwrap();
    let archive = temp.path().join("case.ullbc");
    let viewer = temp.path().join("ullbc-viewer");
    let status = run_with_options(source.to_str().unwrap(), "read", &viewer, &archive, &["--ullbc"]);
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = ullbc_pcg::select_function(&data.translated, Some("read")).unwrap();
    let facts = data.translated.borrowck.as_ref().unwrap().bodies.iter()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let [promotion] = facts.promoted_constants.as_slice() else { panic!("expected one promotion") };
    let point = facts.points.iter().find(|point| point.mir_origin == Some(promotion.mir_origin)).unwrap();
    let Body::Unstructured(body) = &function.body else { panic!("expected ULLBC") };
    let statement = &body.body[point.location.block].statements[point.location.statement_index];
    let StatementKind::Assign(_, Rvalue::Use(Operand::Copy(operand), _)) = &statement.kind
        else { panic!("expected a copy from the promoted global") };
    assert!(matches!(&operand.kind, PlaceKind::Global(global) if global.id == promotion.global));
    let core: Value = serde_json::from_slice(&std::fs::read(viewer.join("pcg.json")).unwrap()).unwrap();
    let constant = core["points"].as_array().unwrap().iter().flat_map(|p| p["phases"][3]["actions"].as_array().unwrap())
        .map(|step| &step["action"]["AddEdge"]["edge"])
        .find(|edge| edge["kind"] == "ConstantFlow").unwrap();
    assert_eq!(constant["from"]["global"], promotion.global.index());
    assert_eq!(constant["from"]["compiler_region"], promotion.regions[0]);

    let archive = temp.path().join("case.llbc");
    let status = run(source.to_str().unwrap(), "read", &temp.path().join("llbc-viewer"), &archive);
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let global = &data.translated.global_decls[promotion.global];
    let initializer = &data.translated.fun_decls[global.init_fun_id().unwrap()];
    assert!(matches!(initializer.body, Body::Structured(_)));
}

#[test]
fn generic_empty_mutable_promotion_retains_its_compiler_region() {
    use charon_lib::ast::{Operand, PlaceKind, Rvalue, TyKind};
    use charon_lib::ullbc_ast::StatementKind;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("empty.rs");
    std::fs::write(&source, r#"
        pub struct Wrap<'a, T>(&'a mut [T]);
        pub fn empty<'a, T>() -> Wrap<'a, T> { Wrap(&mut []) }
    "#).unwrap();
    let archive = temp.path().join("case.ullbc");
    let viewer = temp.path().join("viewer");
    let result = run_with_options(source.to_str().unwrap(), "empty", &viewer, &archive, &["--ullbc"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let data = CrateData::deserialize_from_file(&archive, SerializationFormat::Json).unwrap();
    let function = ullbc_pcg::select_function(&data.translated, Some("empty")).unwrap();
    let facts = data.translated.borrowck.as_ref().unwrap().bodies.iter()
        .find(|facts| facts.function_id == function.def_id).unwrap();
    let [promotion] = facts.promoted_constants.as_slice() else { panic!("expected one promotion") };
    let point = facts.points.iter().find(|point| point.mir_origin == Some(promotion.mir_origin)).unwrap();
    assert!(!point.synthetic && point.before == point.after);
    let Body::Unstructured(body) = &function.body else { panic!("expected ULLBC") };
    let stmt = &body.body[point.location.block].statements[point.location.statement_index];
    let StatementKind::Assign(_, Rvalue::Use(Operand::Copy(value), _)) = &stmt.kind
        else { panic!("expected a copy from the promoted global") };
    assert!(matches!(&value.kind, PlaceKind::Global(global)
        if global.id == promotion.global && !global.generics.types.is_empty()));
    assert!(matches!(value.ty.kind(), TyKind::Ref(_, array, charon_lib::ast::RefKind::Mut)
        if array.is_empty_array()));
    let core: Value = serde_json::from_slice(&std::fs::read(viewer.join("pcg.json")).unwrap()).unwrap();
    let flows = core["points"].as_array().unwrap().iter().flat_map(|p| p["phases"][3]["actions"].as_array().unwrap())
        .map(|step| &step["action"]["AddEdge"]["edge"])
        .filter(|edge| edge["kind"] == "ConstantFlow").collect::<Vec<_>>();
    let [flow] = flows.as_slice() else { panic!("expected a constant-region flow") };
    assert_eq!(flow["from"]["global"], promotion.global.index());
    assert_eq!(flow["from"]["compiler_region"], promotion.regions[0]);
}

#[test]
fn byte_strings_keep_their_storage_and_the_formatting_call_keeps_its_region_slots() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/string_literals.rs");
    let (literal, _) = live_fixture(fixture, "read_byte_string");
    assert_eq!(literal["byte_strings"], serde_json::json!([[192, 1, 10]]));
    assert!(literal["strings"].is_null());
    let added: Vec<_> = literal["points"].as_array().unwrap().iter()
        .flat_map(|p| p["phases"][3]["actions"].as_array().unwrap())
        .map(|step| &step["action"]["AddEdge"]["edge"])
        .filter(|edge| edge["kind"] == "StringFlow").collect();
    let [edge] = added.as_slice() else { panic!("expected one byte string flow") };
    assert_eq!(edge["from"]["literal"], 0);
    assert_eq!(edge["from"]["bytes"], true);

    let (formatting, _) = live_fixture(fixture, "fmt");
    assert!(formatting["points"].as_array().unwrap().iter().any(|p| {
        p["phases"][3]["actions"].as_array().unwrap().iter().any(|step| {
            let edge = &step["action"]["AddEdge"]["edge"];
            edge["kind"] == "CallAbstraction"
                && edge["from"].as_array().is_some_and(|sources| sources.len() == 2)
                && edge["to"]["region"].is_number()
        })
    }));
}

#[test]
fn string_literal_flows_keep_the_mir_region_and_couple_with_local_call_inputs() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/string_literals.rs");
    let (assign, _) = live_fixture(fixture, "copy_literal");
    let edge = assign["points"].as_array().unwrap().iter().find_map(|point| {
        point["phases"][3]["actions"].as_array().unwrap().iter().find_map(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            (edge["kind"] == "StringFlow").then_some(edge)
        })
    }).unwrap();
    let literal = edge["from"]["literal"].as_u64().unwrap() as usize;
    assert_eq!(assign["strings"][literal], "λ\n\0");
    let from = &edge["from"]["compiler_region"];
    let to = assign["reference_regions"].as_array().unwrap().iter().find(|region|
        region["local"] == edge["to"]["reference"]).unwrap();
    assert!(assign["outlives"].as_array().unwrap().iter().any(|relation|
        relation["longer"] == *from && relation["shorter"] == to["region"]));

    let (mixed, _) = live_fixture(fixture, "mixed");
    let call = mixed["points"].as_array().unwrap().iter().find_map(|point| {
        point["phases"][3]["actions"].as_array().unwrap().iter().find_map(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            (edge["kind"] == "CallAbstraction").then_some(edge)
        })
    }).unwrap();
    let sources = call["from"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert!(sources.iter().any(|projection| projection["reference"].is_number()));
    assert!(sources.iter().all(|projection| projection["reference"].is_number()));

    // The formatting macro passes a literal directly to Arguments::from_str.
    let (direct, _) = live_fixture(fixture, "direct_literal");
    assert!(direct["points"].as_array().unwrap().iter().any(|point|
        point["phases"][3]["actions"].as_array().unwrap().iter().any(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            edge["kind"] == "CallAbstraction" && edge["from"].as_array().unwrap().iter().any(|source|
                source["literal"].is_number() && source["label"]["phase"] == "post_main")
        })));
}

#[test]
fn projected_array_initialization_transfers_the_moved_reference() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/boxed_region_values.rs");
    let (core, _) = live_fixture(fixture, "construct_vector");
    let aggregate_writes: Vec<_> = core["points"].as_array().unwrap().iter().flat_map(|point| {
        point["phases"][3]["actions"].as_array().unwrap().iter().filter_map(move |action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            edge["operand"].get("Aggregate").map(|slot| (point, edge, slot))
        })
    }).collect();
    let [(point, edge, slot)] = aggregate_writes.as_slice() else {
        panic!("expected exactly one aggregate reference flow, got {aggregate_writes:?}");
    };
    assert_eq!(slot["field_idx"], 0);
    assert_eq!(slot["target_rp_index"], 0);
    assert_eq!(edge["from"]["base_label"]["location"], point["location"]);
    assert_eq!(edge["from"]["base_label"]["phase"], "post_operands");
    assert_eq!(edge["to"]["base_label"], Value::Null);
    let local = edge["to"]["reference"].as_u64().unwrap() as usize;
    let projection = edge["to"]["base"]["Field"].as_u64().unwrap() as usize;
    let fields = &core["locals"][local]["fields"];
    assert!(fields[projection]["type_regions"].as_array().is_some_and(|regions|
        regions.iter().any(|region| *region == edge["to"]["region"])));
}

#[test]
fn boxed_values_keep_distinct_regions_when_moved_out() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/boxed_region_values.rs");
    for function in ["move_box", "consume"] {
        let (core, _) = live_fixture(fixture, function);
        let flow: Vec<_> = core["points"].as_array().unwrap().iter().flat_map(|point| {
            point["phases"][3]["actions"].as_array().unwrap().iter()
        }).filter_map(|action| {
            let edge = &action["action"]["AddEdge"]["edge"];
            if edge["operand"] != "Move" {
                return None;
            }
            let local = edge["from"]["reference"].as_u64()? as usize;
            let projection = edge["from"]["base"]["Field"].as_u64()? as usize;
            let declared = &core["locals"][local]["fields"][projection];
            declared.get("box_deref").is_some().then_some(edge)
        }).collect();
        let move_snapshots: Vec<_> = core["points"].as_array().unwrap().iter().flat_map(|point| {
            point["phases"][1]["actions"].as_array().unwrap().iter()
        }).filter(|action| {
            let place = &action["action"]["MoveProjectedValue"]["place"];
            let Some(local) = place["Field"]["local"].as_u64() else { return false; };
            let projection = place["Field"]["projection"].as_u64().unwrap() as usize;
            core["locals"][local as usize]["fields"][projection].get("box_deref").is_some()
        }).collect();
        assert_eq!(move_snapshots.len(), 1, "{function}");
        let snapshot = move_snapshots[0];
        let moved = &snapshot["action"]["MoveProjectedValue"]["place"];
        assert!(snapshot["after"]["capabilities"].as_array().unwrap().iter().any(|capability|
            capability["place"] == *moved && capability["capability"] == "Write"));
        assert_eq!(flow.len(), 2, "{function}");
        assert_ne!(flow[0]["from"]["region"], flow[1]["from"]["region"]);
        assert_ne!(flow[0]["to"]["region"], flow[1]["to"]["region"]);
        assert!(flow.iter().all(|edge| edge["from"]["base_label"]["phase"] == "post_operands"));
    }
}

#[test]
fn loop_cut_reconnects_each_sibling_only_to_its_sources_on_either_branch() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_sibling_paths.rs");
    let (core, _) = live_fixture(fixture, "advance");
    let blocks = core["blocks"].as_array().unwrap();
    let head = blocks.iter().find(|block| {
        block["entry"]["edges"].as_array().unwrap().iter().any(|edge| edge["kind"] == "LoopAbstraction")
    }).expect("the preheader supplies both aggregate arguments");
    let cuts = head["entry"]["edges"].as_array().unwrap();
    for field in 0..2 {
        let edges: Vec<_> = cuts.iter().filter(|edge| {
            edge["kind"] == "LoopAbstraction" && edge["to"]["reference"] == 1
                && edge["to"]["base"]["Field"] == field
        }).collect();
        assert_eq!(edges.len(), 2);
        for argument in 1..=2 {
            let region = &core["locals"][argument]["type_regions"][field]["body_region"];
            assert_ne!(region, &core["locals"][argument]["type_regions"][1 - field]["body_region"]);
            assert!(edges.iter().any(|edge| edge["argument"] == argument && &edge["source_region"] == region));
        }
        let target = &core["locals"][1]["type_regions"][field]["body_region"];
        assert!(edges.iter().all(|edge| &edge["to"]["region"] == target));
    }
}

#[test]
fn folded_loop_header_runs_after_join_before_the_first_retained_operation() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_sibling_paths.rs");
    let (core, _) = live_fixture(fixture, "advance");
    let headers: Vec<_> = core["points"].as_array().unwrap().iter()
        .filter(|point| !point["folded_loop_header"].is_null()).collect();
    assert_eq!(headers.len(), 1);
    let point = headers[0];
    let header = &point["folded_loop_header"];
    assert_eq!(point["location"]["statement_index"], 0);
    let entry = core["blocks"].as_array().unwrap().iter()
        .find(|block| block["block"] == point["location"]["block"]).unwrap();
    let phases = header["phases"].as_array().unwrap();
    assert_eq!(phases.len(), 4);
    assert_eq!(phases[0]["before"], entry["entry"]);
    assert_eq!(phases[3]["after"], point["initial"]);
    assert!(phases.iter().any(|phase| !phase["actions"].as_array().unwrap().is_empty()));
}

#[test]
fn folded_loop_header_must_name_its_real_successor_and_only_run_once() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/loop_sibling_paths.rs");
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("out.ullbc");
    let status = run_with_options(fixture, "advance", &tmp.path().join("view"), &file, &["--ullbc"]);
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
    let data = CrateData::deserialize_from_file(&file, SerializationFormat::Json).unwrap();
    let original = &data.translated;
    let id = ullbc_pcg::select_function(original, Some("advance")).unwrap().def_id;
    assert!(ullbc_pcg::analyze_function(original, &original.fun_decls[id]).is_ok());
    for duplicate in [false, true] {
        let mut krate = original.clone();
        let facts = krate.borrowck.as_mut().unwrap().bodies.iter_mut().find(|f| f.function_id == id).unwrap();
        let header = facts.empty_false_unwinds.iter_mut().find(|h| h.folded_into.is_some()).unwrap();
        if duplicate {
            let extra = header.clone();
            facts.empty_false_unwinds.push(extra);
        } else {
            header.real_target = header.mir_block;
        }
        let err = ullbc_pcg::analyze_function(&krate, &krate.fun_decls[id]).err().unwrap();
        assert!(err.to_string().contains("invalid folded MIR loop header"), "{err}");
    }
}
