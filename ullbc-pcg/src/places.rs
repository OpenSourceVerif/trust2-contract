//! Owned projection trees, indexed by the declaration order of Charon fields.
use crate::{
    AnalysisError, FieldInfo, LayoutProjection, LocalInfo, Place,
    input::{invalid, scalar, unsupported},
};
use charon_lib::ast::{self as a, *};
use std::collections::{BTreeMap, BTreeSet};

impl LocalInfo {
    pub(crate) fn is_static_region(&self, region: RegionId) -> bool {
        self.fields.iter().any(|field| field.static_region == Some(region))
    }

    pub fn contains(&self, parent: Place, mut place: Place) -> bool {
        if place.local() != self.id || parent.local() != self.id {
            return false;
        }
        loop {
            if place == parent {
                return true;
            }
            place = match place {
                Place::Field { .. } => self.field(place).unwrap().parent,
                Place::Deref(_) | Place::DerefPath { .. } | Place::DerefField { .. }
                | Place::DerefFieldPath { .. } => place.deref_parent().unwrap(),
                Place::Local(_) => return false,
            };
        }
    }
    pub fn is_borrowed(&self, place: Place) -> bool {
        if place.local() != self.id {
            return false;
        }
        let mut place = place;
        while let Some(field) = self.field(place) {
            place = field.parent;
        }
        place.deref_parent().is_some()
    }

    pub fn expansion_children(&self, base: Place, guide: Place) -> Vec<Place> {
        match self.field(guide).map(|f| f.projection) {
            Some(LayoutProjection::Downcast(_) | LayoutProjection::DynamicIndex(_) | LayoutProjection::Subslice { .. }) =>
                vec![guide],
            Some(LayoutProjection::ConstantIndex { min_length, from_end, .. }) =>
                self.children(base).filter(|&p| matches!(self.field(p).unwrap().projection,
                    LayoutProjection::ConstantIndex { min_length: n, from_end: end, .. }
                    if n == min_length && end == from_end)).collect(),
            _ => self.children(base).collect(),
        }
    }

    pub fn children(&self, base: Place) -> impl Iterator<Item = Place> + '_ {
        self.fields
            .iter()
            .enumerate()
            .filter_map(move |(projection, f)| {
                (f.parent == base).then_some(Place::Field {
                    local: self.id,
                    projection,
                })
            })
    }
    pub fn field(&self, place: Place) -> Option<&FieldInfo> {
        if let Place::Field { local, projection } = place
            && local == self.id
        {
            self.fields.get(projection)
        } else {
            None
        }
    }

    pub(crate) fn field_prefixes(&self, place: Place) -> impl Iterator<Item = Place> + '_ {
        std::iter::successors(Some(place), |&p| self.field(p).map(|field| field.parent))
    }

    pub(crate) fn is_variant_field(&self, place: Place) -> bool {
        self.field_prefixes(place).skip(1).any(|parent| {
            self.field(parent).is_some_and(|field| matches!(field.projection, LayoutProjection::Downcast(_)))
        })
    }
}

// MIR-PCG represents the whole value of an unexpanded ADT with its visible
// generic lifetime projections. Variant fields, indices and pointer projections
// still need separate acquisition rules when an instruction actually uses them.
fn no_lifetime_args(ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Literal(_) | TyKind::TypeVar(_) | TyKind::Never => true,
        TyKind::Array(element, _) | TyKind::Slice(element) | TyKind::RawPtr(element, _) => {
            no_lifetime_args(element)
        }
        TyKind::TraitType(..) => no_value_regions(ty, None),
        TyKind::Adt(t) => {
            t.generics.regions.is_empty() && t.generics.types.iter().all(no_lifetime_args)
        }
        _ => false,
    }
}

pub(crate) fn field_types(
    ty: &Ty,
    krate: Option<&TranslatedCrate>,
) -> Result<Vec<(Option<String>, Ty)>, AnalysisError> {
    let Some(tref) = ty.as_adt() else {
        return Err(unsupported(format!("unsupported place type {ty:?}")));
    };
    Ok(match tref.id {
        TypeId::Tuple => tref
            .generics
            .types
            .iter()
            .cloned()
            .map(|t| (None, t))
            .collect(),
        TypeId::Adt(id) => {
            let decl = krate.and_then(|k| k.type_decls.get(id)).ok_or_else(|| {
                unsupported("the type declaration is required to expand a struct")
            })?;
            if !tref.generics.matches(&decl.generics) {
                return Err(invalid(
                    "struct arguments do not match its type declaration",
                ));
            }
            let fs = match &decl.kind {
                TypeDeclKind::Struct(fs) => fs,
                // The compiler's empty arm occupies no payload storage. The
                // observed payload path carries its substituted type and regions.
                TypeDeclKind::Union(fs) if decl.item_meta.lang_item.as_deref() == Some("maybe_uninit")
                    && fs.len() == 2
                    && fs.get(FieldId::from(0)).is_some_and(|f| f.ty.is_unit()) => fs,
                TypeDeclKind::Enum(_) | TypeDeclKind::Union(_) | TypeDeclKind::Opaque
                    if no_lifetime_args(ty) =>
                {
                    return Ok(vec![]);
                }
                _ => return Err(unsupported("aggregate needs variant or region projections")),
            };
            fs.iter()
                .map(|f| (f.name.clone(), f.ty.clone().substitute(&tref.generics)))
                .collect()
        }
        TypeId::Builtin(_) if no_lifetime_args(ty) => vec![],
        _ => return Err(unsupported(format!("unsupported aggregate {ty:?}"))),
    })
}

// A type parameter has no visible lifetime projection in the generic body. Check
// concrete aggregates recursively before representing a whole referent as one place.
pub(crate) fn plain_value(ty: &Ty, krate: Option<&TranslatedCrate>, seen: &mut BTreeSet<Ty>) -> bool {
    if scalar(ty) || plain_pointer_value(ty)
        || matches!(ty.kind(), TyKind::FnPtr(_) | TyKind::TypeVar(_) | TyKind::Never)
    {
        return true;
    }
    if matches!(ty.kind(), TyKind::TraitType(..)) {
        return no_value_regions(ty, krate);
    }
    if let TyKind::Slice(element) | TyKind::Array(element, _) = ty.kind() {
        return plain_value(element, krate, seen);
    }
    if !seen.insert(ty.clone()) {
        return false;
    }
    let plain = field_types(ty, krate).is_ok_and(|fields| {
        fields
            .iter()
            .all(|(_, field)| plain_value(field, krate, seen))
    });
    seen.remove(ty);
    plain
}

/// An address value with no lifetime projection in the compiler type.
pub(crate) fn plain_pointer_value(ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::RawPtr(..)) && no_value_regions(ty, None)
}

pub(crate) fn no_value_regions(ty: &Ty, krate: Option<&TranslatedCrate>) -> bool {
    let mut regions = Vec::new();
    !matches!(ty.kind(), TyKind::Ref(..))
        && collect_type_regions(ty, &mut Vec::new(), &mut regions, krate).is_ok()
        && regions.is_empty()
}

/// The address uses type arguments separately from lifetime arguments.
/// Charon's closure ADT includes inherited lifetimes before its capture
/// arguments. Only lifetimes encountered in the captured values appear in
/// MIR-PCG's value projections.
fn closure_capture_slots(
    decl: &TypeDecl,
    generics: &GenericArgs,
) -> Result<Vec<usize>, AnalysisError> {
    let error = || unsupported("closure needs a verified capture-region mapping");
    let TypeDeclKind::Struct(fields) = &decl.kind else {
        return Err(error());
    };
    let scalar_or_param = |ty: &Ty| scalar(ty) || matches!(ty.kind(), TyKind::TypeVar(_));
    if !generics.types.iter().all(scalar_or_param)
        || decl.generics.regions.len() != generics.regions.len()
    {
        return Err(error());
    }
    let mut slots = Vec::new();
    for field in fields {
        let mut ty = &field.ty;
        while let TyKind::Ref(region, inner, _) = ty.kind() {
            let id = match region {
                Region::Var(DeBruijnVar::Bound(depth, id)) if *depth == DeBruijnId::zero() => id,
                Region::Var(DeBruijnVar::Free(id)) => id,
                _ => return Err(error()),
            };
            slots.push(id.index());
            ty = inner;
        }
        if !scalar_or_param(ty) {
            return Err(error());
        }
    }
    let Some(start) = generics.regions.len().checked_sub(slots.len()) else {
        return Err(error());
    };
    if !slots.iter().copied().eq(start..generics.regions.len()) {
        return Err(error());
    }
    Ok(slots)
}

fn collect_type_regions(
    ty: &Ty,
    path: &mut Vec<usize>,
    regions: &mut Vec<(Vec<usize>, usize, Region)>,
    krate: Option<&TranslatedCrate>,
) -> Result<(), AnalysisError> {
    let children: Vec<&Ty> = match ty.kind() {
        TyKind::Ref(region, inner, _) => {
            if !path.is_empty() {
                regions.push((path.clone(), 0, *region));
            }
            vec![inner]
        }
        TyKind::Adt(adt)
            if let TypeId::Adt(id) = adt.id
                && let Some(decl) = krate.and_then(|krate| krate.type_decls.get(id))
                && matches!(decl.src, ItemSource::Closure { .. })
                && !adt.generics.regions.is_empty() =>
        {
            for slot in closure_capture_slots(decl, &adt.generics)? {
                regions.push((
                    path.clone(),
                    slot,
                    adt.generics.regions[RegionId::from(slot)],
                ));
            }
            Vec::new()
        }
        TyKind::Adt(adt) => {
            for (slot, region) in adt.generics.regions.iter().enumerate() {
                regions.push((path.clone(), slot, *region));
            }
            adt.generics.types.iter().collect()
        }
        TyKind::TraitType(witness, _, own) if witness.trait_decl_ref.regions.is_empty() => {
            // MIR-PCG walks the arguments of an unnormalized projection, not
            // the trait evidence or the unknown fields of its result type.
            // Charon stores the parent and the item's own arguments separately.
            let parent = &witness.trait_decl_ref.skip_binder.generics;
            let mut slot = 0;
            let mut argument = 0;
            for group in [parent, own] {
                for &region in &group.regions {
                    regions.push((path.clone(), slot, region));
                    slot += 1;
                }
                for child in &group.types {
                    path.push(argument);
                    collect_type_regions(child, path, regions, krate)?;
                    path.pop();
                    argument += 1;
                }
            }
            return Ok(());
        }
        TyKind::DynTrait(predicate) => {
            let object_region = predicate
                .object_region()
                .ok_or_else(|| unsupported("trait object has no unique existential lifetime bound"))?;
            regions.push((path.clone(), 0, object_region));
            vec![]
        }
        TyKind::Slice(child) | TyKind::Array(child, _) | TyKind::RawPtr(child, _) => vec![child],
        // MIR-PCG skips the signature of a function pointer. Type parameters
        // contribute no concrete lifetime to a value in a generic body.
        TyKind::FnPtr(_) | TyKind::TypeVar(_) | TyKind::Literal(_) | TyKind::Never => Vec::new(),
        _ => {
            return Err(unsupported(format!(
                "type needs compiler lifetime projection mapping: {ty:?}"
            )));
        }
    };
    for (i, child) in children.into_iter().enumerate() {
        path.push(i);
        collect_type_regions(child, path, regions, krate)?;
        path.pop();
    }
    Ok(())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LayoutStep {
    Projection(LayoutProjection),
    Deref,
    RawDeref,
}

fn usize_literal(value: &ConstantExpr) -> Option<u64> {
    let ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Unsigned(UIntTy::Usize, n))) =
        value.kind else { return None };
    if value.ty != Ty::mk_usize() { return None; }
    u64::try_from(n).ok()
}

fn index_projection(elem: &ProjectionElem) -> Option<LayoutProjection> {
    match elem {
        ProjectionElem::Index { offset, from_end: false }
            if let a::Operand::Copy(index) = offset.as_ref()
                && let PlaceKind::Local(id) = index.kind
                && index.ty == Ty::mk_usize() => Some(LayoutProjection::DynamicIndex(id)),
        ProjectionElem::ConstantIndex { offset, min_length, from_end }
            if let a::Operand::Const(offset) = offset.as_ref() =>
            Some(LayoutProjection::ConstantIndex { offset: usize_literal(offset)?,
                min_length: *min_length, from_end: *from_end }),
        ProjectionElem::Subslice { from, to, from_end }
            if let (a::Operand::Const(from), a::Operand::Const(to)) = (from.as_ref(), to.as_ref()) =>
            Some(LayoutProjection::Subslice { from: usize_literal(from)?, to: usize_literal(to)?,
                from_end: *from_end }),
        _ => None,
    }
}

// Charon puts the selected variant and field in a single projection.
fn field_path(
    p: &a::Place, path: &mut Vec<LayoutStep>, owned_box: Option<TypeDeclId>,
) -> Option<(LocalId, bool)> {
    match &p.kind {
        PlaceKind::Local(id) => Some((*id, false)),
        PlaceKind::Projection(base, ProjectionElem::Deref)
            if box_pointee(&base.ty, owned_box).is_some() =>
        {
            let root = field_path(base, path, owned_box)?;
            path.push(LayoutStep::Projection(LayoutProjection::BoxDeref(())));
            Some(root)
        }
        PlaceKind::Projection(base, ProjectionElem::Deref)
            if matches!(base.ty.kind(), TyKind::Ref(..)) =>
        {
            if let PlaceKind::Local(id) = base.kind {
                Some((id, true))
            } else {
                let root = field_path(base, path, owned_box)?;
                path.push(LayoutStep::Deref);
                Some(root)
            }
        }
        PlaceKind::Projection(base, ProjectionElem::Deref) if plain_pointer_value(&base.ty) => {
            let root = field_path(base, path, owned_box)?;
            path.push(LayoutStep::RawDeref);
            Some(root)
        }
        PlaceKind::Projection(base, ProjectionElem::Field(kind, index)) => {
            let root = field_path(base, path, owned_box)?;
            if let FieldProjKind::Adt(_, Some(variant)) = kind {
                path.push(LayoutStep::Projection(LayoutProjection::Downcast(*variant)));
            }
            path.push(LayoutStep::Projection(LayoutProjection::Field(*index)));
            Some(root)
        }
        PlaceKind::Projection(base, elem) if let Some(projection) = index_projection(elem) => {
            let root = field_path(base, path, owned_box)?;
            path.push(LayoutStep::Projection(projection));
            Some(root)
        }
        _ => None,
    }
}

fn propagate_reference_field_paths(
    body: &charon_lib::ullbc_ast::BodyContents,
    owned: &mut BTreeMap<LocalId, BTreeSet<Vec<LayoutStep>>>,
    borrowed: &mut BTreeMap<LocalId, BTreeSet<Vec<LayoutStep>>>,
    owned_box: Option<TypeDeclId>,
) {
    use charon_lib::ullbc_ast::{Rvalue, Statement, StatementKind};

    type LayoutRoot = (LocalId, bool);
    struct Transfer {
        source: LayoutRoot,
        source_prefix: Vec<LayoutStep>,
        destination_prefix: Vec<LayoutStep>,
    }
    let mut transfers = Vec::new();
    let mut by_destination = BTreeMap::<LayoutRoot, Vec<usize>>::new();
    let mut link = |destination, source, source_prefix, destination_prefix| {
        by_destination.entry(destination).or_default().push(transfers.len());
        transfers.push(Transfer { source, source_prefix, destination_prefix });
    };
    let reference_local = |operand: &a::Operand| {
        if let a::Operand::Copy(place) | a::Operand::Move(place) = operand
            && let PlaceKind::Local(id) = place.kind
            && matches!(place.ty.kind(), TyKind::Ref(..))
        {
            Some(id)
        } else {
            None
        }
    };
    body.dyn_visit_in_body(|statement: &Statement| {
        let StatementKind::Assign(destination, value) = &statement.kind else { return };
        let PlaceKind::Local(target) = destination.kind else { return };
        match value {
            Rvalue::Use(operand, _) => {
                if let Some(source) = reference_local(operand) {
                    link((target, true), (source, true), vec![], vec![]);
                }
            }
            Rvalue::UnaryOp(UnOp::Cast(CastKind::Unsize(..)), operand)
                if let Some(source) = reference_local(operand)
                    && let TyKind::Ref(_, source_ty, source_kind) = operand.ty().kind()
                    && let TyKind::Ref(_, target_ty, target_kind) = destination.ty.kind()
                    && source_kind == target_kind
                    && let (TyKind::Array(from, _), TyKind::Slice(to)) = (source_ty.kind(), target_ty.kind())
                    && crate::input::compatible(from, to) =>
            {
                link((target, true), (source, true), vec![], vec![]);
            }
            Rvalue::Ref { place, kind: a::BorrowKind::Shared | a::BorrowKind::Mut | a::BorrowKind::TwoPhaseMut, .. } => {
                let mut prefix = Vec::new();
                if let Some(source) = field_path(place, &mut prefix, owned_box) {
                    link((target, true), source, prefix, vec![]);
                }
            }
            Rvalue::Aggregate(a::AggregateKind::Adt(ty, None, None), operands)
                if ty.id == TypeId::Tuple =>
            {
                for (index, operand) in operands.iter().enumerate() {
                    if let Some(source) = reference_local(operand) {
                        let prefix = vec![LayoutStep::Projection(LayoutProjection::Field(FieldId::from(index))), LayoutStep::Deref];
                        link((target, false), (source, true), vec![], prefix);
                    }
                }
            }
            _ => {}
        }
    });

    // Follow each observed access back to its possible original layouts.
    // A recursive reborrow can prepend another field at every loop iteration.
    // Stop a growing cycle while still propagating its explicitly used paths.
    let mut pending: Vec<_> = [(&*owned, false), (&*borrowed, true)].into_iter()
        .flat_map(|(paths, is_borrowed)| paths.iter().flat_map(move |(&local, paths)| {
            paths.iter().map(move |path| ((local, is_borrowed), path.clone(), BTreeMap::new()))
        })).collect();
    let mut visited = BTreeSet::new();
    while let Some((root, path, expanded)) = pending.pop() {
        if !visited.insert((root, path.clone(), expanded.clone())) {
            continue;
        }
        let (local, is_borrowed) = root;
        let paths = if is_borrowed { &mut *borrowed } else { &mut *owned };
        paths.entry(local).or_default().insert(path.clone());
        for &index in by_destination.get(&root).into_iter().flatten() {
            let transfer = &transfers[index];
            let Some(suffix) = path.strip_prefix(transfer.destination_prefix.as_slice())
                .filter(|suffix| !suffix.is_empty()) else { continue };
            let mut expanded = expanded.clone();
            if !transfer.source_prefix.is_empty() {
                let length = suffix.len();
                if expanded.get(&index).is_some_and(|&previous| length > previous) {
                    continue;
                }
                expanded.insert(index, length);
            }
            let mut source_path = transfer.source_prefix.clone();
            source_path.extend_from_slice(suffix);
            let (local, mut is_borrowed) = transfer.source;
            if !is_borrowed && source_path.first() == Some(&LayoutStep::Deref) {
                is_borrowed = true;
                source_path.remove(0);
            }
            if !source_path.is_empty() {
                pending.push(((local, is_borrowed), source_path, expanded));
            }
        }
    }
}

pub(crate) fn box_pointee(ty: &Ty, owned_box: Option<TypeDeclId>) -> Option<&Ty> {
    let adt = ty.as_adt()?;
    match adt.id {
        TypeId::Builtin(BuiltinTy::Box) => adt.generics.types.get(0),
        TypeId::Adt(id) if Some(id) == owned_box => adt.generics.types.get(0),
        _ => None,
    }
}

fn same_boxed_static_object(declared: &Ty, accessed: &Ty, owned_box: Option<TypeDeclId>) -> bool {
    let (Some(declared_object), Some(accessed_object)) =
        (box_pointee(declared, owned_box), box_pointee(accessed, owned_box)) else { return false; };
    if !matches!(declared_object.kind(), TyKind::DynTrait(pred) if pred.object_region() == Some(Region::Static))
        || !matches!(accessed_object.kind(), TyKind::DynTrait(pred) if matches!(pred.object_region(), Some(Region::Body(_))))
    {
        return false;
    }
    // MIR freshens the existential bound on the pointer and its type witness
    // at this field access. Keep every other region and trait argument.
    let mut declaration = declared.clone();
    declaration.dyn_visit_mut(|pred: &mut DynPredicate| {
        if pred.object_region() == Some(Region::Static) {
            let existential = pred.binder.skip_binder.clone().move_under_binder();
            if let Some(bound) = pred.binder.params.types_outlive.iter_mut().find(|bound|
                bound.regions.is_empty() && bound.skip_binder.0 == existential)
            {
                bound.skip_binder.1 = Region::Erased;
            }
        }
    });
    crate::input::compatible(&declaration, accessed)
}

pub(crate) struct Places {
    owned_box: Option<TypeDeclId>,
    static_region: RegionId,
    compiler_wrappers: BTreeSet<TypeDeclId>,
    named_constants: BTreeMap<GlobalDeclId, (GenericParams, Ty)>,
    const_parameters: BTreeMap<ConstGenericVarId, Ty>,
    pub locals: Vec<LocalInfo>,
    pub nested_input_referents: BTreeMap<(LocalId, RegionId), BTreeSet<Place>>,
    pub deref_types: BTreeMap<Place, DerefType>,
    pub raw_deref_fields: BTreeMap<Place, RefKind>,
    pub has_local_raw_deref: bool,
    pub strings: Vec<String>,
    pub byte_strings: Vec<Vec<u8>>,
    types: BTreeMap<Place, Ty>,
    variant_uses: BTreeMap<Ty, BTreeSet<VariantId>>,
}
/// Lifetimes visible on one referent and the pointer stored there, if any.
/// The first entry in a type's flattened slots can denote the same rustc
/// region at multiple depths. Resolve each layer against its declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DerefType {
    pub pointer: Option<(RegionId, crate::BorrowKind)>,
    pub dereferenced_kind: crate::BorrowKind,
    pub projections: Vec<RegionId>,
    pub through_shared: bool,
}
impl Places {
    pub fn new(
        body: &charon_lib::ullbc_ast::ExprBody,
        krate: Option<&TranslatedCrate>,
        facts: &BodyBorrowckInfo,
    ) -> Result<Self, AnalysisError> {
        let owned_box = krate.and_then(|k| k.type_decls.iter().find(|decl|
            decl.item_meta.lang_item.as_deref() == Some("owned_box")).map(|decl| decl.def_id));
        let mut result = Self {
            owned_box,
            static_region: RegionId::from(body.bound_body_regions),
            compiler_wrappers: krate.into_iter().flat_map(|k| k.type_decls.iter())
                .filter(|decl| matches!(decl.item_meta.lang_item.as_deref(),
                    Some("maybe_uninit" | "manually_drop" | "maybe_dangling")))
                .map(|decl| decl.def_id).collect(),
            named_constants: krate.into_iter().flat_map(|krate| krate.global_decls.iter())
                .filter(|decl| matches!(decl.global_kind, GlobalKind::NamedConst))
                .map(|decl| (decl.def_id, (decl.generics.clone(), decl.ty.clone())))
                .collect(),
            const_parameters: krate.and_then(|krate| krate.fun_decls.get(facts.function_id))
                .into_iter().flat_map(|fun| fun.generics.const_generics.iter())
                .map(|param| (param.index, param.ty.clone()))
                .collect(),
            locals: vec![],
            types: BTreeMap::new(),
            variant_uses: BTreeMap::new(),
            nested_input_referents: BTreeMap::new(),
            deref_types: BTreeMap::new(),
            raw_deref_fields: BTreeMap::new(),
            has_local_raw_deref: false,
            strings: Vec::new(),
            byte_strings: Vec::new(),
        };
        let mut strings = BTreeSet::new();
        let mut byte_strings = BTreeSet::new();
        body.body.dyn_visit_in_body(|constant: &ConstantExpr| {
            match &constant.kind {
                ConstantExprKind::Literal(Literal::Str(value)) => { strings.insert(value.clone()); }
                ConstantExprKind::Literal(Literal::ByteStr(value)) => { byte_strings.insert(value.clone()); }
                _ => {}
            }
        });
        result.strings = strings.into_iter().collect();
        result.byte_strings = byte_strings.into_iter().collect();
        // Keep layouts for whole-reference users unchanged. A projected body
        // also needs the layouts of possible reference sources after reborrows.
        let mut projected = false;
        let mut box_types = BTreeSet::new();
        let mut box_depth = 0;
        let mut owned_paths = BTreeMap::<LocalId, BTreeSet<Vec<LayoutStep>>>::new();
        let mut borrowed_paths = BTreeMap::<LocalId, BTreeSet<Vec<LayoutStep>>>::new();
        let mut direct_derefs = BTreeSet::new();
        body.body.dyn_visit_in_body(|p: &a::Place| {
            if let PlaceKind::Projection(base, ProjectionElem::Field(FieldProjKind::Adt(_, Some(v)), _)) = &p.kind {
                result.variant_uses.entry(base.ty.clone()).or_default().insert(*v);
            }
            if let PlaceKind::Projection(base, ProjectionElem::Deref) = &p.kind
                && let PlaceKind::Local(id) = base.kind
                && matches!(base.ty.kind(), TyKind::Ref(..))
            {
                direct_derefs.insert(id);
            }
            if let PlaceKind::Projection(base, ProjectionElem::Deref) = &p.kind
                && box_pointee(&base.ty, owned_box).is_some()
            {
                projected = true;
                box_types.insert(base.ty.clone());
                let mut depth = 0;
                let mut cursor = p;
                while let PlaceKind::Projection(parent, elem) = &cursor.kind {
                    depth += usize::from(matches!(elem, ProjectionElem::Deref) && box_pointee(&parent.ty, owned_box).is_some());
                    cursor = parent;
                }
                box_depth = box_depth.max(depth);
            }
            let mut path = Vec::new();
            if let Some((id, borrowed)) = field_path(p, &mut path, owned_box)
                && path.iter().any(|step| matches!(step, LayoutStep::Projection(_) | LayoutStep::RawDeref))
            {
                let uses = if borrowed { &mut borrowed_paths } else { &mut owned_paths };
                uses.entry(id).or_default().insert(path);
                projected |= borrowed;
            }
        });
        // FakeRead can be the only user of a projected place. The sidecar
        // records its checked rustc path even after the statement is erased.
        for read in facts.points.iter().flat_map(|point| &point.erased_local_reads) {
            if let (Some(local), [ErasedPlaceProjection::Deref]) =
                (read.local, read.projections.as_slice())
                && body.locals.locals.get(local).is_some_and(|root| matches!(root.ty.kind(), TyKind::Ref(..)))
            {
                direct_derefs.insert(local);
            }
            if let Some(local) = read.local {
                let (paths, field) = match read.projections.as_slice() {
                    [ErasedPlaceProjection::AdtField { variant: None, field, .. }] => (&mut owned_paths, *field),
                    [ErasedPlaceProjection::Deref, ErasedPlaceProjection::AdtField { variant: None, field, .. }] => {
                        projected = true;
                        (&mut borrowed_paths, *field)
                    }
                    _ => continue,
                };
                paths.entry(local).or_default().insert(vec![LayoutStep::Projection(LayoutProjection::Field(field))]);
            }
        }
        propagate_reference_field_paths(&body.body, &mut owned_paths, &mut borrowed_paths, owned_box);
        let nested: BTreeMap<_, _> = facts
            .nested_type_regions
            .iter()
            .map(|r| {
                (
                    (r.local, r.type_arguments.as_slice(), r.region_argument),
                    r.region,
                )
            })
            .collect();
        if nested.len() != facts.nested_type_regions.len() {
            return Err(invalid("duplicate region occurrence in local type"));
        }
        for (id, local) in body.locals.locals.iter_enumerated() {
            let mut info = LocalInfo {
                id,
                name: local.name.clone(),
                fields: vec![],
                type_regions: vec![],
            };
            let mut occurrences = Vec::new();
            collect_type_regions(&local.ty, &mut Vec::new(), &mut occurrences, krate)?;
            let outer = match local.ty.kind() {
                TyKind::Ref(Region::Body(r), _, _) => facts
                    .reference_regions
                    .iter()
                    .find(|source| source.local == id)
                    .map(|source| (*r, source.region)),
                _ => None,
            };
            let mut bindings: BTreeMap<_, _> = outer.into_iter().collect();
            let mut nested_seen = BTreeSet::new();
            for (path, slot, region) in occurrences {
                let Region::Body(body_region) = region else {
                    return Err(unsupported("non-body lifetime in compound local type"));
                };
                let Some(&compiler_region) = nested.get(&(id, path.as_slice(), slot)) else {
                    return Err(unsupported(format!(
                        "missing nested type-region binding for local {id}, path {path:?}, slot {slot}: {:?}",
                        local.ty,
                    )));
                };
                if let Some(old) = bindings.insert(body_region, compiler_region) {
                    if old != compiler_region {
                        return Err(unsupported(
                            "unified ULLBC region needs distinct compiler projections",
                        ));
                    }
                }
                let canonical = outer.filter(|(_, vid)| *vid == compiler_region)
                    .map_or(body_region, |(region, _)| region);
                // For a caller's chain of references, rustc binds each visible
                // lifetime to a typed input path. Follow this mapping even when
                // the same projection was relabelled and expanded repeatedly.
                if id.index() > 0 && id.index() <= body.locals.arg_count && !path.is_empty() {
                    let at_path = path.iter().try_fold(&local.ty, |ty, &index| match ty.kind() {
                        TyKind::Ref(_, child, _) if index == 0 => Some(child),
                        _ => None,
                    });
                    if at_path.is_some_and(|ty| matches!(ty.kind(), TyKind::Ref(..))) {
                        let origins = result.nested_input_referents.entry((id, canonical)).or_default();
                        origins.insert(Place::DerefPath { local: id, depth: path.len() + 1 });
                        if outer.is_some_and(|(_, vid)| vid == compiler_region) {
                            origins.insert(Place::Deref(id));
                        }
                    }
                }
                if nested_seen.insert(compiler_region) {
                    info.type_regions.push(crate::TypeRegionBinding {
                        body_region: canonical,
                        compiler_region,
                    });
                }
            }
            if matches!(local.ty.kind(), TyKind::Ref(_, inner, _) if matches!(inner.kind(), TyKind::Ref(..)))
                || borrowed_paths.contains_key(&id)
                || direct_derefs.contains(&id) && !info.type_regions.is_empty()
            {

                let canonical = |region: Region| -> Result<RegionId, AnalysisError> {
                    let Region::Body(r) = region else { return Err(unsupported("non-body reference chain region")); };
                    let vid = bindings.get(&r).ok_or_else(|| invalid("unbound reference chain region"))?;
                    outer.filter(|(_, compiler)| compiler == vid).map(|(r, _)| r)
                        .or_else(|| info.type_regions.iter().find(|b| b.compiler_region == *vid).map(|b| b.body_region))
                        .ok_or_else(|| invalid("unknown reference chain projection"))
                };
                let mut ty = &local.ty;
                let mut depth = 0;
                let mut through_shared = false;
                while let TyKind::Ref(_, inner, kind) = ty.kind() {
                    depth += 1;
                    through_shared |= *kind == RefKind::Shared;
                    let place = if depth == 1 { Place::Deref(id) } else { Place::DerefPath { local: id, depth } };
                    let mut occurrences = Vec::new();
                    collect_type_regions(inner, &mut vec![0; depth], &mut occurrences, krate)?;
                    let mut projections = Vec::new();
                    for (_, _, region) in occurrences {
                        let r = canonical(region)?;
                        if !projections.contains(&r) { projections.push(r); }
                    }
                    let pointer = match inner.kind() {
                        TyKind::Ref(region, _, kind) => Some((canonical(*region)?, if *kind == RefKind::Mut {
                            crate::BorrowKind::Mutable
                        } else { crate::BorrowKind::Shared })),
                        _ => None,
                    };
                    result.types.insert(place, inner.clone());
                    let dereferenced_kind = if *kind == RefKind::Mut {
                        crate::BorrowKind::Mutable
                    } else {
                        crate::BorrowKind::Shared
                    };
                    result.deref_types.insert(place, DerefType { pointer, dereferenced_kind, projections, through_shared });
                    ty = inner;
                }
            }
            if !info.type_regions.is_empty() {
                if let Some(paths) = owned_paths.get(&id) {
                    result.add_observed_fields(&mut info, Place::Local(id), &local.ty, None,
                        &paths.iter().map(Vec::as_slice).collect::<Vec<_>>(), krate, &bindings)?;
                }
                if let (Some(paths), TyKind::Ref(_, inner, _)) = (borrowed_paths.get(&id), local.ty.kind()) {
                    result.add_observed_fields(&mut info, Place::Deref(id), inner, None,
                        &paths.iter().map(Vec::as_slice).collect::<Vec<_>>(), krate, &bindings)?;
                }
                if id.index() > 0 && id.index() <= body.locals.arg_count {
                    // A lifetime carried by an argument field can name an
                    // inner referent even when ULLBC only moves the field.
                    for &place in result.deref_types.keys() {
                        if let Place::DerefFieldPath { local, .. } = place
                            && local == id
                            && let Some(parent) = place.deref_parent()
                            && let Some((region, _)) = result.deref_types.get(&parent).and_then(|layout| layout.pointer)
                        {
                            result.nested_input_referents.entry((id, region)).or_default().insert(place);
                        }
                    }
                }
                // Whole-value assignment has projections even when its fields
                // have never been unpacked. Projection instructions below
                // still require a precise field/deref expansion.
                result.types.insert(Place::Local(id), local.ty.clone());
                result.locals.push(info);
                continue;
            }
            let needs_observed_layout = |paths: &&BTreeSet<Vec<LayoutStep>>| paths.iter().flatten().any(|step|
                *step == LayoutStep::RawDeref || matches!(step, LayoutStep::Projection(p) if p.is_index()));
            let observed_borrowed = borrowed_paths.get(&id).filter(|paths| {
                needs_observed_layout(paths)
                    || local.ty.as_ref_or_ptr().is_some_and(|ty| !plain_value(ty, krate, &mut BTreeSet::new()))
            });
            if let Some(paths) = owned_paths.get(&id).filter(needs_observed_layout) {
                result.add_observed_fields(&mut info, Place::Local(id), &local.ty, None,
                    &paths.iter().map(Vec::as_slice).collect::<Vec<_>>(), krate, &bindings)?;
            } else if matches!(local.ty.kind(), TyKind::Ref(..)) && observed_borrowed.is_some() {
                result.types.insert(Place::Local(id), local.ty.clone());
            } else {
                result.add(&mut info, Place::Local(id), &local.ty, krate, &mut BTreeSet::new())?;
            }
            if projected && let TyKind::Ref(_, inner, _) = local.ty.kind() {
                if let Some(paths) = observed_borrowed {
                    result.add_observed_fields(&mut info, Place::Deref(id), inner, None,
                        &paths.iter().map(Vec::as_slice).collect::<Vec<_>>(), krate, &bindings)?;
                } else {
                    result.add(&mut info, Place::Deref(id), inner, krate, &mut BTreeSet::new())?;
                }
            }
            // Demand-bounded expansion stops recursive List/Box<List> layouts at
            // the depth actually used by this function (including alias sources).
            if box_depth > 0 {
                let mut seen = BTreeSet::new();
                for _ in 0..box_depth {
                    let pending: Vec<_> = result.types.iter()
                        .filter(|(p, t)| p.local() == id && box_types.contains(*t) && !seen.contains(*p))
                        .map(|(p, t)| (*p, box_pointee(t, owned_box).unwrap().clone()))
                        .collect();
                    if pending.is_empty() { break; }
                    for (base, target) in pending {
                        seen.insert(base);
                        // Observed index paths may already contain the owned pointee.
                        // Keep that place and its descendants for subsequent rounds.
                        if info.children(base).any(|child| {
                            info.field(child).unwrap().projection == LayoutProjection::BoxDeref(())
                        }) {
                            continue;
                        }
                        if !plain_value(&target, krate, &mut BTreeSet::new()) { continue; }
                        let pointee = Self::push_projection(&mut info, base, LayoutProjection::BoxDeref(()), None);
                        result.add(&mut info, pointee, &target, krate, &mut BTreeSet::new())?;
                    }
                }
            }
            result.locals.push(info);
        }
        Ok(result)
    }

    fn add(
        &mut self,
        info: &mut LocalInfo,
        place: Place,
        ty: &Ty,
        krate: Option<&TranslatedCrate>,
        ancestors: &mut BTreeSet<Ty>,
    ) -> Result<(), AnalysisError> {
        self.types.insert(place, ty.clone());
        // MIR's owned Box projection exposes the pointee. Its private
        // allocator/pointer representation is not a sibling in the PCG.
        if box_pointee(ty, self.owned_box).is_some() {
            return Ok(());
        }
        if matches!(ty.kind(), TyKind::Array(element, _) | TyKind::Slice(element) if plain_value(element, krate, ancestors)) {
            // Pointer metadata affects addressing elements; copying a reference
            // to the whole sequence only uses its outer lifetime projection.
            return Ok(());
        }
        if scalar(ty) || plain_pointer_value(ty)
            || matches!(ty.kind(), TyKind::FnPtr(_) | TyKind::TypeVar(_) | TyKind::Never)
            || matches!(ty.kind(), TyKind::TraitType(..)) && no_value_regions(ty, krate)
        {
            return Ok(());
        }
        if let TyKind::Ref(region, inner, kind) = ty.kind() {
            if matches!(place, Place::Local(_)) && plain_value(inner, krate, ancestors) {
                return Ok(());
            }
            if *region == Region::Static && *kind == RefKind::Shared
                && let Place::Field { projection, .. } = place
                && no_value_regions(inner, krate)
            {
                let field = &mut info.fields[projection];
                field.region = Some(self.static_region);
                field.static_region = Some(self.static_region);
                return Ok(());
            }
            return Err(unsupported(
                "embedded reference or unsupported referent layout",
            ));
        }
        if !ancestors.insert(ty.clone()) {
            return Err(unsupported("recursive projected variant or field layout"));
        }
        if let Some(adt) = ty.as_adt()
            && let TypeId::Adt(id) = adt.id
            && let Some(used) = self.variant_uses.get(ty).cloned()
        {
            let decl = krate.and_then(|krate| krate.type_decls.get(id))
                .ok_or_else(|| unsupported("variant projection needs the enum declaration"))?;
            let TypeDeclKind::Enum(variants) = &decl.kind else {
                return Err(invalid("downcast base is not an enum"));
            };
            if !adt.generics.matches(&decl.generics) {
                return Err(invalid("enum arguments differ from declaration"));
            }
            for id in used {
                let v = variants.get(id).ok_or_else(|| invalid("unknown downcast variant"))?;
                let cast = Self::push_projection(info, place, LayoutProjection::Downcast(id), Some(v.name.clone()));
                for (index, field) in v.fields.iter_enumerated() {
                    let sub = Self::push_projection(info, cast, LayoutProjection::Field(index), field.name.clone());
                    self.add(info, sub, &field.ty.clone().substitute(&adt.generics), krate, ancestors)?;
                }
            }
        } else {
            for (index, (name, ty)) in field_types(ty, krate)?.into_iter().enumerate() {
                let sub = Self::push_projection(info, place, LayoutProjection::Field(FieldId::from(index)), name);
                self.add(info, sub, &ty, krate, ancestors)?;
            }
        }
        ancestors.remove(ty);
        Ok(())
    }

    // Materialize all siblings at each observed level, but stop at unprojected
    // children (which can contain a recursive enum). Downcasts preserve the enum type.
    fn add_observed_fields(
        &mut self, info: &mut LocalInfo, base: Place, ty: &Ty, variant: Option<VariantId>,
        paths: &[&[LayoutStep]], krate: Option<&TranslatedCrate>, bindings: &BTreeMap<RegionId, usize>,
    ) -> Result<(), AnalysisError> {
        self.types.insert(base, ty.clone());
        // Even without an explicit dereference here, a field of reference
        // type can be moved and dereferenced through its destination later.
        // Only materialize a finite chain ending in a supported whole value.
        let mut implicit_path = Vec::new();
        if matches!(base, Place::Field { .. })
            && paths.iter().all(|path| path.is_empty())
        {
            let mut referent = ty;
            while let TyKind::Ref(_, inner, _) = referent.kind() {
                implicit_path.push(LayoutStep::Deref);
                referent = inner;
            }
            if !implicit_path.is_empty() && !plain_value(referent, krate, &mut BTreeSet::new()) {
                implicit_path.clear();
            }
        }
        let implicit_paths = [implicit_path.as_slice()];
        let paths = if implicit_path.is_empty() { paths } else { &implicit_paths };
        let deref_used = paths.iter().any(|p| p.first() == Some(&LayoutStep::Deref));
        let static_region = self.static_region;
        let canonical = |r: Region| {
            if r == Region::Static {
                return Ok(static_region);
            }
            let Region::Body(id) = r else { return Err(unsupported("projected field needs a body region")); };
            let compiler = bindings.get(&id).ok_or_else(|| unsupported("field lifetime lacks compiler binding"))?;
            info.type_regions.iter().find(|r| r.compiler_region == *compiler).map(|r| r.body_region)
                .ok_or_else(|| unsupported("field lifetime lacks canonical compiler binding"))
        };
        let through_shared = std::iter::successors(Some(base), |&p| info.field(p).map(|f| f.parent))
            .find_map(|p| self.deref_types.get(&p))
            .is_some_and(|ty| ty.through_shared);
        if let Place::Field { projection, .. } = base {
            let field = &mut info.fields[projection];
            let mut occurrences = vec![];
            collect_type_regions(ty, &mut Vec::new(), &mut occurrences, krate)?;
            if let TyKind::Ref(region, _, _) = ty.kind() {
                field.region = Some(canonical(*region)?);
            }
            for (_, _, region) in occurrences {
                let region = canonical(region)?;
                if field.region != Some(region) && !field.type_regions.contains(&region) {
                    field.type_regions.push(region);
                }
            }
            if field.region == Some(static_region) || field.type_regions.contains(&static_region) {
                field.static_region = Some(static_region);
            }
        }
        let guides: BTreeSet<_> = paths.iter().filter_map(|p| p.first().copied()).collect();
        if guides.is_empty() { return Ok(()); }
        if guides.contains(&LayoutStep::RawDeref) {
            let TyKind::RawPtr(pointee, kind) = ty.kind() else {
                return Err(invalid("raw dereference path needs a raw pointer"));
            };
            if guides.len() != 1 || !plain_pointer_value(ty) {
                return Err(unsupported("raw-pointer dereference needs a typed pointee without lifetime projections"));
            }
            let child = base.deref_child();
            if matches!(base, Place::Local(_)) {
                self.has_local_raw_deref = true;
            } else {
                self.raw_deref_fields.insert(child, *kind);
            }
            let nested = paths.iter().filter_map(|p| p.get(1..)).collect::<Vec<_>>();
            return self.add_observed_fields(info, child, pointee, None, &nested, krate, bindings);
        }
        if deref_used {
            let TyKind::Ref(_, pointee, kind) = ty.kind() else {
                return Err(unsupported("nested dereference needs a reference type"));
            };
            if guides.len() != 1 {
                return Err(invalid("reference path contains a non-dereference projection"));
            }
            let child = base.deref_child();
            let borrow_kind = |kind| if kind == RefKind::Mut { crate::BorrowKind::Mutable } else { crate::BorrowKind::Shared };
            let mut regions = Vec::new();
            collect_type_regions(pointee, &mut vec![0], &mut regions, krate)?;
            let mut projections = Vec::new();
            for (_, _, region) in regions {
                let region = canonical(region)?;
                if !projections.contains(&region) { projections.push(region); }
            }
            let pointer = match pointee.kind() {
                TyKind::Ref(r, _, k) => Some((canonical(*r)?, borrow_kind(*k))),
                _ => None,
            };
            self.deref_types.insert(child, DerefType {
                pointer, projections, dereferenced_kind: borrow_kind(*kind),
                through_shared: through_shared || *kind == RefKind::Shared,
            });
            let nested = paths.iter().filter_map(|p| p.get(1..)).collect::<Vec<_>>();
            return self.add_observed_fields(info, child, pointee, None, &nested, krate, bindings);
        }
        if let Some(pointee) = box_pointee(ty, self.owned_box) {
            let guide = LayoutProjection::BoxDeref(());
            if guides != BTreeSet::from([LayoutStep::Projection(guide)]) || variant.is_some() {
                return Err(invalid("Box projection must dereference its owned pointee"));
            }
            let child = Self::push_projection(info, base, guide, None);
            let paths = paths.iter().filter_map(|p| p.get(1..)).collect::<Vec<_>>();
            return self.add_observed_fields(info, child, pointee, None, &paths, krate, bindings);
        }
        if let Some(element) = ty.as_array_or_slice() {
            let array_len = match ty.kind() {
                TyKind::Array(_, length) => usize_literal(length),
                _ => None,
            };
            let mut children = BTreeMap::new();
            for guide in guides {
                match guide {
                    LayoutStep::Projection(proj @ LayoutProjection::DynamicIndex(_)) => {
                        children.insert(proj, element.clone());
                    }
                    LayoutStep::Projection(LayoutProjection::ConstantIndex { offset, min_length, from_end }) => {
                        if (from_end && !(1..=min_length).contains(&offset))
                            || (!from_end && offset >= min_length)
                            || array_len.is_some_and(|len| len < min_length)
                        {
                            return Err(invalid("constant index exceeds its MIR bounds"));
                        }
                        let first = u64::from(from_end);
                        for i in 0..min_length {
                            children.insert(LayoutProjection::ConstantIndex {
                                offset: i + first, min_length, from_end,
                            }, element.clone());
                        }
                    }
                    LayoutStep::Projection(proj @ LayoutProjection::Subslice { from, to, from_end }) => {
                        let result = if let Some(len) = array_len {
                            let end = if from_end { len.checked_sub(to) } else { Some(to).filter(|&to| to <= len) };
                            let size = end.and_then(|end| end.checked_sub(from))
                                .ok_or_else(|| invalid("subslice exceeds the array bounds"))?;
                            Ty::new(TyKind::Array(element.clone(), Box::new(ConstantExpr::mk_usize(
                                ScalarValue::Unsigned(UIntTy::Usize, u128::from(size))))))
                        } else if matches!(ty.kind(), TyKind::Slice(_)) && (from_end || from <= to) {
                            ty.clone()
                        } else {
                            return Err(unsupported("subslice needs a known array length or a slice"));
                        };
                        children.insert(proj, result);
                    }
                    _ => return Err(unsupported("array or slice projection needs a validated index")),
                }
            }
            for (projection, ty) in children {
                let child = Self::push_projection(info, base, projection, None);
                let next: Vec<_> = paths.iter().filter_map(|p| p.split_first())
                    .filter_map(|(g, rest)| (*g == LayoutStep::Projection(projection)).then_some(rest)).collect();
                self.add_observed_fields(info, child, &ty, None, &next, krate, bindings)?;
            }
            return Ok(());
        }
        let adt = ty.as_adt().ok_or_else(|| unsupported("field path needs an aggregate"))?;
        let decl = match adt.id {
            TypeId::Adt(id) => krate.and_then(|k| k.type_decls.get(id)),
            _ => None,
        };
        let fields: Vec<_> = if let Some(variant) = variant {
            let decl = decl.ok_or_else(|| invalid("missing enum declaration"))?;
            let TypeDeclKind::Enum(variants) = &decl.kind else { return Err(invalid("variant of non-enum")); };
            variants.get(variant).ok_or_else(|| invalid("unknown enum variant"))?.fields.iter()
                .map(|f| (f.name.clone(), f.ty.clone().substitute(&adt.generics))).collect()
        } else if let Some(decl) = decl && let TypeDeclKind::Enum(variants) = &decl.kind {
            if !adt.generics.matches(&decl.generics) { return Err(invalid("enum arguments differ from declaration")); }
            for guide in guides {
                let LayoutStep::Projection(LayoutProjection::Downcast(id)) = guide else { return Err(invalid("enum field lacks a variant")); };
                let v = variants.get(id).ok_or_else(|| invalid("unknown enum variant"))?;
                let child = Self::push_projection(info, base, LayoutProjection::Downcast(id), Some(v.name.clone()));
                let next: Vec<_> = paths.iter().filter_map(|p| p.split_first())
                    .filter_map(|(g, rest)| (*g == guide).then_some(rest)).collect();
                self.add_observed_fields(info, child, ty, Some(id), &next, krate, bindings)?;
            }
            return Ok(());
        } else { field_types(ty, krate)? };
        for (index, (name, ty)) in fields.into_iter().enumerate() {
            let guide = LayoutProjection::Field(FieldId::from(index));
            let child = Self::push_projection(info, base, guide, name);
            let next: Vec<_> = paths.iter().filter_map(|p| p.split_first())
                .filter_map(|(g, rest)| (*g == LayoutStep::Projection(guide)).then_some(rest)).collect();
            self.add_observed_fields(info, child, &ty, None, &next, krate, bindings)?;
        }
        Ok(())
    }

    fn push_projection(info: &mut LocalInfo, parent: Place, projection: LayoutProjection, name: Option<String>) -> Place {
        let sub = Place::Field { local: info.id, projection: info.fields.len() };
        info.fields.push(FieldInfo { parent, projection, name, region: None, static_region: None, type_regions: vec![] });
        sub
    }

    /// Charon can represent an unevaluated Rust constant as a copy from a
    /// global. A by-value constant with no lifetime slots has no PCG place.
    pub fn union_places(&self, krate: Option<&TranslatedCrate>) -> BTreeSet<Place> {
        self.types.iter().filter_map(|(&place, ty)| {
            let TypeId::Adt(id) = ty.as_adt()?.id else { return None };
            matches!(krate?.type_decls.get(id)?.kind, TypeDeclKind::Union(_)).then_some(place)
        }).collect()
    }

    pub fn named_constant_operand(&self, global: &GlobalDeclRef, ty: &Ty) -> bool {
        let Some((params, declared)) = self.named_constants.get(&global.id) else { return false };
        if !global.generics.matches(params)
            || !crate::input::compatible(&declared.clone().substitute(&global.generics), ty)
            || matches!(ty.kind(), TyKind::Ref(..))
        {
            return false;
        }
        no_value_regions(ty, None)
    }

    pub fn const_parameter_operand(&self, variable: ConstGenericDbVar, ty: &Ty) -> bool {
        let id = match variable {
            DeBruijnVar::Bound(depth, id) if depth == DeBruijnId::zero() => id,
            DeBruijnVar::Free(id) => id,
            _ => return false,
        };
        scalar(ty) && self.const_parameters.get(&id) == Some(ty)
    }

    pub fn lower(&self, p: &a::Place) -> Result<Place, AnalysisError> {
        let place = match &p.kind {
            PlaceKind::Local(id) => Place::Local(*id),
            PlaceKind::Projection(base, ProjectionElem::Deref) => {
                if let TyKind::RawPtr(pointee, _) = base.ty.kind() {
                    if !plain_pointer_value(&base.ty) || !crate::input::compatible(pointee, &p.ty) {
                        return Err(unsupported("raw-pointer dereference needs a typed pointee without lifetime projections"));
                    }
                    let pointer = self.lower(base)?;
                    let target = pointer.deref_child();
                    if matches!(pointer, Place::Local(_)) || self.raw_deref_fields.contains_key(&target) {
                        return Ok(target);
                    }
                    return Err(unsupported("raw-pointer dereference of a projected pointer needs a typed field layout"));
                }
                if let Some(target) = box_pointee(&base.ty, self.owned_box) {
                    if !crate::input::compatible(target, &p.ty) {
                        return Err(invalid("box projection type differs from its pointee"));
                    }
                    let parent = self.lower(base)?;
                    let layout = &self.locals[parent.local().index()];
                    return layout.children(parent).find(|child| {
                        layout.field(*child).is_some_and(|f| matches!(f.projection, LayoutProjection::BoxDeref(())))
                    }).ok_or_else(|| unsupported("box pointee needs its typed projection layout"));
                }
                let parent = self.lower(base)?;
                let child = parent.deref_child();
                if self.deref_types.contains_key(&child) {
                    if self.types.get(&child).is_some_and(|declared| crate::input::compatible(declared, &p.ty))
                        && matches!(base.ty.kind(), TyKind::Ref(_, inner, _) if crate::input::compatible(inner, &p.ty))
                    {
                        return Ok(child);
                    }
                    return Err(invalid("nested dereference differs from its declaration"));
                }
                let Place::Local(id) = parent else {
                    return Err(unsupported("nested dereference"));
                };
                if !self.locals[id.index()].type_regions.is_empty() {
                    return Err(unsupported("dereference requires nested lifetime projection expansion"));
                }
                if !matches!(base.ty.kind(),TyKind::Ref(_,inner,_) if inner==&p.ty) {
                    return Err(invalid("dereference type mismatch"));
                }
                return Ok(Place::Deref(id));
            }
            PlaceKind::Projection(base, ProjectionElem::Field(kind, index)) => {
                let mut parent = self.lower(base)?;
                match (kind, base.ty.as_adt()) {
                    (FieldProjKind::Tuple(n), Some(t))
                        if t.id == TypeId::Tuple && t.generics.types.len() == *n => {}
                    (FieldProjKind::Adt(id, None), Some(t)) if t.id == TypeId::Adt(*id) => {}
                    (FieldProjKind::Adt(id, Some(v)), Some(t)) if t.id == TypeId::Adt(*id) => {
                        let local = parent.local();
                        let layout = &self.locals[local.index()];
                        parent = layout.children(parent).find(|&child|
                            layout.field(child).unwrap().projection == LayoutProjection::Downcast(*v))
                            .ok_or_else(|| unsupported("downcast has no validated variant layout"))?;
                    }
                    _ => return Err(invalid("field projection does not match its type")),
                }
                let local = parent.local();
                let projection = self.locals[local.index()]
                    .fields
                    .iter()
                    .position(|f| f.parent == parent && f.projection == LayoutProjection::Field(*index))
                    .ok_or_else(|| unsupported("field unavailable in this place layout"))?;
                Place::Field { local, projection }
            }
            PlaceKind::Projection(base, elem) if let Some(guide) = index_projection(elem) => {
                if let LayoutProjection::DynamicIndex(index) = guide
                    && self.types.get(&Place::Local(index)) != Some(&Ty::mk_usize())
                {
                    return Err(invalid("index must refer to a usize local"));
                }
                let parent = self.lower(base)?;
                let local = parent.local();
                let projection = self.locals[local.index()].fields.iter()
                    .position(|f| f.parent == parent && f.projection == guide)
                    .ok_or_else(|| unsupported("index unavailable in this place layout"))?;
                Place::Field { local, projection }
            }
            _ => return Err(unsupported("index, raw-pointer or global projection")),
        };
        let declared = self.types.get(&place);
        let reference_field = self.locals[place.local().index()].field(place).is_some_and(|f| f.region.is_some() || !f.type_regions.is_empty());
        let same_compiler_wrapper = declared.and_then(Ty::as_adt).zip(p.ty.as_adt()).is_some_and(|(left, right)| {
            // The field declaration can use an implied trait witness while
            // the MIR place carries the compiler's direct witness. Both must
            // refer to the same predicate and the same concrete wrapper.
            left.id == right.id && matches!(left.id, TypeId::Adt(id) if self.compiler_wrappers.contains(&id))
                && no_lifetime_args(&p.ty) && left.generics.regions == right.generics.regions
                && left.generics.types == right.generics.types && left.generics.const_generics == right.generics.const_generics
                && left.generics.trait_refs.len() == right.generics.trait_refs.len()
                && left.generics.trait_refs.iter().zip(right.generics.trait_refs.iter())
                    .all(|(l, r)| l.trait_decl_ref == r.trait_decl_ref)
        });
        let compatible_field = reference_field && declared.is_some_and(|ty| {
            crate::input::compatible(ty, &p.ty) || same_boxed_static_object(ty, &p.ty, self.owned_box)
        });
        if declared != Some(&p.ty) && !compatible_field && !same_compiler_wrapper
        {
            return Err(invalid("place type differs from its declaration"));
        }
        Ok(place)
    }
}
