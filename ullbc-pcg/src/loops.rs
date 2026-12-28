//! Natural-loop membership and the places live on entry used by the supported ULLBC operations.
use crate::{
    Location, Place,
    borrowck::BorrowContext,
    input::{Operand, Operation, Program, Rhs},
};
use charon_lib::{
    ast::LocalId,
    ullbc_ast::{BlockId, START_BLOCK_ID},
};
use std::collections::{BTreeMap, BTreeSet};

type Places = BTreeSet<Place>;
pub(crate) type Usages = BTreeMap<Place, bool>; // true for an exclusively read place

#[derive(Default)]
pub(crate) struct Loops {
    pub members: BTreeMap<BlockId, BTreeSet<BlockId>>,
    /// Original checkpoint block to enclosing loop heads in the current ULLBC body.
    pub checkpoint_heads: BTreeMap<usize, Vec<BlockId>>,
    pub backedges: BTreeSet<(BlockId, BlockId)>,
    pub requirements: BTreeMap<BlockId, Usages>,
    pub blockers: BTreeMap<BlockId, Places>,
    pub mutations: BTreeMap<BlockId, Places>,
    pub owned_field_reborrows: BTreeMap<BlockId, Places>,
    pub transient_nested_derefs: BTreeSet<BlockId>,
    pub transient_shared_reborrows: BTreeSet<BlockId>,
}

impl Loops {
    pub fn new(program: &Program, args: usize, borrowck: &BorrowContext<'_>) -> Result<Self, crate::AnalysisError> {
        let blocks = &program.blocks;
        let mut result = Self::default();
        let acyclic_without = |backedges: &BTreeSet<(BlockId, BlockId)>| {
            let mut remaining: BTreeMap<_, usize> = blocks
                .iter()
                .map(|(&id, b)| {
                    (
                        id,
                        b.predecessors
                            .iter()
                            .filter(|&&p| !backedges.contains(&(p, id)))
                            .count(),
                    )
                })
                .collect();
            let mut ready: Vec<_> = remaining
                .iter()
                .filter_map(|(&id, &n)| (n == 0).then_some(id))
                .collect();
            let mut count = 0;
            while let Some(id) = ready.pop() {
                count += 1;
                for &succ in &blocks[&id].successors {
                    if backedges.contains(&(id, succ)) {
                        continue;
                    }
                    let degree = remaining.get_mut(&succ).unwrap();
                    *degree -= 1;
                    if *degree == 0 {
                        ready.push(succ);
                    }
                }
            }
            count == blocks.len()
        };
        if acyclic_without(&result.backedges) {
            return Ok(result);
        }
        // A natural backedge has a target that dominates its source (pcg/src/loop/mod.rs).
        let all: BTreeSet<_> = blocks.keys().copied().collect();
        let mut dom: BTreeMap<_, _> = blocks.keys().map(|&b| (b, all.clone())).collect();
        dom.insert(START_BLOCK_ID, BTreeSet::from([START_BLOCK_ID]));
        loop {
            let mut changed = false;
            for (&id, block) in blocks.iter().filter(|(id, _)| **id != START_BLOCK_ID) {
                let mut set = dom[&block.predecessors[0]].clone();
                for pred in &block.predecessors[1..] {
                    set.retain(|p| dom[pred].contains(p));
                }
                set.insert(id);
                if set != dom[&id] {
                    dom.insert(id, set);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (&tail, block) in blocks {
            for &head in block.successors.iter().filter(|h| dom[&tail].contains(h)) {
                result.backedges.insert((tail, head));
                let members = result.members.entry(head).or_default();
                members.insert(head);
                let mut pending = vec![tail];
                while let Some(b) = pending.pop() {
                    if members.insert(b) {
                        pending.extend(&blocks[&b].predecessors);
                    }
                }
            }
        }
        if !acyclic_without(&result.backedges) {
            return Err(crate::input::unsupported(
                "irreducible control flow requires multi-entry loop handling",
            ));
        }
        let overlaps = |a: Place, b: Place| {
            let info = &program.locals[a.local().index()];
            a.local() == b.local() && (info.contains(a, b) || info.contains(b, a))
        };
        // MIR-PCG counts FakeRead as an inspect of the whole place. Replay
        // reads before their surviving operation in both loop dataflows.
        let erased_reads = |block, statement_index| {
            borrowck.point(Location { block, statement_index }).erased_local_reads.iter()
                .filter_map(|read| borrowck.erased_place(read.mir_origin))
        };
        let mut live = BTreeMap::<_, Places>::from_iter(blocks.keys().map(|&b| (b, Places::new())));
        loop {
            let mut changed = false;
            for (&b, block) in blocks.iter().rev() {
                let mut set: Places = block
                    .successors
                    .iter()
                    .flat_map(|s| &live[s])
                    .copied()
                    .collect();
                for (statement_index, op) in block.operations.iter().enumerate().rev() {
                    match op {
                        Operation::Assign(Place::Deref(id), _) => {
                            set.insert(Place::Local(*id));
                        }
                        Operation::Mention(p) => { set.insert(*p); }
                        Operation::Assign(p, _) => set.retain(|v| !overlaps(*p, *v)),
                        Operation::Allocate(id) | Operation::Deallocate(id) => {
                            set.retain(|v| v.local() != *id)
                        }
                        // Upstream PlaceLiveness excludes Drop. Dropping or
                        // overwriting a field can still count as a loop usage
                        // without making its previous value live at the head.
                        Operation::SetDiscriminant(p) if program.locals[p.local().index()].is_borrowed(*p) => {
                            set.insert(*p);
                        }
                        Operation::Return => {
                            set.insert(Place::Local(LocalId::ZERO));
                        }
                        _ => {}
                    }
                    if let Operation::Assign(_, Rhs::Borrow(_, p) | Rhs::FakeBorrow(p) | Rhs::RawAddress { place: p, .. }) = op {
                        set.insert(*p);
                    }
                    for operand in op.operands() {
                        if let Operand::Copy(p) | Operand::Move(p) = operand {
                            set.insert(*p);
                        }
                    }
                    for place in erased_reads(b, statement_index).rev() {
                        set.retain(|v| !overlaps(place, *v));
                        set.insert(place);
                    }
                }
                if live[&b] != set {
                    live.insert(b, set);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Definite initialization, intersected at joins; parent initialization is represented by
        // its leaf fields. Only owned places can be packed in the owned expansion tree.
        let leaves: Places = program
            .locals
            .iter()
            .flat_map(|l| {
                let fields = (0..l.fields.len()).map(|projection| Place::Field {
                    local: l.id,
                    projection,
                });
                std::iter::once(Place::Local(l.id))
                    .chain(fields)
                    .filter(|p| l.children(*p).next().is_none())
            })
            .collect();
        let initial: Places = leaves
            .iter()
            .copied()
            .filter(|p| (1..=args).contains(&p.local().index()))
            .collect();
        let mut exits: BTreeMap<_, _> = blocks.keys().map(|&b| (b, leaves.clone())).collect();
        let mut entries = BTreeMap::new();
        loop {
            let mut changed = false;
            for (&b, block) in blocks {
                let mut set = if b == START_BLOCK_ID {
                    initial.clone()
                } else {
                    leaves.clone()
                };
                for pred in &block.predecessors {
                    set.retain(|p| exits[pred].contains(p));
                }
                entries.insert(b, set.clone());
                for op in &block.operations {
                    for operand in op.operands() {
                        if let Operand::Move(p) = operand
                            && !matches!(p, Place::Deref(_))
                        {
                            set.retain(|v| !overlaps(*p, *v));
                        }
                    }
                    match op {
                        Operation::Assign(p, _) if !matches!(p, Place::Deref(_)) => {
                            set.extend(leaves.iter().filter(|v| overlaps(*p, **v)));
                        }
                        Operation::Allocate(id) | Operation::Deallocate(id) => {
                            set.retain(|p| p.local() != *id)
                        }
                        _ => {}
                    }
                }
                if exits[&b] != set {
                    exits.insert(b, set);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (&head, members) in &result.members {
            let mut usages = Usages::new();
            let mut blockers = Places::new();
            let mut mutations = Places::new();
            let mut nested_reborrows = Places::new();
            let mut record = |p: Place, read: bool| {
                if !read {
                    mutations.insert(p);
                }
                if !live[&head].iter().any(|v| overlaps(p, *v))
                    || !leaves
                        .iter()
                        .filter(|v| overlaps(p, **v))
                        .all(|v| entries[&head].contains(v))
                {
                    return;
                }
                if !read {
                    blockers.insert(p);
                }
                let mut parent = p;
                let mut only_read = read;
                usages.retain(|&v, r| {
                    if !overlaps(p, v) {
                        return true;
                    }
                    if program.locals[v.local().index()].contains(v, p) {
                        parent = v;
                    }
                    only_read &= *r;
                    false
                });
                usages.insert(parent, only_read);
            };
            for b in members {
                for (statement_index, op) in blocks[b].operations.iter().enumerate() {
                    for place in erased_reads(*b, statement_index) {
                        record(place, true);
                    }
                    if let Operation::Mention(p) = op {
                        record(*p, true);
                    }
                    if let Operation::Drop(p) | Operation::SetDiscriminant(p) = op {
                        record(*p, false);
                    }
                    if let Operation::Assign(p, rhs) = op {
                        record(*p, false);
                        if let Rhs::Borrow(kind, p) = rhs {
                            record(*p, *kind == crate::BorrowKind::Shared);
                            if matches!(p, Place::DerefPath { .. } | Place::DerefField { .. } | Place::DerefFieldPath { .. }) {
                                nested_reborrows.insert(*p);
                            }
                        }
                        if let Rhs::RawAddress { place, mutable } = rhs {
                            record(*place, !mutable);
                        }
                    }
                    for v in op.operands() {
                        match v {
                            Operand::Copy(p) => record(*p, true),
                            Operand::Move(p) => record(*p, false),
                            _ => {}
                        }
                    }
                }
            }
            for place in nested_reborrows {
                let shared_field = matches!(place, Place::DerefField { .. })
                    && program.deref_types.get(&place).is_some_and(|ty| ty.through_shared);
                if shared_field && usages.get(&place) == Some(&true) {
                    continue;
                }
                // A shared field initialized inside the loop is opened by
                // the ordinary transfer. Its loop-carried inputs still need
                // a verified cut before the loop can be analyzed.
                if shared_field && !entries[&head].iter().any(|p| p.local() == place.local()) {
                    result.transient_shared_reborrows.insert(head);
                } else if matches!(place, Place::DerefField { .. }) && !shared_field
                    && !program.references.contains(&place.local())
                {
                    result.owned_field_reborrows.entry(head).or_default().insert(place);
                } else if matches!(place, Place::DerefPath { .. })
                    && !entries[&head].iter().any(|p| p.local() == place.local())
                    && !live[&head].iter().any(|p| p.local() == place.local())
                {
                    // This temporary is created inside the iteration. Its referents
                    // must still be covered by the header and its incoming edges.
                    result.transient_nested_derefs.insert(head);
                } else {
                    return Err(crate::input::unsupported("nested reborrow in loop needs nested projection reconstruction"));
                }
            }
            result.requirements.insert(head, usages);
            result.blockers.insert(head, blockers);
            result.mutations.insert(head, mutations);
        }
        Ok(result)
    }
}
