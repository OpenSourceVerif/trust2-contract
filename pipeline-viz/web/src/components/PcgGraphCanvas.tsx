import { useMemo, useState } from "react";
import { PcgEdgeKind, PcgGraphView, PcgNodeView } from "../types/pipeline";
import { computePcgLayout } from "../utils/pcgLayout";

interface PcgGraphCanvasProps {
  graph: PcgGraphView;
}

function edgePalette(kind: PcgEdgeKind): { stroke: string; marker: string; dashed: boolean } {
  switch (kind) {
    case "borrow_mut":
      return { stroke: "#d97706", marker: "url(#pcg-arrow-borrow)", dashed: false };
    case "borrow_shared":
      return { stroke: "#0284c7", marker: "url(#pcg-arrow-shared)", dashed: false };
    case "raw_deref":
    case "delegation":
    case "deref":
      return { stroke: "#15803d", marker: "url(#pcg-arrow-deref)", dashed: false };
    case "projection_expansion":
    case "loop_abstraction":
    case "borrow_flow":
    case "call_abstraction":
      return { stroke: "#7c3aed", marker: "url(#pcg-arrow-flow)", dashed: false };
    case "alias":
      return { stroke: "#94a3b8", marker: "url(#pcg-arrow-muted)", dashed: true };
    case "borrow_expansion":
    case "field":
      return { stroke: "#475569", marker: "url(#pcg-arrow-field)", dashed: false };
  }
}

function nodePalette(node: PcgNodeView): {
  fill: string;
  stroke: string;
  ink: string;
  dashed: boolean;
} {
  if (node.kind === "call") {
    return { fill: "#f5f3ff", stroke: "#7c3aed", ink: "#5b21b6", dashed: false };
  }
  if (node.kind.endsWith("_proj")) {
    return {
      fill: "#eff6ff",
      stroke: "#2563eb",
      ink: "#1e40af",
      dashed: false,
    };
  }
  if (node.kind === "prev_ref") {
    return {
      fill: "#f8fafc",
      stroke: "#94a3b8",
      ink: "#64748b",
      dashed: true,
    };
  }
  if (node.kind === "deref_place") {
    const active = node.capability === "E" || node.capability === "R";
    return {
      fill: active ? "#f0fdf4" : "#f8fafc",
      stroke: active ? "#15803d" : "#94a3b8",
      ink: active ? "#166534" : "#64748b",
      dashed: !active,
    };
  }
  // Regular owned place (`p`, `p.x`, ...)
  if (node.capability === "E" || node.capability === "e") {
    return { fill: "#ffffff", stroke: "#1e293b", ink: "#0f172a", dashed: false };
  }
  if (node.capability === "R") {
    return { fill: "#f0fdfa", stroke: "#0f766e", ink: "#115e59", dashed: false };
  }
  // `W` (uninit/moved) or `null` (`∅` blocked/borrowed out)
  return { fill: "#f8fafc", stroke: "#cbd5e1", ink: "#64748b", dashed: true };
}

function octagonPoints(w: number, h: number): string {
  const cut = 9;
  return [
    `${cut},0`,
    `${w - cut},0`,
    `${w},${cut}`,
    `${w},${h - cut}`,
    `${w - cut},${h}`,
    `${cut},${h}`,
    `0,${h - cut}`,
    `0,${cut}`,
  ].join(" ");
}

export default function PcgGraphCanvas({ graph }: PcgGraphCanvasProps) {
  const layout = useMemo(() => computePcgLayout(graph), [graph]);
  const [hoverTip, setHoverTip] = useState<{ x: number; y: number; text: string } | null>(null);

  if (graph.nodes.length === 0) {
    return <div className="empty-state">Empty Place Capability Graph at this point.</div>;
  }

  return (
    <div className="pcg-canvas-wrap">
      <div className="pcg-legend">
        <span className="mono"><strong>E</strong> Exclusive</span>
        <span className="mono"><strong>e</strong> Shallow</span>
        <span className="mono"><strong>R</strong> Read</span>
        <span className="mono"><strong>W</strong> Write-only</span>
        <span className="mono"><strong>∅</strong> Blocked</span>
        <span style={{ color: "#1e40af" }} className="mono">⬡ r|&apos;n Lifetime</span>
        <span style={{ color: "#d97706" }} className="mono">→ &amp;mut</span>
        <span style={{ color: "#0284c7" }} className="mono">→ &amp;</span>
        <span style={{ color: "#15803d" }} className="mono">→ *deref</span>
        <span style={{ color: "#7c3aed" }} className="mono">→ flow</span>
      </div>
      <svg className="cfg-svg" width={layout.width} height={layout.height}>
        <defs>
          <marker id="pcg-arrow-field" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#475569" />
          </marker>
          <marker id="pcg-arrow-borrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#d97706" />
          </marker>
          <marker id="pcg-arrow-shared" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#0284c7" />
          </marker>
          <marker id="pcg-arrow-deref" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#15803d" />
          </marker>
          <marker id="pcg-arrow-flow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#7c3aed" />
          </marker>
          <marker id="pcg-arrow-muted" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1 L 10 5 L 0 9 z" fill="#94a3b8" />
          </marker>
        </defs>

        {layout.edges.map((pe, idx) => {
          const pal = edgePalette(pe.edge.kind);
          const isConditional = pe.edge.path_condition !== null;
          const displayLabel = isConditional
            ? `${pe.edge.label} [${pe.edge.path_condition}]`
            : pe.edge.label;
          return (
            <g
              key={`${pe.edge.from}-${pe.edge.to}-${idx}`}
              onPointerEnter={(ev) =>
                ev.pointerType === "mouse" &&
                setHoverTip({ x: ev.clientX + 12, y: ev.clientY + 12, text: pe.edge.detail })
              }
              onPointerLeave={() => setHoverTip(null)}
            >
              <path
                d={pe.path}
                fill="none"
                stroke={pal.stroke}
                strokeWidth={pe.edge.kind === "borrow_mut" ? 1.8 : 1.4}
                strokeDasharray={pal.dashed || isConditional ? "4 3" : undefined}
                markerEnd={pal.marker}
              />
              {displayLabel && pe.edge.kind !== "alias" && (
                <text
                  x={pe.labelX}
                  y={pe.labelY}
                  textAnchor="middle"
                  fontSize="10"
                  fontWeight={550}
                  fontFamily="var(--font-mono)"
                  fill={pal.stroke}
                >
                  {displayLabel}
                </text>
              )}
            </g>
          );
        })}

        {layout.nodes.map((pn) => {
          const pal = nodePalette(pn.node);
          const isOctagon = pn.node.kind.endsWith("_proj");
          return (
            <g
              key={pn.node.id}
              transform={`translate(${pn.x}, ${pn.y})`}
              onPointerEnter={(ev) =>
                ev.pointerType === "mouse" &&
                setHoverTip({ x: ev.clientX + 12, y: ev.clientY + 12, text: pn.node.detail })
              }
              onPointerLeave={() => setHoverTip(null)}
            >
              {isOctagon ? (
                <polygon
                  points={octagonPoints(pn.width, pn.height)}
                  fill={pal.fill}
                  stroke={pal.stroke}
                  strokeWidth={1.5}
                />
              ) : (
                <rect
                  width={pn.width}
                  height={pn.height}
                  rx={pn.node.kind === "deref_place" ? 12 : 4}
                  fill={pal.fill}
                  stroke={pal.stroke}
                  strokeWidth={pn.node.capability === "E" ? 1.5 : 1.2}
                  strokeDasharray={pal.dashed ? "4 2" : undefined}
                />
              )}
              <text
                x={pn.width / 2}
                y={pn.height / 2 + 4}
                textAnchor="middle"
                fontSize="11.5"
                fontWeight={600}
                fontFamily="var(--font-mono)"
                fill={pal.ink}
              >
                {pn.node.label}
              </text>
            </g>
          );
        })}
      </svg>

      {hoverTip && (
        <div
          className="custom-tooltip"
          style={{
            left: Math.min(window.innerWidth - 340, hoverTip.x),
            top: Math.min(window.innerHeight - 60, hoverTip.y),
          }}
        >
          {hoverTip.text}
        </div>
      )}
    </div>
  );
}
