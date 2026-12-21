//! Static viewer data. DOT is derived exclusively from computed graph snapshots.
use crate::*;
use charon_lib::{
    ast::{BodyBorrowckInfo, FunDecl, TranslatedCrate},
    formatter::{AstFormatter, IntoFormatter},
    pretty::FmtWithCtx,
};
use serde::Serialize;
use std::{collections::BTreeSet, fs, path::Path};

#[derive(Serialize)]
pub struct SourcePos {
    pub line: usize,
    pub column: usize,
}
#[derive(Serialize)]
pub struct SourceSpan {
    pub low: SourcePos,
    pub high: SourcePos,
}
#[derive(Serialize)]
pub struct ViewerPoint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_unblock: Option<ReturnUnblock>,
    pub statement: String,
    pub span: Option<SourceSpan>,
    pub steps: Vec<ViewerStep>,
    pub action_labels: Vec<String>,
    #[serde(flatten)]
    pub result: PointResult,
}
/// Indices refer to the original PostMain graph, including its edge conditions.
#[derive(Serialize)]
pub struct ReturnUnblock {
    pub dot: String,
    pub roots: BTreeSet<Node>,
    pub leaf_batches: Vec<Vec<usize>>,
    /// Remaining blocking edges if a cycle prevents a complete replay.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stalled: Vec<usize>,
}

fn return_unblock(location: Location, graph: &Graph) -> ReturnUnblock {
    let roots: BTreeSet<_> = graph.edges.iter()
        .flat_map(|edge| edge.sources().into_iter().chain(edge.targets()))
        .filter(|node| matches!(node, Node::ArgumentProjection { .. }))
        .collect();
    let mut reached = BTreeSet::new();
    let mut frontier = roots.clone();
    while !frontier.is_empty() {
        let mut next = BTreeSet::new();
        for (index, edge) in graph.edges.iter().enumerate() {
            if edge.sources().iter().any(|n| frontier.contains(n)) && reached.insert(index) {
                next.extend(edge.targets());
            }
        }
        frontier = next;
    }
    let mut leaf_batches = Vec::new();
    while !reached.is_empty() {
        let blocked: BTreeSet<_> = reached.iter().flat_map(|&i| graph.edges[i].sources()).collect();
        let leaves: Vec<_> = reached.iter().copied().filter(|&i| {
            graph.edges[i].targets().iter().all(|n| !blocked.contains(n))
        }).collect();
        if leaves.is_empty() { break; }
        for index in &leaves { reached.remove(index); }
        leaf_batches.push(leaves);
    }
    ReturnUnblock {
        dot: format!("bb{}-{}-return-unblock.dot", location.block.index(), location.statement_index),
        roots,
        leaf_batches,
        stalled: reached.into_iter().collect(),
    }
}
#[derive(Serialize)]
pub struct ViewerStep {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub erased_read_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folded_header_origin: Option<(usize, usize)>,
    pub kind: &'static str,
    pub phase: Option<EvalStmtPhase>,
    pub action_index: Option<usize>,
    pub label: String,
    pub dot: String,
    pub graph: Graph,
}
#[derive(Serialize)]
pub struct ViewerData {
    pub schema_version: u32,
    pub name: String,
    pub signature: String,
    pub source: String,
    pub source_start_line: usize,
    pub locals: Vec<LocalInfo>,
    pub points: Vec<ViewerPoint>,
    pub blocks: Vec<BlockResult>,
    pub borrowck_source: String,
    pub analysis_stage: &'static str,
    pub function_id: charon_lib::ast::FunDeclId,
    pub body_fingerprint: String,
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}
pub fn place_name(p: Place, locals: &[LocalInfo]) -> String {
    let id = p.local();
    if let Place::Field { .. } = p
        && let Some(field) = locals.get(id.index()).and_then(|local| local.field(p))
    {
        if matches!(field.projection, LayoutProjection::BoxDeref(())) {
            return format!("*{}", place_name(field.parent, locals));
        }
        if let LayoutProjection::Downcast(v) = field.projection {
            let variant = field.name.clone().unwrap_or_else(|| v.index().to_string());
            return format!("{}@{variant}", place_name(field.parent, locals));
        }
        if let LayoutProjection::DynamicIndex(index) = field.projection {
            return format!("{}[{}]", place_name(field.parent, locals),
                place_name(Place::Local(index), locals));
        }
        if let LayoutProjection::ConstantIndex { offset, from_end, .. } = field.projection {
            let sign = if from_end { "-" } else { "" };
            return format!("{}[{sign}{offset}]", place_name(field.parent, locals));
        }
        if let LayoutProjection::Subslice { from, to, from_end } = field.projection {
            let sign = if from_end { "-" } else { "" };
            return format!("{}[{from}..{sign}{to}]", place_name(field.parent, locals));
        }
        let LayoutProjection::Field(index) = field.projection else { unreachable!() };
        let name = field
            .name
            .clone()
            .unwrap_or_else(|| index.index().to_string());
        return format!("{}.{name}", place_name(field.parent, locals));
    }
    let name = locals
        .iter()
        .find(|l| l.id == id)
        .and_then(|l| l.name.as_deref());
    let base = name
        .map(str::to_owned)
        .unwrap_or_else(|| format!("_{}", id.index()));
    if let Some(parent) = p.deref_parent() {
        format!("(*{})", place_name(parent, locals))
    } else {
        base
    }
}
pub fn projection_name(p: LifetimeProjection, locals: &[LocalInfo]) -> String {
    let region = if p.operand_region.is_none() && locals[p.reference.index()].is_static_region(p.region) {
        "static".to_owned()
    } else {
        p.region.index().to_string()
    };
    let mut s = format!("{}|'{region}", place_name(p.place(), locals));
    if let Some(label) = p.base_label {
        s.push_str(&format!(" [old @ {label}]"));
    }
    if let Some(label) = p.label {
        match label {
            ProjectionLabel::Before(at) => {
                s.push_str(&format!(" @ {} {:?}", at.location, at.phase))
            }
            ProjectionLabel::Future | ProjectionLabel::BeforeErasedMirPoint { .. } | ProjectionLabel::After { .. } | ProjectionLabel::Loop { .. } => s.push_str(&format!(" @ {label}")),
        }
    }
    s
}
pub fn node_name(node: Node, locals: &[LocalInfo]) -> String {
    match node {
        Node::ArgumentProjection { argument, region } => format!(
            "caller({})|'{}",
            place_name(Place::Local(argument), locals),
            region.index()
        ),
        Node::PreviousPlace { place, snapshot } => {
            format!("{} [old @ {snapshot}]", place_name(place, locals))
        }
        Node::Place(p) => place_name(p, locals),
        Node::ConstantProjection(p) => format!(
            "global {}{}↓'?{}", p.global,
            p.promoted.map_or_else(String::new, |index| format!(" promoted[{index}]")),
            p.compiler_region,
        ),
        Node::StringProjection(p) => format!(
            "{} literal #{}↓'?{}{}", if p.bytes { "byte string" } else { "string" }, p.literal, p.compiler_region,
            p.label.map_or_else(String::new, |label| format!(" @ {label}")),
        ),
        Node::LifetimeProjection(p) => projection_name(p, locals),
    }
}
fn edge_name(edge: &Edge, locals: &[LocalInfo]) -> String {
    let source = edge
        .sources()
        .iter()
        .map(|n| node_name(*n, locals))
        .collect::<Vec<_>>()
        .join(", ");
    let kind = match edge {
        Edge::ProjectionExpansion { .. } => "Lifetime projection expansion",
        Edge::BorrowExpansion { .. } => "Borrowed field expansion",
        Edge::CallAbstraction { .. } => "Call abstraction",
        Edge::LocalLoopAbstraction { .. } | Edge::LoopAbstraction { .. }
        | Edge::ProjectionLoopAbstraction { .. } => "Loop abstraction",
        Edge::InitialBorrowFlow { .. } => "BorrowFlow initial",
        Edge::Borrow {
            borrow_kind: BorrowKind::Mutable | BorrowKind::TwoPhaseMutable,
            ..
        } => "Borrow &mut",
        Edge::Borrow { .. } => "Borrow &",
        Edge::Deref { .. } => "Deref",
        Edge::RawDeref { .. } => "Raw pointer dereference",
        Edge::Delegation { .. } => "Raw pointer delegation",
        Edge::ConstantFlow { .. } | Edge::StringFlow { .. } => "BorrowFlow const",
        Edge::BorrowFlow {
            operand: OperandKind::Copy,
            ..
        } => "BorrowFlow copy",
        Edge::BorrowFlow { operand: OperandKind::BorrowOutlives { regions_equal }, .. } =>
            if *regions_equal { "equals" } else { "outlives" },
        Edge::BorrowFlow { operand: OperandKind::Future(_), .. } => "BorrowFlow future",
        Edge::BorrowFlow { operand: OperandKind::Move, .. } => "BorrowFlow move",
        Edge::BorrowFlow { operand: OperandKind::Unsize { moved: false }, .. } => "BorrowFlow copy with unsize",
        Edge::BorrowFlow { operand: OperandKind::Unsize { moved: true }, .. } => "BorrowFlow move with unsize",
        Edge::BorrowFlow { operand: OperandKind::Aggregate {..}, .. } => "BorrowFlow aggregate",
    };
    format!(
        "{kind}: {{{source}}} → {}",
        edge.targets()
            .into_iter()
            .map(|n| node_name(n, locals))
            .collect::<Vec<_>>()
            .join(", ")
    )
}
pub fn path_label(conditions: &ValidityConditions) -> String {
    conditions
        .0
        .iter()
        .map(|branch| {
            let choices = branch
                .chosen
                .iter()
                .map(|b| format!("bb{b}"))
                .collect::<Vec<_>>()
                .join(" | ");
            format!("bb{} → {choices}", branch.from)
        })
        .collect::<Vec<_>>()
        .join(" ∧ ")
}

pub fn projection_detail(p: LifetimeProjection, locals: &[LocalInfo], facts: &BodyBorrowckInfo) -> String {
    if p.operand_region.is_none() && locals[p.reference.index()].is_static_region(p.region) {
        format!("{}; declared 'static", projection_name(p, locals))
    } else {
        let region = p.operand_region.or_else(|| locals[p.reference.index()].type_regions.iter()
            .find(|r| r.body_region == p.region).map(|r| r.compiler_region)
            .or_else(|| facts.reference_regions.iter()
                .find(|r| r.local == p.reference).map(|r| r.region)))
            .expect("validated reference-region binding");
        format!(
            "{}; ULLBC region '{}; rustc reference-type region '?{}",
            projection_name(p, locals),
            p.region.index(),
            region
        )
    }
}

pub fn dot(graph: &Graph, locals: &[LocalInfo], facts: &BodyBorrowckInfo) -> String {
    let mut s =
        String::from("digraph PCG {\n  rankdir=TB;\n  node [shape=rect, fontname=Courier];\n");
    let mut nodes: BTreeSet<Node> = graph
        .capabilities
        .iter()
        .map(|c| Node::Place(c.place))
        .collect();
    for &base in &graph.expanded {
        nodes.insert(Node::Place(base));
        nodes.extend(graph.expanded_children(base, &locals[base.local().index()]).into_iter().map(Node::Place));
    }
    let mut borrow_nodes = BTreeSet::new();
    for e in &graph.edges {
        borrow_nodes.extend(e.sources());
        borrow_nodes.extend(e.targets());
    }
    nodes.extend(borrow_nodes.iter().copied());
    let nodes: Vec<_> = nodes.into_iter().collect();
    let id = |n| format!("n{}", nodes.iter().position(|p| *p == n).unwrap());
    for &node in &nodes {
        let (label, attrs) = match node {
            Node::Place(place) => {
                let cap = graph.capability(place);
                let cap_name = cap.map(|c| format!("{c:?}")).unwrap_or_else(|| "∅".into());
                let color = if matches!(cap, None | Some(Capability::Write)) {
                    "gray"
                } else if place.deref_parent().is_some() {
                    "darkgreen"
                } else {
                    "black"
                };
                let style = if place.deref_parent().is_some() {
                    ", style=rounded, penwidth=1.5"
                } else {
                    ""
                };
                (
                    format!("{}: {}", place_name(place, locals), cap_name),
                    format!("color={color}, fontcolor={color}{style}"),
                )
            }
            Node::PreviousPlace { .. } => (node_name(node, locals), "shape=rect, style=dashed".into()),
            Node::ConstantProjection(_) | Node::StringProjection(_) => (node_name(node, locals),
                "shape=octagon, color=purple, fontcolor=purple".into()),
            Node::ArgumentProjection { .. } => (node_name(node, locals),
                "shape=octagon, color=purple, fontcolor=purple, tooltip=\"Caller lifetime projection\"".into()),
            Node::LifetimeProjection(p) => {
                // Keep the actual ULLBC reference/region identifiers. The phase
                // is detail of the snapshot, not another current-phase label.
                let mut label = projection_name(LifetimeProjection { label: None, ..p }, locals);
                if let Some(snapshot) = p.label {
                    match snapshot {
                        ProjectionLabel::Before(at) => label.push_str(&format!(" before {}", at.location)),
                        ProjectionLabel::Future | ProjectionLabel::BeforeErasedMirPoint { .. } | ProjectionLabel::After { .. } | ProjectionLabel::Loop { .. } => label.push_str(&format!(" {snapshot}")),
                    }
                }
                let tooltip = projection_detail(p, locals, facts);
                (
                    label,
                    format!(
                        "shape=octagon, color=blue, fontcolor=blue, tooltip={}",
                        quote(&tooltip)
                    ),
                )
            }
        };
        s.push_str(&format!(
            "  {} [label={}, {attrs}];\n",
            id(node),
            quote(&label)
        ));
    }
    for &base in &graph.expanded {
        for field in graph.expanded_children(base, &locals[base.local().index()]) {
            s.push_str(&format!(
                "  {} -> {} [color=black, label=\"field\", tooltip=\"owned place expansion\"];\n",
                id(Node::Place(base)),
                id(Node::Place(field))
            ));
        }
    }
    let mut aliases = BTreeSet::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        let (color, label, tooltip) = match edge {
            Edge::Borrow {
                location,
                borrow_kind,
                ..
            } => {
                let loan = facts.loans.iter().find(|l| {
                    l.reserve.block == location.block
                        && l.reserve.statement_index == location.statement_index
                });
                let kind = match borrow_kind {
                    BorrowKind::TwoPhaseMutable => "TwoPhaseBorrow",
                    BorrowKind::Mutable => "Default",
                    BorrowKind::Shared => "shared",
                    BorrowKind::FakeShallow => "Fake(Shallow)",
                };
                (
                    "orange",
                    loan.map_or_else(
                        || if *borrow_kind == BorrowKind::Shared { "shared reborrow".into() } else { "unindexed reborrow".into() },
                        |l| format!("bw{}: {kind} '?{}", l.id, l.region),
                    ),
                    if loan.is_some() {
                        format!(
                            "ULLBC borrow at {location}; loan and edge region IDs come from rustc"
                        )
                    } else {
                        format!("Reborrow at {location}; rustc omits this place from the BorrowSet")
                    },
                )
            }
            Edge::ProjectionExpansion { .. } => ("green", String::new(), edge_name(edge, locals)),
            Edge::BorrowExpansion { .. } => ("black", "field".into(), edge_name(edge, locals)),
            Edge::Deref { .. } => (
                "green",
                String::new(),
                format!(
                    "{}; two arrows represent one Deref hyperedge",
                    edge_name(edge, locals)
                ),
            ),
            Edge::Delegation { .. } => ("darkorange", "delegates".into(), edge_name(edge, locals)),
            Edge::RawDeref { .. } => ("green", String::new(), edge_name(edge, locals)),
            Edge::CallAbstraction {
                callee, location, ..
            } => (
                "darkviolet",
                format!("call {callee}"),
                format!("Signature lifetime dependency at {location}"),
            ),
            Edge::LocalLoopAbstraction { head, .. } | Edge::LoopAbstraction { head, .. }
            | Edge::ProjectionLoopAbstraction { head, .. } => ("darkviolet", format!("loop {head}"), edge_name(edge, locals)),
            Edge::InitialBorrowFlow { .. } => (
                "purple",
                "InitialBorrows".to_owned(),
                edge_name(edge, locals),
            ),
            Edge::ConstantFlow { .. } | Edge::StringFlow { .. } => ("purple", "Const".to_owned(), edge_name(edge, locals)),
            Edge::BorrowFlow { operand: OperandKind::BorrowOutlives { .. }, .. } =>
                ("purple", edge_name(edge, locals), edge_name(edge, locals)),
            Edge::BorrowFlow { operand, .. } => {
                ("purple", format!("{operand:?}"), edge_name(edge, locals))
            }
        };
        let (label, line_style) = if let Some(when) = graph.condition(edge) {
            (format!("{} [{}]", label, path_label(when)), "dashed")
        } else if matches!(edge, Edge::BorrowFlow { operand: OperandKind::BorrowOutlives { regions_equal: false }, .. }) {
            (label, "dashed")
        } else {
            (label, "solid")
        };
        let weight = if matches!(edge, Edge::BorrowFlow { operand: OperandKind::BorrowOutlives { regions_equal: true }, .. }) {
            ", penwidth=2"
        } else { "" };
        for source in edge.sources() {
            for target in edge.targets() {
                s.push_str(&format!(
                "  {} -> {} [color={color}, style={line_style}{weight}, label={}, tooltip={}, class=\"pcg-edge-{index}\"];\n",
                id(source),
                id(target),
                quote(&label),
                quote(&tooltip)
            ));
            }
        }
        // MIR-PCG's materialized_edges checks the borrow graph for the
        // dereference of this particular reference value (including its age).
        if let Edge::Borrow { assigned, .. } = edge {
            let place = Place::Deref(assigned.reference);
            let target = assigned.base_label.map_or(Node::Place(place), |snapshot| {
                Node::PreviousPlace { place, snapshot }
            });
            if borrow_nodes.contains(&target) {
                aliases.insert((edge.sources()[0], target));
            }
        }
    }
    for (source, target) in aliases {
        s.push_str(&format!(
            "  {} -> {} [color=grey, style=dashed, tooltip={}];\n",
            id(source), id(target), quote("Alias derived from the literal borrow; not an additional loan")
        ));
    }
    s.push_str("}\n");
    s
}
pub fn action_label(action: &Action, locals: &[LocalInfo]) -> String {
    match action {
        Action::Expand { base, fields, .. } | Action::Collapse { base, fields, .. } => {
            let verb = if matches!(action, Action::Expand { .. }) {
                "Expand"
            } else {
                "Collapse"
            };
            let children = fields
                .iter()
                .map(|p| place_name(*p, locals))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{verb} {} ({children})", place_name(*base, locals))
        }
        Action::Require { place, capability } => {
            format!("Require {}: {capability:?}", place_name(*place, locals))
        }
        Action::SetCapability {
            place,
            from,
            to,
            reason,
        } => {
            let cap =
                |c: &Option<Capability>| c.map(|k| format!("{k:?}")).unwrap_or_else(|| "∅".into());
            format!(
                "{}: {} → {} ({reason:?})",
                place_name(*place, locals),
                cap(from),
                cap(to)
            )
        }
        Action::Allocate { local } => {
            format!("Allocate {}: W", place_name(Place::Local(*local), locals))
        }
        Action::Deallocate { local } => {
            format!("Deallocate {}", place_name(Place::Local(*local), locals))
        }
        Action::AddEdge { edge: edge @ Edge::Borrow { assigned, .. }, initializes_reference: true } => {
            format!("Initialize {} (W → E) and add {}", place_name(assigned.place(), locals),
                    edge_name(edge, locals))
        }
        Action::AddEdge { edge, .. } => format!("Add {}", edge_name(edge, locals)),
        Action::RepackProjection { source, target, snapshot, .. } => format!(
            "Repack {} @ {snapshot} → {}",
            projection_name(*source, locals),
            projection_name(*target, locals),
        ),
        Action::RemoveEdge { edge } => format!("Remove {}", edge_name(edge, locals)),
        Action::LabelPlace { place, snapshot } => {
            format!("Label {} @ {snapshot}", place_name(*place, locals))
        }
        Action::MoveProjectedValue { place, additional_places, snapshot } => {
            if additional_places.is_empty() {
                format!("Move {} @ {snapshot}", place_name(*place, locals))
            } else {
                let sources = std::iter::once(place).chain(additional_places)
                    .map(|p| place_name(*p, locals)).collect::<Vec<_>>().join(", ");
                format!("Move {sources} and label {} @ {snapshot}", place_name(*place, locals))
            }
        }
        Action::LabelPlaceForWrite { place, snapshot } => {
            format!("Label {} before write @ {snapshot}", place_name(*place, locals))
        }
        Action::ClearExpansionSourceLabels { place } => {
            format!("Unlabel FUTURE expansion sources at {}", place_name(*place, locals))
        }
        Action::LabelProjection { from, to, postfixes, deref_capability } => {
            let label = format!("Relabel {} → {}", projection_name(*from, locals), projection_name(*to, locals));
            if !postfixes.is_empty() {
                let places = postfixes.iter().map(|p| projection_name(*p, locals)).collect::<Vec<_>>();
                format!("{label} and its postfix projections ({})", places.join(", "))
            } else if let Some(capability) = deref_capability {
                format!("{label} and grant {capability:?} to {}", place_name(from.referent(), locals))
            } else {
                label
            }
        }
        Action::UpdateRawDerefCapabilities { pointer, capability } =>
            format!("Grant {capability:?} to {}", place_name(pointer.pointee(), locals)),
    }
}
/// Ordered operations in one snapshot. A separate path condition only guards the last operation.
pub fn applied_action_label(action: &AppliedAction, locals: &[LocalInfo]) -> String {
    let mut label = action_label(&action.action, locals);
    if let Some(place) = action.destination_initialization {
        label = format!("Initialize {} (W → E), then {label}", place_name(place, locals));
    }
    if !action.before_action.is_empty() {
        let prefix = action.before_action.iter().map(|op| action_label(op, locals))
            .collect::<Vec<_>>().join(" · ");
        label = format!("{prefix} · {label}");
    }
    label
}

fn viewer_steps(result: &PointResult, locals: &[LocalInfo]) -> Vec<ViewerStep> {
    let mut steps = Vec::new();
    let prefix = format!(
        "bb{}-{}",
        result.location.block.index(),
        result.location.statement_index
    );
    if let Some(head) = &result.folded_loop_header {
        append_steps(&mut steps, &head.phases[0].before, &head.phases, locals,
            &format!("{prefix}-loop-header"), &format!("MIR bb{}[0] falseUnwind · ", head.mir_origin.0), None);
        for step in &mut steps {
            step.folded_header_origin = Some(head.mir_origin);
        }
    }
    for (index, read) in result.erased_reads.iter().enumerate() {
        let (block, statement) = read.mir_origin;
        let place = read.projected_place.map_or_else(String::new, |p| {
            format!("({})", place_name(p, locals))
        });
        let label = if read.is_place_mention {
            format!("MIR bb{block}[{statement}] PlaceMention(_{}) · ", read.mir_local)
        } else {
            format!("MIR bb{block}[{statement}] FakeRead{place} · ")
        };
        append_steps(
            &mut steps,
            &read.phases[0].before,
            &read.phases,
            locals,
            &format!("{prefix}-read-{index}"),
            &label,
            Some(index),
        );
    }
    append_steps(
        &mut steps,
        &result.initial,
        &result.phases,
        locals,
        &prefix,
        "",
        None,
    );
    steps
}
fn append_steps(
    steps: &mut Vec<ViewerStep>,
    initial: &Graph,
    phases: &[PhaseResult],
    locals: &[LocalInfo],
    prefix: &str,
    label_prefix: &str,
    erased_read_index: Option<usize>,
) {
    steps.push(ViewerStep {
        erased_read_index,
        folded_header_origin: None,
        kind: "initial",
        phase: None,
        action_index: None,
        label: format!("{label_prefix}initial"),
        dot: format!("{prefix}-initial.dot"),
        graph: initial.clone(),
    });
    for phase in phases {
        let name = serde_json::to_value(phase.phase)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        for (index, action) in phase.actions.iter().enumerate() {
            let mut label = applied_action_label(action, locals);
            if let Some(paths) = &action.condition {
                label = format!("{label} [{}]", path_label(paths));
            }
            steps.push(ViewerStep {
                erased_read_index,
                folded_header_origin: None,
                kind: "action",
                phase: Some(phase.phase),
                action_index: Some(index),
                label,
                dot: format!("{prefix}-{name}-action-{index}.dot"),
                graph: action.after.clone(),
            });
        }
        steps.push(ViewerStep {
            erased_read_index,
            folded_header_origin: None,
            kind: "phase",
            phase: Some(phase.phase),
            action_index: None,
            label: format!("{label_prefix}{name}"),
            dot: format!("{prefix}-{name}.dot"),
            graph: phase.after.clone(),
        });
    }
}

/// Export only after the complete function successfully passes analysis.
pub fn write(
    krate: &TranslatedCrate,
    function: &FunDecl,
    output: &Path,
) -> Result<ViewerData, Box<dyn std::error::Error>> {
    write_analysis(krate, &analyze_function(krate, function)?, output)
}

pub fn write_analysis(
    krate: &TranslatedCrate,
    result: &FunctionAnalysis,
    output: &Path,
) -> Result<ViewerData, Box<dyn std::error::Error>> {
    let function = krate
        .fun_decls
        .get(result.function_id)
        .ok_or("analysis function is missing")?;
    let input = function_input(krate, function)?;
    if result.analysis_stage != input.analysis_stage() {
        return Err("PCG result belongs to a different analysis stage".into());
    }
    let FunctionInput {
        body,
        facts,
        bundle,
    } = input;
    if result.body_fingerprint != charon_lib::ast::borrowck_body_fingerprint(body)
        || result.body_fingerprint != facts.body_fingerprint
    {
        return Err("PCG result does not match the current ULLBC".into());
    }
    let analysis = &result.analysis;
    let fmt = krate.into_fmt();
    let local_fmt = fmt.set_locals(&body.locals);
    let span = function.item_meta.span.data;
    let source = krate
        .files
        .get(span.file_id)
        .and_then(|file| file.contents.as_ref())
        .map(|s| {
            s.lines()
                .skip(span.beg.line.saturating_sub(1))
                .take(span.end.line.saturating_sub(span.beg.line) + 1)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let mut points = Vec::new();
    for result in &analysis.points {
        let location = result.location;
        let block = &body.body[location.block];
        let (statement, stmt_span) =
            if let Some(stmt) = block.statements.get(location.statement_index) {
                (stmt.to_string_with_ctx(&local_fmt), stmt.span.data)
            } else {
                (
                    block.terminator.to_string_with_ctx(&local_fmt),
                    block.terminator.span.data,
                )
            };
        let span = (stmt_span.file_id == span.file_id).then_some(SourceSpan {
            low: SourcePos {
                line: stmt_span.beg.line,
                column: stmt_span.beg.col,
            },
            high: SourcePos {
                line: stmt_span.end.line,
                column: stmt_span.end.col,
            },
        });
        points.push(ViewerPoint {
            return_unblock: (location.statement_index == block.statements.len()
                && matches!(block.terminator.kind, charon_lib::ullbc_ast::TerminatorKind::Return))
                .then(|| return_unblock(location, result.after())),
            statement,
            span,
            steps: viewer_steps(result, &analysis.locals),
            action_labels: result
                .actions()
                .map(|a| action_label(&a.action, &analysis.locals))
                .collect(),
            result: result.clone(),
        });
    }
    let data = ViewerData {
        schema_version: 5,
        analysis_stage: result.analysis_stage,
        function_id: result.function_id,
        body_fingerprint: result.body_fingerprint.clone(),
        blocks: analysis.blocks.clone(),
        borrowck_source: format!("{} / {}", bundle.producer, bundle.stage),
        name: function.item_meta.name.to_string_with_ctx(&fmt),
        signature: format!(
            "fn {}({}) -> {}",
            function.item_meta.name.to_string_with_ctx(&fmt),
            function
                .signature
                .inputs
                .iter()
                .map(|ty| ty.to_string_with_ctx(&fmt))
                .collect::<Vec<_>>()
                .join(", "),
            function.signature.output.to_string_with_ctx(&fmt)
        ),
        source,
        source_start_line: span.beg.line,
        locals: analysis.locals.clone(),
        points,
    };
    fs::create_dir_all(output)?;
    fs::write(output.join("pcg.json"), serde_json::to_vec(result)?)?;
    for point in &data.points {
        if let Some(unblock) = &point.return_unblock {
            let post_main = point.result.after();
            let mut graph = post_main.clone();
            graph.edges = unblock.leaf_batches.iter().flatten().chain(&unblock.stalled)
                .map(|&index| post_main.edges[index].clone()).collect();
            let endpoints: BTreeSet<_> = graph.edges.iter()
                .flat_map(|edge| edge.sources().into_iter().chain(edge.targets())).collect();
            graph.capabilities.retain(|cap| endpoints.contains(&Node::Place(cap.place)));
            graph.expanded.clear();
            fs::write(output.join(&unblock.dot), dot(&graph, &data.locals, facts))?;
        }
        for step in &point.steps {
            fs::write(
                output.join(&step.dot),
                dot(&step.graph, &data.locals, facts),
            )?;
        }
    }
    fs::write(
        output.join("analysis.json"),
        serde_json::to_string_pretty(&data)?,
    )?;
    Ok(data)
}
