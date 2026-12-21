//! End-to-end tests of rustc capture and ULLBC point adaptation.
use charon_lib::{ast::*, ullbc_ast as u};
mod util;

const MATCH_LOCAL: &str = "pub enum One { A }
    pub fn inspect(x: &mut One) { let r = &*x; match r { One::A => () } }";

#[test]
fn omitted_place_mention_keeps_its_own_borrow_boundary() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        MATCH_LOCAL,
        &["--ullbc", "--export-borrowck", "--export-polonius", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none());
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC")
    };
    let ordinary = util::translate_rust_text(MATCH_LOCAL, &["--ullbc", "--mir", "promoted", "--sysroot", "default"])?;
    let Body::Unstructured(plain) = &ordinary.fun_decls[facts.function_id].body else {
        panic!("expected ordinary ULLBC")
    };
    let normalized = |body: &u::ExprBody| {
        let mut body = body.clone();
        body.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
        borrowck_body_fingerprint(&body)
    };
    assert_eq!(normalized(body), normalized(plain));
    let mentions: Vec<_> = facts.points.iter().flat_map(|p| {
        p.erased_local_reads.iter().filter(|r| r.is_place_mention).map(move |r| (p, r))
    }).collect();
    let [(anchor, mention)] = mentions.as_slice() else { panic!("expected one local mention") };
    let local = mention.local.unwrap();
    assert_eq!(body.locals.locals[local].name.as_deref(), Some("r"));
    assert_eq!(facts.mir_locals[local.index()], Some(mention.mir_local));
    assert!(mention.projections.is_empty() && !mention.before.is_empty());
    assert!(anchor.erased_reads_before.contains(&local));
    assert!(facts.points.iter().all(|p| p.mir_origin != Some(mention.mir_origin)));
    let polonius = facts.polonius.as_ref().unwrap();
    let at = polonius.locations.iter().find(|p| p.mir_origin == mention.mir_origin).unwrap();
    assert_eq!(mention.before, polonius.states[at.start].borrows_scope);
    assert_eq!(mention.before, polonius.states[at.mid].borrows_scope);
    Ok(())
}

#[test]
fn entry_setup_precedes_the_first_omitted_mir_operation() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn f(x: Result<Option<usize>, ()>) { if let Ok(s @ Some(_)) = x { let _r = &s; } }",
        &["--ullbc", "--export-borrowck", "--export-polonius", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none());
    let first = facts.points.iter().find(|p| p.erased_local_reads.iter().any(|r| {
        r.is_place_mention && r.mir_origin == (0, 0)
    })).expect("first MIR operation is an omitted PlaceMention");
    let at = facts.polonius.as_ref().unwrap().locations.iter().find(|p| p.mir_origin == (0, 0)).unwrap();
    assert_eq!(first.mir_origin, Some((0, 1)));
    let prefix = &facts.points[..first.location.statement_index];
    assert!(!prefix.is_empty());
    for p in prefix {
        assert!(p.synthetic && p.erased_local_reads.is_empty());
        let pos = p.polonius.unwrap();
        assert_eq!((pos.start, pos.mid), (at.start, at.start));
    }
    Ok(())
}

#[test]
fn owned_field_move_keeps_the_region_of_its_mir_operand() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub struct Cell<'a> { field: Box<&'a mut i32> }
         pub fn take(x: &mut i32) {
             let c = Cell { field: Box::new(&mut *x) };
             let b = c.field;
             drop(b);
         }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let function = krate.fun_decls.iter().find(|f| util::repr_name(&krate, &f.item_meta.name).ends_with("take")).unwrap();
    let facts = krate.borrowck.as_ref().unwrap().bodies.iter().find(|f| f.function_id == function.def_id).unwrap();
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let [field] = facts.mir_field_moves.as_slice() else { panic!("unexpected field moves: {:?}", facts.mir_field_moves) };
    assert_eq!(field.field_path, [0]);
    assert_eq!(field.operand_regions.len(), 1);
    assert!(facts.points.iter().any(|p| p.mir_origin == Some(field.mir_origin)));
    let local = facts.mir_locals.iter().position(|l| *l == Some(field.mir_local)).unwrap();
    let binding = facts.nested_type_regions.iter().find(|r| r.local.index() == local).unwrap();
    assert_ne!(field.operand_regions[0], binding.region);
    assert!(!field.nll_loans.is_empty());
    assert!(field.nll_loans.iter().all(|&id| facts.loans[id].id == id));
    Ok(())
}

#[test]
fn slice_bounds_check_keeps_original_pointer_metadata_operations() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn write(s: &mut [u8], i: usize) { s[i] = 7; }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let operations: Vec<_> = facts.points.iter().filter_map(|point| {
        let kind = point.pointer_metadata?;
        assert!(!point.synthetic && point.mir_origin.is_some());
        Some(kind)
    }).collect();
    assert_eq!(
        operations,
        [MirPointerMetadata::FakeRawPointer, MirPointerMetadata::MovePointer],
    );
    Ok(())
}

#[test]
fn subslice_metadata_expansion_preserves_the_loan_boundary() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r"
        pub fn tail<'a>(s: &'a mut [u8], token: &mut u32) -> (&'a mut [u8], u32) {
            let keep = &*token;
            let tail = match *s { [_, ref mut tail @ ..] => tail, _ => s };
            (tail, *keep)
        }
        ",
        &["--ullbc", "--export-borrowck", "--export-polonius", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    assert_eq!(facts.mir_locals.len(), body.locals.locals.len());
    assert_eq!(facts.body_fingerprint, borrowck_body_fingerprint(body));
    let (loan, point) = facts.loans.iter().find_map(|loan| {
        let point = facts.points.iter().find(|p| p.location == loan.reserve)?;
        let statement = &body.body[loan.reserve.block].statements[loan.reserve.statement_index];
        matches!(&statement.kind, u::StatementKind::Assign(_, Rvalue::Ref { place, .. })
            if matches!(&place.kind, PlaceKind::Projection(_, ProjectionElem::Subslice { .. })))
            .then_some((loan, point))
    }).expect("missing original subslice loan");
    assert!(!point.synthetic && point.mir_origin.is_some());
    assert!(!point.before.is_empty(), "earlier loan should be in scope");
    assert!(!point.before.contains(&loan.id));
    assert!(point.after.contains(&loan.id));
    let leading: Vec<_> = facts.points.iter().rev()
        .skip_while(|p| p.location != loan.reserve)
        .skip(1)
        .take_while(|p| p.location.block == loan.reserve.block && p.synthetic)
        .collect();
    assert!(leading.len() >= 2);
    assert!(leading.iter().any(|p| matches!(
        body.body[p.location.block].statements[p.location.statement_index].kind,
        u::StatementKind::Assign(_, Rvalue::Len(..))
    )));
    for generated in leading {
        assert!(generated.mir_origin.is_none() && generated.activates.is_empty());
        assert_eq!(generated.before, point.before);
        assert_eq!(generated.after, point.before);
        let inherited = generated.polonius.expect("synthetic Polonius state");
        assert_eq!(inherited.start, point.polonius.expect("original Polonius state").start);
        assert_eq!(inherited.mid, inherited.start);
    }
    Ok(())
}

#[test]
fn function_item_operand_preserves_the_cast_borrowck_point() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r"
        fn identity(x: &u8) -> &u8 { x }
        pub fn function() -> for<'a> fn(&'a u8) -> &'a u8 { identity }
        ",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = krate.borrowck.as_ref().unwrap().bodies.iter()
        .find(|facts| krate.fun_decls[facts.function_id].signature.output.kind().is_fn_ptr())
        .expect("borrowck facts for the reification");
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let casts: Vec<_> = facts.points.iter().filter(|point| {
        body.body[point.location.block].statements.get(point.location.statement_index)
            .is_some_and(|stmt| matches!(&stmt.kind,
                u::StatementKind::Assign(_, Rvalue::UnaryOp(UnOp::Cast(CastKind::FnPtr(..)), Operand::Const(c)))
                if c.kind.is_fn_def()))
    }).collect();
    let [cast] = casts.as_slice() else { panic!("expected one function item cast") };
    assert!(cast.mir_origin.is_some() && !cast.synthetic);
    assert_eq!(cast.before, cast.after);
    assert!(facts.loans.is_empty());
    Ok(())
}

#[test]
fn polonius_keeps_an_empty_natural_loop_header_as_a_program_point() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r"
        pub fn update(mut again: bool, value: &mut i32) {
            let receiver = &mut *value;
            while again {
                *receiver = 7;
                again = false;
            }
        }",
        &["--ullbc", "--export-borrowck", "--export-polonius", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let header = facts.points.iter().find(|point| {
        let id = point.location.block;
        let block = &body.body[id];
        point.mir_origin.is_some_and(|(_, index)| index == 0)
            && point.location.statement_index == 0
            && block.statements.is_empty()
            && matches!(block.terminator.kind, u::TerminatorKind::Goto { target } if target != id)
            && body.body.iter().filter(|pred| pred.targets_ignoring_unwind().contains(&id)).count() >= 2
            && point.polonius.is_some()
            && !point.before.is_empty()
    }).expect("the borrow-checking MIR loop header should remain addressable");
    assert!(!header.synthetic);
    assert_eq!(header.before, header.after);
    Ok(())
}

#[test]
fn empty_match_guard_block_is_recorded_on_the_contracted_edge() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r"
        pub enum Choice { A, B }
        pub fn guarded(choice: Choice, flag: bool) -> i32 {
            match choice {
                Choice::A if flag => 1,
                Choice::A => 2,
                Choice::B => 0,
            }
        }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let (edge, point) = facts.edge_checkpoints.iter().find_map(|edge| {
        let [point] = edge.points.as_slice() else { return None };
        (point.terminator && point.mir_origin.1 == 0).then_some((edge, point))
    }).expect("missing checkpoint for empty MIR block");
    assert!(matches!(body.body[edge.from].terminator.kind, u::TerminatorKind::Switch { .. }));
    assert!(body.body[edge.from].targets().contains(&edge.to));
    assert!(!facts.points.iter().any(|p| p.mir_origin == Some(point.mir_origin)));
    let live = facts.mir_nll_live_locals.iter().find(|(origin, _)| *origin == point.mir_origin)
        .expect("missing MIR liveness for the contracted edge");
    assert!(live.1.contains(&2), "guard condition should be live");
    let input = krate.borrowck.as_ref().unwrap();
    let encoded = postcard::to_allocvec(input)?;
    let decoded: BorrowckData = postcard::from_bytes(&encoded)?;
    assert_eq!(decoded.bodies[0].mir_nll_live_locals, facts.mir_nll_live_locals);
    assert_eq!(decoded.bodies[0].mir_allocated_local_order, facts.mir_allocated_local_order);
    Ok(())
}

#[test]
fn storage_order_keeps_erased_unit_locals_on_their_original_mir_points() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn check(a: &[i32]) { assert!(a[0] == 4); }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let unit_witnesses = facts.mir_allocated_local_order.iter().filter_map(|(origin, order)| {
        let removed = order.iter().any(|&(local, trivial)| local != 0 && trivial
            && !facts.mir_locals.contains(&Some(local)));
        removed.then_some(*origin)
    }).collect::<Vec<_>>();
    assert!(!unit_witnesses.is_empty());
    assert!(facts.points.iter().any(|p| p.mir_origin.is_some_and(|o| unit_witnesses.contains(&o))));
    Ok(())
}

#[test]
fn compiler_facts_follow_the_exported_cfg_and_survive_serialization() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn test() -> i32 { let mut x = loop { break 0; }; let r = &mut x; loop { *r = 1; break; } x }",
        &[
            "--ullbc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--sysroot",
            "default",
        ],
    )?;
    let bundle = krate.borrowck.as_ref().unwrap();
    assert_eq!(bundle.stage, "ullbc-final-borrowck-v2");
    let facts = &bundle.bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("ULLBC")
    };
    assert_eq!(body.body.len(), 1);
    assert!(matches!(
        body.body[0].statements[0].kind,
        u::StatementKind::StorageLive(LocalId::ZERO)
    ));
    assert_eq!(facts.body_fingerprint, borrowck_body_fingerprint(body));
    assert_eq!(
        facts.points.len(),
        body.body
            .iter()
            .map(|b| b.statements.len() + 1)
            .sum::<usize>()
    );
    assert_eq!(facts.mir_locals.len(), body.locals.locals.len());
    assert_eq!(facts.mir_locals[0], Some(0));
    assert!(
        facts
            .points
            .iter()
            .all(|p| p.synthetic == p.mir_origin.is_none())
    );
    let loan = &facts.loans[0];
    assert!(matches!(
        &body.body[loan.reserve.block].statements[loan.reserve.statement_index].kind,
        u::StatementKind::Assign(_, Rvalue::Ref { .. })
    ));
    assert!(facts.points.iter().any(
        |p| p.location.statement_index > loan.reserve.statement_index
            && p.before.contains(&loan.id)
    ));
    Ok(())
}

#[test]
fn projected_loan_reservations_identify_the_field_and_reborrow_source() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub struct Pair { x: i32, y: i32 } pub fn test(mut p: Pair) -> Pair { let r = &mut p.y; let s = &mut *r; *s = p.x; p }",
        &[
            "--ullbc",
            "--mir",
            "promoted",
            "--export-borrowck",
            "--sysroot",
            "default",
        ],
    )?;
    let facts = krate
        .borrowck
        .as_ref()
        .unwrap()
        .bodies
        .iter()
        .find(|b| b.loans.len() == 2)
        .unwrap();
    assert!(facts.unsupported.is_none());
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC")
    };
    for (i, loan) in facts.loans.iter().enumerate() {
        let u::StatementKind::Assign(dst, Rvalue::Ref { place, .. }) =
            &body.body[loan.reserve.block].statements[loan.reserve.statement_index].kind
        else {
            panic!("expected borrow assignment")
        };
        assert_eq!(dst.as_local(), Some(loan.assigned));
        let PlaceKind::Projection(base, elem) = &place.kind else {
            panic!("expected projection")
        };
        assert_eq!(base.as_local(), Some(loan.borrowed));
        if i == 0 {
            assert!(matches!(elem, ProjectionElem::Field(_, id) if id.index() == 1));
        } else {
            assert!(matches!(elem, ProjectionElem::Deref));
            assert_eq!(loan.borrowed, facts.loans[0].assigned);
        }
    }
    Ok(())
}

#[test]
fn dynamic_index_loan_keeps_its_original_reservation() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn test(a: &mut [i32], i: usize) { let r = &mut a[i]; *r = 1; }",
        &["--ullbc", "--export-borrowck", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let [loan] = facts.loans.as_slice() else { panic!("expected one indexed loan") };
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let reservation = &body.body[loan.reserve.block].statements[loan.reserve.statement_index];
    assert!(matches!(&reservation.kind, u::StatementKind::Assign(_, Rvalue::Ref { place, .. })
        if matches!(&place.kind, PlaceKind::Projection(_, ProjectionElem::Index { offset, from_end: false })
            if matches!(offset.as_ref(), Operand::Copy(index) if matches!(index.kind, PlaceKind::Local(_))))));
    Ok(())
}

#[test]
fn borrowck_export_preserves_normal_final_ullbc() -> anyhow::Result<()> {
    for code in [
        "pub fn test() -> i32 { let mut x = 0; let r = &mut x; *r = 1; x }",
        "pub fn test() { let mut x = 0; let r = &mut x; *r = 1; }",
        "pub fn test() -> i32 { let mut x = loop { break 0; }; let r = &mut x; loop { *r = 1; break; } x }",
        "pub fn test() -> i32 { let unused = (); let mut x = 0; let r = &mut x; *r = 1; x }",
    ] {
        let ordinary = util::translate_rust_text(
            code,
            &["--ullbc", "--mir", "promoted", "--sysroot", "default"],
        )?;
        let annotated = util::translate_rust_text(
            code,
            &[
                "--ullbc",
                "--export-borrowck",
                "--mir",
                "promoted",
                "--sysroot",
                "default",
            ],
        )?;
        let facts = &annotated.borrowck.as_ref().unwrap().bodies[0];
        assert!(
            facts.unsupported.is_none(),
            "{code}: {:?}",
            facts.unsupported
        );
        let Body::Unstructured(actual) = &annotated.fun_decls[facts.function_id].body else {
            panic!("ULLBC")
        };
        let Body::Unstructured(expected) = &ordinary.fun_decls[facts.function_id].body else {
            panic!("ULLBC")
        };
        if code.contains("let unused = ()") {
            let eliminated: Vec<_> = facts
                .points
                .iter()
                .flat_map(|p| &p.erased_local_reads)
                .filter(|read| read.local.is_none())
                .collect();
            assert_eq!(eliminated.len(), 1);
            assert!(!facts.mir_locals.contains(&Some(eliminated[0].mir_local)));
        }
        // Files are extracted in different temp directories; compare the complete
        // bodies after normalizing source spans only, including local/type/CFG data.
        assert_eq!(
            facts.points.len(),
            actual
                .body
                .iter()
                .map(|b| b.statements.len() + 1)
                .sum::<usize>()
        );
        for point in &facts.points {
            assert!(
                point.location.statement_index
                    <= actual.body[point.location.block].statements.len()
            );
            if point.synthetic {
                assert_eq!(point.before, point.after);
            }
        }
        for loan in &facts.loans {
            let u::StatementKind::Assign(dest, Rvalue::Ref { place, .. }) =
                &actual.body[loan.reserve.block].statements[loan.reserve.statement_index].kind
            else {
                panic!("loan must anchor its borrow")
            };
            assert_eq!(dest.as_local(), Some(loan.assigned));
            assert_eq!(place.as_local(), Some(loan.borrowed));
        }
        let mut actual = actual.clone();
        let mut expected = expected.clone();
        actual.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
        expected.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
        assert_eq!(
            borrowck_body_fingerprint(&actual),
            borrowck_body_fingerprint(&expected),
            "{code}"
        );
    }
    Ok(())
}

#[test]
fn requesting_borrowck_does_not_skip_llbc_reconstruction() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn test() -> i32 { 1 }",
        &["--export-borrowck", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(matches!(
        krate.fun_decls[facts.function_id].body,
        Body::Structured(_)
    ));
    assert!(facts.unsupported.as_ref().unwrap().contains("LLBC"));
    assert!(facts.points.is_empty());
    Ok(())
}

#[test]
fn unsupported_transform_still_emits_the_normal_final_body() -> anyhow::Result<()> {
    let code = "pub fn test(x: i32) -> i32 { x + 1 }";
    let ordinary = util::translate_rust_text(
        code,
        &[
            "--ullbc",
            "--reconstruct-fallible-operations",
            "--rustc-arg=-Coverflow-checks=yes",
            "--sysroot",
            "default",
        ],
    )?;
    let annotated = util::translate_rust_text(
        code,
        &[
            "--ullbc",
            "--export-borrowck",
            "--reconstruct-fallible-operations",
            "--rustc-arg=-Coverflow-checks=yes",
            "--sysroot",
            "default",
        ],
    )?;
    let facts = &annotated.borrowck.as_ref().unwrap().bodies[0];
    assert!(
        facts
            .unsupported
            .as_ref()
            .unwrap()
            .contains("unsupported adaptation")
    );
    let Body::Unstructured(actual) = &annotated.fun_decls[facts.function_id].body else {
        panic!("ULLBC")
    };
    let Body::Unstructured(expected) = &ordinary.fun_decls[facts.function_id].body else {
        panic!("ULLBC")
    };
    let mut actual = actual.clone();
    let mut expected = expected.clone();
    actual.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
    expected.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
    assert_eq!(
        borrowck_body_fingerprint(&actual),
        borrowck_body_fingerprint(&expected)
    );
    Ok(())
}

#[test]
fn captured_function_with_promoted_constant_and_aggregate_regions() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub struct Ref<'a>(pub &'a i32); pub fn wrap(x: &i32) -> Ref<'_> { Ref(x) } pub fn promoted() -> &'static i32 { &17 }",
        &[
            "--ullbc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--sysroot",
            "default",
        ],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies;
    use charon_lib::{formatter::IntoFormatter, pretty::FmtWithCtx};
    for name in ["wrap", "promoted"] {
        let function = krate
            .fun_decls
            .iter()
            .find(|f| {
                f.item_meta
                    .name
                    .to_string_with_ctx(&krate.into_fmt())
                    .rsplit("::")
                    .next()
                    == Some(name)
            })
            .unwrap();
        let fact = facts
            .iter()
            .find(|f| f.function_id == function.def_id)
            .unwrap();
        let Body::Unstructured(body) = &function.body else {
            panic!("expected ULLBC")
        };
        assert_eq!(fact.body_fingerprint, borrowck_body_fingerprint(body));
    }
    Ok(())
}

#[test]
fn implicit_unwind_exit_inherits_the_edge_scope_but_explicit_cleanup_uses_rustc()
-> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "struct Guard<'a>(&'a mut i32);
         impl Drop for Guard<'_> { fn drop(&mut self) { *self.0 = 0; } }
         pub fn held(x: &mut i32, a: String) {
             let guard = Guard(x); let s = String::new(); std::hint::black_box(&s);
             drop(s); drop(a); drop(guard);
         }
         pub fn explicit(x: &mut i32) { let r = &mut *x; let v = std::hint::black_box(7); *r = v; }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let mut inherited_nonempty = false;
    let mut observed_cleanup_kill = false;
    for facts in &krate.borrowck.as_ref().unwrap().bodies {
        let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
            continue;
        };
        assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
        let at = |block, statement_index| {
            facts
                .points
                .iter()
                .find(|p| {
                    p.location
                        == BorrowckLocation {
                            block,
                            statement_index,
                        }
                })
                .unwrap()
        };
        for (id, block) in body.body.iter_enumerated() {
            let (u::TerminatorKind::Call { on_unwind, .. }
            | u::TerminatorKind::Drop { on_unwind, .. }) = block.terminator.kind
            else {
                continue;
            };
            let source = at(id, block.statements.len());
            let exit = &body.body[on_unwind];
            if at(on_unwind, exit.statements.len()).mir_origin.is_some() {
                observed_cleanup_kill |=
                    !source.after.is_empty() && at(on_unwind, 0).before.is_empty();
                continue;
            }
            for index in 0..=exit.statements.len() {
                let point = at(on_unwind, index);
                assert!(
                    point.synthetic && point.mir_origin.is_none() && point.activates.is_empty()
                );
                assert_eq!(point.before, source.after);
                assert_eq!(point.after, source.after);
            }
            inherited_nonempty |= !source.after.is_empty();
        }
    }
    assert!(inherited_nonempty && observed_cleanup_kill);
    Ok(())
}

#[test]
fn diverging_call_gets_facts_for_its_synthetic_ullbc_return_target() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "extern \"Rust\" { fn halt() -> !; }
         pub fn diverge(x: &mut i32) { *x = 1; unsafe { halt() } }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let (facts, body) = krate.borrowck.as_ref().unwrap().bodies.iter().find_map(|facts| {
        let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
            return None;
        };
        (body.locals.arg_count == 1).then_some((facts, body))
    }).unwrap();
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let at = |block, statement_index| {
        facts.points.iter().find(|p| p.location == BorrowckLocation {
            block, statement_index,
        }).unwrap()
    };
    let (id, block, target) = body.body.iter_enumerated().find_map(|(id, block)| {
        let u::TerminatorKind::Call { target, .. } = block.terminator.kind else {
            return None;
        };
        matches!(body.body[target].terminator.kind,
            u::TerminatorKind::Abort(AbortKind::UndefinedBehavior)).then_some((id, block, target))
    }).expect("the diverging call has a synthetic normal target");
    let source = at(id, block.statements.len());
    assert!(source.mir_origin.is_some());
    let exit = &body.body[target];
    assert!(!exit.statements.is_empty(), "storage insertion exercises the missing boundary");
    for index in 0..=exit.statements.len() {
        let point = at(target, index);
        assert!(point.synthetic && point.mir_origin.is_none() && point.activates.is_empty());
        assert_eq!(point.before, source.after);
        assert_eq!(point.after, source.after);
    }
    Ok(())
}

#[test]
fn assertion_panic_keeps_its_operands_and_cleanup_drop() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r#"pub fn probe(input: &str) {
             let owned = String::from(input);
             assert_eq!(owned.as_str(), "expected");
         }"#,
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let function = krate.fun_decls.iter()
        .find(|f| util::repr_name(&krate, &f.item_meta.name).ends_with("::probe"))
        .expect("probe function");
    let facts = krate.borrowck.as_ref().unwrap().bodies.iter()
        .find(|facts| facts.function_id == function.def_id).expect("borrowck facts");
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &function.body else { panic!("expected ULLBC") };
    let (block_id, call, target, cleanup) = body.body.iter_enumerated().find_map(|(id, block)| {
        let u::TerminatorKind::Call { call, target, on_unwind } = &block.terminator.kind else {
            return None;
        };
        let FnOperand::Regular(ptr) = &call.func else { return None };
        let FnPtrKind::Fun(FunId::Regular(callee)) = ptr.kind.as_ref() else { return None };
        util::repr_name(&krate, &krate.fun_decls[*callee].item_meta.name).ends_with("::assert_failed")
            .then_some((id, call, *target, *on_unwind))
    }).expect("assertion panic is a diverging call");
    assert_eq!(call.args.len(), 4);
    assert!(call.args.iter().all(|arg| matches!(arg, Operand::Move(_))));
    assert!(matches!(body.body[target].terminator.kind,
                     u::TerminatorKind::Abort(AbortKind::UndefinedBehavior)));
    assert!(matches!(body.body[cleanup].terminator.kind, u::TerminatorKind::Drop { .. }));
    let terminal_fact = |block| {
        let at = BorrowckLocation { block, statement_index: body.body[block].statements.len() };
        facts.points.iter().find(|point| point.location == at).expect("terminal fact")
    };
    assert!(terminal_fact(block_id).mir_origin.is_some());
    assert!(terminal_fact(cleanup).mir_origin.is_some());
    assert!(terminal_fact(target).synthetic && terminal_fact(target).mir_origin.is_none());
    Ok(())
}

#[test]
fn erased_reads_keep_their_local_and_own_rustc_loan_set() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn probe() -> i32 { let mut x = 0; let r = &mut x; *r = 2; x }",
        &[
            "--ullbc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--sysroot",
            "default",
        ],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC")
    };
    let loan = &facts.loans[0];
    let reads: Vec<_> = facts
        .points
        .iter()
        .flat_map(|p| &p.erased_local_reads)
        .collect();
    assert_eq!(reads.len(), 2);
    assert_eq!(
        body.locals.locals[reads[0].local.unwrap()].name.as_deref(),
        Some("x")
    );
    assert_eq!(
        body.locals.locals[reads[1].local.unwrap()].name.as_deref(),
        Some("r")
    );
    assert_eq!(reads[0].local, Some(loan.borrowed));
    assert_eq!(reads[1].local, Some(loan.assigned));
    assert!(reads[0].before.is_empty());
    assert_eq!(reads[1].before, [loan.id]);
    assert!(reads[0].mir_origin < reads[1].mir_origin);
    Ok(())
}

#[test]
fn nested_type_regions_follow_local_renumbering_and_rustc_outlives() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "struct S<'a, 'b>(&'a u32, &'b u32); fn test<'a, 'b: 'a>(x: &'a &'b u32, s: S<'a,'b>) -> &'a u32 { let dead = (); let _ = dead; if **x == 0 { s.0 } else { s.1 } }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let (facts, body) = krate.borrowck.as_ref().unwrap().bodies.iter().find_map(|facts| {
        let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else { return None };
        (body.locals.arg_count == 2).then_some((facts, body))
    }).unwrap();
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let region = |name: &str, path: &[usize], slot: usize| {
        let local = body.locals.locals.iter().find(|v| v.name.as_deref() == Some(name)).unwrap().index;
        assert!(facts.mir_locals[local.index()].is_some());
        facts.nested_type_regions.iter().find(|r| r.local == local && r.type_arguments == path && r.region_argument == slot).unwrap().region
    };
    let inner = region("x", &[0], 0);
    let s_short = region("s", &[], 0);
    let s_long = region("s", &[], 1);
    let outer = facts.reference_regions.iter().find(|r| body.locals.locals[r.local].name.as_deref() == Some("x")).unwrap().region;
    let outlives = |longer, shorter| facts.outlives.iter().any(|r| r.longer == longer && r.shorter == shorter);
    assert_ne!(outer, inner);
    assert!(outlives(inner, outer));
    assert!(outlives(s_long, s_short));
    assert!(!outlives(outer, inner));
    Ok(())
}

#[test]
fn promoted_constant_with_generic_substitutions_keeps_the_owner_borrowck_facts() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub struct S<'a, T> { data: &'a mut [T] } impl<'a, T> Default for S<'a, T> { fn default() -> Self { Self { data: &mut [] } } }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let bodies = &krate.borrowck.as_ref().unwrap().bodies;
    assert_eq!(bodies.len(), 1);
    let facts = &bodies[0];
    assert!(!facts.loans.is_empty());
    assert!(facts.points.iter().any(|point| point.mir_origin.is_some()));
    Ok(())
}

#[test]
fn projected_loans_keep_equal_field_numbers_in_distinct_variants() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub enum Choice { A(i32), B(i32) } pub fn choose(x: &mut Choice) -> &mut i32 { match x { Choice::A(v) => v, Choice::B(v) => v } }",
        &["--ullbc", "--export-borrowck", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let mut variants = Vec::new();
    for loan in &facts.loans {
        if let u::StatementKind::Assign(_, Rvalue::Ref { place, .. }) =
            &body.body[loan.reserve.block].statements[loan.reserve.statement_index].kind
            && let PlaceKind::Projection(_, ProjectionElem::Field(FieldProjKind::Adt(_, Some(v)), f)) = &place.kind
        {
            assert_eq!(f.index(), 0);
            variants.push(v.index());
        }
    }
    variants.sort();
    assert_eq!(variants, [0, 1]);
    Ok(())
}

#[test]
fn polonius_states_keep_mir_boundaries_and_rustc_scope_separate() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn check(flag: bool, arg: &i32) -> i32 { let x = 37; let loan = &x; if flag { *loan + *arg } else { *arg } }",
        &["--ullbc", "--export-borrowck", "--export-polonius", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none());
    let data = facts.polonius.as_ref().unwrap();
    assert_eq!(data.algorithm, "DatafrogOpt");
    assert_eq!(data.loan_regions.len(), 1);
    assert!(data.states.iter().any(|s| s.borrows_scope != s.loans_live));
    assert!(data.states.iter().any(|s| !s.origin_live.is_empty() && s.loans_live.is_empty()));
    assert!(data.states.iter().any(|s| !s.origin_contains_loan.is_empty()));
    assert!(facts.points.iter().any(|p| p.synthetic));
    for point in &facts.points {
        let state = point.polonius.unwrap();
        assert_eq!(data.states[state.start].borrows_scope, point.before);
        assert_eq!(data.states[state.mid].borrows_scope, point.after);
        match point.mir_origin {
            Some(origin) => {
                let raw = data.locations.iter().find(|p| p.mir_origin == origin).unwrap();
                assert_eq!((state.start, state.mid), (raw.start, raw.mid));
            }
            None => assert_eq!(state.start, state.mid),
        }
    }
    Ok(())
}

#[test]
fn closure_capture_bindings_follow_value_regions() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn direct(x: i32, mut y: i32) -> i32 { let mut f = |n| { y += x + n; y }; f(3) }
         pub fn inherited<'a: 'a>(x: &'a i32) -> i32 { let f = || *std::hint::black_box(x); f() }",
        &["--ullbc", "--export-borrowck", "--export-polonius", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let bundle = krate.borrowck.as_ref().unwrap();
    for name in ["direct", "inherited"] {
        let info = bundle.bodies.iter().find(|b| b.polonius.as_ref().is_some_and(|p| p.mir_body == name)).unwrap();
        let Body::Unstructured(body) = &krate.fun_decls[info.function_id].body else { panic!("expected ULLBC") };
        let f = body.locals.locals.iter().find(|l| l.name.as_deref() == Some("f")).unwrap().index;
        let mir = info.mir_locals[f.index()].unwrap();
        let projections = &info.polonius.as_ref().unwrap().local_regions[mir];
        let slots: Vec<_> = info.nested_type_regions.iter().filter(|r| r.local == f)
            .map(|r| (r.region_argument, Some(r.region))).collect();
        assert_eq!(projections.len(), 2);
        let inherited = usize::from(name == "inherited");
        assert_eq!(
            slots,
            projections.iter().copied().enumerate().map(|(index, region)| (inherited + index, region))
                .collect::<Vec<_>>(),
        );
    }
    Ok(())
}

#[test]
fn closure_argument_unpack_preserves_compiler_regions_and_loan_locations() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub fn run(arg: &i32, captured: i32) -> i32 { let f = |other: &i32| { let mut value = *other; let r = &mut value; *r = captured; value }; f(arg) }",
        &["--ullbc", "--export-borrowck", "--export-polonius", "--sysroot", "default"],
    )?;
    let facts = krate.borrowck.as_ref().unwrap().bodies.iter()
        .find(|b| b.polonius.as_ref().is_some_and(|p| p.mir_body.contains("{closure#0}")))
        .expect("checked closure body");
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let tuple = LocalId::new(2);
    let argument = LocalId::new(3);
    assert_eq!(&facts.mir_locals[..4], &[Some(0), Some(1), None, Some(2)]);
    let argument_binding = facts.reference_regions.iter()
        .find(|binding| binding.local == argument).unwrap();
    let tuple_binding = facts.nested_type_regions.iter()
        .find(|binding| binding.local == tuple && binding.type_arguments == [0]).unwrap();
    let capture_binding = facts.nested_type_regions.iter()
        .find(|binding| binding.local == LocalId::new(1) && binding.type_arguments == [0]).unwrap();
    let compiler = facts.polonius.as_ref().unwrap();
    assert_eq!(tuple_binding.region, argument_binding.region);
    assert_eq!(compiler.local_regions[2], [Some(tuple_binding.region)]);
    assert!(compiler.local_regions[1].contains(&Some(capture_binding.region)));
    assert_ne!(capture_binding.region, tuple_binding.region);
    let unpack = body.body[u::BlockId::ZERO].statements.iter().position(|statement| {
        matches!(&statement.kind, u::StatementKind::Assign(dst, Rvalue::Use(Operand::Move(src), _))
            if dst.as_local() == Some(argument)
            && matches!(&src.kind, PlaceKind::Projection(base, _) if base.as_local() == Some(tuple)))
    }).unwrap();
    let point = facts.points.iter().find(|point| point.location == BorrowckLocation {
        block: u::BlockId::ZERO, statement_index: unpack,
    }).unwrap();
    assert!(point.synthetic);
    assert_eq!(point.before, point.after);
    assert_eq!(point.mir_origin, None);
    let [loan] = facts.loans.as_slice() else { panic!("expected one MIR loan"); };
    assert!(matches!(
        &body.body[loan.reserve.block].statements[loan.reserve.statement_index].kind,
        u::StatementKind::Assign(dst, Rvalue::Ref { .. }) if dst.as_local() == Some(loan.assigned)
    ));
    assert_eq!(facts.body_fingerprint, borrowck_body_fingerprint(body));
    Ok(())
}

#[test]
fn raw_mir_calls_export_region_slots_variance_and_signature_entailment() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r#"
        fn set<'a>(slot: &mut &'a u8, value: &'a u8) { *slot = value; }
        fn relay<'short, 'long: 'short>(long: &'long u8, _: &'short u8) -> &'short u8 { long }
        fn identity<T>(value: T) -> T { value }
        pub trait Scoped<'a> {}
        impl<'a, 'b> Scoped<'a> for &'b u8 {}
        fn trait_only<'a, T: Scoped<'a>>(_: T, x: &'a u8) -> &'a u8 { x }
        fn type_bound<'a, T: Scoped<'a> + 'a>(_: T, x: &'a u8) -> &'a u8 { x }

        pub fn mutable_input<'a>(slot: &mut &'a u8, value: &'a u8) { set(slot, value); }
        pub fn direct<'a>(x: &'a u8, y: &'a u8) -> &'a u8 { relay(x, y) }
        pub fn tuple<'a, 'b>(x: &'a u8, y: &'b u8) -> (&'a u8, &'b u8) { identity((x, y)) }
        pub fn indirect<'a>(f: fn(&'a u8) -> &'a u8, value: &'a u8) -> &'a u8 { f(value) }
        pub fn trait_wrapper<'a, 'b: 'a>(y: &'b u8, x: &'a u8) -> &'a u8 { trait_only(y, x) }
        pub fn type_wrapper<'a, 'b: 'a>(y: &'b u8, x: &'a u8) -> &'a u8 { type_bound(y, x) }
        "#,
        &["--ullbc", "--mir", "promoted", "--export-borrowck", "--sysroot", "default"],
    )?;
    let bundle = krate.borrowck.as_ref().unwrap();
    let signature = |name| {
        let facts = bundle.bodies.iter().find(|b| {
            let function = &krate.fun_decls[b.function_id];
            util::repr_name(&krate, &function.item_meta.name).ends_with(name)
        }).unwrap();
        let [call] = facts.call_signatures.as_slice() else {
            panic!("expected one raw MIR call for {name}");
        };
        assert!(facts.points.iter().any(|p| p.mir_origin == Some(call.mir_origin)));
        assert!(call.unsupported.is_none(), "{:?}", call.unsupported);
        call
    };
    let proves = |call: &BorrowckCallSignature, from_arg, from_slot, to_arg, to_slot| {
        call.outlives.iter().any(|relation| {
            (relation.from_arg, relation.from_slot, relation.to_arg, relation.to_slot)
                == (from_arg, from_slot, to_arg, to_slot)
        })
    };

    let mutable_input = signature("::mutable_input");
    assert_eq!(mutable_input.source, "callee-signature");
    assert!(!mutable_input.inputs[0][0].invariant);
    assert!(mutable_input.inputs[0][1].invariant);
    assert!(!mutable_input.inputs[1][0].invariant);
    assert!(proves(mutable_input, 1, 0, Some(0), 1));

    let direct = signature("::direct");
    assert_eq!(direct.source, "callee-signature");
    assert!(proves(direct, 0, 0, Some(1), 0));
    assert!(!proves(direct, 1, 0, Some(0), 0));
    assert!(proves(direct, 0, 0, None, 0));
    assert!(proves(direct, 1, 0, None, 0));

    let tuple = signature("::tuple");
    assert_eq!(tuple.inputs[0].len(), 2);
    assert_eq!(tuple.output.len(), 2);
    assert!(proves(tuple, 0, 0, None, 1));
    assert!(proves(tuple, 0, 1, None, 0));

    let indirect = signature("::indirect");
    assert_eq!(indirect.source, "caller-outlives");
    assert!(proves(indirect, 0, 0, None, 0));
    assert!(!proves(signature("::trait_wrapper"), 0, 0, None, 0));
    assert!(proves(signature("::type_wrapper"), 0, 0, None, 0));
    Ok(())
}

#[test]
fn trait_object_region_uses_the_existential_bound_and_skips_trait_arguments() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        r#"
        pub trait Carried<'trait_arg> {}
        pub fn keep<'outer, 'object, 'trait_arg>(
            x: &'outer (dyn Carried<'trait_arg> + 'object),
        ) -> &'outer (dyn Carried<'trait_arg> + 'object) { x }
        "#,
        &["--ullbc", "--mir", "promoted", "--export-borrowck", "--export-polonius", "--sysroot", "default"],
    )?;
    let facts = &krate.borrowck.as_ref().unwrap().bodies[0];
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let argument = LocalId::from(1);
    let TyKind::Ref(outer_region, object, _) = body.locals.locals[argument].ty.kind() else {
        panic!("expected reference argument");
    };
    let TyKind::DynTrait(predicate) = object.kind() else { panic!("expected trait object"); };
    assert!(matches!(predicate.object_region(), Some(Region::Body(_))));
    assert_ne!(predicate.object_region(), Some(*outer_region));
    assert_eq!(predicate.binder.params.trait_clauses[0].trait_.skip_binder.generics.regions.len(), 1);

    let outer = facts.reference_regions.iter().find(|r| r.local == argument).unwrap();
    let bindings: Vec<_> = facts.nested_type_regions.iter().filter(|r| r.local == argument).collect();
    let [bound] = bindings.as_slice() else { panic!("expected one object-lifetime slot"); };
    assert_eq!(bound.type_arguments, [0]);
    assert_eq!(bound.region_argument, 0);
    let mir_argument = facts.mir_locals[argument.index()].unwrap();
    let raw = &facts.polonius.as_ref().unwrap().local_regions[mir_argument];
    assert_eq!(raw, &[Some(outer.region), Some(bound.region)]);

    let mut ambiguous = predicate.clone();
    let mut extra_bound = ambiguous.binder.params.types_outlive[0].clone();
    extra_bound.skip_binder.1 = *outer_region;
    ambiguous.binder.params.types_outlive.push(extra_bound);
    assert_eq!(ambiguous.object_region(), None);
    Ok(())
}

#[test]
fn promoted_assignment_keeps_constant_and_local_regions_distinct() -> anyhow::Result<()> {
    use charon_lib::ast::{ConstantExprKind, GlobalKind, Operand, Rvalue};
    use charon_lib::ullbc_ast::StatementKind;

    let krate = util::translate_rust_text(
        "pub struct A(i32);
         pub struct B<'a>(&'a A);
         pub struct C<'a, 'b>(&'b B<'a>);
         pub struct D<'a, 'b, 'c>(&'c C<'a, 'b>);
         pub fn promoted() { let x = D(&C(&B(&A(0)))); std::hint::black_box(x); }",
        &["--ullbc", "--export-borrowck", "--raw-consts", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let facts = krate.borrowck.as_ref().unwrap().bodies.iter()
        .find(|facts| !facts.promoted_constants.is_empty()).unwrap();
    assert_eq!(facts.unsupported, None);
    let [raw] = facts.promoted_constants.as_slice() else { panic!("expected one promoted source"); };
    assert_eq!(raw.promoted, 0);
    assert_eq!(raw.regions.len(), 3);
    assert!(matches!(krate.global_decls[raw.global].global_kind, GlobalKind::AnonConst));

    let point = facts.points.iter().find(|point| point.mir_origin == Some(raw.mir_origin)).unwrap();
    assert!(!point.synthetic);
    assert_eq!(point.before, point.after);
    let Body::Unstructured(body) = &krate.fun_decls[facts.function_id].body else {
        panic!("expected ULLBC");
    };
    let statement = &body.body[point.location.block].statements[point.location.statement_index];
    let StatementKind::Assign(target, Rvalue::Use(Operand::Const(constant), _)) = &statement.kind else {
        panic!("expected original constant assignment");
    };
    assert!(matches!(&constant.kind, ConstantExprKind::Global(global) if global.id == raw.global));
    let target = target.as_local().unwrap();
    let destination = facts.reference_regions.iter().find(|binding| binding.local == target).unwrap().region;
    assert!(!raw.regions.contains(&destination));
    assert!(raw.regions.iter().all(|source|
        facts.outlives.iter().any(|relation| relation.longer == *source && relation.shorter == destination)
    ));
    Ok(())
}

#[test]
fn borrowck_export_coexists_with_consts_and_foreign_helpers() -> anyhow::Result<()> {
    let krate = util::translate_rust_text(
        "pub const LIMIT: i32 = 10;
         pub const fn cap() -> i32 { LIMIT }
         pub fn box_user() -> Box<i32> { Box::new(1) }
         pub fn bump(mut x: i32) -> i32 { let r = &mut x; *r = cap(); x }",
        &[
            "--ullbc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--treat-box-as-builtin",
            "--sysroot",
            "default",
        ],
    )?;
    let bundle = krate.borrowck.as_ref().unwrap();
    let cap = krate
        .fun_decls
        .iter()
        .find(|f| util::repr_name(&krate, &f.item_meta.name).ends_with("::cap"))
        .unwrap();
    let cap_facts = bundle.bodies.iter().find(|b| b.function_id == cap.def_id)
        .expect("const fn must retain its own borrowck facts");
    assert!(cap_facts.unsupported.is_none(), "{:?}", cap_facts.unsupported);
    let bump_id = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "bump"))
        })
        .unwrap()
        .def_id;
    let facts = bundle
        .bodies
        .iter()
        .find(|b| b.function_id == bump_id)
        .unwrap();
    assert!(facts.unsupported.is_none(), "{:?}", facts.unsupported);
    assert_eq!(facts.loans.len(), 1);
    Ok(())
}

#[test]
fn constant_index_survives_ullbc_and_lowers_to_a_call_in_llbc() -> anyhow::Result<()> {
    let code = "pub fn first(a: [i32; 2]) -> i32 { let [x, _] = a; x }";
    let raw = util::translate_rust_text(code, &["--ullbc", "--mir", "promoted", "--sysroot", "default"])?;
    let Body::Unstructured(body) = &raw.fun_decls.iter().next().unwrap().body else {
        panic!("expected ULLBC");
    };
    let mut indexed = false;
    body.dyn_visit_in_body(|elem: &ProjectionElem| {
        indexed |= matches!(elem, ProjectionElem::ConstantIndex { min_length: 2, from_end: false, .. });
    });
    assert!(indexed);

    let lowered = util::translate_rust_text(
        code,
        &["--index-to-function-calls", "--mir", "promoted", "--sysroot", "default"],
    )?;
    let Body::Structured(body) = &lowered.fun_decls.iter().next().unwrap().body else {
        panic!("expected LLBC");
    };
    body.dyn_visit_in_body(|elem: &ProjectionElem| {
        assert!(!matches!(elem, ProjectionElem::ConstantIndex { .. } | ProjectionElem::Index { .. }));
    });
    let mut calls = 0;
    body.dyn_visit_in_body(|kind: &FnPtrKind| {
        if matches!(kind, FnPtrKind::Fun(FunId::Builtin(BuiltinFunId::Index(_)))) {
            calls += 1;
        }
    });
    assert_eq!(calls, 1);
    Ok(())
}
