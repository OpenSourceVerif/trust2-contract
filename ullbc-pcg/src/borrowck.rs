//! Validated ULLBC-level query interface. Compiler identities can order independently derived call-edge insertions.
mod read_expansion;
mod capture;
pub(crate) use capture::CaptureUses;
pub(crate) use read_expansion::ReadExpansionLabels;

use crate::{
    Place,
    input::{Operation, Program, Rhs},
    *,
};
use charon_lib::{ast::*, ullbc_ast as u};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct BorrowContext<'a> {
    body: &'a u::ExprBody,
    mir_locals: &'a [Option<usize>],
    field_moves: BTreeMap<(usize, usize), Vec<&'a BorrowckFieldMove>>,
    closure_entry_fields: BTreeMap<(LocalId, RegionId), LocalId>,
    points: BTreeMap<Location, &'a BorrowckPoint>,
    erased_places: BTreeMap<(usize, usize), Option<Place>>,
    pub unindexed_shared_reborrows: Vec<Location>,
    loans: BTreeMap<Location, &'a BorrowckLoan>,
    /// Indexed by rustc loan ID, retaining the entire translated projection.
    borrowed_places: Vec<Place>,
    mir_nll_live_locals: BTreeMap<(usize, usize), BTreeSet<LocalId>>,
    mir_allocated_local_order: BTreeMap<(usize, usize), &'a [(usize, bool)]>,
    /// Synthetic exit storage deaths whose local is still allocated in MIR.
    exit_storage_deaths: BTreeMap<Location, LocalId>,
    projections: BTreeMap<(LocalId, RegionId), usize>,
    static_projections: BTreeSet<(LocalId, RegionId)>,
    outlives: BTreeSet<(usize, usize)>,
    pub(crate) auxiliary_static_anchor: bool,
    polonius: Option<PoloniusContext<'a>>,
}

struct PoloniusContext<'a> {
    states: &'a [PoloniusState],
    locations: BTreeMap<(usize, usize), PoloniusPoint>,
    outlives: BTreeSet<(usize, usize)>,
    loan_regions: Vec<usize>,
}

impl<'a> PoloniusContext<'a> {
    fn new(facts: &'a BodyBorrowckInfo) -> Result<Self, AnalysisError> {
        let data = facts.polonius.as_ref().ok_or_else(|| {
            invalid("PCG_POLONIUS requires DatafrogOpt borrow facts; re-extract with --export-polonius")
        })?;
        if data.algorithm != "DatafrogOpt" {
            return Err(invalid("unknown Polonius algorithm"));
        }

        let outlives: BTreeSet<_> = data.outlives.iter().map(|p| (p.longer, p.shorter)).collect();
        let known_regions: BTreeSet<_> = outlives
            .iter()
            .filter_map(|&(a, b)| (a == b).then_some(a))
            .collect();
        if outlives.len() != data.outlives.len()
            || outlives
                .iter()
                .any(|(a, b)| !known_regions.contains(a) || !known_regions.contains(b))
            || facts.outlives.iter().any(|p| !outlives.contains(&(p.longer, p.shorter)))
        {
            return Err(invalid("invalid Polonius outlives relation"));
        }
        let loan_regions: Vec<_> = facts.loans.iter().map(|l| l.region).collect();
        let mut locations = BTreeMap::new();
        for loc in &data.locations {
            let phases = PoloniusPoint { start: loc.start, mid: loc.mid };
            if loc.start >= data.states.len()
                || loc.mid >= data.states.len()
                || locations.insert(loc.mir_origin, phases).is_some()
            {
                return Err(invalid("invalid/duplicate Polonius MIR point"));
            }
        }
        for state in &data.states {
            if state.origin_live.iter().any(|origin| !known_regions.contains(origin))
                || state.loans_live.iter().any(|&loan| loan >= loan_regions.len())
                || state.origin_contains_loan.iter().any(|(origin, loan)| {
                    !known_regions.contains(origin) || *loan >= loan_regions.len()
                })
            {
                return Err(invalid("Polonius state names an unknown loan or origin"));
            }
        }
        for point in &facts.points {
            let p = point.polonius.as_ref().ok_or_else(|| invalid("missing Polonius ULLBC point"))?;
            if p.start >= data.states.len()
                || p.mid >= data.states.len()
                || point.erased_local_reads.iter().any(|read| !locations.contains_key(&read.mir_origin))
            {
                return Err(invalid("invalid Polonius point mapping").at(point.location.into()));
            }
            if !point.synthetic {
                let origin = point.mir_origin.and_then(|origin| locations.get(&origin));
                if !origin.is_some_and(|origin| origin.start == p.start && origin.mid == p.mid) {
                    return Err(invalid("Polonius state differs from its MIR point").at(point.location.into()));
                }
            }
        }
        Ok(Self {
            states: &data.states,
            locations,
            outlives,
            loan_regions,
        })
    }

    fn is_live(&self, state: &PoloniusState, region: usize) -> bool {
        !state.loans_live.is_empty()
            && (state.origin_live.contains(&region)
                || state.loans_live.iter().any(|&loan| {
                    self.outlives.contains(&(region, self.loan_regions[loan]))
                }))
    }
}

fn invalid(message: impl Into<String>) -> AnalysisError {
    AnalysisError::new(ErrorKind::InvalidInput, message)
}
impl From<BorrowckLocation> for Location {
    fn from(value: BorrowckLocation) -> Self {
        Self {
            block: value.block,
            statement_index: value.statement_index,
        }
    }
}
impl<'a> BorrowContext<'a> {
    pub fn new(
        body: &'a u::ExprBody,
        facts: &'a BodyBorrowckInfo,
        program: &Program,
        settings: SolverSettings,
    ) -> Result<Self, AnalysisError> {
        if facts.body_fingerprint != borrowck_body_fingerprint(body) {
            return Err(invalid(
                "borrowck facts do not match this ULLBC body; re-extract with --export-borrowck",
            ));
        }
        let polonius = settings.polonius.then(|| PoloniusContext::new(facts)).transpose()?;
        if !facts.mir_checkpoint_loop_heads.windows(2).all(|blocks| blocks[0].0 < blocks[1].0)
            || facts.mir_checkpoint_loop_heads.iter().any(|(_, heads)| !heads.windows(2).all(|ids| ids[0] < ids[1]))
        {
            return Err(invalid("invalid MIR checkpoint loop membership"));
        }
        let mut checkpoint_edges = BTreeSet::new();
        for edge in &facts.edge_checkpoints {
            if !body.body.get(edge.from).is_some_and(|block| {
                matches!(block.terminator.kind, u::TerminatorKind::Switch { .. }) && block.targets().contains(&edge.to)
            })
                || edge.from == edge.to
                || !checkpoint_edges.insert((edge.from, edge.to)) || edge.points.is_empty()
            {
                return Err(invalid("invalid borrowck checkpoint edge"));
            }
            let mut previous: Option<&BorrowckCheckpoint> = None;
            let mut origins = BTreeSet::new();
            for point in &edge.points {
                let (block, index) = point.mir_origin;
                let ordered = if let Some(prev) = previous && !prev.terminator {
                    block == prev.mir_origin.0 && index.checked_sub(1) == Some(prev.mir_origin.1)
                } else {
                    index == 0
                };
                if !ordered || !origins.insert(point.mir_origin)
                    || point.before.iter().any(|&loan| loan >= facts.loans.len())
                    || point.before.iter().collect::<BTreeSet<_>>().len() != point.before.len()
                    || polonius.as_ref().is_some_and(|ctx| {
                        !ctx.locations.get(&point.mir_origin).is_some_and(|location| {
                            ctx.states[location.start].borrows_scope == point.before
                                && ctx.states[location.mid].borrows_scope == point.before
                        })
                    })
                {
                    return Err(invalid("invalid borrowck edge checkpoint sequence"));
                }
                previous = Some(point);
            }
            if !previous.unwrap().terminator {
                return Err(invalid("borrowck checkpoints omit the erased terminator"));
            }
        }
        let mut points = BTreeMap::new();
        let mut erased_places = BTreeMap::new();
        for point in &facts.points {
            let location = Location::from(point.location);
            if points.insert(location, point).is_some() {
                return Err(invalid("duplicate borrowck point").at(location));
            }
            let block = body
                .body
                .get(location.block)
                .ok_or_else(|| invalid("borrowck point names missing block"))?;
            if location.statement_index > block.statements.len() {
                return Err(invalid("borrowck point outside block").at(location));
            }
            if point
                .erased_reads_before
                .iter()
                .any(|v| !program.references.contains(v))
            {
                return Err(
                    invalid("erased reference read names a non-reference local").at(location)
                );
            }
            for read in &point.erased_local_reads {
                if read.is_place_mention && !read.projections.is_empty() {
                    return Err(invalid("projected place mention must have a ULLBC statement").at(location));
                }
                if let Some(local) = read.local {
                    if body.locals.locals.get(local).is_none()
                        || facts.mir_locals.get(local.index()) != Some(&Some(read.mir_local))
                    {
                        return Err(
                            invalid("erased read has a mismatched local identity").at(location)
                        );
                    }
                    if program.references.contains(&local)
                        && !point.erased_reads_before.contains(&local)
                    {
                        return Err(invalid(
                            "erased reference read is missing from boundary liveness",
                        )
                        .at(location));
                    }
                } else if facts.mir_locals.contains(&Some(read.mir_local)) {
                    return Err(invalid("erased unit read still has a ULLBC local").at(location));
                }
                let place = match (read.local, read.projections.as_slice()) {
                    (local, []) => local.map(Place::Local),
                    (Some(local), [ErasedPlaceProjection::Deref]) if program.references.contains(&local) =>
                        Some(Place::Deref(local)),
                    (Some(local), [ErasedPlaceProjection::Deref]) => {
                        let layout = &program.locals[local.index()];
                        Some(layout.children(Place::Local(local))
                            .find(|&child| layout.field(child).unwrap().projection == LayoutProjection::BoxDeref(()))
                            .ok_or_else(|| invalid("erased dereference read has no validated owned pointee").at(location))?)
                    }
                    (Some(local), path @ [ErasedPlaceProjection::Deref, ErasedPlaceProjection::Deref, ..])
                        if path.iter().all(|projection| *projection == ErasedPlaceProjection::Deref) =>
                    {
                        let place = Place::DerefPath { local, depth: path.len() };
                        if !program.deref_types.contains_key(&place) {
                            return Err(invalid("erased nested read has no validated reference path").at(location));
                        }
                        Some(place)
                    }
                    (Some(local), [ErasedPlaceProjection::AdtField { type_id, variant: None, field }]
                        | [ErasedPlaceProjection::Deref, ErasedPlaceProjection::AdtField { type_id, variant: None, field }]) => {
                        let root = &body.locals.locals[local].ty;
                        let (base, ty) = if read.projections.len() == 1 {
                            (Place::Local(local), root)
                        } else {
                            let TyKind::Ref(_, pointee, _) = root.kind()
                            else { return Err(invalid("erased field read has a non-reference root").at(location)); };
                            (Place::Deref(local), pointee)
                        };
                        if !ty.as_adt().is_some_and(|adt| adt.id == TypeId::Adt(*type_id)) {
                            return Err(invalid("erased field read has a mismatched ADT identity").at(location));
                        }
                        Some(program.locals[local.index()].children(base)
                            .find(|&child| {
                                program.locals[local.index()].field(child).unwrap().projection
                                    == LayoutProjection::Field(*field)
                            })
                            .ok_or_else(|| input::unsupported("erased field read has no validated field layout").at(location))?)
                    }
                    _ => return Err(input::unsupported("unsupported projection path on erased FakeRead").at(location)),
                };
                if erased_places.insert(read.mir_origin, place).is_some_and(|old| old != place) {
                    return Err(invalid("conflicting projected erased read identities").at(location));
                }
            }
            for set in [&point.before, &point.after]
                .into_iter()
                .chain(point.erased_local_reads.iter().map(|r| &r.before))
            {
                if set.iter().any(|id| *id >= facts.loans.len())
                    || set.iter().collect::<BTreeSet<_>>().len() != set.len()
                {
                    return Err(invalid("unknown/duplicate loan in borrowck point").at(location));
                }
            }
        }
        let expected_points: usize = body.body.iter().map(|b| b.statements.len() + 1).sum();
        if points.len() != expected_points {
            return Err(invalid("incomplete borrowck point coverage"));
        }
        let mut loans = BTreeMap::new();
        let mut borrowed_places = Vec::new();
        for (index, loan) in facts.loans.iter().enumerate() {
            let reserve = Location::from(loan.reserve);
            if loan.id != index || loans.insert(reserve, loan).is_some() {
                return Err(invalid("invalid loan identities/reservation anchors"));
            }
            let Some(op) = program
                .blocks
                .get(&reserve.block)
                .and_then(|b| b.operations.get(reserve.statement_index))
            else {
                return Err(invalid("loan reservation outside analyzed CFG"));
            };
            match op {
                Operation::Assign(Place::Local(target), Rhs::Borrow(kind, owner))
                    if *target == loan.assigned && owner.local() == loan.borrowed
                        && (*kind != crate::BorrowKind::Shared) == loan.is_mutable => borrowed_places.push(*owner),
                Operation::Assign(Place::Local(target), Rhs::FakeBorrow(owner))
                    if *target == loan.assigned && owner.local() == loan.borrowed
                        && !loan.is_mutable => borrowed_places.push(*owner),
                _ => return Err(invalid("loan does not match ULLBC borrow assignment").at(reserve)),
            }
        }
        for point in &facts.points {
            for &loan in &point.activates {
                let loan = facts
                    .loans
                    .get(loan)
                    .ok_or_else(|| invalid("unknown two-phase activation loan"))?;
                let reserve = Location::from(loan.reserve);
                if point.synthetic
                    || !matches!(
                        program.blocks[&reserve.block].operations[reserve.statement_index],
                        Operation::Assign(_, Rhs::Borrow(crate::BorrowKind::TwoPhaseMutable, _))
                    )
                {
                    return Err(invalid("activation does not name a two-phase reservation")
                        .at(point.location.into()));
                }
            }
        }
        let mut unindexed_shared_reborrows = vec![];
        for (&block, data) in &program.blocks {
            for (statement_index, op) in data.operations.iter().enumerate() {
                let location = Location {
                    block,
                    statement_index,
                };
                if matches!(op, Operation::Assign(_, Rhs::Borrow(..) | Rhs::FakeBorrow(_)))
                    && !loans.contains_key(&location)
                {
                    // rustc can omit reborrows through &T or a raw pointer
                    // from the BorrowSet. Both still create a PCG borrow edge.
                    if let Operation::Assign(_, Rhs::Borrow(_, target)) = op {
                        let prefix = program.locals[target.local().index()].field_prefixes(*target).last().unwrap();
                        let raw_local = matches!(prefix, crate::Place::Deref(id)
                            if matches!(body.locals.locals[id].ty.kind(), TyKind::RawPtr(..)));
                        if raw_local || program.raw_deref_fields.contains_key(&prefix) {
                            continue;
                        }
                    }
                    let through_shared = |p: crate::Place| {
                        let layout = &program.locals[p.local().index()];
                        if let Some(ty) = layout.field_prefixes(p).find_map(|prefix| program.deref_types.get(&prefix)) {
                            return ty.through_shared;
                        }
                        let prefix = layout.field_prefixes(p).last().unwrap();
                        let local_ty = &body.locals.locals[p.local()].ty;
                        if let crate::Place::DerefField { local, projection } = prefix {
                            let field = &layout.fields[projection];
                            return field.parent == crate::Place::Local(local)
                                && matches!(field.projection, LayoutProjection::Field(index)
                                    if local_ty.as_tuple().and_then(|t| t.get(index.index()))
                                        .is_some_and(|ty| matches!(ty.kind(), TyKind::Ref(_, _, RefKind::Shared))));
                        }
                        layout.is_borrowed(p)
                            && matches!(local_ty.kind(), TyKind::Ref(_, _, RefKind::Shared))
                    };
                    if matches!(op, Operation::Assign(_, Rhs::Borrow(crate::BorrowKind::Shared, p)) if through_shared(*p))
                    {
                        unindexed_shared_reborrows.push(location);
                    } else {
                        return Err(invalid("ULLBC borrow has no compiler loan").at(location));
                    }
                }
            }
        }
        let regions: BTreeMap<_, _> = facts
            .reference_regions
            .iter()
            .map(|r| (r.local, r.region))
            .collect();
        if regions.len() != facts.reference_regions.len()
            || regions.keys().copied().collect::<BTreeSet<_>>() != program.references
        {
            return Err(invalid(
                "reference-region bindings do not cover the ULLBC reference locals",
            ));
        }
        let mut known: BTreeSet<_> = regions
            .values()
            .copied()
            .chain(facts.nested_type_regions.iter().map(|r| r.region))
            .chain(facts.loans.iter().map(|l| l.region))
            .chain(facts.promoted_constants.iter().flat_map(|constant| constant.regions.iter().copied()))
            .chain(facts.static_constants.iter().flat_map(|constant| constant.regions.iter().copied()))
            .chain(facts.string_operands.iter().map(|(_, _, region)| *region))
            .collect();
        let outlives: BTreeSet<_> = facts
            .outlives
            .iter()
            .map(|p| (p.longer, p.shorter))
            .collect();
        // Older Charon captures predate outlives relations for projected
        // operands. Their declaration region bindings remain usable.
        known.extend(facts.mir_capture_uses.iter().flat_map(|site| site.operand_regions.iter().copied())
            .filter(|r| outlives.contains(&(*r, *r))));
        let static_vid = NLL_STATIC_REGION_VID;
        let auxiliary_static_anchor = !known.contains(&static_vid)
            && outlives.contains(&(static_vid, static_vid))
            && known.iter().any(|&r| outlives.contains(&(r, static_vid)) && outlives.contains(&(static_vid, r)));
        let supported_vid = |vid| known.contains(vid) || auxiliary_static_anchor && *vid == static_vid;
        if outlives.len() != facts.outlives.len()
            || outlives
                .iter()
                .any(|(a, b)| !supported_vid(a) || !supported_vid(b))
            || known.iter().any(|r| !outlives.contains(&(*r, *r)))
        {
            return Err(invalid("invalid/incomplete outlives relation"));
        }
        let mut projections = BTreeMap::new();
        for (&id, &vid) in &regions {
            if let TyKind::Ref(Region::Body(r), _, _) = body.locals.locals[id].ty.kind() {
                projections.insert((id, *r), vid);
            }
        }
        for local in &program.locals {
            for r in &local.type_regions {
                if projections
                    .insert((local.id, r.body_region), r.compiler_region)
                    .is_some_and(|old| old != r.compiler_region)
                {
                    return Err(input::unsupported(
                        "distinct compiler projections unified in one ULLBC local type",
                    ));
                }
            }
        }
        let static_projections = program.locals.iter().flat_map(|local| {
            local.fields.iter().filter_map(|field| field.static_region.map(|region| (local.id, region)))
        }).collect();
        let mut mir_nll_live_locals = BTreeMap::new();
        if !facts.mir_nll_live_locals.is_empty() && facts.mir_locals.len() != body.locals.locals.len() {
            return Err(invalid("MIR liveness requires the ULLBC local origin map"));
        }
        for (origin, locals) in &facts.mir_nll_live_locals {
            if locals.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(invalid("duplicate or unordered MIR liveness locals"));
            }
            let live = facts.mir_locals.iter().enumerate().filter_map(|(id, mir)| {
                mir.filter(|local| locals.binary_search(local).is_ok()).map(|_| LocalId::from(id))
            }).collect();
            if mir_nll_live_locals.insert(*origin, live).is_some() {
                return Err(invalid("duplicate MIR liveness origin"));
            }
        }
        let mut mir_allocated_local_order = BTreeMap::new();
        for (origin, order) in &facts.mir_allocated_local_order {
            let unique = order.iter().map(|&(local, _)| local).collect::<BTreeSet<_>>();
            if unique.len() != order.len() || !unique.contains(&0)
                || mir_allocated_local_order.insert(*origin, order.as_slice()).is_some()
            {
                return Err(invalid("invalid MIR allocated local order"));
            }
        }
        let mut field_moves = BTreeMap::<_, Vec<_>>::new();
        for moved in &facts.mir_field_moves {
            if moved.field_path.is_empty() || moved.operand_regions.is_empty()
                || moved.nll_loans.iter().any(|&id| id >= facts.loans.len())
            {
                return Err(invalid("invalid MIR field move in borrowck information"));
            }
            field_moves.entry(moved.mir_origin).or_default().push(moved);
        }
        let mut exit_storage_deaths = BTreeMap::new();
        for (block, data) in body.body.iter_enumerated() {
            if !matches!(data.terminator.kind, u::TerminatorKind::Return | u::TerminatorKind::Abort(_) | u::TerminatorKind::UnwindResume) {
                continue;
            }
            let exit = Location { block, statement_index: data.statements.len() };
            let Some(exit_point) = points.get(&exit) else { continue };
            let Some(allocated) = exit_point.mir_origin.and_then(|origin| mir_allocated_local_order.get(&origin)) else {
                continue;
            };
            if !exit_point.erased_local_reads.is_empty() || !exit_point.erased_reads_before.is_empty() {
                continue;
            }
            for (statement_index, stmt) in data.statements.iter().enumerate().rev() {
                let at = Location { block, statement_index };
                let Some(point) = points.get(&at) else { break };
                if !point.synthetic || point.mir_origin.is_some()
                    || !point.erased_local_reads.is_empty() || !point.erased_reads_before.is_empty()
                {
                    break;
                }
                match stmt.kind {
                    u::StatementKind::StorageDead(id) => {
                        if let Some(mir_id) = facts.mir_locals.get(id.index()).copied().flatten()
                            && facts.mir_locals.iter().filter(|&&other| other == Some(mir_id)).count() == 1
                            && allocated.iter().any(|&(local, _)| local == mir_id)
                        {
                            exit_storage_deaths.insert(at, id);
                        }
                    }
                    u::StatementKind::Nop => {}
                    _ => break,
                }
            }
        }
        Ok(Self {
            exit_storage_deaths,
            body,
            mir_locals: &facts.mir_locals,
            field_moves,
            closure_entry_fields: Self::closure_entry_fields(body, program, facts, &points)
                .unwrap_or_default(),
            unindexed_shared_reborrows,
            points,
            erased_places,
            loans,
            borrowed_places,
            mir_nll_live_locals,
            mir_allocated_local_order,
            projections,
            static_projections,
            outlives,
            auxiliary_static_anchor,
            polonius,
        })
    }
    pub fn loans(&self, program: &Program) -> Vec<AnalysisLoan> {
        let mut result = Vec::new();
        for (&reserve, &loan) in &self.loans {
            let (kind, borrowed) = match program.blocks[&reserve.block].operations[reserve.statement_index] {
                Operation::Assign(_, Rhs::Borrow(kind, borrowed)) => (kind, borrowed),
                Operation::Assign(_, Rhs::FakeBorrow(borrowed)) => (crate::BorrowKind::FakeShallow, borrowed),
                _ => unreachable!("validated reservation"),
            };
            result.push(AnalysisLoan {
                id: loan.id,
                reserve,
                borrowed,
                assigned: loan.assigned,
                kind,
                region: loan.region,
            });
        }
        result.sort_by_key(|l| l.id);
        result
    }
    pub fn unique_mir_local(&self, local: LocalId) -> Option<u32> {
        let id = (*self.mir_locals.get(local.index())?)?;
        (self.mir_locals.iter().filter(|&&other| other == Some(id)).count() == 1)
            .then(|| u32::try_from(id).ok()).flatten()
    }

    /// Recover the compiler argument behind an initial projection on Charon's
    /// tupled Rust-call argument. Equal regions shared by multiple fields do
    /// not determine a unique compiler argument.
    fn closure_entry_fields(
        body: &u::ExprBody,
        program: &Program,
        facts: &BodyBorrowckInfo,
        points: &BTreeMap<Location, &BorrowckPoint>,
    ) -> Option<BTreeMap<(LocalId, RegionId), LocalId>> {
        let tuple = LocalId::new(2);
        let base = Place::Local(tuple);
        if body.locals.arg_count != 2
            || facts.mir_locals.get(..3)? != [Some(0), Some(1), None]
            || body.locals.locals.get(tuple)?.name.as_deref() != Some("tupled_args")
        {
            return None;
        }
        let arity = body.locals.locals.get(tuple)?.ty.as_tuple()?.len();
        let block = u::BlockId::ZERO;
        let entry = &program.blocks.get(&block)?.operations;
        let mut fields = BTreeMap::new();
        let mut seen = 0;
        for (statement_index, operation) in entry.iter().enumerate() {
            let point = points.get(&Location { block, statement_index })?;
            if !point.synthetic {
                break;
            }
            let Operation::Assign(Place::Local(destination), Rhs::Use(input::Operand::Move(place))) = operation else {
                continue;
            };
            if place.local() != tuple {
                continue;
            }
            let local = &program.locals[tuple.index()];
            let field = local.field(*place)?;
            if field.parent != base
                || field.projection != LayoutProjection::Field(FieldId::new(seen))
                || facts.mir_locals.get(destination.index())? != &Some(seen + 2)
            {
                return None;
            }
            let regions = field.region.into_iter().chain(field.type_regions.iter().copied())
                .collect::<BTreeSet<_>>();
            for region in regions {
                if fields.insert((tuple, region), *destination).is_some() {
                    return None;
                }
            }
            seen += 1;
        }
        (seen == arity).then_some(fields)
    }

    pub fn closure_entry_argument(&self, projection: LifetimeProjection) -> Option<LocalId> {
        self.closure_entry_fields.get(&(projection.reference, projection.region)).copied()
    }

    pub fn matched_allocated_locals(
        &self, origin: (usize, usize), owned: &[OwnedLocal],
    ) -> Option<Vec<(usize, Option<LocalId>)>> {
        let ordered = self.mir_allocated_local_order.get(&origin)?;
        let locals: BTreeMap<_, _> = self.mir_locals.iter().enumerate()
            .filter_map(|(id, &mir)| mir.map(|mir| (mir, LocalId::from(id)))).collect();
        if locals.len() != self.mir_locals.iter().flatten().count()
            || ordered.iter().any(|&(mir, trivial)| !trivial && !locals.contains_key(&mir))
        {
            return None;
        }
        let allocated: BTreeSet<_> = ordered.iter().filter_map(|&(mir, _)| locals.get(&mir).copied()).collect();
        if owned.iter().any(|local| local.allocated != allocated.contains(&local.local)) {
            return None;
        }
        Some(ordered.iter().map(|&(mir, _)| (mir, locals.get(&mir).copied())).collect())
    }

    pub fn order_whole_local_restorations(
        &self, origin: (usize, usize), owned: &[OwnedLocal], places: &mut [Place],
    ) -> Option<()> {
        let rank: BTreeMap<_, _> = self.matched_allocated_locals(origin, owned)?.into_iter().enumerate()
            .filter_map(|(rank, (_, local))| local.map(|local| (local, rank))).collect();
        if places.iter().any(|p| !matches!(p, Place::Local(id) if rank.contains_key(id))) {
            return None;
        }
        places.sort_by_key(|p| rank[&p.local()]);
        Some(())
    }

    pub fn unique_mir_origin(&self, location: Location) -> Option<(u32, usize)> {
        let origin = self.point(location).mir_origin?;
        (self.points.values().filter(|p| p.mir_origin == Some(origin)).count() == 1)
            .then(|| Some((u32::try_from(origin.0).ok()?, origin.1))).flatten()
    }

    /// MIR-PCG encodes a switch condition with successor indices in the
    /// original rustc terminator. A Charon boolean switch lists true first,
    /// while rustc lists the explicit zero case first and otherwise last.
    pub(crate) fn mir_branch_slots(&self, choice: &BranchChoices) -> Option<(u32, Vec<usize>)> {
        let block = self.body.body.get(choice.from)?;
        let end = Location { block: choice.from, statement_index: block.statements.len() };
        let (from, _) = self.unique_mir_origin(end)?;
        let u::TerminatorKind::Switch { targets, .. } = &block.terminator.kind else { return None };
        let ordered: Vec<_> = match targets {
            u::SwitchTargets::If(then_block, else_block) => vec![*else_block, *then_block],
            u::SwitchTargets::SwitchInt(_, values, otherwise) => {
                values.iter().map(|(_, target)| *target).chain([*otherwise]).collect()
            }
        };
        // A rewritten switch can have several arms pointing to the same
        // final block. Its block ID alone cannot identify the original slot.
        if ordered.len() != choice.successors || ordered.iter().collect::<BTreeSet<_>>().len() != ordered.len() {
            return None;
        }
        let slots: Vec<_> = ordered.iter().enumerate()
            .filter_map(|(i, target)| choice.chosen.contains(target).then_some(i)).collect();
        (slots.len() == choice.chosen.len()).then_some((from, slots))
    }

    pub fn erased_place(&self, origin: (usize, usize)) -> Option<Place> {
        self.erased_places[&origin]
    }

    pub fn point(&self, location: Location) -> &BorrowckPoint {
        self.points[&location]
    }

    /// The first inserted storage death can run the original terminal's pack.
    pub(crate) fn synthetic_exit_pack_origin(&self, at: Location) -> Option<(u32, usize)> {
        let point = self.point(at);
        let block = &self.body.body[at.block];
        let exit = Location { statement_index: block.statements.len(), ..at };
        if !self.exit_storage_deaths.contains_key(&at) {
            // An erased read can be attached to the first generated StorageDead.
            // Evaluate its own MIR phase first, then use the terminator's origin
            // for the separate pack immediately before the actual StorageDead.
            if !point.synthetic || point.mir_origin.is_some()
                || !block.statements.get(at.statement_index)?.kind.is_storage_dead()
                || !matches!(block.terminator.kind, u::TerminatorKind::Return | u::TerminatorKind::Abort(_) | u::TerminatorKind::UnwindResume)
            {
                return None;
            }
            let (mir_block, mir_index) = self.point(exit).mir_origin?;
            let read = point.erased_local_reads.last()?;
            if read.mir_origin.0 != mir_block || read.mir_origin.1.checked_add(1) != Some(mir_index) {
                return None;
            }
            if block.statements.iter().enumerate().skip(at.statement_index + 1).any(|(statement_index, stmt)| {
                let point = self.point(Location { statement_index, ..at });
                !point.synthetic || point.mir_origin.is_some()
                    || !point.erased_local_reads.is_empty() || !point.erased_reads_before.is_empty()
                    || !matches!(stmt.kind, u::StatementKind::StorageDead(_) | u::StatementKind::Nop)
            }) {
                return None;
            }
        }
        if let Some(statement_index) = at.statement_index.checked_sub(1) {
            let previous = self.point(Location { statement_index, ..at });
            if previous.synthetic || previous.mir_origin.is_none() {
                return None;
            }
        }
        let terminal = self.point(exit);
        if point.before != terminal.before || point.after != point.before
            || !point.activates.is_empty() || !terminal.activates.is_empty()
        {
            return None;
        }
        self.unique_mir_origin(exit)
    }

    /// Charon can insert several consecutive StorageDead operations at one
    /// MIR exit. The first one already visited the MIR packing boundary.
    /// Later storage-only points may obtain the dying slot for deallocation.
    /// A different, still-allocated MIR slot can wait for its own storage death.
    pub fn restore_at_later_exit_death(&self, at: Location, place: Place) -> bool {
        let Place::Local(local) = place else { return false };
        let Some(dying) = self.exit_storage_deaths.get(&at) else { return false };
        if *dying == local || at.statement_index == 0 { return false; }
        let previous = Location { statement_index: at.statement_index - 1, ..at };
        let prior = self.point(previous);
        prior.synthetic && prior.mir_origin.is_none()
            && matches!(self.body.body[at.block].statements[previous.statement_index].kind, u::StatementKind::StorageDead(_))
            && prior.after == self.point(at).before
            && self.exit_storage_deaths.range(at..).take_while(|(site, _)| site.block == at.block)
                .any(|(_, &slot)| slot == local)
    }

    /// A ULLBC exit StorageDead snapshots the slot before MIR performs its
    /// terminator. During that suffix, apply ordinary liveness to this value.
    /// A snapshot of an earlier assignment still denotes an old MIR value.
    pub fn projection_base_is_old(
        &self, projection: LifetimeProjection, at: Location, erased_origin: Option<(usize, usize)>,
    ) -> bool {
        match projection.base_label {
            None => false,
            Some(ValueSnapshot::Before(stamp)) if stamp.phase == EvalStmtPhase::PreMain
                && stamp.location.block == at.block
                && stamp.location.statement_index < at.statement_index
                && erased_origin.is_none()
                && self.exit_storage_deaths.get(&stamp.location) == Some(&projection.reference) => false,
            Some(_) => true,
        }
    }

    pub fn mir_live_before(&self, location: Location) -> Option<&BTreeSet<LocalId>> {
        self.mir_nll_live_locals.get(&self.point(location).mir_origin?)
    }

    pub fn checkpoint_liveness(
        &self, origin: (usize, usize), ullbc: &BTreeSet<LocalId>,
    ) -> Option<BTreeSet<LocalId>> {
        if self.polonius.is_some() {
            return None;
        }
        let mut live = self.mir_nll_live_locals.get(&origin)?.clone();
        live.extend(ullbc.iter().copied().filter(|id| self.mir_locals[id.index()].is_none()));
        Some(live)
    }
    pub fn has_live_loan_on_local(&self, local: LocalId, at: Location) -> bool {
        self.loans.values().any(|loan| loan.borrowed == local && self.point(at).before.contains(&loan.id))
    }

    pub fn directly_blocked(&self, place: Place, loans_before: &[usize]) -> bool {
        loans_before.iter().any(|&loan| self.borrowed_places[loan] == place)
    }

    pub fn has_live_loan_in_place_tree(&self, place: Place, layout: &LocalInfo, location: Location) -> bool {
        self.point(location).before.iter().any(|&loan| {
            let borrowed = self.borrowed_places[loan];
            layout.contains(place, borrowed) || layout.contains(borrowed, place)
        })
    }

    pub fn loan(&self, creation: Location) -> Option<&BorrowckLoan> {
        self.loans.get(&creation).copied()
    }
    fn polonius_state(
        &self,
        location: Location,
        erased_origin: Option<(usize, usize)>,
        mid: bool,
    ) -> Option<(&PoloniusContext<'_>, &PoloniusState)> {
        let context = self.polonius.as_ref()?;
        let point = erased_origin.map_or_else(
            || self.point(location).polonius.as_ref().expect("validated ULLBC point"),
            |origin| &context.locations[&origin],
        );
        let state = &context.states[if mid { point.mid } else { point.start }];
        Some((context, state))
    }

    pub fn projection_is_live(
        &self,
        projection: LifetimeProjection,
        location: Location,
        erased_origin: Option<(usize, usize)>,
        mid: bool,
    ) -> Option<bool> {
        if self.is_static_projection(projection) {
            return None;
        }
        let (context, state) = self.polonius_state(location, erased_origin, mid)?;
        let region = self.compiler_region(projection).expect("validated projection region");
        Some(context.is_live(state, region))
    }

    pub fn polonius_live_locals(&self, location: Location) -> Vec<LocalId> {
        let (context, state) = self.polonius_state(location, None, true).expect("Polonius mode");
        self.projections
            .iter()
            .filter_map(|(&(local, _), &region)| context.is_live(state, region).then_some(local))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn origin_contains_loan(
        &self,
        projection: LifetimeProjection,
        loan: usize,
        location: Location,
    ) -> Option<bool> {
        let (_, state) = self.polonius_state(location, None, false)?;
        if self.is_static_projection(projection) {
            return Some(false);
        }
        let region = self.compiler_region(projection).expect("validated projection region");
        Some(state.origin_contains_loan.contains(&(region, loan)))
    }

    /// A field operand's use-site region may differ from the lifetime used
    /// to name its projection. Lookup is in original MIR coordinates even
    /// after ULLBC block and local renumbering.
    pub fn loans_at_field_move(&self, at: Location, mut place: Place, layout: &LocalInfo) -> Option<&[usize]> {
        if self.polonius.is_some() { return None; }
        let origin = self.point(at).mir_origin?;
        let records = self.field_moves.get(&origin)?;
        let local = self.unique_mir_local(place.local())? as usize;
        let mut path = Vec::new();
        while let Some(field) = layout.field(place) {
            let LayoutProjection::Field(id) = field.projection else { return None };
            path.push(id.index());
            place = field.parent;
        }
        if path.is_empty() || place != Place::Local(layout.id) { return None; }
        path.reverse();
        let mut matches = records.iter().filter(|record| record.mir_local == local && record.field_path == path);
        let found = matches.next()?;
        matches.next().is_none().then_some(found.nll_loans.as_slice())
    }

    pub fn loan_blocks_projection(&self, loan: &BorrowckLoan, projection: LifetimeProjection, at: Location) -> bool {
        !self.is_static_projection(projection) && self.origin_contains_loan(projection, loan.id, at).unwrap_or_else(|| {
            self.outlives.contains(&(loan.region, self.compiler_region(projection).expect("validated projection region")))
        })
    }

    pub fn projection_has_live_loan(&self, projection: LifetimeProjection, at: Location) -> bool {
        self.loans.values().any(|loan| {
            self.point(at).before.contains(&loan.id) && self.loan_blocks_projection(loan, projection, at)
        })
    }

    pub(super) fn compiler_region(&self, projection: LifetimeProjection) -> Option<usize> {
        projection.operand_region.or_else(|| self.projections.get(&(projection.reference, projection.region)).copied())
    }

    fn is_static_projection(&self, projection: LifetimeProjection) -> bool {
        projection.operand_region.is_none() && self.static_projections.contains(&(projection.reference, projection.region))
    }

    pub fn constant_outlives(&self, from: ConstantProjection, to: LifetimeProjection) -> bool {
        self.compiler_outlives(from.compiler_region, to)
    }

    pub fn compiler_outlives(&self, region: usize, to: LifetimeProjection) -> bool {
        if self.is_static_projection(to) {
            return false;
        }
        let relation = self.polonius.as_ref().map_or(&self.outlives, |facts| &facts.outlives);
        relation.contains(&(region, self.compiler_region(to).expect("validated projection region")))
    }

    pub fn projection_outlives(&self, from: LifetimeProjection, to: LifetimeProjection) -> bool {
        // The pinned MIR checker treats a declared ReStatic separately from RegionVids.
        if self.is_static_projection(from) {
            return true;
        }
        if self.is_static_projection(to) {
            return false;
        }
        let relation = self.polonius.as_ref().map_or(&self.outlives, |facts| &facts.outlives);
        relation.contains(&(
            self.compiler_region(from).expect("validated projection region"),
            self.compiler_region(to).expect("validated projection region"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polonius_projection_liveness_requires_a_live_loan_and_checks_outlives() {
        let context = PoloniusContext {
            states: &[],
            locations: BTreeMap::new(),
            outlives: BTreeSet::from([(7, 3)]),
            loan_regions: vec![3, 4],
        };
        let mut state = PoloniusState {
            origin_live: vec![9],
            loans_live: Vec::new(),
            origin_contains_loan: Vec::new(),
            borrows_scope: vec![0],
        };
        assert!(!context.is_live(&state, 9), "rustc scope is separate from Polonius liveness");
        state.loans_live.push(0);
        assert!(context.is_live(&state, 9), "origin live at the point");
        assert!(context.is_live(&state, 7), "origin outlives the live loan");
        assert!(!context.is_live(&state, 6), "unrelated origin");
        state.loans_live[0] = 1;
        assert!(!context.is_live(&state, 7), "the outlived loan is no longer live");
    }
}
