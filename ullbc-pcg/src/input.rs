//! Validate the closed supported fragment before using local reference liveness.
use crate::places::{Places, box_pointee, no_value_regions, plain_pointer_value};
use crate::{AnalysisError as Error, BorrowKind, ErrorKind, Location, Place};
use charon_lib::{
    ast::{self as a, *},
    ullbc_ast as u,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) fn unsupported(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Unsupported, message)
}
pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Operand {
    Constant,
    StringLiteral(StringLiteralId),
    Copy(Place),
    Move(Place),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StringLiteralId {
    pub index: usize,
    pub bytes: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Rhs {
    Use(Operand),
    ThreadLocalRef,
    ConstantReference { global: GlobalDeclId, promoted: Option<usize>, regions: Vec<usize> },
    StringLiteral { literal: StringLiteralId, compiler_region: usize },
    Unsize(Operand),
    RawAddress { place: Place, mutable: bool },
    RawPointerCast(Operand),
    Borrow(BorrowKind, Place),
    FakeBorrow(Place),
    Operands(Vec<Operand>),
    Aggregate(Vec<Operand>),
    Closure(Vec<Operand>),
    Call {
        callee: crate::CallTarget,
        function_operand: Option<Operand>,
        arguments: Vec<Operand>,
        shape: CallShape,
    },
}
#[derive(Clone, Debug)]
pub(crate) enum CallShape {
    Compiler(Box<BorrowckCallSignature>),
    Legacy(Vec<BTreeSet<LocalId>>),
}
#[derive(Clone, Debug)]
pub(crate) enum Operation {
    Allocate(LocalId),
    Deallocate(LocalId),
    /// A compiler read retained only in the borrow-checking boundary record.
    ErasedRead(Place),
    Assign(Place, Rhs),
    Nop,
    Goto,
    Inspect(Operand),
    SpecRead(Vec<Operand>),
    Mention(Place),
    SetDiscriminant(Place),
    Drop(Place),
    Return,
}
impl Program {
    pub fn carries_regions(&self, id: LocalId) -> bool {
        self.references.contains(&id)
            || self
                .locals
                .get(id.index())
                .is_some_and(|l| !l.type_regions.is_empty())
    }

    pub fn tracks_pointer_use(&self, id: LocalId) -> bool {
        self.carries_regions(id) || self.raw_pointers.contains(&id)
    }
}

impl Operation {
    pub fn operands(&self) -> impl Iterator<Item = &Operand> {
        let (callee, values): (Option<&Operand>, &[Operand]) = match self {
            Self::Assign(_, Rhs::Use(op) | Rhs::Unsize(op) | Rhs::RawPointerCast(op)) | Self::Inspect(op) => {
                (None, std::slice::from_ref(op))
            }
            Self::SpecRead(ops) | Self::Assign(_, Rhs::Operands(ops) | Rhs::Aggregate(ops) | Rhs::Closure(ops)) => (None, ops),
            Self::Assign(_, Rhs::Call { function_operand, arguments, .. }) =>
                (function_operand.as_ref(), arguments),
            _ => (None, &[]),
        };
        callee.into_iter().chain(values)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Program {
    pub union_places: BTreeSet<Place>,
    pub deref_types: BTreeMap<Place, crate::places::DerefType>,
    pub raw_deref_fields: BTreeMap<Place, RefKind>,
    pub strings: Vec<String>,
    pub byte_strings: Vec<Vec<u8>>,
    pub nested_input_referents: BTreeMap<(LocalId, RegionId), BTreeSet<Place>>,
    pub blocks: BTreeMap<u::BlockId, Block>,
    pub locals: Vec<crate::LocalInfo>,
    pub references: BTreeSet<LocalId>,
    pub raw_pointers: BTreeSet<LocalId>,
    pub explicit_storage: BTreeSet<LocalId>,
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub operations: Vec<Operation>,
    pub successors: Vec<u::BlockId>,
    pub predecessors: Vec<u::BlockId>,
}

pub(crate) fn scalar(ty: &Ty) -> bool {
    ty.is_unit() || matches!(ty.kind(), TyKind::Literal(_))
}
pub(crate) fn compatible(left: &Ty, right: &Ty) -> bool {
    if left == right {
        return true;
    }
    if let (TyKind::Ref(_, l, lm), TyKind::Ref(_, r, rm)) = (left.kind(), right.kind()) {
        return lm == rm && compatible(l, r);
    }
    // rustc/Charon freshens body lifetimes independently in the constructor,
    // the destination and its trait witnesses (including the implicit Sized
    // witness). Keep item/bound lifetimes, type identities and impls intact.
    fn body_shape(ty: &Ty) -> Ty {
        let mut shape = ty.clone();
        shape.dyn_visit_mut(|r: &mut Region| {
            if matches!(r, Region::Body(_)) {
                *r = Region::Erased;
            }
        });
        // Substitution may leave a projected supertrait witness where the
        // caller already has the concrete evidence from the same builtin impl.
        // Resolve only the recorded parent at the requested index, and check
        // its full predicate (including the type arguments and binder).
        shape.dyn_visit_mut(|witness: &mut TraitRef| {
            if let TraitRefKind::ParentClause(parent, index) = &witness.kind
                && let TraitRefKind::BuiltinOrAuto { parent_trait_refs, .. } = &parent.kind
                && let Some(resolved) = parent_trait_refs.get(*index)
                && resolved.trait_decl_ref == witness.trait_decl_ref
            {
                *witness = resolved.clone();
            }
        });
        shape
    }
    body_shape(left) == body_shape(right)
}
fn local_ty(locals: &Locals, id: LocalId) -> Result<&Ty, Error> {
    locals
        .locals
        .get(id)
        .map(|l| &l.ty)
        .ok_or_else(|| invalid(format!("unknown local {id}")))
}
fn constant(c: &ConstantExpr) -> bool {
    match (&c.kind, c.ty.kind()) {
        (
            ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Signed(kind, _))),
            TyKind::Literal(LiteralTy::Int(ty)),
        ) => kind == ty,
        (
            ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Unsigned(kind, _))),
            TyKind::Literal(LiteralTy::UInt(ty)),
        ) => kind == ty,
        (ConstantExprKind::Literal(Literal::Float(v)), TyKind::Literal(LiteralTy::Float(t))) => {
            v.ty == *t
        }
        (ConstantExprKind::Literal(Literal::Bool(_)), TyKind::Literal(LiteralTy::Bool))
        | (ConstantExprKind::Literal(Literal::Char(_)), TyKind::Literal(LiteralTy::Char)) => true,
        (ConstantExprKind::Adt(None, fields), _) => fields.is_empty() && c.ty.is_unit(),
        _ => false,
    }
}
fn string_literal(constant: &ConstantExpr, places: &Places) -> Option<StringLiteralId> {
    let TyKind::Ref(_, inner, RefKind::Shared) = constant.ty.kind() else { return None; };
    match &constant.kind {
        ConstantExprKind::Literal(Literal::Str(value))
            if inner.as_adt().is_some_and(|adt| adt.id == TypeId::Builtin(BuiltinTy::Str)) =>
            Some(StringLiteralId { index: places.strings.binary_search(value).ok()?, bytes: false }),
        ConstantExprKind::Literal(Literal::ByteStr(value))
            if matches!(inner.kind(), TyKind::Array(element, len)
                if matches!(element.kind(), TyKind::Literal(LiteralTy::UInt(UIntTy::U8)))
                    && matches!(len.kind, ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Unsigned(UIntTy::Usize, n))) if n == value.len() as u128)) =>
            Some(StringLiteralId { index: places.byte_strings.binary_search(value).ok()?, bytes: true }),
        _ => None,
    }
}

fn operand(op: &a::Operand, expected: &Ty, places: &Places) -> Result<Operand, Error> {
    match op {
        a::Operand::Const(c) if compatible(&c.ty, expected) && constant(c) => Ok(Operand::Constant),
        a::Operand::Const(c)
            if compatible(&c.ty, expected)
                && match &c.kind {
                    ConstantExprKind::Global(global) => places.named_constant_operand(global, &c.ty),
                    ConstantExprKind::Var(variable) => places.const_parameter_operand(*variable, &c.ty),
                    _ => false,
                } =>
        {
            Ok(Operand::Constant)
        }
        a::Operand::Copy(p) | a::Operand::Move(p) if compatible(&p.ty, expected) => place_operand(op, p, places),
        _ => Err(unsupported("operand constant/type/operation")),
    }
}

fn place_operand(op: &a::Operand, place: &a::Place, places: &Places) -> Result<Operand, Error> {
    if matches!(op, a::Operand::Copy(_))
        && let PlaceKind::Global(global) = &place.kind
        && places.named_constant_operand(global, &place.ty)
    {
        return Ok(Operand::Constant);
    }
    let lowered = places.lower(place)?;
    if matches!(op, a::Operand::Copy(_)) {
        if matches!(place.ty.kind(), TyKind::Ref(_, _, RefKind::Mut)) {
            return Err(unsupported("copy of mutable reference"));
        }
        Ok(Operand::Copy(lowered))
    } else {
        Ok(Operand::Move(lowered))
    }
}

fn length_type_matches(place: &a::Place, ty: &Ty, length: Option<&ConstantExpr>) -> bool {
    compatible(ty, &place.ty) && match (place.ty.kind(), length) {
        (TyKind::Array(_, count), Some(length)) => count.as_ref() == length,
        (TyKind::Slice(_), None) => true,
        _ => false,
    }
}

/// Charon gives a subslice its own length. Check the fresh locals and the
/// exact endpoint computation in the synthetic prefix of this borrow.
fn subslice_metadata_matches(
    borrowed: &a::Place,
    metadata: &a::Operand,
    synthetic_prefix: &[u::Statement],
    mir_locals: &[Option<usize>],
) -> bool {
    let Some((base, ProjectionElem::Subslice { from, to, from_end })) = borrowed.as_projection()
    else { return false; };
    let usize_ty = Ty::mk_usize();
    let temporary = |place: &a::Place| {
        place.as_local().filter(|id| place.ty == usize_ty && mir_locals.get(id.index()) == Some(&None))
    };
    let [prefix @ .., result_live, result_assign] = synthetic_prefix else { return false; };
    let (a::Operand::Copy(result), u::StatementKind::StorageLive(result_live),
         u::StatementKind::Assign(dst, Rvalue::BinaryOp(BinOp::Sub(OverflowMode::UB), upper, lower))) =
        (metadata, &result_live.kind, &result_assign.kind)
    else { return false; };
    if dst != result || temporary(result) != Some(*result_live) || lower != from.as_ref()
        || lower.ty() != &usize_ty || upper.ty() != &usize_ty
    {
        return false;
    }
    if !from_end {
        return upper == to.as_ref();
    }
    let [.., length_live, length_assign, end_live, end_assign, length_dead] = prefix
    else { return false; };
    let (u::StatementKind::StorageLive(length_live),
        u::StatementKind::Assign(length_dst, Rvalue::Len(source, ty, count)),
        u::StatementKind::StorageLive(end_live),
        u::StatementKind::Assign(end_dst,
            Rvalue::BinaryOp(BinOp::Sub(OverflowMode::UB), a::Operand::Copy(length), offset)),
        u::StatementKind::StorageDead(length_dead), a::Operand::Copy(end)) = (
            &length_live.kind, &length_assign.kind, &end_live.kind, &end_assign.kind, &length_dead.kind, upper,
        ) else { return false; };
    end_dst == end && temporary(end) == Some(*end_live)
        && length_dst == length && temporary(length) == Some(*length_live)
        && length_live == length_dead && end_live != length_live
        && end_live != result_live && length_live != result_live
        && source == base && length_type_matches(source, ty, count.as_deref())
        && offset == to.as_ref() && offset.ty() == &usize_ty
}

/// Charon's unsized tail projections reuse metadata from the closest dereference.
fn borrow_metadata_matches(
    borrowed: &a::Place,
    metadata: &a::Operand,
    krate: Option<&TranslatedCrate>,
    params: Option<&GenericParams>,
    sized_associated: bool,
) -> bool {
    let expected = if let Some(krate) = krate {
        borrowed.ty.get_ptr_metadata(krate).into_type()
    } else {
        match borrowed.ty.kind() {
            TyKind::DynTrait(_) => return false,
            TyKind::Slice(_) => Ty::mk_usize(),
            _ if borrowed.ty.is_str() => Ty::mk_usize(),
            _ => Ty::mk_unit(),
        }
    };
    if matches!(metadata, a::Operand::Const(c) if c.ty.is_unit() && constant(c)) {
        // Charon uses a unit operand when an otherwise symbolic type
        // parameter has a Sized bound in the body.
        if sized_associated || expected.is_unit() {
            return true;
        }
        let (Some(krate), TyKind::PtrMetadata(ty)) = (krate, expected.kind()) else { return false; };
        return matches!(ty.kind(), TyKind::TypeVar(_)) && (krate.options.hide_marker_traits
            || params.is_some_and(|params| params.trait_clauses.iter().any(|clause| {
                let trait_ref = clause.trait_.clone().erase();
                trait_ref.generics.types.get(TypeVarId::ZERO) == Some(ty)
                    && krate.trait_decls.get(trait_ref.id)
                        .and_then(|decl| decl.item_meta.lang_item.clone()) == Some("sized".into())
            })));
    }
    let a::Operand::Copy(meta) = metadata else { return false; };
    let PlaceKind::Projection(pointer, ProjectionElem::PtrMetadata) = &meta.kind else { return false; };
    // Charon can copy the containing pointer's unit metadata instead of
    // materializing unit. Keep checking that it comes from that exact pointer.
    let inherited_unit = sized_associated && meta.ty.is_unit();
    let expected = if inherited_unit { Ty::mk_unit() } else { expected };
    if (expected.is_unit() && !inherited_unit) || !compatible(&expected, &meta.ty) {
        return false;
    }
    let mut place = borrowed;
    while let PlaceKind::Projection(parent, projection) = &place.kind
        && (matches!(projection, ProjectionElem::Field(..))
            || sized_associated && matches!(projection, ProjectionElem::ConstantIndex { .. } | ProjectionElem::Index { .. }))
    {
        place = parent;
    }
    matches!(&place.kind, PlaceKind::Projection(source, ProjectionElem::Deref) if source == pointer)
        && krate.is_none_or(|krate| {
            let owned_box = pointer.ty.as_adt_id().filter(|&id| {
                krate.type_decls.get(id).is_some_and(|decl|
                    decl.item_meta.lang_item.as_deref() == Some("owned_box"))
            });
            pointer.ty.as_ref_or_ptr().or_else(|| box_pointee(&pointer.ty, owned_box)).is_some_and(|pointee| {
                let source_metadata = pointee.get_ptr_metadata(krate).into_type();
                compatible(&expected, &source_metadata)
                    || sized_associated && source_metadata.is_unit()
            })
        })
}

fn constructor_fields(
    dst: &Ty,
    kind: &AggregateKind,
    arity: usize,
    krate: Option<&TranslatedCrate>,
) -> Result<Vec<Ty>, Error> {
    match (kind, dst.kind()) {
        (AggregateKind::Adt(ctor, variant, None), TyKind::Adt(adt)) if ctor.id == adt.id => {
            if adt.id != TypeId::Tuple && !compatible(&Ty::new(TyKind::Adt(ctor.clone())), dst) {
                return Err(invalid(
                    "constructor arguments differ from destination type",
                ));
            }
            if let Some(variant) = variant {
                let TypeId::Adt(id) = adt.id else {
                    return Err(invalid("variant of a tuple"));
                };
                let decl = krate
                    .and_then(|k| k.type_decls.get(id))
                    .ok_or_else(|| unsupported("enum declaration required for variant fields"))?;
                let TypeDeclKind::Enum(variants) = &decl.kind else {
                    return Err(invalid("expected enum declaration"));
                };
                if !adt.generics.matches(&decl.generics) {
                    return Err(invalid("enum arguments differ from declaration"));
                }
                let v = variants
                    .get(*variant)
                    .ok_or_else(|| invalid("unknown enum variant"))?;
                Ok(v.fields
                    .iter()
                    .map(|f| f.ty.clone().substitute(&adt.generics))
                    .collect())
            } else {
                Ok(crate::places::field_types(dst, krate)?
                    .into_iter()
                    .map(|(_, ty)| ty)
                    .collect())
            }
        }
        (AggregateKind::Array(element, count), TyKind::Array(ty, size))
            if compatible(element, ty) && count == size =>
        {
            if !matches!(size.kind, ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Unsigned(UIntTy::Usize, n))) if n == arity as u128)
            {
                return Err(unsupported(
                    "array constructor needs a concrete matching length",
                ));
            }
            Ok(vec![ty.clone(); arity])
        }
        _ => Err(unsupported(
            "unsupported aggregate constructor or destination type",
        )),
    }
}
fn promoted_operand(operand: &a::Operand) -> Option<(&GlobalDeclRef, &Ty)> {
    match operand {
        a::Operand::Const(c) => match &c.kind {
            ConstantExprKind::Global(global) => Some((global, &c.ty)),
            _ => None,
        },
        a::Operand::Copy(place) => match &place.kind {
            PlaceKind::Global(global) => Some((global, &place.ty)),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Default)]
struct StatementFacts<'a> {
    promoted: Option<&'a BorrowckPromotedConstant>,
    static_constant: Option<&'a BorrowckStaticConstant>,
    string_assignment: Option<usize>,
    pointer_metadata: Option<MirPointerMetadata>,
    synthetic_prefix: &'a [u::Statement],
    mir_locals: &'a [Option<usize>],
    static_equivalent: &'a [usize],
}

fn static_constant_reference(
    raw: &BorrowckStaticConstant, global: &GlobalDeclRef, storage: &Ty,
    destination: &Ty, target: Place, krate: Option<&TranslatedCrate>,
) -> Result<Rhs, Error> {
    if raw.global != global.id || !matches!(target, Place::Local(_))
        || !matches!(destination.kind(), TyKind::Ref(_, ty, RefKind::Shared) if compatible(ty, storage))
        || !krate.and_then(|k| k.global_decls.get(global.id)).is_some_and(|decl|
            matches!(decl.global_kind, GlobalKind::Static)
                && global.generics.matches(&decl.generics)
                && compatible(&decl.ty.clone().substitute(&global.generics), storage))
    {
        return Err(invalid("static MIR constant identity or type differs from ULLBC"));
    }
    Ok(Rhs::ConstantReference { global: raw.global, promoted: None, regions: raw.regions.clone() })
}

fn statement(
    stmt: &u::StatementKind,
    locals: &Locals,
    places: &Places,
    krate: Option<&TranslatedCrate>,
    params: Option<&GenericParams>,
    StatementFacts { promoted, static_constant, string_assignment, pointer_metadata, synthetic_prefix, mir_locals, static_equivalent }: StatementFacts<'_>,
) -> Result<Operation, Error> {
    if promoted.is_some()
        && !matches!(stmt, u::StatementKind::Assign(_, Rvalue::Use(operand, _))
            if promoted_operand(operand).is_some())
    {
        return Err(invalid("promoted MIR assignment does not match its ULLBC operation"));
    }
    if static_constant.is_some()
        && !match stmt {
            u::StatementKind::Assign(_, Rvalue::Ref { place, kind: a::BorrowKind::Shared, .. }) =>
                matches!(place.kind, PlaceKind::Global(_)),
            u::StatementKind::Assign(_, Rvalue::Use(a::Operand::Const(expr), _)) =>
                matches!(&expr.kind, ConstantExprKind::Ref(inner, None)
                    if matches!(inner.kind, ConstantExprKind::Global(_))),
            _ => false,
        }
    {
        return Err(invalid("static MIR constant does not match its ULLBC assignment"));
    }
    if pointer_metadata.is_some() && !matches!(stmt, u::StatementKind::Assign(..)) {
        return Err(invalid("MIR pointer metadata operation needs a ULLBC assignment"));
    }
    if pointer_metadata == Some(MirPointerMetadata::SizedAssociatedBorrow)
        && !matches!(stmt, u::StatementKind::Assign(_, Rvalue::Ref { .. }))
    {
        return Err(invalid("MIR sized borrow does not match its ULLBC assignment"));
    }
    Ok(match stmt {
        u::StatementKind::StorageLive(id) => {
            local_ty(locals, *id)?;
            Operation::Allocate(*id)
        }
        u::StatementKind::StorageDead(id) => {
            local_ty(locals, *id)?;
            Operation::Deallocate(*id)
        }
        u::StatementKind::Nop => Operation::Nop,
        u::StatementKind::PlaceMention(p) => Operation::Mention(places.lower(p)?),
        u::StatementKind::SetDiscriminant(p, _) => {
            let place = places.lower(p)?;
            let layout = &places.locals[place.local().index()];
            if layout.children(place).any(|child| matches!(
                layout.field(child).unwrap().projection, crate::LayoutProjection::Downcast(_)
            )) {
                return Err(unsupported("setting a discriminant needs active payload initialization"));
            }
            Operation::SetDiscriminant(place)
        }
        u::StatementKind::Assert { assert, .. } => {
            Operation::Inspect(operand(&assert.cond, assert.cond.ty(), places)?)
        }
        u::StatementKind::Assign(dst, value) => {
            let target = match (&dst.kind, value) {
                (PlaceKind::Projection(base, ProjectionElem::Deref), Rvalue::Use(_, _))
                    if matches!(base.ty.kind(), TyKind::Ref(_, inner, RefKind::Mut) if compatible(inner, &dst.ty))
                        && matches!(dst.ty.kind(), TyKind::Ref(..))
                        && let Place::Local(id) = places.lower(base)? => Place::Deref(id),
                _ => places.lower(dst)?,
            };
            let rhs = match value {
                Rvalue::RawPtr { place, kind: RefKind::Shared, ptr_metadata }
                    if pointer_metadata == Some(MirPointerMetadata::FakeRawPointer)
                        && matches!(target, Place::Local(_))
                        && matches!(dst.ty.kind(), TyKind::RawPtr(inner, RefKind::Shared)
                            if compatible(inner, &place.ty))
                        && plain_pointer_value(&dst.ty)
                        && borrow_metadata_matches(place, ptr_metadata, krate, params, false) =>
                {
                    // rustc's bounds-check pointer reads the place without
                    // creating a delegation or a borrow edge.
                    Rhs::Operands(vec![Operand::Copy(places.lower(place)?)])
                }
                Rvalue::Use(a::Operand::Copy(metadata), WithRetag::No)
                    if let Some(kind @ (MirPointerMetadata::CopyPointer | MirPointerMetadata::MovePointer)) = pointer_metadata
                        && let PlaceKind::Projection(pointer, ProjectionElem::PtrMetadata) = &metadata.kind
                        && let Some(pointee) = pointer.ty.as_ref_or_ptr()
                        && let Some(krate) = krate
                        && scalar(&dst.ty)
                        && compatible(&metadata.ty, &dst.ty)
                        && compatible(&pointee.get_ptr_metadata(krate).into_type(), &metadata.ty) =>
                {
                    let pointer = places.lower(pointer)?;
                    Rhs::Operands(vec![match kind {
                        MirPointerMetadata::CopyPointer => Operand::Copy(pointer),
                        MirPointerMetadata::MovePointer => Operand::Move(pointer),
                        MirPointerMetadata::FakeRawPointer | MirPointerMetadata::SizedAssociatedBorrow => unreachable!(),
                    }])
                }
                _ if pointer_metadata.is_some_and(|kind| kind != MirPointerMetadata::SizedAssociatedBorrow) =>
                    return Err(invalid("MIR pointer metadata operation differs from its ULLBC assignment")),
                Rvalue::RawPtr { place, kind, ptr_metadata }
                    if pointer_metadata.is_none() && plain_pointer_value(&dst.ty) && matches!(target, Place::Local(_))
                        && matches!(dst.ty.kind(), TyKind::RawPtr(inner, target_kind)
                            if target_kind == kind && compatible(inner, &place.ty))
                        && borrow_metadata_matches(place, ptr_metadata, krate, params, false) =>
                {
                    Rhs::RawAddress { place: places.lower(place)?, mutable: *kind == RefKind::Mut }
                }
                // Charon marks ordinary assignments WithRetag::Yes. In this closed
                // direct-reference fragment retagging does not change capability
                // ownership; this analysis does not model pointer provenance tags.
                Rvalue::Use(a::Operand::Copy(p), _)
                    if matches!(target, Place::Local(_))
                        && let PlaceKind::Projection(base, ProjectionElem::Deref) = &p.kind
                        && matches!(base.ty.kind(), TyKind::Ref(_, inner, _) if compatible(inner, &p.ty))
                        && compatible(&p.ty, &dst.ty)
                        && let Place::Local(id) = places.lower(base)?
                        && (matches!(p.ty.kind(), TyKind::Ref(_, _, RefKind::Shared))
                            || (matches!(p.ty.kind(), TyKind::Adt(_))
                                && !places.locals[id.index()].type_regions.is_empty())) =>
                {
                    // Charon freshens the projected operand's body lifetimes.
                    // Its declaration supplies the projection-to-rustc bindings.
                    Rhs::Use(Operand::Copy(Place::Deref(id)))
                }
                Rvalue::Use(operand, _)
                    if let Some(raw) = promoted =>
                {
                    let (global, ty) = promoted_operand(operand).unwrap();
                    if raw.global != global.id
                        || !(matches!(ty.kind(), TyKind::Ref(_, _, RefKind::Shared))
                            || matches!(ty.kind(), TyKind::Ref(_, array, RefKind::Mut) if array.is_empty_array()))
                        || !matches!(target, Place::Local(_)) || !compatible(ty, &dst.ty)
                        || !krate.and_then(|k| k.global_decls.get(global.id))
                            .is_some_and(|decl| {
                                matches!(decl.global_kind, GlobalKind::AnonConst)
                                    && global.generics.matches(&decl.generics)
                                    && compatible(&decl.ty.clone().substitute(&global.generics), ty)
                                    && matches!(decl.item_meta.name.name.last(),
                                        Some(PathElem::Ident(name, index))
                                        if name == "{promoted_const}" && index.index() == raw.promoted)
                            })
                    {
                        return Err(invalid("promoted MIR operand identity or type differs from ULLBC"));
                    }
                    Rhs::ConstantReference { global: raw.global, promoted: Some(raw.promoted), regions: raw.regions.clone() }
                }
                Rvalue::Use(a::Operand::Const(constant), _) if let Some(compiler_region) = string_assignment =>
                {
                    let literal = string_literal(constant, places)
                        .ok_or_else(|| invalid("MIR string literal does not match its ULLBC assignment"))?;
                    if !compatible(&constant.ty, &dst.ty) || !matches!(target, Place::Local(_)) {
                        return Err(unsupported("string literal needs a typed local destination"));
                    }
                    Rhs::StringLiteral { literal, compiler_region }
                }
                Rvalue::Use(a::Operand::Const(constant), _) if let Some(raw) = static_constant
                    && let ConstantExprKind::Ref(storage, None) = &constant.kind
                    && let ConstantExprKind::Global(global) = &storage.kind =>
                {
                    static_constant_reference(raw, global, &storage.ty, &dst.ty, target, krate)?
                }
                Rvalue::Use(op, _) => Rhs::Use(operand(op, &dst.ty, places)?),
                Rvalue::Ref { place: storage, kind: a::BorrowKind::Shared, ptr_metadata }
                    if let Some(raw) = static_constant
                        && let PlaceKind::Global(global) = &storage.kind =>
                {
                    if !borrow_metadata_matches(storage, ptr_metadata, krate, params, false) {
                        return Err(invalid("static MIR constant pointer metadata differs from ULLBC"));
                    }
                    static_constant_reference(raw, global, &storage.ty, &dst.ty, target, krate)?
                }
                Rvalue::Ref { place: storage, kind: a::BorrowKind::Shared, ptr_metadata }
                    if let PlaceKind::Global(global) = &storage.kind
                        && krate.and_then(|k| k.global_decls.get(global.id)).is_some_and(|decl| {
                            matches!(decl.global_kind, GlobalKind::ThreadLocal)
                                && global.generics.matches(&decl.generics)
                                && compatible(&decl.ty.clone().substitute(&global.generics), &storage.ty)
                        }) =>
                {
                    if !matches!(target, Place::Local(_))
                        || !matches!(dst.ty.kind(), TyKind::Ref(_, ty, RefKind::Shared) if compatible(ty, &storage.ty))
                        || !places.locals[target.local().index()].type_regions.is_empty()
                        || !borrow_metadata_matches(storage, ptr_metadata, krate, params, false)
                    {
                        return Err(unsupported("thread-local reference needs a typed shared destination with one lifetime"));
                    }
                    Rhs::ThreadLocalRef
                }
                Rvalue::Ref { place: borrowed, kind: a::BorrowKind::Shallow, .. } => {
                    if !matches!(target, Place::Local(_))
                        || !matches!(dst.ty.kind(), TyKind::Ref(_, ty, RefKind::Shared)
                            if compatible(ty, &borrowed.ty))
                    {
                        return Err(invalid("shallow fake borrow destination type or place"));
                    }
                    let place = if let PlaceKind::Projection(base, ProjectionElem::Deref) = &borrowed.kind
                        && let PlaceKind::Local(local) = base.kind
                        && matches!(base.ty.kind(), TyKind::Ref(_, inner, _) if compatible(inner, &borrowed.ty))
                    {
                        // The fake borrow does not expand or access the referent.
                        Place::Deref(local)
                    } else {
                        places.lower(borrowed)?
                    };
                    Rhs::FakeBorrow(place)
                }
                Rvalue::Ref {
                    place: borrowed,
                    kind,
                    ptr_metadata,
                } => {
                    // The declared reference type, including all of the pointee's
                    // lifetimes, is bound to MIR region slots in Places::new.
                    let projected_value = matches!((&borrowed.kind, borrowed.ty.kind(), target),
                        (PlaceKind::Projection(pointer, ProjectionElem::Deref),
                         TyKind::Ref(..) | TyKind::Adt(_) | TyKind::DynTrait(_), Place::Local(_))
                            if matches!(pointer.kind, PlaceKind::Local(id) if !places.locals[id.index()].type_regions.is_empty())
                                && matches!(pointer.ty.kind(), TyKind::Ref(_, inner, mutability)
                                    if compatible(inner, &borrowed.ty) && (*mutability == RefKind::Mut || *kind == a::BorrowKind::Shared)));
                    let x = match (&borrowed.kind, kind) {
                        (PlaceKind::Projection(pointer, ProjectionElem::Deref), a::BorrowKind::Mut)
                            if let PlaceKind::Projection(root, ProjectionElem::Deref) = &pointer.kind
                                && matches!(root.ty.kind(), TyKind::Ref(_, inner, RefKind::Mut) if compatible(inner, &pointer.ty))
                                && matches!(pointer.ty.kind(), TyKind::Ref(_, leaf, RefKind::Mut) if compatible(leaf, &borrowed.ty))
                                && crate::places::plain_value(&borrowed.ty, krate, &mut BTreeSet::new())
                                && let Place::Local(local) = places.lower(root)? =>
                            Place::DerefPath { local, depth: 2 },
                        (PlaceKind::Projection(pointer, ProjectionElem::Deref), a::BorrowKind::Shared)
                            if let PlaceKind::Projection(tuple, ProjectionElem::Field(FieldProjKind::Tuple(_), _)) = &pointer.kind
                                && matches!(tuple.kind, PlaceKind::Local(_))
                                && matches!(pointer.ty.kind(), TyKind::Ref(_, leaf, RefKind::Shared) if compatible(leaf, &borrowed.ty))
                                && crate::places::plain_value(&borrowed.ty, krate, &mut BTreeSet::new())
                                && let Place::Field { local, projection } = places.lower(pointer)?
                                && places.locals[local.index()].fields[projection].region.is_some() =>
                            Place::DerefField { local, projection },
                        (PlaceKind::Projection(pointer, ProjectionElem::Deref), _) if projected_value =>
                            Place::Deref(places.lower(pointer)?.local()),
                        _ => places.lower(borrowed)?,
                    };
                    let layout = &places.locals[x.local().index()];
                    let bound_field = layout.field(x);
                    let source_has_regions = match x {
                        Place::Local(_) => matches!(borrowed.ty.kind(), TyKind::Ref(..))
                            || !layout.type_regions.is_empty(),
                        Place::Field { .. } => bound_field.is_some_and(|field|
                            field.region.is_some() || !field.type_regions.is_empty()),
                        Place::Deref(_) | Place::DerefPath { .. } | Place::DerefField { .. } | Place::DerefFieldPath { .. } =>
                            projected_value || places.deref_types.get(&x).is_some_and(|ty| !ty.projections.is_empty()),
                    };
                    // A checked field layout already carries its canonical
                    // rustc region slots, even under another reference.
                    if matches!(borrowed.ty.kind(), TyKind::Ref(..)) && !source_has_regions {
                        return Err(unsupported("borrow of a reference requires nested lifetime projections"));
                    }
                    if !source_has_regions && !places.locals[target.local().index()].type_regions.is_empty() {
                        return Err(unsupported("borrowing a region-bearing value needs projection and future edges"));
                    }
                    let kind = match kind {
                        a::BorrowKind::Mut => BorrowKind::Mutable,
                        a::BorrowKind::Shared => BorrowKind::Shared,
                        a::BorrowKind::TwoPhaseMut => BorrowKind::TwoPhaseMutable,
                        _ => return Err(unsupported("unsupported borrow kind")),
                    };
                    let expected_kind = if kind != BorrowKind::Shared {
                        RefKind::Mut
                    } else {
                        RefKind::Shared
                    };
                    if !matches!(dst.ty.kind(), TyKind::Ref(_, ty, k) if *k == expected_kind &&
                        (ty == &borrowed.ty || (source_has_regions && compatible(ty, &borrowed.ty))))
                    {
                        return Err(invalid("borrow destination type"));
                    }
                    if !matches!(target, Place::Local(_)) {
                        return Err(unsupported("projected reference destination"));
                    }
                    let sized_associated = pointer_metadata == Some(MirPointerMetadata::SizedAssociatedBorrow);
                    if sized_associated && !matches!(borrowed.ty.kind(), TyKind::TraitType(..)) {
                        return Err(invalid("MIR sized associated borrow expects an associated type"));
                    }
                    let matches_metadata = if matches!(borrowed.as_projection(), Some((_, ProjectionElem::Subslice { .. }))) {
                        !sized_associated && subslice_metadata_matches(borrowed, ptr_metadata, synthetic_prefix, mir_locals)
                    } else {
                        borrow_metadata_matches(borrowed, ptr_metadata, krate, params, sized_associated)
                    };
                    if !matches_metadata {
                        return Err(unsupported("borrow metadata does not match the source pointer"));
                    }
                    Rhs::Borrow(kind, x)
                }
                Rvalue::Aggregate(AggregateKind::Adt(ty, None, None), fields)
                    if fields.is_empty()
                        && dst.ty.is_unit()
                        && Ty::new(TyKind::Adt(ty.clone())).is_unit() =>
                {
                    Rhs::Use(Operand::Constant)
                }
                Rvalue::BinaryOp(BinOp::Eq | BinOp::Ne, a, b)
                    if plain_pointer_value(a.ty())
                        && compatible(a.ty(), b.ty())
                        && dst.ty == Ty::new(TyKind::Literal(LiteralTy::Bool)) =>
                {
                    Rhs::Operands(vec![operand(a, a.ty(), places)?, operand(b, b.ty(), places)?])
                }
                Rvalue::BinaryOp(bin, a, b)
                    if scalar(a.ty())
                        && scalar(b.ty())
                        && match bin {
                            BinOp::AddChecked | BinOp::SubChecked | BinOp::MulChecked => {
                                dst.ty.as_tuple().is_some_and(|ts| {
                                    ts.len() == 2
                                        && &ts[0] == a.ty()
                                        && ts[1] == Ty::new(TyKind::Literal(LiteralTy::Bool))
                                })
                            }
                            BinOp::Offset => false,
                            _ => scalar(&dst.ty),
                        } =>
                {
                    Rhs::Operands(vec![
                        operand(a, a.ty(), places)?,
                        operand(b, b.ty(), places)?,
                    ])
                }
                Rvalue::Discriminant(p) => Rhs::Operands(vec![Operand::Copy(places.lower(p)?)]),
                Rvalue::Len(place, ty, length) => {
                    if dst.ty != Ty::mk_usize()
                        || !length_type_matches(place, ty, length.as_deref())
                    {
                        return Err(invalid("length operand or destination differs from its type"));
                    }
                    // Read the array or slice without moving it or introducing a loan.
                    Rhs::Operands(vec![Operand::Copy(places.lower(place)?)])
                }
                Rvalue::Repeat(value, element, length) => {
                    let TyKind::Array(destination, expected_len) = dst.ty.kind() else {
                        return Err(invalid("repeat needs an array destination"));
                    };
                    if !compatible(element, destination) || length != expected_len
                        || !matches!(length.ty.kind(), TyKind::Literal(LiteralTy::UInt(UIntTy::Usize)))
                    {
                        return Err(invalid("repeat element or length differs from its destination type"));
                    }
                    if !no_value_regions(element, krate) {
                        return Err(unsupported("repeat of values with lifetime projections"));
                    }
                    // MIR evaluates the operand once. Repetition itself does
                    // not introduce a borrow or duplicate the operand triple.
                    Rhs::Operands(vec![operand(value, element, places)?])
                }
                Rvalue::UnaryOp(UnOp::Cast(CastKind::RawPtr(source, destination)), op)
                    if plain_pointer_value(source) && plain_pointer_value(destination)
                        && compatible(source, destination) && compatible(destination, &dst.ty) =>
                {
                    Rhs::RawPointerCast(operand(op, source, places)?)
                }
                Rvalue::UnaryOp(UnOp::Cast(CastKind::FnPtr(source, destination)), op) => {
                    if !matches!(destination.kind(), TyKind::FnPtr(_))
                        || !compatible(destination, &dst.ty)
                        || !compatible(source, op.ty())
                    {
                        return Err(invalid("function pointer cast types differ from the operand or destination"));
                    }
                    let source = match (source.kind(), op) {
                        (TyKind::FnDef(_), a::Operand::Const(c))
                            if matches!(c.kind, ConstantExprKind::FnDef(_)) => Operand::Constant,
                        (TyKind::FnPtr(_), _) => operand(op, source, places)?,
                        _ => return Err(unsupported("function pointer cast needs a function item constant or a function pointer value")),
                    };
                    // The function pointer has no value-lifetime projections;
                    // its callable signature does not refer to captured data.
                    Rhs::Operands(vec![source])
                }
                Rvalue::UnaryOp(UnOp::Cast(CastKind::Unsize(source, destination, meta)), op) => {
                    let (a::Operand::Copy(source_place) | a::Operand::Move(source_place)) = op else {
                        return Err(unsupported("unsizing requires a pointer place operand"));
                    };
                    if !compatible(destination, &dst.ty) {
                        return Err(invalid("unsize cast destination type does not match its place"));
                    }
                    let (source_inner, destination_inner) = match (source.kind(), destination.kind()) {
                        (TyKind::Ref(_, a, ak), TyKind::Ref(_, b, bk)) if ak == bk => (a, b),
                        (TyKind::RawPtr(a, ak), TyKind::RawPtr(b, bk)) if ak == bk => {
                            if !matches!(target, Place::Local(_)) || !matches!(source_place.kind, PlaceKind::Local(_)) {
                                return Err(unsupported("raw pointer unsizing needs whole pointer places"));
                            }
                            (a, b)
                        }
                        _ => return Err(unsupported(
                            "unsizing requires matching reference or raw-pointer kinds",
                        )),
                    };
                    match (meta, source_inner.kind(), destination_inner.kind()) {
                        (UnsizingMetadata::Length(_), TyKind::Array(a, _), TyKind::Slice(b))
                            if compatible(a, b) => {}
                        (UnsizingMetadata::VTable(..), a, TyKind::DynTrait(_))
                            if !matches!(a, TyKind::DynTrait(_)) => {}
                        (UnsizingMetadata::VTableUpcast(_), TyKind::DynTrait(_), TyKind::DynTrait(_)) => {}
                        _ => return Err(unsupported(
                            "unsizing metadata does not match a supported pointee coercion",
                        )),
                    }
                    Rhs::Unsize(operand(op, source, places)?)
                }
                Rvalue::UnaryOp(_, a) if scalar(a.ty()) && scalar(&dst.ty) => {
                    Rhs::Operands(vec![operand(a, a.ty(), places)?])
                }
                Rvalue::Aggregate(kind, fields) => {
                    let components = constructor_fields(&dst.ty, kind, fields.len(), krate)?;
                    if components.len() != fields.len() {
                        return Err(invalid("aggregate arity does not match declaration"));
                    }
                    // Charon represents a closure environment as an ADT. MIR-PCG
                    // evaluates the captures but only connects aggregate projections
                    // for ordinary ADTs, tuples and arrays.
                    let constructor: fn(Vec<Operand>) -> Rhs = if let AggregateKind::Adt(ctor, None, None) = kind
                        && let TypeId::Adt(id) = ctor.id
                        && krate.and_then(|k| k.type_decls.get(id))
                            .is_some_and(|decl| matches!(decl.src, ItemSource::Closure { .. }))
                    {
                        Rhs::Closure
                    } else {
                        Rhs::Aggregate
                    };
                    constructor(
                        fields
                            .iter()
                            .zip(components)
                            .map(|(value, mut field_ty)| {
                                let lowered = operand(value, &field_ty, places);
                                if lowered.is_ok() || static_equivalent.is_empty() {
                                    return lowered;
                                }
                                let (a::Operand::Copy(place) | a::Operand::Move(place)) = value else { return lowered };
                                let PlaceKind::Local(id) = place.kind else { return lowered };
                                let bindings = &places.locals[id.index()].type_regions;
                                if !bindings.iter().any(|b| static_equivalent.contains(&b.compiler_region)) {
                                    return lowered;
                                }
                                let mut comparison_ty = place.ty.clone();
                                comparison_ty.dyn_visit_mut(|region: &mut Region| {
                                    if let Region::Body(id) = *region
                                        && bindings.iter().any(|b| b.body_region == id && static_equivalent.contains(&b.compiler_region))
                                    {
                                        *region = Region::Static;
                                    }
                                });
                                // These built-in layout witnesses are independent
                                // of regions. rustc may erase the regions in a
                                // witness even when the field names `'static`.
                                for ty in [&mut comparison_ty, &mut field_ty] {
                                    ty.dyn_visit_mut(|witness: &mut TraitRef| {
                                        if matches!(witness.kind, TraitRefKind::BuiltinOrAuto {
                                            builtin_data: BuiltinImplData::Sized | BuiltinImplData::MetaSized | BuiltinImplData::PointeeSized, ..
                                        }) {
                                            let mut predicate = witness.trait_decl_ref.clone();
                                            predicate.dyn_visit_mut(|region: &mut Region| {
                                                if matches!(region, Region::Body(_) | Region::Static) {
                                                    *region = Region::Erased;
                                                }
                                            });
                                            *witness = TraitRef::new(witness.kind.clone(), predicate);
                                        }
                                    });
                                }
                                // Compare with the field declaration, then keep the
                                // original inference regions on the lowered operand.
                                if compatible(&comparison_ty, &field_ty) {
                                    place_operand(value, place, places)
                                } else {
                                    lowered
                                }
                            })
                            .collect::<Result<_, _>>()?,
                    )
                }
                _ => return Err(unsupported("unsupported ULLBC rvalue")),
            };
            if places.locals[target.local().index()].field(target)
                .is_some_and(|field| field.region.is_some() || !field.type_regions.is_empty())
                && !matches!(rhs, Rhs::Use(Operand::Copy(_) | Operand::Move(_))
                    | Rhs::Unsize(_) | Rhs::Aggregate(_) | Rhs::Closure(_))
            {
                return Err(unsupported("projected assignment needs a source for its lifetime projections"));
            }
            Operation::Assign(target, rhs)
        }
        u::StatementKind::CopyNonOverlapping(_) => return Err(unsupported("copy_nonoverlapping intrinsic")),
    })
}

/// For a direct call the signature determines the lifetime dependencies of the
/// result. Group input projections that can flow to the returned reference on
/// one coupled abstraction edge. This dependency does not establish aliasing.
// Root reference projections of a direct callee are related by its declared
// lifetime bounds. At the call site two distinct parameters may both be erased.
fn signature_outlives(bounds: &[RegionOutlives], input: Region, output: Region) -> bool {
    let mut pending = vec![input];
    let mut visited = BTreeSet::new();
    while let Some(region) = pending.pop() {
        if region == output || region == Region::Static {
            return true;
        }
        if visited.insert(region) {
            pending.extend(
                bounds.iter().filter(|bound| bound.0 == region).map(|bound| bound.1),
            );
        }
    }
    false
}

fn flat_reference(ty: &Ty) -> bool {
    let TyKind::Ref(_, inner, _) = ty.kind() else {
        return false;
    };
    scalar(inner) || matches!(inner.kind(), TyKind::Adt(adt)
        if adt.generics.types.is_empty() && adt.generics.regions.is_empty())
}

/// The builtin associated type is sometimes still projected in an instantiated
/// callee signature. Charon records the semantic discriminant of each enum
/// variant with its Rust integer type, independently of its in-memory tag.
fn enum_discriminant_matches(output: &Ty, dest: &Ty, krate: &TranslatedCrate) -> bool {
    let (TyKind::TraitType(witness, item, args), TyKind::Literal(ty)) =
        (output.kind(), dest.kind())
    else {
        return false;
    };
    let Some(integer) = ty.to_integer_ty() else {
        return false;
    };
    let predicate = &witness.trait_decl_ref;
    if !matches!(
        witness.kind,
        TraitRefKind::BuiltinOrAuto {
            builtin_data: BuiltinImplData::DiscriminantKind,
            ..
        }
    ) || !args.is_empty()
        || !predicate.regions.is_empty()
    {
        return false;
    }
    let decl = &predicate.skip_binder;
    let Some(assoc) = krate
        .trait_decls
        .get(decl.id)
        .and_then(|t| t.types.get(*item))
    else {
        return false;
    };
    if assoc.skip_binder.name.0.as_str() != "Discriminant" {
        return false;
    }
    let Some(TyKind::Adt(adt)) = decl.generics.types.get(0).map(Ty::kind) else {
        return false;
    };
    let TypeId::Adt(id) = adt.id else {
        return false;
    };
    let Some(TypeDeclKind::Enum(variants)) = krate.type_decls.get(id).map(|d| &d.kind) else {
        return false;
    };
    !variants.is_empty()
        && variants.iter().all(|v| {
            matches!(&v.discriminant,
        Literal::Scalar(s) if s.ty() == integer)
        })
}

fn trait_path(mut witness: &TraitRef) -> (&TraitRef, Vec<(TraitDeclId, TraitClauseId)>) {
    let mut parents = Vec::new();
    while let TraitRefKind::ParentClause(parent, index) = &witness.kind {
        parents.push((witness.trait_id(), *index));
        witness = parent;
    }
    (witness, parents)
}

fn call_predicate(witness: &TraitRef) -> TraitDeclRef {
    let mut predicate = witness.trait_decl_ref.clone().erase();
    predicate.dyn_visit_mut(|region: &mut Region| {
        if matches!(region, Region::Body(_)) {
            *region = Region::Erased;
        }
    });
    predicate
}

fn dyn_principal(self_ty: &Ty) -> Option<(&GenericParams, TraitRef)> {
    let TyKind::DynTrait(object) = self_ty.kind() else { return None; };
    let params = &object.binder.params;
    if params.types.len() != 1 || !params.regions.is_empty() || !params.const_generics.is_empty() {
        return None;
    }
    let mut args = params.identity_args();
    args.types[TypeVarId::ZERO] = self_ty.clone();
    let principal = params.trait_clauses.get(TraitClauseId::ZERO)?
        .trait_.clone().try_substitute(&args).ok()?;
    Some((params, TraitRef::new(TraitRefKind::Dyn, principal)))
}

/// A non-GAT equality can come from the caller's selected trait clause or
/// from the principal trait of an actual trait object. Only move its result
/// out of binders when it does not refer to their bound variables.
fn call_projection_constraint(
    witness: &TraitRef,
    item: AssocTypeId,
    krate: &TranslatedCrate,
    caller: Option<&GenericParams>,
) -> Option<Ty> {
    let (root, parents) = trait_path(witness);
    let root_predicate = call_predicate(root);
    let object = match &root.kind {
        TraitRefKind::Clause(_) => None,
        TraitRefKind::Dyn => Some(dyn_principal(root_predicate.generics.types.get(0)?)?),
        _ => return None,
    };
    let params = object.as_ref().map(|(params, _)| *params).or(caller)?;
    let mut results = params
        .trait_type_constraints
        .iter()
        .filter_map(|constraint| {
            if constraint.skip_binder.type_id != item {
                return None;
            }
            let subject = constraint
                .map_ref(|constraint| constraint.trait_ref.clone())
                .erase();
            let (base, path) = trait_path(&subject);
            let value = constraint.skip_binder.ty.clone().move_from_under_binder()?;
            if let Some((_, principal)) = &object {
                if !matches!(base.kind, TraitRefKind::Clause(DeBruijnVar::Bound(depth, clause))
                if depth.is_zero() && clause == TraitClauseId::ZERO)
                    || base.trait_id() != principal.trait_id()
                    || !path.starts_with(&parents)
                {
                    return None;
                }
                let mut projected = principal.clone();
                for (trait_id, index) in path.into_iter().rev() {
                    let clause = krate
                        .trait_decls
                        .get(projected.trait_id())?
                        .implied_clauses
                        .get(index)?;
                    let predicate = clause
                        .trait_
                        .clone()
                        .try_substitute_with_tref(&projected)
                        .ok()?;
                    if predicate.skip_binder.id != trait_id {
                        return None;
                    }
                    projected = TraitRef::new(
                        TraitRefKind::ParentClause(Box::new(projected), index),
                        predicate,
                    );
                }
                (call_predicate(&projected) == call_predicate(witness))
                    .then(|| value.move_from_under_binder())
                    .flatten()
            } else {
                (path == parents
                    && base.kind == root.kind
                    && call_predicate(base) == root_predicate
                    && call_predicate(&subject) == call_predicate(witness))
                .then_some(value)
            }
        });
    let value = results.next()?;
    results.all(|other| other == value).then_some(value)
}

fn call_trait_impl<'a>(
    witness: &TraitRef,
    krate: &'a TranslatedCrate,
    seen: &mut BTreeSet<TraitRef>,
) -> Option<(&'a TraitImpl, TraitImplRef)> {
    let implementation = match &witness.kind {
        TraitRefKind::TraitImpl(implementation) => implementation,
        TraitRefKind::ParentClause(parent, index) => {
            if !seen.insert(witness.clone()) {
                return None;
            }
            // Follow the supertrait witness selected by rustc for this impl.
            let resolved = (|| {
                let (decl, implementation) = call_trait_impl(parent, krate, seen)?;
                let implied = decl
                    .implied_trait_refs
                    .get(*index)?
                    .clone()
                    .try_substitute(&implementation.generics)
                    .ok()?;
                if implied.trait_decl_ref != witness.trait_decl_ref {
                    return None;
                }
                call_trait_impl(&implied, krate, seen)
            })();
            seen.remove(witness);
            return resolved;
        }
        _ => return None,
    };
    let decl = krate.trait_impls.get(implementation.id)?;
    if !implementation.generics.matches(&decl.generics)
        || !witness.trait_decl_ref.regions.is_empty()
    {
        return None;
    }
    let predicate = witness
        .trait_decl_ref
        .skip_binder
        .clone()
        .move_from_under_binder()?;
    let implemented = decl
        .impl_trait
        .clone()
        .try_substitute(&implementation.generics)
        .ok()?;
    if predicate != implemented {
        return None;
    }
    Some((decl, implementation.clone()))
}

/// Resolve a projection using the signature's actual witness or a checked
/// equality attached to that witness.
fn resolve_call_projection(
    witness: &TraitRef,
    item: AssocTypeId,
    args: &GenericArgs,
    krate: &TranslatedCrate,
    caller: Option<&GenericParams>,
) -> Option<Ty> {
    let Some((decl, implementation)) = call_trait_impl(witness, krate, &mut BTreeSet::new())
    else {
        return args
            .is_empty()
            .then(|| call_projection_constraint(witness, item, krate, caller))
            .flatten();
    };
    // The associated-type binder itself is under the impl's generics.
    // Substitute those first, then apply the item's own arguments.
    let assoc = decl
        .types
        .get(item)?
        .clone()
        .try_substitute(&implementation.generics)
        .ok()?;
    args.matches(&assoc.params).then(|| assoc.apply(args).value)
}

fn call_output_matches(
    output: &Ty,
    dest: &Ty,
    krate: &TranslatedCrate,
    caller: Option<&GenericParams>,
) -> bool {
    fn matches(
        output: &Ty,
        dest: &Ty,
        krate: &TranslatedCrate,
        caller: Option<&GenericParams>,
        seen: &mut BTreeSet<Ty>,
        reduced: &mut bool,
    ) -> bool {
        if compatible(output, dest) {
            return true;
        }
        match (output.kind(), dest.kind()) {
            (TyKind::TraitType(witness, item, args), _) if seen.insert(output.clone()) => {
                let equal = resolve_call_projection(witness, *item, args, krate, caller)
                    .is_some_and(|ty| matches(&ty, dest, krate, caller, seen, reduced));
                seen.remove(output);
                *reduced |= equal;
                equal
            }
            (TyKind::Adt(left), TyKind::Adt(right)) if left.id == right.id => {
                // rustc normalizes nominal type arguments, including arguments
                // nested in tuples. Charon keeps trait evidence for those
                // arguments, which has no bearing on the nominal result type.
                let (left, right) = (&left.generics, &right.generics);
                left.const_generics == right.const_generics
                    && left.regions.len() == right.regions.len()
                    && left.regions.iter().zip(&right.regions).all(|(l, r)| {
                        l == r
                            || matches!(l, Region::Body(_) | Region::Erased)
                                && matches!(r, Region::Body(_) | Region::Erased)
                    })
                    && left.types.len() == right.types.len()
                    && left
                        .types
                        .iter()
                        .zip(&right.types)
                        .all(|(l, r)| matches(l, r, krate, caller, seen, reduced))
            }
            (TyKind::Ref(_, l, lk), TyKind::Ref(_, r, rk))
            | (TyKind::RawPtr(l, lk), TyKind::RawPtr(r, rk)) => {
                lk == rk && matches(l, r, krate, caller, seen, reduced)
            }
            (TyKind::Array(l, ln), TyKind::Array(r, rn)) => {
                ln == rn && matches(l, r, krate, caller, seen, reduced)
            }
            (TyKind::Slice(l), TyKind::Slice(r)) => matches(l, r, krate, caller, seen, reduced),
            _ => false,
        }
    }
    if compatible(output, dest) || enum_discriminant_matches(output, dest, krate) {
        return true;
    }
    let mut reduced = false;
    matches(
        output,
        dest,
        krate,
        caller,
        &mut BTreeSet::new(),
        &mut reduced,
    ) && reduced
}

fn vtable_method_operand(
    value: &a::Operand,
    receiver: Option<&a::Operand>,
    krate: &TranslatedCrate,
) -> Option<(TraitRef, TraitMethodId)> {
    let a::Operand::Copy(field) = value else { return None; };
    let (a::Operand::Copy(receiver) | a::Operand::Move(receiver)) = receiver? else { return None; };
    let PlaceKind::Projection(table, ProjectionElem::Field(FieldProjKind::Adt(table_id, None), slot))
        = &field.kind else { return None; };
    let PlaceKind::Projection(metadata, ProjectionElem::Deref) = &table.kind else { return None; };
    let PlaceKind::Projection(base, ProjectionElem::PtrMetadata) = &metadata.kind else { return None; };
    if base.as_ref() != receiver
        || !matches!(metadata.ty.kind(), TyKind::RawPtr(ty, RefKind::Shared) if ty == &table.ty)
    {
        return None;
    }
    let TyKind::Ref(_, object, _) = receiver.ty.kind() else { return None; };
    let (_, witness) = dyn_principal(object)?;
    let expected = krate.trait_decls.get(witness.trait_id())?.vtable
        .as_ref()?.clone().substitute_with_tref(&witness);
    let table_ty = table.ty.as_adt()?;
    if table_ty.id != TypeId::Adt(*table_id)
        || !compatible(&table.ty, &TyKind::Adt(expected).into_ty())
    {
        return None;
    }
    let decl = krate.type_decls.get(*table_id)?;
    let ItemSource::VTableTy { field_map, .. } = &decl.src else { return None; };
    let VTableField::Method(method) = field_map.get(*slot)? else { return None; };
    let TypeDeclKind::Struct(fields) = &decl.kind else { return None; };
    if !matches!(field.ty.kind(), TyKind::FnPtr(_))
        || !table_ty.generics.matches(&decl.generics)
        || !compatible(&field.ty, &fields.get(*slot)?.ty.clone().substitute(&table_ty.generics))
    {
        return None;
    }
    Some((witness, *method))
}

fn call_operation(
    call: &Call,
    krate: Option<&TranslatedCrate>,
    places: &Places,
    signature: Option<&BorrowckCallSignature>,
    caller: Option<&GenericParams>,
    literal_regions: Option<&BTreeMap<Option<usize>, usize>>,
) -> Result<Operation, Error> {
    let krate = krate.ok_or_else(|| unsupported("callee signature is required"))?;
    let (callee, function_operand, sig, direct) = match &call.func {
        FnOperand::Regular(ptr) => match ptr.kind.as_ref() {
            FnPtrKind::Fun(FunId::Regular(id)) => {
                let fun = krate.fun_decls.get(*id).ok_or_else(|| invalid("unknown callee"))?;
                if !ptr.generics.matches(&fun.generics) {
                    return Err(invalid("call substitutions do not match the declaration"));
                }
                (crate::CallTarget::Direct(*id), None, (*fun.signature).clone().substitute(&ptr.generics), Some((ptr, fun)))
            }
            FnPtrKind::Trait(tref, method) => {
                let trait_id = tref.trait_id();
                let decl = krate.trait_decls.get(trait_id).ok_or_else(|| invalid("unknown trait in call"))?;
                let def = decl.methods.get(*method).ok_or_else(|| invalid("unknown trait method in call"))?;
                let method_binder = def.clone().try_substitute_with_tref(tref)
                    .map_err(|_| invalid("trait witness does not instantiate method"))?;
                if !ptr.generics.matches(&method_binder.params) {
                    return Err(invalid("method substitutions do not match the declaration"));
                }
                let method_sig = method_binder.apply(&ptr.generics).signature;
                (crate::CallTarget::Method {trait_id, method:*method}, None, method_sig, None)
            }
            FnPtrKind::Fun(FunId::Builtin(_)) => return Err(unsupported("builtin call")),
        },
        FnOperand::Dynamic(value) => {
            if let Some((witness, method_id)) = vtable_method_operand(value, call.args.first(), krate) {
                let trait_id = witness.trait_id();
                let method = krate.trait_decls[trait_id].methods.get(method_id)
                    .ok_or_else(|| invalid("unknown vtable trait method"))?.clone()
                    .try_substitute_with_tref(&witness)
                    .map_err(|_| invalid("vtable witness does not instantiate method"))?;
                if !method.params.types.is_empty() || !method.params.const_generics.is_empty()
                    || !method.params.trait_clauses.is_empty()
                {
                    return Err(unsupported("vtable method needs non-lifetime substitutions"));
                }
                let args = GenericArgs::new_lifetimes(method.params.regions.iter().map(|_| Region::Erased).collect());
                (crate::CallTarget::Method {trait_id, method: method_id}, None, method.apply(&args).signature, None)
            } else {
                let TyKind::FnPtr(sig) = value.ty().kind() else {return Err(unsupported("dynamic callee is not a function pointer"))};
                let function_operand = operand(value, value.ty(), places)?;
                let (Operand::Copy(p) | Operand::Move(p)) = function_operand else {return Err(unsupported("constant function pointer"))};
                (crate::CallTarget::Dynamic {function_pointer:p}, Some(function_operand), sig.clone().erase(), None)
            }
        }
    };
    if sig.is_variadic { return Err(unsupported("variadic call")); }
    if sig.inputs.len() != call.args.len()
        || !call_output_matches(&sig.output, &call.dest.ty, krate, caller)
    {
        return Err(invalid("call does not match callee signature"));
    }
    let target = places.lower(&call.dest)?;
    let mut function_items = BTreeSet::new();
    let arguments = call.args.iter().zip(&sig.inputs).enumerate().map(|(arg, (a, t))| {
        if let a::Operand::Const(c) = a
            && matches!(c.kind, ConstantExprKind::FnDef(_))
            && matches!(c.ty.kind(), TyKind::FnDef(_))
            && compatible(&c.ty, t)
            && signature.and_then(|row| row.inputs.get(arg)).is_some()
        {
            // A function item's type arguments may name compiler lifetimes.
            // Check below whether the instantiated call uses any of them.
            function_items.insert(arg);
            return Ok(Operand::Constant);
        }
        if let a::Operand::Const(constant) = a
            && let Some(row) = signature
            && let Some(region) = literal_regions.and_then(|regions| regions.get(&Some(arg)))
            && compatible(&constant.ty, t)
            && let Some(literal) = string_literal(constant, places)
        {
            if row.unsupported.is_none() && !matches!(row.inputs.get(arg).map(Vec::as_slice),
                Some([slot]) if slot.region == *region && !slot.invariant)
            {
                return Err(invalid("string operand region differs from its MIR call slot"));
            }
            return Ok(Operand::StringLiteral(literal));
        }
        operand(a, t, places)
    }).collect::<Result<Vec<_>, _>>()?;
    if let Some(row) = signature {
        if let Some(reason) = &row.unsupported {
            return Err(unsupported(format!("call signature extraction: {reason}")));
        }
        let expected_source = if function_operand.is_some() { "caller-outlives" } else { "callee-signature" };
        if row.source != expected_source || row.inputs.len() != arguments.len() {
            return Err(invalid("compiler signature source or arity differs from ULLBC call"));
        }
        let mut row = row.clone();
        let uses_function_item = |edge: &BorrowckCallOutlives| {
            function_items.contains(&edge.from_arg)
                || edge.to_arg.is_some_and(|arg| function_items.contains(&arg))
        };
        // MIR-PCG emits argument-to-result edges and invariant argument
        // writebacks. An unused function-item slot needs neither.
        for edge in row.outlives.iter().filter(|edge| uses_function_item(edge)) {
            if row.inputs.get(edge.from_arg).and_then(|arg| arg.get(edge.from_slot)).is_none() {
                return Err(invalid("unknown function call input region slot"));
            }
            let affects_resource = if let Some(arg) = edge.to_arg {
                row.inputs.get(arg).and_then(|slots| slots.get(edge.to_slot))
                    .ok_or_else(|| invalid("unknown function call writeback slot"))?.invariant
            } else {
                if edge.to_slot >= row.output.len() {
                    return Err(invalid("unknown function call result slot"));
                }
                true
            };
            if affects_resource {
                return Err(unsupported("call edge uses a function item lifetime projection"));
            }
        }
        for &arg in &function_items {
            row.inputs[arg].clear();
        }
        row.outlives.retain(|edge| !uses_function_item(edge));
        if !matches!(target, Place::Local(_)) {return Err(unsupported("call with a projected destination"));}
        return Ok(Operation::Assign(target, Rhs::Call {
            callee, function_operand, arguments, shape: CallShape::Compiler(Box::new(row)),
        }));
    }
    let (ptr, fun) = direct.ok_or_else(|| unsupported("this call requires original MIR signature metadata"))?;
    let declared = &fun.signature;
    let target_regions = &places.locals[target.local().index()].type_regions;
    let outputs: Vec<&Ty> = match (sig.output.kind(), declared.output.kind()) {
        (TyKind::Ref(..), _) if target_regions.is_empty() => vec![&declared.output],
        (TyKind::Adt(actual), TyKind::Adt(formal))
            if actual.id == TypeId::Tuple
                && formal.id == TypeId::Tuple
                && actual.generics.types.iter().all(flat_reference)
                && formal.generics.types.len() == actual.generics.types.len()
                && actual.generics.types.len() == target_regions.len()
                && matches!(target, Place::Local(_)) =>
        {
            formal.generics.types.iter().collect()
        }
        _ if target_regions.is_empty() => Vec::new(),
        _ => return Err(unsupported("call abstraction needs nested output projections")),
    };
    if arguments.iter().any(|op|
        matches!(op, Operand::Copy(p) | Operand::Move(p) if !places.locals[p.local().index()].type_regions.is_empty())) {
        return Err(unsupported("call abstraction needs the nested input and output projections"));
    }
    let mut result_sources = Vec::new();
    if !outputs.is_empty() {
        // A bound T: 'a instantiated with a primitive has no reference
        // projection to add to the call abstraction.
        let scalar_type_bounds = fun.generics.types_outlive.iter().all(|pred| {
            pred.regions.is_empty()
                && matches!(pred.skip_binder.0.kind(), TyKind::TypeVar(_))
                && ptr.generics.types.iter().all(scalar)
        });
        if !scalar_type_bounds
            || !fun.generics.trait_type_constraints.is_empty()
        {
            return Err(unsupported("call needs constrained lifetime projections"));
        }
        let bounds = fun.generics.regions_outlive.iter()
            .map(|pred| {
                if !pred.regions.is_empty() {
                    return Err(unsupported("higher-ranked lifetime bounds in call shape"));
                }
                Ok(pred.clone().apply(Default::default()))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        for output in outputs {
            let mut sources = BTreeSet::new();
            let mut checked_root_reference = false;
            for (i, arg) in sig.inputs.iter().enumerate() {
                if !matches!(arg.kind(), TyKind::Ref(..)) {
                    continue;
                }
                let input = &declared.inputs[i];
                let flows_to_result = match (input.kind(), output.kind()) {
                    (TyKind::Ref(r, _, _), TyKind::Ref(out, _, _)) => {
                        if !matches!(r, Region::Static | Region::Var(_))
                            || !matches!(out, Region::Static | Region::Var(_)) {
                            return Err(unsupported("missing declared region in call shape"));
                        }
                        checked_root_reference = true;
                        signature_outlives(&bounds, *r, *out)
                    }
                    (TyKind::TypeVar(r), TyKind::TypeVar(out)) => r == out,
                    _ => return Err(unsupported("call needs a generalized lifetime relation")),
                };
                if flows_to_result {
                    let (Operand::Move(Place::Local(id)) | Operand::Copy(Place::Local(id))) =
                        arguments[i]
                    else {
                        return Err(unsupported(
                            "reference call operand must identify a local projection",
                        ));
                    };
                    sources.insert(id);
                }
            }
            if sources.is_empty() && (!checked_root_reference || !target_regions.is_empty()) {
                return Err(unsupported("reference return without an input lifetime"));
            }
            result_sources.push(sources);
        }
    }
    Ok(Operation::Assign(
        target,
        Rhs::Call {
            callee,
            arguments,
            function_operand,
            shape: CallShape::Legacy(result_sources),
        },
    ))
}

pub(crate) fn lower(
    body: &u::ExprBody,
    krate: Option<&TranslatedCrate>,
    facts: &BodyBorrowckInfo,
) -> Result<Program, Error> {
    if let Some(reason) = &facts.unsupported {
        return Err(unsupported(reason));
    }
    if body.locals.locals.is_empty() || body.locals.arg_count >= body.locals.locals.len() {
        return Err(invalid("missing return local or invalid argument count"));
    }
    let places = Places::new(body, krate, facts)?;
    let static_vid = NLL_STATIC_REGION_VID;
    let from_static: BTreeSet<_> = facts.outlives.iter()
        .filter_map(|r| (r.longer == static_vid).then_some(r.shorter)).collect();
    let static_equivalent: Vec<_> = facts.outlives.iter()
        .filter_map(|r| (r.shorter == static_vid && from_static.contains(&r.longer)).then_some(r.longer)).collect();
    let params = krate.and_then(|krate| krate.fun_decls.get(facts.function_id))
        .map(|fun| &fun.generics);
    let mut references = BTreeSet::new();
    for (id, local) in body.locals.locals.iter_enumerated() {
        if local.index != id {
            return Err(invalid("local index differs from its position"));
        }
        if let TyKind::Ref(..) = local.ty.kind() {
            references.insert(id);
        }
    }
    let mut signatures = BTreeMap::new();
    for row in &facts.call_signatures {
        if signatures.insert(row.mir_origin, row).is_some() {
            return Err(invalid("duplicate MIR call signature"));
        }
    }
    let call_sites: BTreeMap<_, _> = facts.points.iter().filter_map(|point| {
        let row = signatures.get(&point.mir_origin?)?;
        Some((Location::from(point.location), *row))
    }).collect();
    let mut string_operands = BTreeMap::<_, BTreeMap<_, _>>::new();
    for &(origin, argument, region) in &facts.string_operands {
        if string_operands.entry(origin).or_default().insert(argument, region).is_some() {
            return Err(invalid("duplicate MIR string operand"));
        }
    }
    let string_sites: BTreeMap<_, _> = facts.points.iter().filter_map(|point| {
        let regions = string_operands.get(&point.mir_origin?)?;
        Some((Location::from(point.location), regions))
    }).collect();
    let mut promoted = BTreeMap::new();
    for row in &facts.promoted_constants {
        if row.regions.is_empty() || row.regions.iter().collect::<BTreeSet<_>>().len() != row.regions.len()
            || promoted.insert(row.mir_origin, row).is_some()
        {
            return Err(invalid("malformed promoted constant projections"));
        }
    }
    let promoted_sites: BTreeMap<_, _> = facts.points.iter().filter_map(|point| {
        let row = promoted.get(&point.mir_origin?)?;
        Some((Location::from(point.location), *row))
    }).collect();
    let mut static_constants = BTreeMap::new();
    for row in &facts.static_constants {
        if row.regions.is_empty() || row.regions.iter().collect::<BTreeSet<_>>().len() != row.regions.len()
            || promoted.contains_key(&row.mir_origin) || static_constants.insert(row.mir_origin, row).is_some()
        {
            return Err(invalid("malformed static constant projections"));
        }
    }
    let static_sites: BTreeMap<_, _> = facts.points.iter().filter_map(|point| {
        let row = static_constants.get(&point.mir_origin?)?;
        Some((Location::from(point.location), *row))
    }).collect();
    let metadata_sites: BTreeMap<_, _> = facts.points.iter().filter_map(|point| {
        Some((Location::from(point.location), point.pointer_metadata?))
    }).collect();
    let synthetic_sites: BTreeSet<_> = facts.points.iter()
        .filter(|point| point.synthetic && point.mir_origin.is_none())
        .map(|point| Location::from(point.location)).collect();
    // Charon requires a normal target even when the original MIR call has
    // none. That placeholder has a synthetic abort terminator. A real MIR
    // abort still has an origin, even when preceded by inserted storage.
    let absent_call_returns: BTreeSet<_> = facts.points.iter().filter_map(|point| {
        let block = body.body.get(point.location.block)?;
        (point.synthetic && point.mir_origin.is_none()
            && point.location.statement_index == block.statements.len()
            && matches!(block.terminator.kind,
                u::TerminatorKind::Abort(a::AbortKind::UndefinedBehavior)))
            .then_some(point.location.block)
    }).collect();
    let mut blocks = BTreeMap::new();
    let mut explicit_storage = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut pending = VecDeque::from([u::START_BLOCK_ID]);
    while let Some(block) = pending.pop_front() {
        let location = Location {
            block,
            statement_index: 0,
        };
        if !visited.insert(block) {
            continue;
        }
        let data = body
            .body
            .get(block)
            .ok_or_else(|| invalid("missing block").at(location))?;
        let mut operations = Vec::new();
        let mut synthetic_start = 0;
        for (statement_index, stmt) in data.statements.iter().enumerate() {
            let location = Location {
                block,
                statement_index,
            };
            let op = statement(&stmt.kind, &body.locals, &places, krate, params, StatementFacts {
                promoted: promoted_sites.get(&location).copied(),
                static_constant: static_sites.get(&location).copied(),
                string_assignment: string_sites.get(&location).and_then(|r| r.get(&None)).copied(),
                pointer_metadata: metadata_sites.get(&location).copied(),
                synthetic_prefix: &data.statements[synthetic_start..statement_index],
                mir_locals: &facts.mir_locals,
                static_equivalent: &static_equivalent,
            }).map_err(|e| e.at(location))?;
            if !synthetic_sites.contains(&location) {
                synthetic_start = statement_index + 1;
            }
            if let Operation::Allocate(id) = op {
                explicit_storage.insert(id);
            }
            operations.push(op);
        }
        let location = Location {
            block,
            statement_index: data.statements.len(),
        };
        let (op, mut successors) = match &data.terminator.kind {
            u::TerminatorKind::Goto { target } => (Operation::Goto, vec![*target]),
            u::TerminatorKind::ContractAssert {
                target,
                spec_closure_id,
                ..
            } => {
                let krate = krate
                    .ok_or_else(|| unsupported("specification captures require crate context"))?;
                let closure = &krate.spec_closures[*spec_closure_id];
                let captures = closure
                    .captures
                    .iter()
                    .map(|capture| match capture {
                        Rvalue::Use(a::Operand::Copy(place) | a::Operand::Move(place), _)
                        | Rvalue::Ref { place, .. } => Ok(Operand::Copy(places.lower(place)?)),
                        Rvalue::Use(a::Operand::Const(_), _) => Ok(Operand::Constant),
                        _ => Err(unsupported("specification capture expression")),
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                (Operation::SpecRead(captures), vec![*target])
            }
            u::TerminatorKind::Return => (Operation::Return, vec![]),
            u::TerminatorKind::Abort(_) | u::TerminatorKind::UnwindResume => {
                (Operation::Nop, vec![])
            }
            u::TerminatorKind::Switch { discr, .. } => (
                Operation::Inspect(
                    operand(discr, discr.ty(), &places).map_err(|e| e.at(location))?,
                ),
                data.targets().into_vec(),
            ),
            u::TerminatorKind::Drop { place, target, .. } => (
                Operation::Drop(places.lower(place).map_err(|e| e.at(location))?),
                vec![*target],
            ),
            u::TerminatorKind::Call { call, target, .. } => (
                call_operation(call, krate, &places, call_sites.get(&location).copied(), params, string_sites.get(&location).copied()).map_err(|e| e.at(location))?,
                (!absent_call_returns.contains(target)).then_some(*target).into_iter().collect(),
            ),
            u::TerminatorKind::Assert { assert, target, .. } => (
                Operation::Inspect(
                    operand(&assert.cond, assert.cond.ty(), &places).map_err(|e| e.at(location))?,
                ),
                vec![*target],
            ),
            _ => return Err(unsupported("unsupported ULLBC terminator").at(location)),
        };
        operations.push(op);
        successors.sort_unstable();
        successors.dedup();
        pending.extend(successors.iter().copied());
        blocks.insert(
            block,
            Block {
                operations,
                successors,
                predecessors: Vec::new(),
            },
        );
    }
    let edges: Vec<_> = blocks
        .iter()
        .flat_map(|(id, block)| block.successors.iter().map(move |target| (*id, *target)))
        .collect();
    for (source, target) in edges {
        blocks.get_mut(&target).unwrap().predecessors.push(source);
    }
    let raw_pointers = if places.has_local_raw_deref || blocks.values().flat_map(|block| &block.operations)
        .any(|op| matches!(op, Operation::Assign(_, Rhs::RawAddress { .. }))) {
        body.locals.locals.iter_enumerated()
            .filter_map(|(id, local)| plain_pointer_value(&local.ty).then_some(id)).collect()
    } else {
        BTreeSet::new()
    };
    Ok(Program {
        union_places: places.union_places(krate),
        deref_types: places.deref_types,
        raw_deref_fields: places.raw_deref_fields,
        strings: places.strings,
        byte_strings: places.byte_strings,
        locals: places.locals,
        nested_input_referents: places.nested_input_referents,
        blocks,
        references,
        raw_pointers,
        explicit_storage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_substitution_resolves_only_the_matching_supertrait_witness() {
        let meta = |ty| TraitRef::new_builtin(
            0.into(), ty, Default::default(), BuiltinImplData::MetaSized,
        );
        let evidence = meta(Ty::mk_bool());
        let sized = TraitRef::new_builtin(
            1.into(), Ty::mk_bool(), [evidence.clone()].into(), BuiltinImplData::Sized,
        );
        let project = |index: usize, predicate: &TraitRef| TraitRef::new(
            TraitRefKind::ParentClause(Box::new(sized.clone()), index.into()),
            predicate.trait_decl_ref.clone(),
        );
        let adt = |witness| {
            let mut args = GenericArgs::new_types([Ty::mk_bool()].into());
            args.trait_refs.push(witness);
            Ty::new(TyKind::Adt(TypeDeclRef::new(TypeId::Adt(0.into()), args)))
        };
        let expected = adt(evidence.clone());
        assert!(compatible(&adt(project(0, &evidence)), &expected));
        assert!(!compatible(&adt(project(1, &evidence)), &expected));
        assert!(!compatible(&adt(project(0, &meta(Ty::mk_usize()))), &expected));
    }

    #[test]
    fn slice_reborrow_requires_length_from_the_same_pointer() {
        let slice = Ty::new(TyKind::Slice(Ty::mk_bool()));
        let reference = Ty::new(TyKind::Ref(Region::Erased, slice.clone(), RefKind::Mut));
        let pointer = a::Place::new(LocalId::from(1), reference.clone());
        let other = a::Place::new(LocalId::from(2), reference);
        let referent = pointer.clone().project(ProjectionElem::Deref, slice);
        let length = |p: a::Place, ty| a::Operand::Copy(p.project(ProjectionElem::PtrMetadata, ty));
        assert!(borrow_metadata_matches(&referent, &length(pointer.clone(), Ty::mk_usize()), None, None, false));
        assert!(!borrow_metadata_matches(&referent, &length(other, Ty::mk_usize()), None, None, false));
        assert!(!borrow_metadata_matches(&referent, &length(pointer, Ty::mk_bool()), None, None, false));
        assert!(!borrow_metadata_matches(&referent, &a::Operand::mk_const_unit(), None, None, false));
    }

    #[test]
    fn unsized_tail_reborrow_requires_the_wrapper_pointers_metadata() {
        let krate = TranslatedCrate::default();
        let parameter = Ty::new(TyKind::TypeVar(DeBruijnVar::bound(DeBruijnId::ZERO, TypeVarId::ZERO)));
        let wrapper = Ty::mk_tuple(vec![Ty::mk_bool(), parameter.clone()]);
        let reference = Ty::new(TyKind::Ref(Region::Erased, wrapper.clone(), RefKind::Shared));
        let pointer = a::Place::new(LocalId::from(1), reference.clone());
        let other = a::Place::new(LocalId::from(2), reference);
        let referent = pointer.clone().project(ProjectionElem::Deref, wrapper).project(
            ProjectionElem::Field(FieldProjKind::Tuple(2), FieldId::from(1)), parameter.clone());
        let inherited = Ty::new(TyKind::PtrMetadata(parameter));
        let metadata = |p: a::Place, ty| a::Operand::Copy(p.project(ProjectionElem::PtrMetadata, ty));
        assert!(borrow_metadata_matches(&referent, &metadata(pointer.clone(), inherited.clone()), Some(&krate), None, false));
        assert!(!borrow_metadata_matches(&referent, &metadata(other, inherited), Some(&krate), None, false));
        assert!(!borrow_metadata_matches(&referent, &metadata(pointer, Ty::mk_usize()), Some(&krate), None, false));
        assert!(!borrow_metadata_matches(&referent, &a::Operand::mk_const_unit(), Some(&krate), None, false));
    }
}
