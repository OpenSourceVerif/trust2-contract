import { useMemo, useState } from "react";
import {
  LinkedMirHost,
  MirLegalityIssue,
  MirSiteKind,
  MirStage,
  StageOutcome,
  TraceSpan,
} from "../types/pipeline";
import { formatSpanShort, spansOverlap } from "../utils/span";
import CfgCanvas, { mirBlocksToRender } from "./CfgCanvas";

interface MirStageViewProps {
  outcome: StageOutcome<MirStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}

function formatSiteKind(kind: MirSiteKind): string {
  if (kind === "Precondition") return "precondition";
  if (kind === "Postcondition") return "postcondition";
  return `${kind.InlineAssert.kind.toLowerCase()} (anchor #${kind.InlineAssert.anchor} @ bb${kind.InlineAssert.block}[${kind.InlineAssert.statement_index}])`;
}

function formatLegalityIssue(issue: MirLegalityIssue | null): string | null {
  if (!issue) return null;
  if (issue === "MovedOrUninit") return "Moved or uninitialized at anchor";
  const loanSpan = formatSpanShort(issue.ActiveMutBorrow.loan_span);
  return loanSpan ? `Conflicts with active &mut (${loanSpan})` : "Conflicts with active &mut";
}

export default function MirStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
}: MirStageViewProps) {
  const [subTab, setSubTab] = useState<"cfg" | "sites" | "specs">("cfg");
  const [selectedHostIdx, setSelectedHostIdx] = useState(0);

  const data =
    outcome.state === "ready"
      ? outcome.data
      : outcome.state === "failed"
        ? outcome.partial
        : null;

  const activeHost: LinkedMirHost | null = useMemo(() => {
    if (!data || data.host_bodies.length === 0) return null;
    if (selectedFunId !== null) {
      const match = data.host_bodies.find((h) => h.fun_id === selectedFunId);
      if (match) return match;
    }
    return data.host_bodies[Math.min(selectedHostIdx, data.host_bodies.length - 1)];
  }, [data, selectedFunId, selectedHostIdx]);

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }

  if (!data) {
    return (
      <div className="empty-state">
        {outcome.state === "failed" ? outcome.error : "No MIR trace available."}
      </div>
    );
  }

  const erasedCount = activeHost ? activeHost.locals.filter((l) => l.erased).length : 0;

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          <select
            className="fn-select"
            value={activeHost?.def_index ?? ""}
            onChange={(e) => {
              const defIdx = Number(e.target.value);
              const idx = data.host_bodies.findIndex((h) => h.def_index === defIdx);
              if (idx >= 0) {
                setSelectedHostIdx(idx);
                onSelectFunId(data.host_bodies[idx].fun_id);
              }
            }}
          >
            {data.host_bodies.map((h) => (
              <option key={h.def_index} value={h.def_index}>
                fn {h.def_path} ({h.sites.length} specs)
              </option>
            ))}
          </select>

          <div className="segmented">
            <button
              type="button"
              className={subTab === "cfg" ? "active" : ""}
              onClick={() => setSubTab("cfg")}
            >
              Host MIR Erasure Diff
            </button>
            <button
              type="button"
              className={subTab === "sites" ? "active" : ""}
              onClick={() => setSubTab("sites")}
            >
              Captures & Legality ({activeHost?.sites.length ?? 0})
            </button>
            <button
              type="button"
              className={subTab === "specs" ? "active" : ""}
              onClick={() => setSubTab("specs")}
            >
              Stashed Spec Bodies ({data.spec_bodies.length})
            </button>
          </div>
        </div>

        <div className="pane-toolbar-group">
          {erasedCount > 0 && <span className="tag tag-erased">{erasedCount} locals erased</span>}
          {outcome.state === "failed" && <span className="tag tag-err">Anchor Legality Failed</span>}
        </div>
      </div>

      <div className="pane-scroll">
        {subTab === "cfg" && activeHost && (
          <div className="dual-columns">
            <section>
              <div className="section-header">
                <span>Before Erasure (`mir_promoted` raw)</span>
                <span className="tag tag-erased">Closures & Captures Present</span>
              </div>
              <CfgCanvas
                blocks={mirBlocksToRender(activeHost.before_blocks)}
                activeSpan={activeSpan}
                onSelectSpan={onSelectSpan}
              />
            </section>
            <section>
              <div className="section-header">
                <span>After Erasure (sent to `mir_borrowck` & Charon)</span>
                <span className="tag tag-host">Linear Moves Removed</span>
              </div>
              <CfgCanvas
                blocks={mirBlocksToRender(activeHost.after_blocks)}
                activeSpan={activeSpan}
                onSelectSpan={onSelectSpan}
              />
            </section>
          </div>
        )}

        {subTab === "sites" && activeHost && (
          <div>
            {activeHost.sites.length === 0 ? (
              <div className="empty-state">No specification sites in `{activeHost.def_path}`.</div>
            ) : (
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Site Kind</th>
                    <th>Closure Def</th>
                    <th>Captured Host Places</th>
                    <th>Anchor Legality (`mir_borrowck`)</th>
                    <th>Source</th>
                  </tr>
                </thead>
                <tbody>
                  {activeHost.sites.map((site, i) => {
                    const anyIssue = site.captures.find((c) => c.issue !== null);
                    const rowActive = spansOverlap(site.span, activeSpan);
                    return (
                      <tr
                        key={i}
                        className={`clickable ${rowActive ? "active-row" : ""}`}
                        onClick={() => onSelectSpan(site.span)}
                      >
                        <td className="mono">{formatSiteKind(site.kind)}</td>
                        <td className="mono">{site.closure_path}</td>
                        <td>
                          {site.captures.length === 0 ? (
                            <span className="tag tag-neutral">0 captures</span>
                          ) : (
                            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                              {site.captures.map((cap, ci) => (
                                <span
                                  key={ci}
                                  className={`tag mono ${cap.issue ? "tag-err" : cap.mode === "ByValue" ? "tag-spec" : "tag-host"}`}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    onSelectSpan(cap.span);
                                  }}
                                >
                                  {cap.mode === "SharedRef" ? `&${cap.place}` : `move ${cap.place}`}
                                </span>
                              ))}
                            </div>
                          )}
                        </td>
                        <td>
                          {anyIssue ? (
                            <span className="tag tag-err">
                              {formatLegalityIssue(anyIssue.issue)}
                            </span>
                          ) : (
                            <span className="tag tag-ok">Initialized & Unfrozen</span>
                          )}
                        </td>
                        <td className="mono">{formatSpanShort(site.span)}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>
        )}

        {subTab === "specs" && (
          <div>
            {data.spec_bodies.length === 0 ? (
              <div className="empty-state">No pure specification bodies recorded.</div>
            ) : (
              data.spec_bodies.map((sb) => (
                <div key={sb.def_index}>
                  <div
                    className="section-header"
                    style={{ cursor: "pointer" }}
                    onClick={() => onSelectSpan(sb.span)}
                  >
                    <span className="mono">
                      {sb.def_path} ({sb.kind})
                    </span>
                    <div style={{ display: "flex", gap: 8 }}>
                      <span className="tag tag-spec">
                        {sb.stripped_drops} runtime Drops stripped
                      </span>
                      <span className="tag tag-neutral">
                        borrowck sees 2-block dummy loop
                      </span>
                      <span className="mono">{formatSpanShort(sb.span)}</span>
                    </div>
                  </div>
                  <CfgCanvas
                    blocks={mirBlocksToRender(sb.stashed_blocks)}
                    activeSpan={activeSpan}
                    onSelectSpan={onSelectSpan}
                  />
                </div>
              ))
            )}
          </div>
        )}
      </div>
    </>
  );
}
