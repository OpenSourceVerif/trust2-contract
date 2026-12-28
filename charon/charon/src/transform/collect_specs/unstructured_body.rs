use crate::{
    ast::{
        Body, BodyVisitable, BorrowKind, BuiltinFunId, Call, ConstantExprKind, ContractAssertKind,
        DeBruijnId, DeBruijnVar, FieldId, FnOperand, FnPtrKind, FunDecl, FunDeclId, FunId, Literal,
        Local, LocalId, Operand, Place, PlaceKind, ProjectionElem, QuantKind, Region, Rvalue,
        ScalarValue, Span, SpecClosure, SpecClosureId, TraitDeclId, TyKind, TyVisitable,
        TypeDeclId, TypeId, WithRetag, ullbc_ast_utils::BodyBuilder, visitor::AstVisitable,
    },
    errors::Level,
    ids::IndexMap,
    transform::{TransformCtx, ctx::UllbcPass},
    ullbc_ast::{BlockId, ExprBody, Statement, StatementKind, TerminatorKind},
};

use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Mutex,
};

/// A host-level specification closure whose captures were erased before `mir_borrowck`.
#[derive(Debug, Clone)]
pub struct PendingSpecClosure {
    /// Closure state `TypeDeclId` registered during MIR-to-ULLBC translation.
    pub closure_type_decl_id: TypeDeclId,
    /// Capture expressions translated in the host function's `LocalId` namespace.
    pub captures: Vec<Rvalue>,
}

/// Pending host-level specifications associated with a translated `FunDecl`.
#[derive(Debug, Clone, Default)]
pub struct PendingFunSpecs {
    /// Whether the host function has a trusted contract.
    pub trusted: bool,
    /// Preconditions in MIR entry execution order.
    pub preconditions: Vec<PendingSpecClosure>,
    /// Postconditions in MIR entry execution order.
    pub postconditions: Vec<PendingSpecClosure>,
    /// Inline assertions/assumptions keyed by the 0-based anchor ID in `SpecEntry(anchor_id)`.
    pub inline_asserts: HashMap<u32, (ContractAssertKind, PendingSpecClosure)>,
}

impl PendingFunSpecs {
    /// Mutably iterates over all captured `Rvalue` expressions across preconditions,
    /// postconditions, and inline assertions.
    pub fn iter_captures_mut(&mut self) -> impl Iterator<Item = &mut Rvalue> {
        self.preconditions
            .iter_mut()
            .chain(self.postconditions.iter_mut())
            .chain(self.inline_asserts.values_mut().map(|(_, spec)| spec))
            .flat_map(|spec| spec.captures.iter_mut())
    }

    /// Shifts all captured host `LocalId`s at or above `from_index` by `delta`.
    ///
    /// Used when an enclosing runtime closure inserts `tupled_args` at `LocalId(2)`.
    pub fn shift_locals_from(&mut self, from_index: usize, delta: usize) {
        for rvalue in self.iter_captures_mut() {
            rvalue.dyn_visit_in_body_mut(|local_id: &mut LocalId| {
                if local_id.index() >= from_index {
                    *local_id += delta;
                }
            });
        }
    }
}

/// ULLBC pass that converts `trust2-contract` specification closures into `SpecClosure` nodes.
pub struct Transform {
    transformed: Mutex<HashSet<FunDeclId>>,
    fn_trait_id: Option<TraitDeclId>,
    fn_mut_trait_id: Option<TraitDeclId>,
    fn_once_trait_id: Option<TraitDeclId>,
}

impl Transform {
    /// Creates the specification collection pass, resolving `Fn`, `FnMut`, and `FnOnce` trait IDs.
    pub fn new(ctx: &TransformCtx) -> Self {
        let mut fn_trait_id = None;
        let mut fn_mut_trait_id = None;
        let mut fn_once_trait_id = None;
        for (trait_id, trait_) in ctx.translated.trait_decls.iter_enumerated() {
            let name = &trait_.item_meta.name;
            if name.equals_ref_name(&["core", "ops", "function", "Fn"]) {
                fn_trait_id = Some(trait_id);
            } else if name.equals_ref_name(&["core", "ops", "function", "FnMut"]) {
                fn_mut_trait_id = Some(trait_id);
            } else if name.equals_ref_name(&["core", "ops", "function", "FnOnce"]) {
                fn_once_trait_id = Some(trait_id);
            }
        }
        Self {
            transformed: Mutex::new(HashSet::new()),
            fn_trait_id,
            fn_mut_trait_id,
            fn_once_trait_id,
        }
    }

    /// Extracts the closure `FunDecl` for `closure_type_decl_id`, unpacks its argument tuple and
    /// captured state fields, and returns a normalized `SpecClosure`.
    fn build_spec_closure(
        &self,
        ctx: &mut TransformCtx,
        host_region_count: usize,
        closure_type_decl_id: TypeDeclId,
        captures: Vec<Rvalue>,
    ) -> SpecClosure {
        let closure_type_decl = ctx
            .translated
            .type_decls
            .remove(closure_type_decl_id)
            .unwrap();
        let closure_fields = closure_type_decl.kind.as_struct().unwrap();

        let (mut fn_method_decl, is_ref_self) = {
            let trait_impl_ids: Vec<_> = ctx
                .translated
                .trait_impls
                .iter_enumerated()
                .filter_map(|(trait_impl_id, trait_impl)| {
                    let TyKind::Adt(type_ref) =
                        trait_impl.impl_trait.self_ty(&ctx.translated)?.kind()
                    else {
                        return None;
                    };
                    let TypeId::Adt(type_decl_id) = type_ref.id else {
                        return None;
                    };
                    (type_decl_id == closure_type_decl_id).then_some(trait_impl_id)
                })
                .collect();

            let mut fn_decl = None;
            let mut fn_mut_decl = None;
            let mut fn_once_decl = None;
            for trait_impl_id in trait_impl_ids {
                let trait_impl = ctx.translated.trait_impls.remove(trait_impl_id).unwrap();
                let mut methods: Vec<_> = trait_impl
                    .methods
                    .into_iter()
                    .map(|trait_method| {
                        ctx.translated
                            .fun_decls
                            .remove(trait_method.skip_binder.id)
                            .unwrap()
                    })
                    .collect();
                let impl_trait_id = Some(trait_impl.impl_trait.id);
                if impl_trait_id == self.fn_trait_id {
                    fn_decl = methods.pop();
                } else if impl_trait_id == self.fn_mut_trait_id {
                    fn_mut_decl = methods.pop();
                } else if impl_trait_id == self.fn_once_trait_id {
                    fn_once_decl = methods.pop();
                }
            }
            if let Some(decl) = fn_decl {
                (decl, true)
            } else if let Some(decl) = fn_mut_decl {
                (decl, true)
            } else {
                (fn_once_decl.unwrap(), false)
            }
        };

        let prev_in_spec = ctx.in_spec_body;
        ctx.in_spec_body = true;
        self.transform_function_with_regions(ctx, &mut fn_method_decl, host_region_count);
        ctx.in_spec_body = prev_in_spec;
        assert_eq!(fn_method_decl.signature.inputs.len(), 2);
        assert_eq!(fn_method_decl.signature.output, crate::ast::Ty::mk_bool());
        let mut spec_body = fn_method_decl.body.to_unstructured().unwrap();

        let tupled_args_id = LocalId::from(2);
        let tupled_args = &spec_body.locals[tupled_args_id];
        let TyKind::Adt(type_ref) = tupled_args.ty.kind() else {
            unreachable!();
        };
        assert!(matches!(type_ref.id, TypeId::Tuple));
        let arg_types = &type_ref.generics.types;
        let arg_locals = arg_types
            .iter_enumerated()
            .map(|(type_var_id, ty)| Local {
                index: tupled_args_id + type_var_id.raw(),
                name: None,
                span: tupled_args.span,
                ty: ty.clone(),
            })
            .collect();
        unpack_local(
            &mut spec_body,
            tupled_args_id,
            arg_locals,
            |place: &Place| {
                let PlaceKind::Projection(place_, ProjectionElem::Field(.., field_id)) =
                    &place.kind
                else {
                    return None;
                };
                let PlaceKind::Local(local_id) = place_.kind else {
                    return None;
                };
                (local_id == tupled_args_id).then_some(field_id.raw())
            },
            &mut ctx.translated.spec_closures,
        );

        let self_id = LocalId::from(1);
        let self_span = spec_body.locals[self_id].span;
        let state_generics = if is_ref_self {
            let TyKind::Ref(_, state_ty, _) = spec_body.locals[self_id].ty.kind() else {
                unreachable!();
            };
            let TyKind::Adt(state_tref) = state_ty.kind() else {
                unreachable!();
            };
            state_tref.generics.clone()
        } else {
            let TyKind::Adt(state_tref) = spec_body.locals[self_id].ty.kind() else {
                unreachable!();
            };
            state_tref.generics.clone()
        };

        assert_eq!(captures.len(), closure_fields.len());
        let mut new_captures = IndexMap::with_capacity(1 + captures.len());
        let capture_locals: Vec<_> = captures
            .into_iter()
            .enumerate()
            .map(|(id, cap_rvalue)| {
                let new_local_id = self_id + id;
                let cap_ty = closure_fields[FieldId::from(id)]
                    .ty
                    .clone()
                    .substitute(&state_generics);
                new_captures.set_slot_extend(new_local_id, cap_rvalue);
                Local {
                    index: new_local_id,
                    name: None,
                    span: self_span,
                    ty: cap_ty,
                }
            })
            .collect();

        unpack_local(
            &mut spec_body,
            self_id,
            capture_locals,
            |place: &Place| {
                let PlaceKind::Projection(base, ProjectionElem::Field(_, field_id)) = &place.kind
                else {
                    return None;
                };
                let matches_self = if is_ref_self {
                    matches!(
                        &base.kind,
                        PlaceKind::Projection(inner, ProjectionElem::Deref)
                            if matches!(inner.kind, PlaceKind::Local(lid) if lid == self_id)
                    )
                } else {
                    matches!(base.kind, PlaceKind::Local(lid) if lid == self_id)
                };
                matches_self.then_some(field_id.raw())
            },
            &mut ctx.translated.spec_closures,
        );

        // Erase closure-introduced item region parameters (indices >= `host_region_count`), keeping
        // any host item region parameters intact, then freshen body/erased regions.
        spec_body.dyn_visit_mut(|region: &mut Region| {
            if let Region::Var(DeBruijnVar::Bound(DeBruijnId::ZERO, rid)) = *region
                && rid.index() >= host_region_count
            {
                *region = Region::Erased;
            }
        });
        let spec_body = BodyBuilder {
            span: Span::default(),
            body: spec_body,
            current_block: BlockId::default(),
            unwind_block: None,
        }
        .build();

        SpecClosure {
            body: Body::Unstructured(spec_body),
            captures: new_captures,
        }
    }

    /// Substitutes single-assignment capture-preparation temporaries (`CopyForDeref`/`Use`
    /// aliases and `*(&target)` reborrows) inside `place` so quantifier captures never reference
    /// erased temporary locals.
    fn resolve_quantifier_place(
        place: &Place,
        place_aliases: &HashMap<LocalId, Place>,
        ref_targets: &HashMap<LocalId, Place>,
    ) -> Place {
        match &place.kind {
            PlaceKind::Local(lid) => place_aliases
                .get(lid)
                .cloned()
                .unwrap_or_else(|| place.clone()),
            PlaceKind::Global(_) => place.clone(),
            PlaceKind::Projection(base, proj) => {
                if matches!(proj, ProjectionElem::Deref)
                    && let PlaceKind::Local(lid) = base.kind
                    && let Some(target) = ref_targets.get(&lid)
                {
                    return target.clone();
                }
                let resolved_base =
                    Self::resolve_quantifier_place(base, place_aliases, ref_targets);
                let mut resolved_proj = proj.clone();
                resolved_proj.dyn_visit_in_body_mut(|p: &mut Place| {
                    *p = Self::resolve_quantifier_place(p, place_aliases, ref_targets);
                });
                Place {
                    kind: PlaceKind::Projection(Box::new(resolved_base), resolved_proj),
                    ty: place.ty.clone(),
                }
            }
        }
    }

    /// Collects quantifier closures (`forall!` / `exists!`) inside specification bodies directly
    /// from ULLBC statements, transitively folding block-local compiler-generated capture
    /// temporaries while preserving user bindings and non-capture statements in `statements`.
    fn collect_quantifier_spec_closure(
        &self,
        call_args: Vec<Operand>,
        statements: &mut Vec<Statement>,
        locals: &crate::ast::Locals,
        used_outside_block: &HashSet<LocalId>,
        ctx: &mut TransformCtx,
        host_region_count: usize,
    ) -> SpecClosure {
        let [closure] = call_args.try_into().unwrap();
        let Operand::Move(closure) = closure else {
            unreachable!();
        };
        let PlaceKind::Local(closure_local_id) = closure.kind else {
            unreachable!();
        };
        let TyKind::Adt(type_ref) = closure.ty.kind() else {
            unreachable!();
        };
        let TypeId::Adt(closure_type_decl_id) = type_ref.id else {
            unreachable!();
        };

        let mut assign_counts: HashMap<LocalId, usize> = HashMap::new();
        for stmt in statements.iter() {
            if let StatementKind::Assign(lhs, _) = &stmt.kind
                && let Some(lid) = lhs.local_id()
            {
                *assign_counts.entry(lid).or_insert(0) += 1;
            }
        }

        let mut place_aliases: HashMap<LocalId, Place> = HashMap::new();
        let mut ref_targets: HashMap<LocalId, Place> = HashMap::new();
        let mut capture_rvalues: IndexMap<LocalId, Rvalue> = IndexMap::new();
        let mut erased_locals: HashSet<LocalId> = HashSet::from([closure_local_id]);
        let mut kept_statements: Vec<Statement> = Vec::new();
        let mut closure_env_opt = None;

        for mut stmt in mem::take(statements) {
            match stmt.kind {
                StatementKind::Assign(lhs, rhs) => {
                    let erasable_temp = match lhs.kind {
                        PlaceKind::Local(lid)
                            if lid == closure_local_id
                                || (assign_counts.get(&lid) == Some(&1)
                                    && locals[lid].name.is_none()
                                    && !used_outside_block.contains(&lid)) =>
                        {
                            Some(lid)
                        }
                        _ => None,
                    };
                    match (erasable_temp, rhs) {
                        (Some(lid), Rvalue::Aggregate(.., env)) if lid == closure_local_id => {
                            closure_env_opt = Some(env);
                        }
                        (Some(lid), Rvalue::Use(Operand::Copy(src) | Operand::Move(src), _)) => {
                            let resolved =
                                Self::resolve_quantifier_place(&src, &place_aliases, &ref_targets);
                            place_aliases.insert(lid, resolved.clone());
                            capture_rvalues.set_slot_extend(
                                lid,
                                Rvalue::Use(Operand::Copy(resolved), WithRetag::No),
                            );
                            erased_locals.insert(lid);
                        }
                        (
                            Some(lid),
                            Rvalue::Ref {
                                place,
                                kind,
                                mut ptr_metadata,
                            },
                        ) => {
                            let resolved = Self::resolve_quantifier_place(
                                &place,
                                &place_aliases,
                                &ref_targets,
                            );
                            ptr_metadata.dyn_visit_in_body_mut(|p: &mut Place| {
                                *p =
                                    Self::resolve_quantifier_place(p, &place_aliases, &ref_targets);
                            });
                            ref_targets.insert(lid, resolved.clone());
                            capture_rvalues.set_slot_extend(
                                lid,
                                Rvalue::Ref {
                                    place: resolved,
                                    kind,
                                    ptr_metadata,
                                },
                            );
                            erased_locals.insert(lid);
                        }
                        (_, mut other_rhs) => {
                            let mut lhs =
                                Self::resolve_quantifier_place(&lhs, &place_aliases, &ref_targets);
                            lhs.dyn_visit_in_body_mut(|p: &mut Place| {
                                *p =
                                    Self::resolve_quantifier_place(p, &place_aliases, &ref_targets);
                            });
                            other_rhs.dyn_visit_in_body_mut(|p: &mut Place| {
                                *p =
                                    Self::resolve_quantifier_place(p, &place_aliases, &ref_targets);
                            });
                            stmt.kind = StatementKind::Assign(lhs, other_rhs);
                            kept_statements.push(stmt);
                        }
                    }
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::PlaceMention(_)
                | StatementKind::Nop => {
                    kept_statements.push(stmt);
                }
                _ => {
                    stmt.dyn_visit_in_body_mut(|p: &mut Place| {
                        *p = Self::resolve_quantifier_place(p, &place_aliases, &ref_targets);
                    });
                    kept_statements.push(stmt);
                }
            }
        }

        kept_statements.retain(|stmt| match &stmt.kind {
            StatementKind::StorageLive(lid) | StatementKind::StorageDead(lid) => {
                !erased_locals.contains(lid)
            }
            StatementKind::PlaceMention(p) => {
                p.local_id().is_none_or(|lid| !erased_locals.contains(&lid))
            }
            StatementKind::Nop => false,
            _ => true,
        });
        *statements = kept_statements;

        let closure_env = closure_env_opt.expect("quantifier call must construct a closure");
        let captures = closure_env
            .into_iter()
            .map(|operand| match operand {
                Operand::Move(place) | Operand::Copy(place)
                    if matches!(place.kind, PlaceKind::Local(lid) if capture_rvalues.get(lid).is_some()) =>
                {
                    let PlaceKind::Local(lid) = place.kind else {
                        unreachable!();
                    };
                    capture_rvalues[lid].clone()
                }
                Operand::Move(place) | Operand::Copy(place) => {
                    let resolved =
                        Self::resolve_quantifier_place(&place, &place_aliases, &ref_targets);
                    Rvalue::Use(Operand::Copy(resolved), WithRetag::No)
                }
                Operand::Const(..) => Rvalue::Use(operand, WithRetag::No),
            })
            .collect();

        self.build_spec_closure(ctx, host_region_count, closure_type_decl_id, captures)
    }

    fn transform_function_with_regions(
        &self,
        ctx: &mut TransformCtx,
        func_decl: &mut FunDecl,
        host_region_count: usize,
    ) {
        if !self.transformed.lock().unwrap().insert(func_decl.def_id) {
            return;
        }

        let mut pending = ctx.pending_specs.remove(&func_decl.def_id);
        if let Some(pending) = &mut pending {
            func_decl.specs.trusted = pending.trusted;
            for pre in mem::take(&mut pending.preconditions) {
                let spec_closure = self.build_spec_closure(
                    ctx,
                    host_region_count,
                    pre.closure_type_decl_id,
                    pre.captures,
                );
                func_decl.specs.preconditions.push(spec_closure);
            }
            for post in mem::take(&mut pending.postconditions) {
                let spec_closure = self.build_spec_closure(
                    ctx,
                    host_region_count,
                    post.closure_type_decl_id,
                    post.captures,
                );
                func_decl.specs.postconditions.push(spec_closure);
            }
        }

        if func_decl.body.as_unstructured().is_none() {
            return;
        }
        let facts = func_decl
            .body
            .as_unstructured()
            .and_then(|b| crate::transform::borrowck::take(ctx, b));
        let body = func_decl.body.as_unstructured_mut().unwrap();

        let num_blocks = body.body.len();
        for block_idx in 0..num_blocks {
            let block_id = BlockId::from_usize(block_idx);
            let (func_kind, target) = {
                let TerminatorKind::Call {
                    call: Call { ref func, .. },
                    target,
                    ..
                } = body.body[block_id].terminator.kind
                else {
                    continue;
                };
                let FnOperand::Regular(func_ptr) = func else {
                    continue;
                };
                let FnPtrKind::Fun(FunId::Builtin(builtin_func_id)) = *func_ptr.kind else {
                    continue;
                };
                (builtin_func_id, target)
            };

            match func_kind {
                BuiltinFunId::SpecEntry => {
                    let TerminatorKind::Call { ref call, .. } = body.body[block_id].terminator.kind
                    else {
                        unreachable!();
                    };
                    let anchor_id = extract_anchor_id(&call.args)
                        .expect("inline spec anchor must carry a u32 constant ID");
                    let (kind, pending_spec) = pending
                        .as_mut()
                        .and_then(|p| p.inline_asserts.remove(&anchor_id))
                        .expect("missing PendingSpecClosure for inline spec anchor");
                    let spec_closure = self.build_spec_closure(
                        ctx,
                        host_region_count,
                        pending_spec.closure_type_decl_id,
                        pending_spec.captures,
                    );
                    body.body[block_id].terminator.kind = TerminatorKind::ContractAssert {
                        kind,
                        spec_closure_id: ctx.translated.spec_closures.push(spec_closure),
                        target,
                    };
                }
                BuiltinFunId::SpecForAll | BuiltinFunId::SpecExists => {
                    let kind = if func_kind == BuiltinFunId::SpecForAll {
                        QuantKind::ForAll
                    } else {
                        QuantKind::Exists
                    };
                    let (call_args, call_dest) = {
                        let TerminatorKind::Call { ref mut call, .. } =
                            body.body[block_id].terminator.kind
                        else {
                            unreachable!();
                        };
                        (mem::take(&mut call.args), call.dest.clone())
                    };
                    let mut used_outside_block = HashSet::new();
                    call_dest.dyn_visit_in_body(|&lid: &LocalId| {
                        used_outside_block.insert(lid);
                    });
                    for (other_id, other_block) in body.body.iter_enumerated() {
                        if other_id == block_id {
                            continue;
                        }
                        for stmt in &other_block.statements {
                            if !matches!(
                                stmt.kind,
                                StatementKind::StorageLive(_) | StatementKind::StorageDead(_)
                            ) {
                                stmt.dyn_visit_in_body(|&lid: &LocalId| {
                                    used_outside_block.insert(lid);
                                });
                            }
                        }
                        other_block.terminator.dyn_visit_in_body(|&lid: &LocalId| {
                            used_outside_block.insert(lid);
                        });
                    }
                    let spec_closure = self.collect_quantifier_spec_closure(
                        call_args,
                        &mut body.body[block_id].statements,
                        &body.locals,
                        &used_outside_block,
                        ctx,
                        host_region_count,
                    );
                    body.body[block_id].terminator.kind = TerminatorKind::Quant {
                        kind,
                        spec_closure_id: ctx.translated.spec_closures.push(spec_closure),
                        dest: call_dest,
                        target,
                    };
                }
                BuiltinFunId::SpecPrecondition
                | BuiltinFunId::SpecPostcondition
                | BuiltinFunId::SpecAssert
                | BuiltinFunId::SpecAssume
                | BuiltinFunId::SpecSplitCase => {
                    unreachable!(
                        "host-level specifications are extracted and erased before mir_borrowck"
                    );
                }
                _ => (),
            }
        }

        if let Some(body) = func_decl.body.as_unstructured() {
            crate::transform::borrowck::put(ctx, body, facts);
        }
    }
}

impl UllbcPass for Transform {
    fn transform_function(&self, ctx: &mut TransformCtx, func_decl: &mut FunDecl) {
        let host_region_count = func_decl.generics.regions.len();
        self.transform_function_with_regions(ctx, func_decl, host_region_count);
        check_old(ctx, func_decl);
    }
}

/// Extracts the 0-based `u32` anchor argument passed to `trust2_contract::internal::anchor(anchor_id)`.
fn extract_anchor_id(args: &[Operand]) -> Option<u32> {
    let Operand::Const(const_expr) = args.first()? else {
        return None;
    };
    let ConstantExprKind::Literal(Literal::Scalar(ScalarValue::Unsigned(_, val))) =
        &const_expr.kind
    else {
        return None;
    };
    Some(*val as u32)
}

fn unpack_local(
    body: &mut ExprBody,
    id: LocalId,
    replace_with: Vec<Local>,
    mut match_field: impl FnMut(&Place) -> Option<usize>,
    spec_closures: &mut IndexMap<SpecClosureId, SpecClosure>,
) {
    for block in &mut body.body {
        block.statements.retain(|stmt| {
            !matches!(
                stmt.kind,
                StatementKind::StorageLive(lid) | StatementKind::StorageDead(lid) if lid == id
            )
        });
    }

    let count = replace_with.len();
    body.locals.arg_count = body.locals.arg_count + count - 1;

    // Step 1: Shift all existing locals `> id` up by `+count` (non-negative, so none can ever
    // alias `id` even when `count == 0`) and insert `replace_with` at `(id + 1)..=(id + count)`.
    let shift_up = |local_id: &mut LocalId| {
        if *local_id > id {
            *local_id += count;
        }
    };
    body.body.dyn_visit_in_body_mut(shift_up);
    body.body
        .dyn_visit_in_body(|&spec_closure_id: &SpecClosureId| {
            spec_closures[spec_closure_id]
                .captures
                .dyn_visit_in_body_mut(shift_up);
        });

    let inserted = replace_with
        .into_iter()
        .enumerate()
        .map(|(offset, local)| Local {
            index: id + 1 + offset,
            ..local
        });
    body.locals.locals.splice((id + 1)..(id + 1), inserted);
    for (idx, local) in body.locals.locals.iter_mut().enumerate() {
        local.index = LocalId::from(idx);
    }

    // Step 2: Rewrite field projections of `id` (which is still uniquely at `id`) to `id + 1 + k`.
    let mut rewrite_place = |place: &mut Place| {
        if let Some(field_idx) = match_field(place) {
            *place = body.locals.place_for_var(id + 1 + field_idx);
        }
    };
    body.body.dyn_visit_in_body_mut(&mut rewrite_place);
    body.body
        .dyn_visit_in_body(|&spec_closure_id: &SpecClosureId| {
            spec_closures[spec_closure_id]
                .captures
                .dyn_visit_in_body_mut(&mut rewrite_place);
        });

    // Step 3: Remove slot `id` and shift all locals `> id` down by 1.
    body.locals.locals.splice(id..=id, std::iter::empty());
    for (idx, local) in body.locals.locals.iter_mut().enumerate() {
        local.index = LocalId::from(idx);
    }
    let shift_down = |local_id: &mut LocalId| {
        assert_ne!(*local_id, id, "unpacked local `{id}` remained referenced");
        if *local_id > id {
            *local_id = LocalId::from(local_id.index() - 1);
        }
    };
    body.body.dyn_visit_in_body_mut(shift_down);
    body.body
        .dyn_visit_in_body(|&spec_closure_id: &SpecClosureId| {
            spec_closures[spec_closure_id]
                .captures
                .dyn_visit_in_body_mut(shift_down);
        });
}

/// Checks every `old(p)` reachable from the specifications of `func_decl`.
///
/// In a postcondition, possibly inside nested quantifiers, `p` must be a parameter of the
/// function, reached only through reborrows and copies. `old` is rejected in preconditions,
/// assertions and assumptions.
fn check_old(ctx: &TransformCtx, func_decl: &FunDecl) {
    let Some(body) = func_decl.body.as_unstructured() else {
        return;
    };
    let arg_count = body.locals.arg_count;
    for postcondition in &func_decl.specs.postconditions {
        check_old_in(ctx, &mut vec![postcondition], Some(arg_count));
    }
    for precondition in &func_decl.specs.preconditions {
        check_old_in(ctx, &mut vec![precondition], None);
    }
    for block in &body.body {
        if let TerminatorKind::ContractAssert {
            spec_closure_id, ..
        } = block.terminator.kind
        {
            let spec_closure = &ctx.translated.spec_closures[spec_closure_id];
            check_old_in(ctx, &mut vec![spec_closure], None);
        }
    }
}

/// `enclosing` lists the spec closures from the outermost one to the one being checked.
/// `arg_count` is the number of function parameters, or `None` where `old` is not allowed.
fn check_old_in<'a>(
    ctx: &'a TransformCtx,
    enclosing: &mut Vec<&'a SpecClosure>,
    arg_count: Option<usize>,
) {
    let body = enclosing.last().unwrap().body.as_unstructured().unwrap();
    for block in &body.body {
        match &block.terminator.kind {
            TerminatorKind::Call {
                call:
                    Call {
                        func: FnOperand::Regular(func_ptr),
                        args,
                        ..
                    },
                ..
            } if matches!(
                *func_ptr.kind,
                FnPtrKind::Fun(FunId::Builtin(BuiltinFunId::SpecOld))
            ) =>
            {
                let msg = match arg_count {
                    None => Some("`old` can only be used in postconditions"),
                    Some(arg_count) if !old_arg_is_param(enclosing, args, arg_count) => Some(
                        "the argument of `old` must be a mutable reference parameter of the function",
                    ),
                    Some(_) => None,
                };
                if let Some(msg) = msg {
                    ctx.span_err(block.terminator.span, msg, Level::ERROR);
                }
            }
            &TerminatorKind::Quant {
                spec_closure_id, ..
            } => {
                enclosing.push(&ctx.translated.spec_closures[spec_closure_id]);
                check_old_in(ctx, enclosing, arg_count);
                enclosing.pop();
            }
            _ => (),
        }
    }
}

fn old_arg_is_param(enclosing: &[&SpecClosure], args: &[Operand], arg_count: usize) -> bool {
    let [Operand::Copy(place) | Operand::Move(place)] = args else {
        return false;
    };
    let Some(mut local_id) = place.as_local() else {
        return false;
    };
    for (depth, spec_closure) in enclosing.iter().enumerate().rev() {
        let Some(captured) = trace_to_capture(spec_closure, local_id) else {
            return false;
        };
        if depth == 0 {
            return captured
                .as_local()
                .is_some_and(|id| (1..=arg_count).contains(&id.raw()));
        }
        let Some(id) = local_through_derefs(captured) else {
            return false;
        };
        local_id = id;
    }
    unreachable!()
}

/// Follows `local_id` in the body of `spec_closure` back through reborrows and copies to one
/// of its captures, and returns the place of the enclosing body that the capture borrows.
fn trace_to_capture(spec_closure: &SpecClosure, mut local_id: LocalId) -> Option<&Place> {
    let body = spec_closure.body.as_unstructured().unwrap();
    for _ in 0..body.locals.locals.len() {
        if let Some(capture) = spec_closure.captures.get(local_id) {
            let Rvalue::Ref {
                place,
                kind: BorrowKind::Shared,
                ..
            } = capture
            else {
                return None;
            };
            return Some(place);
        }
        let mut assigned = body
            .body
            .iter()
            .flat_map(|block| &block.statements)
            .filter_map(|statement| match &statement.kind {
                StatementKind::Assign(place, rvalue) if place.as_local() == Some(local_id) => {
                    Some(rvalue)
                }
                _ => None,
            });
        let (Some(rvalue), None) = (assigned.next(), assigned.next()) else {
            return None;
        };
        let place = match rvalue {
            Rvalue::Ref {
                place,
                kind: BorrowKind::Shared,
                ..
            } => place,
            Rvalue::Use(Operand::Copy(place) | Operand::Move(place), _) => place,
            _ => return None,
        };
        local_id = local_through_derefs(place)?;
    }
    None
}

/// Returns `l` if `place` is `l` or `*...*l`.
fn local_through_derefs(mut place: &Place) -> Option<LocalId> {
    loop {
        match &place.kind {
            PlaceKind::Local(local_id) => return Some(*local_id),
            PlaceKind::Projection(subplace, ProjectionElem::Deref) => place = subplace,
            _ => return None,
        }
    }
}
