import { useCallback, useEffect, useRef, useState } from "react";
import { compilePipeline, fetchPresets } from "../api";
import {
  CompileTarget,
  PipelineRun,
  PresetEntry,
  StageKind,
  TraceSpan,
} from "../types/pipeline";
import LlbcStageView from "./LlbcStageView";
import MirStageView from "./MirStageView";
import PcgStageView from "./PcgStageView";
import PipelineRail from "./PipelineRail";
import SourceWorkbench from "./SourceWorkbench";
import UllbcStageView from "./UllbcStageView";
import VerifyStageView from "./VerifyStageView";
import WhymlStageView from "./WhymlStageView";

function chooseInitialStage(run: PipelineRun): StageKind {
  if (run.source.state === "failed") return "source";
  if (run.mir.state === "failed") return "mir";
  if (run.ullbc.state === "failed") return "ullbc";
  if (run.llbc.state === "failed") return "llbc";

  if (run.whyml.state === "failed") {
    if (
      run.pcg.state === "ready" &&
      run.pcg.data.functions.some(
        (f) => f.status === "analyzed" && f.data.anchors.length > 0
      )
    ) {
      return "pcg";
    }
    return "whyml";
  }

  return "verify";
}

export default function App() {
  const [presets, setPresets] = useState<PresetEntry[]>([]);
  const [selectedPresetKey, setSelectedPresetKey] = useState<string>(
    "case:01_contracts_and_overflow"
  );
  const [code, setCode] = useState<string>("");
  const [packageManifest, setPackageManifest] = useState<string | null>(null);
  const [sourceMode, setSourceMode] = useState<"inspect" | "edit" | "expanded">(
    "inspect"
  );

  const [compiling, setCompiling] = useState<boolean>(false);
  const [requestError, setRequestError] = useState<string | null>(null);
  const [run, setRun] = useState<PipelineRun | null>(null);

  const [activeStage, setActiveStage] = useState<StageKind>("verify");
  const [selectedFunId, setSelectedFunId] = useState<number | null>(null);
  const [activeSpan, setActiveSpan] = useState<TraceSpan | null>(null);
  const [activeAnchorId, setActiveAnchorId] = useState<number | null>(null);

  const [leftPct, setLeftPct] = useState<number>(35);
  const [draggingSplit, setDraggingSplit] = useState<boolean>(false);

  const handleSelectFunId = useCallback((funId: number | null) => {
    setSelectedFunId(funId);
    setActiveAnchorId(null);
  }, []);

  const requestSequence = useRef(0);

  const executeTarget = useCallback(
    async (target: CompileTarget, autoPickStage: boolean) => {
      const sequence = ++requestSequence.current;
      setCompiling(true);
      setRun(null);
      setRequestError(null);
      try {
        const result = await compilePipeline(target);
        if (sequence !== requestSequence.current) return;
        setRun(result);
        if (autoPickStage) {
          setActiveStage(chooseInitialStage(result));
        }
      } catch (err) {
        if (sequence !== requestSequence.current) return;
        setRequestError(err instanceof Error ? err.message : String(err));
      } finally {
        if (sequence === requestSequence.current) setCompiling(false);
      }
    },
    []
  );

  useEffect(() => {
    fetchPresets()
      .then((items) => {
        setPresets(items);
        const first = items[0];
        if (first) {
          if (first.source === "case") {
            setSelectedPresetKey(`case:${first.slug}`);
            setCode(first.code);
            setPackageManifest(null);
            executeTarget({ kind: "inline_source", code: first.code }, true);
          } else {
            setSelectedPresetKey(`pkg:${first.manifest_path}`);
            setCode(first.code_preview);
            setPackageManifest(first.manifest_path);
            executeTarget(
              { kind: "workspace_package", manifest_path: first.manifest_path },
              true
            );
          }
        }
      })
      .catch((err) => setRequestError(String(err)));
  }, [executeTarget]);

  useEffect(() => {
    if (!draggingSplit) return;
    const onMove = (e: PointerEvent) => {
      const pct = (e.clientX / window.innerWidth) * 100;
      setLeftPct(Math.min(60, Math.max(22, pct)));
    };
    const onUp = () => setDraggingSplit(false);
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
    };
  }, [draggingSplit]);

  const handlePresetChange = (key: string) => {
    setSelectedPresetKey(key);
    setSelectedFunId(null);
    setActiveSpan(null);
    setActiveAnchorId(null);
    const found = presets.find((p) =>
      p.source === "case"
        ? `case:${p.slug}` === key
        : `pkg:${p.manifest_path}` === key
    );
    if (!found) return;
    if (found.source === "case") {
      setCode(found.code);
      setPackageManifest(null);
      if (sourceMode === "expanded") setSourceMode("inspect");
      executeTarget({ kind: "inline_source", code: found.code }, true);
    } else {
      setCode(found.code_preview);
      setPackageManifest(found.manifest_path);
      setSourceMode("inspect");
      executeTarget(
        { kind: "workspace_package", manifest_path: found.manifest_path },
        true
      );
    }
  };

  const handleRunCurrent = () => {
    setActiveAnchorId(null);
    if (packageManifest) {
      executeTarget(
        { kind: "workspace_package", manifest_path: packageManifest },
        false
      );
    } else {
      if (sourceMode === "edit") setSourceMode("inspect");
      executeTarget({ kind: "inline_source", code }, false);
    }
  };

  const activePresetMeta = (() => {
    const found = presets.find((p) =>
      p.source === "case"
        ? `case:${p.slug}` === selectedPresetKey
        : `pkg:${p.manifest_path}` === selectedPresetKey
    );
    return found?.source === "case" ? found : null;
  })();

  return (
    <div className="app-root">
      {compiling && <div className="compile-progress" />}

      <header className="topbar">
        <div className="topbar-left">
          <span className="app-title">trust2-contract Pipeline</span>
          <select
            className="preset-select"
            value={selectedPresetKey}
            onChange={(e) => handlePresetChange(e.target.value)}
          >
            <optgroup label="Phenomenon Showcases (Editable)">
              {presets
                .filter(
                  (p): p is Extract<PresetEntry, { source: "case" }> =>
                    p.source === "case"
                )
                .map((c) => (
                  <option key={c.slug} value={`case:${c.slug}`}>
                    {c.title}
                  </option>
                ))}
            </optgroup>
            <optgroup label="Workspace Cargo Packages">
              {presets
                .filter(
                  (p): p is Extract<PresetEntry, { source: "package" }> =>
                    p.source === "package"
                )
                .map((pkg) => (
                  <option
                    key={pkg.manifest_path}
                    value={`pkg:${pkg.manifest_path}`}
                  >
                    {pkg.name}
                  </option>
                ))}
            </optgroup>
          </select>
          {activePresetMeta && (
            <>
              <span className="tag tag-neutral">{activePresetMeta.focus}</span>
              <span
                style={{
                  color: "var(--ink-secondary)",
                  fontSize: 12,
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {activePresetMeta.summary}
              </span>
            </>
          )}
        </div>

        <div className="topbar-right">
          {run && (
            <span
              className="mono"
              style={{ fontSize: 11.5, color: "var(--ink-muted)", whiteSpace: "nowrap" }}
            >
              {run.total_duration_ms}ms total
            </span>
          )}
        </div>
      </header>

      <PipelineRail
        run={run}
        activeStage={activeStage}
        onSelectStage={(stage) => {
          if (stage === "source") {
            setSourceMode("expanded");
          }
          setActiveStage(stage);
        }}
      />

      {requestError && (
        <div className="diag-banner">
          <strong>Backend Error:</strong> {requestError}
        </div>
      )}

      <main className="workspace-split">
        <section className="pane-left" style={{ width: `${leftPct}%` }}>
          <SourceWorkbench
            code={code}
            readOnlyPackage={packageManifest}
            mode={sourceMode}
            onModeChange={setSourceMode}
            onCodeChange={(next) => {
              if (next === code) return;
              // Pending results belong to the previous source revision.
              ++requestSequence.current;
              setCompiling(false);
              setRun(null);
              setRequestError(null);
              setSelectedFunId(null);
              setActiveSpan(null);
              setActiveAnchorId(null);
              setCode(next);
              setPackageManifest(null);
            }}
            onRun={handleRunCurrent}
            compiling={compiling}
            run={run}
            activeSpan={activeSpan}
            onSelectSpan={setActiveSpan}
          />
        </section>

        <div
          className={`split-handle ${draggingSplit ? "dragging" : ""}`}
          onPointerDown={() => setDraggingSplit(true)}
        />

        <section className="pane-right">
          {!run ? (
            <div className="empty-state">
              {compiling
                ? "Compiling and proving contracts..."
                : "Select a preset or click Verify."}
            </div>
          ) : activeStage === "source" ? (
            <div className="pane-scroll">
              <div className="section-header">
                <span>
                  Stage 1: Proc-Macro Expanded Crate (`rustc -Zunpretty=expanded`)
                </span>
                <span className="tag tag-spec">trust2-contract/verify</span>
              </div>
              {run.source.state === "ready" && run.source.data.expanded_rust ? (
                <pre className="formula-block" style={{ margin: 14 }}>
                  {run.source.data.expanded_rust}
                </pre>
              ) : (
                <div className="empty-state">
                  Macro expansion output unavailable.
                </div>
              )}
            </div>
          ) : activeStage === "mir" ? (
            <MirStageView
              outcome={run.mir}
              selectedFunId={selectedFunId}
              onSelectFunId={handleSelectFunId}
              activeSpan={activeSpan}
              onSelectSpan={setActiveSpan}
            />
          ) : activeStage === "ullbc" ? (
            <UllbcStageView
              outcome={run.ullbc}
              selectedFunId={selectedFunId}
              onSelectFunId={handleSelectFunId}
              activeSpan={activeSpan}
              onSelectSpan={setActiveSpan}
              activeAnchorId={activeAnchorId}
              onSelectAnchor={setActiveAnchorId}
            />
          ) : activeStage === "pcg" ? (
            <PcgStageView
              outcome={run.pcg}
              selectedFunId={selectedFunId}
              onSelectFunId={handleSelectFunId}
              activeSpan={activeSpan}
              onSelectSpan={setActiveSpan}
              activeAnchorId={activeAnchorId}
              onSelectAnchor={setActiveAnchorId}
            />
          ) : activeStage === "llbc" ? (
            <LlbcStageView
              outcome={run.llbc}
              selectedFunId={selectedFunId}
              onSelectFunId={handleSelectFunId}
              activeSpan={activeSpan}
              onSelectSpan={setActiveSpan}
              activeAnchorId={activeAnchorId}
              onSelectAnchor={setActiveAnchorId}
            />
          ) : activeStage === "whyml" ? (
            <WhymlStageView
              outcome={run.whyml}
              selectedFunId={selectedFunId}
              onSelectFunId={handleSelectFunId}
              activeSpan={activeSpan}
              onSelectSpan={setActiveSpan}
            />
          ) : (
            <VerifyStageView
              outcome={run.verify}
              selectedFunId={selectedFunId}
              onSelectFunId={handleSelectFunId}
              activeSpan={activeSpan}
              onSelectSpan={setActiveSpan}
            />
          )}
        </section>
      </main>
    </div>
  );
}
