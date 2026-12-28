//! Reconstruct MIR-PCG's frozen edge table while the incoming table history is known.
use super::*;
use std::collections::HashSet as StdHashSet;
use std::hash::BuildHasherDefault;

// Discriminants, field order and integer widths reproduce the fixed compiler's Hash implementation.
// Variants without reconstructible compiler data retain their discriminant but have no native key.
#[allow(dead_code)]
#[derive(Hash)]
enum EdgeShape {
    Borrow,
    Expansion(ExpansionShape),
    Deref(MarkedPlace, MarkedPlace, LocalProjection),
    Abstraction,
    Flow(
        (SourcePlace, usize, Option<Label>),
        LocalProjection,
        FlowShape,
    ),
    Coupled,
    Delegation,
    RawDeref,
}
type MarkedPlace = Base<MirPlaceKey>;
type LocalProjection = (MarkedPlace, usize, Option<Label>);
#[derive(Hash)]
enum ExpansionShape {
    Place(MarkedPlace, Vec<MarkedPlace>, Option<()>),
    Lifetime(LocalProjection, Vec<LocalProjection>, Option<()>),
}
#[allow(dead_code)]
#[derive(Hash)]
enum SourcePlace {
    Place(SourceKind),
    Const,
}
#[derive(Hash)]
enum SourceKind {
    Local(MarkedPlace),
    Remote(u32),
}
#[derive(Hash)]
enum FlowShape {
    Aggregate(usize, usize),
    Outlives(bool),
    Initial,
    Assignment(Op, Option<()>),
    Future(FutureShape),
}
#[allow(dead_code)]
#[derive(Hash)]
enum FutureShape {
    FromExpansion,
    FromBorrow,
    ToFutureSelf,
}
#[allow(dead_code)]
#[derive(Hash)]
enum Op {
    Move,
    Copy,
    Const,
}
fn edge_shape(
    state: &State<'_>,
    bc: &BorrowContext<'_>,
    edge: &Edge,
) -> Option<EdgeShape> {
    use EvalStmtPhase as E;
    let phase = |p| match p {
        E::PreOperands => Phase::PreOperands,
        E::PostOperands => Phase::PostOperands,
        E::PreMain => Phase::PreMain,
        E::PostMain => Phase::PostMain,
    };
    let stamp = |s: Snapshot| {
        let (b, i) = bc.unique_mir_origin(s.location).or_else(|| {
            (s.phase == E::PreOperands).then(|| bc.synthetic_exit_pack_origin(s.location)).flatten()
        })?;
        Some(Stamp::Before(b, i, phase(s.phase)))
    };
    let val = |place: Place, v: Option<ValueSnapshot>| -> Option<MarkedPlace> {
        let key = projected_key(state.locals, bc.unique_mir_local(place.local())?, place)?;
        Some(match v {
            Some(ValueSnapshot::Before(s)) => Base::Labelled(key, stamp(s)?),
            Some(ValueSnapshot::BeforeErasedMirPoint {
                erased_mir_origin: (b, i),
                phase: p,
            }) => Base::Labelled(key, Stamp::Before(u32::try_from(b).ok()?, i, phase(p))),
            None => Base::Current(key),
            _ => return None,
        })
    };
    let project = |p: LifetimeProjection| -> Option<LocalProjection> {
        let candidates = state.place_projections(p.place());
        let rid = bc.compiler_region(LifetimeProjection { operand_region: None, ..p })?;
        // Several ULLBC region IDs may denote one MIR lifetime.
        let mut seen = Vec::new();
        for c in candidates {
            let r = bc.compiler_region(c)?;
            if !seen.contains(&r) {
                seen.push(r);
            }
        }
        let slot = seen.iter().position(|&r| r == rid)?;
        let label = match p.label {
            None => None,
            Some(ProjectionLabel::Future) => Some(Label::Future),
            Some(ProjectionLabel::Before(s)) => Some(Label::Location(stamp(s)?)),
            Some(ProjectionLabel::BeforeErasedMirPoint {
                erased_mir_origin: (b, i),
                phase: p,
            }) => Some(Label::Location(Stamp::Before(
                u32::try_from(b).ok()?,
                i,
                phase(p),
            ))),
            _ => return None,
        };
        Some((val(p.place(), p.base_label)?, slot, label))
    };
    let key = match edge {
        Edge::InitialBorrowFlow { argument, to }
            if *argument == to.reference && to.base == ProjectionBase::Local =>
        {
            let dst = project(*to)?;
            EdgeShape::Flow(
                (
                    SourcePlace::Place(SourceKind::Remote(bc.unique_mir_local(*argument)?)),
                    dst.1,
                    None,
                ),
                dst,
                FlowShape::Initial,
            )
        }
        Edge::BorrowFlow { from, to, operand } => {
            let (base, idx, label) = project(*from)?;
            let shape = match *operand {
                OperandKind::Aggregate {
                    field_idx,
                    target_rp_index,
                } => FlowShape::Aggregate(field_idx, target_rp_index),
                OperandKind::BorrowOutlives { regions_equal } => FlowShape::Outlives(regions_equal),
                OperandKind::Move => FlowShape::Assignment(Op::Move, None),
                OperandKind::Copy => FlowShape::Assignment(Op::Copy, None),
                OperandKind::Future(FutureEdgeKind::FromExpansion) => {
                    FlowShape::Future(FutureShape::FromExpansion)
                }
                OperandKind::Future(FutureEdgeKind::ToFutureSelf) => {
                    FlowShape::Future(FutureShape::ToFutureSelf)
                }
                _ => return None,
            };
            EdgeShape::Flow(
                (SourcePlace::Place(SourceKind::Local(base)), idx, label),
                project(*to)?,
                shape,
            )
        }
        Edge::Deref { projection: p, .. } => EdgeShape::Deref(
            val(p.place(), p.base_label)?,
            val(p.referent(), p.base_label)?,
            project(*p)?,
        ),
        Edge::BorrowExpansion { base, fields, at } => EdgeShape::Expansion(ExpansionShape::Place(
            val(*base, *at)?,
            fields.iter().map(|&p| val(p, *at)).collect::<Option<_>>()?,
            None,
        )),
        Edge::ProjectionExpansion { from, to } if to.len() == 1 => {
            EdgeShape::Expansion(ExpansionShape::Lifetime(
                project(*from)?,
                to.iter().copied().map(project).collect::<Option<_>>()?,
                None,
            ))
        }
        Edge::ProjectionExpansion { from, to } if !to.is_empty() => {
            // PlaceExpansion::Fields visits children by rustc FieldIdx. ULLBC's
            // projection IDs can be assigned in a different order.
            let parent = from.place();
            let region = bc.compiler_region(*from)?;
            let layout = &state.locals[parent.local().index()];
            let mut fields = BTreeMap::new();
            for child in to {
                let field = layout.field(child.place())?;
                let LayoutProjection::Field(index) = field.projection else {
                    return None;
                };
                if field.parent != parent
                    || bc.compiler_region(*child)? != region
                    || fields.insert(index, project(*child)?).is_some()
                {
                    return None;
                }
            }
            EdgeShape::Expansion(ExpansionShape::Lifetime(
                project(*from)?,
                fields.into_values().collect(),
                None,
            ))
        }
        _ => return None,
    };
    Some(key)
}

// Keys inserted here have already been hashed with the compiler's FxHasher.
#[derive(Default)]
struct Prehashed(u64);
impl Hasher for Prehashed {
    fn write(&mut self, _: &[u8]) {
        unreachable!("edge table keys are u64");
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = value;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
type Table = StdHashSet<u64, BuildHasherDefault<Prehashed>>;

fn conditioned_deref_hash(
    state: &State<'_>, bc: &BorrowContext<'_>, projection: LifetimeProjection,
) -> Option<u64> {
    let edge = Edge::Deref { reference: projection.place().local(), projection };
    let EdgeShape::Deref(blocked, deref, source) = edge_shape(state, bc, &edge)? else { return None };
    let mut guards = BTreeMap::new();
    if let Some(conditions) = state.graph.condition(&edge) {
        for choice in &conditions.0 {
            let (from, slots) = bc.mir_branch_slots(choice)?;
            if guards.insert(from, slots).is_some() { return None; }
        }
    }
    // Conditioned hashes its guards first, then the bare DerefEdge. The outer
    // edge-kind discriminant belongs to the frozen graph table only.
    let mut h = rustc_hash::FxHasher::default();
    guards.len().hash(&mut h);
    for (from, slots) in guards {
        from.hash(&mut h);
        for index in slots { index.hash(&mut h); } // BitSet hashes just its set indices.
    }
    (blocked, deref, source).hash(&mut h);
    Some(h.finish())
}

/// With different home buckets the fresh reference set has the same iteration
/// order for every possible insertion history. Leave ambiguous groups alone.
fn fresh_set_order(keys: &[u64]) -> Option<Vec<usize>> {
    let table: Table = keys.iter().copied().collect();
    if table.len() != keys.len() { return None; }
    let mask = table.capacity().next_power_of_two() - 1;
    let mut homes = BTreeSet::new();
    if !keys.iter().all(|key| homes.insert(*key as usize & mask)) { return None; }
    table.iter().map(|key| keys.iter().position(|candidate| candidate == key)).collect()
}

pub(in crate::transfer) fn order_deref_members(
    state: &State<'_>, bc: &BorrowContext<'_>, projections: &mut [LifetimeProjection],
) {
    if projections.len() < 2 { return; }
    let keys: Option<Vec<_>> = projections.iter().map(|&p| conditioned_deref_hash(state, bc, p)).collect();
    if let Some(order) = keys.and_then(|keys| fresh_set_order(&keys)) {
        let frozen = projections.to_vec();
        for (slot, index) in projections.iter_mut().zip(order) { *slot = frozen[index]; }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::transfer) enum Mutation {
    Add,
    Remove,
    Relabel,
}

// An interned compiler region can make a loan's hash process-specific. On a
// table of at most 32 buckets, only the low five hash bits select a bucket.
// Try every home. Reserve a disjoint range of u64 identities for this loan.
// The upper control bits accelerate equality tests but do not choose a slot.
const LOAN_BASE: u64 = u64::MAX - 31;
const HOMES: usize = 32;
const MAX_LAYOUTS_WITH_LOAN: usize = 128;

#[derive(Clone)]
struct LoanLayout {
    hash: u64,
    table: Table,
}
#[derive(Clone)]
struct LoanHistory {
    edge: Edge,
    layouts: Vec<LoanLayout>,
}

#[derive(Clone, PartialEq, Eq)]
struct RebuiltKeys {
    keys: Vec<u64>,
    opaque_edges: Vec<Edge>,
}

impl RebuiltKeys {
    fn opaque_key(&self, edge: &Edge) -> Option<u64> {
        self.opaque_edges.iter().position(|candidate| candidate == edge).map(|i| LOAN_BASE + i as u64)
    }

    fn keep_insertion(&mut self, change: Option<TableChange>, active_len: usize) -> bool {
        match change {
            Some(TableChange::Insert(None)) => true,
            Some(TableChange::Insert(Some(key))) if key < LOAN_BASE && !self.keys.contains(&key) => {
                // Keep deleted keys as potentially occupied buckets. If no
                // key was deleted, growth rehashes the complete live set
                // into a fresh table. Bounds already cover every insertion order.
                let capacity = Table::with_capacity_and_hasher(self.keys.len(), Default::default()).capacity();
                let may_grow_with_deleted_keys = self.keys.len() == capacity && active_len != self.keys.len();
                if may_grow_with_deleted_keys || self.keys.len() >= 64 {
                    return false;
                }
                self.keys.push(key);
                true
            }
            _ => false,
        }
    }

    fn precedence(&self, selected: &[u64]) -> Option<Vec<Vec<bool>>> {
        if self.opaque_edges.len() > 1 {
            return opaque_precedence(&self.keys, selected);
        }
        if self.opaque_edges.is_empty() {
            return rebuilt_precedence(&self.keys, selected);
        }
        // A borrow hashes an interned compiler region. Use a precedence only
        // if it survives every possible home of the borrow in the fresh table.
        let buckets = Table::with_capacity_and_hasher(self.keys.len(), Default::default())
            .capacity().next_power_of_two();
        if buckets > HOMES { return None; }
        let replace = |keys: &[u64], home| keys.iter().map(|&k| {
            if k == LOAN_BASE { LOAN_BASE + home as u64 } else { k }
        }).collect::<Vec<_>>();
        let mut unanimous = rebuilt_precedence(&self.keys, selected)?;
        for home in 1..buckets {
            let ranks = rebuilt_precedence(&replace(&self.keys, home), &replace(selected, home))?;
            for (row, other) in unanimous.iter_mut().zip(ranks) {
                for (rank, possible) in row.iter_mut().zip(other) { *rank &= possible; }
            }
            if !unanimous.iter().flatten().any(|&rank| rank) { return None; }
        }
        Some(unanimous)
    }
}

enum TableChange {
    Insert(Option<u64>),
    Delete(u64),
    Rebuild(BTreeMap<u64, u64>),
}

impl TableChange {
    fn between(old: &[u64], new: &[u64], mutation: Mutation) -> Option<Self> {
        match mutation {
            Mutation::Add if new.len() <= old.len() + 1 && old.iter().all(|k| new.contains(k)) => {
                Some(Self::Insert(new.iter().find(|k| !old.contains(k)).copied()))
            }
            Mutation::Remove
                if new.len() + 1 == old.len() && new.iter().all(|k| old.contains(k)) =>
            {
                Some(Self::Delete(*old.iter().find(|k| !new.contains(k))?))
            }
            Mutation::Relabel if old.len() == new.len() => {
                // Native relabel_edges preserves vector position when no edges merge.
                Some(Self::Rebuild(
                    old.iter().copied().zip(new.iter().copied()).collect(),
                ))
            }
            _ => None,
        }
    }

    fn apply(&self, table: &mut Table, loan_hash: Option<u64>) {
        let encode = |key| {
            if key == LOAN_BASE {
                loan_hash.unwrap_or(key)
            } else {
                key
            }
        };
        match self {
            Self::Insert(Some(key)) => {
                table.insert(encode(*key));
            }
            Self::Insert(None) => {}
            Self::Delete(key) => {
                table.remove(&encode(*key));
            }
            Self::Rebuild(replacements) => {
                // MIR drains in iterator order even for a label with no visible effect.
                let mut fresh = Table::default();
                for &physical in table.iter() {
                    let key = if Some(physical) == loan_hash {
                        LOAN_BASE
                    } else {
                        physical
                    };
                    fresh.insert(encode(replacements[&key]));
                }
                *table = fresh;
            }
        }
    }
}

impl LoanHistory {
    fn start(edge: &Edge, tables: &[Table]) -> Option<Self> {
        if usize::BITS != 64
            || tables.is_empty()
            || tables.len() * HOMES > MAX_LAYOUTS_WITH_LOAN
            || tables.iter().any(|table| table.capacity() > 28)
        {
            return None;
        }
        let layouts = tables
            .iter()
            .flat_map(|table| {
                (0..HOMES).map(move |home| LoanLayout {
                    hash: LOAN_BASE + home as u64,
                    table: table.clone(),
                })
            })
            .collect();
        Some(Self {
            edge: edge.clone(),
            layouts,
        })
    }
    fn update(&mut self, change: &TableChange) -> bool {
        for layout in &mut self.layouts {
            change.apply(&mut layout.table, Some(layout.hash));
            if layout.table.capacity() > 28 {
                return false;
            }
        }
        true
    }

    /// A new label changes the borrow key. Drain the previous table in its
    /// actual candidate order, then try every home of the replacement key.
    fn rekey(&mut self, edge: &Edge, change: &TableChange) -> bool {
        let TableChange::Rebuild(replacements) = change else { return false };
        if replacements.len() > 14 || replacements.get(&LOAN_BASE) != Some(&LOAN_BASE) {
            return false;
        }
        let mut drains = BTreeSet::new();
        for layout in &self.layouts {
            let order = layout.table.iter().map(|&physical| {
                let key = if physical == layout.hash { LOAN_BASE } else { physical };
                replacements[&key]
            }).collect::<Vec<_>>();
            drains.insert(order);
        }
        let mut layouts = Vec::new();
        for home in 0..HOMES {
            let hash = LOAN_BASE + home as u64;
            let mut seen = BTreeSet::new();
            for drain in &drains {
                let mut table = Table::default();
                for &key in drain {
                    table.insert(if key == LOAN_BASE { hash } else { key });
                }
                // At most 16 buckets on the fixed 64-bit target. The first
                // two probe groups cover the whole table consecutively. In
                // a fresh table the occupied slots then depend only on the
                // homes, so an identical traversal means an identical layout.
                if seen.insert(table.iter().copied().collect::<Vec<_>>()) {
                    if layouts.len() == MAX_LAYOUTS_WITH_LOAN { return false; }
                    layouts.push(LoanLayout { hash, table });
                }
            }
        }
        self.edge = edge.clone();
        self.layouts = layouts;
        true
    }
}

fn same_layout(a: &Table, b: &Table) -> bool {
    a.capacity() == b.capacity() && a.iter().eq(b.iter())
}

#[derive(Clone)]
pub(in crate::transfer) struct PackOrder<'a> {
    borrowck: &'a BorrowContext<'a>,
    tables: Vec<Table>,
    rebuilt_keys: Option<RebuiltKeys>,
    // A deletion can reduce reported capacity without releasing buckets.
    // Remember any growth beyond 32 buckets until the next full rebuild.
    within_32_buckets: bool,
    previous: Vec<u64>,
    loan: Option<LoanHistory>,
    hashes: BTreeMap<Edge, Option<u64>>,
    pub(in crate::transfer) source_point: bool,
}
impl PartialEq for PackOrder<'_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.borrowck, other.borrowck)
            && self.previous == other.previous
            && self.rebuilt_keys == other.rebuilt_keys
            && self.within_32_buckets == other.within_32_buckets
            && self.source_point == other.source_point
            && self.tables.len() == other.tables.len()
            && self
                .tables
                .iter()
                .zip(&other.tables)
                .all(|(a, b)| same_layout(a, b))
            && match (&self.loan, &other.loan) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.edge == b.edge
                        && a.layouts.len() == b.layouts.len()
                        && a.layouts
                            .iter()
                            .zip(&b.layouts)
                            .all(|(x, y)| x.hash == y.hash && same_layout(&x.table, &y.table))
                }
                _ => false,
            }
    }
}
impl Eq for PackOrder<'_> {}

impl<'a> PackOrder<'a> {
    pub(in crate::transfer) fn new(
        program: &Program,
        state: &State<'_>,
        borrowck: &'a BorrowContext<'a>,
    ) -> Option<Self> {
        let entry = u::START_BLOCK_ID;
        if !program.blocks.get(&entry)?.predecessors.is_empty() {
            return None;
        }
        let mut order = Self {
            borrowck,
            tables: Vec::new(),
            rebuilt_keys: None,
            within_32_buckets: true,
            previous: Vec::new(),
            loan: None,
            hashes: BTreeMap::new(),
            source_point: true,
        };
        // The compiler builds the initial table by MIR argument and then projection-slot order.
        let mut entries = BTreeMap::new();
        for edge in &state.graph.edges {
            let Edge::InitialBorrowFlow { argument, to } = edge else {
                return Some(order);
            };
            let Some(arg) = borrowck.unique_mir_local(*argument) else {
                return Some(order);
            };
            let Some(slot) = state
                .local_projections(*argument)
                .iter()
                .position(|rp| rp == to)
            else {
                return Some(order);
            };
            let Some(key) = order.key(state, edge) else {
                return Some(order);
            };
            if entries.insert((arg, slot), key).is_some() {
                return Some(order);
            }
            order.previous.push(key);
        }
        let mut table = Table::default();
        for key in entries.into_values() {
            if !table.insert(key) {
                return Some(order);
            }
        }
        order.within_32_buckets = table.capacity() <= 28;
        order.tables.push(table);
        Some(order)
    }
    /// An acyclic join of identical edge keys only combines path conditions in
    /// the values. Any incoming table can be the first table cloned by MIR.
    pub(in crate::transfer) fn merge(
        incoming: &[(Option<u::BlockId>, State<'a>)],
        result: &State<'a>,
    ) -> Option<Self> {
        let first = incoming.first()?.1.pack_order.as_ref()?;
        let keys: Vec<_> = result.graph.edges.iter()
            .map(|edge| first.recorded_key(edge))
            .collect::<Option<_>>()?;
        if keys.is_empty() || result.projections().iter().any(|p| p.label == Some(ProjectionLabel::Future)) {
            return None;
        }
        let mut order = first.clone();
        order.tables.clear();
        order.rebuilt_keys = None;
        for (_, state) in incoming {
            let src = state.pack_order.as_ref()?;
            if src.loan.is_some() || src.tables.is_empty() || !src.matches_graph(&state.graph)
                || state.graph.edges.len() != keys.len()
                || !result.graph.edges.iter().zip(&keys)
                    .all(|(edge, key)| state.graph.edges.contains(edge) && src.recorded_key(edge) == Some(*key))
                || order.tables.len() + src.tables.len() > 64
            {
                return None;
            }
            // Keep even apparently identical iteration orders: tombstones can
            // affect later insertions. frozen_order requires unanimous order.
            order.tables.extend(src.tables.iter().cloned());
            order.within_32_buckets &= src.within_32_buckets;
        }
        order.previous = keys;
        Some(order)
    }
    fn recorded_key(&self, edge: &Edge) -> Option<u64> {
        if self
            .loan
            .as_ref()
            .is_some_and(|history| &history.edge == edge)
        {
            Some(LOAN_BASE)
        } else {
            self.hashes.get(edge).copied().flatten()
                .or_else(|| self.rebuilt_keys.as_ref()?.opaque_key(edge))
        }
    }

    fn matches_graph(&self, graph: &Graph) -> bool {
        self.previous.len() == graph.edges.len()
            && graph
                .edges
                .iter()
                .zip(&self.previous)
                .all(|(edge, key)| self.recorded_key(edge) == Some(*key))
    }

    fn forget(&mut self) {
        self.tables.clear();
        self.loan = None;
        self.rebuilt_keys = None;
    }
    fn key(&mut self, state: &State<'_>, edge: &Edge) -> Option<u64> {
        *self.hashes.entry(edge.clone()).or_insert_with(|| {
            let key = edge_shape(state, self.borrowck, edge)?;
            let mut h = rustc_hash::FxHasher::default();
            key.hash(&mut h);
            let digest = h.finish();
            (digest < LOAN_BASE).then_some(digest)
        })
    }
    fn tracks_opaque_edge(&self, edge: &Edge) -> bool {
        match edge {
            Edge::Borrow { .. } => true,
            // A single input and output at a mapped call form one MIR-PCG
            // abstraction edge. Its compiler-specific callee hash can be left
            // unspecified when bounding the positions of other edges.
            Edge::CallAbstraction { location, from, to, .. } =>
                from.len() == 1 && matches!(from.first(), Some(CallInput::Place(_))) && to.len() == 1
                    && self.borrowck.unique_mir_origin(*location).is_some(),
            _ => false,
        }
    }
    pub(in crate::transfer) fn update(&mut self, state: &State<'_>, mutation: Mutation) {
        if !self.source_point {
            if mutation != Mutation::Relabel || !self.matches_graph(&state.graph) {
                self.forget();
            }
            return;
        }
        let reset = mutation == Mutation::Relabel;
        if self.tables.is_empty() && self.loan.is_none() && self.rebuilt_keys.is_none()
            && (!reset || state.graph.edges.len() > 64)
        {
            return;
        }
        let hashes: Vec<_> = state.graph.edges.iter().map(|edge| self.key(state, edge)).collect();
        if mutation == Mutation::Add && self.rebuilt_keys.as_ref().is_some_and(|rebuilt|
            state.graph.edges.iter().zip(&hashes)
                .any(|(edge, hash)| hash.is_none() && rebuilt.opaque_key(edge).is_none()))
        {
            self.rebuilt_keys = None;
        }
        let mut opaque = Vec::new();
        let mut keys = Vec::with_capacity(state.graph.edges.len());
        for (edge, hash) in state.graph.edges.iter().zip(hashes) {
            match hash {
                Some(hash) => keys.push(hash),
                None if opaque.len() < HOMES && self.tracks_opaque_edge(edge) => {
                    let id = if !reset {
                        self.rebuilt_keys.as_ref().and_then(|r| r.opaque_key(edge))
                    } else { None };
                    keys.push(id.unwrap_or(LOAN_BASE + opaque.len() as u64));
                    opaque.push(edge);
                }
                _ => {
                    self.forget();
                    return;
                }
            }
        }
        if keys.iter().copied().collect::<BTreeSet<_>>().len() != keys.len() {
            self.forget();
            return;
        }

        if reset {
            let limit = if opaque.len() == 1 { 28 } else { 64 };
            self.rebuilt_keys = (keys.len() <= limit).then(|| RebuiltKeys {
                keys: keys.clone(), opaque_edges: opaque.iter().map(|&edge| edge.clone()).collect(),
            });
        } else if mutation == Mutation::Add && let Some(rebuilt) = &mut self.rebuilt_keys
            && !rebuilt.keep_insertion(TableChange::between(&self.previous, &keys, mutation), self.previous.len())
        {
            self.rebuilt_keys = None;
        }
        if opaque.len() > 1 || matches!(opaque.first(), Some(Edge::CallAbstraction { .. })) {
            self.tables.clear();
            self.loan = None;
        } else if let Some(edge) = opaque.first().copied() {
            if self.loan.is_none()
                && mutation == Mutation::Add
                && self.within_32_buckets
                && !self.previous.contains(&LOAN_BASE)
            {
                self.loan = LoanHistory::start(edge, &self.tables);
            }
            self.tables.clear();
            if let Some(history) = &mut self.loan {
                let change = TableChange::between(&self.previous, &keys, mutation);
                if !change.is_some_and(|c| {
                    if &history.edge == edge { history.update(&c) } else { history.rekey(edge, &c) }
                }) {
                    self.loan = None;
                }
            }
        } else {
            self.loan = None;
            if reset && (self.tables.is_empty() || self.previous.len() != keys.len()) {
                self.tables = small_rebuilds(&keys);
            } else if let Some(change) = TableChange::between(&self.previous, &keys, mutation) {
                for table in &mut self.tables {
                    change.apply(table, None);
                }
            } else {
                self.tables.clear();
            }
            self.within_32_buckets = (reset || self.within_32_buckets)
                && self.tables.iter().all(|table| table.capacity() <= 28);
        }
        self.previous = keys;
    }

    pub(in crate::transfer) fn frozen_order(
        &self,
        graph: &Graph,
        leaves: &[Edge],
    ) -> Option<FrozenLeafOrder> {
        if !self.source_point || leaves.len() < 2 || !self.matches_graph(graph) {
            return None;
        }
        let selected: BTreeMap<_, _> = leaves
            .iter()
            .map(|edge| Some((self.recorded_key(edge)?, edge)))
            .collect::<Option<_>>()?;
        let order = |table: &Table, loan_hash: Option<u64>| {
            table
                .iter()
                .filter_map(|&k| {
                    let logical = if Some(k) == loan_hash { LOAN_BASE } else { k };
                    selected.get(&logical).copied()
                })
                .collect::<Vec<_>>()
        };
        let orders = self.tables.iter().map(|table| order(table, None)).chain(
            self.loan
                .iter()
                .flat_map(|h| &h.layouts)
                .map(|layout| order(&layout.table, Some(layout.hash))),
        );
        FrozenLeafOrder::from_orders(orders, leaves.len()).or_else(|| {
            let keys: Vec<_> = leaves.iter().map(|edge| self.recorded_key(edge)).collect::<Option<_>>()?;
            let ranks = self.rebuilt_keys.as_ref()?.precedence(&keys)?;
            Some(FrozenLeafOrder { first: leaves.to_vec(), precedes: Some(ranks) })
        })
    }

}

/// If compiler order cannot be recovered, retire the dead placeholder before
/// an adjacent fold can relabel it. Both edges are leaves of the frozen round.
pub(in crate::transfer) fn retire_ready_future_before_collapse(leaves: &mut [Edge]) {
    for i in 1..leaves.len() {
        if let (
            Edge::BorrowExpansion { base, at: None, .. },
            Edge::BorrowFlow { from, to, operand: OperandKind::Future(FutureEdgeKind::ToFutureSelf) },
        ) = (&leaves[i - 1], &leaves[i])
            && to.label == Some(ProjectionLabel::Future)
            && from.label != to.label
            && from.base_label.is_none()
            && *to == (LifetimeProjection { label: to.label, ..*from })
            && *base == to.place()
        {
            leaves.swap(i - 1, i);
        }
    }
}

/// A fresh table has no tombstones. Deleting keys later leaves all other
/// buckets in place. Bound their original positions across all insertion orders.
fn rebuilt_precedence(keys: &[u64], selected: &[u64]) -> Option<Vec<Vec<bool>>> {
    if keys.is_empty() || usize::BITS != 64 { return None; }
    let count = Table::with_capacity_and_hasher(keys.len(), Default::default())
        .capacity().next_power_of_two();
    let mask = count - 1;
    let home = |key: u64| key as usize & mask;
    let fill = |skip| {
        let mut occupied = vec![false; count];
        for &key in keys.iter().filter(|&&k| Some(k) != skip) {
            let slot = (0..count).map(|i| (home(key) + i) & mask).find(|&i| !occupied[i])?;
            occupied[slot] = true;
        }
        Some(occupied)
    };
    // The first two hashbrown probe groups are consecutive. On the fixed
    // 64-bit target they cover at least 16 slots before any group is skipped.
    // If the final linear-probe runs fit, every insertion into this bucket
    // array, including during a resize, encounters a free slot in that span.
    let occupied = fill(None)?;
    let gap = occupied.iter().position(|used| !used)?;
    let mut run = 0;
    for i in 1..count {
        run = if occupied[(gap + i) & mask] { run + 1 } else { 0 };
        if run > 16 { return None; }
    }
    let bounds = selected.iter().map(|&key| {
        if !keys.contains(&key) { return None; }
        let others = fill(Some(key))?;
        let start = home(key);
        // Placing this key last maximizes its displacement: any earlier
        // insertion encounters a subset of the occupied buckets.
        let distance = (0..count).find(|&i| !others[(start + i) & mask])?;
        Some(if start + distance >= count { (0, mask) } else { (start, start + distance) })
    }).collect::<Option<Vec<_>>>()?;
    let precedes: Vec<Vec<_>> = bounds.iter().map(|&(_, last)| {
        bounds.iter().map(|&(first, _)| last < first).collect()
    }).collect();
    precedes.iter().any(|row| row.iter().any(|&earlier| earlier)).then_some(precedes)
}

/// The first 16 buckets are probed consecutively on the fixed target.
/// Insert the known keys first. Each borrow with an unknown home can occupy
/// one more empty slot. The last possible slot of a selected known key is
/// bounded by inserting it after every other key and spending all those
/// unknown homes ahead of it. Pure deletions leave surviving slots in place.
fn opaque_precedence(keys: &[u64], selected: &[u64]) -> Option<Vec<Vec<bool>>> {
    if usize::BITS != 64 || keys.is_empty() || keys.len() > 64 { return None; }
    let count = Table::with_capacity_and_hasher(keys.len(), Default::default())
        .capacity().next_power_of_two();
    let mask = count - 1;
    let unknown = keys.iter().filter(|&&key| key >= LOAN_BASE).count();
    let occupied_without = |skip| {
        let mut filled = vec![false; count];
        for &other in keys.iter().filter(|&&k| Some(k) != skip && k < LOAN_BASE) {
            let slot = (0..count).map(|i| (other as usize).wrapping_add(i) & mask)
                .find(|&i| !filled[i])?;
            filled[slot] = true;
        }
        Some(filled)
    };
    if count > 16 {
        // Adding a key in a linear-probe table occupies one extra gap. If
        // even adversarial homes cannot fill any run of 17 slots, the real
        // table never needs a nonconsecutive probe, in any insertion order.
        let filled = occupied_without(None)?;
        if (0..count).any(|start|
            (start..start + 17).filter(|i| !filled[i & mask]).count() <= unknown
        ) { return None; }
    }
    let mut bounds = Vec::with_capacity(selected.len());
    for &key in selected {
        if !keys.contains(&key) { return None; }
        let mut range = (0, mask);
        if key < LOAN_BASE {
            let filled = occupied_without(Some(key))?;
            let home = key as usize & mask;
            let last = (home..home + count).filter(|i| !filled[i & mask]).nth(unknown)?;
            if last < count { range = (home, last); }
        }
        bounds.push(range);
    }
    let ranks: Vec<Vec<_>> = bounds.iter().map(|&(_, last)|
        bounds.iter().map(|&(first, _)| last < first).collect()).collect();
    ranks.iter().flatten().any(|&rank| rank).then_some(ranks)
}

/// A frozen graph may have several admissible bucket layouts. Keep every
/// precedence that holds in all layouts, including when other pairs disagree.
pub(in crate::transfer) struct FrozenLeafOrder {
    first: Vec<Edge>,
    precedes: Option<Vec<Vec<bool>>>,
}

impl FrozenLeafOrder {
    /// Recover the exact frozen traversal only when every pair is ordered.
    pub(in crate::transfer) fn into_exact(self) -> Option<Vec<Edge>> {
        let Some(precedes) = self.precedes else { return Some(self.first) };
        let count = precedes.len();
        if (0..count).any(|i| (i + 1..count).any(|j| precedes[i][j] == precedes[j][i])) {
            return None;
        }
        let mut ranks = vec![None; count];
        for (i, edge) in self.first.into_iter().enumerate() {
            let rank = (0..count).filter(|&j| j != i && precedes[j][i]).count();
            if ranks[rank].replace(edge).is_some() {
                return None;
            }
        }
        ranks.into_iter().collect()
    }

    fn from_orders<'a>(mut orders: impl Iterator<Item = Vec<&'a Edge>>, count: usize) -> Option<Self> {
        let first = orders.next()?;
        if first.len() != count { return None; }
        let mut precedes = None;
        for order in orders {
            if order.len() != count { return None; }
            if order == first { continue; }
            let ranks: BTreeMap<_, _> = order.into_iter().enumerate().map(|(i, e)| (e, i)).collect();
            let rank: Vec<_> = first.iter().map(|e| ranks.get(e).copied()).collect::<Option<_>>()?;
            let agreement = precedes.get_or_insert_with(|| {
                (0..count).map(|i| (0..count).map(|j| i < j).collect()).collect::<Vec<Vec<bool>>>()
            });
            for (i, row) in agreement.iter_mut().enumerate() {
                for j in i + 1..count { row[j] &= rank[i] < rank[j]; }
            }
        }
        Some(Self { first: first.into_iter().cloned().collect(), precedes })
    }

    pub(in crate::transfer) fn apply(self, leaves: &mut Vec<Edge>) {
        let Some(precedes) = self.precedes else {
            *leaves = self.first;
            return;
        };
        // Only cross a pair when every admissible layout puts it in the other
        // order. Moving a ready edge across an incomparable one can break a
        // correct tie even when it satisfies the partial order.
        let mut indices: Vec<_> = leaves.iter().map(|edge| {
            self.first.iter().position(|e| e == edge).expect("same frozen leaves")
        }).collect();
        for mut j in 1..indices.len() {
            while j > 0 && precedes[indices[j]][indices[j - 1]] {
                indices.swap(j, j - 1);
                leaves.swap(j, j - 1);
                j -= 1;
            }
        }
    }
}

// After a complete rebuild, enumerate all possible old drain orders for a table of at
// most seven keys. Its final bucket count fits into one probe group on the fixed 64-bit
// target. With linear probing the occupied slots are independent of insertion order,
// so equal final traversals describe the same fresh layout (no tombstones).
fn small_rebuilds(keys: &[u64]) -> Vec<Table> {
    if keys.len() > 7 || usize::BITS != 64 {
        return Vec::new();
    }
    fn visit(keys: &mut [u64], at: usize, layouts: &mut BTreeMap<Vec<u64>, Table>) -> bool {
        if at == keys.len() {
            let mut table = Table::default();
            for &key in keys.iter() {
                table.insert(key);
            }
            layouts
                .entry(table.iter().copied().collect())
                .or_insert(table);
            // Abandon tracking if the complete set would be too large.
            return layouts.len() <= 64;
        }
        for next in at..keys.len() {
            keys.swap(at, next);
            if !visit(keys, at + 1, layouts) {
                return false;
            }
            keys.swap(at, next);
        }
        true
    }
    let mut layouts = BTreeMap::new();
    if !visit(&mut keys.to_vec(), 0, &mut layouts) {
        return Vec::new();
    }
    layouts.into_values().collect()
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[test]
    fn fresh_conditioned_set_order_handles_opposite_input_orders_and_collisions() {
        let enumerate = |keys: &[u64]| {
            fresh_set_order(keys).map(|order| order.into_iter().map(|i| keys[i]).collect::<Vec<_>>())
        };
        assert_eq!(enumerate(&[5, 8]), Some(vec![8, 5]));
        assert_eq!(enumerate(&[8, 5]), Some(vec![8, 5]));
        assert_eq!(enumerate(&[1, 5]), None);
        assert_eq!(enumerate(&[1, 1]), None);
    }

    #[test]
    fn an_unordered_leaf_is_not_crossed_to_fix_another_pair() {
        let [a, b, c] = [1, 2, 3].map(|id| Edge::RawDeref {
            pointer: RawPointerPlace::Local(LocalId::from(id)),
            pointer_at: None,
            pointee_at: None,
        });
        let constraints = || FrozenLeafOrder::from_orders(
            [vec![&c, &a, &b], vec![&b, &c, &a]].into_iter(), 3,
        ).unwrap();
        assert!(constraints().into_exact().is_none());
        let mut separated = vec![a.clone(), b.clone(), c.clone()];
        constraints().apply(&mut separated);
        assert_eq!(separated, [a.clone(), b.clone(), c.clone()]);
        let mut adjacent = vec![b.clone(), a.clone(), c.clone()];
        constraints().apply(&mut adjacent);
        assert_eq!(adjacent, [b, c, a]);
    }

    #[test]
    fn recover_exact_leaf_traversal_from_complete_precedence() {
        let [first, last] = [1, 2].map(|id| Edge::RawDeref {
            pointer: RawPointerPlace::Local(LocalId::from(id)),
            pointer_at: None,
            pointee_at: None,
        });
        let exact = FrozenLeafOrder {
            first: vec![last.clone(), first.clone()],
            precedes: Some(vec![vec![false, false], vec![true, false]]),
        };
        assert_eq!(exact.into_exact(), Some(vec![first, last]));
    }

    fn check_insertion_orders(keys: &mut [u64], at: usize, selected: &[u64], proven: &[Vec<bool>]) {
        if at < keys.len() {
            for next in at..keys.len() {
                keys.swap(at, next);
                check_insertion_orders(keys, at + 1, selected, proven);
                keys.swap(at, next);
            }
            return;
        }
        let mut table = Table::default();
        for &key in keys.iter() { table.insert(key); }
        table.retain(|key| selected.contains(key));
        let rank: BTreeMap<_, _> = table.iter().copied().enumerate().map(|(i, k)| (k, i)).collect();
        for (i, &left) in selected.iter().enumerate() {
            for (j, &right) in selected.iter().enumerate() {
                assert!(!proven[i][j] || rank[&left] < rank[&right]);
            }
        }
    }

    #[test]
    fn rebuild_bounds_hold_for_every_insertion_order_and_after_deletion() {
        // 0 and 8 compete for the same bucket, and the two keys with home
        // bucket 7 can wrap. Bucket 4 is isolated even though these pairs vary.
        let mut keys = [0, 8, 4, 7, 15, 3];
        let selected = [0, 8, 4, 7];
        let proven = rebuilt_precedence(&keys, &selected).unwrap();
        assert!(proven[0][2] && proven[1][2]);
        assert!(!proven[0][1] && !proven[1][0]);
        check_insertion_orders(&mut keys, 0, &selected, &proven);
        assert!(rebuilt_precedence(&keys, &[0, 9]).is_none());
    }

    #[test]
    fn rebuilt_bounds_survive_known_insertions_without_growth() {
        let keys = [0, 8, 3, 5, 7];
        let mut rebuilt = RebuiltKeys { keys: keys.to_vec(), opaque_edges: vec![] };
        assert!(rebuilt.keep_insertion(Some(TableChange::Insert(Some(12))), keys.len()));
        let selected = [0, 8, 12, 5];
        let ranks = rebuilt.precedence(&selected).unwrap();
        assert!(ranks[0][2] && ranks[1][2]);
        let mut history = [0, 8, 3, 5, 7, 12];
        check_insertion_orders(&mut history, 0, &selected, &ranks);
        for delete in [3, 7] {
            let mut table = Table::default();
            table.extend(keys);
            table.remove(&delete);
            table.insert(12);
            let actual = table.iter().copied().collect::<Vec<_>>();
            let index = |key| actual.iter().position(|&k| k == key).unwrap();
            assert!(index(0) < index(12) && index(8) < index(12));
        }

        assert!(!rebuilt.keep_insertion(Some(TableChange::Insert(Some(3))), 5));
        assert!(!rebuilt.keep_insertion(Some(TableChange::Insert(Some(LOAN_BASE))), 5));
        assert!(rebuilt.keep_insertion(Some(TableChange::Insert(Some(6))), 5));
        assert!(!rebuilt.keep_insertion(Some(TableChange::Insert(Some(10))), 6));
    }

    #[test]
    fn rebuilt_bounds_survive_growth_without_deletions() {
        let keys = [0, 3, 5];
        let mut rebuilt = RebuiltKeys { keys: keys.to_vec(), opaque_edges: vec![] };
        assert!(rebuilt.keep_insertion(Some(TableChange::Insert(Some(7))), keys.len()));
        let selected = [3, 5, 7];
        let ranks = rebuilt.precedence(&selected).unwrap();
        let mut all_keys = [0, 3, 5, 7];
        check_insertion_orders(&mut all_keys, 0, &selected, &ranks);
    }

    fn shared_loan() -> Edge {
        Edge::Borrow {
            location: Location { block: u::START_BLOCK_ID, statement_index: 0 },
            borrowed: Place::Local(LocalId::from(1)),
            borrowed_at: None,
            assigned: LifetimeProjection {
                operand_region: None,
                reference: LocalId::from(2), base: ProjectionBase::Local,
                region: RegionId::from(0), base_label: None, label: None,
            },
            borrow_kind: BorrowKind::Shared,
        }
    }

    #[test]
    fn rebuilt_table_with_a_loan_preserves_only_unanimous_leaf_order() {
        let fresh = RebuiltKeys { keys: vec![0, 8, 4, 6, LOAN_BASE], opaque_edges: vec![shared_loan()] };
        let selected = [0, 4, LOAN_BASE];
        let ranks = fresh.precedence(&selected).unwrap();
        assert!(ranks[0][1]);
        assert!(!ranks[0][2] && !ranks[2][0] && !ranks[1][2] && !ranks[2][1]);
        for home in 0..8 {
            let actual = 0x1280 + home;
            let mut keys = [0, 8, 4, 6, actual];
            check_insertion_orders(&mut keys, 0, &[0, 4, actual], &ranks);
        }
        assert!(fresh.precedence(&[0, LOAN_BASE]).is_none());
    }

    #[test]
    fn rekeyed_loan_covers_independent_old_and_new_homes_across_growth() {
        let mut before = Table::default();
        for key in [0, 16, 5, 6, 9, 13, 15, 31] { before.insert(key); }
        let loan = shared_loan();
        let mut history = LoanHistory::start(&loan, &[before.clone()]).unwrap();
        assert!(history.update(&TableChange::Insert(Some(LOAN_BASE))));
        let mut relabelled = loan.clone();
        let Edge::Borrow { assigned, .. } = &mut relabelled else { unreachable!() };
        assigned.label = Some(ProjectionLabel::Future);
        let replacements: BTreeMap<_, _> = before.iter().map(|&k| (k, k + 32))
            .chain([(LOAN_BASE, LOAN_BASE)]).collect();
        assert!(history.rekey(&relabelled, &TableChange::Rebuild(replacements)));
        assert_eq!(history.edge, relabelled);
        for key in 70..78 { assert!(history.update(&TableChange::Insert(Some(key)))); }
        for old_home in 0..HOMES {
            let old_hash = LOAN_BASE + old_home as u64;
            let mut old = before.clone();
            old.insert(old_hash);
            for new_home in 0..HOMES {
                let hash = LOAN_BASE + new_home as u64;
                let mut expected = Table::default();
                for &k in &old { expected.insert(if k == old_hash { hash } else { k + 32 }); }
                for k in 70..78 { expected.insert(k); }
                assert!(history.layouts.iter().any(|candidate|
                    candidate.hash == hash && same_layout(&candidate.table, &expected)));
            }
        }
        assert!(!history.rekey(&loan, &TableChange::Delete(LOAN_BASE)));
    }

    #[test]
    fn larger_rebuild_orders_only_separated_keys() {
        let keys = [0, 16, 2, 18, 4, 6, 7, 8, 10, 12, 14, 30];
        let selected = [0, 16, 6, 12];
        let proven = rebuilt_precedence(&keys, &selected).unwrap();
        assert!(!proven[0][1] && !proven[1][0]);
        assert!(proven[0][2] && proven[1][2] && proven[2][3]);
        for offset in 0..keys.len() {
            let mut order = keys;
            order.rotate_left(offset);
            for _ in 0..2 {
                order.reverse();
                let mut table = Table::default();
                for key in order { table.insert(key); }
                let surviving: Vec<_> = table.iter().filter(|k| selected.contains(k)).copied().collect();
                assert_eq!(&surviving[2..], &[6, 12]);
            }
        }
        let long_run: Vec<u64> = (0..10).map(|i| i * 16).collect();
        assert!(rebuilt_precedence(&long_run, &[0, 16]).is_none());
    }

    #[test]
    fn two_unknown_homes_preserve_only_separated_known_leaves() {
        let opaque = [LOAN_BASE, LOAN_BASE + 1];
        let keys = [0, 4, 7, opaque[0], opaque[1]];
        let chosen = [0, 4, opaque[1]];
        let ranks = opaque_precedence(&keys, &chosen).unwrap();
        assert!(ranks[0][1] && !ranks[1][0]);
        assert!(ranks[2].iter().all(|&r| !r) && ranks.iter().all(|row| !row[2]));
        for a in 0..8 {
            for b in 0..8 {
                let mut actual = [0, 4, 7, 128 + a, 256 + b];
                check_insertion_orders(&mut actual, 0, &[0, 4, 256 + b], &ranks);
            }
        }
        // Rebuilding three consecutive homes near the end permits wraparound.
        assert!(opaque_precedence(&[0, 7, 15, opaque[0], opaque[1]], &[0, 7]).is_none());
    }

    #[test]
    fn second_probe_group_preserves_order_until_a_group_can_be_skipped() {
        // Ten colliding homes span two probe groups, with a separated leaf.
        let dense: Vec<_> = (0..10).map(|i| i * 32).chain([17, 19, 21, 23, 25]).collect();
        assert!(rebuilt_precedence(&dense, &[0, 17]).unwrap()[0][1]);
        let mut keys = dense.clone();
        keys.extend([LOAN_BASE, LOAN_BASE + 1]);
        let ranks = opaque_precedence(&keys, &[0, 17, LOAN_BASE]).unwrap();
        assert_eq!(ranks[0], [false, true, false]);
        // Cover every pair of opaque homes and change the insertion order,
        // including placing both unknowns in the dense cluster.
        for a in 0..32 {
            for b in 0..32 {
                let mut actual = dense.clone();
                actual.extend([1024 + a, 2048 + b]);
                let offset = (a + b) as usize % actual.len();
                actual.rotate_left(offset);
                if a % 2 == 0 { actual.reverse(); }
                let mut table = Table::default();
                for key in actual { table.insert(key); }
                table.retain(|key| *key == 0 || *key == 17);
                assert_eq!(table.iter().copied().collect::<Vec<_>>(), [0, 17]);
            }
        }
        let blocked: Vec<_> = (0..16).map(|i| i * 32).chain([LOAN_BASE, LOAN_BASE + 1]).collect();
        assert!(opaque_precedence(&blocked, &[0, 32]).is_none());
    }

    #[test]
    fn opaque_loan_can_change_the_order_of_two_known_leaves() {
        let mut orders = BTreeSet::new();
        for home in 0..HOMES as u64 {
            let mut table: Table = [3, 4, 5, 6].into_iter().collect();
            let loan = Some(LOAN_BASE + home);
            for key in [LOAN_BASE, 7, 15] {
                TableChange::Insert(Some(key)).apply(&mut table, loan);
            }
            orders.insert(
                table
                    .iter()
                    .copied()
                    .filter(|k| matches!(k, 7 | 15))
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(orders, BTreeSet::from([vec![7, 15], vec![15, 7]]));
    }

    #[test]
    fn low_five_bits_preserve_traversal_across_removal_and_relabelling() {
        for home in 0..HOMES as u64 {
            let placeholder = LOAN_BASE + home;
            for high in [0x0100, 0x7100_0000_0000_0000, 0xc000_0000_0000_0020] {
                let actual = high + home;
                let mut concrete: Table = [1, 3, 9, 11].into_iter().collect();
                let mut symbolic = concrete.clone();
                for key in [actual, 17, 25] {
                    concrete.insert(key);
                }
                for key in [LOAN_BASE, 17, 25] {
                    TableChange::Insert(Some(key)).apply(&mut symbolic, Some(placeholder));
                }
                concrete.remove(&3);
                TableChange::Delete(3).apply(&mut symbolic, Some(placeholder));
                let old = [1, 9, 11, LOAN_BASE, 17, 25];
                let new = [33, 9, 11, LOAN_BASE, 17, 25];
                let mut fresh = Table::default();
                for &key in &concrete {
                    fresh.insert(if key == 1 { 33 } else { key });
                }
                TableChange::between(&old, &new, Mutation::Relabel)
                    .unwrap()
                    .apply(&mut symbolic, Some(placeholder));
                assert!(
                    fresh
                        .iter()
                        .map(|&k| if k == actual { LOAN_BASE } else { k })
                        .eq(symbolic
                            .iter()
                            .map(|&k| if k == placeholder { LOAN_BASE } else { k }))
                );
            }
        }
    }

    #[test]
    fn small_rebuilds_preserve_both_orders_of_colliding_keys() {
        let orders: BTreeSet<Vec<_>> = small_rebuilds(&[0, 8])
            .iter()
            .map(|table| table.iter().copied().collect())
            .collect();
        assert_eq!(orders, BTreeSet::from([vec![0, 8], vec![8, 0]]));
    }

    #[test]
    fn incomplete_enumeration_returns_no_layouts() {
        // Five keys with the same home bucket permit 5! distinct traversals.
        assert!(small_rebuilds(&[0, 8, 16, 24, 32]).is_empty());
        assert!(small_rebuilds(&[0, 1, 2, 3, 4, 5, 6, 7]).is_empty());
    }
}
