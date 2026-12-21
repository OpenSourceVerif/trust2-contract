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

export type StageKind =
  | "source"
  | "mir"
  | "ullbc"
  | "pcg"
  | "llbc"
  | "whyml"
  | "verify";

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
        kind: "Assert" | "Assume" | "SplitCase" | "LoopInvariant";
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

// Stage 3: ULLBC Milestones & `rustc` Borrow-Set Migration
export interface IrLocal {
  index: number;
  name: string | null;
  role: "return" | "arg" | "tmp";
  ty: string;
  span: TraceSpan | null;
}

export type PcgAnchorKind = "expand" | "collapse" | "borrow" | "resolve";

export interface PcgAnchorRef {
  anchor_id: number;
  code: string;
  kind: PcgAnchorKind;
  summary: string;
}

export interface BorrowPointView {
  synthetic: boolean;
  loans_before: number[];
  loans_after: number[];
  reserved_loan: number | null;
}

export interface LoanView {
  id: number;
  block: number;
  statement_index: number;
  borrowed_local: number;
  assigned_local: number;
  borrowed_place: string;
  assigned_place: string;
  is_mutable: boolean;
  region: number;
}

export interface RefRegionView {
  local: number;
  local_name: string | null;
  region: number;
}

export interface OutlivesEdgeView {
  longer: number;
  shorter: number;
}

export type CfgBorrowckView =
  | {
      status: "adapted";
      stage: string;
      loans: LoanView[];
      ref_regions: RefRegionView[];
      outlives: OutlivesEdgeView[];
    }
  | {
      status: "unsupported";
      stage: string;
      reason: string;
    };

export interface CfgEdge {
  to_block: number;
  label: string;
  kind: "normal" | "branch" | "unwind";
  pcg_anchors: PcgAnchorRef[];
}

export interface UllbcStmtView {
  index: number;
  kind: string;
  text: string;
  span: TraceSpan | null;
  borrow_point: BorrowPointView | null;
  pcg_anchors: PcgAnchorRef[];
}

export interface UllbcTermView {
  kind: string;
  text: string;
  spec_closure_id: number | null;
  edges: CfgEdge[];
  span: TraceSpan | null;
  borrow_point: BorrowPointView | null;
  pcg_anchors: PcgAnchorRef[];
}

export interface UllbcBlockView {
  id: number;
  statements: UllbcStmtView[];
  terminator: UllbcTermView;
}

export interface UllbcCfg {
  locals: IrLocal[];
  blocks: UllbcBlockView[];
  borrowck: CfgBorrowckView | null;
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

// Stage 4: Pre-structure ULLBC-PCG 4-Phase Solver & Anchor Placement
export type PcgNodeKind =
  | "place"
  | "deref_place"
  | "lifetime_proj"
  | "caller_proj"
  | "constant_proj"
  | "string_proj"
  | "call"
  | "prev_ref";

export interface PcgNodeView {
  id: string;
  kind: PcgNodeKind;
  label: string;
  capability: "E" | "e" | "R" | "W" | null;
  expanded: boolean;
  detail: string;
}

export type PcgEdgeKind =
  | "field"
  | "borrow_mut"
  | "borrow_shared"
  | "deref"
  | "borrow_flow"
  | "call_abstraction"
  | "borrow_expansion"
  | "projection_expansion"
  | "delegation"
  | "raw_deref"
  | "loop_abstraction"
  | "alias";

export interface PcgEdgeView {
  from: string;
  to: string;
  kind: PcgEdgeKind;
  label: string;
  path_condition: string | null;
  detail: string;
}

export interface PcgGraphView {
  nodes: PcgNodeView[];
  edges: PcgEdgeView[];
}

export interface PcgActionStepView {
  kind: string;
  label: string;
  path_condition: string | null;
  anchor_id: number | null;
  after: PcgGraphView;
}

export type PcgPhaseKey =
  | "pre_operands"
  | "post_operands"
  | "pre_main"
  | "post_main";

export interface PcgPhaseView {
  phase: PcgPhaseKey;
  before: PcgGraphView;
  queries: string[];
  actions: PcgActionStepView[];
  after: PcgGraphView;
}

export interface PcgPointView {
  block: number;
  statement_index: number;
  is_terminator: boolean;
  stmt_text: string;
  span: TraceSpan | null;
  loans_before: number[];
  loans_after: number[];
  live_refs_after: string[];
  initial_graph: PcgGraphView;
  phases: PcgPhaseView[];
}

export interface PcgIncomingView {
  from_block: number | null;
  actions: PcgActionStepView[];
}

export interface PcgBlockView {
  block: number;
  successors: number[];
  incoming: PcgIncomingView[];
  entry: PcgGraphView;
  exit: PcgGraphView;
}

export interface PcgAnchorView {
  anchor_id: number;
  code: string;
  kind: PcgAnchorKind;
  summary: string;
  ullbc_origin: string;
  ullbc_block: number;
  ullbc_stmt: number | null;
  edge_to_block: number | null;
  phase: PcgPhaseKey | null;
  path_condition: string | null;
  llbc_placements: string[];
  span: TraceSpan | null;
}

export interface PcgFunctionView {
  points: PcgPointView[];
  blocks: PcgBlockView[];
  anchors: PcgAnchorView[];
  annotated_ullbc: UllbcCfg;
  anchored_llbc: LlbcStmtNode[] | null;
}

export type PcgFunctionOutcome =
  | {
      status: "analyzed";
      fun_id: number;
      name: string;
      short_name: string;
      signature: string;
      span: TraceSpan | null;
      loan_count: number;
      data: PcgFunctionView;
    }
  | {
      status: "unsupported";
      fun_id: number;
      name: string;
      short_name: string;
      signature: string;
      span: TraceSpan | null;
      reason: string;
    };

export interface PcgStage {
  crate_name: string;
  functions: PcgFunctionOutcome[];
}

// Stage 5: Structured LLBC AST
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
      kind: "pcg_anchor";
      anchor_id: number;
      code: string;
      op: PcgAnchorKind;
      summary: string;
      ullbc_origin: string;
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
  anchored_body: LlbcStmtNode[] | null;
  specs: LlbcSpecView[];
}

export interface LlbcStage {
  crate_name: string;
  types: LlbcTypeView[];
  functions: LlbcFunctionView[];
  pretty_text: string;
}

// Stage 6: WhyML AST & `.mlw`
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

// Stage 7: Why3 Split VCs & Proof Certificates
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
  pcg: StageOutcome<PcgStage>;
  llbc: StageOutcome<LlbcStage>;
  whyml: StageOutcome<WhymlStage>;
  verify: StageOutcome<VerifyStage>;
}
