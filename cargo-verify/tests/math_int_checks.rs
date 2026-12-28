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
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/end-to-end/math-int/Cargo.lock"),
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
fn rejects_math_int_in_function_signature() {
    let (ok, output) = run_cargo_verify_on_snippet(
        "math_int_in_sig",
        r#"
use trust2_contract::prelude::*;

pub fn bad_sig(x: Int) -> Int {
    x
}
"#,
    );
    assert!(!ok, "expected rejection, got:\n{output}");
    assert!(
        output.contains("`trust2_contract::Int` is only allowed in specifications"),
        "unexpected error:\n{output}"
    );
}

#[test]
fn rejects_math_int_in_executable_body() {
    let (ok, output) = run_cargo_verify_on_snippet(
        "math_int_in_body",
        r#"
use trust2_contract::prelude::*;

pub fn bad_body(x: i32) -> i32 {
    let _ = Int::from(x) + Int::new(1);
    x
}
"#,
    );
    assert!(!ok, "expected rejection, got:\n{output}");
    assert!(
        output.contains("`trust2_contract::Int` is only allowed in specifications"),
        "unexpected error:\n{output}"
    );
}
