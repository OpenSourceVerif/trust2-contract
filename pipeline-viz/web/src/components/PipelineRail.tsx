import React, { useState } from "react";
import { PipelineRun, StageKind, StageOutcome } from "../types/pipeline";
import { isProofComplete } from "../utils/span";

interface PipelineRailProps {
  run: PipelineRun | null;
  activeStage: StageKind;
  onSelectStage: (stage: StageKind) => void;
}

type DotTone = "ready" | "unproved" | "failed" | "blocked";

function outcomeStatus<T>(outcome: StageOutcome<T> | undefined): DotTone {
  if (!outcome) return "blocked";
  return outcome.state;
}

function dotFill(dot: DotTone): string {
  switch (dot) {
    case "ready":
      return "#15803d";
    case "unproved":
    case "failed":
      return "#be123c";
    case "blocked":
      return "#cbd5e1";
  }
}

function Arrow() {
  return (
    <div className="rail-connector" aria-hidden="true">
      <svg width="14" height="12" viewBox="0 0 14 12" fill="none">
        <path
          d="M1 6h11M8.5 2.5L12 6l-3.5 3.5"
          stroke="currentColor"
          strokeWidth="1.4"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    </div>
  );
}

interface MapNodeSpec {
  key: string;
  stage: StageKind;
  x: number;
  y: number;
  w: number;
  h: number;
  badge: string;
  tone: "host" | "spec" | "anchor" | "neutral";
  title: string;
  sub: string;
  dot: DotTone;
}

function toneColors(
  tone: MapNodeSpec["tone"],
  selected: boolean
): { fill: string; stroke: string; badgeBg: string; badgeInk: string } {
  if (selected) {
    switch (tone) {
      case "spec":
        return {
          fill: "#ccfbf1",
          stroke: "#0f766e",
          badgeBg: "#0f766e",
          badgeInk: "#ffffff",
        };
      case "anchor":
        return {
          fill: "#fef3c7",
          stroke: "#d97706",
          badgeBg: "#b45309",
          badgeInk: "#ffffff",
        };
      default:
        return {
          fill: "#dbeafe",
          stroke: "#1d4ed8",
          badgeBg: "#1d4ed8",
          badgeInk: "#ffffff",
        };
    }
  }
  switch (tone) {
    case "host":
      return {
        fill: "#ffffff",
        stroke: "#bfdbfe",
        badgeBg: "#eff6ff",
        badgeInk: "#1d4ed8",
      };
    case "spec":
      return {
        fill: "#ffffff",
        stroke: "#99f6e4",
        badgeBg: "#f0fdfa",
        badgeInk: "#0f766e",
      };
    case "anchor":
      return {
        fill: "#fffdf7",
        stroke: "#fcd34d",
        badgeBg: "#fffbeb",
        badgeInk: "#92400e",
      };
    case "neutral":
      return {
        fill: "#ffffff",
        stroke: "#cbd5e1",
        badgeBg: "#f1f5f9",
        badgeInk: "#475569",
      };
  }
}

export default function PipelineRail({
  run,
  activeStage,
  onSelectStage,
}: PipelineRailProps) {
  const [showRoadmap, setShowRoadmap] = useState<boolean>(false);

  const sourceSub = (() => {
    if (!run) return "Rust + Contracts";
    if (run.source.state === "ready") {
      return run.source.data.expanded_rust
        ? `Expanded (${run.source.duration_ms}ms)`
        : "Surface Rust";
    }
    if (run.source.state === "failed") return "Syntax Error";
    return "Pending";
  })();

  const mirHostSub = (() => {
    if (!run) return "Erased host + borrowck";
    if (run.mir.state === "ready") {
      const hosts = run.mir.data.host_bodies.length;
      return `${hosts} host fns + NLL loans`;
    }
    if (run.mir.state === "failed") {
      return run.mir.partial ? "Legality Error" : "rustc Error";
    }
    return "Blocked";
  })();

  const mirSpecSub = (() => {
    if (!run) return "Pure spec bypass";
    if (run.mir.state === "ready") {
      const sites = run.mir.data.host_bodies.reduce((acc, h) => acc + h.sites.length, 0);
      return `${run.mir.data.spec_bodies.length} specs, ${sites} sites`;
    }
    if (run.mir.state === "failed") return "Aborted";
    return "Blocked";
  })();

  const mirSub = (() => {
    if (!run) return "R: borrowck | S: bypass";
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
    if (!run) return "collect_specs + {bw}";
    if (run.ullbc.state === "ready") {
      const hostFns = run.ullbc.data.functions.filter((f) => !f.absorbed_spec_closure);
      const loans = hostFns.reduce(
        (acc, f) =>
          acc +
          (f.final_cfg?.borrowck?.status === "adapted"
            ? f.final_cfg.borrowck.loans.length
            : 0),
        0
      );
      return loans > 0 ? `${hostFns.length} fns, ${loans} loans` : `${hostFns.length} fns`;
    }
    return run.ullbc.state === "failed" ? "Failed" : "Blocked";
  })();

  const pcgSub = (() => {
    if (!run) return "4-Phase + Anchors";
    if (run.pcg.state === "ready") {
      const analyzed = run.pcg.data.functions.filter((f) => f.status === "analyzed");
      const anchors = analyzed.reduce(
        (acc, f) => acc + (f.status === "analyzed" ? f.data.anchors.length : 0),
        0
      );
      return `${analyzed.length}/${run.pcg.data.functions.length} fns, ${anchors} anchors`;
    }
    return run.pcg.state === "failed" ? "PCG Error" : "Blocked";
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
      const contracts = run.whyml.data.functions.reduce(
        (s, f) => s + f.contracts.length,
        0
      );
      return `${run.whyml.data.functions.length} defs, ${contracts} clauses`;
    }
    return run.whyml.state === "failed" ? "Unsupported / Error" : "Blocked";
  })();

  let verifyDot: DotTone = outcomeStatus(run?.verify);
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
        if (!allSubs.length) return "Unproved · no split VC details";
        if (proved === allSubs.length) return "Unproved · incomplete VC details";
        return `Unproved · ${allSubs.length - proved} of ${allSubs.length} VCs stuck`;
      }
      if (!allSubs.length) return "Verified · no split VC details";
      return `Proved ${proved}/${allSubs.length} VCs`;
    }
    return run.verify.state === "failed" ? "Prover Error" : "Blocked";
  })();

  const steps: {
    id: StageKind;
    track: string;
    trackTone: "host" | "spec" | "anchor" | "neutral";
    title: string;
    sub: string;
    dot: DotTone;
  }[] = [
    {
      id: "source",
      track: "R+S",
      trackTone: "neutral",
      title: "1. Macro Expand",
      sub: sourceSub,
      dot: outcomeStatus(run?.source),
    },
    {
      id: "mir",
      track: "R | S",
      trackTone: "spec",
      title: "2. spec_mir Split",
      sub: mirSub,
      dot: outcomeStatus(run?.mir),
    },
    {
      id: "ullbc",
      track: "CFG",
      trackTone: "host",
      title: "3. ULLBC + Borrows",
      sub: ullbcSub,
      dot: outcomeStatus(run?.ullbc),
    },
    {
      id: "pcg",
      track: "PCG",
      trackTone: "anchor",
      title: "4. ULLBC-PCG",
      sub: pcgSub,
      dot: outcomeStatus(run?.pcg),
    },
    {
      id: "llbc",
      track: "AST",
      trackTone: "host",
      title: "5. Structured LLBC",
      sub: llbcSub,
      dot: outcomeStatus(run?.llbc),
    },
    {
      id: "whyml",
      track: "MLW",
      trackTone: "neutral",
      title: "6. WhyML Tree",
      sub: whymlSub,
      dot: outcomeStatus(run?.whyml),
    },
    {
      id: "verify",
      track: "SMT",
      trackTone: "spec",
      title: "7. Why3 VCs",
      sub: verifySub,
      dot: verifyDot,
    },
  ];

  const mapNodes: MapNodeSpec[] = [
    {
      key: "source",
      stage: "source",
      x: 12,
      y: 38,
      w: 136,
      h: 50,
      badge: "R+S",
      tone: "neutral",
      title: "1. Rust + Specs",
      sub: sourceSub,
      dot: outcomeStatus(run?.source),
    },
    {
      key: "mir-r",
      stage: "mir",
      x: 184,
      y: 10,
      w: 168,
      h: 46,
      badge: "R",
      tone: "host",
      title: "2a. mir_borrowck",
      sub: mirHostSub,
      dot: outcomeStatus(run?.mir),
    },
    {
      key: "mir-s",
      stage: "mir",
      x: 184,
      y: 72,
      w: 168,
      h: 46,
      badge: "S",
      tone: "spec",
      title: "2b. spec_mir Bypass",
      sub: mirSpecSub,
      dot: outcomeStatus(run?.mir),
    },
    {
      key: "ullbc",
      stage: "ullbc",
      x: 390,
      y: 36,
      w: 176,
      h: 52,
      badge: "CFG",
      tone: "host",
      title: "3. ULLBC + Borrows",
      sub: ullbcSub,
      dot: outcomeStatus(run?.ullbc),
    },
    {
      key: "pcg",
      stage: "pcg",
      x: 466,
      y: 104,
      w: 222,
      h: 46,
      badge: "PCG",
      tone: "anchor",
      title: "4. ULLBC-PCG Solver Loop",
      sub: pcgSub,
      dot: outcomeStatus(run?.pcg),
    },
    {
      key: "llbc",
      stage: "llbc",
      x: 734,
      y: 36,
      w: 152,
      h: 52,
      badge: "AST",
      tone: "host",
      title: "5. Structured LLBC",
      sub: llbcSub,
      dot: outcomeStatus(run?.llbc),
    },
    {
      key: "whyml",
      stage: "whyml",
      x: 908,
      y: 36,
      w: 116,
      h: 52,
      badge: "MLW",
      tone: "neutral",
      title: "6. WhyML",
      sub: whymlSub,
      dot: outcomeStatus(run?.whyml),
    },
    {
      key: "verify",
      stage: "verify",
      x: 1046,
      y: 36,
      w: 122,
      h: 52,
      badge: "SMT",
      tone: "spec",
      title: "7. Why3 VCs",
      sub: verifySub,
      dot: verifyDot,
    },
  ];

  return (
    <div className="pipeline-rail-wrap">
      <nav className="pipeline-rail" aria-label="Compilation pipeline stages">
        <div className="pipeline-rail-steps">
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
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                    <span className={`rail-track-pill tone-${st.trackTone}`}>
                      {st.track}
                    </span>
                    <span className={`status-dot ${st.dot}`} />
                  </div>
                </div>
                <span className="stage-step-sub">{st.sub}</span>
              </button>
            </React.Fragment>
          ))}
        </div>

        <div className="rail-right-tools">
          <button
            type="button"
            className={`btn ${showRoadmap ? "btn-toggle-on" : ""}`}
            style={{ height: 28, padding: "0 10px", fontSize: 11.5 }}
            onClick={() => setShowRoadmap((v) => !v)}
          >
            {showRoadmap ? "Hide Dataflow Map" : "Dataflow Map"}
          </button>
        </div>
      </nav>

      {showRoadmap && (
        <div className="roadmap-panel">
          <svg
            className="roadmap-svg"
            viewBox="0 0 1180 158"
            role="img"
            aria-label="Dual-Track Split-Reunite and ULLBC-PCG Dataflow Topology"
          >
            <defs>
              <marker
                id="rm-arrow-host"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1 L 10 5 L 0 9 z" fill="#2563eb" />
              </marker>
              <marker
                id="rm-arrow-spec"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1 L 10 5 L 0 9 z" fill="#0f766e" />
              </marker>
              <marker
                id="rm-arrow-pcg"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1 L 10 5 L 0 9 z" fill="#d97706" />
              </marker>
              <marker
                id="rm-arrow-neutral"
                viewBox="0 0 10 10"
                refX="8"
                refY="5"
                markerWidth="6"
                markerHeight="6"
                orient="auto-start-reverse"
              >
                <path d="M 0 1 L 10 5 L 0 9 z" fill="#64748b" />
              </marker>
            </defs>

            {/* Split: Source -> R (mir_borrowck) and S (spec_mir bypass) */}
            <path
              d="M 148 56 C 164 56, 166 33, 184 33"
              fill="none"
              stroke="#2563eb"
              strokeWidth="1.6"
              markerEnd="url(#rm-arrow-host)"
            />
            <path
              d="M 148 70 C 164 70, 166 95, 184 95"
              fill="none"
              stroke="#0f766e"
              strokeWidth="1.6"
              strokeDasharray="4 2"
              markerEnd="url(#rm-arrow-spec)"
            />

            {/* Reunite: R + S -> Charon ULLBC */}
            <path
              d="M 352 33 C 370 33, 372 54, 390 54"
              fill="none"
              stroke="#2563eb"
              strokeWidth="1.6"
              markerEnd="url(#rm-arrow-host)"
            />
            <path
              d="M 352 95 C 370 95, 372 70, 390 70"
              fill="none"
              stroke="#0f766e"
              strokeWidth="1.6"
              strokeDasharray="4 2"
              markerEnd="url(#rm-arrow-spec)"
            />

            {/* Main Trunk: ULLBC -> Structured LLBC (ullbc_to_llbc) */}
            <path
              d="M 566 62 L 734 62"
              fill="none"
              stroke="#2563eb"
              strokeWidth="1.7"
              markerEnd="url(#rm-arrow-host)"
            />
            <text
              x={646}
              y={53}
              textAnchor="middle"
              fontSize="10"
              fontWeight={600}
              fontFamily="var(--font-mono)"
              fill="#1d4ed8"
            >
              ullbc_to_llbc
            </text>

            {/* Bottom Loop: ULLBC -> ULLBC-PCG -> Synthesized Anchors into Trunk */}
            <path
              d="M 432 88 L 432 127 L 466 127"
              fill="none"
              stroke="#d97706"
              strokeWidth="1.6"
              markerEnd="url(#rm-arrow-pcg)"
            />
            <path
              d="M 688 127 L 710 127 L 710 64"
              fill="none"
              stroke="#d97706"
              strokeWidth="1.6"
              strokeDasharray="4 2"
              markerEnd="url(#rm-arrow-pcg)"
            />
            <text
              x={706}
              y={98}
              textAnchor="end"
              fontSize="9.5"
              fontWeight={600}
              fontFamily="var(--font-mono)"
              fill="#b45309"
            >
              +[A..Z]
            </text>

            {/* Backend: LLBC -> WhyML -> Why3 VCs */}
            <path
              d="M 886 62 L 908 62"
              fill="none"
              stroke="#64748b"
              strokeWidth="1.5"
              markerEnd="url(#rm-arrow-neutral)"
            />
            <path
              d="M 1024 62 L 1046 62"
              fill="none"
              stroke="#0f766e"
              strokeWidth="1.6"
              markerEnd="url(#rm-arrow-spec)"
            />

            {mapNodes.map((nd) => {
              const selected = activeStage === nd.stage;
              const pal = toneColors(nd.tone, selected);
              const badgeW = nd.badge.length * 6.5 + 10;
              return (
                <g
                  key={nd.key}
                  className="roadmap-node"
                  transform={`translate(${nd.x}, ${nd.y})`}
                  onClick={() => onSelectStage(nd.stage)}
                >
                  <rect
                    width={nd.w}
                    height={nd.h}
                    rx={6}
                    fill={pal.fill}
                    stroke={pal.stroke}
                    strokeWidth={selected ? 1.8 : 1.2}
                  />
                  <rect
                    x={8}
                    y={8}
                    width={badgeW}
                    height={15}
                    rx={3}
                    fill={pal.badgeBg}
                  />
                  <text
                    x={8 + badgeW / 2}
                    y={19}
                    textAnchor="middle"
                    fontSize="9.5"
                    fontWeight={700}
                    fontFamily="var(--font-mono)"
                    fill={pal.badgeInk}
                  >
                    {nd.badge}
                  </text>
                  <text
                    x={13 + badgeW}
                    y={19}
                    fontSize="11.5"
                    fontWeight={650}
                    fill="#141b24"
                  >
                    {nd.title}
                  </text>
                  <circle
                    cx={nd.w - 11}
                    cy={15.5}
                    r={3.5}
                    fill={dotFill(nd.dot)}
                  />
                  <text
                    x={10}
                    y={37}
                    fontSize="10.5"
                    fontFamily="var(--font-mono)"
                    fill="#465362"
                  >
                    {nd.sub}
                  </text>
                </g>
              );
            })}
          </svg>
        </div>
      )}
    </div>
  );
}
