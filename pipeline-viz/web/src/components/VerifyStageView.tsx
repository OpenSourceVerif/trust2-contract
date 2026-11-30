import { useMemo, useState } from "react";
import {
  LinkedFunctionVc,
  ProofNode,
  StageOutcome,
  TraceSpan,
  VcSubgoal,
  VerifyStage,
} from "../types/pipeline";
import {
  formatSpanShort,
  isProofComplete,
  spansOverlap,
  summarizeProofProver,
} from "../utils/span";

interface VerifyStageViewProps {
  outcome: StageOutcome<VerifyStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}

function ProofTreeRender({ node }: { node: ProofNode }) {
  switch (node.kind) {
    case "proved":
    case "proved_by_parent":
      return (
        <span className="tag tag-ok">
          Proved by {node.prover} ({Math.round(node.time_secs * 1000)}ms)
        </span>
      );
    case "stuck":
      return <span className="tag tag-err">Stuck (unproved)</span>;
    case "tactic":
      return (
        <div className="ast-node" style={{ marginTop: 4 }}>
          <div>
            <span className="tag tag-neutral">tactic: {node.tactic}</span>
          </div>
          {node.children.map((ch, idx) => (
            <div key={idx} style={{ marginTop: 4 }}>
              <ProofTreeRender node={ch} />
            </div>
          ))}
        </div>
      );
  }
}

export default function VerifyStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
}: VerifyStageViewProps) {
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [onlyStuck, setOnlyStuck] = useState(false);

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }
  if (outcome.state === "failed") {
    return <div className="empty-state">{outcome.error}</div>;
  }

  const data = outcome.data;
  if (data.status === "aborted") {
    return (
      <div className="diag-banner" style={{ borderBottom: "none" }}>
        <div style={{ fontWeight: 600 }}>Why3 exited before proving ({Math.round(data.elapsed_secs * 1000)}ms)</div>
        <pre>{data.log}</pre>
      </div>
    );
  }

  const flatItems = useMemo(() => {
    const items: { fn: LinkedFunctionVc; sub: VcSubgoal; key: string; proved: boolean }[] = [];
    for (const fn of data.functions) {
      for (const sub of fn.subgoals) {
        const proved = isProofComplete(sub.status);
        if (onlyStuck && proved) continue;
        items.push({
          fn,
          sub,
          key: `${fn.whyml_name}#${sub.index}`,
          proved,
        });
      }
    }
    return items;
  }, [data.functions, onlyStuck]);

  const activeItem = useMemo(() => {
    if (flatItems.length === 0) return null;
    if (selectedKey) {
      const byKey = flatItems.find((it) => it.key === selectedKey);
      if (byKey) return byKey;
    }
    if (activeSpan) {
      const bySpan = flatItems.find((it) => spansOverlap(it.sub.span, activeSpan));
      if (bySpan) return bySpan;
    }
    if (selectedFunId !== null) {
      const byFn = flatItems.find((it) => it.fn.fun_id === selectedFunId);
      if (byFn) return byFn;
    }
    return flatItems.find((it) => !it.proved) ?? flatItems[0];
  }, [flatItems, selectedKey, activeSpan, selectedFunId]);

  const totalStuck = data.functions
    .flatMap((f) => f.subgoals)
    .filter((s) => !isProofComplete(s.status)).length;

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          <span className={`tag ${data.status === "verified" ? "tag-ok" : "tag-err"}`}>
            {data.status === "verified" ? "Crate Verified" : `${totalStuck} Stuck Obligation(s)`}
          </span>
          <span style={{ color: "var(--ink-secondary)", fontSize: 12 }}>
            Solver time: {(data.elapsed_secs * 1000).toFixed(0)}ms
          </span>
        </div>

        {totalStuck > 0 && (
          <div className="segmented">
            <button
              type="button"
              className={!onlyStuck ? "active" : ""}
              onClick={() => setOnlyStuck(false)}
            >
              All VCs
            </button>
            <button
              type="button"
              className={onlyStuck ? "active" : ""}
              onClick={() => setOnlyStuck(true)}
            >
              Stuck Only ({totalStuck})
            </button>
          </div>
        )}
      </div>

      <div className="pane-scroll">
        {flatItems.length === 0 ? (
          <div className="empty-state">No verification conditions generated.</div>
        ) : (
          <div className="vc-layout">
            <div className="vc-list">
              {flatItems.map((it) => {
                const isSelected = activeItem?.key === it.key;
                return (
                  <div
                    key={it.key}
                    className={`vc-item ${isSelected ? "active" : ""}`}
                    onClick={() => {
                      setSelectedKey(it.key);
                      if (it.fn.fun_id !== null) onSelectFunId(it.fn.fun_id);
                      if (it.sub.span) onSelectSpan(it.sub.span);
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                      <span className="mono" style={{ fontWeight: 600 }}>
                        {it.fn.rust_name ?? it.fn.whyml_name} #{it.sub.index}
                      </span>
                      <span className={`tag ${it.proved ? "tag-ok" : "tag-err"}`}>
                        {summarizeProofProver(it.sub.status)}
                      </span>
                    </div>
                    <div style={{ display: "flex", justifyContent: "space-between", color: "var(--ink-secondary)", fontSize: 12 }}>
                      <span>{it.sub.explanation}</span>
                      <span className="mono">{formatSpanShort(it.sub.span)}</span>
                    </div>
                  </div>
                );
              })}
            </div>

            {activeItem && (
              <div className="vc-detail">
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline", marginBottom: 10 }}>
                  <div>
                    <span style={{ fontSize: 15, fontWeight: 650 }}>
                      {activeItem.fn.rust_name ?? activeItem.fn.whyml_name}
                    </span>
                    <span className="tag tag-anchor" style={{ marginLeft: 10 }}>
                      {activeItem.sub.explanation}
                    </span>
                  </div>
                  {activeItem.sub.span && (
                    <button
                      type="button"
                      className="btn mono"
                      onClick={() => onSelectSpan(activeItem.sub.span)}
                    >
                      Source {formatSpanShort(activeItem.sub.span)}
                    </button>
                  )}
                </div>

                <div style={{ marginBottom: 14 }}>
                  <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--ink-secondary)", marginBottom: 4 }}>
                    Proof Certificate (`why3find`)
                  </div>
                  <ProofTreeRender node={activeItem.sub.status} />
                </div>

                <div>
                  <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--ink-secondary)" }}>
                    Goal Formula (`split_vc` #{activeItem.sub.index})
                  </div>
                  <pre className="formula-block">{activeItem.sub.goal}</pre>
                </div>

                {activeItem.sub.context && (
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--ink-secondary)" }}>
                      Local Hypotheses & Program State Context
                    </div>
                    <pre className="formula-block">{activeItem.sub.context}</pre>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    </>
  );
}
