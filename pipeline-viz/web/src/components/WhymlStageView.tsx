import { useMemo, useState } from "react";
import {
  StageOutcome,
  TraceSpan,
  WhymlAstNode,
  WhymlFunctionView,
  WhymlStage,
} from "../types/pipeline";
import { formatSpanShort, spansOverlap } from "../utils/span";

interface WhymlStageViewProps {
  outcome: StageOutcome<WhymlStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}

function WhymlTree({
  node,
  activeSpan,
  onSelectSpan,
  root = false,
}: {
  node: WhymlAstNode;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
  root?: boolean;
}) {
  const active = spansOverlap(node.span, activeSpan);
  const explAttr = node.attrs.find((a) => a.startsWith("expl:"));

  return (
    <div className={root ? "ast-node-root" : "ast-node"}>
      <div
        className={`ast-row ${active ? "active" : ""}`}
        onClick={() => node.span && onSelectSpan(node.span)}
      >
        <span className={`tag ${node.domain === "term" ? "tag-spec" : "tag-host"}`}>
          {node.kind}
        </span>
        <span>{node.label}</span>
        {explAttr && <span className="tag tag-anchor">@{explAttr}</span>}
        {node.span && (
          <span style={{ marginLeft: "auto", color: "var(--ink-muted)", fontSize: 11 }}>
            {formatSpanShort(node.span)}
          </span>
        )}
      </div>
      {node.children.map((ch, idx) => (
        <WhymlTree
          key={idx}
          node={ch}
          activeSpan={activeSpan}
          onSelectSpan={onSelectSpan}
        />
      ))}
    </div>
  );
}

// Parse `[#"..." bl bc el ec]` on a `.mlw` line so clicking `.mlw` jumps back to Rust!
function extractMlwLineSpan(line: string): TraceSpan | null {
  const m = line.match(/\[#"([^"]+\.rs)"\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\]/);
  if (!m) return null;
  return {
    file: "src/lib.rs",
    beg: { line: Number(m[2]), col: Number(m[3]) },
    end: { line: Number(m[4]), col: Number(m[5]) },
  };
}

export default function WhymlStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
}: WhymlStageViewProps) {
  const [tab, setTab] = useState<"ast" | "mlw">("ast");

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }
  if (outcome.state === "failed") {
    return (
      <div className="diag-banner" style={{ borderBottom: "none" }}>
        <div style={{ fontWeight: 600 }}>LLBC to WhyML Translation Boundary</div>
        <pre>{outcome.error}</pre>
      </div>
    );
  }

  const data = outcome.data;
  const activeFn: WhymlFunctionView | null = useMemo(() => {
    if (data.functions.length === 0) return null;
    if (selectedFunId !== null) {
      const found = data.functions.find((f) => f.fun_id === selectedFunId);
      if (found) return found;
    }
    return data.functions[0];
  }, [data.functions, selectedFunId]);

  const mlwLines = useMemo(() => data.mlw_source.split("\n"), [data.mlw_source]);

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          {tab === "ast" && (
            <select
              className="fn-select"
              value={activeFn?.whyml_name ?? ""}
              onChange={(e) => {
                const found = data.functions.find((f) => f.whyml_name === e.target.value);
                if (found && found.fun_id !== null) onSelectFunId(found.fun_id);
              }}
            >
              {data.functions.map((f) => (
                <option key={f.whyml_name} value={f.whyml_name}>
                  let {f.whyml_name} {f.rust_name ? `(${f.rust_name})` : ""}
                </option>
              ))}
            </select>
          )}

          <div className="segmented">
            <button
              type="button"
              className={tab === "ast" ? "active" : ""}
              onClick={() => setTab("ast")}
            >
              Dual-Mode Ptree (`Term` + `Expr`)
            </button>
            <button
              type="button"
              className={tab === "mlw" ? "active" : ""}
              onClick={() => setTab("mlw")}
            >
              Annotated `.mlw` Source
            </button>
          </div>
        </div>

        {activeFn && tab === "ast" && (
          <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
            let {activeFn.whyml_name} {activeFn.params.join(" ")} : {activeFn.ret_type}
          </span>
        )}
      </div>

      <div className="pane-scroll">
        {tab === "ast" && activeFn && (
          <div className="dual-columns">
            <section>
              <div className="section-header">
                <span>Contract Clauses (Pure `Term` Domain)</span>
                <span className="tag tag-spec">{activeFn.contracts.length} clauses</span>
              </div>
              {activeFn.contracts.length === 0 ? (
                <div className="empty-state">No `requires` or `returns` clauses.</div>
              ) : (
                activeFn.contracts.map((cl, idx) => (
                  <div key={idx}>
                    <div
                      className="section-header"
                      style={{ background: "transparent", cursor: "pointer" }}
                      onClick={() => onSelectSpan(cl.span)}
                    >
                      <span className="mono">
                        {cl.kind} {cl.binder ? `{ ${cl.binder} -> ... }` : "{ ... }"}
                      </span>
                      <div style={{ display: "flex", gap: 6 }}>
                        {cl.explanation && (
                          <span className="tag tag-anchor">{cl.explanation}</span>
                        )}
                        <span className="mono">{formatSpanShort(cl.span)}</span>
                      </div>
                    </div>
                    <div className="ast-tree">
                      <WhymlTree
                        node={cl.term}
                        activeSpan={activeSpan}
                        onSelectSpan={onSelectSpan}
                        root
                      />
                    </div>
                  </div>
                ))
              )}
            </section>

            <section>
              <div className="section-header">
                <span>Program Body (Imperative `Expr` Domain with `ref` & Exceptions)</span>
                <span className="tag tag-host">WhyML Expr</span>
              </div>
              {activeFn.body ? (
                <div className="ast-tree">
                  <WhymlTree
                    node={activeFn.body}
                    activeSpan={activeSpan}
                    onSelectSpan={onSelectSpan}
                    root
                  />
                </div>
              ) : (
                <div className="empty-state">Abstract `val` declaration (no body).</div>
              )}
            </section>
          </div>
        )}

        {tab === "mlw" && (
          <div className="source-lines">
            {mlwLines.map((ln, idx) => {
              const span = extractMlwLineSpan(ln);
              const linked = spansOverlap(span, activeSpan);
              return (
                <div
                  key={idx}
                  className={`source-line ${linked ? "linked" : ""}`}
                  onClick={() => span && onSelectSpan(span)}
                >
                  <span className="line-num">{idx + 1}</span>
                  <span className="line-code">{ln || " "}</span>
                  <span className="line-badges">
                    {span && <span className="tag tag-neutral">{formatSpanShort(span)}</span>}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </>
  );
}
