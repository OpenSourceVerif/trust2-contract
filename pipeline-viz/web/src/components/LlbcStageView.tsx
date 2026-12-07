import { useMemo, useState } from "react";
import {
  LlbcFunctionView,
  LlbcSpecView,
  LlbcStage,
  LlbcStmtNode,
  StageOutcome,
  TraceSpan,
} from "../types/pipeline";
import { formatSpanShort, spansOverlap } from "../utils/span";

interface LlbcStageViewProps {
  outcome: StageOutcome<LlbcStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
  activeAnchorId: number | null;
  onSelectAnchor: (anchorId: number | null) => void;
}

export function StmtTree({
  nodes,
  activeSpan,
  onSelectSpan,
  activeAnchorId = null,
  onSelectAnchor,
  root = false,
}: {
  nodes: LlbcStmtNode[];
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
  activeAnchorId?: number | null;
  onSelectAnchor?: (anchorId: number | null) => void;
  root?: boolean;
}) {
  return (
    <div className={root ? "ast-node-root" : "ast-node"}>
      {nodes.map((node, idx) => {
        const active = spansOverlap(node.span, activeSpan);
        switch (node.kind) {
          case "leaf":
            return (
              <div
                key={idx}
                className={`ast-row ${active ? "active" : ""}`}
                onClick={() => onSelectSpan(node.span)}
              >
                <span className="tag tag-neutral">{node.op}</span>
                <span>{node.text}</span>
                {node.span && (
                  <span style={{ marginLeft: "auto", color: "var(--ink-muted)", fontSize: 11 }}>
                    {formatSpanShort(node.span)}
                  </span>
                )}
              </div>
            );
          case "spec_op":
            return (
              <div
                key={idx}
                className={`ast-row ${active ? "active" : ""}`}
                onClick={() => onSelectSpan(node.span)}
              >
                <span className="tag tag-spec">{node.op}</span>
                <span>{node.text}</span>
                <span className="tag tag-neutral">SpecClosure#{node.spec_closure_id}</span>
              </div>
            );
          case "pcg_anchor": {
            const anchorSelected = activeAnchorId === node.anchor_id;
            return (
              <div
                key={idx}
                className={`ast-row pcg-anchor-row ${anchorSelected ? "anchor-selected" : ""}`}
                onClick={() => {
                  onSelectAnchor?.(node.anchor_id);
                  if (node.span) onSelectSpan(node.span);
                }}
              >
                <span className="tag tag-anchor">[{node.code}]</span>
                <span className="tag tag-neutral">{node.op}</span>
                <span style={{ color: "var(--anchor-ink)", fontWeight: 550 }}>{node.summary}</span>
                <span style={{ marginLeft: "auto", color: "var(--ink-muted)", fontSize: 11 }}>
                  {node.ullbc_origin}
                </span>
              </div>
            );
          }
          case "if":
            return (
              <div key={idx}>
                <div
                  className={`ast-row ${active ? "active" : ""}`}
                  onClick={() => onSelectSpan(node.span)}
                >
                  <span className="tag tag-host">if</span>
                  <span>{node.cond}</span>
                  {node.span && (
                    <span style={{ marginLeft: "auto", color: "var(--ink-muted)", fontSize: 11 }}>
                      {formatSpanShort(node.span)}
                    </span>
                  )}
                </div>
                <div className="ast-node">
                  <div style={{ color: "var(--ink-muted)", fontSize: 11, padding: "2px 6px" }}>
                    then
                  </div>
                  <StmtTree
                    nodes={node.then_body}
                    activeSpan={activeSpan}
                    onSelectSpan={onSelectSpan}
                    activeAnchorId={activeAnchorId}
                    onSelectAnchor={onSelectAnchor}
                  />
                  <div style={{ color: "var(--ink-muted)", fontSize: 11, padding: "2px 6px" }}>
                    else
                  </div>
                  <StmtTree
                    nodes={node.else_body}
                    activeSpan={activeSpan}
                    onSelectSpan={onSelectSpan}
                    activeAnchorId={activeAnchorId}
                    onSelectAnchor={onSelectAnchor}
                  />
                </div>
              </div>
            );
          case "switch":
            return (
              <div key={idx}>
                <div
                  className={`ast-row ${active ? "active" : ""}`}
                  onClick={() => onSelectSpan(node.span)}
                >
                  <span className="tag tag-host">switch</span>
                  <span>{node.scrutinee}</span>
                </div>
                <div className="ast-node">
                  {node.arms.map((arm, ai) => (
                    <div key={ai}>
                      <div style={{ color: "var(--ink-secondary)", fontSize: 11, padding: "2px 6px" }}>
                        arm {arm.label} =&gt;
                      </div>
                      <StmtTree
                        nodes={arm.body}
                        activeSpan={activeSpan}
                        onSelectSpan={onSelectSpan}
                        activeAnchorId={activeAnchorId}
                        onSelectAnchor={onSelectAnchor}
                      />
                    </div>
                  ))}
                </div>
              </div>
            );
          case "loop":
            return (
              <div key={idx}>
                <div
                  className={`ast-row ${active ? "active" : ""}`}
                  onClick={() => onSelectSpan(node.span)}
                >
                  <span className="tag tag-host">loop</span>
                </div>
                <StmtTree
                  nodes={node.body}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                  activeAnchorId={activeAnchorId}
                  onSelectAnchor={onSelectAnchor}
                />
              </div>
            );
        }
      })}
    </div>
  );
}

function SpecTreeSection({
  spec,
  activeSpan,
  onSelectSpan,
}: {
  spec: LlbcSpecView;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}) {
  return (
    <div>
      <div
        className="section-header"
        style={{ cursor: "pointer" }}
        onClick={() => onSelectSpan(spec.span)}
      >
        <span>
          <span className="tag tag-spec" style={{ marginRight: 8 }}>
            {spec.role}
          </span>
          {spec.id !== null && <span className="mono">#{spec.id}</span>}
        </span>
        <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
          {spec.captures.map((c, idx) => (
            <span key={idx} className="tag tag-neutral mono">
              _{c.spec_local} := {c.host_rvalue}
            </span>
          ))}
          <span className="mono">{formatSpanShort(spec.span)}</span>
        </div>
      </div>
      <div className="ast-tree">
        <StmtTree nodes={spec.body} activeSpan={activeSpan} onSelectSpan={onSelectSpan} root />
      </div>
    </div>
  );
}

export default function LlbcStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
  activeAnchorId,
  onSelectAnchor,
}: LlbcStageViewProps) {
  const [tab, setTab] = useState<"structured" | "types" | "pretty">("structured");
  const [showPcgAnchors, setShowPcgAnchors] = useState<boolean>(true);

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }
  if (outcome.state === "failed") {
    return <div className="empty-state">{outcome.error}</div>;
  }

  const data = outcome.data;
  const activeFn: LlbcFunctionView | null = useMemo(() => {
    if (data.functions.length === 0) return null;
    if (selectedFunId !== null) {
      const found = data.functions.find((f) => f.fun_id === selectedFunId);
      if (found) return found;
    }
    return data.functions[0];
  }, [data.functions, selectedFunId]);

  const displayedBody =
    activeFn && showPcgAnchors && activeFn.anchored_body
      ? activeFn.anchored_body
      : activeFn?.body ?? [];

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          {tab === "structured" && (
            <select
              className="fn-select"
              value={activeFn?.fun_id ?? ""}
              onChange={(e) => onSelectFunId(Number(e.target.value))}
            >
              {data.functions.map((f) => (
                <option key={f.fun_id} value={f.fun_id}>
                  {f.short_name} ({f.specs.length} specs)
                </option>
              ))}
            </select>
          )}

          <div className="segmented">
            <button
              type="button"
              className={tab === "structured" ? "active" : ""}
              onClick={() => setTab("structured")}
            >
              Structured Body &amp; Specs
            </button>
            <button
              type="button"
              className={tab === "types" ? "active" : ""}
              onClick={() => setTab("types")}
            >
              ADTs &amp; Type Invariants ({data.types.length})
            </button>
            <button
              type="button"
              className={tab === "pretty" ? "active" : ""}
              onClick={() => setTab("pretty")}
            >
              Charon LLBC Text
            </button>
          </div>

          {tab === "structured" && activeFn?.anchored_body && (
            <button
              type="button"
              className={`btn ${showPcgAnchors ? "btn-toggle-on" : ""}`}
              onClick={() => setShowPcgAnchors((v) => !v)}
            >
              {showPcgAnchors ? "PCG Anchors On" : "PCG Anchors Off"}
            </button>
          )}
        </div>

        {activeFn && tab === "structured" && (
          <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
            {activeFn.signature}
          </span>
        )}
      </div>

      <div className="pane-scroll">
        {tab === "structured" && activeFn && (
          <div className="dual-columns">
            <section>
              <div className="section-header">
                <span>Structured Host Body (R + PCG Placements)</span>
                <span className="tag tag-host">{activeFn.locals.length} locals</span>
              </div>
              <div className="ast-tree">
                <StmtTree
                  nodes={displayedBody}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                  activeAnchorId={activeAnchorId}
                  onSelectAnchor={onSelectAnchor}
                  root
                />
              </div>
            </section>
            <section>
              <div className="section-header">
                <span>Structured Specifications (S: FunSpecs &amp; Inline)</span>
                <span className="tag tag-spec">{activeFn.specs.length} closures</span>
              </div>
              {activeFn.specs.length === 0 ? (
                <div className="empty-state">No specifications attached to `{activeFn.short_name}`.</div>
              ) : (
                activeFn.specs.map((sp, idx) => (
                  <SpecTreeSection
                    key={idx}
                    spec={sp}
                    activeSpan={activeSpan}
                    onSelectSpan={onSelectSpan}
                  />
                ))
              )}
            </section>
          </div>
        )}

        {tab === "types" && (
          <div>
            {data.types.length === 0 ? (
              <div className="empty-state">No local type declarations in this crate.</div>
            ) : (
              data.types.map((ty) => (
                <div key={ty.type_id}>
                  <div
                    className="section-header"
                    style={{ cursor: "pointer" }}
                    onClick={() => onSelectSpan(ty.span)}
                  >
                    <span className="mono">type {ty.name}</span>
                    <div style={{ display: "flex", gap: 8 }}>
                      <span className="tag tag-spec">{ty.invariants.length} invariants</span>
                      <span className="mono">{formatSpanShort(ty.span)}</span>
                    </div>
                  </div>
                  <pre className="formula-block" style={{ margin: "10px 14px" }}>
                    {ty.pretty}
                  </pre>
                  {ty.invariants.map((inv, idx) => (
                    <SpecTreeSection
                      key={idx}
                      spec={inv}
                      activeSpan={activeSpan}
                      onSelectSpan={onSelectSpan}
                    />
                  ))}
                </div>
              ))
            )}
          </div>
        )}

        {tab === "pretty" && (
          <pre className="formula-block" style={{ margin: 14 }}>
            {data.pretty_text}
          </pre>
        )}
      </div>
    </>
  );
}
