import { useMemo } from "react";
import {
  BorrowPointView,
  MirBlock,
  MirRole,
  PcgAnchorRef,
  TraceSpan,
  UllbcBlockView,
} from "../types/pipeline";
import { computeCfgLayout, LayoutBlockInput } from "../utils/cfgLayout";
import { spansOverlap } from "../utils/span";

export interface CfgRowItem {
  text: string;
  badge?: { text: string; tone: "host" | "spec" | "erased" | "anchor" };
  anchors?: PcgAnchorRef[];
  span: TraceSpan | null;
  isTerminator?: boolean;
}

export interface CfgRenderEdge {
  to: number;
  label: string;
  kind: "normal" | "branch" | "unwind";
  anchors?: PcgAnchorRef[];
}

export interface CfgRenderBlock {
  id: number;
  headerTag?: string;
  rows: CfgRowItem[];
  edges: CfgRenderEdge[];
}

function mirRoleBadge(role: MirRole): CfgRowItem["badge"] {
  switch (role) {
    case "SpecClosure":
      return { text: "spec", tone: "erased" };
    case "ErasedTemp":
      return { text: "erased", tone: "erased" };
    case "SpecDelimiter":
      return { text: "anchor", tone: "anchor" };
    case "PlaceMention":
      return { text: "keep-live", tone: "spec" };
    case "Host":
      return undefined;
  }
}

export function formatLoanSet(loans: number[]): string {
  if (loans.length === 0) return "{}";
  return `{${loans.map((id) => `bw${id}`).join(",")}}`;
}

function formatBorrowBadge(bp: BorrowPointView | null): CfgRowItem["badge"] {
  if (!bp) return undefined;
  const before = formatLoanSet(bp.loans_before);
  const after = formatLoanSet(bp.loans_after);
  if (bp.reserved_loan !== null) {
    return { text: `${before}→${after}`, tone: "anchor" };
  }
  if (bp.synthetic) {
    return { text: `syn ${before}`, tone: "host" };
  }
  if (bp.loans_before.length === 0 && bp.loans_after.length === 0) {
    return { text: "{}", tone: "host" };
  }
  const changed = before !== after;
  return {
    text: changed ? `${before}→${after}` : before,
    tone: changed ? "anchor" : "host",
  };
}

export function mirBlocksToRender(blocks: MirBlock[]): CfgRenderBlock[] {
  return blocks.map((b) => {
    const rows: CfgRowItem[] = b.statements.map((s) => ({
      text: s.text,
      badge: mirRoleBadge(s.role),
      span: s.span,
    }));
    const edges: CfgRenderEdge[] = [];
    if (b.terminator) {
      rows.push({
        text: b.terminator.text,
        badge: mirRoleBadge(b.terminator.role),
        span: b.terminator.span,
        isTerminator: true,
      });
      b.terminator.targets.forEach((target, idx) => {
        edges.push({
          to: target,
          label: b.terminator!.targets.length > 1 ? `succ ${idx}` : "",
          kind: b.is_cleanup
            ? "unwind"
            : b.terminator!.targets.length > 1
              ? "branch"
              : "normal",
        });
      });
    }
    return {
      id: b.index,
      headerTag: b.is_cleanup ? "cleanup" : undefined,
      rows,
      edges,
    };
  });
}

export function ullbcBlocksToRender(
  blocks: UllbcBlockView[],
  opts?: { showBorrows?: boolean; showAnchors?: boolean }
): CfgRenderBlock[] {
  const showBorrows = opts?.showBorrows ?? false;
  const showAnchors = opts?.showAnchors ?? true;

  return blocks.map((b) => {
    const rows: CfgRowItem[] = b.statements.map((s) => ({
      text: s.text,
      badge: showBorrows ? formatBorrowBadge(s.borrow_point) : undefined,
      anchors: showAnchors && s.pcg_anchors.length > 0 ? s.pcg_anchors : undefined,
      span: s.span,
    }));
    const termKind = b.terminator.kind;
    const isSpecTerm =
      termKind === "contract_assert" ||
      termKind === "contract_assume" ||
      termKind === "split_case" ||
      termKind === "loop_invariant" ||
      termKind === "forall" ||
      termKind === "exists";
    const termBadge: CfgRowItem["badge"] = showBorrows
      ? formatBorrowBadge(b.terminator.borrow_point)
      : isSpecTerm
        ? { text: termKind, tone: "spec" }
        : undefined;

    rows.push({
      text: b.terminator.text,
      badge: termBadge,
      anchors:
        showAnchors && b.terminator.pcg_anchors.length > 0
          ? b.terminator.pcg_anchors
          : undefined,
      span: b.terminator.span,
      isTerminator: true,
    });
    return {
      id: b.id,
      rows,
      edges: b.terminator.edges.map((e) => {
        const baseLabel = e.label === "goto" || e.label === "next" ? "" : e.label;
        const edgeAnchors =
          showAnchors && e.pcg_anchors.length > 0 ? e.pcg_anchors : undefined;
        const anchorCodes = edgeAnchors
          ? `[${edgeAnchors.map((a) => a.code).join(",")}]`
          : "";
        const combinedLabel =
          baseLabel && anchorCodes
            ? `${baseLabel} ${anchorCodes}`
            : anchorCodes || baseLabel;
        return {
          to: e.to_block,
          label: combinedLabel,
          kind: e.kind,
          anchors: edgeAnchors,
        };
      }),
    };
  });
}

function truncateCode(s: string, max = 44): string {
  return s.length > max ? s.slice(0, max - 1) + "…" : s;
}

interface CfgCanvasProps {
  blocks: CfgRenderBlock[];
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
  activeAnchorId?: number | null;
  onSelectAnchor?: (anchorId: number | null) => void;
}

export default function CfgCanvas({
  blocks,
  activeSpan,
  onSelectSpan,
  activeAnchorId = null,
  onSelectAnchor,
}: CfgCanvasProps) {
  const edgeAnchorsMap = useMemo(() => {
    const m = new Map<string, PcgAnchorRef[]>();
    for (const b of blocks) {
      b.edges.forEach((e, idx) => {
        if (e.anchors && e.anchors.length > 0) {
          m.set(`${b.id}->${e.to}#${idx}`, e.anchors);
        }
      });
    }
    return m;
  }, [blocks]);

  const layout = useMemo(() => {
    const inputs: LayoutBlockInput[] = blocks.map((b) => ({
      id: b.id,
      lineCount: Math.max(1, b.rows.length),
      edges: b.edges,
    }));
    return computeCfgLayout(inputs);
  }, [blocks]);

  if (blocks.length === 0) {
    return <div className="empty-state">No CFG blocks in this body.</div>;
  }

  // Track per-source outgoing index to correlate back with `edgeAnchorsMap`.
  const srcCounter = new Map<number, number>();

  return (
    <div className="cfg-viewport">
      <svg className="cfg-svg" width={layout.width} height={layout.height}>
        <defs>
          <marker id="arrow-normal" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#64748b" />
          </marker>
          <marker id="arrow-branch" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#1d4ed8" />
          </marker>
          <marker id="arrow-anchor" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#d97706" />
          </marker>
          <marker id="arrow-unwind" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#94a3b8" />
          </marker>
        </defs>

        {layout.edges.map((e, i) => {
          const outIdx = srcCounter.get(e.from) ?? 0;
          srcCounter.set(e.from, outIdx + 1);
          const eAnchors = edgeAnchorsMap.get(`${e.from}->${e.to}#${outIdx}`);
          const hasAnchor = Boolean(eAnchors && eAnchors.length > 0);
          const anchorSelected = Boolean(
            eAnchors?.some((a) => a.anchor_id === activeAnchorId)
          );

          const stroke = anchorSelected
            ? "#b45309"
            : hasAnchor
              ? "#d97706"
              : e.kind === "branch"
                ? "#2563eb"
                : e.kind === "unwind"
                  ? "#94a3b8"
                  : "#64748b";
          const marker = hasAnchor
            ? "url(#arrow-anchor)"
            : e.kind === "branch"
              ? "url(#arrow-branch)"
              : e.kind === "unwind"
                ? "url(#arrow-unwind)"
                : "url(#arrow-normal)";

          return (
            <g
              key={`${e.from}-${e.to}-${i}`}
              style={{ cursor: hasAnchor ? "pointer" : undefined }}
              onClick={() => {
                if (eAnchors && eAnchors.length > 0 && onSelectAnchor) {
                  onSelectAnchor(eAnchors[0].anchor_id);
                }
              }}
            >
              <path
                d={e.path}
                fill="none"
                stroke={stroke}
                strokeWidth={anchorSelected ? 2.4 : hasAnchor ? 1.9 : e.kind === "branch" ? 1.6 : 1.3}
                strokeDasharray={e.kind === "unwind" || e.isBackEdge ? "4 3" : undefined}
                markerEnd={marker}
              />
              {e.label && (
                <g>
                  {hasAnchor && (
                    <rect
                      x={e.labelX - (e.label.length * 3.4 + 6)}
                      y={e.labelY - 10}
                      width={e.label.length * 6.8 + 12}
                      height={14}
                      rx={3}
                      fill={anchorSelected ? "#fde68a" : "#fffbeb"}
                      stroke="#f59e0b"
                      strokeWidth={1}
                    />
                  )}
                  <text
                    x={e.labelX}
                    y={e.labelY}
                    textAnchor="middle"
                    fontSize="10.5"
                    fontWeight={hasAnchor ? 650 : 400}
                    fontFamily="var(--font-mono)"
                    fill={
                      hasAnchor
                        ? "#92400e"
                        : e.kind === "branch"
                          ? "#1d4ed8"
                          : "#64748b"
                    }
                  >
                    {e.label}
                  </text>
                </g>
              )}
            </g>
          );
        })}

        {blocks.map((b) => {
          const pos = layout.nodes.get(b.id);
          if (!pos) return null;
          const blockHighlighted = b.rows.some(
            (r) =>
              spansOverlap(r.span, activeSpan) ||
              Boolean(r.anchors?.some((a) => a.anchor_id === activeAnchorId))
          );
          return (
            <g key={b.id} transform={`translate(${pos.x}, ${pos.y})`}>
              <rect
                width={pos.width}
                height={pos.height}
                rx={5}
                fill="#ffffff"
                stroke={blockHighlighted ? "#2563eb" : "#cbd5e1"}
                strokeWidth={blockHighlighted ? 1.8 : 1}
              />
              <rect
                width={pos.width}
                height={26}
                rx={5}
                fill={blockHighlighted ? "#eff6ff" : "#f1f5f9"}
              />
              <line x1={0} y1={26} x2={pos.width} y2={26} stroke="#e2e8f0" />
              <text
                x={10}
                y={17}
                fontSize="11.5"
                fontWeight={600}
                fontFamily="var(--font-mono)"
                fill="#1e293b"
              >
                bb{b.id}
              </text>
              {b.headerTag && (
                <text
                  x={pos.width - 10}
                  y={17}
                  textAnchor="end"
                  fontSize="10.5"
                  fill="#64748b"
                >
                  {b.headerTag}
                </text>
              )}

              {b.rows.map((row, rIdx) => {
                const ry = 30 + rIdx * 20;
                const spanActive = spansOverlap(row.span, activeSpan);
                const anchorMatch = Boolean(
                  row.anchors?.some((a) => a.anchor_id === activeAnchorId)
                );
                const active = spanActive || anchorMatch;
                const anchorPrefix =
                  row.anchors && row.anchors.length > 0
                    ? `[${row.anchors.map((a) => a.code).join(",")}] `
                    : "";

                const rowFill = anchorMatch
                  ? "#fef3c7"
                  : spanActive
                    ? "#dbeafe"
                    : row.badge?.tone === "erased"
                      ? "#fef2f2"
                      : row.badge?.tone === "spec"
                        ? "#f0fdfa"
                        : row.badge?.tone === "anchor"
                          ? "#fffbeb"
                          : "transparent";
                const textColor =
                  row.badge?.tone === "erased"
                    ? "#991b1b"
                    : row.badge?.tone === "spec"
                      ? "#0f766e"
                      : row.isTerminator
                        ? "#1e3a8a"
                        : "#1e293b";
                const rightBadgeLen = row.badge ? row.badge.text.length + 2 : 0;
                const maxChars = Math.max(20, 44 - rightBadgeLen - anchorPrefix.length);

                return (
                  <g
                    key={rIdx}
                    className={`cfg-stmt-row ${active ? "active" : ""}`}
                    onClick={() => {
                      if (row.anchors && row.anchors.length > 0 && onSelectAnchor) {
                        onSelectAnchor(row.anchors[0].anchor_id);
                      }
                      if (row.span) {
                        onSelectSpan(row.span);
                      }
                    }}
                  >
                    <rect x={3} y={ry} width={pos.width - 6} height={19} rx={3} fill={rowFill} />
                    <text
                      x={10}
                      y={ry + 13.5}
                      fontSize="11"
                      fontFamily="var(--font-mono)"
                      fill={textColor}
                    >
                      {anchorPrefix && (
                        <tspan fill="#b45309" fontWeight={700}>
                          {anchorPrefix}
                        </tspan>
                      )}
                      {truncateCode(row.text, maxChars)}
                    </text>
                    {row.badge && (
                      <text
                        x={pos.width - 10}
                        y={ry + 13}
                        textAnchor="end"
                        fontSize="10"
                        fontWeight={600}
                        fontFamily="var(--font-mono)"
                        fill={
                          row.badge.tone === "erased"
                            ? "#b91c1c"
                            : row.badge.tone === "spec"
                              ? "#0f766e"
                              : row.badge.tone === "host"
                                ? "#1d4ed8"
                                : "#92400e"
                        }
                      >
                        {row.badge.text}
                      </text>
                    )}
                  </g>
                );
              })}
            </g>
          );
        })}
      </svg>
    </div>
  );
}
