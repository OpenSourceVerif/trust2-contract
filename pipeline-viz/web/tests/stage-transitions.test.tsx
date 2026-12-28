import assert from "node:assert/strict";
import { test } from "node:test";
import { act, create } from "react-test-renderer";
import React, { type ReactElement } from "react";
import LlbcStageView from "../src/components/LlbcStageView";
import WhymlStageView from "../src/components/WhymlStageView";
import VerifyStageView from "../src/components/VerifyStageView";
import PipelineRail from "../src/components/PipelineRail";
import { sameFile, spanContainsLine, spansOverlap } from "../src/utils/span";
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

for (const timing of ["after verification", "during verification"]) {
  test(`editing ${timing} invalidates the previous proof`, async () => {
    const { default: App } = await import("../src/components/App");
    const { default: SourceWorkbench } = await import("../src/components/SourceWorkbench");
    const original = globalThis.fetch;
    let resolve!: (response: Response) => void;
    const pending = new Promise<Response>(done => { resolve = done; });
    globalThis.fetch = async input => input === "/api/presets"
      ? Response.json([{ source: "case", slug: "test", title: "test", code: "assert!(true);" }])
      : pending;
    const blocked = { state: "blocked", upstream: "source" };
    const proved = { kind: "proved", prover: "z3", time_secs: 0 };
    const span = { file: "src/lib.rs", beg: { line: 1, col: 0 }, end: { line: 1, col: 14 } };
    const finish = () => resolve(Response.json({
      total_duration_ms: 1, mir: blocked, ullbc: blocked, pcg: blocked, llbc: blocked, whyml: blocked,
      source: { state: "ready", diagnostics: [], data: { files: [], expanded_rust: null } },
      verify: { state: "ready", diagnostics: [], data: {
        status: "verified", elapsed_secs: 0, crate_name: "test",
        functions: [{ fun_id: 0, whyml_name: "f", certificate: proved,
          subgoals: [{ index: 0, explanation: "assertion", goal: "true", context: "", status: proved, span }] }],
      } },
    }));
    let tree: ReturnType<typeof create> | undefined;
    const editor = () => tree!.root.findByType(SourceWorkbench);
    try {
      await act(async () => { tree = create(<App />); });
      if (timing === "after verification") {
        await act(async () => finish());
        assert.equal(editor().findByProps({ className: "line-badges" }).children.length, 1);
      }
      act(() => editor().props.onModeChange("edit"));
      act(() => tree!.root.findByType("textarea").props.onChange({ target: { value: "assert!(false);" } }));
      act(() => editor().props.onModeChange("inspect"));
      if (timing === "during verification") await act(async () => finish());
      assert.equal(editor().props.code, "assert!(false);");
      assert.equal(editor().findByProps({ className: "line-badges" }).children.length, 0);
      assert.equal(editor().props.run, null);
      assert.equal(editor().props.compiling, false);
    } finally {
      act(() => tree?.unmount());
      globalThis.fetch = original;
    }
  });
}

test("an unproved certificate with missing split tasks remains visible", () => {
  const outcome: StageOutcome<VerifyStage> = {
    state: "ready", diagnostics: [], duration_ms: 1,
    data: { status: "unproved", crate_name: "test", elapsed_secs: 0,
      functions: [{ fun_id: 0, rust_name: "f", whyml_name: "f", certificate: { kind: "stuck" }, subgoals: [] }] },
  };
  const blocked = { state: "blocked", upstream: "source" } as const;
  const run = { total_duration_ms: 1, source: blocked, mir: blocked, ullbc: blocked,
    pcg: blocked, llbc: blocked, whyml: blocked, verify: outcome };
  const tree = create(<>
    <PipelineRail run={run} activeStage="verify" onSelectStage={() => {}} />
    <VerifyStageView {...props} outcome={outcome} />
  </>);
  const text = JSON.stringify(tree.toJSON());
  act(() => tree.unmount());
  assert.doesNotMatch(text, /0 Stuck|No verification conditions generated/);
  assert.match(text, /Crate Unproved/);
  assert.match(text, /Unproved · no split VC details/);
  assert.match(text, /No split VC details available/);
});

test("a source-line selection ends before the next line", () => {
  const line = { file: "src/lib.rs", beg: { line: 3, col: 0 }, end: { line: 4, col: 0 } };
  assert.equal(spanContainsLine(line, line.file, 3), true);
  assert.equal(spanContainsLine(line, line.file, 4), false);
  assert.equal(spanContainsLine({ ...line, end: { line: 4, col: 1 } }, line.file, 4), true);
  assert.equal(spanContainsLine({ ...line, end: line.beg }, line.file, 3), true);
});
