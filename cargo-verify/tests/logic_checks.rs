use std::{fs, path::Path, process::Command};

fn run_cargo_verify_on_snippet(crate_name: &str, source: &str) -> (bool, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let contract_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("trust2-contract");
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\n\n[package]\nname = \"{crate_name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntrust2-contract = {{ version = \"0.1.0\", path = {:?} }}\n",
            contract_path
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/end-to-end/logic/Cargo.lock"),
        root.join("Cargo.lock"),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verify"))
        .current_dir(root)
        .arg("verify")
        .args(["--why3find-config-arg", "--no-autoload"])
        .output()
        .unwrap();
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.success(), combined)
}

#[test]
fn rejects_non_logic_calls_inside_logic_functions() {
    let (ok, output) = run_cargo_verify_on_snippet(
        "logic_calls_exec",
        r#"
use trust2_contract::prelude::*;

pub fn helper(x: i32) -> i32 {
    x
}

#[logic]
pub fn bad_logic(x: i32) -> i32 {
    helper(x)
}
"#,
    );
    assert!(!ok, "expected rejection, got:\n{output}");
    assert!(
        output.contains("may only call defined `#[logic]` functions"),
        "unexpected error:\n{output}"
    );
}

#[test]
fn rejects_mutually_recursive_logic_functions() {
    let (ok, output) = run_cargo_verify_on_snippet(
        "logic_mutual_rec",
        r#"
use trust2_contract::prelude::*;

#[logic]
pub fn ping(x: i32) -> i32 {
    if x > 0 { pong(x - 1) } else { 0 }
}

#[logic]
pub fn pong(x: i32) -> i32 {
    if x > 0 { ping(x - 1) } else { 1 }
}
"#,
    );
    assert!(!ok, "expected rejection, got:\n{output}");
    assert!(
        output.contains("`#[logic]` is not supported in a recursive function group"),
        "unexpected error:\n{output}"
    );
}

#[test]
fn rejects_uninterpreted_calls_in_executable_code() {
    let (ok, output) = run_cargo_verify_on_snippet(
        "uninterpreted_in_exec",
        r#"
use trust2_contract::prelude::*;

uninterpreted! {
    pub fn digest(x: i32) -> i32;
}

pub fn bad_exec(x: i32) -> i32 {
    digest(x)
}
"#,
    );
    assert!(!ok, "expected rejection, got:\n{output}");
    assert!(
        output.contains("may only be called in specifications"),
        "unexpected error:\n{output}"
    );
}
