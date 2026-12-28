//! Recover MIR-PCG hash traversal order where keys and table layout can be reconstructed.
pub(super) mod packing;
use super::*;
use crate::borrowck::BorrowContext;
use rustc_hash::{FxHashMap, FxHashSet};
use std::hash::{Hash, Hasher};
use union_find::{QuickUnionUf, UnionBySize, UnionFind};

// The field and variant order here is the Hash contract of upstream
// PlaceOrConst<MaybeLabelledPlace>, LifetimeProjection and SnapshotLocation.
// rustc hashes Local and BasicBlock as u32, statement and projection indices as usize.
#[allow(dead_code)]
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Phase {
    PreOperands,
    PostOperands,
    PreMain,
    PostMain,
}
#[allow(dead_code)]
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Stamp {
    Before(u32, usize, Phase),
    After(u32),
    Loop(u32),
}
#[allow(dead_code)]
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Label {
    Location(Stamp),
    Future,
}
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Base<P = u32> {
    Current(P),
    Labelled(P, Stamp),
}
#[allow(dead_code)]
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Input {
    Place(Base),
    Const,
}

/// The derived Hash layout of an argument's original BorrowFlow edge. Empty
/// place projections hash just the rustc local, while the remote base and
/// the current local base have distinct discriminants.
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum InitialBase { Place(RemoteBase), Const }
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum RemoteBase { Local, Remote(u32) }
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum FlowKind { Aggregate, BorrowOutlives, InitialBorrows }
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum MirBorrowEdge {
    Borrow, Expansion(MirExpansion), Deref, Abstraction(MirAbstraction),
    BorrowFlow(Projection<InitialBase>, Projection<Base>, FlowKind),
    Coupled, Delegation, RawDeref(Base<MirPlaceKey>, Base<MirPlaceKey>),
}
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum MirExpansion {
    Place(Base<MirPlaceKey>, Vec<Base<MirPlaceKey>>, Option<()>),
    LifetimeProjection,
}
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum MirAbstraction {
    FunctionCall,
    Loop(u32, MirNode<InitialBase>, MirNode<Base>),
}
#[allow(dead_code)]
#[derive(Clone, Hash, Eq, PartialEq)]
enum MirNode<P> {
    Place,
    LifetimeProjection(Projection<P>),
}

fn initial_key(local: u32, slot: usize) -> MirBorrowEdge {
    MirBorrowEdge::BorrowFlow(
        (InitialBase::Place(RemoteBase::Remote(local)), slot, None),
        (Base::Current(local), slot, None),
        FlowKind::InitialBorrows,
    )
}

/// The complete cut of an isolated two-edge move keeps the small graph
/// table. Recover its iteration order only when each replacement key fits
/// its original bucket regardless of the order of insertion.
pub(super) fn order_isolated_remote_cut(
    cuts: &mut [Edge; 2],
    mir_head: u32,
    argument: u32,
    mut output: impl FnMut(&Edge) -> Option<(u32, usize)>,
) -> Option<()> {
    let key = |(local, slot)| MirBorrowEdge::Abstraction(MirAbstraction::Loop(
        mir_head,
        MirNode::LifetimeProjection((InitialBase::Place(RemoteBase::Remote(argument)), 0, None)),
        MirNode::LifetimeProjection((Base::Current(local), slot, None)),
    ));
    let keys = [key(output(&cuts[0])?), key(output(&cuts[1])?)];
    let mut table = FxHashMap::default();
    table.insert(&keys[0], 0);
    table.insert(&keys[1], 1);
    let mask = table.capacity().next_power_of_two() - 1;
    let bucket = |key: &MirBorrowEdge| {
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        hasher.finish() as usize & mask
    };
    if table.len() != 2 || bucket(&keys[0]) == bucket(&keys[1]) {
        return None;
    }
    if table.into_values().next() == Some(1) {
        cuts.swap(0, 1);
    }
    Some(())
}

/// MIR creates an empty FxHashMap and inserts arguments, then their distinct
/// region slots, in compiler order. Leaf discovery filters that table's actual
/// iterator. Filter *after* insertion so live unselected arguments occupy
/// their original buckets. An ambiguous identity keeps native order.
pub(super) fn order_initial_leaves(
    graph: &[Edge],
    leaves: &mut [Edge],
    identity: impl FnMut(LifetimeProjection) -> Option<(u32, usize)>,
) {
    if leaves.len() < 2 { return; }
    let Some(table) = initial_flow_table(graph, identity) else { return };
    let rank: BTreeMap<_,_> = table.into_values().enumerate().map(|(index,edge)| (edge,index)).collect();
    leaves.sort_by_key(|edge| rank[edge]);
}

fn initial_flow_table(
    graph: &[Edge],
    mut identity: impl FnMut(LifetimeProjection) -> Option<(u32, usize)>,
) -> Option<FxHashMap<MirBorrowEdge, &Edge>> {
    let mut insertion_order = BTreeMap::new();
    for edge in graph {
        let Edge::InitialBorrowFlow { argument, to } = edge else { return None };
        if *argument != to.reference || to.base != ProjectionBase::Local
            || to.base_label.is_some() || to.label.is_some() { return None; }
        let id = identity(*to)?;
        if insertion_order.insert(id, edge).is_some() { return None; }
    }
    let mut table = FxHashMap::default();
    for ((local, slot), edge) in insertion_order {
        table.insert(initial_key(local, slot), edge);
    }
    Some(table)
}

/// MIR's MoveOut labels the operand and rebuilds the graph in a fresh table,
/// including edges untouched by the label. Distinct home buckets make the
/// final traversal independent of the previous table's iteration order.
pub(super) fn rebuilt_initial_order(
    graph: &[Edge],
    identity: impl FnMut(LifetimeProjection) -> Option<(u32, usize)>,
) -> Option<Vec<Edge>> {
    if graph.len() < 2 { return None; }
    let table = initial_flow_table(graph, identity)?;
    let mask = table.capacity().next_power_of_two() - 1;
    let mut homes = BTreeSet::new();
    for key in table.keys() {
        let mut hasher = rustc_hash::FxHasher::default();
        key.hash(&mut hasher);
        if !homes.insert(hasher.finish() as usize & mask) { return None; }
    }
    Some(table.into_values().cloned().collect())
}

#[derive(Clone, Hash, PartialEq, Eq)]
enum MirProjection {
    Deref,
    Field(u32),
}

#[derive(Clone, PartialEq, Eq)]
struct MirPlaceKey(u32, Vec<MirProjection>);

impl Hash for MirPlaceKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
        for projection in &self.1 {
            std::mem::discriminant(projection).hash(state);
            if let MirProjection::Field(index) = *projection {
                index.hash(state);
            }
        }
    }
}

fn mir_place_key(layouts: &[LocalInfo], mir_locals: &[Option<usize>], place: Place) -> Option<MirPlaceKey> {
    let local = place.local();
    let mir = mir_locals.get(local.index()).copied().flatten()?;
    if mir_locals.iter().filter(|&&id| id == Some(mir)).count() != 1 {
        return None;
    }
    projected_key(layouts, u32::try_from(mir).ok()?, place)
}

fn projected_key(layouts: &[LocalInfo], mir: u32, mut place: Place) -> Option<MirPlaceKey> {
    let layout = layouts.get(place.local().index())?;
    let mut projection = Vec::new();
    while !matches!(place, Place::Local(_)) {
        if let Some(field) = layout.field(place) {
            let LayoutProjection::Field(index) = field.projection else { return None };
            projection.push(MirProjection::Field(u32::try_from(index.index()).ok()?));
            place = field.parent;
        } else {
            projection.push(MirProjection::Deref);
            place = place.deref_parent()?;
        }
    }
    projection.reverse();
    Some(MirPlaceKey(mir, projection))
}

/// Reconstruct the compiler's field and raw-pointer edge table while a
/// straight-line body stays inside this fragment. Lose the table when an
/// unmodelled operation changes edge identity, rather than guessing its order.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct RawCompilerOrder<'a> {
    mir_locals: &'a [Option<usize>],
    edges: Option<FxHashMap<MirBorrowEdge, Edge>>,
}

impl<'a> RawCompilerOrder<'a> {
    pub(super) fn new(state: &State<'_>, mir_locals: &'a [Option<usize>], track_raw_edges: bool) -> Self {
        if !track_raw_edges {
            return Self { mir_locals, edges: None };
        }
        let keyed = state.graph.edges.iter().map(|edge| {
            let Edge::InitialBorrowFlow { argument, to } = edge else { return None };
            let MirPlaceKey(local, _) = mir_place_key(state.locals, mir_locals, Place::Local(*argument))?;
            let slot = state.local_projections(*argument).iter().position(|projection| projection == to)?;
            Some(((local, slot), edge.clone()))
        }).collect::<Option<BTreeMap<_, _>>>();
        let edges = keyed.filter(|k| k.len() == state.graph.edges.len()).map(|entries| {
            let mut table = FxHashMap::default();
            for ((argument, slot), edge) in entries {
                table.insert(initial_key(argument, slot), edge);
            }
            table
        });
        Self { mir_locals, edges }
    }

    pub(super) fn observe(&mut self, layouts: &[LocalInfo], graph: &Graph, action: &Action) {
        let Some(table) = &mut self.edges else { return };
        match action {
            Action::RemoveEdge { edge } => {
                if let Some(key) = table.iter().find_map(|(key, value)| (value == edge).then(|| key.clone())) {
                    table.remove(&key);
                }
            }
            Action::AddEdge { edge, .. } if !table.values().any(|value| value == edge) => {
                let place = |p| mir_place_key(layouts, self.mir_locals, p).map(Base::Current);
                let key = match edge {
                    Edge::RawDeref { pointer, pointer_at: None, pointee_at: None } =>
                        place(pointer.pointer()).zip(place(pointer.pointee()))
                            .map(|(from, to)| MirBorrowEdge::RawDeref(from, to)),
                    Edge::BorrowExpansion { base, fields, at: None }
                        if fields.iter().all(|&p| layouts[p.local().index()].field(p).is_some_and(
                            |field| matches!(field.projection, LayoutProjection::Field(_)))) =>
                        place(*base).zip(fields.iter().copied().map(place).collect::<Option<Vec<_>>>())
                            .map(|(base, children)| MirBorrowEdge::Expansion(MirExpansion::Place(base, children, None))),
                    _ => None,
                };
                if let Some(key) = key && !table.contains_key(&key) {
                    table.insert(key, edge.clone());
                }
            }
            _ => {}
        }
        if !graph.edge_conditions.is_empty() || table.len() != graph.edges.len()
            || table.values().any(|edge| !graph.edges.contains(edge))
        {
            self.edges = None;
        }
    }

    pub(super) fn order_packing(&self, graph: &Graph, leaves: &mut [Edge]) {
        let Some(table) = &self.edges else { return };
        if leaves.len() < 2 || table.len() != graph.edges.len()
            || !leaves.iter().any(|edge| matches!(edge, Edge::RawDeref { .. }))
            || table.values().any(|edge| !graph.edges.contains(edge))
        {
            return;
        }
        let ranks: BTreeMap<_, _> = table.values().enumerate()
            .map(|(rank, edge)| (edge, rank)).collect();
        if leaves.iter().all(|edge| ranks.contains_key(edge)) {
            leaves.sort_by_key(|edge| ranks[edge]);
        }
    }

    pub(super) fn order_restorations(&self, layouts: &[LocalInfo], graph: &Graph, leaves: &mut [Place]) -> Option<()> {
        if leaves.len() < 2 {
            return Some(());
        }
        let mut places = BTreeMap::new();
        let mut keys = FxHashSet::default();
        for place in graph.edges.iter().flat_map(|edge| edge.sources().into_iter().chain(edge.targets()))
            .filter_map(|node| match node { Node::Place(place) => Some(place), _ => None })
        {
            if let std::collections::btree_map::Entry::Vacant(entry) = places.entry(place) {
                let key = mir_place_key(layouts, self.mir_locals, place)?;
                if !keys.insert(key.clone()) { return None; }
                entry.insert(key);
            }
        }
        if leaves.iter().any(|p| !places.contains_key(p)) {
            return None;
        }
        let count = keys.capacity().next_power_of_two();
        let home = |key: &MirPlaceKey| {
            let mut hasher = rustc_hash::FxHasher::default();
            key.hash(&mut hasher);
            hasher.finish() as usize & (count - 1)
        };
        let homes: Vec<_> = keys.iter().map(home).collect();
        let selected: Vec<_> = leaves.iter().map(|p| home(&places[p])).collect();
        let order = restoration_bucket_order(count, &homes, &selected)?;
        let previous = leaves.to_vec();
        for (place, index) in leaves.iter_mut().zip(order) {
            *place = previous[index];
        }
        Some(())
    }
}

/// The compiler collects current places into a fresh hash set without erasures.
/// With linear probing, the set of occupied buckets is independent of insertion
/// order. A final run no wider than a hashbrown probe group guarantees each
/// insertion used its first group, even when the final table was built by growth.
/// A key can only move forward from its home within its occupied run.
fn restoration_bucket_order(count: usize, homes: &[usize], selected: &[usize]) -> Option<Vec<usize>> {
    const MIN_GROUP_WIDTH: usize = 8;
    if usize::BITS < 64 {
        return None;
    }
    let mask = count - 1;
    let mut occupied = vec![false; count];
    for &home in homes {
        let slot = (0..MIN_GROUP_WIDTH).map(|step| (home + step) & mask).find(|&i| !occupied[i])?;
        occupied[slot] = true;
    }
    let gap = occupied.iter().position(|&used| !used)?;
    let mut length = 0;
    for offset in 1..count {
        if occupied[(gap + offset) & mask] {
            length += 1;
            if length > MIN_GROUP_WIDTH { return None; }
        } else {
            length = 0;
        }
    }
    let mut bounds = Vec::with_capacity(selected.len());
    for (index, &home) in selected.iter().enumerate() {
        let width = (1..=MIN_GROUP_WIDTH).find(|&n| !occupied[(home + n) & mask])?;
        let last = home + width - 1;
        if last >= count { return None; }
        bounds.push((home, last, index));
    }
    bounds.sort_unstable();
    if bounds.windows(2).any(|pair| pair[0].1 >= pair[1].0) {
        return None;
    }
    Some(bounds.into_iter().map(|(_, _, index)| index).collect())
}

/// Rebuild the owned leaf table, then apply the two borrow-graph steps of
/// upstream PlaceObtainer::leaf_places before ordering capability restorations.
pub(super) fn order_leaf_restorations(
    state: &State<'_>,
    borrowck: &BorrowContext<'_>,
    origin: (usize, usize),
    places: &mut [Place],
) -> Option<()> {
    if state.graph.expanded.iter().any(|p| !matches!(p, Place::Local(_))) {
        return None;
    }
    let mut allocated = borrowck.matched_allocated_locals(origin, &state.graph.owned)?;
    allocated.sort_unstable_by_key(|&(mir, _)| mir);
    let mut per_local = Vec::new();
    for (mir, local) in allocated {
        let mir = u32::try_from(mir).ok()?;
        let mut keys = FxHashSet::default();
        if let Some(base) = local.map(Place::Local).filter(|p| state.graph.expanded.contains(p)) {
            let layout = &state.locals[base.local().index()];
            let mut fields = BTreeSet::new();
            for place in layout.children(base) {
                let LayoutProjection::Field(field) = layout.field(place)?.projection else { return None };
                if !fields.insert(u32::try_from(field.index()).ok()?) { return None; }
            }
            if fields.is_empty() { return None; }
            for index in fields {
                keys.insert(MirPlaceKey(mir, vec![MirProjection::Field(index)]));
            }
        } else {
            keys.insert(MirPlaceKey(mir, Vec::new()));
        }
        per_local.push(keys);
    }
    let key = |place: Place| projected_key(state.locals, borrowck.unique_mir_local(place.local())?, place);
    let mut blocked_owned = FxHashSet::default();
    let mut sources = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for edge in &state.graph.edges {
        for source in edge.sources() {
            if let Node::Place(place) = source {
                sources.insert(place);
                if matches!(edge, Edge::Deref { .. } | Edge::Borrow { .. }) && !state.borrowed(place) {
                    blocked_owned.insert(key(place)?);
                }
            }
        }
        for target in edge.targets() {
            if let Node::Place(place) = target { targets.insert(place); }
        }
    }
    let owned: FxHashSet<_> = per_local.into_iter().flatten().collect();
    let mut leaves: FxHashSet<_> = owned.into_iter().filter(|p| !blocked_owned.contains(p)).collect();
    let selected = places.iter().copied().map(key).collect::<Option<Vec<_>>>()?;
    let extra = targets.difference(&sources).copied().map(key).collect::<Option<Vec<_>>>()?;
    // With at most one graph leaf its insertion order is known. When all
    // selected places are already present and no growth is possible, every
    // insertion order leaves their buckets in place.
    let fixed_order = extra.len() <= 1 || (selected.iter().all(|k| leaves.contains(k))
        && leaves.len().checked_add(extra.len())? <= leaves.capacity());
    // A duplicate near a capacity boundary may or may not trigger growth,
    // depending on when it is inserted. Do not assume a final table size.
    if !fixed_order && extra.iter().any(|k| leaves.contains(k))
        && leaves.len().checked_add(extra.len())? > leaves.capacity() {
        return None;
    }
    for k in extra { leaves.insert(k); }
    if selected.iter().any(|k| !leaves.contains(k)) { return None; }
    let order = if fixed_order {
        let ranks: FxHashMap<_, _> = leaves.iter().enumerate().map(|(rank, k)| (k, rank)).collect();
        let mut indices: Vec<_> = (0..places.len()).collect();
        indices.sort_by_key(|&index| ranks[&selected[index]]);
        indices
    } else {
        let count = leaves.capacity().next_power_of_two();
        let home = |k: &MirPlaceKey| {
            let mut hasher = rustc_hash::FxHasher::default();
            k.hash(&mut hasher);
            hasher.finish() as usize & (count - 1)
        };
        let homes: Vec<_> = leaves.iter().map(home).collect();
        let selected: Vec<_> = selected.iter().map(home).collect();
        restoration_bucket_order(count, &homes, &selected)?
    };
    let original = places.to_vec();
    for (place, index) in places.iter_mut().zip(order) { *place = original[index]; }
    Some(())
}

type Projection<T> = (T, usize, Option<Label>);
type Key = (Projection<Input>, Projection<Base>);
type Pair = (LifetimeProjection, LifetimeProjection);
type PlaceCallGroup = (BTreeSet<LifetimeProjection>, BTreeSet<LifetimeProjection>);

pub(super) fn mapped_shape_groups(
    pairs: &[Pair],
    slots: &[(usize, usize, Option<usize>, usize)],
    arguments: &[Operand],
    location: Location,
    borrowck: &BorrowContext<'_>,
    coupling: bool,
) -> Result<Vec<PlaceCallGroup>, CallOrderFallback> {
    if pairs.len() != slots.len() {
        return Err(CallOrderFallback::UnmappedProjection);
    }
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let (block, statement) = borrowck
        .unique_mir_origin(location)
        .ok_or(CallOrderFallback::NonUniquePointOrigin)?;
    let moved = Stamp::Before(block, statement, Phase::PostOperands);
    let post = Some(Label::Location(Stamp::Before(
        block,
        statement,
        Phase::PostMain,
    )));
    let after = Some(Label::Location(Stamp::After(block)));
    let local = |p: LifetimeProjection| {
        if p.place() != Place::Local(p.reference) {
            return Err(CallOrderFallback::UnmappedProjection);
        }
        borrowck
            .unique_mir_local(p.reference)
            .ok_or(CallOrderFallback::NonUniqueLocalOrigin)
    };
    let argument = |index: usize, p: LifetimeProjection| {
        let mir = local(p)?;
        match arguments.get(index) {
            Some(Operand::Move(Place::Local(id))) if *id == p.reference => {
                Ok(Base::Labelled(mir, moved))
            }
            Some(Operand::Copy(Place::Local(id))) if *id == p.reference => Ok(Base::Current(mir)),
            _ => Err(CallOrderFallback::UnmappedProjection),
        }
    };
    let mut keys = Vec::with_capacity(pairs.len());
    let mut native = FxHashMap::default();
    for (&pair @ (from, to), &(arg, input_slot, output_arg, output_slot)) in pairs.iter().zip(slots)
    {
        let (output, label) = match output_arg {
            Some(index) => (argument(index, to)?, after),
            None => (Base::Current(local(to)?), None),
        };
        let key: Key = (
            (Input::Place(argument(arg, from)?), input_slot, post),
            (output, output_slot, label),
        );
        // ArgIdxOrResult derives Ord with Argument before Result.
        keys.push((
            (
                arg,
                input_slot,
                output_arg.is_none(),
                output_arg,
                output_slot,
            ),
            key,
        ));
        if native
            .insert(key, pair)
            .is_some_and(|previous| previous != pair)
        {
            return Err(CallOrderFallback::UnmappedProjection);
        }
    }
    keys.sort_by_key(|(formal, _)| *formal);
    let set: FxHashSet<_> = keys.into_iter().map(|(_, key)| key).collect();
    let ordered: Vec<_> = set.into_iter().map(|key| native[&key]).collect();
    if !coupling {
        return Ok(ordered
            .into_iter()
            .map(|(a, b)| (BTreeSet::from([a]), BTreeSet::from([b])))
            .collect());
    }
    // CoupledEdgesData::new unions on the previous occurrence of either
    // endpoint, then emits the hash map of representatives via into_values.
    let mut components: QuickUnionUf<UnionBySize> = QuickUnionUf::new(ordered.len());
    let (mut inputs, mut outputs) = (BTreeMap::new(), BTreeMap::new());
    for (idx, &(a, b)) in ordered.iter().enumerate() {
        if let Some(other) = inputs.insert(a, idx) {
            components.union(idx, other);
        }
        if let Some(other) = outputs.insert(b, idx) {
            components.union(idx, other);
        }
    }
    let mut groups: FxHashMap<usize, PlaceCallGroup> = FxHashMap::default();
    for (idx, (a, b)) in ordered.into_iter().enumerate() {
        let group = groups.entry(components.find(idx)).or_default();
        group.0.insert(a);
        group.1.insert(b);
    }
    Ok(groups.into_values().collect())
}

/// pack.rs groups dereference removals by their *target* place in an FxHashMap.
/// Colliding groups need the frozen leaf traversal as their insertion order.
pub(super) fn deref_groups<T>(
    groups: BTreeMap<(Place, Option<ValueSnapshot>), T>,
    layouts: &[LocalInfo],
    borrowck: &BorrowContext<'_>,
    leaf_order: impl FnOnce() -> Option<Vec<Edge>>,
) -> Vec<((Place, Option<ValueSnapshot>), T)> {
    if groups.len() < 2 {
        return groups.into_iter().collect();
    }

    let map: Option<FxHashMap<_, _>> = groups
        .keys()
        .map(|&key| {
            let (base, None) = key else {
                return None;
            };
            let local = borrowck.unique_mir_local(base.local())?;
            let referent = projected_key(layouts, local, base.deref_child())?;
            Some((Base::Current(referent), key))
        })
        .collect();
    let mut groups = groups;
    if let Some(map) = map
        && map.len() == groups.len()
    {
        // A collision would make the graph's earlier insertion/deletion history
        // observable. Unique initial buckets make this reconstruction independent
        // of enumeration order, including during the final table resize.
        let mask = map.capacity().next_power_of_two() - 1;
        let mut buckets = BTreeSet::new();
        if map.keys().all(|key| {
            let mut hasher = rustc_hash::FxHasher::default();
            key.hash(&mut hasher);
            buckets.insert(hasher.finish() as usize & mask)
        }) {
            return map
                .into_values()
                .map(|key| (key, groups.remove(&key).unwrap()))
                .collect();
        }
        let keys: BTreeMap<_, _> = map.into_iter().map(|(hash, group)| (group, hash)).collect();
        let ordered = leaf_order().and_then(|edges| {
            let mut table = FxHashMap::default();
            for edge in edges {
                let Edge::Deref { projection, .. } = edge else { return None };
                let group = (projection.place(), projection.base_label);
                let key = keys.get(&group)?;
                table.entry(key).or_insert(group);
            }
            (table.len() == groups.len()).then(|| table.into_values().collect::<Vec<_>>())
        });
        if let Some(order) = ordered {
            return order.into_iter().map(|key| (key, groups.remove(&key).unwrap())).collect();
        }
    }
    groups.into_iter().collect()
}

/// A two-edge header graph fits the initial four-bucket FxHashMap. Distinct
/// starting buckets make its iteration independent of insertion and deletion.
pub(super) fn ordered_local_loop_roots(
    roots: [LocalId; 2],
    reference: LocalId,
    mir_head: u32,
    moved_at: Option<Location>,
    borrowck: &BorrowContext<'_>,
) -> Option<[LocalId; 2]> {
    let mir_local = borrowck.unique_mir_local(reference)?;
    let base = match moved_at {
        None => Base::Current(mir_local),
        Some(location) => {
            let (block, index) = borrowck.unique_mir_origin(location)?;
            Base::Labelled(mir_local, Stamp::Before(block, index, Phase::PostOperands))
        }
    };
    let [a, b] = roots;
    let hashes = [local_loop_hash(mir_head, borrowck.unique_mir_local(a)?, base) as usize,
                  local_loop_hash(mir_head, borrowck.unique_mir_local(b)?, base) as usize];
    let left_first = (hashes[0] & 3) < (hashes[1] & 3);
    if hashes[0] & 3 == hashes[1] & 3 { return None; }
    if moved_at.is_some() {
        // At the only growth (3 -> 7 usable buckets) the two labelled
        // roots and their Move flow rehash; the Call is inserted afterward.
        // Prove the same order for every position of the unmodelled Move key
        // and every reinsertion order. Removing other keys never shifts roots.
        for third in 0..8 {
            let buckets = [hashes[0] & 7, hashes[1] & 7, third];
            for sequence in [[0,1,2],[0,2,1],[1,0,2],[1,2,0],[2,0,1],[2,1,0]] {
                let mut occupied = [false; 8];
                let mut positions = [0; 3];
                for key in sequence {
                    let mut index = buckets[key];
                    while occupied[index] { index = (index + 1) & 7; }
                    occupied[index] = true;
                    positions[key] = index;
                }
                if (positions[0] < positions[1]) != left_first { return None; }
            }
        }
    }
    Some(if left_first { [a,b] } else { [b,a] })
}

fn local_loop_hash(head: u32, root: u32, base: Base) -> u64 {
    use std::hash::{Hash, Hasher};
    #[derive(Hash)]
    #[allow(dead_code)]
    enum Kind<T> { Borrow, Expand, Deref, Abstraction(T), Flow }
    #[derive(Hash)]
    #[allow(dead_code)]
    enum Abstraction<T> { Call, Loop(T) }
    #[derive(Hash)]
    #[allow(dead_code)]
    enum PcgNode<P, R> { Place(P), Lifetime(R) }
    let input = |local| PcgNode::<_, ()>::Place(Base::Current(local));
    let output = PcgNode::<(), _>::Lifetime((base, 0usize, None::<Label>));
    let mut hash = rustc_hash::FxHasher::default();
    Kind::Abstraction(Abstraction::Loop((head, input(root), output))).hash(&mut hash);
    hash.finish()
}

/// Rebuild the fixed MIR-PCG table following the operations used to create an
/// isolated loop abstraction. Future edges occupy buckets alongside cuts.
/// The edge and label-predicate keys carry MIR local and region-slot identity.
pub(super) fn order_isolated_referent_loop(
    edges: &[Edge],
    sources_to_label: impl IntoIterator<Item = LifetimeProjection>,
    mir_head: u32,
    original_edges: usize,
    mut mir_slot: impl FnMut(LifetimeProjection) -> Option<(u32, usize)>,
    mut mir_local: impl FnMut(LocalId) -> Option<u32>,
) -> Option<Vec<usize>> {
    #[derive(Clone, Copy, Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Source {
        Place(Remote),
        Const,
    }
    #[derive(Clone, Copy, Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Remote {
        Local(Base),
        Remote(u32),
    }
    #[derive(Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Kind {
        Borrow,
        Expand,
        Deref,
        Abstraction(Abstraction),
        Flow(Projection<Source>, Projection<Base>, Flow),
    }
    #[derive(Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Abstraction {
        Call,
        Loop(u32, NodeKey<Source>, NodeKey<Base>),
    }
    #[derive(Hash, PartialEq, Eq)]
    enum NodeKey<P> {
        Place(Base),
        Lifetime(Projection<P>),
    }
    #[derive(Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Flow {
        Aggregate,
        BorrowOutlives,
        Initial,
        Assignment,
        Future(Future),
    }
    #[derive(Clone, Copy, Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Future {
        FromExpansion,
        FromBorrow,
        ToFutureSelf,
    }
    #[derive(Hash, PartialEq, Eq)]
    #[allow(dead_code)]
    enum Predicate {
        LifetimeLabel(Option<Label>),
        PlaceLabel(Option<Stamp>),
        RegionSlot(usize),
        Equals,
        PlaceEquals(u32),
        PlaceIsPostfixOf,
        NodeType,
        And(Vec<Self>),
        Or,
        Not(Box<Self>),
    }
    let mut slots = BTreeMap::new();
    for node in edges
        .iter()
        .flat_map(|e| e.sources().into_iter().chain(e.targets()))
    {
        if let Node::LifetimeProjection(p) = node {
            if p.base != ProjectionBase::Local || p.base_label.is_some() {
                return None;
            }
            slots.insert(p, mir_slot(p)?);
        }
    }
    let mut predicates = FxHashMap::default();
    for projection in sources_to_label {
        let (local, slot) = mir_slot(projection)?;
        // LabelNodePredicate::all_non_future on a current MIR local.
        let predicate = Predicate::And(vec![
            Predicate::PlaceEquals(local),
            Predicate::PlaceLabel(None),
            Predicate::RegionSlot(slot),
            Predicate::Not(Box::new(Predicate::LifetimeLabel(Some(Label::Future)))),
        ]);
        predicates.insert(predicate, projection);
    }
    let mut places = BTreeMap::new();
    for edge in edges {
        if let Edge::LocalLoopAbstraction {
            borrowed: Place::Local(id),
            borrowed_at: None,
            ..
        } = edge
        {
            places.insert(*id, mir_local(*id)?);
        }
    }
    let label_order: Vec<_> = predicates.into_values().collect();
    // All entries of the original table are removed before the new graph is
    // inserted. For this capacity there is at most one control-byte group.
    if original_edges > 14 || edges.len() > 14 {
        return None;
    }
    let reference_key = |edge: &Edge, applied: &[LifetimeProjection]| {
        let projection = |p: LifetimeProjection| {
            let &(local, slot) = slots.get(&p)?;
            let label = match p.label {
                None => None,
                Some(ProjectionLabel::Future) => Some(Label::Future),
                Some(ProjectionLabel::Loop { .. }) if applied.contains(&p) => {
                    Some(Label::Location(Stamp::Loop(mir_head)))
                }
                Some(ProjectionLabel::Loop { .. }) => None,
                _ => return None,
            };
            Some((Base::Current(local), slot, label))
        };
        let source = |p| {
            let (base, slot, label) = projection(p)?;
            Some((Source::Place(Remote::Local(base)), slot, label))
        };
        let cut = |input, output| {
            Kind::Abstraction(Abstraction::Loop(
                mir_head,
                input,
                NodeKey::Lifetime(output),
            ))
        };
        Some(match *edge {
            Edge::LocalLoopAbstraction {
                borrowed: Place::Local(id),
                borrowed_at: None,
                to,
                ..
            } => cut(
                NodeKey::Place(Base::Current(*places.get(&id)?)),
                projection(to)?,
            ),
            Edge::ProjectionLoopAbstraction { from, to, .. } => {
                cut(NodeKey::Lifetime(source(from)?), projection(to)?)
            }
            Edge::BorrowFlow {
                from,
                to,
                operand: OperandKind::Future(kind),
            } => Kind::Flow(
                source(from)?,
                projection(to)?,
                Flow::Future(match kind {
                    FutureEdgeKind::FromExpansion => Future::FromExpansion,
                    FutureEdgeKind::ToFutureSelf => Future::ToFutureSelf,
                }),
            ),
            _ => return None,
        })
    };
    let mut graph = FxHashMap::default();
    for (index, edge) in edges.iter().enumerate() {
        if graph.insert(reference_key(edge, &[])?, index).is_some() {
            return None;
        }
    }
    for done in 1..=label_order.len() {
        let mut rebuilt = FxHashMap::default();
        for index in graph.into_values() {
            if rebuilt
                .insert(reference_key(&edges[index], &label_order[..done])?, index)
                .is_some()
            {
                return None;
            }
        }
        graph = rebuilt;
    }
    let mut joined = FxHashMap::with_capacity_and_hasher(original_edges, Default::default());
    for index in graph.into_values() {
        joined.insert(reference_key(&edges[index], &label_order)?, index);
    }
    Some(joined.into_values().collect())
}

#[cfg(test)]
mod local_loop_hash_tests {
    use super::*;

    #[test]
    fn hash_matches_pinned_mir_loop_edge_for_current_and_moved_output() {
        let current = Base::Current(3);
        let moved = Base::Labelled(3, Stamp::Before(2, 2, Phase::PostOperands));
        assert_eq!(local_loop_hash(1, 1, current), 7538347474888312175);
        assert_eq!(local_loop_hash(1, 2, current), 4432939773733232146);
        assert_eq!(local_loop_hash(1, 1, moved), 13339438731444883800);
        assert_eq!(local_loop_hash(1, 2, moved), 4828295322588263810);
    }

    #[test]
    fn isolated_loop_replays_its_edge_table_order() {
        let head = u::BlockId::from(3);
        let projection = |reference: usize, region: usize, label| LifetimeProjection {
            operand_region: None,
            base: ProjectionBase::Local, reference: reference.into(), region: region.into(),
            base_label: None, label,
        };
        let outer = projection(4, 0, None);
        let inner = projection(4, 1, None);
        let mut edges = Vec::new();
        for owner in [2usize, 3] {
            let from = projection(owner, 0, Some(ProjectionLabel::Loop { loop_head: head }));
            let future = projection(owner, 0, Some(ProjectionLabel::Future));
            edges.extend([
                Edge::LocalLoopAbstraction { head, borrowed: Place::Local(owner.into()), borrowed_at: None, to: outer },
                Edge::BorrowFlow { from, to: future, operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf) },
                Edge::BorrowFlow { from: inner, to: future, operand: OperandKind::Future(FutureEdgeKind::FromExpansion) },
                Edge::ProjectionLoopAbstraction { head, from, to: outer },
                Edge::ProjectionLoopAbstraction { head, from, to: inner },
            ]);
        }
        // Analysed graph traversal after the cut and reinsertion, as observed
        // on the fixed MIR-PCG, including the four future-flow bucket occupants.
        let sources = [2, 3].map(|owner| projection(owner, 0, Some(ProjectionLabel::Loop { loop_head: head })));
        let actual = order_isolated_referent_loop(&edges, sources, 3, 8,
            |p| Some((p.reference.index() as u32, p.region.index())),
            |local| Some(local.index() as u32));
        assert_eq!(actual.as_deref(), Some(&[0, 1, 5, 2, 4, 9, 7, 3, 6, 8][..]));
    }
}

#[cfg(test)]
mod initial_flow_tests {
    use super::*;
    use std::hash::{Hash, Hasher};

    #[test]
    fn restoration_order_requires_disjoint_bucket_ranges() {
        let homes = [11, 12, 11, 7, 2, 14, 2, 10, 15];
        assert_eq!(restoration_bucket_order(16, &homes, &[11, 2]), Some(vec![1, 0]));
        assert_eq!(restoration_bucket_order(16, &homes, &[11, 12]), None);
        assert_eq!(restoration_bucket_order(16, &[15, 15, 4], &[15, 4]), None);
        assert_eq!(restoration_bucket_order(16, &[0, 1, 2, 3, 4, 5, 6, 7, 8], &[0, 8]), None);
    }

    #[test]
    fn initial_flow_keys_match_compiler_hashes() {
        // Raw hashes observed at BorrowState::introduce_initial_borrows with
        // the pinned June rustc FxHasher, before graph insertion.
        for (local, slot, expected) in [
            (1, 0, 0x8f87_53e9_d68c_f1b7),
            (1, 1, 0x1cb3_ddb6_7f82_cecf),
            (2, 0, 0xb04d_c94f_1efe_f1fa),
            (2, 1, 0x3d7a_531b_c7f4_cf12),
            (3, 0, 0xd114_3eb4_6770_f23d),
        ] {
            let mut hash = rustc_hash::FxHasher::default();
            initial_key(local, slot).hash(&mut hash);
            assert_eq!(hash.finish(), expected);
        }
    }
    #[test]
    fn ambiguous_initial_keys_keep_native_order() {
        let edges: Vec<_> = (1..=2).map(|id: usize| {
            let argument = LocalId::from(id);
            let to = LifetimeProjection {
                operand_region: None,
                reference: argument,
                base: ProjectionBase::Local,
                region: RegionId::from(0),
                label: None,
                base_label: None,
            };
            Edge::InitialBorrowFlow { argument, to }
        }).collect();
        for identity in [None, Some((1, 0))] {
            let mut leaves = edges.clone();
            order_initial_leaves(&edges, &mut leaves, |_| identity);
            assert_eq!(leaves, edges);
        }
    }

    #[test]
    fn rebuilt_initial_table_requires_an_order_independent_of_reinsertion() {
        let flow = |arg: usize, slot: usize| {
            let argument = LocalId::from(arg);
            Edge::InitialBorrowFlow { argument, to: LifetimeProjection {
                operand_region: None,
                reference: argument, base: ProjectionBase::Local, region: RegionId::from(slot),
                label: None, base_label: None,
            } }
        };
        let identity = |p: LifetimeProjection| Some((p.reference.index() as u32, p.region.index()));
        let a = flow(1, 0);
        let b = flow(2, 0);
        for edges in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
            assert_eq!(rebuilt_initial_order(&edges, identity), Some(vec![b.clone(), a.clone()]));
        }
        // Both projections of _1 hash to bucket 3 in the first four buckets.
        assert_eq!(rebuilt_initial_order(&[a, flow(1, 1)], identity), None);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn colliding_deref_groups_depend_on_frozen_edge_iteration() {
        // The two compiler-local targets at bb1[2] in official 107 and 112
        // have the same home in the fresh four-bucket dereference group map.
        for order in [[3, 4], [4, 3]] {
            let mut table = FxHashMap::default();
            let mut hashes = Vec::new();
            for local in order {
                let target = Base::Current(MirPlaceKey(local, vec![MirProjection::Deref]));
                let mut hash = rustc_hash::FxHasher::default();
                target.hash(&mut hash);
                hashes.push(hash.finish());
                table.insert(target, local);
            }
            let mask = table.capacity().next_power_of_two() - 1;
            assert_eq!(mask, 3);
            assert_eq!(hashes[0] as usize & mask, hashes[1] as usize & mask);
            assert_eq!(table.into_values().collect::<Vec<_>>(), order);
        }
    }

}
