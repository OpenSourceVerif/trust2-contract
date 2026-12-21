//! Capture facts on translated ULLBC; normal passes adapt them to final ULLBC.
use charon_lib::{ast::*, ullbc_ast as u};
use rustc_borrowck::consumers::{
    BodyWithBorrowckFacts, Borrows, ConsumerOptions, TwoPhaseActivation,
    get_bodies_with_borrowck_facts,
};
use rustc_data_structures::fx::FxHashMap;
use rustc_hir::def_id::LocalDefId;
use rustc_middle::{mir, ty};
use rustc_mir_dataflow::Analysis;
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn mir_string_region(raw: &mir::ConstOperand<'_>, translated: &ConstantExpr) -> Option<ty::RegionVid> {
    let mir::Const::Val(value, ty) = raw.const_ else { return None; };
    let ty::Ref(region, pointee, rustc_hir::Mutability::Not) = ty.kind() else { return None; };
    match (&translated.kind, value, pointee.kind()) {
        (ConstantExprKind::Literal(Literal::Str(_)), mir::ConstValue::Slice { .. }, ty::Str) => {}
        (ConstantExprKind::Literal(Literal::ByteStr(_)), mir::ConstValue::Scalar(_), ty::Array(elem, _))
            if matches!(elem.kind(), ty::Uint(ty::UintTy::U8)) => {}
        _ => return None,
    }
    match region.kind() {
        ty::ReVar(vid) => Some(vid),
        _ => None,
    }
}

/// Rustc's consumer reads promoted MIR for every body in the typeck root.
pub(crate) fn capture_promoted_facts<'tcx>(
    tcx: ty::TyCtxt<'tcx>,
    root: LocalDefId,
) -> Result<FxHashMap<LocalDefId, BodyWithBorrowckFacts<'tcx>>, LocalDefId> {
    for body in tcx
        .nested_bodies_within(root)
        .iter()
        .chain(std::iter::once(root))
    {
        let (mir, promoted) = tcx.mir_promoted(body);
        if mir.is_stolen() || promoted.is_stolen() {
            return Err(body);
        }
    }
    Ok(get_bodies_with_borrowck_facts(
        tcx,
        root,
        ConsumerOptions::PoloniusInputFacts,
    ))
}

/// Local functions (including const fn) have borrowck bodies. Global
/// initializers and promoted constants are not standalone function owners.
pub(crate) fn has_nll_body(tcx: ty::TyCtxt<'_>, local: rustc_hir::def_id::LocalDefId) -> bool {
    matches!(
        tcx.def_kind(local),
        rustc_hir::def::DefKind::Fn
            | rustc_hir::def::DefKind::AssocFn
            | rustc_hir::def::DefKind::Closure
    )
}

/// The loan table stores the root local. Its full place is the typed operand at the
/// reservation in the fingerprinted ULLBC body. Check every projection before
/// publishing that link, including the distinction between a field and a dereference.
fn same_place(
    place: mir::Place<'_>,
    mut translated: &Place,
    locals: &HashMap<usize, LocalId>,
) -> bool {
    let usize_matches = |operand: &Operand, expected: u64| {
        matches!(operand, Operand::Const(constant)
            if matches!(constant.kind, ConstantExprKind::Literal(Literal::Scalar(
                ScalarValue::Unsigned(UIntTy::Usize, value))) if value == u128::from(expected)))
    };
    let mut projections = place.projection.iter().rev();
    while let Some(elem) = projections.next() {
        let PlaceKind::Projection(base, projection) = &translated.kind else {
            return false;
        };
        match (elem, projection) {
            (mir::ProjectionElem::Deref, ProjectionElem::Deref) => {}
            (mir::ProjectionElem::Index(raw), ProjectionElem::Index { offset, from_end: false })
                if matches!(offset.as_ref(), Operand::Copy(place)
                    if matches!(place.kind, PlaceKind::Local(id)
                        if locals.get(&raw.index()) == Some(&id))) => {}
            (mir::ProjectionElem::ConstantIndex { offset, min_length, from_end },
                ProjectionElem::ConstantIndex {
                    offset: translated, min_length: length, from_end: end,
                }) if min_length == *length && from_end == *end
                    && usize_matches(translated, offset) => {}
            (mir::ProjectionElem::Subslice { from, to, from_end },
                ProjectionElem::Subslice { from: start, to: end, from_end: counted_from_end })
                if from_end == *counted_from_end && usize_matches(start, from)
                    && usize_matches(end, to) => {}
            (
                mir::ProjectionElem::Field(i, _),
                ProjectionElem::Field(FieldProjKind::Adt(_, None) | FieldProjKind::Tuple(_), j),
            ) if i.index() == j.index() => {}
            (
                mir::ProjectionElem::Field(i, _),
                ProjectionElem::Field(FieldProjKind::Adt(_, Some(variant)), j),
            ) if i.index() == j.index() => {
                // Charon folds the MIR downcast into the following field.
                // The same field number may occur in several variants.
                if !matches!(projections.next(), Some(mir::ProjectionElem::Downcast(_, v)) if v.index() == variant.index()) {
                    return false;
                }
            }
            _ => return false,
        }
        translated = base;
    }
    matches!(translated.kind, PlaceKind::Local(id) if locals.get(&place.local.index()) == Some(&id))
}

fn pointer_metadata<'tcx>(
    raw: &mir::StatementKind<'tcx>,
    translated: Option<&u::StatementKind>,
    locals: &HashMap<usize, LocalId>,
    tcx: ty::TyCtxt<'tcx>,
    body: &mir::Body<'tcx>,
) -> Option<MirPointerMetadata> {
    let mir::StatementKind::Assign(raw) = raw else { return None };
    let (destination, value) = raw.as_ref();
    let Some(u::StatementKind::Assign(target, translated)) = translated else { return None };
    if !same_place(*destination, target, locals) {
        return None;
    }
    match (value, translated) {
        (mir::Rvalue::Ref(_, _, raw), Rvalue::Ref { place, .. })
            if matches!(place.ty.kind(), TyKind::TraitType(..))
                && same_place(*raw, place, locals) =>
        {
            let ty = tcx.erase_and_anonymize_regions(raw.ty(body, tcx).ty);
            let env = ty::TypingEnv::post_analysis(tcx, body.source.def_id());
            ty.is_sized(tcx, env).then_some(MirPointerMetadata::SizedAssociatedBorrow)
        }
        (mir::Rvalue::RawPtr(mir::RawPtrKind::FakeForPtrMetadata, raw),
            Rvalue::RawPtr { place, kind: RefKind::Shared, .. })
            if same_place(*raw, place, locals) => Some(MirPointerMetadata::FakeRawPointer),
        (mir::Rvalue::UnaryOp(mir::UnOp::PtrMetadata, raw), Rvalue::Use(Operand::Copy(place), _))
            if let PlaceKind::Projection(pointer, ProjectionElem::PtrMetadata) = &place.kind =>
        {
            match raw {
                mir::Operand::Copy(raw) if same_place(*raw, pointer, locals) =>
                    Some(MirPointerMetadata::CopyPointer),
                mir::Operand::Move(raw) if same_place(*raw, pointer, locals) =>
                    Some(MirPointerMetadata::MovePointer),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Match an erased read's root and projections against typed ULLBC places.
fn erased_projection(
    raw: mir::Place<'_>,
    raw_root_ty: ty::Ty<'_>,
    body: &u::ExprBody,
    locals: &HashMap<usize, LocalId>,
) -> Option<Vec<ErasedPlaceProjection>> {
    use mir::ProjectionElem as Raw;
    if raw.projection.is_empty() {
        return Some(Vec::new());
    }
    if matches!(raw.projection.as_slice(), [Raw::Deref]) {
        let id = locals.get(&raw.local.index())?;
        let translated = body.locals.locals.get(*id)?;
        let verified = if raw_root_ty.is_box() {
            // A surviving dereference witnesses Charon's translation of the
            // owned pointee, including when Box is translated as an ADT.
            let mut retained = false;
            body.body.dyn_visit_in_body(|place: &Place| {
                if let PlaceKind::Projection(base, ProjectionElem::Deref) = &place.kind
                    && base.ty == translated.ty && same_place(raw, place, locals)
                {
                    retained = true;
                }
            });
            retained
        } else {
            matches!(raw_root_ty.kind(), ty::Ref(..)) && matches!(translated.ty.kind(), TyKind::Ref(..))
        };
        return verified.then(|| vec![ErasedPlaceProjection::Deref]);
    }
    if raw.projection.iter().all(|projection| matches!(projection, Raw::Deref)) {
        let mut ty = raw_root_ty;
        for _ in raw.projection.iter() {
            let ty::Ref(_, pointee, _) = ty.kind() else {
                return None;
            };
            ty = *pointee;
        }
        // Retain only a reference path witnessed by a surviving ULLBC place.
        let mut retained = false;
        body.body.dyn_visit_in_body(|place: &Place| {
            if same_place(raw, place, locals) {
                let mut base = place;
                while let PlaceKind::Projection(parent, ProjectionElem::Deref) = &base.kind {
                    if !matches!(parent.ty.kind(), TyKind::Ref(..)) {
                        return;
                    }
                    base = parent;
                }
                retained = true;
            }
        });
        return retained.then(|| vec![ErasedPlaceProjection::Deref; raw.projection.len()]);
    }
    // Match the field against a surviving typed ULLBC place. For example,
    // an array index check reads the field which the indexing place contains.
    let (raw_adt, through_ref) = match (raw.projection.as_slice(), raw_root_ty.kind()) {
        ([Raw::Field(..)], ty::Adt(..)) => (raw_root_ty, false),
        ([Raw::Deref, Raw::Field(..)], ty::Ref(_, pointee, _)) => (*pointee, true),
        _ => return None,
    };
    if !matches!(raw_adt.kind(), ty::Adt(def, _) if def.is_struct()) {
        return None;
    }
    let mut result = None;
    body.body.dyn_visit_in_body(|place: &Place| {
        let PlaceKind::Projection(parent, ProjectionElem::Field(FieldProjKind::Adt(owner, None), field)) =
            &place.kind
        else { return };
        if parent.ty.as_adt().is_some_and(|adt| adt.id == TypeId::Adt(*owner))
            && same_place(raw, place, locals)
        {
            if through_ref && !matches!(&parent.kind, PlaceKind::Projection(root, ProjectionElem::Deref)
                if matches!(root.ty.kind(), TyKind::Ref(..)))
            {
                return;
            }
            let mut path = Vec::new();
            if through_ref {
                path.push(ErasedPlaceProjection::Deref);
            }
            path.push(ErasedPlaceProjection::AdtField { type_id: *owner, variant: None, field: *field });
            result = Some(path);
        }
    });
    result
}

/// Translate the exact borrowck body, erasing only its types' region names.
/// The original body stays alive alongside its matching inference context.
pub fn erase_regions<'tcx>(tcx: ty::TyCtxt<'tcx>, mut body: mir::Body<'tcx>) -> mir::Body<'tcx> {
    use mir::visit::{MutVisitor, TyContext};
    struct Erase<'tcx>(ty::TyCtxt<'tcx>);
    impl<'tcx> MutVisitor<'tcx> for Erase<'tcx> {
        fn tcx(&self) -> ty::TyCtxt<'tcx> {
            self.0
        }
        fn visit_ty(&mut self, value: &mut ty::Ty<'tcx>, _: TyContext) {
            *value = self.0.erase_and_anonymize_regions(*value);
        }
        fn visit_region(&mut self, value: &mut ty::Region<'tcx>, _: mir::Location) {
            *value = self.0.lifetimes.re_erased;
        }
        // The default MIR visitor does not recurse into generic arguments (e.g.
        // the substitutions on ADT aggregate rvalues and closure constructors).
        fn visit_args(&mut self, args: &mut ty::GenericArgsRef<'tcx>, _: mir::Location) {
            *args = self.0.erase_and_anonymize_regions(*args);
        }
        fn visit_ty_const(&mut self, value: &mut ty::Const<'tcx>, _: mir::Location) {
            *value = self.0.erase_and_anonymize_regions(*value);
        }
        fn visit_const_operand(&mut self, constant: &mut mir::ConstOperand<'tcx>, _: mir::Location) {
            // borrowck renumbers the entire constant, including the substitutions
            // of an unevaluated promoted constant. super_const_operand visits
            // only its result type.
            constant.const_ = self.0.erase_and_anonymize_regions(constant.const_);
        }
    }
    Erase(tcx).visit_body(&mut body);
    body
}

/// Return the capture-region arguments appended after the inherited generics.
/// A reference chain has the same outer-to-inner order in the MIR visitor and
/// in Charon's erasure freshener. Other capture constructors need a separate
/// proof because their visitors can include different arguments.
fn capture_chain_regions<'tcx>(
    args: ty::GenericArgsRef<'tcx>,
) -> Option<(usize, Vec<ty::Region<'tcx>>)> {
    let closure = args.as_closure();
    let inherited_regions = closure
        .parent_args()
        .iter()
        .filter(|arg| arg.as_region().is_some())
        .count();
    let mut regions = Vec::new();
    for mut capture in closure.upvar_tys() {
        while let ty::Ref(region, inner, _) = capture.kind() {
            regions.push(*region);
            capture = *inner;
        }
        match capture.kind() {
            ty::Param(_) | ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_) | ty::Float(_) => {}
            ty::Tuple(fields) if fields.is_empty() => {}
            _ => return None,
        }
    }
    Some((inherited_regions, regions))
}

/// Walk matching type constructors, retaining the address of each free
/// inference region. Body region numbers may be unified by subsequent passes.
/// The path remains valid when the local is renumbered or its regions unified.
fn visit_type_regions<'tcx>(
    mir_ty: ty::Ty<'tcx>,
    ullbc_ty: &Ty,
    path: &mut Vec<usize>,
    visit: &mut impl FnMut(&[usize], usize, ty::RegionVid),
) {
    let mut region = |slot, r: ty::Region<'tcx>, u: &Region| {
        if let ty::ReVar(vid) = r.kind() && matches!(u, Region::Body(_)) {
            visit(path, slot, vid);
        }
    };
    match (mir_ty.kind(), ullbc_ty.kind()) {
        (ty::Ref(r, inner, _), TyKind::Ref(u, child, _)) => {
            if !path.is_empty() {
                region(0, *r, u);
            }
            path.push(0);
            visit_type_regions(*inner, child, path, visit);
            path.pop();
        }
        (ty::Adt(_, args), TyKind::Adt(adt))
            if args.regions().count() == adt.generics.regions.len()
                && args.types().count() == adt.generics.types.len() =>
        {
            for (i, (r, u)) in args.regions().zip(&adt.generics.regions).enumerate() {
                region(i, r, u);
            }
            for (i, (inner, child)) in args.types().zip(&adt.generics.types).enumerate() {
                path.push(i);
                visit_type_regions(inner, child, path, visit);
                path.pop();
            }
        }
        (ty::Alias(alias), TyKind::TraitType(witness, _, own))
            if matches!(alias.kind, rustc_type_ir::AliasTyKind::Projection { .. })
                && witness.trait_decl_ref.regions.is_empty() =>
        {
            let parent = &witness.trait_decl_ref.skip_binder.generics;
            let mir = alias.args;
            if mir.regions().count() == parent.regions.len() + own.regions.len()
                && mir.types().count() == parent.types.len() + own.types.len()
            {
                for (slot, (raw, mapped)) in mir.regions()
                    .zip(parent.regions.iter().chain(&own.regions)).enumerate()
                {
                    region(slot, raw, mapped);
                }
                for (index, (raw, mapped)) in mir.types()
                    .zip(parent.types.iter().chain(&own.types)).enumerate()
                {
                    path.push(index);
                    visit_type_regions(raw, mapped, path, visit);
                    path.pop();
                }
            }
        }
        (ty::Dynamic(_, object_region, ..), TyKind::DynTrait(predicate)) => {
            if let Some(bound) = predicate.object_region() {
                region(0, *object_region, &bound);
            }
        }
        (ty::Closure(_, args), TyKind::Adt(adt)) if matches!(adt.id, TypeId::Adt(_)) => {
            if let Some((inherited, captures)) = capture_chain_regions(args)
                && inherited + captures.len() == adt.generics.regions.len()
            {
                for (i, (mir, ullbc)) in captures
                    .into_iter()
                    .zip(adt.generics.regions.iter().skip(inherited))
                    .enumerate()
                {
                    region(inherited + i, mir, ullbc);
                }
            }
        }
        (ty::Tuple(types), TyKind::Adt(adt))
            if adt.id == TypeId::Tuple && types.len() == adt.generics.types.len() =>
        {
            for (i, (inner, child)) in types.iter().zip(&adt.generics.types).enumerate() {
                path.push(i);
                visit_type_regions(inner, child, path, visit);
                path.pop();
            }
        }
        (ty::Array(inner, _), TyKind::Array(child, _))
        | (ty::Slice(inner), TyKind::Slice(child))
        | (ty::RawPtr(inner, _), TyKind::RawPtr(child, _)) => {
            path.push(0);
            visit_type_regions(*inner, child, path, visit);
            path.pop();
        }
        _ => {}
    }
}

/// Walk the regions of the value itself. A closure carries its captured values,
/// a trait object carries its object lifetime, and a function pointer does not
/// carry the regions of values later passed to its arguments.
pub(crate) fn value_regions<'tcx>(ty: ty::Ty<'tcx>) -> Vec<ty::Region<'tcx>> {
    use ty::{TypeSuperVisitable, TypeVisitable, TypeVisitor};
    #[derive(Default)]
    struct Regions<'tcx>(Vec<ty::Region<'tcx>>);
    impl<'tcx> TypeVisitor<ty::TyCtxt<'tcx>> for Regions<'tcx> {
        fn visit_ty(&mut self, ty: ty::Ty<'tcx>) {
            match ty.kind() {
                ty::Dynamic(_, region, ..) => self.visit_region(*region),
                ty::FnPtr(..) => {}
                ty::Closure(_, args) => {
                    for capture in args.as_closure().upvar_tys() {
                        self.visit_ty(capture);
                    }
                }
                _ => ty.super_visit_with(self),
            }
        }
        fn visit_region(&mut self, region: ty::Region<'tcx>) {
            if !self.0.contains(&region) { self.0.push(region); }
        }
    }
    let mut regions = Regions::default();
    ty.visit_with(&mut regions);
    regions.0
}

fn capture_uses<'tcx>(tcx: ty::TyCtxt<'tcx>, body: &mir::Body<'tcx>) -> Vec<BorrowckCaptureUse> {
    use mir::visit::{PlaceContext, Visitor};
    struct Uses<'a, 'tcx> {
        tcx: ty::TyCtxt<'tcx>,
        body: &'a mir::Body<'tcx>,
        records: BTreeSet<BorrowckCaptureUse>,
    }
    impl<'tcx> Visitor<'tcx> for Uses<'_, 'tcx> {
        fn visit_place(&mut self, place: &mir::Place<'tcx>, context: PlaceContext, at: mir::Location) {
            if matches!(context, PlaceContext::NonUse(_)) { return; }
            let mut path = Vec::new();
            for (parent, elem) in place.iter_projections() {
                use mir::ProjectionElem as P;
                path.push(match elem {
                    P::Deref => MirPlaceStep::Deref,
                    P::Field(field, _) => MirPlaceStep::Field(field.index()),
                    P::Downcast(_, variant) => MirPlaceStep::Downcast(variant.index()),
                    P::Index(local) => MirPlaceStep::Index(local.index()),
                    P::ConstantIndex { offset, min_length, from_end } =>
                        MirPlaceStep::ConstantIndex { offset, min_length, from_end },
                    P::Subslice { from, to, from_end } => MirPlaceStep::Subslice { from, to, from_end },
                    _ => break, // No corresponding ULLBC projection.
                });
                let P::Field(_, selected) = elem else { continue };
                if !matches!(parent.ty(&self.body.local_decls, self.tcx).ty.kind(), ty::Closure(..)) {
                    continue;
                }
                let regions = value_regions(selected).into_iter().map(|r| match r.kind() {
                    ty::ReVar(vid) => Some(vid.index()),
                    _ => None,
                }).collect::<Option<Vec<_>>>();
                if let Some(operand_regions) = regions {
                    self.records.insert(BorrowckCaptureUse {
                        mir_origin: (at.block.index(), at.statement_index),
                        mir_local: place.local.index(),
                        path: path.clone(),
                        operand_regions,
                    });
                }
            }
        }
    }
    let mut uses = Uses { tcx, body, records: BTreeSet::new() };
    uses.visit_body(body);
    uses.records.into_iter().collect()
}

fn field_move_regions<'tcx>(facts: &BodyWithBorrowckFacts<'tcx>) -> Vec<BorrowckFieldMove> {
    use mir::visit::{NonMutatingUseContext, PlaceContext, Visitor};

    #[derive(Default)]
    struct Moves(BTreeSet<BorrowckFieldMove>);

    impl<'tcx> Visitor<'tcx> for Moves {
        fn visit_place(&mut self, place: &mir::Place<'tcx>, context: PlaceContext, at: mir::Location) {
            if context != PlaceContext::NonMutatingUse(NonMutatingUseContext::Move) { return; }
            let Some(mir::ProjectionElem::Field(_, ty)) = place.projection.last() else { return };
            let fields: Option<Vec<_>> = place.projection.iter().map(|projection| match projection {
                mir::ProjectionElem::Field(index, _) => Some(index.index()),
                _ => None,
            }).collect();
            let Some(fields) = fields else { return };
            let regions: Option<Vec<_>> = value_regions(*ty).iter().map(|r| match r.kind() {
                ty::ReVar(vid) => Some(vid.index()),
                _ => None,
            }).collect();
            if let Some(regions) = regions && !regions.is_empty() {
                self.0.insert(BorrowckFieldMove {
                    mir_origin: (at.block.index(), at.statement_index),
                    mir_local: place.local.index(),
                    field_path: fields,
                    operand_regions: regions,
                    nll_loans: Vec::new(),
                });
            }
        }
    }

    let mut moves = Moves::default();
    moves.visit_body(&facts.body);
    let mut membership = BTreeMap::new();
    moves.0.into_iter().map(|mut field| {
        field.nll_loans = membership.entry(field.operand_regions.clone()).or_insert_with_key(|regions| {
            facts.borrow_set.location_map().values().enumerate().filter_map(|(id, loan)| {
                regions.iter().any(|&r| facts.region_inference_context.eval_outlives(
                    loan.region(), ty::RegionVid::from_usize(r),
                )).then_some(id)
            }).collect::<Vec<_>>()
        }).clone();
        field
    }).collect()
}

/// Run the same DatafrogOpt algorithm on rustc's own input facts. All IDs below
/// belong to this body, before any ULLBC transformation has moved operations.
fn polonius_facts<'tcx>(
    tcx: ty::TyCtxt<'tcx>,
    facts: &BodyWithBorrowckFacts<'tcx>,
    mut scope_at: impl FnMut(mir::Location, bool) -> Vec<usize>,
) -> Result<BodyPoloniusFacts, String> {
    extern crate polonius_engine;
    let input = facts.input_facts.as_deref().ok_or("missing Polonius input facts")?;
    let table = facts.location_table.as_ref().ok_or("missing Polonius location table")?;
    let output = polonius_engine::Output::compute(input, polonius_engine::Algorithm::DatafrogOpt, true);
    let mut indices = HashMap::new();
    let mut states = Vec::new();
    let mut intern = |point, borrows_scope| {
        let mut state = PoloniusState {
            borrows_scope,
            origin_live: output.origins_live_at(point).iter().map(|v| v.as_usize()).collect(),
            loans_live: output.loans_in_scope_at(point).iter().map(|v| v.as_usize()).collect(),
            origin_contains_loan: output.origin_contains_loan_at.get(&point).into_iter().flatten()
                .flat_map(|(origin, loans)| loans.iter().map(|loan| (origin.as_usize(), loan.as_usize()))).collect(),
        };
        state.origin_live.sort_unstable();
        state.loans_live.sort_unstable();
        state.origin_contains_loan.sort_unstable();
        *indices.entry(state).or_insert_with_key(|state| {
            let id = states.len();
            states.push(state.clone());
            id
        })
    };
    let mut locations = Vec::new();
    for (block, data) in facts.body.basic_blocks.iter_enumerated() {
        for statement_index in 0..=data.statements.len() {
            let location = mir::Location { block, statement_index };
            locations.push(PoloniusMirPoint {
                mir_origin: (block.index(), statement_index),
                start: intern(table.start_index(location), scope_at(location, true)),
                mid: intern(table.mid_index(location), scope_at(location, false)),
            });
        }
    }
    let cx = &facts.region_inference_context;
    let regions = cx.constraint_sccs().scc_indices();
    let mut outlives = Vec::new();
    for longer in regions.indices() {
        for shorter in regions.indices() {
            if cx.eval_outlives(longer, shorter) {
                outlives.push(BorrowckOutlives { longer: longer.index(), shorter: shorter.index() });
            }
        }
    }
    Ok(BodyPoloniusFacts {
        algorithm: "DatafrogOpt".into(),
        mir_body: tcx.def_path_str(facts.body.source.def_id()),
        local_regions: facts
            .body
            .local_decls
            .iter()
            .map(|decl| {
                value_regions(decl.ty)
                    .into_iter()
                    .map(|r| match r.kind() {
                        ty::ReVar(id) => Some(id.index()),
                        _ => None,
                    })
                    .collect()
            })
            .collect(),
        loan_regions: facts.borrow_set.location_map().values().map(|loan| loan.region().index()).collect(),
        states, locations, outlives,
    })
}

/// Charon adds one synthetic tuple local and moves each tuple field into the
/// corresponding rustc argument before the first translated MIR operation.
pub fn adapt_closure_entry(info: &mut BodyBorrowckInfo, argument_count: usize) {
    if info.unsupported.is_some() {
        return;
    }
    let tuple = LocalId::new(2);
    if !info.mir_locals.get(2..2 + argument_count).is_some_and(|locals| {
        locals.iter().copied().eq((2..2 + argument_count).map(Some))
    }) {
        info.unsupported = Some("borrowck: closure tuple has no matching MIR arguments".into());
        return;
    }
    let shift = |local: &mut LocalId| {
        if *local >= tuple {
            *local += 1;
        }
    };
    for loan in &mut info.loans {
        shift(&mut loan.borrowed);
        shift(&mut loan.assigned);
    }
    for point in &mut info.points {
        point.erased_reads_before.iter_mut().for_each(shift);
        for read in &mut point.erased_local_reads {
            if let Some(local) = &mut read.local {
                shift(local);
            }
        }
    }
    for region in &mut info.reference_regions {
        shift(&mut region.local);
    }
    for region in &mut info.nested_type_regions {
        shift(&mut region.local);
    }
    info.mir_locals.insert(tuple.index(), None);

    let argument_field = |local: LocalId| local.index().checked_sub(3)
        .filter(|index| *index < argument_count);
    let mut tuple_regions: Vec<_> = info.reference_regions.iter().filter_map(|r| {
        Some(BorrowckTypeRegion {
            local: tuple,
            type_arguments: vec![argument_field(r.local)?],
            region_argument: 0,
            region: r.region,
        })
    }).collect();
    tuple_regions.extend(info.nested_type_regions.iter().filter_map(|r| {
        let field = argument_field(r.local)?;
        let mut r = r.clone();
        r.local = tuple;
        r.type_arguments.insert(0, field);
        Some(r)
    }));
    info.nested_type_regions.extend(tuple_regions);

    charon_lib::transform::insert_borrowck_points(info, u::BlockId::ZERO, 0, argument_count);
}

/// Record the compiler inputs for independent MIR-PCG parity checks.
fn capture_audit_input<'tcx>(
    stem: &std::path::Path,
    tcx: ty::TyCtxt<'tcx>,
    facts: &BodyWithBorrowckFacts<'tcx>,
) {
    use std::fmt::{self, Write as _};

    // Match rustc's DefId spelling in the pinned reference capture.
    fn rustc_def_id_debug(id: rustc_hir::def_id::DefId, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DefId({}:{}", id.krate, id.index.index())?;
        ty::tls::with_opt(|opt_tcx| {
            if let Some(tcx) = opt_tcx {
                write!(f, " ~ {}", tcx.def_path_debug_str(id))?;
            }
            Ok(())
        })?;
        write!(f, ")")
    }
    let debug = &rustc_hir::def_id::DEF_ID_DEBUG;
    let previous = debug.swap(&(rustc_def_id_debug as fn(_, &mut fmt::Formatter<'_>) -> _));
    let body = &facts.body;
    let name = tcx.def_path_str(body.source.def_id());
    let mut dump = String::new();
    writeln!(dump, "{name} args={}", body.arg_count).unwrap();
    for (local, decl) in body.local_decls.iter_enumerated() {
        writeln!(dump, "{local:?} {:?} {:?}", decl.ty, decl.mutability).unwrap();
    }
    for (block, data) in body.basic_blocks.iter_enumerated() {
        writeln!(dump, "{block:?} cleanup={}", data.is_cleanup).unwrap();
        for stmt in &data.statements {
            writeln!(dump, "{:?}", stmt.kind).unwrap();
        }
        let term = data.terminator();
        writeln!(dump, "{:?} -> {:?}", term.kind, term.successors().collect::<Vec<_>>()).unwrap();
    }
    let mut loans = String::new();
    for loan in facts.borrow_set.location_map().values() {
        writeln!(loans, "{:?} {:?} {:?} {:?} {:?} {:?}", loan.reserve_location(), loan.activation_location(),
            loan.kind(), loan.borrowed_place(), loan.assigned_place(), loan.region()).unwrap();
    }
    debug.swap(previous);
    std::fs::write(stem.with_extension("mir"), dump).expect("write audit MIR");
    std::fs::write(stem.with_extension("loans"), loans).expect("write audit borrow set");
}

pub fn adapt<'tcx>(
    tcx: ty::TyCtxt<'tcx>,
    facts: &BodyWithBorrowckFacts<'tcx>,
    function: FunDeclId,
    locals: &HashMap<usize, LocalId>,
    anchors: &[(mir::Location, BorrowckLocation, usize)],
    export_polonius: bool,
    body: &mut u::ExprBody,
) -> BodyBorrowckInfo {
    if let Some(directory) = std::env::var_os("ULLBC_PCG_AUDIT_INPUTS") {
        let stem = std::path::PathBuf::from(directory).join(format!("input-{function}"));
        capture_audit_input(&stem, tcx, facts);
    }
    let mut info = BodyBorrowckInfo {
        function_id: function,
        unsupported: None,
        body_fingerprint: String::new(),
        loans: Vec::new(),
        points: Vec::new(),
        reference_regions: Vec::new(),
        nested_type_regions: Vec::new(),
        polonius: None,
        call_signatures: crate::call_signature::extract(tcx, facts),
        promoted_constants: Vec::new(),
        static_constants: Vec::new(),
        string_operands: Vec::new(),
        edge_checkpoints: Vec::new(),
        empty_false_unwinds: Vec::new(),
        mir_checkpoint_loop_heads: crate::mir_liveness::checkpoint_loop_heads(&facts.body),
        mir_nll_live_locals: Vec::new(),
        mir_allocated_local_order: crate::mir_liveness::allocated_local_order(tcx, &facts.body),
        mir_field_moves: field_move_regions(facts),
        mir_capture_uses: capture_uses(tcx, &facts.body),
        outlives: Vec::new(),
        mir_locals: vec![None; body.locals.locals.len()],
    };
    for (&mir, id) in locals {
        info.mir_locals[id.index()] = Some(mir);
    }
    let result = (|| -> Result<(), String> {
        let mut cursor = Borrows::new(
            tcx,
            &facts.body,
            &facts.region_inference_context,
            &facts.borrow_set,
        )
        .iterate_to_fixpoint(tcx, &facts.body, None)
        .into_results_cursor(&facts.body);
        if export_polonius {
            info.polonius = Some(polonius_facts(tcx, facts, |location, before| {
                if before { cursor.seek_before_primary_effect(location); }
                else { cursor.seek_after_primary_effect(location); }
                cursor.get().iter().map(|loan| loan.index()).collect()
            })?);
        }
        let polonius_points: HashMap<_, _> = info.polonius.iter().flat_map(|p| &p.locations)
            .map(|p| (p.mir_origin, PoloniusPoint { start: p.start, mid: p.mid })).collect();
        let mut map = HashMap::new();
        for &(mir, ullbc, count) in anchors {
            if count > 1 {
                return Err(
                    "borrowck adapter: MIR operation expands into multiple ULLBC operations".into(),
                );
            }
            if count == 1 {
                map.insert(mir, ullbc);
            }
        }
        // Charon lowers a panic call to an Abort without its MIR arguments.
        // Preserve the live roots at that boundary before ULLBC propagates
        // liveness back over the code that prepares those arguments.
        let erased_calls = map.iter().filter_map(|(&at, anchor)| {
            let original = &facts.body.basic_blocks[at.block];
            let translated = &body.body[anchor.block];
            (at.statement_index == original.statements.len()
                && anchor.statement_index == translated.statements.len()
                && matches!(original.terminator().kind, mir::TerminatorKind::Call { target: None, .. })
                && matches!(translated.terminator.kind, u::TerminatorKind::Abort(AbortKind::Panic(_))))
            .then_some(at)
        });
        info.mir_nll_live_locals = crate::mir_liveness::before_checkpoints(tcx, &facts.body, erased_calls);
        // Preserve the MIR use and its kind when it has no ULLBC statement.
        // It executes before the next retained operation in the same MIR block.
        let mut by_location = anchors.to_vec();
        by_location.sort_by_key(|(loc, _, _)| (loc.block.index(), loc.statement_index));
        let mut erased_reads = HashMap::new();
        let mut ordered_reads = HashMap::new();
        let mut pending = BTreeSet::new();
        let mut ordered = Vec::new();
        for (loc, _, count) in by_location {
            let block = &facts.body.basic_blocks[loc.block];
            if count != 0 {
                erased_reads.insert(loc, std::mem::take(&mut pending).into_iter().collect());
                ordered_reads.insert(loc, std::mem::take(&mut ordered));
            } else if let Some(stmt) = block.statements.get(loc.statement_index) {
                let erased = match &stmt.kind {
                    mir::StatementKind::FakeRead(pair) => Some((pair.1, false)),
                    mir::StatementKind::PlaceMention(place) if place.projection.is_empty() => Some((**place, true)),
                    _ => None,
                };
                if let Some((place, is_place_mention)) = erased {
                    let raw_root_ty = facts.body.local_decls[place.local].ty;
                    let projections = erased_projection(place, raw_root_ty, body, locals)
                        .ok_or("borrowck adapter: projected erased MIR FakeRead has no verified ULLBC place")?;
                    let local = locals[&place.local.index()];
                    ordered.push((loc, place.local.index(), local, projections, is_place_mention));
                    if matches!(raw_root_ty.kind(), ty::Ref(..)) {
                        pending.insert(local);
                    }
                }
            }
            if loc.statement_index == block.statements.len() && !ordered.is_empty() {
                return Err("borrowck adapter: erased read has no ULLBC boundary".into());
            }
        }
        let mut regions = BTreeSet::new();
        for (&loc, &anchor) in &map {
            let block = &facts.body.basic_blocks[loc.block];
            let Some(stmt) = block.statements.get(loc.statement_index) else {
                if loc.statement_index == block.statements.len()
                    && let mir::TerminatorKind::Call { args, .. } = &block.terminator().kind
                    && let u::TerminatorKind::Call { call, .. } = &body.body[anchor.block].terminator.kind
                    && args.len() == call.args.len()
                {
                    for (index, (raw, translated)) in args.iter().zip(&call.args).enumerate() {
                        if let mir::Operand::Constant(raw) = &raw.node
                            && let Operand::Const(constant) = translated
                            && let Some(vid) = mir_string_region(raw, constant)
                        {
                            regions.insert(vid);
                            info.string_operands.push(((loc.block.index(), loc.statement_index), Some(index), vid.index()));
                        }
                    }
                }
                continue;
            };
            let mir::StatementKind::Assign(assignment) = &stmt.kind else { continue };
            let (dst, mir::Rvalue::Use(mir::Operand::Constant(raw), _)) = assignment.as_ref() else { continue };
            if let Some(statement) = body.body[anchor.block].statements.get(anchor.statement_index)
                && let u::StatementKind::Assign(translated, Rvalue::Use(Operand::Const(constant), _)) = &statement.kind
                && let Some(vid) = mir_string_region(raw, constant)
                && same_place(*dst, translated, locals)
            {
                regions.insert(vid);
                info.string_operands.push(((loc.block.index(), loc.statement_index), None, vid.index()));
                continue;
            }
            if let mir::Const::Val(mir::ConstValue::Scalar(mir::interpret::Scalar::Ptr(ptr, _)), ty) = raw.const_
                && matches!(ty.kind(), ty::Ref(_, _, rustc_hir::Mutability::Not))
                && let (provenance, offset) = ptr.into_raw_parts()
                && offset.bytes() == 0
                && let mir::interpret::GlobalAlloc::Static(def) = tcx.global_alloc(provenance.alloc_id())
                && !tcx.is_mutable_static(def)
                && let Some(statement) = body.body[anchor.block].statements.get(anchor.statement_index)
                && let u::StatementKind::Assign(translated, Rvalue::Use(Operand::Const(constant), _)) = &statement.kind
                && same_place(*dst, translated, locals)
                && let ConstantExprKind::Ref(inner, None) = &constant.kind
                && let ConstantExprKind::Global(global) = &inner.kind
                && let Some(source_regions) = value_regions(ty).into_iter().map(|region| match region.kind() {
                    ty::ReVar(vid) => Some(vid),
                    _ => None,
                }).collect::<Option<Vec<_>>>()
                && !source_regions.is_empty()
            {
                regions.extend(source_regions.iter().copied());
                info.static_constants.push(BorrowckStaticConstant {
                    mir_origin: (loc.block.index(), loc.statement_index),
                    global: global.id,
                    regions: source_regions.into_iter().map(|vid| vid.index()).collect(),
                });
                continue;
            }
            let mir::Const::Unevaluated(unevaluated, ty) = raw.const_ else { continue };
            let Some(promoted) = unevaluated.promoted else { continue };
            if unevaluated.def != facts.body.source.def_id()
                || tcx.erase_and_anonymize_regions(unevaluated.args)
                    != tcx.erase_and_anonymize_regions(ty::GenericArgs::identity_for_item(tcx, unevaluated.def))
            {
                continue;
            }
            let Some(statement) = body.body[anchor.block].statements.get(anchor.statement_index) else { continue };
            let u::StatementKind::Assign(translated, Rvalue::Use(Operand::Const(constant), _)) = &statement.kind else { continue };
            let ConstantExprKind::Global(global) = &constant.kind else { continue };
            if !same_place(*dst, translated, locals) {
                continue;
            }
            if !matches!(constant.ty.kind(), TyKind::Ref(_, _, RefKind::Shared))
                && !matches!(constant.ty.kind(), TyKind::Ref(_, array, RefKind::Mut) if array.is_empty_array())
            {
                continue;
            }
            let Some(source_regions) = value_regions(ty).into_iter().map(|region| match region.kind() {
                ty::ReVar(vid) => Some(vid),
                _ => None,
            }).collect::<Option<Vec<_>>>() else { continue };
            if source_regions.is_empty() {
                continue;
            }
            regions.extend(source_regions.iter().copied());
            info.promoted_constants.push(BorrowckPromotedConstant {
                mir_origin: (loc.block.index(), loc.statement_index),
                global: global.id,
                promoted: promoted.index(),
                regions: source_regions.into_iter().map(|vid| vid.index()).collect(),
            });
        }
        info.promoted_constants.sort_by_key(|constant| constant.mir_origin);
        info.static_constants.sort_by_key(|constant| constant.mir_origin);
        info.string_operands.sort_unstable();
        for (local, decl) in facts.body.local_decls.iter_enumerated() {
            let id = locals[&local.index()];
            visit_type_regions(decl.ty, &body.locals.locals[id].ty, &mut Vec::new(), &mut |path, slot, vid| {
                regions.insert(vid);
                info.nested_type_regions.push(BorrowckTypeRegion {
                    local: id, type_arguments: path.to_vec(), region_argument: slot, region: vid.index(),
                });
            });
            if let ty::Ref(region, _, _) = decl.ty.kind() {
                let ty::ReVar(vid) = region.kind() else {
                    return Err("borrowck adapter: non-inference reference region".into());
                };
                regions.insert(vid);
                info.reference_regions.push(BorrowckReferenceRegion {
                    local: locals[&local.index()],
                    region: vid.index(),
                });
            }
        }
        let mut activations = HashMap::<mir::Location, Vec<usize>>::new();
        for (id, loan) in facts.borrow_set.location_map().values().enumerate() {
            if let TwoPhaseActivation::ActivatedAt(at) = loan.activation_location() {
                if !map.contains_key(&at) {
                    return Err("borrowck adapter: activation has no unique ULLBC anchor".into());
                }
                activations.entry(at).or_default().push(id);
            }
            let mutable = match loan.kind() {
                mir::BorrowKind::Shared | mir::BorrowKind::Fake(mir::FakeBorrowKind::Shallow) => false,
                mir::BorrowKind::Mut {
                    kind: mir::MutBorrowKind::Default | mir::MutBorrowKind::TwoPhaseBorrow,
                } => true,
                _ => return Err("borrowck adapter: unsupported borrow kind".into()),
            };
            let reserve = *map
                .get(&loan.reserve_location())
                .ok_or("borrowck adapter: loan reservation has no unique ULLBC anchor")?;
            let Some(u::StatementKind::Assign(assigned, Rvalue::Ref { place, .. })) = body.body
                [reserve.block]
                .statements
                .get(reserve.statement_index)
                .map(|s| &s.kind)
            else {
                return Err(
                    "borrowck adapter: reservation does not designate a ULLBC borrow".into(),
                );
            };
            if !loan.assigned_place().projection.is_empty()
                || !same_place(loan.assigned_place(), assigned, locals)
                || !same_place(loan.borrowed_place(), place, locals)
            {
                return Err(
                    "borrowck adapter: unsupported or mismatched projected loan at reservation"
                        .into(),
                );
            }
            regions.insert(loan.region());
            info.loans.push(BorrowckLoan {
                id,
                reserve,
                borrowed: locals[&loan.borrowed_place().local.index()],
                assigned: locals[&loan.assigned_place().local.index()],
                is_mutable: mutable,
                region: loan.region().index(),
            });
        }
        let invalidated_points: BTreeSet<_> = facts.input_facts.iter()
            .flat_map(|input| input.loan_invalidated_at.iter().map(|(point, _)| *point)).collect();
        for &(mir, location, count) in anchors {
            if count == 0 {
                continue;
            }
            let polonius = polonius_points.get(&(mir.block.index(), mir.statement_index)).copied();
            let mut erased_local_reads = Vec::new();
            for (read, mir_local, local, projections, is_place_mention) in ordered_reads.remove(&mir).unwrap_or_default() {
                cursor.seek_before_primary_effect(read);
                let before: Vec<_> = cursor.get().iter().map(|loan| loan.index()).collect();
                if is_place_mention {
                    cursor.seek_after_primary_effect(read);
                    if !cursor.get().iter().map(|loan| loan.index()).eq(before.iter().copied()) {
                        return Err("borrowck adapter: erased place mention changes the borrow scope".into());
                    }
                }
                erased_local_reads.push(ErasedLocalRead {
                    mir_origin: (read.block.index(), read.statement_index),
                    mir_local,
                    local: Some(local),
                    projections,
                    is_place_mention,
                    before,
                });
            }
            cursor.seek_before_primary_effect(mir);
            let before = cursor.get().iter().map(|id| id.index()).collect();
            cursor.seek_after_primary_effect(mir);
            let after: Vec<_> = cursor.get().iter().map(|id| id.index()).collect();
            // Charon materializes implicit exits as fresh terminal blocks.
            // They have no rustc Location and introduce no loan transfer. A
            // call without a normal MIR target also gets an abort placeholder.
            let block = &body.body[location.block];
            let mir_block = &facts.body.basic_blocks[mir.block];
            if mir.statement_index == mir_block.statements.len()
                && location.statement_index == block.statements.len()
            {
                let unwind = match (mir_block.terminator().unwind(), &block.terminator.kind) {
                    (Some(mir::UnwindAction::Continue | mir::UnwindAction::Unreachable | mir::UnwindAction::Terminate(_)),
                     u::TerminatorKind::Call { on_unwind, .. }
                     | u::TerminatorKind::Assert { on_unwind, .. }
                     | u::TerminatorKind::Drop { on_unwind, .. }) => Some(*on_unwind),
                    _ => None,
                };
                let absent_return = match (&mir_block.terminator().kind, &block.terminator.kind) {
                    (mir::TerminatorKind::Call { target: None, .. }, u::TerminatorKind::Call { target, .. }) => {
                        Some(*target)
                    }
                    _ => None,
                };
                for (id, normal) in unwind.map(|id| (id, false)).into_iter()
                    .chain(absent_return.map(|id| (id, true)))
                {
                    let sink = &body.body[id];
                    let expected_exit = if normal {
                        matches!(sink.terminator.kind, u::TerminatorKind::Abort(AbortKind::UndefinedBehavior))
                    } else {
                        matches!(sink.terminator.kind, u::TerminatorKind::UnwindResume | u::TerminatorKind::Abort(_))
                    };
                    if !sink.statements.is_empty() || !expected_exit {
                        return Err("borrowck adapter: implicit exit is not a terminal block".into());
                    }
                    info.points.push(BorrowckPoint {
                        location: BorrowckLocation {
                            block: id,
                            statement_index: 0,
                        },
                        synthetic: true,
                        polonius: polonius.map(|p| PoloniusPoint { start: p.mid, mid: p.mid }),
                        mir_origin: None,
                        mir_goto_target: None,
                        erased_reads_before: vec![],
                        erased_local_reads: vec![],
                        activates: vec![],
                        pointer_metadata: None,
                        before: after.clone(),
                        after: after.clone(),
                    });
                }
            }
            if mir_block.statements.is_empty() && mir.statement_index == 0 && before == after
                && !activations.contains_key(&mir)
                && let mir::TerminatorKind::FalseUnwind { real_target, .. } = mir_block.terminator().kind
                && facts.input_facts.is_some()
                && let Some(table) = &facts.location_table
                && !invalidated_points.contains(&table.start_index(mir))
                && !invalidated_points.contains(&table.mid_index(mir))
            {
                info.empty_false_unwinds.push(BorrowckFalseUnwind {
                    mir_block: mir.block.index(), real_target: real_target.index(),
                    before: after.clone(), folded_into: None,
                });
            }
            info.points.push(BorrowckPoint {
                location,
                synthetic: false,
                polonius,
                mir_origin: Some((mir.block.index(), mir.statement_index)),
                mir_goto_target: match mir_block.terminator().kind {
                    mir::TerminatorKind::Goto { target } | mir::TerminatorKind::FalseEdge { real_target: target, .. }
                        if mir.statement_index == mir_block.statements.len() => Some(target.index()),
                    _ => None,
                },
                erased_reads_before: erased_reads.remove(&mir).unwrap_or_default(),
                erased_local_reads,
                activates: activations.remove(&mir).unwrap_or_default(),
                pointer_metadata: mir_block.statements.get(mir.statement_index).and_then(|raw|
                    pointer_metadata(&raw.kind, block.statements.get(location.statement_index)
                        .map(|stmt| &stmt.kind), locals, tcx, &facts.body)),
                before,
                after,
            });
        }
        // A field declaration can still use `'static` while MIR represents
        // the corresponding local type argument with a fresh RegionVid.
        let inference = &facts.region_inference_context;
        regions.extend(info.mir_capture_uses.iter()
            .flat_map(|site| site.operand_regions.iter().copied())
            .map(ty::RegionVid::from_usize));
        let static_region = ty::RegionVid::from_usize(NLL_STATIC_REGION_VID);
        if regions.iter().any(|&region| inference.eval_equal(region, static_region)) {
            regions.insert(static_region);
        }
        for &longer in &regions {
            for &shorter in &regions {
                if inference.eval_outlives(longer, shorter) {
                    info.outlives.push(BorrowckOutlives {
                        longer: longer.index(),
                        shorter: shorter.index(),
                    });
                }
            }
        }
        Ok(())
    })();
    if let Err(reason) = result {
        info.unsupported = Some(reason);
    }
    info.points.sort_by_key(|p| p.location);
    info.body_fingerprint = borrowck_body_fingerprint(body);
    info
}
