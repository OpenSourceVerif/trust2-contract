// Algebraic Data Types (ADTs) mirroring `pipeline-viz/src/model.rs` and `charon_lib::trace`.

export interface TraceLoc {
  line: number; // 1-based
  col: number;  // 0-based
}

export interface TraceSpan {
  file: string;
  beg: TraceLoc;
  end: TraceLoc;
}

export type CompileTarget =
  | { kind: "inline_source"; code: string }
  | { kind: "workspace_package"; manifest_path: string };

export type PresetEntry =
  | {
      source: "case";
      slug: string;
      title: string;
      summary: string;
      focus: string;
      code: string;
    }
  | {
      source: "package";
      name: string;
      manifest_path: string;
      code_preview: string;
    };

export type StageKind = "source" | "mir" | "ullbc" | "llbc" | "whyml" | "verify";

export type DiagLevel = "error" | "warning" | "note";

export interface CompilerDiag {
  level: DiagLevel;
  code: string | null;
  message: string;
  span: TraceSpan | null;
  label: string | null;
  rendered: string;
}

export type StageOutcome<T> =
  | {
      state: "ready";
      duration_ms: number;
      diagnostics: CompilerDiag[];
      data: T;
    }
  | {
      state: "failed";
      duration_ms: number;
      error: string;
      diagnostics: CompilerDiag[];
      partial: T | null;
    }
  | {
      state: "blocked";
      upstream: StageKind;
    };

// Stage 1: Source & Macro Expansion
export interface SourceFile {
  path: string;
  content: string;
}

export interface SourceStage {
  crate_name: string;
  files: SourceFile[];
  expanded_rust: string | null;
}

// Stage 2: `mir_promoted` Spec Extraction, Erasure & Anchor Legality
export type MirRole =
  | "Host"
  | "SpecDelimiter"
  | "SpecClosure"
  | "ErasedTemp"
  | "PlaceMention";

export interface MirLocal {
  index: number;
  name: string | null;
  ty: string;
  erased: boolean;
  span: TraceSpan | null;
}

export interface MirStmt {
  text: string;
  role: MirRole;
  span: TraceSpan | null;
}

export interface MirTerm {
  text: string;
  role: MirRole;
  targets: number[];
  span: TraceSpan | null;
}

export interface MirBlock {
  index: number;
  is_cleanup: boolean;
  statements: MirStmt[];
  terminator: MirTerm | null;
}

export type MirCaptureMode = "SharedRef" | "ByValue";

export type MirLegalityIssue =
  | "MovedOrUninit"
  | { ActiveMutBorrow: { loan_span: TraceSpan | null } };

export interface MirCapture {
  mode: MirCaptureMode;
  root_local: number;
  place: string;
  span: TraceSpan | null;
  issue: MirLegalityIssue | null;
}

export type MirSiteKind =
  | "Precondition"
  | "Postcondition"
  | {
      InlineAssert: {
        kind: "Assert" | "Assume";
        anchor: number;
        block: number;
        statement_index: number;
      };
    };

export interface MirSite {
  kind: MirSiteKind;
  closure_def_index: number;
  closure_path: string;
  span: TraceSpan | null;
  captures: MirCapture[];
}

export interface LinkedMirHost {
  fun_id: number | null;
  def_index: number;
  def_path: string;
  span: TraceSpan | null;
  locals: MirLocal[];
  before_blocks: MirBlock[];
  after_blocks: MirBlock[];
  sites: MirSite[];
}

export interface MirSpecBody {
  def_index: number;
  def_path: string;
  kind: "Closure" | "TypeInvariant";
  span: TraceSpan | null;
  stripped_drops: number;
  nested_closures: number[];
  locals: MirLocal[];
  stashed_blocks: MirBlock[];
}

export interface MirStage {
  crate_name: string;
  host_bodies: LinkedMirHost[];
  spec_bodies: MirSpecBody[];
}

// Stage 3: ULLBC Milestones
export interface IrLocal {
  index: number;
  name: string | null;
  role: "return" | "arg" | "tmp";
  ty: string;
  span: TraceSpan | null;
}

export interface CfgEdge {
  to_block: number;
  label: string;
  kind: "normal" | "branch" | "unwind";
}

export interface UllbcStmtView {
  index: number;
  kind: string;
  text: string;
  span: TraceSpan | null;
}

export interface UllbcTermView {
  kind: string;
  text: string;
  spec_closure_id: number | null;
  edges: CfgEdge[];
  span: TraceSpan | null;
}

export interface UllbcBlockView {
  id: number;
  statements: UllbcStmtView[];
  terminator: UllbcTermView;
}

export interface UllbcCfg {
  locals: IrLocal[];
  blocks: UllbcBlockView[];
}

export interface SpecCaptureView {
  spec_local: number;
  spec_local_name: string | null;
  host_rvalue: string;
}

export interface UllbcSpecClosureView {
  id: number | null;
  role: string;
  span: TraceSpan | null;
  captures: SpecCaptureView[];
  cfg: UllbcCfg | null;
}

export interface UllbcFunctionView {
  fun_id: number;
  name: string;
  short_name: string;
  signature: string;
  absorbed_spec_closure: boolean;
  span: TraceSpan | null;
  initial_cfg: UllbcCfg | null;
  final_cfg: UllbcCfg | null;
  specs: UllbcSpecClosureView[];
}

export interface UllbcStage {
  crate_name: string;
  functions: UllbcFunctionView[];
  final_pretty_text: string;
}

// Stage 4: Structured LLBC AST
export interface LlbcSwitchArm {
  label: string;
  body: LlbcStmtNode[];
}

export type LlbcStmtNode =
  | {
      kind: "leaf";
      op: string;
      text: string;
      span: TraceSpan | null;
    }
  | {
      kind: "spec_op";
      op: string;
      text: string;
      spec_closure_id: number;
      span: TraceSpan | null;
    }
  | {
      kind: "if";
      cond: string;
      then_body: LlbcStmtNode[];
      else_body: LlbcStmtNode[];
      span: TraceSpan | null;
    }
  | {
      kind: "switch";
      scrutinee: string;
      arms: LlbcSwitchArm[];
      span: TraceSpan | null;
    }
  | {
      kind: "loop";
      body: LlbcStmtNode[];
      span: TraceSpan | null;
    };

export interface LlbcSpecView {
  id: number | null;
  role: string;
  span: TraceSpan | null;
  captures: SpecCaptureView[];
  locals: IrLocal[];
  body: LlbcStmtNode[];
}

export interface LlbcTypeView {
  type_id: number;
  name: string;
  pretty: string;
  span: TraceSpan | null;
  invariants: LlbcSpecView[];
}

export interface LlbcFunctionView {
  fun_id: number;
  name: string;
  short_name: string;
  signature: string;
  span: TraceSpan | null;
  locals: IrLocal[];
  body: LlbcStmtNode[];
  specs: LlbcSpecView[];
}

export interface LlbcStage {
  crate_name: string;
  types: LlbcTypeView[];
  functions: LlbcFunctionView[];
  pretty_text: string;
}

// Stage 5: WhyML AST & `.mlw`
export interface WhymlAstNode {
  kind: string;
  domain: "expr" | "term";
  label: string;
  attrs: string[];
  span: TraceSpan | null;
  children: WhymlAstNode[];
}

export interface WhymlContractClause {
  kind: "requires" | "returns";
  binder: string | null;
  explanation: string | null;
  span: TraceSpan | null;
  term: WhymlAstNode;
}

export interface WhymlFunctionView {
  fun_id: number | null;
  whyml_name: string;
  rust_name: string | null;
  params: string[];
  ret_type: string;
  span: TraceSpan | null;
  contracts: WhymlContractClause[];
  body: WhymlAstNode | null;
}

export interface WhymlTypeView {
  type_id: number | null;
  whyml_name: string;
  kind: string;
  members: string[];
  span: TraceSpan | null;
}

export interface WhymlStage {
  crate_name: string;
  mlw_source: string;
  types: WhymlTypeView[];
  functions: WhymlFunctionView[];
}

// Stage 6: Why3 Split VCs & Proof Certificates
export type ProofNode =
  | { kind: "proved"; prover: string; time_secs: number }
  | { kind: "proved_by_parent"; prover: string; time_secs: number }
  | { kind: "stuck" }
  | { kind: "tactic"; tactic: string; children: ProofNode[] };

export interface VcSubgoal {
  index: number;
  explanation: string;
  span: TraceSpan | null;
  status: ProofNode;
  context: string;
  goal: string;
}

export interface LinkedFunctionVc {
  fun_id: number | null;
  rust_name: string | null;
  whyml_name: string;
  certificate: ProofNode;
  subgoals: VcSubgoal[];
}

export type VerifyStage =
  | {
      status: "verified";
      crate_name: string;
      elapsed_secs: number;
      functions: LinkedFunctionVc[];
    }
  | {
      status: "unproved";
      crate_name: string;
      elapsed_secs: number;
      functions: LinkedFunctionVc[];
    }
  | {
      status: "aborted";
      crate_name: string;
      elapsed_secs: number;
      log: string;
    };

export interface PipelineRun {
  total_duration_ms: number;
  source: StageOutcome<SourceStage>;
  mir: StageOutcome<MirStage>;
  ullbc: StageOutcome<UllbcStage>;
  llbc: StageOutcome<LlbcStage>;
  whyml: StageOutcome<WhymlStage>;
  verify: StageOutcome<VerifyStage>;
}
