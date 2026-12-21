//! The pinned MIR-PCG read expansion reuses the location immediately after the
//! first in-scope loan conflicting with the base, including for a default &mut loan.
use super::*;
use crate::{EvalStmtPhase, ProjectionLabel, Snapshot};

#[derive(PartialEq, Eq, Default)]
pub(crate) struct ReadExpansionLabels {
    conflicts: BTreeMap<Place, Vec<usize>>,
    after_reserve: Vec<Option<ProjectionLabel>>,
    retained: BTreeMap<Location, Vec<usize>>,
    erased: BTreeMap<(usize, usize), Vec<usize>>,
}

// Box dereferences and reference dereferences use different ULLBC place
// constructors. Both are Deref in the compiler's projection sequence.
fn path(layout: &LocalInfo, mut place: Place) -> Vec<(Place, LayoutProjection)> {
    let mut result = Vec::new();
    loop {
        let (parent, elem) = if let Some(field) = layout.field(place) {
            (field.parent, field.projection)
        } else if let Some(base) = place.deref_parent() {
            (base, LayoutProjection::BoxDeref(()))
        } else {
            break;
        };
        result.push((parent, elem));
        place = parent;
    }
    result.reverse();
    result
}

// rustc places_conflict with PlaceConflictBias::Overlap and deep access. An
// unknown index may coincide, so its remaining projections must still match.
fn indices_overlap(left: LayoutProjection, right: LayoutProjection) -> bool {
    use LayoutProjection::*;
    match (left, right) {
        (DynamicIndex(_), _) | (_, DynamicIndex(_)) => true,
        (
            ConstantIndex {
                offset: x,
                min_length: n,
                from_end: a,
            },
            ConstantIndex {
                offset: y,
                min_length: m,
                from_end: b,
            },
        ) => {
            if a == b {
                x == y
            } else {
                let (front, back) = if a { (y, x) } else { (x, y) };
                front >= n.max(m).saturating_sub(back)
            }
        }
        (
            Subslice {
                from: a,
                to: b,
                from_end: false,
            },
            Subslice {
                from: c,
                to: d,
                from_end: false,
            },
        ) => a < d && c < b,
        (Subslice { .. }, Subslice { .. }) => true,
        (
            ConstantIndex {
                offset,
                from_end: last,
                ..
            },
            Subslice { from, to, from_end },
        )
        | (
            Subslice { from, to, from_end },
            ConstantIndex {
                offset,
                from_end: last,
                ..
            },
        ) => {
            match (last, from_end) {
                (false, false) => (from..to).contains(&offset),
                (false, true) => offset >= from,
                (true, true) => offset > to,
                (true, false) => false, // rustc does not emit this pair for one base type.
            }
        }
        _ => false,
    }
}

fn conflicts(program: &Program, base: Place, loan: Place) -> bool {
    if base.local() != loan.local() {
        return false;
    }
    let layout = &program.locals[base.local().index()];
    let query = path(layout, base);
    let borrowed = path(layout, loan);
    for ((parent, a), (other_parent, b)) in query.into_iter().zip(borrowed) {
        if a == b {
            continue;
        }
        if matches!(
            (a, b),
            (LayoutProjection::Field(_), LayoutProjection::Field(_))
        ) && (program.union_places.contains(&parent)
            || program.union_places.contains(&other_parent))
        {
            return true;
        }
        if !(a.is_index() && b.is_index() && indices_overlap(a, b)) {
            return false;
        }
    }
    true
}

impl ReadExpansionLabels {
    pub fn new(program: &Program, ctx: &BorrowContext<'_>, facts: &BodyBorrowckInfo) -> Self {
        let mut lookup = Self::default();
        if ctx.borrowed_places.is_empty() {
            return lookup;
        }
        let mut originals = BTreeMap::<_, Vec<Location>>::new();
        for (&loc, point) in &ctx.points {
            if let Some(origin) = point.mir_origin {
                originals.entry(origin).or_default().push(loc);
            }
            if !point.before.is_empty() {
                lookup.retained.insert(loc, point.before.clone());
            }
            for read in &point.erased_local_reads {
                if !read.before.is_empty() {
                    lookup.erased.insert(read.mir_origin, read.before.clone());
                }
            }
        }
        for edge in &facts.edge_checkpoints {
            for point in &edge.points {
                if !point.before.is_empty() {
                    lookup.erased.insert(point.mir_origin, point.before.clone());
                }
            }
        }
        lookup.after_reserve.resize(ctx.borrowed_places.len(), None);
        for (&reserve, loan) in &ctx.loans {
            if let Some((block, index)) = ctx.point(reserve).mir_origin {
                // Reservations validated by BorrowContext are Ref assignments.
                // The next MIR position can also be a terminator or an erased statement.
                let successor = (block, index + 1);
                let phase = EvalStmtPhase::PreOperands;
                lookup.after_reserve[loan.id] =
                    Some(match originals.get(&successor).map(Vec::as_slice) {
                        Some(&[location]) => ProjectionLabel::Before(Snapshot { location, phase }),
                        _ => ProjectionLabel::BeforeErasedMirPoint {
                            erased_mir_origin: successor,
                            phase,
                        },
                    });
            }
        }
        let bases: BTreeSet<_> = program
            .locals
            .iter()
            .flat_map(|local| local.fields.iter().map(|f| f.parent))
            .collect();
        for base in bases {
            let ids: Vec<_> = ctx
                .borrowed_places
                .iter()
                .enumerate()
                .filter_map(|(id, &place)| conflicts(program, base, place).then_some(id))
                .collect();
            if !ids.is_empty() {
                lookup.conflicts.insert(base, ids);
            }
        }
        lookup
    }

    pub fn at(&self, place: Place, at: ProjectionLabel) -> Option<ProjectionLabel> {
        let scope = match at {
            ProjectionLabel::Before(snapshot) => self.retained.get(&snapshot.location)?,
            ProjectionLabel::BeforeErasedMirPoint {
                erased_mir_origin, ..
            } => self.erased.get(&erased_mir_origin)?,
            _ => return None,
        };
        let id = self
            .conflicts
            .get(&place)?
            .iter()
            .find(|id| scope.contains(id))?;
        self.after_reserve[*id]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_projection_conflicts_use_offset_direction_and_minimum_length() {
        use LayoutProjection::{ConstantIndex, DynamicIndex, Subslice};
        let front = |offset| ConstantIndex {
            offset,
            min_length: 5,
            from_end: false,
        };
        let back = |offset| ConstantIndex {
            offset,
            min_length: 4,
            from_end: true,
        };
        let interval = Subslice {
            from: 1,
            to: 3,
            from_end: false,
        };
        let trimmed = Subslice {
            from: 1,
            to: 2,
            from_end: true,
        };
        for (left, right, expected) in [
            (front(2), back(2), false),
            (front(3), back(2), true),
            (front(2), interval, true),
            (front(3), interval, false),
            (back(2), trimmed, false),
            (back(3), trimmed, true),
            (
                interval,
                Subslice {
                    from: 3,
                    to: 4,
                    from_end: false,
                },
                false,
            ),
            (DynamicIndex(LocalId::from(1)), interval, true),
        ] {
            assert_eq!(indices_overlap(left, right), expected);
            assert_eq!(indices_overlap(right, left), expected);
        }
    }

    #[test]
    fn read_selects_first_conflicting_loan_in_scope_at_the_actual_program_point() {
        let mut labels = ReadExpansionLabels::default();
        let place = Place::Local(LocalId::from(1));
        let stamp = |i| {
            ProjectionLabel::Before(Snapshot {
                location: Location {
                    block: u::START_BLOCK_ID,
                    statement_index: i,
                },
                phase: EvalStmtPhase::PreOperands,
            })
        };
        let query = Location {
            block: u::START_BLOCK_ID,
            statement_index: 4,
        };
        labels.conflicts.insert(place, vec![0, 2]);
        labels.after_reserve = vec![Some(stamp(1)), Some(stamp(2)), Some(stamp(3))];
        labels.retained.insert(query, vec![2, 1, 0]);
        labels.erased.insert((0, 7), vec![1, 2]);
        labels.erased.insert((0, 8), vec![1]);
        assert_eq!(labels.at(place, stamp(4)), Some(stamp(1)));
        let erased = |i| ProjectionLabel::BeforeErasedMirPoint {
            erased_mir_origin: (0, i),
            phase: EvalStmtPhase::PreOperands,
        };
        assert_eq!(labels.at(place, erased(7)), Some(stamp(3)));
        assert_eq!(labels.at(place, erased(8)), None);
    }
}
