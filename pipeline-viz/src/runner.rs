//! Real compiler pipeline runner orchestrating `rustc`, `charon-driver`, `llbc_to_whyml`, and `why3find`.

use crate::{
    ir_view::{build_llbc_stage, build_ullbc_stage},
    model::{
        CompileTarget, CompilerDiag, DiagLevel, LinkedMirHost, MirStage, PipelineRun, SourceFile,
        SourceStage, StageKind, StageOutcome, VerifyStage,
    },
    pcg_view::build_pcg_stage,
    whyml_view::build_whyml_stage,
};
use anyhow::{Context, Result, bail};
use cargo_verify::{llbc_to_whyml, rust_to_llbc::load_traces_from_dir, whyml_verify};
use charon_lib::{
    ast::TranslatedCrate,
    options::{CHARON_ARGS, CliOpts},
    trace::{CHARON_TRACE_DIR, TraceLoc, TraceSpan},
};
use clap::Parser;
use proc_macro_crate::FoundCrate;
use serde::Deserialize;
use std::{
    collections::HashMap,
    env,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use utils::process::CommandOutput;

#[derive(Parser)]
struct CharonOptsParser {
    #[command(flatten)]
    opts: CliOpts,
}

#[derive(Deserialize)]
struct RustToolchainToml {
    toolchain: ToolchainSection,
}

#[derive(Deserialize)]
struct ToolchainSection {
    channel: String,
}

/// Minimal `Cargo.toml` schema used to resolve a workspace target's Rust crate name.
#[derive(Deserialize)]
struct PackageManifest {
    package: Option<ManifestPackageSection>,
    lib: Option<ManifestTargetSection>,
}

/// `[package]` section subset carrying the Cargo package name.
#[derive(Deserialize)]
struct ManifestPackageSection {
    name: Option<String>,
}

/// `[lib]` section subset carrying an explicit library crate name override.
#[derive(Deserialize)]
struct ManifestTargetSection {
    name: Option<String>,
}

/// Subset of Cargo's `--message-format=json` artifact message used to locate `charon-driver`.
#[derive(Deserialize)]
struct CargoArtifactMsg<'a> {
    reason: &'a str,
    target: Option<CargoArtifactTarget<'a>>,
    executable: Option<PathBuf>,
}

/// Target descriptor within a Cargo `"compiler-artifact"` JSON message.
#[derive(Deserialize)]
struct CargoArtifactTarget<'a> {
    name: &'a str,
}

/// Stateful, thread-safe runner caching the pinned Rust toolchain, host triple, and warm sandbox.
pub struct PipelineRunner {
    repo_root: PathBuf,
    toolchain_channel: String,
    host_triple: String,
    charon_driver: PathBuf,
    sandbox_lock: Mutex<()>,
    run_counter: AtomicU64,
    /// Process-specific artifact directory, removed when the runner exits.
    build_dir: tempfile::TempDir,
}

impl PipelineRunner {
    /// Initializes the pipeline runner against `repo_root`, locating `charon-driver` and the
    /// pinned nightly toolchain from `rust-toolchain.toml`.
    pub fn new(repo_root: PathBuf) -> Result<Self> {
        let repo_root = fs::canonicalize(&repo_root)
            .with_context(|| format!("invalid repo root {}", repo_root.display()))?;
        let toolchain_toml = fs::read_to_string(repo_root.join("rust-toolchain.toml"))
            .context("failed to read rust-toolchain.toml")?;
        let parsed_tc: RustToolchainToml =
            toml::from_str(&toolchain_toml).context("failed to parse rust-toolchain.toml")?;
        let channel = parsed_tc.toolchain.channel;

        let host_triple = query_host_triple(&channel)?;
        let charon_driver = resolve_or_build_charon_driver(&repo_root, &channel)?;

        Ok(Self {
            repo_root,
            toolchain_channel: channel,
            host_triple,
            charon_driver,
            sandbox_lock: Mutex::new(()),
            run_counter: AtomicU64::new(1),
            build_dir: tempfile::tempdir()?,
        })
    }

    /// Repository root path.
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Executes the full compilation & verification pipeline on `target`, capturing strongly-typed
    /// milestones and structured diagnostics even on partial failures.
    pub fn execute(&self, target: &CompileTarget) -> Result<PipelineRun> {
        let _guard = self
            .sandbox_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let total_start = Instant::now();

        let (crate_dir, expected_pkg_name) = match target {
            CompileTarget::InlineSource { code } => {
                let dir = self.prepare_inline_sandbox(code)?;
                (dir, Some("playground".to_owned()))
            }
            CompileTarget::WorkspacePackage { manifest_path } => {
                let rel = Path::new(manifest_path.as_ref());
                if rel.is_absolute()
                    || rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    bail!("manifest_path must be a normalized path inside the repository");
                }
                let abs_manifest = fs::canonicalize(self.repo_root.join(rel))
                    .with_context(|| format!("manifest not found: {manifest_path}"))?;
                if !abs_manifest.starts_with(&self.repo_root) {
                    bail!("manifest_path escapes repository root");
                }
                let pkg_dir = abs_manifest
                    .parent()
                    .context("invalid Cargo.toml path")?
                    .to_path_buf();
                let crate_name = infer_manifest_crate_name(&abs_manifest, &pkg_dir);
                (pkg_dir, Some(crate_name))
            }
        };

        // Stage 1: Surface Rust + `-Zunpretty=expanded`
        let s1_start = Instant::now();
        let source_files = collect_crate_sources(&crate_dir)?;
        let feature_args = detect_verify_feature_args(&crate_dir);
        let (expanded_rust, expand_diags, expand_ok) =
            self.run_macro_expansion(&crate_dir, &feature_args);
        let s1_ms = s1_start.elapsed().as_millis() as u64;

        let inferred_name = expected_pkg_name.unwrap_or_else(|| {
            crate_dir
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or("crate")
                .replace('-', "_")
        });
        let source_data = SourceStage {
            crate_name: inferred_name.clone().into_boxed_str(),
            files: source_files,
            expanded_rust,
        };

        if !expand_ok {
            return Ok(PipelineRun {
                total_duration_ms: total_start.elapsed().as_millis() as u64,
                source: StageOutcome::Failed {
                    duration_ms: s1_ms,
                    error: "macro expansion / syntax check failed".into(),
                    diagnostics: expand_diags.into_boxed_slice(),
                    partial: Some(source_data),
                },
                mir: StageOutcome::Blocked {
                    upstream: StageKind::Source,
                },
                ullbc: StageOutcome::Blocked {
                    upstream: StageKind::Source,
                },
                pcg: StageOutcome::Blocked {
                    upstream: StageKind::Source,
                },
                llbc: StageOutcome::Blocked {
                    upstream: StageKind::Source,
                },
                whyml: StageOutcome::Blocked {
                    upstream: StageKind::Source,
                },
                verify: StageOutcome::Blocked {
                    upstream: StageKind::Source,
                },
            });
        }

        let source_stage = StageOutcome::Ready {
            duration_ms: s1_ms,
            diagnostics: expand_diags.into_boxed_slice(),
            data: source_data,
        };

        // Stages 2-4: Run `charon-driver` via `cargo build --message-format=json`
        let temp_out = tempfile::tempdir().context("failed to create temp output directory")?;
        let charon_dir = temp_out.path().join("charon");
        let trace_dir = temp_out.path().join("trace");
        let why3_dir = temp_out.path().join("why3");
        fs::create_dir_all(&charon_dir)?;
        fs::create_dir_all(&trace_dir)?;

        let s2_start = Instant::now();
        let (charon_ok, charon_diags, raw_stderr) =
            self.run_charon_with_diagnostics(&crate_dir, &charon_dir, &trace_dir, &feature_args)?;
        let charon_ms = s2_start.elapsed().as_millis() as u64;

        let traces = load_traces_from_dir(&trace_dir).unwrap_or_default();
        let mut llbc_crates = read_llbc_dir(&charon_dir).unwrap_or_default();

        let primary_crate = select_primary_crate(&inferred_name, &llbc_crates, &traces.mir);

        let fun_def_map: HashMap<u32, u32> = traces
            .ullbc
            .get(&primary_crate)
            .map(|u| {
                u.fun_defs
                    .iter()
                    .map(|entry| (entry.def_index, entry.fun_id.index() as u32))
                    .collect()
            })
            .unwrap_or_default();

        let mir_data = traces.mir.get(&primary_crate).map(|mir_trace| MirStage {
            crate_name: mir_trace.crate_name.clone(),
            host_bodies: mir_trace
                .host_bodies
                .iter()
                .cloned()
                .map(|mir| LinkedMirHost {
                    fun_id: fun_def_map.get(&mir.def_index).copied(),
                    mir,
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            spec_bodies: mir_trace.spec_bodies.clone(),
        });

        let warnings_only: Box<[CompilerDiag]> = charon_diags
            .iter()
            .filter(|d| !matches!(d.level, DiagLevel::Error))
            .cloned()
            .collect::<Vec<_>>()
            .into_boxed_slice();

        if !charon_ok || llbc_crates.is_empty() {
            let err_summary = charon_diags
                .iter()
                .find(|d| matches!(d.level, DiagLevel::Error))
                .map(|d| d.message.to_string())
                .unwrap_or_else(|| {
                    let trimmed = raw_stderr.trim();
                    if trimmed.is_empty() {
                        "Charon / rustc compilation failed".to_owned()
                    } else {
                        trimmed.lines().last().unwrap_or(trimmed).to_owned()
                    }
                });
            let mut diags = charon_diags;
            if diags.is_empty() && !raw_stderr.trim().is_empty() {
                diags.push(CompilerDiag {
                    level: DiagLevel::Error,
                    code: None,
                    message: err_summary.clone().into_boxed_str(),
                    span: None,
                    label: None,
                    rendered: raw_stderr.into_boxed_str(),
                });
            }
            return Ok(PipelineRun {
                total_duration_ms: total_start.elapsed().as_millis() as u64,
                source: source_stage,
                mir: StageOutcome::Failed {
                    duration_ms: charon_ms,
                    error: err_summary.into_boxed_str(),
                    diagnostics: diags.into_boxed_slice(),
                    partial: mir_data,
                },
                ullbc: StageOutcome::Blocked {
                    upstream: StageKind::Mir,
                },
                pcg: StageOutcome::Blocked {
                    upstream: StageKind::Mir,
                },
                llbc: StageOutcome::Blocked {
                    upstream: StageKind::Mir,
                },
                whyml: StageOutcome::Blocked {
                    upstream: StageKind::Mir,
                },
                verify: StageOutcome::Blocked {
                    upstream: StageKind::Mir,
                },
            });
        }

        let mir_stage = match mir_data {
            Some(data) => StageOutcome::Ready {
                duration_ms: charon_ms,
                diagnostics: warnings_only,
                data,
            },
            None => StageOutcome::Failed {
                duration_ms: charon_ms,
                error: "MIR trace file was not produced".into(),
                diagnostics: Box::new([]),
                partial: None,
            },
        };

        let (ullbc_stage, pcg_stage, anchored_llbc) = match traces.ullbc.get(&primary_crate) {
            Some(utrace) => {
                let pcg_start = Instant::now();
                let pcg_artifacts = build_pcg_stage(
                    &utrace.initial_ullbc.translated,
                    &utrace.final_ullbc.translated,
                );
                let pcg_ms = pcg_start.elapsed().as_millis() as u64;

                let s3_start = Instant::now();
                let u_data = build_ullbc_stage(
                    &utrace.initial_ullbc.translated,
                    &utrace.final_ullbc.translated,
                    &pcg_artifacts.annotated_ullbc,
                );
                let u_stage = StageOutcome::Ready {
                    duration_ms: s3_start.elapsed().as_millis() as u64,
                    diagnostics: Box::new([]),
                    data: u_data,
                };
                let p_stage = StageOutcome::Ready {
                    duration_ms: pcg_ms,
                    diagnostics: Box::new([]),
                    data: pcg_artifacts.stage,
                };
                (u_stage, p_stage, pcg_artifacts.anchored_llbc)
            }
            None => (
                StageOutcome::Failed {
                    duration_ms: 0,
                    error: "ULLBC trace file was not produced".into(),
                    diagnostics: Box::new([]),
                    partial: None,
                },
                StageOutcome::Blocked {
                    upstream: StageKind::Ullbc,
                },
                HashMap::new(),
            ),
        };

        let s4_start = Instant::now();
        let llbc_data = build_llbc_stage(&llbc_crates[&primary_crate], &anchored_llbc);
        let llbc_stage = StageOutcome::Ready {
            duration_ms: s4_start.elapsed().as_millis() as u64,
            diagnostics: Box::new([]),
            data: llbc_data,
        };

        // Stage 6: LLBC -> WhyML (guard against `todo!()` / `unimplemented!()` in backend WIP features like `&mut`)
        let s5_start = Instant::now();
        let whyml_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            llbc_to_whyml::translate_crates_detailed(&mut llbc_crates, &why3_dir)
        }))
        .unwrap_or_else(|payload| {
            let panic_msg = payload
                .downcast_ref::<&str>()
                .copied()
                .map(str::to_owned)
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "llbc_to_whyml panicked".to_owned());
            Err(anyhow::anyhow!(
                "llbc_to_whyml unsupported feature: {panic_msg}"
            ))
        });
        let s5_ms = s5_start.elapsed().as_millis() as u64;

        let (whyml_stage, fn_lookup) = match whyml_res {
            Ok(whyml_map) => {
                let (view, lookup) = build_whyml_stage(
                    &llbc_crates[&primary_crate],
                    &whyml_map[&primary_crate],
                    Some(&crate_dir),
                );
                (
                    StageOutcome::Ready {
                        duration_ms: s5_ms,
                        diagnostics: Box::new([]),
                        data: view,
                    },
                    lookup,
                )
            }
            Err(err) => {
                let msg = format!("{err:#}");
                return Ok(PipelineRun {
                    total_duration_ms: total_start.elapsed().as_millis() as u64,
                    source: source_stage,
                    mir: mir_stage,
                    ullbc: ullbc_stage,
                    pcg: pcg_stage,
                    llbc: llbc_stage,
                    whyml: StageOutcome::Failed {
                        duration_ms: s5_ms,
                        error: msg.clone().into_boxed_str(),
                        diagnostics: Box::new([CompilerDiag {
                            level: DiagLevel::Error,
                            code: None,
                            message: msg.clone().into_boxed_str(),
                            span: None,
                            label: None,
                            rendered: msg.into_boxed_str(),
                        }]),
                        partial: None,
                    },
                    verify: StageOutcome::Blocked {
                        upstream: StageKind::Whyml,
                    },
                });
            }
        };

        // Stage 6: Why3 split VCs + `why3find` SMT solvers
        let s6_start = Instant::now();
        let verify_res = whyml_verify::verify_crates_detailed(
            &why3_dir,
            &llbc_crates,
            Some(&crate_dir),
            &["alt-ergo", "cvc5", "z3"],
            &["--autoload".into()],
            &[],
        );
        let s6_ms = s6_start.elapsed().as_millis() as u64;

        let verify_stage = match verify_res {
            Ok(mut map) => match map.remove(&primary_crate) {
                Some(v) => StageOutcome::Ready {
                    duration_ms: s6_ms,
                    diagnostics: Box::new([]),
                    data: VerifyStage::from_verification(primary_crate, v, &fn_lookup),
                },
                None => StageOutcome::Failed {
                    duration_ms: s6_ms,
                    error: "no verification record found for primary crate".into(),
                    diagnostics: Box::new([]),
                    partial: None,
                },
            },
            Err(err) => {
                let msg = format!("{err:#}");
                StageOutcome::Failed {
                    duration_ms: s6_ms,
                    error: msg.clone().into_boxed_str(),
                    diagnostics: Box::new([CompilerDiag {
                        level: DiagLevel::Error,
                        code: None,
                        message: msg.clone().into_boxed_str(),
                        span: None,
                        label: None,
                        rendered: msg.into_boxed_str(),
                    }]),
                    partial: None,
                }
            }
        };

        Ok(PipelineRun {
            total_duration_ms: total_start.elapsed().as_millis() as u64,
            source: source_stage,
            mir: mir_stage,
            ullbc: ullbc_stage,
            pcg: pcg_stage,
            llbc: llbc_stage,
            whyml: whyml_stage,
            verify: verify_stage,
        })
    }

    fn prepare_inline_sandbox(&self, code: &str) -> Result<PathBuf> {
        let sandbox_dir = self.build_dir.path().join("sandbox");
        let src_dir = sandbox_dir.join("src");
        fs::create_dir_all(&src_dir)?;

        let contract_path = self
            .repo_root
            .join("trust2-contract")
            .to_string_lossy()
            .replace('\\', "/");
        let cargo_toml = format!(
            "[package]\n\
             name = \"playground\"\n\
             version = \"0.1.0\"\n\
             edition = \"2024\"\n\
             \n\
             [workspace]\n\
             \n\
             [dependencies]\n\
             trust2-contract = {{ path = \"{contract_path}\" }}\n"
        );
        let manifest_path = sandbox_dir.join("Cargo.toml");
        if fs::read_to_string(&manifest_path).ok().as_deref() != Some(cargo_toml.as_str()) {
            fs::write(&manifest_path, cargo_toml)?;
        }
        fs::write(src_dir.join("lib.rs"), code)?;
        Ok(sandbox_dir)
    }

    fn run_macro_expansion(
        &self,
        crate_dir: &Path,
        feature_args: &[String],
    ) -> (Option<Box<str>>, Vec<CompilerDiag>, bool) {
        let mut cmd = Command::new("rustup");
        cmd.args([
            "run",
            &self.toolchain_channel,
            "cargo",
            "rustc",
            "--lib",
            "--message-format=json",
        ]);
        cmd.args(feature_args);
        cmd.args(["--", "-Zunpretty=expanded"]);
        cmd.current_dir(crate_dir);
        cmd.env("CARGO_TARGET_DIR", self.build_dir.path());

        let out = match cmd.output_with_timeout(std::time::Duration::from_secs(120)) {
            Ok(out) => out,
            Err(error) => {
                return (
                    None,
                    vec![CompilerDiag {
                        level: DiagLevel::Error,
                        code: None,
                        message: error.to_string().into(),
                        span: None,
                        label: None,
                        rendered: error.to_string().into(),
                    }],
                    false,
                );
            }
        };
        let stdout_text = String::from_utf8_lossy(&out.stdout);
        let mut diags = Vec::new();
        let mut expanded_lines = Vec::new();
        for line in stdout_text.lines() {
            if serde_json::from_str::<CargoArtifactMsg>(line).is_ok() {
                if let Some(diag) = parse_cargo_json_diag(line, crate_dir) {
                    diags.push(diag);
                }
            } else {
                expanded_lines.push(line);
            }
        }
        if !out.status.success() && !diags.iter().any(|d| matches!(d.level, DiagLevel::Error)) {
            let message = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            diags.push(CompilerDiag {
                level: DiagLevel::Error,
                code: None,
                message: message.clone().into(),
                span: None,
                label: None,
                rendered: message.into(),
            });
        }
        let expanded = expanded_lines.join("\n");
        let expanded_opt = (!expanded.trim().is_empty()).then(|| expanded.into_boxed_str());
        (expanded_opt, diags, out.status.success())
    }

    fn run_charon_with_diagnostics(
        &self,
        crate_dir: &Path,
        charon_out_dir: &Path,
        trace_dir: &Path,
        feature_args: &[String],
    ) -> Result<(bool, Vec<CompilerDiag>, String)> {
        let parsed = CharonOptsParser::parse_from([
            "charon",
            "--abort-on-error",
            "--translate-all-methods",
            "--treat-box-as-builtin",
            "--mir",
            "promoted",
            "--export-borrowck",
            "--index-to-function-calls",
            "--ops-to-function-calls",
            "--reconstruct-asserts",
            "--hide-allocator",
            "--hide-marker-traits",
            "--dest",
            charon_out_dir.to_str().context("non-utf8 charon out dir")?,
        ]);
        let options = parsed.opts;
        options.validate()?;

        let nonce = self.run_counter.fetch_add(1, Ordering::Relaxed);
        let mut cmd = Command::new("rustup");
        cmd.args([
            "run",
            &self.toolchain_channel,
            "cargo",
            "build",
            "--message-format=json",
            "--target",
            &self.host_triple,
        ]);
        cmd.args(feature_args);
        cmd.current_dir(crate_dir);
        cmd.env("CARGO_TARGET_DIR", self.build_dir.path());
        cmd.env("RUSTC_WRAPPER", &self.charon_driver);
        cmd.env(
            "RUSTC_WORKSPACE_WRAPPER",
            format!(
                "charon-dont-cache-this-viz-{}-{nonce}",
                self.build_dir
                    .path()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ),
        );
        cmd.env("CHARON_USING_CARGO", "1");
        cmd.env_remove("CARGO_PRIMARY_PACKAGE");
        cmd.env(CHARON_ARGS, serde_json::to_string(&options)?);
        cmd.env(CHARON_TRACE_DIR, trace_dir);

        let out = cmd
            .output_with_timeout(std::time::Duration::from_secs(120))
            .context("failed to execute cargo with charon-driver")?;
        let mut diags = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(diag) = parse_cargo_json_diag(line, crate_dir) {
                diags.push(diag);
            }
        }
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        Ok((out.status.success(), diags, stderr))
    }
}

fn query_host_triple(channel: &str) -> Result<String> {
    let out = Command::new("rustup")
        .args(["run", channel, "rustc", "-vV"])
        .output_with_timeout(std::time::Duration::from_secs(120))
        .context("failed to invoke `rustup run <channel> rustc -vV`")?;
    if !out.status.success() {
        bail!("`rustc -vV` failed for toolchain {channel}");
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|line| line.strip_prefix("host:").map(|s| s.trim().to_owned()))
        .context("missing `host:` line in `rustc -vV`")
}

/// Resolves `charon-driver`, ensuring workspace builds recompile it via Cargo whenever `charon` or
/// `cargo-verify` sources change instead of reusing a potentially stale binary on disk.
fn resolve_or_build_charon_driver(repo_root: &Path, channel: &str) -> Result<PathBuf> {
    if let Some(driver_env) = env::var_os("CHARON_DRIVER") {
        let path = PathBuf::from(driver_env);
        if !path.is_file() {
            bail!("CHARON_DRIVER={} is not an existing file", path.display());
        }
        return Ok(path);
    }

    if repo_root.join("Cargo.toml").is_file() {
        let mut cmd = Command::new("rustup");
        cmd.args([
            "run",
            channel,
            "cargo",
            "build",
            "--quiet",
            "-p",
            "cargo-verify",
            "--bin",
            "charon-driver",
            "--message-format=json",
        ]);
        if !cfg!(debug_assertions) {
            cmd.arg("--release");
        }
        cmd.current_dir(repo_root);
        let out = cmd
            .output_with_timeout(std::time::Duration::from_secs(120))
            .context("failed to invoke cargo to build charon-driver")?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!("failed to build charon-driver:\n{}", stderr.trim());
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines().rev() {
            if let Ok(msg) = serde_json::from_str::<CargoArtifactMsg<'_>>(line)
                && msg.reason == "compiler-artifact"
                && msg.target.is_some_and(|t| t.name == "charon-driver")
                && let Some(exe) = msg.executable
                && exe.is_file()
            {
                return Ok(exe);
            }
        }
        bail!("cargo build succeeded for charon-driver, but no executable path was reported");
    }

    if let Ok(exe) = env::current_exe() {
        let bin_name = if cfg!(windows) {
            "charon-driver.exe"
        } else {
            "charon-driver"
        };
        let sibling = exe.with_file_name(bin_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    bail!("could not locate charon-driver binary and no workspace Cargo.toml was found")
}

/// Resolves the canonical Rust library crate name (`-` normalized to `_`) from `Cargo.toml`.
fn infer_manifest_crate_name(abs_manifest: &Path, pkg_dir: &Path) -> String {
    let from_manifest = fs::read_to_string(abs_manifest)
        .ok()
        .and_then(|raw| toml::from_str::<PackageManifest>(&raw).ok())
        .and_then(|m| {
            m.lib
                .and_then(|l| l.name)
                .or_else(|| m.package.and_then(|p| p.name))
        });
    let raw_name = from_manifest.unwrap_or_else(|| {
        pkg_dir
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("crate")
            .to_owned()
    });
    raw_name.replace('-', "_")
}

/// Picks the primary crate name deterministically, preferring `expected_crate` when present so
/// multi-crate workspaces never depend on `HashMap` iteration order.
fn select_primary_crate<V1, V2>(
    expected_crate: &str,
    llbc_crates: &HashMap<String, V1>,
    mir_traces: &HashMap<String, V2>,
) -> String {
    if llbc_crates.contains_key(expected_crate) {
        return expected_crate.to_owned();
    }
    if let Some(first_llbc) = llbc_crates.keys().min() {
        return first_llbc.clone();
    }
    if mir_traces.contains_key(expected_crate) {
        return expected_crate.to_owned();
    }
    mir_traces
        .keys()
        .min()
        .cloned()
        .unwrap_or_else(|| expected_crate.to_owned())
}

fn detect_verify_feature_args(crate_dir: &Path) -> Vec<String> {
    let manifest_dir = crate_dir.to_string_lossy().into_owned();
    match proc_macro_crate::package_name("trust2-contract", manifest_dir) {
        Ok(FoundCrate::Name(name)) => vec!["--features".into(), format!("{name}/verify")],
        _ => Vec::new(),
    }
}

fn collect_crate_sources(crate_dir: &Path) -> Result<Box<[SourceFile]>> {
    let mut files = Vec::new();
    let src_dir = crate_dir.join("src");
    if src_dir.is_dir() {
        collect_rs_files_rec(crate_dir, &src_dir, &mut files)?;
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files.into_boxed_slice())
}

fn collect_rs_files_rec(root: &Path, dir: &Path, out: &mut Vec<SourceFile>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_rs_files_rec(root, &path, out)?;
        } else if path.extension() == Some(OsStr::new("rs")) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let content = fs::read_to_string(&path)?;
            out.push(SourceFile {
                path: rel.into_boxed_str(),
                content: content.into_boxed_str(),
            });
        }
    }
    Ok(())
}

fn read_llbc_dir(charon_out_dir: &Path) -> Result<HashMap<String, TranslatedCrate>> {
    let mut crates = HashMap::new();
    for entry in fs::read_dir(charon_out_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && path.extension() == Some(OsStr::new("llbc")) {
            let krate = charon_lib::deserialize_llbc(&path)?;
            crates.insert(krate.crate_name.clone(), krate);
        }
    }
    Ok(crates)
}

#[derive(Deserialize)]
struct CargoMsg {
    reason: String,
    message: Option<RustcDiagMsg>,
}

#[derive(Deserialize)]
struct RustcDiagMsg {
    level: String,
    message: String,
    code: Option<RustcDiagCode>,
    spans: Vec<RustcDiagSpan>,
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct RustcDiagCode {
    code: String,
}

#[derive(Deserialize)]
struct RustcDiagSpan {
    file_name: String,
    line_start: u32,
    line_end: u32,
    column_start: u32,
    column_end: u32,
    is_primary: bool,
    label: Option<String>,
}

fn parse_cargo_json_diag(line: &str, crate_dir: &Path) -> Option<CompilerDiag> {
    let parsed: CargoMsg = serde_json::from_str(line).ok()?;
    if parsed.reason != "compiler-message" {
        return None;
    }
    let msg = parsed.message?;
    let level = match msg.level.as_str() {
        "error" | "error: internal compiler error" => DiagLevel::Error,
        "warning" => DiagLevel::Warning,
        _ => return None,
    };
    let primary = msg
        .spans
        .iter()
        .find(|s| s.is_primary)
        .or_else(|| msg.spans.first());
    let span = primary.map(|s| {
        let normalized = Path::new(&s.file_name)
            .strip_prefix(crate_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| s.file_name.replace('\\', "/"));
        TraceSpan {
            file: normalized.into_boxed_str(),
            beg: TraceLoc {
                line: s.line_start,
                col: s.column_start.saturating_sub(1),
            },
            end: TraceLoc {
                line: s.line_end,
                col: s.column_end.saturating_sub(1),
            },
        }
    });
    let label = primary.and_then(|s| s.label.as_deref()).map(Into::into);
    let rendered = msg
        .rendered
        .unwrap_or_else(|| msg.message.clone())
        .into_boxed_str();
    Some(CompilerDiag {
        level,
        code: msg.code.map(|c| c.code.into_boxed_str()),
        message: msg.message.into_boxed_str(),
        span,
        label,
        rendered,
    })
}

#[cfg(test)]
mod tests {
    use super::select_primary_crate;
    use std::collections::HashMap;

    #[test]
    fn prefers_expected_crate_over_alphabetically_earlier_dependencies() {
        let llbc = HashMap::from([("alpha_dep".to_owned(), ()), ("target_pkg".to_owned(), ())]);
        let mir: HashMap<String, ()> = HashMap::new();
        assert_eq!(
            select_primary_crate("target_pkg", &llbc, &mir),
            "target_pkg"
        );
    }

    #[test]
    fn falls_back_to_mir_trace_or_lexicographical_minimum() {
        let empty_llbc: HashMap<String, ()> = HashMap::new();
        let mir = HashMap::from([("alpha_dep".to_owned(), ()), ("target_pkg".to_owned(), ())]);
        assert_eq!(
            select_primary_crate("target_pkg", &empty_llbc, &mir),
            "target_pkg"
        );
        assert_eq!(
            select_primary_crate("overridden_name", &empty_llbc, &mir),
            "alpha_dep"
        );
    }
}
