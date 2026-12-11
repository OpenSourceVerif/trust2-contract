//! Discovery of curated `.rs` showcase cases and workspace Cargo packages.

use crate::model::PresetEntry;
use std::{ffi::OsStr, fs, path::Path};

/// Loads all curated `.rs` showcase cases in `<repo_root>/pipeline-viz/cases/` and discoverable
/// example/test Cargo packages in `<repo_root>`.
pub fn discover_presets(repo_root: &Path) -> Box<[PresetEntry]> {
    let mut entries = Vec::new();

    let cases_dir = repo_root.join("pipeline-viz/cases");
    if let Ok(read_dir) = fs::read_dir(&cases_dir) {
        let mut case_paths: Vec<_> = read_dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension() == Some(OsStr::new("rs")))
            .collect();
        case_paths.sort();

        for path in case_paths {
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let slug = path
                .file_stem()
                .and_then(OsStr::to_str)
                .unwrap_or("case")
                .to_owned();
            let parsed = parse_case_header(&slug, &raw);
            entries.push(PresetEntry::Case {
                slug: slug.into_boxed_str(),
                title: parsed.title.into_boxed_str(),
                summary: parsed.summary.into_boxed_str(),
                focus: parsed.focus.into_boxed_str(),
                code: parsed.body.into_boxed_str(),
            });
        }
    }

    let package_candidates = [
        ("examples/readme", "examples/readme/Cargo.toml"),
        (
            "end-to-end/simple",
            "cargo-verify/tests/end-to-end/simple/Cargo.toml",
        ),
        (
            "end-to-end/non-copy-specs",
            "cargo-verify/tests/end-to-end/non-copy-specs/Cargo.toml",
        ),
    ];
    for (label, rel_manifest) in package_candidates {
        let manifest_abs = repo_root.join(rel_manifest);
        if !manifest_abs.is_file() {
            continue;
        }
        let lib_rs = manifest_abs
            .parent()
            .map(|p| p.join("src/lib.rs"))
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default();
        entries.push(PresetEntry::Package {
            name: label.into(),
            manifest_path: rel_manifest.into(),
            code_preview: lib_rs.into_boxed_str(),
        });
    }

    entries.into_boxed_slice()
}

struct CaseHeader {
    title: String,
    summary: String,
    focus: String,
    body: String,
}

/// Parses leading `//! key: value` metadata lines from a showcase `.rs` file.
fn parse_case_header(fallback_slug: &str, raw: &str) -> CaseHeader {
    let mut title = fallback_slug.to_owned();
    let mut summary = String::new();
    let mut focus = String::from("Pipeline");
    let mut body_lines = Vec::new();
    let mut in_header = true;

    for line in raw.lines() {
        if in_header && let Some(meta) = line.strip_prefix("//!") {
            let trimmed = meta.trim();
            if let Some(v) = trimmed.strip_prefix("title:") {
                title = v.trim().to_owned();
            } else if let Some(v) = trimmed.strip_prefix("summary:") {
                summary = v.trim().to_owned();
            } else if let Some(v) = trimmed.strip_prefix("focus:") {
                focus = v.trim().to_owned();
            }
            continue;
        }
        if in_header && line.trim().is_empty() {
            in_header = false;
            continue;
        }
        in_header = false;
        body_lines.push(line);
    }

    CaseHeader {
        title,
        summary,
        focus,
        body: body_lines.join("\n") + "\n",
    }
}
