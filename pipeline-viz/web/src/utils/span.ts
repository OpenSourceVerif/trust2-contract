import { ProofNode, TraceSpan } from "../types/pipeline";

export function spansOverlap(a: TraceSpan | null | undefined, b: TraceSpan | null | undefined): boolean {
  if (!a || !b) return false;
  if (!sameFile(a.file, b.file)) return false;
  const aStart = a.beg.line * 100000 + a.beg.col;
  const aEnd = a.end.line * 100000 + a.end.col;
  const bStart = b.beg.line * 100000 + b.beg.col;
  const bEnd = b.end.line * 100000 + b.end.col;
  return aStart < bEnd && bStart < aEnd;
}

export function spanContainsLine(span: TraceSpan | null | undefined, file: string, line: number): boolean {
  if (!span || !sameFile(span.file, file)) return false;
  if (line === span.beg.line) return true;
  return line > span.beg.line &&
    (line < span.end.line || (line === span.end.line && span.end.col > 0));
}

export function sameFile(a: string, b: string): boolean {
  if (a === b) return true;
  const normA = a.replace(/^\.\//, "");
  const normB = b.replace(/^\.\//, "");
  return normA === normB;
}

export function formatSpanShort(span: TraceSpan | null | undefined): string {
  if (!span) return "";
  if (span.beg.line === span.end.line) {
    return `L${span.beg.line}:${span.beg.col + 1}-${span.end.col + 1}`;
  }
  return `L${span.beg.line}-L${span.end.line}`;
}

export function isProofComplete(node: ProofNode): boolean {
  switch (node.kind) {
    case "proved":
    case "proved_by_parent":
      return true;
    case "stuck":
      return false;
    case "tactic":
      return node.children.every(isProofComplete);
  }
}

export function summarizeProofProver(node: ProofNode): string {
  switch (node.kind) {
    case "proved":
    case "proved_by_parent":
      return `${node.prover} (${Math.round(node.time_secs * 1000)}ms)`;
    case "stuck":
      return "Stuck";
    case "tactic": {
      const ok = node.children.filter(isProofComplete).length;
      return `${node.tactic} (${ok}/${node.children.length})`;
    }
  }
}
