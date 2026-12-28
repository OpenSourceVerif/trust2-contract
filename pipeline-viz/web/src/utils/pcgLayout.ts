// Layered DAG layout for Place Capability Graphs (`PcgGraphView`).

import { PcgEdgeView, PcgGraphView, PcgNodeView } from "../types/pipeline";

export interface PositionedPcgNode {
  node: PcgNodeView;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PositionedPcgEdge {
  edge: PcgEdgeView;
  path: string;
  labelX: number;
  labelY: number;
}

export interface PcgLayoutResult {
  width: number;
  height: number;
  nodes: PositionedPcgNode[];
  edges: PositionedPcgEdge[];
}

const NODE_H = 34;
const H_GAP = 32;
const V_GAP = 56;
const PAD = 24;

export function computePcgLayout(graph: PcgGraphView): PcgLayoutResult {
  if (graph.nodes.length === 0) {
    return { width: 220, height: 120, nodes: [], edges: [] };
  }

  const byId = new Map<string, PcgNodeView>();
  for (const n of graph.nodes) {
    byId.set(n.id, n);
  }

  // Structural edges (non-alias) determine topological rank.
  const structuralEdges = graph.edges.filter(
    (e) => e.kind !== "alias" && byId.has(e.from) && byId.has(e.to) && e.from !== e.to
  );

  const visited = new Map<string, "visiting" | "done">();
  const backEdges = new Set<string>();
  const adj = new Map<string, string[]>();
  for (const e of structuralEdges) {
    const list = adj.get(e.from) ?? [];
    list.push(e.to);
    adj.set(e.from, list);
  }

  const dfs = (u: string) => {
    visited.set(u, "visiting");
    for (const v of adj.get(u) ?? []) {
      const st = visited.get(v);
      if (st === "visiting") {
        backEdges.add(`${u}->${v}`);
      } else if (!st) {
        dfs(v);
      }
    }
    visited.set(u, "done");
  };
  for (const n of graph.nodes) {
    if (!visited.has(n.id)) dfs(n.id);
  }

  const layer = new Map<string, number>();
  for (const n of graph.nodes) layer.set(n.id, 0);

  let changed = true;
  let guard = 0;
  while (changed && guard <= graph.nodes.length + 2) {
    changed = false;
    guard += 1;
    for (const e of structuralEdges) {
      if (backEdges.has(`${e.from}->${e.to}`)) continue;
      const next = (layer.get(e.from) ?? 0) + 1;
      if ((layer.get(e.to) ?? 0) < next) {
        layer.set(e.to, next);
        changed = true;
      }
    }
  }

  const maxLayer = Math.max(0, ...Array.from(layer.values()));
  const buckets: PcgNodeView[][] = Array.from({ length: maxLayer + 1 }, () => []);
  for (const n of graph.nodes) {
    buckets[layer.get(n.id) ?? 0].push(n);
  }

  const parents = new Map<string, string[]>();
  for (const e of structuralEdges) {
    if (backEdges.has(`${e.from}->${e.to}`)) continue;
    const p = parents.get(e.to) ?? [];
    p.push(e.from);
    parents.set(e.to, p);
  }

  const colOrder = new Map<string, number>();
  buckets[0].forEach((n, idx) => colOrder.set(n.id, idx));
  for (let l = 1; l <= maxLayer; l++) {
    buckets[l].sort((a, b) => {
      const pa = parents.get(a.id) ?? [];
      const pb = parents.get(b.id) ?? [];
      const avgA = pa.length
        ? pa.reduce((s, id) => s + (colOrder.get(id) ?? 0), 0) / pa.length
        : 0;
      const avgB = pb.length
        ? pb.reduce((s, id) => s + (colOrder.get(id) ?? 0), 0) / pb.length
        : 0;
      return avgA - avgB || a.label.localeCompare(b.label);
    });
    buckets[l].forEach((n, idx) => colOrder.set(n.id, idx));
  }

  const measureWidth = (n: PcgNodeView): number =>
    Math.max(106, Math.min(240, n.label.length * 7.6 + 28));

  const rowWidths = buckets.map((row) =>
    row.reduce((sum, n, i) => sum + measureWidth(n) + (i > 0 ? H_GAP : 0), 0)
  );
  const contentWidth = Math.max(200, ...rowWidths);

  const posById = new Map<string, PositionedPcgNode>();
  const positionedNodes: PositionedPcgNode[] = [];
  let curY = PAD;

  for (let l = 0; l <= maxLayer; l++) {
    const row = buckets[l];
    if (row.length === 0) continue;
    const rw = rowWidths[l];
    let curX = PAD + (contentWidth - rw) / 2;
    for (const n of row) {
      const w = measureWidth(n);
      const item: PositionedPcgNode = {
        node: n,
        x: curX,
        y: curY,
        width: w,
        height: NODE_H,
      };
      posById.set(n.id, item);
      positionedNodes.push(item);
      curX += w + H_GAP;
    }
    curY += NODE_H + V_GAP;
  }

  // Track parallel edges between identical node pairs so labels don't overlap.
  const pairCounts = new Map<string, number>();
  const positionedEdges: PositionedPcgEdge[] = [];

  for (const e of graph.edges) {
    const src = posById.get(e.from);
    const dst = posById.get(e.to);
    if (!src || !dst) continue;

    const pairKey = `${e.from}->${e.to}`;
    const idx = pairCounts.get(pairKey) ?? 0;
    pairCounts.set(pairKey, idx + 1);
    const offset = idx === 0 ? 0 : (idx % 2 === 1 ? 1 : -1) * Math.ceil(idx / 2) * 18;

    const sx = src.x + src.width / 2 + offset * 0.4;
    const tx = dst.x + dst.width / 2 + offset * 0.4;

    if (dst.y > src.y) {
      const sy = src.y + src.height;
      const ty = dst.y;
      const dy = Math.max(22, (ty - sy) * 0.48);
      const cx1 = sx + offset;
      const cx2 = tx + offset;
      positionedEdges.push({
        edge: e,
        path: `M ${sx} ${sy} C ${cx1} ${sy + dy}, ${cx2} ${ty - dy}, ${tx} ${ty}`,
        labelX: (sx + tx) / 2 + offset * 0.8,
        labelY: (sy + ty) / 2 - 3,
      });
    } else if (dst.y === src.y) {
      const sy = src.y + src.height;
      const ty = dst.y + dst.height;
      const arcY = sy + 26 + Math.abs(offset);
      positionedEdges.push({
        edge: e,
        path: `M ${sx} ${sy} C ${sx} ${arcY}, ${tx} ${arcY}, ${tx} ${ty}`,
        labelX: (sx + tx) / 2,
        labelY: arcY + 4,
      });
    } else {
      const rail = Math.max(src.x + src.width, dst.x + dst.width) + 28 + Math.abs(offset);
      const sy = src.y + src.height / 2;
      const ty = dst.y + dst.height / 2;
      positionedEdges.push({
        edge: e,
        path: `M ${src.x + src.width} ${sy} C ${rail} ${sy}, ${rail} ${ty}, ${dst.x + dst.width} ${ty}`,
        labelX: rail + 4,
        labelY: (sy + ty) / 2,
      });
    }
  }

  return {
    width: contentWidth + PAD * 2 + 40,
    height: Math.max(120, curY - V_GAP + PAD),
    nodes: positionedNodes,
    edges: positionedEdges,
  };
}
