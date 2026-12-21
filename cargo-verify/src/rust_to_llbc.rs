use charon_lib::{
    ast::TranslatedCrate,
    trace::{MirTrace, UllbcTrace},
};
use proc_macro_crate::FoundCrate;
use utils::cargo;

use anyhow::{Result, bail};

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs, iter,
    path::Path,
};

/// Collected MIR and ULLBC pipeline traces emitted alongside Charon's `.llbc` output.
#[derive(Default)]
pub struct CharonTraces {
    /// Per-crate `spec_mir` extraction and erasure traces (`<crate>.mir.json`).
    pub mir: HashMap<String, MirTrace>,
    /// Per-crate initial and final ULLBC milestone snapshots (`<crate>.ullbc_trace.json`).
    pub ullbc: HashMap<String, UllbcTrace>,
}

/// Reads all `.mir.json` and `.ullbc_trace.json` files produced in `trace_dir`.
///
/// Useful even when `translate_crates_with_trace` fails during `mir_borrowck` or legality checking,
/// since `spec_mir` flushes `.mir.json` prior to aborting.
pub fn load_traces_from_dir(trace_dir: &Path) -> Result<CharonTraces> {
    let mut traces = CharonTraces::default();
    if !trace_dir.is_dir() {
        return Ok(traces);
    }
    for dir_entry in fs::read_dir(trace_dir)? {
        let dir_entry = dir_entry?;
        if !dir_entry.file_type()?.is_file() {
            continue;
        }
        let path = dir_entry.path();
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        if name.ends_with(".mir.json") {
            let mir = MirTrace::read_from_file(&path)?;
            traces.mir.insert(mir.crate_name.to_string(), mir);
        } else if name.ends_with(".ullbc_trace.json") {
            let ullbc = UllbcTrace::read_from_file(&path)?;
            traces.ullbc.insert(ullbc.crate_name.to_string(), ullbc);
        }
    }
    Ok(traces)
}

pub fn translate_crates(
    charon_out_dir: &Path,
    cargo_build_args: Vec<OsString>,
) -> Result<HashMap<String, TranslatedCrate>> {
    translate_crates_with_trace(charon_out_dir, None, cargo_build_args)
}

/// Runs Charon to translate Cargo crates into LLBC, optionally recording MIR and ULLBC pipeline
/// snapshots into `trace_dir`.
pub fn translate_crates_with_trace(
    charon_out_dir: &Path,
    trace_dir: Option<&Path>,
    cargo_build_args: Vec<OsString>,
) -> Result<HashMap<String, TranslatedCrate>> {
    let mut crates = HashMap::new();

    // TODO: support workspace
    let feature_args: Box<dyn Iterator<Item = OsString>> = {
        let cargo_manifest_dir = cargo::cargo_manifest_dir()?;
        let cargo_manifest_dir = cargo_manifest_dir.into_os_string().into_string().unwrap();
        match proc_macro_crate::package_name("trust2-contract", cargo_manifest_dir) {
            Ok(FoundCrate::Name(name)) => {
                Box::new(["--features".into(), format!("{name}/verify").into()].into_iter())
            }
            _ => Box::new(iter::empty()),
        }
    };

    let trace_args: Vec<OsString> = match trace_dir {
        Some(dir) => vec!["--trace-dir".into(), dir.as_os_str().to_owned()],
        None => Vec::new(),
    };

    charon::main_(
        [
            "charon".into(),
            "cargo".into(),
            // Do not enable:
            // --unbind-item-vars
            "--abort-on-error".into(),
            "--translate-all-methods".into(),
            "--treat-box-as-builtin".into(),
            "--precise-drops".into(),
            // "--desugar-drops".into(),
            "--index-to-function-calls".into(),
            "--ops-to-function-calls".into(),
            "--reconstruct-asserts".into(),
            "--hide-allocator".into(),
            "--hide-marker-traits".into(),
            // Preserve the logic marker as an ordinary tool attribute in LLBC.
            "--rustc-arg=-Zcrate-attr=feature(register_tool)".into(),
            "--rustc-arg=-Zcrate-attr=register_tool(trust2)".into(),
            "--rustc-arg=--cfg=trust2_verify".into(),
            "--rustc-arg=--check-cfg=cfg(trust2_verify)".into(),
            "--dest".into(),
            charon_out_dir.into(),
        ]
        .into_iter()
        .chain(trace_args)
        .chain(iter::once("--".into()))
        .chain(cargo_build_args)
        .chain(feature_args),
    )?;

    for dir_entry in fs::read_dir(charon_out_dir)? {
        let dir_entry = dir_entry?;
        if dir_entry.file_type()?.is_file() {
            let llbc_path = dir_entry.path();
            if llbc_path.extension() == Some(OsStr::new("llbc")) {
                let crate_ = charon_lib::deserialize_llbc(&llbc_path)?;
                if let Some(crate_) = crates.insert(crate_.crate_name.clone(), crate_) {
                    bail!("duplicate crate name: {}", crate_.crate_name);
                }
            }
        }
    }

    Ok(crates)
}
