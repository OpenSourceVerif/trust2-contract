// Layered Sugiyama-style DAG layout for MIR and ULLBC control-flow graphs.

export interface LayoutBlockInput {
  id: number;
  lineCount: number;
  edges: { to: number; label: string; kind: "normal" | "branch" | "unwind" }[];
}

export interface PositionedBlock {
  id: number;
  x: number;
  y: number;
  width: number;
  height: number;
  layer: number;
}

export interface PositionedEdge {
  from: number;
  to: number;
  label: string;
  kind: "normal" | "branch" | "unwind";
  isBackEdge: boolean;
  path: string;
  labelX: number;
  labelY: number;
}

export interface CfgLayoutResult {
  width: number;
  height: number;
  nodes: Map<number, PositionedBlock>;
  edges: PositionedEdge[];
}

const NODE_WIDTH = 336;
const HEADER_HEIGHT = 28;
const LINE_HEIGHT = 20;
const BODY_PAD = 12;
const H_GAP = 48;
const V_GAP = 54;
const MARGIN = 28;

export function computeCfgLayout(blocks: LayoutBlockInput[]): CfgLayoutResult {
  if (blocks.length === 0) {
    return { width: 200, height: 120, nodes: new Map(), edges: [] };
  }

  const byId = new Map<number, LayoutBlockInput>();
  for (const b of blocks) byId.set(b.id, b);

  // 1. DFS from entry block to detect back-edges in cycles.
  const backEdges = new Set<string>();
  const state = new Map<number, "visiting" | "done">();
  const dfs = (u: number) => {
    state.set(u, "visiting");
    const blk = byId.get(u);
    if (blk) {
      for (const e of blk.edges) {
        if (!byId.has(e.to)) continue;
        const st = state.get(e.to);
        if (st === "visiting") {
          backEdges.add(`${u}->${e.to}`);
        } else if (!st) {
          dfs(e.to);
        }
      }
    }
    state.set(u, "done");
  };
  for (const b of blocks) {
    if (!state.has(b.id)) dfs(b.id);
  }

  // 2. Longest-path layer assignment on the DAG (ignoring back-edges).
  const layers = new Map<number, number>();
  for (const b of blocks) layers.set(b.id, 0);

  let changed = true;
  let guard = 0;
  while (changed && guard < blocks.length + 2) {
    changed = false;
    guard += 1;
    for (const b of blocks) {
      const uLayer = layers.get(b.id) ?? 0;
      for (const e of b.edges) {
        if (!byId.has(e.to) || backEdges.has(`${b.id}->${e.to}`)) continue;
        // Place unwind cleanup blocks slightly offset without forcing deep main-path shifts if already deeper
        const nextL = uLayer + 1;
        if ((layers.get(e.to) ?? 0) < nextL) {
          layers.set(e.to, nextL);
          changed = true;
        }
      }
    }
  }

  // Group blocks by layer and order by barycenter of parents to minimize crossings.
  const maxLayer = Math.max(0, ...Array.from(layers.values()));
  const layerBuckets: LayoutBlockInput[][] = Array.from({ length: maxLayer + 1 }, () => []);
  for (const b of blocks) {
    layerBuckets[layers.get(b.id) ?? 0].push(b);
  }

  const parents = new Map<number, number[]>();
  for (const b of blocks) {
    for (const e of b.edges) {
      if (!byId.has(e.to) || backEdges.has(`${b.id}->${e.to}`)) continue;
      const list = parents.get(e.to) ?? [];
      list.push(b.id);
      parents.set(e.to, list);
    }
  }

  const orderIndex = new Map<number, number>();
  layerBuckets[0].forEach((b, idx) => orderIndex.set(b.id, idx));
  for (let l = 1; l <= maxLayer; l++) {
    layerBuckets[l].sort((a, b) => {
      const pa = parents.get(a.id) ?? [];
      const pb = parents.get(b.id) ?? [];
      const avgA = pa.length ? pa.reduce((s, id) => s + (orderIndex.get(id) ?? 0), 0) / pa.length : a.id;
      const avgB = pb.length ? pb.reduce((s, id) => s + (orderIndex.get(id) ?? 0), 0) / pb.length : b.id;
      return avgA - avgB || a.id - b.id;
    });
    layerBuckets[l].forEach((b, idx) => orderIndex.set(b.id, idx));
  }

  const maxCols = Math.max(1, ...layerBuckets.map((row) => row.length));
  const totalContentWidth = maxCols * NODE_WIDTH + (maxCols - 1) * H_GAP;

  const nodes = new Map<number, PositionedBlock>();
  let currentY = MARGIN;
  for (let l = 0; l <= maxLayer; l++) {
    const row = layerBuckets[l];
    if (row.length === 0) continue;
    const rowWidth = row.length * NODE_WIDTH + (row.length - 1) * H_GAP;
    const startX = MARGIN + (totalContentWidth - rowWidth) / 2;
    let rowMaxH = 0;
    row.forEach((b, colIdx) => {
      const h = HEADER_HEIGHT + BODY_PAD + Math.max(1, b.lineCount) * LINE_HEIGHT;
      rowMaxH = Math.max(rowMaxH, h);
      nodes.set(b.id, {
        id: b.id,
        x: startX + colIdx * (NODE_WIDTH + H_GAP),
        y: currentY,
        width: NODE_WIDTH,
        height: h,
        layer: l,
      });
    });
    currentY += rowMaxH + V_GAP;
  }

  const edges: PositionedEdge[] = [];
  for (const b of blocks) {
    const src = nodes.get(b.id);
    if (!src) continue;
    const outCount = b.edges.length;
    b.edges.forEach((e, idx) => {
      const dst = nodes.get(e.to);
      if (!dst) return;
      const isBack = backEdges.has(`${b.id}->${e.to}`) || dst.y <= src.y;
      const spread = outCount > 1 ? ((idx / (outCount - 1)) - 0.5) * Math.min(120, src.width * 0.45) : 0;
      const sx = src.x + src.width / 2 + spread;
      const sy = src.y + src.height;

      if (!isBack) {
        const tx = dst.x + dst.width / 2;
        const ty = dst.y;
        const dy = Math.max(28, (ty - sy) * 0.48);
        const path = `M ${sx} ${sy} C ${sx} ${sy + dy}, ${tx} ${ty - dy}, ${tx} ${ty}`;
        edges.push({
          from: b.id,
          to: e.to,
          label: e.label,
          kind: e.kind,
          isBackEdge: false,
          path,
          labelX: (sx + tx) / 2,
          labelY: (sy + ty) / 2 - 4,
        });
      } else {
        const rightRail = Math.max(src.x + src.width, dst.x + dst.width) + 34;
        const ty = dst.y + HEADER_HEIGHT / 2;
        const tx = dst.x + dst.width;
        const path = `M ${sx} ${sy} C ${sx} ${sy + 26}, ${rightRail} ${sy + 26}, ${rightRail} ${(sy + ty) / 2} C ${rightRail} ${ty}, ${tx + 28} ${ty}, ${tx} ${ty}`;
        edges.push({
          from: b.id,
          to: e.to,
          label: e.label,
          kind: e.kind,
          isBackEdge: true,
          path,
          labelX: rightRail + 4,
          labelY: (sy + ty) / 2,
        });
      }
    });
  }

  return {
    width: totalContentWidth + MARGIN * 2 + 64,
    height: Math.max(180, currentY - V_GAP + MARGIN),
    nodes,
    edges,
  };
}
