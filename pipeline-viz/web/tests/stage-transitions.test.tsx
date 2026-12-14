import assert from "node:assert/strict";
import { test } from "node:test";
import { act, create } from "react-test-renderer";
import React, { type ReactElement } from "react";
import LlbcStageView from "../src/components/LlbcStageView";
import WhymlStageView from "../src/components/WhymlStageView";
import VerifyStageView from "../src/components/VerifyStageView";
import { sameFile, spansOverlap } from "../src/utils/span";
import type { StageOutcome, LlbcStage, WhymlStage, VerifyStage } from "../src/types/pipeline";

const props = {
  selectedFunId: null, onSelectFunId: () => {}, activeSpan: null,
  onSelectSpan: () => {}, activeAnchorId: null, onSelectAnchor: () => {},
};
function transitions<T>(render: (outcome: StageOutcome<T>) => ReactElement, data: T, alternate?: T) {
  const ready: StageOutcome<T> = { state: "ready", duration_ms: 0, diagnostics: [], data };
  const tree = create(render(ready));
  for (const outcome of [
    { state: "blocked", upstream: "source" }, ready,
    { state: "failed", duration_ms: 0, error: "invalid source", diagnostics: [], partial: null }, ready,
    ...(alternate ? [{ ...ready, data: alternate }, ready] : []),
  ] satisfies StageOutcome<T>[]) {
    act(() => tree.update(render(outcome)));
    assert.notEqual(tree.toJSON(), null);
  }
  act(() => tree.unmount());
}

test("LLBC survives ready/blocked/failed transitions", () => {
  transitions<LlbcStage>(outcome => <LlbcStageView {...props} outcome={outcome} />,
    { crate_name: "test", functions: [], types: [], pretty_text: "" });
});
test("WhyML survives ready/blocked/failed transitions", () => {
  transitions<WhymlStage>(outcome => <WhymlStageView {...props} outcome={outcome} />,
    { crate_name: "test", functions: [], types: [], mlw_source: "" });
});
test("verification survives aborted and upstream failures", () => {
  transitions<VerifyStage>(outcome => <VerifyStageView {...props} outcome={outcome} />,
    { status: "verified", crate_name: "test", elapsed_secs: 0, functions: [] },
    { status: "aborted", crate_name: "test", elapsed_secs: 0, log: "failure" });
});
test("source identity does not alias another crate and line clicks include Unicode columns", () => {
  assert.equal(sameFile("src/lib.rs", "/rustc/library/src/lib.rs"), false);
  assert.equal(sameFile("src/lib.rs", "trust2-contract/src/lib.rs"), false);
  assert.equal(sameFile("./src/lib.rs", "src/lib.rs"), true);
  const line = { file: "src/lib.rs", beg: { line: 3, col: 0 }, end: { line: 4, col: 0 } };
  assert.equal(spansOverlap(line, { ...line, beg: { line: 3, col: 40 }, end: { line: 3, col: 45 } }), true);
  assert.equal(spansOverlap(line, { ...line, beg: { line: 4, col: 0 }, end: { line: 4, col: 5 } }), false);
});

test("a late response cannot overwrite the selected preset", async () => {
  const { default: App } = await import("../src/components/App");
  const { default: SourceWorkbench } = await import("../src/components/SourceWorkbench");
  const originalFetch = globalThis.fetch;
  const pending: ((response: Response) => void)[] = [];
  globalThis.fetch = async (input) => {
    if (input === "/api/presets") return Response.json(["first", "second"].map(slug => ({
      source: "case", slug, title: slug, summary: "", focus: "", code: slug,
    })));
    return new Promise<Response>(resolve => pending.push(resolve));
  };
  const blocked = { state: "blocked", upstream: "source" } as const;
  const result = (name: string) => ({
    total_duration_ms: 0,
    source: { state: "ready", duration_ms: 0, diagnostics: [], data: { crate_name: name, files: [], expanded_rust: null } },
    mir: blocked, ullbc: blocked, pcg: blocked, llbc: blocked, whyml: blocked, verify: blocked,
  });
  let tree: ReturnType<typeof create> | undefined;
  try {
    await act(async () => { tree = create(<App />); });
    await act(async () => { tree!.root.findByProps({ className: "preset-select" }).props.onChange({ target: { value: "case:second" } }); });
    assert.equal(pending.length, 2);
    await act(async () => pending[1](Response.json(result("second"))));
    assert.equal(tree!.root.findByType(SourceWorkbench).props.run.source.data.crate_name, "second");
    await act(async () => pending[0](Response.json(result("first"))));
    assert.equal(tree!.root.findByType(SourceWorkbench).props.run.source.data.crate_name, "second");
  } finally {
    act(() => tree?.unmount());
    globalThis.fetch = originalFetch;
  }
});
