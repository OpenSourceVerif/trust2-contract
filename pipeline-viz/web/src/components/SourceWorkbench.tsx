import React, { useMemo } from "react";
import { CompilerDiag, PipelineRun, TraceSpan } from "../types/pipeline";
import { isProofComplete, sameFile, spanContainsLine } from "../utils/span";
import Tooltip from "./Tooltip";

interface SourceWorkbenchProps {
  code: string;
  readOnlyPackage: string | null;
  mode: "inspect" | "edit" | "expanded";
  onModeChange: (mode: "inspect" | "edit" | "expanded") => void;
  onCodeChange: (code: string) => void;
  onRun: () => void;
  compiling: boolean;
  run: PipelineRun | null;
  activeSpan: TraceSpan | null;
  onSelectSpan: (span: TraceSpan | null) => void;
}

export default function SourceWorkbench({
  code,
  readOnlyPackage,
  mode,
  onModeChange,
  onCodeChange,
  onRun,
  compiling,
  run,
  activeSpan,
  onSelectSpan,
}: SourceWorkbenchProps) {
  const expandedCode =
    run?.source.state === "ready"
      ? run.source.data.expanded_rust
      : run?.source.state === "failed"
        ? run.source.partial?.expanded_rust ?? null
        : null;

  const allDiagnostics = useMemo<CompilerDiag[]>(() => {
    if (!run) return [];
    const list: CompilerDiag[] = [];
    const collect = (st: { state: string; diagnostics?: CompilerDiag[] }) => {
      if ("diagnostics" in st && st.diagnostics) list.push(...st.diagnostics);
    };
    collect(run.source);
    collect(run.mir);
    collect(run.ullbc);
    collect(run.pcg);
    collect(run.llbc);
    collect(run.whyml);
    collect(run.verify);
    return list;
  }, [run]);

  // Index VC subgoals by starting line for instant source-line badges.
  const vcLineMap = useMemo(() => {
    const map = new Map<number, { proved: number; stuck: number; labels: string[]; firstSpan: TraceSpan }>();
    if (run?.verify.state === "ready") {
      const v = run.verify.data;
      if (v.status === "verified" || v.status === "unproved") {
        for (const fn of v.functions) {
          for (const sub of fn.subgoals) {
            if (!sub.span || !sameFile(sub.span.file, "src/lib.rs")) continue;
            const line = sub.span.beg.line;
            const entry = map.get(line) ?? {
              proved: 0,
              stuck: 0,
              labels: [],
              firstSpan: sub.span,
            };
            if (isProofComplete(sub.status)) entry.proved += 1;
            else entry.stuck += 1;
            entry.labels.push(sub.explanation);
            map.set(line, entry);
          }
        }
      }
    }
    return map;
  }, [run]);

  const lines = useMemo(() => code.replace(/\n$/, "").split("\n"), [code]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      onRun();
    }
  };

  return (
    <>
      <div className="pane-toolbar">
        <div className="pane-toolbar-group">
          <div className="segmented">
            <button
              type="button"
              className={mode === "inspect" ? "active" : ""}
              onClick={() => onModeChange("inspect")}
            >
              Annotated
            </button>
            {!readOnlyPackage && (
              <button
                type="button"
                className={mode === "edit" ? "active" : ""}
                onClick={() => onModeChange("edit")}
              >
                Edit Source
              </button>
            )}
            <button
              type="button"
              className={mode === "expanded" ? "active" : ""}
              onClick={() => onModeChange("expanded")}
            >
              Macro Expanded
            </button>
          </div>
          {readOnlyPackage && <span className="tag tag-neutral">{readOnlyPackage}</span>}
        </div>

        <Tooltip label="Compile and verify across all stages (Ctrl/Cmd + Enter)">
          <button
            type="button"
            className="btn btn-primary"
            disabled={compiling}
            onClick={onRun}
          >
            <svg width="12" height="12" viewBox="0 0 16 16" fill="currentColor">
              <path d="M4 2.5v11l9-5.5-9-5.5z" />
            </svg>
            {compiling ? "Running..." : "Verify"}
          </button>
        </Tooltip>
      </div>

      {allDiagnostics.some((d) => d.level === "error") && (
        <div className="diag-banner">
          <div style={{ fontWeight: 600 }}>
            {allDiagnostics.find((d) => d.level === "error")?.message}
          </div>
          <pre>{allDiagnostics.filter((d) => d.level === "error").map((d) => d.rendered).join("\n")}</pre>
        </div>
      )}

      <div className="pane-scroll">
        {mode === "edit" && !readOnlyPackage ? (
          <div className="code-editor-wrap">
            <textarea
              className="code-input"
              value={code}
              spellCheck={false}
              onChange={(e) => onCodeChange(e.target.value)}
              onKeyDown={handleKeyDown}
            />
          </div>
        ) : mode === "expanded" ? (
          expandedCode ? (
            <div className="source-lines">
              {expandedCode.split("\n").map((ln, idx) => (
                <div key={idx} className="source-line">
                  <span className="line-num">{idx + 1}</span>
                  <span className="line-code">{ln || " "}</span>
                  <span />
                </div>
              ))}
            </div>
          ) : (
            <div className="empty-state">
              No `-Zunpretty=expanded` output available for this run.
            </div>
          )
        ) : (
          <div className="source-lines">
            {lines.map((ln, idx) => {
              const lineNo = idx + 1;
              const isLinked = spanContainsLine(activeSpan, "src/lib.rs", lineNo);
              const hasErr = allDiagnostics.some(
                (d) => d.level === "error" && spanContainsLine(d.span, "src/lib.rs", lineNo)
              );
              const vcBadge = vcLineMap.get(lineNo);
              return (
                <div
                  key={lineNo}
                  className={`source-line ${isLinked ? "linked" : ""} ${hasErr ? "diag-error" : ""}`}
                  onClick={() =>
                    onSelectSpan(
                      vcBadge?.firstSpan ?? {
                        file: "src/lib.rs",
                        beg: { line: lineNo, col: 0 },
                        end: { line: lineNo + 1, col: 0 },
                      }
                    )
                  }
                >
                  <span className="line-num">{lineNo}</span>
                  <span className="line-code">{ln || " "}</span>
                  <span className="line-badges">
                    {vcBadge && vcBadge.stuck > 0 && (
                      <Tooltip label={`Unproved VC: ${vcBadge.labels.join(", ")}`}>
                        <span className="tag tag-err">{vcBadge.stuck} Stuck</span>
                      </Tooltip>
                    )}
                    {vcBadge && vcBadge.stuck === 0 && vcBadge.proved > 0 && (
                      <Tooltip label={`Verified VCs: ${vcBadge.labels.join(", ")}`}>
                        <span className="tag tag-ok">{vcBadge.proved} Proved</span>
                      </Tooltip>
                    )}
                  </span>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </>
  );
}
