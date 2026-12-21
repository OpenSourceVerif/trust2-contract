//! A read expansion may name a borrow's reservation without relabelling the
//! incoming edges of its base. Remember which graph actually supplied that read.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum DependencyFrame {
    AfterCall(Location),
    BeforeAction(Snapshot, usize),
}

impl DependencyFrame {
    pub(super) fn graph(self, traces: &BTreeMap<u::BlockId, Vec<PointResult>>) -> Option<&Graph> {
        let at = match self {
            Self::AfterCall(at) => at,
            Self::BeforeAction(s, _) => s.location,
        };
        let p = traces.get(&at.block)?.get(at.statement_index)?;
        match self {
            Self::AfterCall(_) => Some(p.after()),
            Self::BeforeAction(s, i) => {
                let phase = p.phase(s.phase);
                if i == 0 {
                    Some(&phase.before)
                } else {
                    Some(&phase.actions.get(i - 1)?.after)
                }
            }
        }
    }
}

pub(super) type ReadSources = BTreeMap<LifetimeProjection, (DependencyFrame, LifetimeProjection)>;

impl State<'_> {
    /// Follow source-only labels along the normal iteration. At a value move
    /// the witness follows the recorded generation only if it is present as an
    /// expansion source both before and after the corresponding label action.
    pub(super) fn iteration_read_sources(
        &self,
        head: u::BlockId,
        pred: u::BlockId,
        members: &BTreeSet<u::BlockId>,
        program: &Program,
        traces: &BTreeMap<u::BlockId, Vec<PointResult>>,
    ) -> Option<ReadSources> {
        let labels = self.read_expansions?;
        let mut active = ReadSources::new();
        let mut visited = BTreeSet::new();
        let mut block = head;
        let present = |g: &Graph, p: LifetimeProjection| {
            g.edges.iter().any(|e| {
                matches!(e, Edge::ProjectionExpansion { from,.. } if *from==p)
                    && self.dependency_holds(g, e)
            })
        };
        loop {
            if !visited.insert(block) {
                return None;
            }
            for point in traces.get(&block)? {
                if point
                    .erased_reads
                    .iter()
                    .flat_map(|r| &r.phases)
                    .any(|p| !p.actions.is_empty())
                {
                    active.clear();
                }
                for phase in &point.phases {
                    let stamp = Snapshot {
                        location: point.location,
                        phase: phase.phase,
                    };
                    let mut before = &phase.before;
                    active.retain(|p, _| present(before, *p));
                    for (i, action) in phase.actions.iter().enumerate() {
                        let mut next = ReadSources::new();
                        for (mut source, anchor) in active {
                            if !present(&action.after, source) {
                                let (place, version) = match action.action {
                                    Action::LabelPlace { place, snapshot }
                                    | Action::LabelPlaceForWrite { place, snapshot } => {
                                        (place, snapshot)
                                    }
                                    _ => continue,
                                };
                                if source.base_label.is_some()
                                    || version != ValueSnapshot::Before(stamp)
                                    || !self.locals[source.reference.index()]
                                        .contains(place, source.place())
                                {
                                    continue;
                                }
                                source.base_label = Some(version);
                                if !present(&action.after, source) {
                                    continue;
                                }
                            }
                            if next.insert(source, anchor).is_some() {
                                return None;
                            }
                        }
                        if let Action::AddEdge {
                            edge: Edge::ProjectionExpansion { from, .. },
                            ..
                        } = &action.action
                            && from.base_label.is_none()
                            && from.label.is_some()
                            && labels.at(from.place(), ProjectionLabel::Before(stamp)) == from.label
                            && !present(before, *from)
                            && present(&action.after, *from)
                        {
                            let plain = LifetimeProjection {
                                label: None,
                                ..*from
                            };
                            if before
                                .edges
                                .iter()
                                .any(|e| e.targets().contains(&Node::LifetimeProjection(plain)))
                            {
                                next.insert(
                                    *from,
                                    (DependencyFrame::BeforeAction(stamp, i), plain),
                                );
                            }
                        }
                        active = next;
                        before = &action.after;
                    }
                }
            }
            let mut inside = program.blocks[&block]
                .successors
                .iter()
                .copied()
                .filter(|b| members.contains(b));
            let to = inside.next()?;
            if inside.next().is_some() {
                return None;
            }
            if to == head {
                break;
            }
            block = to;
        }
        (block == pred && &visited == members).then_some(active)
    }
}
