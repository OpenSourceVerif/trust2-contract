//! Instantiate call dependencies on the ULLBC places and storage generations at this call.
use super::*;
use crate::borrowck::BorrowContext;
use crate::input::CallShape;

impl State<'_> {
    fn call_operands(
        &self,
        arguments: &[Operand],
    ) -> Result<Vec<Vec<LifetimeProjection>>, AnalysisError> {
        arguments
            .iter()
            .map(|op| match op {
                Operand::Constant | Operand::StringLiteral(_) => Ok(Vec::new()),
                Operand::Move(place) | Operand::Copy(place) => self
                    .place_projections(*place)
                    .iter()
                    .map(|p| {
                        self.operand_projections
                            .get(&(*place, p.region))
                            .copied()
                            .ok_or_else(|| invalid("call operand lost its pre-move projection"))
                    })
                    .collect(),
            })
            .collect()
    }

    /// Redirect existing outgoing FUTURE flows without broadening their branch conditions.
    pub(super) fn redirect_future_edges(
        &mut self,
        old_source: LifetimeProjection,
        new_source: LifetimeProjection,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let mut redirects = Vec::new();
        for edge in &self.graph.edges {
            if let Edge::BorrowFlow {
                from,
                to,
                operand: operand @ OperandKind::Future(_),
            } = edge
                && *from == old_source
                && *to != new_source
            {
                redirects.push((
                    edge.clone(),
                    Edge::BorrowFlow {
                        from: new_source,
                        to: *to,
                        operand: *operand,
                    },
                    self.graph.condition(edge).cloned().unwrap_or_default(),
                ));
            }
        }
        for (previous, next, condition) in redirects {
            self.emit(Action::RemoveEdge { edge: previous }, actions)?;
            let saved = std::mem::replace(&mut self.validity, condition);
            let result = self.emit(Action::add_edge(next), actions);
            self.validity = saved;
            result?;
        }
        Ok(())
    }

    pub(super) fn prepare_call_projections(
        &mut self,
        arguments: &[Operand],
        snapshot: Snapshot,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let inputs = self.call_operands(arguments)?;
        let post = ProjectionLabel::After {
            after_block: snapshot.location.block,
        };
        for p in inputs.iter().flatten() {
            let new_source = LifetimeProjection {
                label: Some(post),
                ..*p
            };
            self.redirect_future_edges(*p, new_source, actions)?;
        }
        for from in inputs.into_iter().flatten() {
            self.emit(
                Action::label_projection(
                    from,
                    LifetimeProjection {
                        label: Some(snapshot.into()),
                        ..from
                    },
                ),
                actions,
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_call_shape(
        &mut self,
        callee: CallTarget,
        shape: &CallShape,
        arguments: &[Operand],
        target: LocalId,
        location: Location,
        borrowck: &BorrowContext<'_>,
        queries: &mut Vec<BorrowckQuery>,
        actions: &mut Vec<AppliedAction>,
    ) -> Result<(), AnalysisError> {
        let locals = self.call_operands(arguments)?;
        let inputs: Vec<Vec<_>> = locals.iter().zip(arguments).enumerate().map(|(arg, (local, op))| {
            let Operand::StringLiteral(literal) = op else {
                return Ok(local.iter().copied().map(CallInput::Place).collect());
            };
            let CallShape::Compiler(sig) = shape else {
                return Err(input::unsupported("string call operand requires MIR signature slots"));
            };
            let [slot] = sig.inputs[arg].as_slice() else {
                return Err(invalid("string call operand must have one MIR inference region"));
            };
            if slot.invariant {
                return Err(invalid("shared string call operand has an invariant region"));
            }
            Ok(vec![CallInput::String(StringProjection {
                literal: literal.index,
                bytes: literal.bytes,
                compiler_region: slot.region,
                label: Some(Snapshot { location, phase: EvalStmtPhase::PostMain }.into()),
            })])
        }).collect::<Result<_, AnalysisError>>()?;
        let outputs = self.local_projections(target);
        let mut slots = Vec::new();
        match shape {
            CallShape::Compiler(sig) => {
                for (observed, expected) in inputs.iter().zip(&sig.inputs) {
                    if !observed
                        .iter()
                        .map(|p| match *p {
                            CallInput::Place(p) => borrowck.compiler_region(p),
                            CallInput::String(p) => Some(p.compiler_region),
                        })
                        .eq(expected.iter().map(|s| Some(s.region)))
                    {
                        return Err(input::unsupported(
                            "ULLBC call operand projections differ from MIR call signature slots",
                        ));
                    }
                }
                if !outputs.iter().map(|p| borrowck.compiler_region(*p)).eq(sig
                    .output
                    .iter()
                    .copied()
                    .map(Some))
                {
                    return Err(input::unsupported(
                        "ULLBC call result projections differ from MIR call signature slots",
                    ));
                }
                let mut unique = BTreeSet::new();
                for edge in &sig.outlives {
                    let source = sig
                        .inputs
                        .get(edge.from_arg)
                        .and_then(|arg| arg.get(edge.from_slot));
                    let key = (edge.from_arg, edge.from_slot, edge.to_arg, edge.to_slot);
                    if source.is_none() || !unique.insert(key) {
                        return Err(invalid("invalid or duplicate input slot in call signature"));
                    }
                    if let Some(i) = edge.to_arg {
                        let slot = sig
                            .inputs
                            .get(i)
                            .and_then(|arg| arg.get(edge.to_slot))
                            .ok_or_else(|| invalid("unknown call argument output slot"))?;
                        if !slot.invariant {
                            continue;
                        }
                    } else if edge.to_slot >= outputs.len() {
                        return Err(invalid("unknown call result slot"));
                    }
                    slots.push(key);
                }
            }
            CallShape::Legacy(sources) => {
                if outputs.len() != sources.len() {
                    return Err(invalid(
                        "call result projection count differs from its signature",
                    ));
                }
                for (slot, locals) in sources.iter().enumerate() {
                    for (arg, group) in inputs.iter().enumerate() {
                        for (index, from) in group.iter().enumerate() {
                            if matches!(from, CallInput::Place(p) if locals.contains(&p.reference)) {
                                slots.push((arg, index, None, slot));
                            }
                        }
                    }
                }
            }
        }
        let mut reached = BTreeSet::new();
        let mut pairs = Vec::with_capacity(slots.len());
        for &(arg, input_slot, output_arg, output_slot) in &slots {
            let from = inputs[arg][input_slot];
            let to = if let Some(which) = output_arg {
                let CallInput::Place(destination) = inputs[which][output_slot] else {
                    return Err(invalid("string literal is a call output"));
                };
                LifetimeProjection {
                    label: Some(ProjectionLabel::After {
                        after_block: location.block,
                    }),
                    ..destination
                }
            } else {
                reached.insert(output_slot);
                outputs[output_slot]
            };
            let result = match from {
                CallInput::Place(from) => {
                    let result = borrowck.projection_outlives(from, to);
                    let ordinary = from.base == ProjectionBase::Local
                        && to.base == ProjectionBase::Local && output_arg.is_none()
                        && self.locals[from.reference.index()].type_regions.is_empty()
                        && self.locals[to.reference.index()].type_regions.is_empty();
                    if ordinary {
                        queries.push(BorrowckQuery::Outlives { from: from.reference, to: to.reference, result });
                    } else {
                        queries.push(BorrowckQuery::ProjectionOutlives { from, to, result });
                    }
                    result
                }
                CallInput::String(from) => {
                    let result = borrowck.compiler_outlives(from.compiler_region, to);
                    queries.push(BorrowckQuery::StringOutlives { from, to, result });
                    result
                }
            };
            // Older files lack a per-call signature observation. Their structural
            // reconstruction is admitted only with a confirming caller relation.
            if !result && matches!(shape, CallShape::Legacy(_)) {
                return Err(invalid("rustc outlives does not justify reference flow"));
            }
            pairs.push((from, to));
        }
        for (index, out) in outputs.iter().enumerate() {
            if !reached.contains(&index) {
                self.independent_referents
                    .insert((target, out.region, None));
            }
        }
        let place_pairs: Option<Vec<_>> = pairs.iter().map(|(from, to)| match from {
            CallInput::Place(from) => Some((*from, *to)),
            CallInput::String(_) => None,
        }).collect();
        let groups = match place_pairs.as_ref().map_or(Err(CallOrderFallback::ConstantOperand), |place_pairs|
            call_order::mapped_shape_groups(place_pairs, &slots, arguments, location, borrowck, self.settings.coupling)
        ) {
            Ok(groups) => groups.into_iter().map(|(from, to)|
                (from.into_iter().map(CallInput::Place).collect(), to)
            ).collect(),
            Err(CallOrderFallback::UnmappedProjection) => {
                return Err(input::unsupported("call edge order for projected operand"));
            }
            Err(reason) => {
                queries.push(BorrowckQuery::CallOrderFallback { reason });
                let mut groups = Vec::new();
                for (from, to) in pairs {
                    add_call_pair(&mut groups, from, to, self.settings.coupling);
                }
                groups
            }
        };
        for (from, to) in groups {
            self.emit(
                Action::add_edge(Edge::CallAbstraction {
                    location,
                    callee,
                    from,
                    to,
                }),
                actions,
            )?;
        }
        Ok(())
    }
}
