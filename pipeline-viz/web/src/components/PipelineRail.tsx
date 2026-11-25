import React from "react";
import { PipelineRun, StageKind, StageOutcome } from "../types/pipeline";
import { isProofComplete } from "../utils/span";

interface PipelineRailProps {
  run: PipelineRun | null;
  activeStage: StageKind;
  onSelectStage: (stage: StageKind) => void;
}

function outcomeStatus<T>(outcome: StageOutcome<T> | undefined): "ready" | "failed" | "blocked" {
  if (!outcome) return "blocked";
  return outcome.state;
}

function Arrow() {
  return (
    <div className="rail-connector" aria-hidden="true">
      <svg width="16" height="12" viewBox="0 0 16 12" fill="none">
        <path d="M1 6h13M10 2l4 4-4 4" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </div>
  );
}

export default function PipelineRail({ run, activeStage, onSelectStage }: PipelineRailProps) {
  const sourceSub = (() => {
    if (!run) return "Rust + Contracts";
    if (run.source.state === "ready") {
      return run.source.data.expanded_rust ? `Expanded (${run.source.duration_ms}ms)` : "Surface Rust";
    }
    if (run.source.state === "failed") return "Syntax Error";
    return "Pending";
  })();

  const mirSub = (() => {
    if (!run) return "Host Erase + Spec Stash";
    if (run.mir.state === "ready") {
      const sites = run.mir.data.host_bodies.reduce((acc, h) => acc + h.sites.length, 0);
      return `${sites} sites, ${run.mir.data.spec_bodies.length} specs`;
    }
    if (run.mir.state === "failed") {
      return run.mir.partial ? "Legality Error (Partial MIR)" : "rustc / MIR Error";
    }
    return "Blocked";
  })();

  const ullbcSub = (() => {
    if (!run) return "CFG + collect_specs";
    if (run.ullbc.state === "ready") {
      const fns = run.ullbc.data.functions.filter((f) => !f.absorbed_spec_closure).length;
      const absorbed = run.ullbc.data.functions.filter((f) => f.absorbed_spec_closure).length;
      return `${fns} fns, ${absorbed} absorbed`;
    }
    return run.ullbc.state === "failed" ? "Failed" : "Blocked";
  })();

  const llbcSub = (() => {
    if (!run) return "Structured AST";
    if (run.llbc.state === "ready") {
      return `${run.llbc.data.functions.length} fns, ${run.llbc.data.types.length} types`;
    }
    return run.llbc.state === "failed" ? "Failed" : "Blocked";
  })();

  const whymlSub = (() => {
    if (!run) return "Expr + Logic Term";
    if (run.whyml.state === "ready") {
      const contracts = run.whyml.data.functions.reduce((s, f) => s + f.contracts.length, 0);
      return `${run.whyml.data.functions.length} defs, ${contracts} clauses`;
    }
    return run.whyml.state === "failed" ? "Unsupported / Error" : "Blocked";
  })();

  let verifyDot: "ready" | "unproved" | "failed" | "blocked" = outcomeStatus(run?.verify);
  const verifySub = (() => {
    if (!run) return "split_vc + Solvers";
    if (run.verify.state === "ready") {
      const v = run.verify.data;
      if (v.status === "aborted") {
        verifyDot = "failed";
        return "Why3 Aborted";
      }
      const allSubs = v.functions.flatMap((f) => f.subgoals);
      const proved = allSubs.filter((s) => isProofComplete(s.status)).length;
      if (v.status === "unproved") {
        verifyDot = "unproved";
        return `${proved}/${allSubs.length} VCs (${allSubs.length - proved} Stuck)`;
      }
      return `Proved ${proved}/${allSubs.length} VCs`;
    }
    return run.verify.state === "failed" ? "Prover Error" : "Blocked";
  })();

  const steps: {
    id: StageKind;
    title: string;
    sub: string;
    dot: "ready" | "unproved" | "failed" | "blocked";
  }[] = [
    { id: "source", title: "1. Macro Expand", sub: sourceSub, dot: outcomeStatus(run?.source) },
    { id: "mir", title: "2. spec_mir Split", sub: mirSub, dot: outcomeStatus(run?.mir) },
    { id: "ullbc", title: "3. ULLBC CFG", sub: ullbcSub, dot: outcomeStatus(run?.ullbc) },
    { id: "llbc", title: "4. Structured LLBC", sub: llbcSub, dot: outcomeStatus(run?.llbc) },
    { id: "whyml", title: "5. WhyML Tree", sub: whymlSub, dot: outcomeStatus(run?.whyml) },
    { id: "verify", title: "6. Why3 VCs", sub: verifySub, dot: verifyDot },
  ];

  return (
    <nav className="pipeline-rail" aria-label="Compilation pipeline stages">
      {steps.map((st, idx) => (
        <React.Fragment key={st.id}>
          {idx > 0 && <Arrow />}
          <button
            type="button"
            className={`stage-step ${activeStage === st.id ? "selected" : ""}`}
            onClick={() => onSelectStage(st.id)}
          >
            <div className="stage-step-top">
              <span className="stage-step-name">{st.title}</span>
              <span className={`status-dot ${st.dot}`} />
            </div>
            <span className="stage-step-sub">{st.sub}</span>
          </button>
        </React.Fragment>
      ))}
    </nav>
  );
}
