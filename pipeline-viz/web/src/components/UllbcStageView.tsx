import { useMemo, useState } from "react";
import { StageOutcome, TraceSpan, UllbcFunctionView, UllbcStage } from "../types/pipeline";
import { formatSpanShort, spansOverlap } from "../utils/span";
import CfgCanvas, { ullbcBlocksToRender } from "./CfgCanvas";

interface UllbcStageViewProps {
  outcome: StageOutcome<UllbcStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}

export default function UllbcStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
}: UllbcStageViewProps) {
  const [viewMode, setViewMode] = useState<"final" | "compare" | "specs" | "pretty">("compare");

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }
  if (outcome.state === "failed") {
    return <div className="empty-state">{outcome.error}</div>;
  }

  const data = outcome.data;
  const hostFns = useMemo(
    () => data.functions.filter((f) => !f.absorbed_spec_closure),
    [data.functions]
  );

  const activeFn: UllbcFunctionView | null = useMemo(() => {
    if (data.functions.length === 0) return null;
    if (selectedFunId !== null) {
      const found = data.functions.find((f) => f.fun_id === selectedFunId);
      if (found) return found;
    }
    return hostFns[0] ?? data.functions[0];
  }, [data.functions, hostFns, selectedFunId]);

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          <select
            className="fn-select"
            value={activeFn?.fun_id ?? ""}
            onChange={(e) => onSelectFunId(Number(e.target.value))}
          >
            {data.functions.map((f) => (
              <option key={f.fun_id} value={f.fun_id}>
                {f.short_name} {f.absorbed_spec_closure ? "(absorbed closure)" : ""}
              </option>
            ))}
          </select>

          <div className="segmented">
            <button
              type="button"
              className={viewMode === "compare" ? "active" : ""}
              onClick={() => setViewMode("compare")}
            >
              Initial vs Final CFG
            </button>
            <button
              type="button"
              className={viewMode === "final" ? "active" : ""}
              onClick={() => setViewMode("final")}
            >
              Final CFG + Locals
            </button>
            <button
              type="button"
              className={viewMode === "specs" ? "active" : ""}
              onClick={() => setViewMode("specs")}
            >
              Collected Specs ({activeFn?.specs.length ?? 0})
            </button>
            <button
              type="button"
              className={viewMode === "pretty" ? "active" : ""}
              onClick={() => setViewMode("pretty")}
            >
              Text Dump
            </button>
          </div>
        </div>

        {activeFn && (
          <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
            {activeFn.signature}
          </span>
        )}
      </div>

      <div className="pane-scroll">
        {viewMode === "compare" && activeFn && (
          <div className="dual-columns">
            <section>
              <div className="section-header">
                <span>Initial ULLBC (raw MIR translation)</span>
                <span className="tag tag-neutral">
                  {activeFn.initial_cfg?.blocks.length ?? 0} blocks
                </span>
              </div>
              {activeFn.initial_cfg ? (
                <CfgCanvas
                  blocks={ullbcBlocksToRender(activeFn.initial_cfg.blocks)}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                />
              ) : (
                <div className="empty-state">Not present in initial ULLBC.</div>
              )}
            </section>
            <section>
              <div className="section-header">
                <span>Final ULLBC (post `collect_specs` & resugaring)</span>
                <span className="tag tag-host">
                  {activeFn.final_cfg?.blocks.length ?? 0} blocks
                </span>
              </div>
              {activeFn.final_cfg ? (
                <CfgCanvas
                  blocks={ullbcBlocksToRender(activeFn.final_cfg.blocks)}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                />
              ) : (
                <div className="empty-state">
                  Closure item absorbed into `SpecClosure` by `collect_specs`.
                </div>
              )}
            </section>
          </div>
        )}

        {viewMode === "final" && activeFn && (
          <div>
            {activeFn.final_cfg ? (
              <>
                <CfgCanvas
                  blocks={ullbcBlocksToRender(activeFn.final_cfg.blocks)}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                />
                <div className="section-header">
                  <span>Final ULLBC Locals ({activeFn.final_cfg.locals.length})</span>
                </div>
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Slot</th>
                      <th>Role</th>
                      <th>Name</th>
                      <th>Type</th>
                      <th>Span</th>
                    </tr>
                  </thead>
                  <tbody>
                    {activeFn.final_cfg.locals.map((loc) => (
                      <tr
                        key={loc.index}
                        className={`clickable ${spansOverlap(loc.span, activeSpan) ? "active-row" : ""}`}
                        onClick={() => onSelectSpan(loc.span)}
                      >
                        <td className="mono">_{loc.index}</td>
                        <td>
                          <span className="tag tag-neutral">{loc.role}</span>
                        </td>
                        <td className="mono">{loc.name ?? "—"}</td>
                        <td className="mono">{loc.ty}</td>
                        <td className="mono">{formatSpanShort(loc.span)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </>
            ) : (
              <div className="empty-state">Absorbed into parent specification closure.</div>
            )}
          </div>
        )}

        {viewMode === "specs" && activeFn && (
          <div>
            {activeFn.specs.length === 0 ? (
              <div className="empty-state">No `SpecClosure`s attached to `{activeFn.short_name}`.</div>
            ) : (
              activeFn.specs.map((sc, idx) => (
                <div key={idx}>
                  <div
                    className="section-header"
                    style={{ cursor: "pointer" }}
                    onClick={() => onSelectSpan(sc.span)}
                  >
                    <span>
                      <span className="tag tag-spec" style={{ marginRight: 8 }}>
                        {sc.role}
                      </span>
                      {sc.id !== null && <span className="mono">SpecClosure#{sc.id}</span>}
                    </span>
                    <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                      {sc.captures.map((c, ci) => (
                        <span key={ci} className="tag tag-neutral mono">
                          _{c.spec_local} := {c.host_rvalue}
                        </span>
                      ))}
                      <span className="mono">{formatSpanShort(sc.span)}</span>
                    </div>
                  </div>
                  {sc.cfg && (
                    <CfgCanvas
                      blocks={ullbcBlocksToRender(sc.cfg.blocks)}
                      activeSpan={activeSpan}
                      onSelectSpan={onSelectSpan}
                    />
                  )}
                </div>
              ))
            )}
          </div>
        )}

        {viewMode === "pretty" && (
          <pre className="formula-block" style={{ margin: 14 }}>
            {data.final_pretty_text}
          </pre>
        )}
      </div>
    </>
  );
}
