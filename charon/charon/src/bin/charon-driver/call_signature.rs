//! Compiler region slots and signature entailments at original MIR calls.
use crate::borrowck::value_regions;
use charon_lib::ast::{BorrowckCallArgRegion, BorrowckCallOutlives, BorrowckCallSignature};
use rustc_borrowck::consumers::BodyWithBorrowckFacts;
use rustc_hir::def_id::DefId;
use rustc_infer::infer::{
    RegionVariableOrigin, TyCtxtInferExt, outlives::env::OutlivesEnvironment,
};
use rustc_infer::traits::ObligationCause;
use rustc_middle::{
    mir,
    ty::{self, TypeSuperVisitable, TypeVisitable, TypeVisitor},
};
use rustc_span::DUMMY_SP;
use rustc_trait_selection::traits::{
    NormalizeExt, ScrubbedTraitError, TraitEngine, TraitEngineExt,
};
use std::collections::{HashMap, HashSet};

pub(crate) fn extract<'tcx>(
    tcx: ty::TyCtxt<'tcx>,
    facts: &BodyWithBorrowckFacts<'tcx>,
) -> Vec<BorrowckCallSignature> {
    let body = &facts.body;
    body.basic_blocks
        .iter_enumerated()
        .filter_map(|(block, data)| {
            let mir::TerminatorKind::Call {
                func,
                args,
                destination,
                ..
            } = &data.terminator().kind
            else {
                return None;
            };
            let func_ty = func.ty(body, tcx);
            let source = if matches!(func_ty.kind(), ty::FnDef(..)) {
                "callee-signature"
            } else {
                "caller-outlives"
            };
            let mut record = BorrowckCallSignature {
                mir_origin: (block.index(), data.statements.len()),
                source: source.into(),
                unsupported: None,
                inputs: vec![],
                output: vec![],
                outlives: vec![],
            };
            let inputs: Vec<_> = args.iter().map(|arg| arg.node.ty(body, tcx)).collect();
            let output = destination.ty(body, tcx).ty;
            if let Err(reason) = fill(tcx, facts, func_ty, &inputs, output, &mut record) {
                record.unsupported = Some(reason.into());
            }
            Some(record)
        })
        .collect()
}

fn fill<'tcx>(
    tcx: ty::TyCtxt<'tcx>,
    facts: &BodyWithBorrowckFacts<'tcx>,
    func_ty: ty::Ty<'tcx>,
    inputs: &[ty::Ty<'tcx>],
    output: ty::Ty<'tcx>,
    record: &mut BorrowckCallSignature,
) -> Result<(), &'static str> {
    let input_regions: Vec<_> = inputs.iter().copied().map(value_regions).collect();
    let output_regions = value_regions(output);
    let region_id = |r: ty::Region<'tcx>| match r.kind() {
        ty::ReVar(id) => Ok(id.index()),
        _ => Err("call operand or result includes a non-inference-region slot"),
    };
    record.inputs = inputs
        .iter()
        .zip(&input_regions)
        .map(|(&ty, regions)| {
            regions
                .iter()
                .map(|&r| {
                    Ok::<_, &'static str>(BorrowckCallArgRegion {
                        region: region_id(r)?,
                        invariant: invariant(tcx, ty, r),
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<_, _>>()?;
    record.output = output_regions
        .iter()
        .copied()
        .map(region_id)
        .collect::<Result<_, _>>()?;
    if !input_regions.iter().any(|r| !r.is_empty()) {
        return Ok(());
    }

    let callee = match func_ty.kind() {
        ty::FnDef(id, substs) => Some(CalleeRegions::new(
            tcx,
            facts,
            *id,
            substs,
            &input_regions,
            &output_regions,
        )?),
        ty::FnPtr(..) => None,
        _ => return Err("unsupported callable type for call signature"),
    };
    let destinations: Vec<_> = input_regions
        .iter()
        .enumerate()
        .map(|(i, regions)| (Some(i), regions))
        .chain(std::iter::once((None, &output_regions)))
        .collect();
    for (from_arg, regions) in input_regions.iter().enumerate() {
        for (from_slot, &from) in regions.iter().enumerate() {
            for (to_arg, regions) in &destinations {
                for (to_slot, &to) in regions.iter().enumerate() {
                    let proven = if let Some(callee) = &callee {
                        callee.outlives(tcx, from, to)
                    } else {
                        let (ty::ReVar(from), ty::ReVar(to)) = (from.kind(), to.kind()) else {
                            unreachable!("call slots validated above");
                        };
                        facts.region_inference_context.eval_outlives(from, to)
                    };
                    if proven {
                        record.outlives.push(BorrowckCallOutlives {
                            from_arg,
                            from_slot,
                            to_arg: *to_arg,
                            to_slot,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

fn invariant<'tcx>(tcx: ty::TyCtxt<'tcx>, ty: ty::Ty<'tcx>, region: ty::Region<'tcx>) -> bool {
    struct Invariance<'tcx> {
        tcx: ty::TyCtxt<'tcx>,
        region: ty::Region<'tcx>,
        found: bool,
    }
    impl<'tcx> TypeVisitor<ty::TyCtxt<'tcx>> for Invariance<'tcx> {
        fn visit_ty(&mut self, ty: ty::Ty<'tcx>) {
            if self.found {
                return;
            }
            match ty.kind() {
                ty::Adt(def, args) => {
                    let variances = self.tcx.variances_of(def.did());
                    self.found = args.regions().enumerate().any(|(index, region)| {
                        region == self.region && variances.get(index) == Some(&ty::Invariant)
                    });
                }
                ty::Ref(_, inner, mutability) | ty::RawPtr(inner, mutability) => {
                    self.found =
                        mutability.is_mut() && value_regions(*inner).contains(&self.region);
                }
                _ => ty.super_visit_with(self),
            }
        }
    }
    let mut visitor = Invariance {
        tcx,
        region,
        found: false,
    };
    ty.visit_with(&mut visitor);
    visitor.found
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SignatureRegion<'tcx> {
    Region(ty::Region<'tcx>),
    RegionsIn(ty::Ty<'tcx>),
}

struct CalleeRegions<'tcx> {
    env: OutlivesEnvironment<'tcx>,
    identity: ty::FnSig<'tcx>,
    call_to_normalized: HashMap<ty::Region<'tcx>, ty::Region<'tcx>>,
    normalized_to_identity: HashMap<ty::Region<'tcx>, SignatureRegion<'tcx>>,
    implied: HashMap<ty::Ty<'tcx>, Vec<ty::Region<'tcx>>>,
    parameter_output_regions: Vec<ty::Region<'tcx>>,
}

impl<'tcx> CalleeRegions<'tcx> {
    fn new(
        tcx: ty::TyCtxt<'tcx>,
        facts: &BodyWithBorrowckFacts<'tcx>,
        def: DefId,
        substs: ty::GenericArgsRef<'tcx>,
        inputs: &[Vec<ty::Region<'tcx>>],
        output: &[ty::Region<'tcx>],
    ) -> Result<Self, &'static str> {
        if tcx.is_closure_like(def) {
            return Err("direct closure-body signature is unsupported");
        }
        let caller = facts.body.source.def_id();
        let caller_env =
            ty::TypingEnv::post_analysis(tcx, caller).with_post_analysis_normalized(tcx);
        let (infcx, param_env) = tcx.infer_ctxt().build_with_typing_env(caller_env);
        for _ in facts
            .region_inference_context
            .constraint_sccs()
            .scc_indices()
            .iter()
        {
            infcx.next_region_var(RegionVariableOrigin::Misc(DUMMY_SP));
        }
        let unnormalized = tcx.liberate_late_bound_regions(
            def,
            tcx.fn_sig(def)
                .instantiate(tcx, substs)
                .skip_normalization(),
        );
        let mut fulfill = <dyn TraitEngine<ScrubbedTraitError> as TraitEngineExt<_>>::new(&infcx);
        let normalized = infcx
            .at(&ObligationCause::dummy(), param_env)
            .deeply_normalize(ty::Unnormalized::new(unnormalized), &mut *fulfill)
            .map_err(|_| "callee signature could not be normalized in caller environment")?;
        let identity = tcx.liberate_late_bound_regions(
            def,
            tcx.fn_sig(def).instantiate_identity().skip_normalization(),
        );
        let mut call_to_normalized = HashMap::new();
        for (call, sig) in inputs.iter().zip(normalized.inputs()) {
            call_to_normalized.extend(call.iter().copied().zip(value_regions(*sig)));
        }
        call_to_normalized.extend(
            output
                .iter()
                .copied()
                .zip(value_regions(normalized.output())),
        );
        let mut normalized_to_identity = HashMap::new();
        for (norm, id) in normalized
            .inputs_and_output
            .iter()
            .zip(identity.inputs_and_output.iter())
        {
            align_regions(norm, id, &mut normalized_to_identity);
        }
        // Signature substs are the fallback for normalized inference regions
        // without a structural identity mapping. First occurrence wins.
        let identity_ty = tcx.type_of(def).instantiate_identity().skip_normalization();
        let ty::FnDef(_, identity_substs) = identity_ty.kind() else {
            return Err("callee identity type is not a function definition");
        };
        for (index, arg) in substs.iter().enumerate() {
            if let Some(region) = arg.as_region() {
                normalized_to_identity
                    .entry(region)
                    .or_insert_with(|| SignatureRegion::Region(identity_substs.region_at(index)));
            }
        }

        let callee = ty::TypingEnv::post_analysis(tcx, def);
        let (_, param_env) = tcx.infer_ctxt().build_with_typing_env(callee);
        let env = OutlivesEnvironment::from_normalized_bounds(
            param_env,
            vec![],
            vec![],
            Default::default(),
        );
        let mut implied = HashMap::new();
        for &input in identity.inputs() {
            implied_bounds(input, &mut implied);
        }
        let mut parameter_output_regions = Vec::new();
        if matches!(identity.output().kind(), ty::Param(_)) {
            let trait_regions = trait_bound_regions(param_env);
            for input in identity
                .inputs()
                .iter()
                .copied()
                .chain(std::iter::once(identity.output()))
            {
                signature_regions(input, &trait_regions, &mut parameter_output_regions);
            }
        }
        Ok(Self {
            env,
            identity,
            call_to_normalized,
            normalized_to_identity,
            implied,
            parameter_output_regions,
        })
    }

    fn identity_region(&self, normalized: ty::Region<'tcx>) -> Option<SignatureRegion<'tcx>> {
        match normalized.kind() {
            ty::ReLateParam(_) | ty::ReEarlyParam(_) | ty::ReStatic => {
                Some(SignatureRegion::Region(normalized))
            }
            ty::ReVar(_) => self.normalized_to_identity.get(&normalized).copied(),
            _ => None,
        }
    }

    fn outlives(
        &self,
        tcx: ty::TyCtxt<'tcx>,
        from: ty::Region<'tcx>,
        to: ty::Region<'tcx>,
    ) -> bool {
        if from == to || from.is_static() {
            return true;
        }
        let (Some(&from), Some(&to)) = (
            self.call_to_normalized.get(&from),
            self.call_to_normalized.get(&to),
        ) else {
            return false;
        };
        if from == to {
            return true;
        }
        let (Some(from), Some(to)) = (self.identity_region(from), self.identity_region(to)) else {
            return false;
        };
        if self.generalized_outlives(tcx, from, to) {
            return true;
        }
        matches!(to, SignatureRegion::RegionsIn(param) if param == self.identity.output() && matches!(param.kind(), ty::Param(_)))
            && self.parameter_output_regions.iter().any(|&region| {
                self.generalized_outlives(tcx, from, SignatureRegion::Region(region))
            })
    }

    fn generalized_outlives(
        &self,
        tcx: ty::TyCtxt<'tcx>,
        from: SignatureRegion<'tcx>,
        to: SignatureRegion<'tcx>,
    ) -> bool {
        if from == to {
            return true;
        }
        let SignatureRegion::Region(to) = to else {
            return false;
        };
        let region_outlives = |from: ty::Region<'tcx>| {
            from == to
                || from.is_static()
                || (to.is_free()
                    && from.is_free()
                    && self.env.free_region_map().sub_free_regions(tcx, to, from))
        };
        match from {
            SignatureRegion::Region(region) => region_outlives(region),
            SignatureRegion::RegionsIn(ty) => {
                let explicit = self
                    .env
                    .param_env
                    .caller_bounds()
                    .iter()
                    .filter_map(|clause| clause.as_type_outlives_clause()?.no_bound_vars())
                    .filter_map(|bound| (bound.0 == ty).then_some(bound.1));
                explicit
                    .chain(self.implied.get(&ty).into_iter().flatten().copied())
                    .chain(value_regions(ty))
                    .any(region_outlives)
            }
        }
    }
}

fn opaque(ty: ty::Ty<'_>) -> bool {
    matches!(ty.kind(), ty::Param(_) | ty::Alias(..))
}

fn align_regions<'tcx>(
    normalized: ty::Ty<'tcx>,
    identity: ty::Ty<'tcx>,
    map: &mut HashMap<ty::Region<'tcx>, SignatureRegion<'tcx>>,
) {
    if opaque(identity) {
        map.extend(
            value_regions(normalized)
                .into_iter()
                .map(|r| (r, SignatureRegion::RegionsIn(identity))),
        );
        return;
    }
    match (normalized.kind(), identity.kind()) {
        (ty::Ref(n, a, _), ty::Ref(i, b, _)) => {
            map.insert(*n, SignatureRegion::Region(*i));
            align_regions(*a, *b, map);
        }
        (ty::Adt(n, args), ty::Adt(i, id_args)) if n.did() == i.did() => {
            for (a, b) in args.iter().zip(id_args.iter()) {
                if let (Some(a), Some(b)) = (a.as_region(), b.as_region()) {
                    map.insert(a, SignatureRegion::Region(b));
                } else if let (Some(a), Some(b)) = (a.as_type(), b.as_type()) {
                    align_regions(a, b, map);
                }
            }
        }
        (ty::Tuple(a), ty::Tuple(b)) => {
            for (a, b) in a.iter().zip(b.iter()) {
                align_regions(a, b, map);
            }
        }
        (ty::Slice(a), ty::Slice(b))
        | (ty::Array(a, _), ty::Array(b, _))
        | (ty::RawPtr(a, _), ty::RawPtr(b, _)) => align_regions(*a, *b, map),
        (ty::Dynamic(_, n, ..), ty::Dynamic(_, i, ..)) => {
            map.insert(*n, SignatureRegion::Region(*i));
        }
        _ => {}
    }
}

fn implied_bounds<'tcx>(
    ty: ty::Ty<'tcx>,
    implied: &mut HashMap<ty::Ty<'tcx>, Vec<ty::Region<'tcx>>>,
) {
    match ty.kind() {
        ty::Ref(region, inner, _) => {
            if opaque(*inner) {
                implied.entry(*inner).or_default().push(*region);
            }
            implied_bounds(*inner, implied);
        }
        ty::Adt(_, args) => {
            for inner in args.types() {
                implied_bounds(inner, implied);
            }
        }
        ty::Tuple(types) => {
            for inner in types.iter() {
                implied_bounds(inner, implied);
            }
        }
        _ => {}
    }
}

fn trait_bound_regions<'tcx>(
    param_env: ty::ParamEnv<'tcx>,
) -> HashMap<ty::Ty<'tcx>, Vec<ty::Region<'tcx>>> {
    struct AllRegions<'tcx>(Vec<ty::Region<'tcx>>);
    impl<'tcx> TypeVisitor<ty::TyCtxt<'tcx>> for AllRegions<'tcx> {
        fn visit_region(&mut self, r: ty::Region<'tcx>) {
            self.0.push(r);
        }
    }
    let mut regions = HashMap::<_, Vec<_>>::new();
    for clause in param_env.caller_bounds() {
        let Some(pred) = clause.as_trait_clause() else {
            continue;
        };
        let args = pred.skip_binder().trait_ref.args;
        let self_ty = args.type_at(0);
        if !opaque(self_ty) {
            continue;
        }
        let mut collector = AllRegions(vec![]);
        for arg in args.iter().skip(1) {
            arg.visit_with(&mut collector);
        }
        regions.entry(self_ty).or_default().extend(collector.0);
    }
    regions
}

fn signature_regions<'tcx>(
    ty: ty::Ty<'tcx>,
    bounds: &HashMap<ty::Ty<'tcx>, Vec<ty::Region<'tcx>>>,
    regions: &mut Vec<ty::Region<'tcx>>,
) {
    struct Visible<'a, 'tcx> {
        bounds: &'a HashMap<ty::Ty<'tcx>, Vec<ty::Region<'tcx>>>,
        regions: &'a mut Vec<ty::Region<'tcx>>,
        seen: HashSet<ty::Region<'tcx>>,
    }
    impl<'tcx> TypeVisitor<ty::TyCtxt<'tcx>> for Visible<'_, 'tcx> {
        fn visit_ty(&mut self, ty: ty::Ty<'tcx>) {
            if opaque(ty) {
                if let Some(regions) = self.bounds.get(&ty) {
                    for &region in regions {
                        self.visit_region(region);
                    }
                }
                return;
            }
            match ty.kind() {
                ty::Dynamic(_, region, ..) => self.visit_region(*region),
                ty::FnPtr(..) => {}
                ty::Closure(_, args) => {
                    for ty in args.as_closure().upvar_tys() {
                        self.visit_ty(ty);
                    }
                }
                _ => ty.super_visit_with(self),
            }
        }
        fn visit_region(&mut self, region: ty::Region<'tcx>) {
            if self.seen.insert(region) {
                self.regions.push(region);
            }
        }
    }
    let seen = regions.iter().copied().collect();
    ty.visit_with(&mut Visible {
        bounds,
        regions,
        seen,
    });
}
