//! 把语句翻译成可执行代码（`Expr`）。
//!
//! 与 `stmt_term` 不同，这里翻译的是函数体本身：局部变量用 `ref` 模拟，
//! 循环用 `while true` 加异常（`break`/`continue`）表示，`return` 用异常实现。

use super::Ctx;

use itertools::Itertools;

use crate::llbc_to_whyml::{
    error::{Error, Result},
    ident::{EQUAL, RETURN_LABEL, break_exn_ident, continue_exn_ident, local_temp_ident},
    prelude::{ABSURD_EXPR, TRUE_EXPR, UNIT_EXPR, UNIT_TYPE},
};

use charon_lib::{
    ast::{
        AbortKind, Assert, BuiltinAssertKind, Call, ContractAssertKind, CopyNonOverlapping,
        FnOperand, LocalId, Operand, Place, Rvalue, Span, SpecClosureId, VariantId,
    },
    llbc_ast::{Block, Statement, StatementKind, Switch},
};

use why3_ptree::{
    expr::{AssertionKind, RsKind},
    ity::Mask,
    loc::Position,
    ptree::{Expr, ExprDesc, Ident, Qualid, TermDesc},
    ptree_helpers,
};

impl<'a> Ctx<'a> {
    /// 把一个基本块翻译成表达式，其值是该块的返回值。
    /// 语句是逆序处理的：后一条语句产生的表达式作为前一条语句的「后续表达式」。
    pub(super) fn translate_block_to_expr(&mut self, block: &Block) -> Result<Expr> {
        self.translate_statements_to_expr(&block.statements)
    }

    fn translate_statements_to_expr(&mut self, statements: &[Statement]) -> Result<Expr> {
        let mut expr = UNIT_EXPR.clone();
        for stmt in statements.iter().rev() {
            expr = self.translate_statement_to_expr(stmt, expr)?;
        }
        Ok(expr)
    }

    /// 把一条语句翻译成表达式。
    ///
    /// `trailing_expr` 是这条语句之后的所有语句翻译出的表达式：顺序执行
    /// 被翻译成 `Sequence`，赋值被翻译成 `Assign`，控制流结构（`if`/`match`/`loop`）
    /// 直接对应 WhyML 的相应构造。
    fn translate_statement_to_expr(
        &mut self,
        stmt: &Statement,
        trailing_expr: Expr,
    ) -> Result<Expr> {
        let stmt_span = stmt.span;
        let stmt_pos = self.span_pos(stmt_span);

        fn sequence_expr(pos: Position, trailing_expr: Expr, expr: Expr) -> Expr {
            ptree_helpers::expr(
                pos,
                ExprDesc::Sequence(Box::new(expr), Box::new(trailing_expr)),
            )
        }

        fn translate_assign(
            self_: &mut Ctx,
            pos: Position,
            trailing_expr: Expr,
            dst: &Place,
            expr: Expr,
        ) -> Expr {
            let expr = ptree_helpers::expr(
                pos,
                ExprDesc::Assign(Box::new([(self_.translate_place_to_expr(dst), None, expr)])),
            );
            sequence_expr(pos, trailing_expr, expr)
        }

        fn translate_assign_rvalue(
            self_: &mut Ctx,
            pos: Position,
            trailing_expr: Expr,
            place: &Place,
            rvalue: &Rvalue,
        ) -> Result<Expr> {
            let rvalue = self_.translate_rvalue_to_expr(rvalue)?;
            Ok(translate_assign(self_, pos, trailing_expr, place, rvalue))
        }

        fn translate_copy_nonoverlapping(
            CopyNonOverlapping {
                src: _,
                dst: _,
                count: _,
            }: &CopyNonOverlapping,
        ) -> Expr {
            todo!()
        }

        fn translate_abort(self_: &Ctx, span: Span, _: &AbortKind, expl: &str) -> Expr {
            self_.wrap_expr_provenance(ABSURD_EXPR.clone(), span, Some(expl))
        }

        fn assert_check_expl(check_kind: Option<&BuiltinAssertKind>) -> &'static str {
            match check_kind {
                Some(BuiltinAssertKind::BoundsCheck { .. }) => "bounds check",
                Some(BuiltinAssertKind::Overflow(..) | BuiltinAssertKind::OverflowNeg(..)) => {
                    "arithmetic overflow"
                }
                Some(BuiltinAssertKind::DivisionByZero(..)) => "division by zero",
                Some(BuiltinAssertKind::RemainderByZero(..)) => "remainder by zero",
                Some(
                    BuiltinAssertKind::MisalignedPointerDereference { .. }
                    | BuiltinAssertKind::NullPointerDereference,
                ) => "pointer dereference check",
                _ => "runtime assertion",
            }
        }

        fn translate_assert(
            self_: &mut Ctx,
            span: Span,
            pos: Position,
            trailing_expr: Expr,
            assert: &Assert,
            on_failure: &AbortKind,
        ) -> Result<Expr> {
            let cond = self_.translate_operand_to_expr(&assert.cond)?;
            let expl = assert_check_expl(assert.check_kind.as_ref());
            let abort = translate_abort(self_, span, on_failure, expl);
            let expr = if assert.expected {
                ptree_helpers::expr(
                    pos,
                    ExprDesc::If(Box::new(cond), Box::new(UNIT_EXPR.clone()), Box::new(abort)),
                )
            } else {
                ptree_helpers::expr(
                    pos,
                    ExprDesc::If(Box::new(cond), Box::new(abort), Box::new(UNIT_EXPR.clone())),
                )
            };
            Ok(sequence_expr(pos, trailing_expr, expr))
        }

        fn translate_call(
            self_: &mut Ctx,
            span: Span,
            pos: Position,
            trailing_expr: Expr,
            Call {
                func,
                args,
                dest: dst,
            }: &Call,
        ) -> Result<Expr> {
            let func = match func {
                FnOperand::Regular(func_ref) => self_.translate_func_ref_to_expr(func_ref),
                FnOperand::Dynamic(operand) => self_.translate_operand_to_expr(operand)?,
            };
            let args: Vec<_> = args
                .iter()
                .map(|arg| self_.translate_operand_to_expr(arg))
                .try_collect()?;
            let expr = self_.translate_apply_expr(func, args);
            let expr = self_.wrap_expr_provenance(expr, span, None);
            Ok(translate_assign(self_, pos, trailing_expr, dst, expr))
        }

        let translate_return = || {
            ptree_helpers::expr(
                stmt_pos,
                ExprDesc::Raise(
                    RETURN_LABEL.clone(),
                    Some(Box::new(ptree_helpers::evar(
                        stmt_pos,
                        Qualid(Box::new([self.get_local(LocalId::ZERO).clone()])),
                    ))),
                ),
            )
        };
        let translate_break = |level| {
            ptree_helpers::expr(
                stmt_pos,
                ExprDesc::Raise(
                    Qualid(Box::new([break_exn_ident(self.loop_depth - level)])),
                    None,
                ),
            )
        };
        let translate_continue = |level| {
            ptree_helpers::expr(
                stmt_pos,
                ExprDesc::Raise(
                    Qualid(Box::new([continue_exn_ident(self.loop_depth - level)])),
                    None,
                ),
            )
        };

        fn translate_switch(
            self_: &mut Ctx,
            pos: Position,
            trailing_expr: Expr,
            switch: &Switch,
        ) -> Result<Expr> {
            fn translate_if(
                self_: &mut Ctx,
                pos: Position,
                cond: &Operand,
                block_t: &Block,
                block_f: &Block,
            ) -> Result<Expr> {
                Ok(ptree_helpers::expr(
                    pos,
                    ExprDesc::If(
                        Box::new(self_.translate_operand_to_expr(cond)?),
                        Box::new(self_.translate_block_to_expr(block_t)?),
                        Box::new(self_.translate_block_to_expr(block_f)?),
                    ),
                ))
            }

            fn translate_match(
                self_: &mut Ctx,
                scrutinee: &Place,
                arms: &[(Vec<VariantId>, Block)],
                otherwise: &Option<Block>,
            ) -> Result<Expr> {
                let scrutinee_ident = local_temp_ident(0);

                fn translate_discriminants_cond(
                    scrutinee: &Ident,
                    discriminants: &[VariantId],
                ) -> Expr {
                    let discriminant = discriminants.last().unwrap();
                    let expr = ptree_helpers::expr(
                        Position::default(),
                        ExprDesc::Infix(
                            Box::new(ptree_helpers::evar(
                                Position::default(),
                                Qualid(Box::new([scrutinee.clone()])),
                            )),
                            EQUAL.clone(),
                            Box::new(ptree_helpers::econst(
                                Position::default(),
                                discriminant.raw() as isize,
                            )),
                        ),
                    );
                    if discriminants.len() == 1 {
                        expr
                    } else {
                        ptree_helpers::expr(
                            Position::default(),
                            ExprDesc::Or(
                                Box::new(expr),
                                Box::new(translate_discriminants_cond(
                                    scrutinee,
                                    &discriminants[..discriminants.len() - 1],
                                )),
                            ),
                        )
                    }
                }

                let mut expr = match otherwise {
                    Some(block) => self_.translate_block_to_expr(block)?,
                    None => ABSURD_EXPR.clone(),
                };
                for (discriminants, block) in arms.iter().rev() {
                    expr = ptree_helpers::expr(
                        Position::default(),
                        ExprDesc::If(
                            Box::new(translate_discriminants_cond(
                                &scrutinee_ident,
                                discriminants,
                            )),
                            Box::new(self_.translate_block_to_expr(block)?),
                            Box::new(expr),
                        ),
                    );
                }
                Ok(ptree_helpers::expr(
                    Position::default(),
                    ExprDesc::Let(
                        scrutinee_ident,
                        false,
                        RsKind::None,
                        Box::new(self_.translate_place_to_expr(scrutinee)),
                        Box::new(expr),
                    ),
                ))
            }

            let expr = match switch {
                Switch::If(cond, block_t, block_f) => {
                    translate_if(self_, pos, cond, block_t, block_f)?
                }
                Switch::SwitchInt(..) => unreachable!(),
                Switch::Match(scrutinee, arms, otherwise) => {
                    translate_match(self_, scrutinee, arms, otherwise)?
                }
            };
            Ok(sequence_expr(pos, trailing_expr, expr))
        }

        fn translate_loop(
            self_: &mut Ctx,
            pos: Position,
            trailing_expr: Expr,
            block: &Block,
        ) -> Result<Expr> {
            fn surround_exn(exn_ident: Ident, expr: Expr) -> Expr {
                ptree_helpers::expr(
                    Position::default(),
                    ExprDesc::Exn(
                        exn_ident.clone(),
                        UNIT_TYPE.clone(),
                        Mask::Visible,
                        Box::new(ptree_helpers::expr(
                            Position::default(),
                            ExprDesc::Match(
                                Box::new(expr),
                                Box::new([]),
                                Box::new([(
                                    Qualid(Box::new([exn_ident])),
                                    None,
                                    UNIT_EXPR.clone(),
                                )]),
                            ),
                        )),
                    ),
                )
            }

            let expr = self_.enter_loop(|self_| {
                let statements = &block.statements;
                let head = statements.iter().position(|stmt| {
                    !matches!(
                        stmt.kind,
                        StatementKind::StorageLive(_)
                            | StatementKind::StorageDead(_)
                            | StatementKind::PlaceMention(_)
                            | StatementKind::Nop
                    )
                });
                let (invariants, body) = match head.and_then(|head| {
                    let StatementKind::ContractAssert {
                        kind: ContractAssertKind::LoopInvariant,
                        spec_closure_id,
                    } = statements[head].kind
                    else {
                        return None;
                    };
                    Some((spec_closure_id, &statements[head + 1..]))
                }) {
                    Some((id, body)) => {
                        let invariant = self_.translate_spec_closure(
                            &self_.crate_.spec_closures[id],
                            &self_.name_map.spec_closure_names[id],
                        )?;
                        (vec![invariant].into_boxed_slice(), body)
                    }
                    None => (Box::default(), statements.as_slice()),
                };
                Ok(surround_exn(
                    break_exn_ident(self_.loop_depth),
                    ptree_helpers::expr(
                        pos,
                        ExprDesc::While(
                            Box::new(TRUE_EXPR.clone()),
                            invariants,
                            Box::new([]),
                            Box::new(surround_exn(
                                continue_exn_ident(self_.loop_depth),
                                self_.translate_statements_to_expr(body)?,
                            )),
                        ),
                    ),
                ))
            })?;
            Ok(sequence_expr(pos, trailing_expr, expr))
        }

        fn translate_contract_assert(
            self_: &mut Ctx,
            span: Span,
            pos: Position,
            trailing_expr: Expr,
            kind: ContractAssertKind,
            spec_closure_id: SpecClosureId,
        ) -> Result<Expr> {
            let expl = match kind {
                ContractAssertKind::Assert => "contract_assert",
                ContractAssertKind::Assume => "contract_assume",
                ContractAssertKind::SplitCase => "split_case",
                ContractAssertKind::LoopInvariant => return Err(Error::LoopInvariantPosition),
            };
            let spec_closure = &self_.crate_.spec_closures[spec_closure_id];
            let effective_span = if span.data.beg.line > 0 {
                span
            } else {
                spec_closure.body.as_structured().unwrap().span
            };
            let term = self_.translate_spec_closure(
                spec_closure,
                &self_.name_map.spec_closure_names[spec_closure_id],
            )?;
            let predicate = self_.wrap_term_provenance(term, effective_span, Some(expl));
            let desc = match kind {
                ContractAssertKind::Assert => ExprDesc::Assert(AssertionKind::Assert, predicate),
                ContractAssertKind::Assume => ExprDesc::Assert(AssertionKind::Assume, predicate),
                ContractAssertKind::LoopInvariant => return Err(Error::LoopInvariantPosition),
                ContractAssertKind::SplitCase => {
                    let negation =
                        ptree_helpers::term(pos, TermDesc::Not(Box::new(predicate.clone())));
                    // Preserve each branch's guard as a hypothesis for Why3's VC splitter.
                    // Both assumptions are established by entering their respective branches.
                    ExprDesc::If(
                        Box::new(ptree_helpers::expr(pos, ExprDesc::Pure(predicate.clone()))),
                        Box::new(ptree_helpers::expr(
                            pos,
                            ExprDesc::Assert(AssertionKind::Assume, predicate),
                        )),
                        Box::new(ptree_helpers::expr(
                            pos,
                            ExprDesc::Assert(AssertionKind::Assume, negation),
                        )),
                    )
                }
            };
            let expr = ptree_helpers::expr(pos, desc);
            Ok(sequence_expr(pos, trailing_expr, expr))
        }

        match &stmt.kind {
            StatementKind::Assign(place, rvalue) => {
                translate_assign_rvalue(self, stmt_pos, trailing_expr, place, rvalue)
            }
            StatementKind::SetDiscriminant(..) => unreachable!(),
            StatementKind::CopyNonOverlapping(copy_nonoverlapping) => {
                Ok(translate_copy_nonoverlapping(copy_nonoverlapping))
            }
            StatementKind::StorageLive(..)
            | StatementKind::StorageDead(..)
            | StatementKind::PlaceMention(..) => Ok(trailing_expr),
            StatementKind::Drop { .. } => Ok(trailing_expr), // Hack
            StatementKind::Assert {
                assert,
                on_failure,
                on_unwind: _,
            } => translate_assert(self, stmt_span, stmt_pos, trailing_expr, assert, on_failure),
            StatementKind::InlineAsm { .. } => Err(Error::InlineAsm),
            StatementKind::Call { call, on_unwind: _ } => {
                translate_call(self, stmt_span, stmt_pos, trailing_expr, call)
            }
            StatementKind::Abort(abort_kind) => Ok(translate_abort(
                self,
                stmt_span,
                abort_kind,
                "unreachable abort",
            )),
            StatementKind::Return => Ok(translate_return()),
            StatementKind::UnwindResume => unreachable!(),
            StatementKind::Break(level) => Ok(translate_break(*level)),
            StatementKind::Continue(level) => Ok(translate_continue(*level)),
            StatementKind::Nop => unreachable!(),
            StatementKind::Switch(switch) => {
                translate_switch(self, stmt_pos, trailing_expr, switch)
            }
            StatementKind::Loop(block) => translate_loop(self, stmt_pos, trailing_expr, block),
            StatementKind::ContractAssert {
                kind,
                spec_closure_id,
            } => translate_contract_assert(
                self,
                stmt_span,
                stmt_pos,
                trailing_expr,
                *kind,
                *spec_closure_id,
            ),
            StatementKind::Quant {
                kind: _,
                spec_closure_id: _,
                dest: _,
            } => unreachable!(),
            StatementKind::Error(..) => unreachable!(),
        }
    }
}
