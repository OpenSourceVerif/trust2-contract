import { useMemo } from "react";
import { MirBlock, MirRole, TraceSpan, UllbcBlockView } from "../types/pipeline";
import { computeCfgLayout, LayoutBlockInput } from "../utils/cfgLayout";
import { spansOverlap } from "../utils/span";

export interface CfgRowItem {
  text: string;
  badge?: { text: string; tone: "host" | "spec" | "erased" | "anchor" };
  span: TraceSpan | null;
  isTerminator?: boolean;
}

export interface CfgRenderBlock {
  id: number;
  headerTag?: string;
  rows: CfgRowItem[];
  edges: { to: number; label: string; kind: "normal" | "branch" | "unwind" }[];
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

export function mirBlocksToRender(blocks: MirBlock[]): CfgRenderBlock[] {
  return blocks.map((b) => {
    const rows: CfgRowItem[] = b.statements.map((s) => ({
      text: s.text,
      badge: mirRoleBadge(s.role),
      span: s.span,
    }));
    const edges: CfgRenderBlock["edges"] = [];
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
          kind: b.is_cleanup ? "unwind" : b.terminator!.targets.length > 1 ? "branch" : "normal",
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

export function ullbcBlocksToRender(blocks: UllbcBlockView[]): CfgRenderBlock[] {
  return blocks.map((b) => {
    const rows: CfgRowItem[] = b.statements.map((s) => ({
      text: s.text,
      span: s.span,
    }));
    const termKind = b.terminator.kind;
    const isSpecTerm =
      termKind === "contract_assert" ||
      termKind === "contract_assume" ||
      termKind === "forall" ||
      termKind === "exists";
    rows.push({
      text: b.terminator.text,
      badge: isSpecTerm ? { text: termKind, tone: "spec" } : undefined,
      span: b.terminator.span,
      isTerminator: true,
    });
    return {
      id: b.id,
      rows,
      edges: b.terminator.edges.map((e) => ({
        to: e.to_block,
        label: e.label === "goto" || e.label === "next" ? "" : e.label,
        kind: e.kind,
      })),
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
}

export default function CfgCanvas({ blocks, activeSpan, onSelectSpan }: CfgCanvasProps) {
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
          <marker id="arrow-unwind" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#94a3b8" />
          </marker>
        </defs>

        {layout.edges.map((e, i) => {
          const stroke =
            e.kind === "branch" ? "#2563eb" : e.kind === "unwind" ? "#94a3b8" : "#64748b";
          const marker =
            e.kind === "branch"
              ? "url(#arrow-branch)"
              : e.kind === "unwind"
                ? "url(#arrow-unwind)"
                : "url(#arrow-normal)";
          return (
            <g key={`${e.from}-${e.to}-${i}`}>
              <path
                d={e.path}
                fill="none"
                stroke={stroke}
                strokeWidth={e.kind === "branch" ? 1.6 : 1.3}
                strokeDasharray={e.kind === "unwind" || e.isBackEdge ? "4 3" : undefined}
                markerEnd={marker}
              />
              {e.label && (
                <text
                  x={e.labelX}
                  y={e.labelY}
                  textAnchor="middle"
                  fontSize="10.5"
                  fontFamily="var(--font-mono)"
                  fill={e.kind === "branch" ? "#1d4ed8" : "#64748b"}
                >
                  {e.label}
                </text>
              )}
            </g>
          );
        })}

        {blocks.map((b) => {
          const pos = layout.nodes.get(b.id);
          if (!pos) return null;
          const blockHighlighted = b.rows.some((r) => spansOverlap(r.span, activeSpan));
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
                const active = spansOverlap(row.span, activeSpan);
                const rowFill = active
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
                const maxChars = row.badge ? 34 : 43;
                return (
                  <g
                    key={rIdx}
                    className={`cfg-stmt-row ${active ? "active" : ""}`}
                    onClick={() => row.span && onSelectSpan(row.span)}
                  >
                    <rect x={3} y={ry} width={pos.width - 6} height={19} rx={3} fill={rowFill} />
                    <text
                      x={10}
                      y={ry + 13.5}
                      fontSize="11"
                      fontFamily="var(--font-mono)"
                      fill={textColor}
                    >
                      {truncateCode(row.text, maxChars)}
                    </text>
                    {row.badge && (
                      <text
                        x={pos.width - 10}
                        y={ry + 13}
                        textAnchor="end"
                        fontSize="10"
                        fontWeight={600}
                        fill={
                          row.badge.tone === "erased"
                            ? "#b91c1c"
                            : row.badge.tone === "spec"
                              ? "#0f766e"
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
