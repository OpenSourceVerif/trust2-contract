//! CLI entrypoint for the `trust2-contract` compilation pipeline explorer and JSON trace dumper.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use pipeline_viz::{model::CompileTarget, runner::PipelineRunner, server};
use std::{fs, path::PathBuf, sync::Arc};

#[derive(Parser)]
#[command(
    name = "pipeline-viz",
    about = "trust2-contract compilation & verification pipeline visualizer"
)]
struct Cli {
    /// Repository root path (defaults to the workspace root containing `pipeline-viz`).
    #[arg(long)]
    repo: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start the local web visualization server.
    Serve {
        /// Port to bind on `127.0.0.1`.
        #[arg(short, long, default_value_t = 5190)]
        port: u16,
    },
    /// Run the full pipeline once and dump the strongly-typed `PipelineRun` JSON.
    Dump {
        /// Standalone `.rs` file to compile in the sandbox, or omit when `--manifest` is set.
        source: Option<PathBuf>,
        /// Relative path to a workspace `Cargo.toml` manifest.
        #[arg(long)]
        manifest: Option<String>,
        /// Optional output JSON file (writes to stdout if omitted).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let repo_root = cli.repo.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf()
    });
    let runner = Arc::new(PipelineRunner::new(repo_root.clone())?);

    match cli.command.unwrap_or(Cmd::Serve { port: 5190 }) {
        Cmd::Serve { port } => {
            let web_dist = repo_root.join("pipeline-viz/web/dist");
            server::serve(runner, web_dist, port)
        }
        Cmd::Dump {
            source,
            manifest,
            output,
        } => {
            let target = if let Some(manifest_path) = manifest {
                CompileTarget::WorkspacePackage {
                    manifest_path: manifest_path.into_boxed_str(),
                }
            } else if let Some(src_path) = source {
                let code = fs::read_to_string(&src_path)
                    .with_context(|| format!("failed to read {}", src_path.display()))?;
                CompileTarget::InlineSource {
                    code: code.into_boxed_str(),
                }
            } else {
                anyhow::bail!("specify either a <SOURCE.rs> file or `--manifest <Cargo.toml>`");
            };
            let run = runner.execute(&target)?;
            let json = serde_json::to_string_pretty(&run)?;
            match output {
                Some(out_path) => fs::write(&out_path, json)
                    .with_context(|| format!("failed to write {}", out_path.display()))?,
                None => println!("{json}"),
            }
            Ok(())
        }
    }
}
