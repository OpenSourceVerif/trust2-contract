import { useEffect, useMemo, useState } from "react";
import {
  PcgActionStepView,
  PcgAnchorView,
  PcgFunctionOutcome,
  PcgGraphView,
  PcgPhaseKey,
  PcgStage,
  StageOutcome,
  TraceSpan,
} from "../types/pipeline";
import { spansOverlap } from "../utils/span";
import CfgCanvas, { formatLoanSet, ullbcBlocksToRender } from "./CfgCanvas";
import { StmtTree } from "./LlbcStageView";
import PcgGraphCanvas from "./PcgGraphCanvas";

interface PcgStageViewProps {
  outcome: StageOutcome<PcgStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
  activeAnchorId: number | null;
  onSelectAnchor: (anchorId: number | null) => void;
}

const PHASE_LABELS: { key: PcgPhaseKey; title: string }[] = [
  { key: "pre_operands", title: "1. PreOperands" },
  { key: "post_operands", title: "2. PostOperands" },
  { key: "pre_main", title: "3. PreMain" },
  { key: "post_main", title: "4. PostMain" },
];

type StepperSelection =
  | { kind: "point"; pointIdx: number; phase: "initial" | PcgPhaseKey; actionIdx: number | null }
  | { kind: "edge"; blockIdx: number; incIdx: number; actionIdx: number | null };

export default function PcgStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
  activeAnchorId,
  onSelectAnchor,
}: PcgStageViewProps) {
  const [subMode, setSubMode] = useState<"placement" | "stepper">("placement");
  const [selection, setSelection] = useState<StepperSelection>({
    kind: "point",
    pointIdx: 0,
    phase: "post_main",
    actionIdx: null,
  });

  const activeFn: PcgFunctionOutcome | null = useMemo(() => {
    if (outcome.state !== "ready" || outcome.data.functions.length === 0) return null;
    if (selectedFunId !== null) {
      const found = outcome.data.functions.find((f) => f.fun_id === selectedFunId);
      if (found) return found;
    }
    const withAnchors = outcome.data.functions.find(
      (f) => f.status === "analyzed" && f.data.anchors.length > 0
    );
    return (
      withAnchors ??
      outcome.data.functions.find((f) => f.status === "analyzed") ??
      outcome.data.functions[0]
    );
  }, [outcome, selectedFunId]);

  useEffect(() => {
    if (!activeFn || activeFn.status !== "analyzed") return;
    if (activeFn.data.anchors.length === 0) {
      setSubMode("stepper");
    }
    setSelection({
      kind: "point",
      pointIdx: 0,
      phase: "post_main",
      actionIdx: null,
    });
  }, [activeFn?.fun_id]);

  // Jump stepper to an anchor's exact phase/edge when clicked.
  const jumpToAnchor = (anc: PcgAnchorView) => {
    onSelectAnchor(anc.anchor_id);
    if (anc.span) onSelectSpan(anc.span);
    if (!activeFn || activeFn.status !== "analyzed") return;

    if (anc.edge_to_block !== null) {
      const bIdx = activeFn.data.blocks.findIndex((b) => b.block === anc.edge_to_block);
      if (bIdx >= 0) {
        const incIdx = activeFn.data.blocks[bIdx].incoming.findIndex(
          (inc) => inc.from_block === anc.ullbc_block
        );
        if (incIdx >= 0) {
          const actIdx = activeFn.data.blocks[bIdx].incoming[incIdx].actions.findIndex(
            (a) => a.anchor_id === anc.anchor_id
          );
          setSelection({
            kind: "edge",
            blockIdx: bIdx,
            incIdx,
            actionIdx: actIdx >= 0 ? actIdx : null,
          });
        }
      }
      return;
    }

    const pIdx = activeFn.data.points.findIndex(
      (p) => p.block === anc.ullbc_block && p.statement_index === anc.ullbc_stmt
    );
    if (pIdx >= 0 && anc.phase) {
      const ph = activeFn.data.points[pIdx].phases.find((x) => x.phase === anc.phase);
      const actIdx = ph ? ph.actions.findIndex((a) => a.anchor_id === anc.anchor_id) : -1;
      setSelection({
        kind: "point",
        pointIdx: pIdx,
        phase: anc.phase,
        actionIdx: actIdx >= 0 ? actIdx : null,
      });
    }
  };

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }
  if (outcome.state === "failed") {
    return <div className="empty-state">{outcome.error}</div>;
  }

  const data = outcome.data;
  if (!activeFn) {
    return <div className="empty-state">No local host functions in this crate.</div>;
  }

  // Resolve active graph & action list for the 4-Phase Stepper (or anchor preview).
  const resolvedStep = (() => {
    if (activeFn.status !== "analyzed" || activeFn.data.points.length === 0) {
      return null;
    }
    const fdata = activeFn.data;

    if (selection.kind === "edge") {
      const blk = fdata.blocks[selection.blockIdx];
      const inc = blk?.incoming[selection.incIdx];
      if (blk && inc) {
        const chosenAct =
          selection.actionIdx !== null ? inc.actions[selection.actionIdx] : undefined;
        const graph: PcgGraphView = chosenAct
          ? chosenAct.after
          : inc.actions.length > 0
            ? inc.actions[inc.actions.length - 1].after
            : blk.entry;
        return {
          header:
            inc.from_block !== null
              ? `Join Edge bb${inc.from_block} → bb${blk.block}`
              : `Entry → bb${blk.block}`,
          sub: `${inc.actions.length} join adaptation actions`,
          actions: inc.actions,
          queries: [] as string[],
          graph,
        };
      }
    }

    const ptIdx =
      selection.kind === "point"
        ? Math.min(selection.pointIdx, fdata.points.length - 1)
        : 0;
    const pt = fdata.points[ptIdx];
    const phaseSel = selection.kind === "point" ? selection.phase : "post_main";

    if (phaseSel === "initial") {
      return {
        header: `bb${pt.block}[${pt.statement_index}] Initial`,
        sub: pt.stmt_text,
        actions: [] as PcgActionStepView[],
        queries: [] as string[],
        graph: pt.initial_graph,
      };
    }

    const ph = pt.phases.find((p) => p.phase === phaseSel) ?? pt.phases[pt.phases.length - 1];
    const actIdx = selection.kind === "point" ? selection.actionIdx : null;
    const chosenAct = actIdx !== null ? ph.actions[actIdx] : undefined;
    return {
      header: `bb${pt.block}[${pt.statement_index}] ${ph.phase}`,
      sub: pt.stmt_text,
      actions: ph.actions,
      queries: ph.queries,
      graph: chosenAct ? chosenAct.after : ph.after,
    };
  })();

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          <select
            className="fn-select"
            value={activeFn.fun_id}
            onChange={(e) => onSelectFunId(Number(e.target.value))}
          >
            {data.functions.map((f) => (
              <option key={f.fun_id} value={f.fun_id}>
                {f.short_name}{" "}
                {f.status === "analyzed"
                  ? `(${f.loan_count} loans, ${f.data.anchors.length} anchors)`
                  : "(unsupported)"}
              </option>
            ))}
          </select>

          <div className="segmented">
            <button
              type="button"
              className={subMode === "placement" ? "active" : ""}
              onClick={() => setSubMode("placement")}
            >
              ULLBC → LLBC Placement ({activeFn.status === "analyzed" ? activeFn.data.anchors.length : 0})
            </button>
            <button
              type="button"
              className={subMode === "stepper" ? "active" : ""}
              onClick={() => setSubMode("stepper")}
            >
              4-Phase PCG Solver
            </button>
          </div>
        </div>

        <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
          {activeFn.signature}
        </span>
      </div>

      {activeFn.status === "unsupported" ? (
        <div className="pane-scroll">
          <div className="diag-banner">
            <strong>ULLBC-PCG Unsupported Subset:</strong> {activeFn.reason}
          </div>
          <div className="empty-state">
            `{activeFn.short_name}` uses constructs outside the current `ULLBC-PCG` fragment; all
            other pipeline stages remain available.
          </div>
        </div>
      ) : subMode === "placement" ? (
        <div className="pane-scroll">
          <div className="tri-columns">
            <section className="tri-col">
              <div className="section-header">
                <span>1. Pre-Structure ULLBC CFG</span>
                <span className="tag tag-host">
                  {activeFn.data.annotated_ullbc.blocks.length} blocks
                </span>
              </div>
              <CfgCanvas
                blocks={ullbcBlocksToRender(activeFn.data.annotated_ullbc.blocks, {
                  showBorrows: false,
                  showAnchors: true,
                })}
                activeSpan={activeSpan}
                onSelectSpan={onSelectSpan}
                activeAnchorId={activeAnchorId}
                onSelectAnchor={(aid) => {
                  const found = activeFn.data.anchors.find((a) => a.anchor_id === aid);
                  if (found) jumpToAnchor(found);
                  else onSelectAnchor(aid);
                }}
              />
            </section>

            <section className="tri-col">
              <div className="section-header">
                <span>2. Synthesized PCG Anchors</span>
                <span className="tag tag-anchor">{activeFn.data.anchors.length} markers</span>
              </div>
              {activeFn.data.anchors.length === 0 ? (
                <div className="empty-state">
                  No borrows or struct field repacks in `{activeFn.short_name}`. Switch to{" "}
                  <strong>4-Phase PCG Solver</strong> to inspect local capability transitions.
                </div>
              ) : (
                <div className="anchor-list">
                  {activeFn.data.anchors.map((anc) => {
                    const selected = activeAnchorId === anc.anchor_id;
                    return (
                      <div
                        key={anc.anchor_id}
                        className={`anchor-item ${selected ? "selected" : ""}`}
                        onClick={() => jumpToAnchor(anc)}
                      >
                        <div className="anchor-item-head">
                          <span className="tag tag-anchor">[{anc.code}]</span>
                          <span className="tag tag-neutral">{anc.kind}</span>
                          <span className="mono" style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                            {anc.ullbc_origin}
                          </span>
                        </div>
                        <div className="mono" style={{ fontSize: 12, fontWeight: 550 }}>
                          {anc.summary}
                        </div>
                        {anc.llbc_placements.length > 0 && (
                          <div style={{ fontSize: 11, color: "var(--ink-secondary)" }}>
                            LLBC → {anc.llbc_placements.join("; ")}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              {resolvedStep && (
                <div style={{ borderTop: "1px solid var(--line-subtle)" }}>
                  <div className="section-header">
                    <span>Selected PCG State ({resolvedStep.header})</span>
                    <button
                      type="button"
                      className="btn"
                      style={{ height: 22, padding: "0 8px", fontSize: 11 }}
                      onClick={() => setSubMode("stepper")}
                    >
                      Open 4-Phase Stepper
                    </button>
                  </div>
                  <PcgGraphCanvas graph={resolvedStep.graph} />
                </div>
              )}
            </section>

            <section className="tri-col">
              <div className="section-header">
                <span>3. Reconstructed LLBC Placement</span>
                <span className="tag tag-spec">ullbc_to_llbc</span>
              </div>
              <div className="ast-tree">
                {activeFn.data.anchored_llbc === null && <div className="empty-state">Anchor reconstruction failed. Original LLBC is available in Stage 5.</div>}
                <StmtTree
                  nodes={activeFn.data.anchored_llbc ?? []}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                  activeAnchorId={activeAnchorId}
                  onSelectAnchor={(aid) => {
                    const found = activeFn.data.anchors.find((a) => a.anchor_id === aid);
                    if (found) jumpToAnchor(found);
                    else onSelectAnchor(aid);
                  }}
                  root
                />
              </div>
            </section>
          </div>
        </div>
      ) : (
        <div className="pcg-stepper-layout">
          <aside className="pcg-point-list">
            <div className="section-header">
              <span>ULLBC Operations &amp; Join Edges</span>
              <span className="tag tag-neutral">{activeFn.data.points.length} pts</span>
            </div>

            {activeFn.data.blocks.map((blk) => {
              const nonEmptyIncoming = blk.incoming
                .map((inc, incIdx) => ({ inc, incIdx }))
                .filter(({ inc }) => inc.actions.length > 0);
              const blkPoints = activeFn.data.points
                .map((pt, pointIdx) => ({ pt, pointIdx }))
                .filter(({ pt }) => pt.block === blk.block);

              return (
                <div key={blk.block}>
                  {nonEmptyIncoming.map(({ inc, incIdx }) => {
                    const isSel =
                      selection.kind === "edge" &&
                      activeFn.data.blocks[selection.blockIdx]?.block === blk.block &&
                      selection.incIdx === incIdx;
                    const blockPos = activeFn.data.blocks.findIndex((b) => b.block === blk.block);
                    return (
                      <div
                        key={`edge-${inc.from_block ?? "entry"}-${blk.block}`}
                        className={`pcg-point-row edge-row ${isSel ? "active" : ""}`}
                        onClick={() =>
                          setSelection({
                            kind: "edge",
                            blockIdx: blockPos,
                            incIdx,
                            actionIdx: null,
                          })
                        }
                      >
                        <div className="pcg-point-top">
                          <span className="tag tag-anchor mono">
                            {inc.from_block !== null
                              ? `bb${inc.from_block} → bb${blk.block}`
                              : `entry → bb${blk.block}`}
                          </span>
                          <span className="tag tag-neutral">{inc.actions.length} join actions</span>
                        </div>
                        <div className="mono" style={{ fontSize: 11.5, color: "var(--anchor-ink)" }}>
                          {inc.actions.map((a) => a.label).join("; ")}
                        </div>
                      </div>
                    );
                  })}

                  {blkPoints.map(({ pt, pointIdx }) => {
                    const isSel = selection.kind === "point" && selection.pointIdx === pointIdx;
                    const spanLinked = spansOverlap(pt.span, activeSpan);
                    const totalActions = pt.phases.reduce((s, ph) => s + ph.actions.length, 0);
                    return (
                      <div
                        key={`pt-${pt.block}-${pt.statement_index}`}
                        className={`pcg-point-row ${isSel ? "active" : spanLinked ? "linked" : ""}`}
                        onClick={() => {
                          setSelection((prev) => ({
                            kind: "point",
                            pointIdx,
                            phase: prev.kind === "point" ? prev.phase : "post_main",
                            actionIdx: null,
                          }));
                          if (pt.span) onSelectSpan(pt.span);
                        }}
                      >
                        <div className="pcg-point-top">
                          <span className="mono" style={{ fontWeight: 600 }}>
                            bb{pt.block}[{pt.statement_index}]
                          </span>
                          <div style={{ display: "flex", gap: 4 }}>
                            {(pt.loans_before.length > 0 || pt.loans_after.length > 0) && (
                              <span className="tag tag-host mono">
                                {formatLoanSet(pt.loans_before)}→{formatLoanSet(pt.loans_after)}
                              </span>
                            )}
                            {totalActions > 0 && (
                              <span className="tag tag-neutral">{totalActions} act</span>
                            )}
                          </div>
                        </div>
                        <div className="mono pcg-point-code">{pt.stmt_text}</div>
                        {pt.live_refs_after.length > 0 && (
                          <div style={{ fontSize: 10.5, color: "var(--ink-muted)" }}>
                            live refs after: {pt.live_refs_after.join(", ")}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              );
            })}
          </aside>

          <div className="pcg-main-pane">
            {selection.kind === "point" && (
              <div className="pcg-phase-bar">
                <div className="segmented">
                  <button
                    type="button"
                    className={selection.phase === "initial" ? "active" : ""}
                    onClick={() =>
                      setSelection({ ...selection, phase: "initial", actionIdx: null })
                    }
                  >
                    Initial
                  </button>
                  {PHASE_LABELS.map((pl) => {
                    const curPt =
                      activeFn.data.points[
                        Math.min(selection.pointIdx, activeFn.data.points.length - 1)
                      ];
                    const phObj = curPt?.phases.find((x) => x.phase === pl.key);
                    const count = phObj?.actions.length ?? 0;
                    return (
                      <button
                        key={pl.key}
                        type="button"
                        className={selection.phase === pl.key ? "active" : ""}
                        onClick={() =>
                          setSelection({ ...selection, phase: pl.key, actionIdx: null })
                        }
                      >
                        {pl.title} {count > 0 ? `(${count})` : ""}
                      </button>
                    );
                  })}
                </div>
              </div>
            )}

            {resolvedStep && (
              <>
                <div className="section-header">
                  <span className="mono">{resolvedStep.header}</span>
                  <span className="mono" style={{ color: "var(--ink-secondary)" }}>
                    {resolvedStep.sub}
                  </span>
                </div>

                {(resolvedStep.actions.length > 0 || resolvedStep.queries.length > 0) && (
                  <div className="pcg-actions-strip">
                    {resolvedStep.queries.map((q, qi) => (
                      <span key={`q-${qi}`} className="tag tag-host mono">
                        ? {q}
                      </span>
                    ))}
                    {resolvedStep.actions.map((act, ai) => {
                      const isActSel = selection.actionIdx === ai;
                      return (
                        <button
                          key={`a-${ai}`}
                          type="button"
                          className={`pcg-action-chip ${isActSel ? "selected" : ""}`}
                          onClick={() => {
                            setSelection({
                              ...selection,
                              actionIdx: isActSel ? null : ai,
                            });
                            if (act.anchor_id !== null) {
                              onSelectAnchor(act.anchor_id);
                            }
                          }}
                        >
                          <span className="mono">
                            #{ai + 1} {act.label}
                          </span>
                          {act.path_condition && (
                            <span className="tag tag-anchor mono">[{act.path_condition}]</span>
                          )}
                        </button>
                      );
                    })}
                  </div>
                )}

                <PcgGraphCanvas graph={resolvedStep.graph} />
              </>
            )}
          </div>
        </div>
      )}
    </>
  );
}
