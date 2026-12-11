import { useMemo, useState } from "react";
import {
  CfgBorrowckView,
  StageOutcome,
  TraceSpan,
  UllbcCfg,
  UllbcFunctionView,
  UllbcStage,
} from "../types/pipeline";
import { formatSpanShort, spansOverlap } from "../utils/span";
import CfgCanvas, { formatLoanSet, ullbcBlocksToRender } from "./CfgCanvas";

interface UllbcStageViewProps {
  outcome: StageOutcome<UllbcStage>;
  selectedFunId: number | null;
  onSelectFunId: (funId: number | null) => void;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
  activeAnchorId: number | null;
  onSelectAnchor: (anchorId: number | null) => void;
}

function BorrowPointTable({
  title,
  cfg,
  activeSpan,
  onSelectSpan,
}: {
  title: string;
  cfg: UllbcCfg | null;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}) {
  if (!cfg) {
    return <div className="empty-state">CFG unavailable for `{title}`.</div>;
  }
  const bck: CfgBorrowckView | null = cfg.borrowck;
  if (!bck) {
    return <div className="empty-state">No borrowck sidecar exported on `{title}`.</div>;
  }
  if (bck.status === "unsupported") {
    return (
      <div>
        <div className="section-header">
          <span>{title}</span>
          <span className="tag tag-err">Unsupported</span>
        </div>
        <div className="empty-state">{bck.reason}</div>
      </div>
    );
  }

  const rows: {
    loc: string;
    stmt: string;
    synthetic: boolean;
    reserved: number | null;
    before: number[];
    after: number[];
    span: TraceSpan | null;
  }[] = [];

  for (const b of cfg.blocks) {
    for (const s of b.statements) {
      if (s.borrow_point) {
        rows.push({
          loc: `bb${b.id}[${s.index}]`,
          stmt: s.text,
          synthetic: s.borrow_point.synthetic,
          reserved: s.borrow_point.reserved_loan,
          before: s.borrow_point.loans_before,
          after: s.borrow_point.loans_after,
          span: s.span,
        });
      }
    }
    if (b.terminator.borrow_point) {
      rows.push({
        loc: `bb${b.id}[${b.statements.length}]`,
        stmt: b.terminator.text,
        synthetic: b.terminator.borrow_point.synthetic,
        reserved: b.terminator.borrow_point.reserved_loan,
        before: b.terminator.borrow_point.loans_before,
        after: b.terminator.borrow_point.loans_after,
        span: b.terminator.span,
      });
    }
  }

  return (
    <section>
      <div className="section-header">
        <span>{title}</span>
        <span className="tag tag-host mono">{bck.stage}</span>
      </div>

      {bck.loans.length > 0 && (
        <table className="data-table">
          <thead>
            <tr>
              <th>Loan</th>
              <th>Reservation</th>
              <th>Kind &amp; Region</th>
              <th>Borrowed → Assigned</th>
            </tr>
          </thead>
          <tbody>
            {bck.loans.map((l) => (
              <tr key={l.id}>
                <td className="mono">
                  <span className="tag tag-anchor">bw{l.id}</span>
                </td>
                <td className="mono">
                  bb{l.block}[{l.statement_index}]
                </td>
                <td className="mono">
                  {l.is_mutable ? "&mut" : "&"} &apos;?{l.region}
                </td>
                <td className="mono">
                  {l.borrowed_place} → {l.assigned_place}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      <table className="data-table">
        <thead>
          <tr>
            <th>Point</th>
            <th>Operation</th>
            <th>Origin</th>
            <th>Scope Before → After</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((r) => {
            const changed = formatLoanSet(r.before) !== formatLoanSet(r.after);
            return (
              <tr
                key={r.loc}
                className={`clickable ${spansOverlap(r.span, activeSpan) ? "active-row" : ""}`}
                onClick={() => onSelectSpan(r.span)}
              >
                <td className="mono">{r.loc}</td>
                <td className="mono">{r.stmt}</td>
                <td>
                  {r.reserved !== null ? (
                    <span className="tag tag-anchor">new bw{r.reserved}</span>
                  ) : r.synthetic ? (
                    <span className="tag tag-host">inserted</span>
                  ) : (
                    <span className="tag tag-neutral">mir</span>
                  )}
                </td>
                <td className="mono">
                  <span className={`tag ${changed ? "tag-anchor" : "tag-neutral"}`}>
                    {formatLoanSet(r.before)} → {formatLoanSet(r.after)}
                  </span>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </section>
  );
}

export default function UllbcStageView({
  outcome,
  selectedFunId,
  onSelectFunId,
  activeSpan,
  onSelectSpan,
  activeAnchorId,
  onSelectAnchor,
}: UllbcStageViewProps) {
  const [viewMode, setViewMode] = useState<
    "compare" | "borrows" | "final" | "specs" | "pretty"
  >("compare");
  const [showBorrowOverlay, setShowBorrowOverlay] = useState<boolean>(true);

  const hostFns = useMemo(
    () =>
      outcome.state === "ready"
        ? outcome.data.functions.filter((f) => !f.absorbed_spec_closure)
        : [],
    [outcome]
  );

  const activeFn: UllbcFunctionView | null = useMemo(() => {
    if (outcome.state !== "ready" || outcome.data.functions.length === 0) return null;
    if (selectedFunId !== null) {
      const found = outcome.data.functions.find((f) => f.fun_id === selectedFunId);
      if (found) return found;
    }
    return hostFns[0] ?? outcome.data.functions[0];
  }, [outcome, hostFns, selectedFunId]);

  if (outcome.state === "blocked") {
    return <div className="empty-state">Blocked by earlier stage ({outcome.upstream}).</div>;
  }
  if (outcome.state === "failed") {
    return <div className="empty-state">{outcome.error}</div>;
  }

  const data = outcome.data;
  const loanCount =
    activeFn?.final_cfg?.borrowck?.status === "adapted"
      ? activeFn.final_cfg.borrowck.loans.length
      : 0;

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
              Initial vs Normalized CFG
            </button>
            <button
              type="button"
              className={viewMode === "borrows" ? "active" : ""}
              onClick={() => setViewMode("borrows")}
            >
              Borrow Migration ({loanCount} loans)
            </button>
            <button
              type="button"
              className={viewMode === "final" ? "active" : ""}
              onClick={() => setViewMode("final")}
            >
              Normalized + Locals
            </button>
            <button
              type="button"
              className={viewMode === "specs" ? "active" : ""}
              onClick={() => setViewMode("specs")}
            >
              Specs ({activeFn?.specs.length ?? 0})
            </button>
            <button
              type="button"
              className={viewMode === "pretty" ? "active" : ""}
              onClick={() => setViewMode("pretty")}
            >
              Text Dump
            </button>
          </div>

          {(viewMode === "compare" || viewMode === "final") && (
            <button
              type="button"
              className={`btn ${showBorrowOverlay ? "btn-toggle-on" : ""}`}
              onClick={() => setShowBorrowOverlay((v) => !v)}
            >
              {showBorrowOverlay ? "{bw} Scope On" : "{bw} Scope Off"}
            </button>
          )}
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
                <span>Initial ULLBC (raw MIR + initial Borrows)</span>
                <span className="tag tag-neutral">
                  {activeFn.initial_cfg?.blocks.length ?? 0} blocks
                </span>
              </div>
              {activeFn.initial_cfg ? (
                <CfgCanvas
                  blocks={ullbcBlocksToRender(activeFn.initial_cfg.blocks, {
                    showBorrows: showBorrowOverlay,
                    showAnchors: false,
                  })}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                />
              ) : (
                <div className="empty-state">Not present in initial ULLBC.</div>
              )}
            </section>
            <section>
              <div className="section-header">
                <span>Normalized ULLBC (pre-structure + migrated Borrows &amp; PCG Anchors)</span>
                <span className="tag tag-host">
                  {activeFn.final_cfg?.blocks.length ?? 0} blocks
                </span>
              </div>
              {activeFn.final_cfg ? (
                <CfgCanvas
                  blocks={ullbcBlocksToRender(activeFn.final_cfg.blocks, {
                    showBorrows: showBorrowOverlay,
                    showAnchors: true,
                  })}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                  activeAnchorId={activeAnchorId}
                  onSelectAnchor={onSelectAnchor}
                />
              ) : (
                <div className="empty-state">
                  Closure item absorbed into `SpecClosure` by `collect_specs`.
                </div>
              )}
            </section>
          </div>
        )}

        {viewMode === "borrows" && activeFn && (
          <div>
            {activeFn.final_cfg?.borrowck?.status === "adapted" &&
              (activeFn.final_cfg.borrowck.ref_regions.length > 0 ||
                activeFn.final_cfg.borrowck.outlives.length > 0) && (
                <div className="section-header" style={{ flexWrap: "wrap", gap: 8 }}>
                  <span>NLL Regions &amp; Outlives Facts</span>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {activeFn.final_cfg.borrowck.ref_regions.map((rr) => (
                      <span key={rr.local} className="tag tag-host mono">
                        {rr.local_name ?? `_${rr.local}`} : &apos;?{rr.region}
                      </span>
                    ))}
                    {activeFn.final_cfg.borrowck.outlives
                      .filter((o) => o.longer !== o.shorter)
                      .map((o, i) => (
                        <span key={i} className="tag tag-neutral mono">
                          &apos;?{o.longer} : &apos;?{o.shorter}
                        </span>
                      ))}
                  </div>
                </div>
              )}
            <div className="dual-columns">
              <BorrowPointTable
                title="1. Initial ULLBC Borrow Table (after MIR translation)"
                cfg={activeFn.initial_cfg}
                activeSpan={activeSpan}
                onSelectSpan={onSelectSpan}
              />
              <BorrowPointTable
                title="2. Normalized ULLBC Borrow Table (fed to ULLBC-PCG)"
                cfg={activeFn.final_cfg}
                activeSpan={activeSpan}
                onSelectSpan={onSelectSpan}
              />
            </div>
          </div>
        )}

        {viewMode === "final" && activeFn && (
          <div>
            {activeFn.final_cfg ? (
              <>
                <CfgCanvas
                  blocks={ullbcBlocksToRender(activeFn.final_cfg.blocks, {
                    showBorrows: showBorrowOverlay,
                    showAnchors: true,
                  })}
                  activeSpan={activeSpan}
                  onSelectSpan={onSelectSpan}
                  activeAnchorId={activeAnchorId}
                  onSelectAnchor={onSelectAnchor}
                />
                <div className="section-header">
                  <span>Normalized ULLBC Locals ({activeFn.final_cfg.locals.length})</span>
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
