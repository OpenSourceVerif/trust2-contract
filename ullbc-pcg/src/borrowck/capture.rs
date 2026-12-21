use super::*;

/// The guide of a closure-field expansion uses the type from that MIR operand.
/// Other children still use the capture declarations. Index only retained places.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct CaptureUses {
    origins: BTreeMap<Location, (usize, usize)>,
    uses: BTreeMap<((usize, usize), Place), Option<Vec<usize>>>,
    compiler_regions: BTreeMap<(LocalId, RegionId), usize>,
    known_regions: BTreeSet<usize>,
}

impl CaptureUses {
    pub fn new(facts: &BodyBorrowckInfo, program: &Program, borrowck: &BorrowContext<'_>) -> Result<Self, AnalysisError> {
        let mut index = Self::default();
        if facts.mir_capture_uses.is_empty() {
            return Ok(index);
        }
        let locals: BTreeMap<_, _> = facts.mir_locals.iter().enumerate()
            .filter_map(|(i, raw)| Some(((*raw)?, LocalId::from(i)))).collect();
        for use_site in &facts.mir_capture_uses {
            if !matches!(use_site.path.last(), Some(MirPlaceStep::Field(_)))
                || use_site.operand_regions.iter().collect::<BTreeSet<_>>().len() != use_site.operand_regions.len()
            {
                return Err(invalid("invalid MIR closure-field operand"));
            }
            let Some(&id) = locals.get(&use_site.mir_local) else { continue };
            let layout = &program.locals[id.index()];
            let place = use_site.path.iter().try_fold(Place::Local(id), |base, &step| {
                let projection = match step {
                    MirPlaceStep::Deref => return Some(layout.children(base)
                        .find(|&p| layout.field(p).unwrap().projection == LayoutProjection::BoxDeref(()))
                        .unwrap_or_else(|| base.deref_child())),
                    MirPlaceStep::Field(field) => LayoutProjection::Field(field.into()),
                    MirPlaceStep::Downcast(variant) => LayoutProjection::Downcast(variant.into()),
                    MirPlaceStep::Index(local) => LayoutProjection::DynamicIndex(*locals.get(&local)?),
                    MirPlaceStep::ConstantIndex { offset, min_length, from_end } =>
                        LayoutProjection::ConstantIndex { offset, min_length, from_end },
                    MirPlaceStep::Subslice { from, to, from_end } => LayoutProjection::Subslice { from, to, from_end },
                };
                layout.children(base).find(|&p| layout.field(p).unwrap().projection == projection)
            });
            let Some(place) = place else { continue };
            index.uses.entry((use_site.mir_origin, place)).and_modify(|existing| {
                if existing.as_ref() != Some(&use_site.operand_regions) { *existing = None; }
            }).or_insert_with(|| Some(use_site.operand_regions.clone()));
        }
        index.origins = facts.points.iter().filter_map(|p| Some((p.location.into(), p.mir_origin?))).collect();
        index.compiler_regions.clone_from(&borrowck.projections);
        index.known_regions.extend(borrowck.outlives.iter()
            .filter_map(|&(longer, shorter)| (longer == shorter).then_some(longer)));
        Ok(index)
    }

    pub fn operand_regions(&self, guide: Place, at: ProjectionLabel) -> Result<Option<&[usize]>, AnalysisError> {
        let origin = match at {
            ProjectionLabel::Before(point) => self.origins.get(&point.location).copied(),
            ProjectionLabel::BeforeErasedMirPoint { erased_mir_origin, .. } => Some(erased_mir_origin),
            _ => None,
        };
        match origin.and_then(|o| self.uses.get(&(o, guide))) {
            Some(Some(regions)) => Ok(Some(regions)),
            Some(None) => Err(input::unsupported("one instruction uses the same closure field with different operand types")),
            None => Ok(None),
        }
    }

    pub fn region(&self, projection: LifetimeProjection) -> Option<usize> {
        projection.operand_region.or_else(|| {
            self.compiler_regions.get(&(projection.reference, projection.region)).copied()
        })
    }

    pub fn with_operand_region(
        &self, projection: LifetimeProjection, field: &FieldInfo, at: ProjectionLabel,
    ) -> Result<LifetimeProjection, AnalysisError> {
        let index = match projection.base {
            ProjectionBase::Field(index) | ProjectionBase::DerefField { projection: index, .. } => index,
            _ => return Ok(projection),
        };
        let capture = Place::Field { local: projection.reference, projection: index };
        let Some(regions) = self.operand_regions(capture, at)? else { return Ok(projection); };
        let mut slots = field.region.into_iter().chain(field.type_regions.iter().copied());
        if slots.clone().count() != regions.len() {
            return Err(input::unsupported("closure capture use changes the number of lifetime projections"));
        }
        let Some(slot) = slots.position(|region| region == projection.region) else {
            return Err(invalid("unknown lifetime slot of closure capture"));
        };
        let region = regions[slot];
        if !self.known_regions.contains(&region) {
            return Ok(projection);
        }
        let declared = self.compiler_regions.get(&(projection.reference, projection.region)).copied();
        Ok(LifetimeProjection { operand_region: (declared != Some(region)).then_some(region), ..projection })
    }
}
