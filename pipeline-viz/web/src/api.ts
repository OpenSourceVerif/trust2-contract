import { CompileTarget, PipelineRun, PresetEntry } from "./types/pipeline";

export async function fetchPresets(): Promise<PresetEntry[]> {
  const res = await fetch("/api/presets");
  if (!res.ok) {
    throw new Error(`Failed to load presets (${res.status})`);
  }
  return res.json();
}

export async function compilePipeline(target: CompileTarget): Promise<PipelineRun> {
  const res = await fetch("/api/compile", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(target),
  });
  if (!res.ok) {
    const body = await res.json().catch(() => ({ error: res.statusText }));
    throw new Error(body.error ?? `Compilation request failed (${res.status})`);
  }
  return res.json();
}
