//! Extraction of split Verification Condition (VC) subgoals, explanations, and Rust spans via `why3`.

use super::{FunctionVc, ProofNode, VcSubgoal};
use charon_lib::trace::{TraceLoc, TraceSpan};
use std::{collections::HashMap, ffi::OsStr, fs, path::Path, process::Command};
use utils::process::CommandOutput;
use utils::why3find_proof::ProofCertificate;

/// Escapes a WhyML identifier using Why3's task filename convention (`'` -> `qt`).
fn why3_escape_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    for ch in name.chars() {
        if ch == '\'' {
            out.push_str("qt");
        } else {
            out.push(ch);
        }
    }
    out
}

/// Converts a borrowed `why3find` [`ProofCertificate`] into an owned, tagged [`ProofNode`].
pub(super) fn to_proof_node(cert: &ProofCertificate<'_>) -> ProofNode {
    match cert {
        ProofCertificate::Stuck => ProofNode::Stuck,
        ProofCertificate::Proven { prover, time } => ProofNode::Proved {
            prover: (*prover).into(),
            time_secs: *time,
        },
        ProofCertificate::Tactic { tactic, children } => ProofNode::Tactic {
            tactic: (*tactic).into(),
            children: children
                .iter()
                .map(to_proof_node)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        },
    }
}

/// Runs `why3 prove -a split_vc` on `<why3_out_dir>/<crate_name>.mlw` and pairs each split task
/// with its corresponding status in `top_proofs`.
pub(super) fn extract_crate_vcs<'a>(
    why3_out_dir: &Path,
    crate_name: &str,
    crate_root: Option<&Path>,
    top_proofs: impl Iterator<Item = (&'a str, &'a ProofCertificate<'a>)>,
) -> Box<[FunctionVc]> {
    let mlw_path = why3_out_dir.join(format!("{crate_name}.mlw"));
    let subgoal_dir = why3_out_dir.join(".vc_subgoals").join(crate_name);
    let _ = fs::remove_dir_all(&subgoal_dir);
    let split_ok = fs::create_dir_all(&subgoal_dir).is_ok()
        && Command::new("why3")
            .args([
                "prove".as_ref(),
                "-L".as_ref(),
                why3_out_dir.as_os_str(),
                "-D".as_ref(),
                "why3".as_ref(),
                "-o".as_ref(),
                subgoal_dir.as_os_str(),
                "--debug=print_attributes,print_locs".as_ref(),
                mlw_path.as_os_str(),
                "-T".as_ref(),
                "Top".as_ref(),
                "-a".as_ref(),
                "split_vc".as_ref(),
            ])
            .output_with_timeout(std::time::Duration::from_secs(120))
            .is_ok_and(|out| out.status.success());

    let mut raw_tasks_by_prefix: HashMap<String, Vec<(u32, String)>> = HashMap::new();
    if split_ok && let Ok(entries) = fs::read_dir(&subgoal_dir) {
        let stem_prefix = format!("{crate_name}-Top-");
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension() != Some(OsStr::new("why")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
                continue;
            };
            let Some(after_top) = stem.strip_prefix(&stem_prefix) else {
                continue;
            };
            // Match `<escaped_fn>qtvc` followed by optional decimal task index (`""`, `"1"`, `"10"`).
            let digits_start = after_top
                .bytes()
                .rposition(|b| !b.is_ascii_digit())
                .map_or(0, |idx| idx + 1);
            let (fn_vc_key, suffix) = after_top.split_at(digits_start);
            if !fn_vc_key.ends_with("qtvc") {
                continue;
            }
            let task_idx: u32 = if suffix.is_empty() {
                0
            } else if let Ok(n) = suffix.parse::<u32>() {
                n
            } else {
                continue;
            };
            if let Ok(contents) = fs::read_to_string(&path) {
                raw_tasks_by_prefix
                    .entry(fn_vc_key.to_owned())
                    .or_default()
                    .push((task_idx, contents));
            }
        }
    }
    let _ = fs::remove_dir_all(&subgoal_dir);

    let mut functions = Vec::new();
    for (goal_name, cert) in top_proofs {
        let cert_node = to_proof_node(cert);
        let lookup_key = format!("{}qtvc", why3_escape_ident(goal_name));
        let mut tasks = raw_tasks_by_prefix.remove(&lookup_key).unwrap_or_default();
        tasks.sort_by_key(|(idx, _)| *idx);

        let subgoals = build_subgoals(&tasks, &cert_node, crate_root);
        functions.push(FunctionVc {
            whyml_name: goal_name.into(),
            certificate: cert_node,
            subgoals,
        });
    }
    functions.into_boxed_slice()
}

fn build_subgoals(
    tasks: &[(u32, String)],
    root_cert: &ProofNode,
    crate_root: Option<&Path>,
) -> Box<[VcSubgoal]> {
    tasks
        .iter()
        .enumerate()
        .map(|(pos_idx, (task_idx, raw_why))| {
            let parsed = parse_why_task(raw_why, crate_root);
            let status = match root_cert {
                ProofNode::Proved { prover, time_secs }
                | ProofNode::ProvedByParent { prover, time_secs } => ProofNode::ProvedByParent {
                    prover: prover.clone(),
                    time_secs: *time_secs,
                },
                ProofNode::Stuck => ProofNode::Stuck,
                ProofNode::Tactic { tactic, children }
                    if tactic.as_ref() == "split_vc" && children.len() == tasks.len() =>
                {
                    children[pos_idx].clone()
                }
                other => other.clone(),
            };
            VcSubgoal {
                index: *task_idx,
                explanation: parsed.explanation,
                span: parsed.span,
                status,
                context: parsed.context,
                goal: parsed.goal,
            }
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
}

struct ParsedTask {
    explanation: Box<str>,
    span: Option<TraceSpan>,
    context: Box<str>,
    goal: Box<str>,
}

/// Extracts local context declarations, the goal conclusion, `[@expl:...]`, and the Rust source
/// span from a Why3 `.why` task printed with `--debug=print_attributes,print_locs`.
fn parse_why_task(raw: &str, crate_root: Option<&Path>) -> ParsedTask {
    // Strip standard library / prelude declarations up to the last `(* use ... *)` marker.
    let local_part = match raw.rfind("(* use ") {
        Some(idx) => match raw[idx..].find('\n') {
            Some(nl) => &raw[idx + nl + 1..],
            None => &raw[idx..],
        },
        None => raw,
    };

    let goal_pos = local_part
        .find("\ngoal ")
        .map(|i| i + 1)
        .or_else(|| local_part.starts_with("goal ").then_some(0));

    let (raw_ctx, raw_goal) = match goal_pos {
        Some(pos) => {
            let tail = &local_part[pos..];
            let end_trimmed = tail.trim_end();
            let goal_slice = end_trimmed
                .strip_suffix("end")
                .unwrap_or(end_trimmed)
                .trim();
            (&local_part[..pos], goal_slice)
        }
        None => (local_part, ""),
    };

    let after_colon = find_goal_colon(raw_goal).map_or(raw_goal, |idx| &raw_goal[idx + 1..]);
    let explanation = extract_first_expl(after_colon)
        .or_else(|| extract_first_expl(raw_goal))
        .unwrap_or("verification condition")
        .into();
    let span = extract_first_rust_span(after_colon, crate_root)
        .or_else(|| extract_first_rust_span(raw_goal, crate_root));

    let cleaned_ctx = clean_why_text(raw_ctx);
    let cleaned_goal = clean_why_text(raw_goal);

    ParsedTask {
        explanation,
        span,
        context: cleaned_ctx.into_boxed_str(),
        goal: cleaned_goal.into_boxed_str(),
    }
}

/// Finds the top-level `:` separating `goal <name> [attrs]` from the formula body, skipping quotes
/// and `[...]` attributes.
fn find_goal_colon(goal_str: &str) -> Option<usize> {
    let bytes = goal_str.as_bytes();
    let mut i = 0;
    let mut in_quotes = false;
    let mut bracket_depth: u32 = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                in_quotes = !in_quotes;
            }
            b'\\' if in_quotes => {
                i += 1;
            }
            b'[' if !in_quotes => {
                bracket_depth += 1;
            }
            b']' if !in_quotes => {
                bracket_depth = bracket_depth.saturating_sub(1);
            }
            b':' if !in_quotes && bracket_depth == 0 => {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Extracts the text inside the first `[@expl:...]` attribute in `text`.
fn extract_first_expl(text: &str) -> Option<&str> {
    const TAG: &str = "[@expl:";
    let start = text.find(TAG)? + TAG.len();
    let end = text[start..].find(']')?;
    Some(text[start..start + end].trim())
}

/// Extracts the first Why3 location marker `#"...rs" bl bc el ec#` pointing to a `.rs` source file.
fn extract_first_rust_span(text: &str, crate_root: Option<&Path>) -> Option<TraceSpan> {
    let mut rest = text;
    while let Some(pos) = rest.find("#\"") {
        let after_open = &rest[pos + 2..];
        let Some(quote_end) = after_open.find('"') else {
            break;
        };
        let file_raw = &after_open[..quote_end];
        let after_quote = &after_open[quote_end + 1..];
        let Some(close_hash) = after_quote.find('#') else {
            break;
        };
        let nums_str = after_quote[..close_hash].trim();
        rest = &after_quote[close_hash + 1..];

        if !file_raw.ends_with(".rs") {
            continue;
        }
        let mut nums = nums_str
            .split_whitespace()
            .filter_map(|s| s.parse::<u32>().ok());
        let (Some(bl), Some(bc), Some(el), Some(ec)) =
            (nums.next(), nums.next(), nums.next(), nums.next())
        else {
            continue;
        };
        let normalized_file = match crate_root {
            Some(root) => Path::new(file_raw)
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| file_raw.to_owned()),
            None => file_raw.to_owned(),
        };
        return Some(TraceSpan {
            file: normalized_file.into_boxed_str(),
            beg: TraceLoc { line: bl, col: bc },
            end: TraceLoc { line: el, col: ec },
        });
    }
    None
}

/// Strips `(* meta ... *)` comments, `#"...` ... `#` location markers, and internal Why3 noise
/// attributes so formulas render cleanly in the UI.
fn clean_why_text(input: &str) -> String {
    let filtered_lines: String = input
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.starts_with("(* meta ")
        })
        .collect::<Vec<_>>()
        .join("\n");

    let mut no_locs = String::with_capacity(filtered_lines.len());
    let mut rest = filtered_lines.as_str();
    while let Some(pos) = rest.find("#\"") {
        no_locs.push_str(&rest[..pos]);
        let after_open = &rest[pos + 2..];
        if let Some(q_end) = after_open.find('"')
            && let Some(h_end) = after_open[q_end + 1..].find('#')
        {
            rest = after_open[q_end + 1 + h_end + 1..].trim_start_matches(' ');
        } else {
            no_locs.push_str("#\"");
            rest = after_open;
        }
    }
    no_locs.push_str(rest);

    let noisy_attrs = [
        "[@vc:annotation]",
        "[@id:unused]",
        "[@introduced]",
        "[@mlw:reference_var]",
        "[@field:0:contents]",
    ];
    let mut cleaned = no_locs;
    for attr in noisy_attrs {
        cleaned = cleaned.replace(attr, "");
    }
    // Collapse blank lines and excess spaces left by stripped attributes.
    cleaned
        .lines()
        .map(|l| l.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_vc_explanation_and_rust_span() {
        let sample = "\
theory Top
(* use ref.Ref1 *)
constant a_1qt0 [@introduced] : t
axiom Requires : a_1qt0 >= b_2qt0
(* meta syntax_type type int, \"int\", 0 *)
goal strict_subqtvc [@expl:VC for strict_sub''_simple]
  #\"/tmp/out/simple.mlw\" 44 4 44 23# :
  #\"/repo/case/src/lib.rs\" 12 4 12 9#
  [@vc:annotation] [@expl:arithmetic overflow] false
end
";
        let parsed = parse_why_task(sample, Some(Path::new("/repo/case")));
        assert_eq!(&*parsed.explanation, "arithmetic overflow");
        let span = parsed.span.expect("expected rust span");
        assert_eq!(&*span.file, "src/lib.rs");
        assert_eq!((span.beg.line, span.beg.col), (12, 4));
        assert_eq!((span.end.line, span.end.col), (12, 9));
        assert!(parsed.context.contains("axiom Requires"));
        assert!(!parsed.context.contains("meta syntax_type"));
        assert!(!parsed.goal.contains("#\""));
    }
}
