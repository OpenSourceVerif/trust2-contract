//! Integration tests for pre-borrowck specification extraction, host erasure, and anchor legality.
use assert_cmd::prelude::CommandCargoExt;
use charon_lib::{
    ast::*, export::CrateData, llbc_ast as l, options::SerializationFormat, ullbc_ast as u,
};
use std::{fs, process::Command};

mod util;

/// Self-contained stub matching `trust2_contract::internal` so single-file `charon rustc` tests
/// exercise the exact driver hooks without spawning full Cargo builds per case.
const INTERNAL_PRELUDE: &str = r#"
pub mod internal {
    pub fn entry() {}
    pub fn anchor(_: u32) {}
    pub fn precondition<T: FnOnce() -> bool>(_: T) {}
    pub fn trusted<T: FnOnce() -> bool>(_: T) {}
    pub fn postcondition<T, U: FnOnce(T) -> bool>(_: U) {}
    pub trait TypeInvariant {
        fn invariant(&self) -> bool;
    }
    pub fn contract_assert<T: FnOnce() -> bool>(_: T) {}
    pub fn split_case<T: FnOnce() -> bool>(_: T) {}
    pub fn contract_assume<T: FnOnce() -> bool>(_: T) {}
    pub fn loop_invariant<T: FnOnce() -> bool>(_: T) {}
    pub fn forall<T, U: FnOnce(T) -> bool>(_: U) -> bool { true }
    pub fn exists<T, U: FnOnce(T) -> bool>(_: U) -> bool { true }
    pub fn old<'a, T: ?Sized>(p: &'a &mut T) -> &'a T { p }
    pub fn implies(_: bool, _: bool) -> bool { true }
}
"#;

fn run_charon_as_trust2_contract(
    body_code: &str,
    charon_flags: &[&str],
) -> anyhow::Result<Result<TranslatedCrate, String>> {
    let tmp_dir = tempfile::TempDir::new()?;
    let input_path = tmp_dir.path().join("lib.rs");
    let output_path = tmp_dir.path().join("out.llbc");
    fs::write(&input_path, format!("{INTERNAL_PRELUDE}\n{body_code}"))?;

    let output = Command::cargo_bin("charon")?
        .arg("rustc")
        .arg("--abort-on-error")
        .arg("--dest-file")
        .arg(&output_path)
        .args(charon_flags)
        .arg("--")
        .arg("--edition=2024")
        .arg("--crate-type=rlib")
        .arg("--crate-name=trust2_contract")
        .arg(&input_path)
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        return Ok(Err(stderr));
    }

    let data = CrateData::deserialize_from_file(&output_path, SerializationFormat::Json)?;
    Ok(Ok(data.translated))
}

fn expect_ok(code: &str) -> TranslatedCrate {
    match run_charon_as_trust2_contract(
        code,
        &[
            "--error-on-warnings",
            "--precise-drops",
            "--sysroot",
            "default",
        ],
    )
    .unwrap()
    {
        Ok(krate) => krate,
        Err(stderr) => panic!("expected success, but charon failed:\n{stderr}"),
    }
}

fn expect_err_containing(code: &str, expected_substring: &str) {
    match run_charon_as_trust2_contract(code, &["--precise-drops", "--sysroot", "default"]).unwrap()
    {
        Ok(_) => panic!(
            "expected charon failure containing `{expected_substring}`, but compilation succeeded"
        ),
        Err(stderr) => assert!(
            stderr.contains(expected_substring),
            "expected error containing `{expected_substring}`, got:\n{stderr}"
        ),
    }
}

#[test]
fn loop_invariants_stay_at_their_own_heads() {
    let krate = expect_ok(
        r#"
        pub fn count(n: u32) {
            let mut i = 0;
            'outer: while {
                { internal::anchor(0); internal::loop_invariant(|| i <= n); }
                i < n
            } {
                let mut j = 0;
                loop {
                    { internal::anchor(0); internal::loop_invariant(|| j <= i); }
                    if j == i { break; }
                    j += 1;
                    if j == 1 { continue; }
                }
                i += 1;
                if i == 1 { continue 'outer; }
            }
            loop {
                { internal::anchor(0); internal::loop_invariant(|| i <= n); }
                break;
            }
        }
        "#,
    );
    let body = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "count"))
        })
        .expect("count function");
    let Body::Structured(body) = &body.body else {
        panic!("expected LLBC")
    };
    let mut invariants = Vec::new();
    let mut entry_assertions = Vec::new();
    body.body.clone().visit_statements(|stmt| match &stmt.kind {
        l::StatementKind::Loop(block) => {
            let first = block.statements.iter().find(|stmt| {
                !matches!(
                    stmt.kind,
                    l::StatementKind::StorageLive(_)
                        | l::StatementKind::StorageDead(_)
                        | l::StatementKind::PlaceMention(_)
                        | l::StatementKind::Nop
                )
            });
            if let Some(l::StatementKind::ContractAssert {
                kind: ContractAssertKind::LoopInvariant,
                spec_closure_id,
            }) = first.map(|stmt| &stmt.kind)
            {
                invariants.push(*spec_closure_id);
            }
        }
        l::StatementKind::ContractAssert {
            kind: ContractAssertKind::Assert,
            spec_closure_id,
        } => entry_assertions.push(*spec_closure_id),
        _ => {}
    });
    assert_eq!(invariants.len(), 2);
    assert_ne!(invariants[0], invariants[1]);
    assert_eq!(entry_assertions.len(), 1);
}

#[test]
fn non_copy_and_drop_values_can_be_reused_in_specs_and_moved_by_host() {
    let krate = expect_ok(
        r#"
        pub struct NonCopy {
            pub v: i32,
        }
        impl Drop for NonCopy {
            fn drop(&mut self) {}
        }

        pub struct Pair {
            pub a: NonCopy,
            pub b: NonCopy,
        }

        pub fn consume(x: NonCopy) -> bool {
            x.v >= 0
        }

        pub fn normalize(x: NonCopy) -> NonCopy {
            x
        }

        impl internal::TypeInvariant for Pair {
            fn invariant(&self) -> bool {
                // Moving non-Copy `Drop` fields out of `&self` multiple times in a type invariant.
                consume(self.a) && consume(self.a) && consume(self.b)
            }
        }

        pub fn passthrough(x: NonCopy, mut p: Pair) -> NonCopy {
            {
                internal::entry();
                internal::precondition(|| {
                    let mut acc = 0;
                    if consume(x) && consume(normalize(x)) {
                        acc = 1;
                    }
                    acc == 1
                });
            }
            {
                internal::entry();
                internal::postcondition::<NonCopy, _>(|res| {
                    let orig = x;
                    internal::forall(|q: NonCopy| {
                        internal::implies(consume(q), orig.v == orig.v)
                    }) && consume(orig)
                        && consume(res)
                        && consume(res)
                });
            }
            let r = &mut p.a;
            {
                internal::anchor(0);
                internal::contract_assert(|| consume(p.b) && consume(p.b) && r.v == 0);
            }
            r.v += 1;
            x
        }
        "#,
    );

    let fun = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "passthrough"))
        })
        .expect("passthrough function");
    assert_eq!(fun.specs.preconditions.len(), 1);
    assert_eq!(fun.specs.postconditions.len(), 1);
}

#[test]
fn active_mutable_borrow_blocks_direct_reads_but_allows_deref_and_disjoint_fields() {
    // 1. Disjoint field `p.b` and deref `*r` are allowed while `r = &mut p.a` is live;
    //    reading `p` again AFTER `r`'s NLL borrow ends is also allowed.
    expect_ok(
        r#"
        pub struct NonCopy(pub i32);
        pub struct Pair { pub a: NonCopy, pub b: NonCopy }
        pub fn consume(_: NonCopy) -> bool { true }
        pub fn consume_pair(_: Pair) -> bool { true }

        pub fn allowed(mut p: Pair) -> i32 {
            let r = &mut p.a;
            {
                internal::anchor(0);
                internal::contract_assert(|| consume(p.b) && r.0 >= 0);
            }
            r.0 += 1;
            // `r` is dead here under NLL, so reading `p` as a whole is valid again.
            {
                internal::anchor(0);
                internal::contract_assert(|| consume_pair(p));
            }
            p.a.0 + p.b.0
        }
        "#,
    );

    // 2. Directly reading `x` while `r = &mut x` is live must be rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn consume(_: NonCopy) -> bool { true }

        pub fn reject_direct_read(mut x: NonCopy) -> i32 {
            let r = &mut x;
            {
                internal::anchor(0);
                internal::contract_assert(|| consume(x));
            }
            r.0 += 1;
            x.0
        }
        "#,
        "cannot read mutably borrowed value in specification",
    );

    // 3. Reading whole `p` while `r = &mut p.a` is live must be rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub struct Pair { pub a: NonCopy, pub b: NonCopy }
        pub fn consume_pair(_: Pair) -> bool { true }

        pub fn reject_overlapping_parent(mut p: Pair) -> i32 {
            let r = &mut p.a;
            {
                internal::anchor(0);
                internal::contract_assert(|| consume_pair(p));
            }
            r.0 += 1;
            p.a.0
        }
        "#,
        "cannot read mutably borrowed value in specification",
    );

    // 4. Reading `*r` while a nested mutable reborrow `r2 = &mut *r` is live must be rejected.
    expect_err_containing(
        r#"
        pub fn reject_reborrowed_parent(mut x: i32) -> i32 {
            let r = &mut x;
            let r2 = &mut *r;
            {
                internal::anchor(0);
                internal::contract_assert(|| *r == 0);
            }
            *r2 += 1;
            x
        }
        "#,
        "cannot read mutably borrowed value in specification",
    );
}

#[test]
fn moved_and_uninitialized_places_are_rejected_at_spec_anchors() {
    // Reading unmoved sibling `p.b` after `drop(p.a)` is valid.
    expect_ok(
        r#"
        pub struct NonCopy(pub i32);
        pub struct Pair { pub a: NonCopy, pub b: NonCopy }
        pub fn consume(_: NonCopy) -> bool { true }

        pub fn ok_unmoved_sibling(p: Pair) {
            drop(p.a);
            {
                internal::anchor(0);
                internal::contract_assert(|| consume(p.b));
            }
        }
        "#,
    );

    // Reading moved variable `x` is rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn consume(_: NonCopy) -> bool { true }

        pub fn err_use_after_move(x: NonCopy) {
            drop(x);
            {
                internal::anchor(0);
                internal::contract_assert(|| consume(x));
            }
        }
        "#,
        "cannot read moved or uninitialized value in specification",
    );

    // Reading partially moved `p` as a whole is rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub struct Pair { pub a: NonCopy, pub b: NonCopy }
        pub fn consume_pair(_: Pair) -> bool { true }

        pub fn err_partial_move(p: Pair) {
            drop(p.a);
            {
                internal::anchor(0);
                internal::contract_assert(|| consume_pair(p));
            }
        }
        "#,
        "cannot read moved or uninitialized value in specification",
    );

    // Reading uninitialized binding `x` is rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn consume(_: NonCopy) -> bool { true }

        pub fn err_uninitialized() -> NonCopy {
            let x: NonCopy;
            {
                internal::anchor(0);
                internal::contract_assert(|| consume(x));
            }
            x = NonCopy(1);
            x
        }
        "#,
        "cannot read moved or uninitialized value in specification",
    );
}

#[test]
fn impure_constructs_inside_specs_and_runtime_quantifiers_are_rejected() {
    // 1. Mutating a host variable inside a spec.
    expect_err_containing(
        r#"
        pub fn err_mutate_host(mut x: i32) -> i32 {
            {
                internal::anchor(0);
                internal::contract_assert(|| { x = 1; true });
            }
            x
        }
        "#,
        "specifications cannot mutably borrow or mutate program variables",
    );

    // 2. Taking `&mut` of a spec-local variable.
    expect_err_containing(
        r#"
        pub fn err_local_mut_ref() {
            {
                internal::anchor(0);
                internal::contract_assert(|| {
                    let mut s = 0;
                    let r = &mut s;
                    *r == 0
                });
            }
        }
        "#,
        "mutable borrows (`&mut`) are not allowed in specifications",
    );

    // 3. Projected field write inside a spec.
    expect_err_containing(
        r#"
        pub struct Pair { pub a: i32, pub b: i32 }
        pub fn err_field_write() {
            {
                internal::anchor(0);
                internal::contract_assert(|| {
                    let mut p = Pair { a: 0, b: 1 };
                    p.a = 2;
                    p.a == 2
                });
            }
        }
        "#,
        "mutating fields or dereferenced references is not allowed in specifications",
    );

    // 4. Loops inside a spec.
    expect_err_containing(
        r#"
        pub fn err_loop_in_spec() {
            {
                internal::anchor(0);
                internal::contract_assert(|| {
                    let mut i = 0;
                    while i < 3 {
                        i += 1;
                    }
                    i == 3
                });
            }
        }
        "#,
        "loops are not allowed in specifications",
    );

    // 5. Quantifier directly in runtime host code.
    expect_err_containing(
        r#"
        pub fn err_runtime_quantifier() -> bool {
            internal::forall(|x: i32| x == x)
        }
        "#,
        "quantifiers (`forall!` / `exists!`) can only be used inside specifications",
    );

    // 6. Nested contract assertion inside a specification body.
    expect_err_containing(
        r#"
        pub fn err_nested_assert_in_spec(x: i32) {
            {
                internal::entry();
                internal::precondition(|| {
                    {
                        internal::anchor(0);
                        internal::contract_assert(|| x > 0);
                    }
                    x >= 0
                });
            }
        }
        "#,
        "nested contracts or assertions are not allowed inside specifications",
    );
}

#[test]
fn function_contracts_leave_zero_borrowck_pollution_for_ullbc_pcg() -> anyhow::Result<()> {
    let bare = run_charon_as_trust2_contract(
        "pub fn target(y: i32) -> i32 { let mut x = y; let r = &mut x; *r = 1; x }",
        &[
            "--ullbc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--sysroot",
            "default",
        ],
    )?
    .expect("bare borrowck export should succeed");

    let contracted = run_charon_as_trust2_contract(
        r#"
        pub fn target(y: i32) -> i32 {
            {
                internal::entry();
                internal::precondition(|| y >= 0);
            }
            {
                internal::entry();
                internal::postcondition::<i32, _>(|res| res == 1 && y >= 0);
            }
            let mut x = y;
            let r = &mut x;
            *r = 1;
            x
        }
        "#,
        &[
            "--ullbc",
            "--export-borrowck",
            "--mir",
            "promoted",
            "--sysroot",
            "default",
        ],
    )?
    .expect("contracted borrowck export should succeed");

    let bare_fun = bare
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "target"))
        })
        .expect("bare target function");
    let bare_facts = bare
        .borrowck
        .as_ref()
        .unwrap()
        .bodies
        .iter()
        .find(|b| b.function_id == bare_fun.def_id)
        .expect("bare borrowck info");
    assert!(bare_facts.unsupported.is_none());

    let contracted_fun = contracted
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "target"))
        })
        .expect("target function");
    assert_eq!(contracted_fun.specs.preconditions.len(), 1);
    assert_eq!(contracted_fun.specs.postconditions.len(), 1);

    let contracted_facts = contracted
        .borrowck
        .as_ref()
        .unwrap()
        .bodies
        .iter()
        .find(|b| b.function_id == contracted_fun.def_id)
        .expect("borrowck info for target");
    assert!(
        contracted_facts.unsupported.is_none(),
        "{:?}",
        contracted_facts.unsupported
    );
    // Only the single real `&mut x` loan exists; zero fake loans from precondition/postcondition.
    assert_eq!(contracted_facts.loans.len(), 1);
    assert!(contracted_facts.loans[0].is_mutable);

    let Body::Unstructured(mut actual) = contracted_fun.body.clone() else {
        panic!("expected unstructured ULLBC");
    };
    let Body::Unstructured(mut expected) = bare.fun_decls[bare_facts.function_id].body.clone()
    else {
        panic!("expected unstructured ULLBC");
    };
    assert_eq!(
        contracted_facts.body_fingerprint,
        borrowck_body_fingerprint(&actual)
    );
    actual.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
    expected.dyn_visit_in_body_mut(|s: &mut Span| *s = Span::dummy());
    assert_eq!(actual, expected);
    assert_eq!(
        borrowck_body_fingerprint(&actual),
        borrowck_body_fingerprint(&expected)
    );
    assert!(matches!(
        actual.body[u::BlockId::ZERO].terminator.kind,
        u::TerminatorKind::Return
    ));

    Ok(())
}

#[test]
fn multi_hop_copy_for_deref_captures_resolve_to_host_places() {
    // 1. Nested references (`&&T`, `&&&T`) and struct fields holding references (`*w.r`) trigger
    //    `Rvalue::CopyForDeref` chains in `bb_spec`. Also passes `--error-on-warnings` when
    //    parameters are only read in specifications.
    let krate = expect_ok(
        r#"
        pub struct NonCopy {
            pub v: i32,
        }
        pub struct RefWrap<'a> {
            pub r: &'a NonCopy,
        }
        pub fn consume(x: NonCopy) -> bool {
            x.v >= 0
        }

        pub fn nested_deref_specs<'a>(
            pp: &&i32,
            ppp: &&&i32,
            w: RefWrap<'a>,
        ) -> i32 {
            {
                internal::entry();
                internal::precondition(|| **pp >= 0 && ***ppp >= 0 && consume(*w.r));
            }
            {
                internal::entry();
                internal::postcondition::<i32, _>(|res| {
                    res >= 0 && **pp >= 0 && ***ppp >= 0 && w.r.v >= 0
                });
            }
            {
                internal::anchor(0);
                internal::contract_assert(|| **pp >= 0 && consume(*w.r) && consume(*w.r));
            }
            0
        }
        "#,
    );

    let fun = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "nested_deref_specs"))
        })
        .expect("nested_deref_specs function");
    assert_eq!(fun.specs.preconditions.len(), 1);
    assert_eq!(fun.specs.postconditions.len(), 1);

    // 2. Anchor borrow-conflict checking still catches an active `&mut w.r` when a spec reads `*w.r`.
    expect_err_containing(
        r#"
        pub struct RefWrap<'a> {
            pub r: &'a i32,
        }

        pub fn reject_mutably_borrowed_ref_field<'a>(mut w: RefWrap<'a>, alt: &'a i32) -> i32 {
            let slot = &mut w.r;
            {
                internal::anchor(0);
                internal::contract_assert(|| *w.r >= 0);
            }
            *slot = alt;
            *w.r
        }
        "#,
        "cannot read mutably borrowed value in specification",
    );
}

#[test]
fn nested_quantifiers_fold_outer_capture_chains_without_orphan_locals() {
    let krate = expect_ok(
        r#"
        pub fn bounded_double(x: u32) -> u32 {
            {
                internal::entry();
                internal::postcondition::<u32, _>(|res| {
                    internal::forall(|a: u32| {
                        internal::exists(|b: u32| b == a || b == res || b == x)
                    })
                });
            }
            x
        }
        "#,
    );

    let fun = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "bounded_double"))
        })
        .expect("bounded_double function");
    assert_eq!(fun.specs.postconditions.len(), 1);
    assert_eq!(krate.spec_closures.slot_count(), 2);
}

#[test]
fn spec_bodies_strip_all_implicit_drops_and_reject_explicit_drop() -> anyhow::Result<()> {
    // 1. Implicit drops on spec-local values with custom `Drop` impls are completely erased from
    //    `SpecClosure` bodies and do not synthesize `drop_glue` when only dropped in specs.
    let krate = run_charon_as_trust2_contract(
        r#"
        pub struct SpecDropOnly {
            pub v: i32,
        }
        impl Drop for SpecDropOnly {
            fn drop(&mut self) {
                panic!("runtime destructor must never run in specifications");
            }
        }

        pub fn inspect_ref(x: &SpecDropOnly) -> i32 {
            {
                internal::entry();
                internal::precondition(|| {
                    let local_a = SpecDropOnly { v: x.v };
                    let local_b = SpecDropOnly { v: local_a.v + 1 };
                    local_b.v > x.v
                });
            }
            {
                internal::entry();
                internal::postcondition::<i32, _>(|res| {
                    res == x.v
                        && internal::forall(|q: SpecDropOnly| {
                            let copy_q = q;
                            copy_q.v == q.v
                        })
                });
            }
            {
                internal::anchor(0);
                internal::contract_assert(|| {
                    let tmp = SpecDropOnly { v: 0 };
                    tmp.v == 0
                });
            }
            x.v
        }
        "#,
        &[
            "--ullbc",
            "--precise-drops",
            "--desugar-drops",
            "--error-on-warnings",
            "--sysroot",
            "default",
        ],
    )?
    .expect("implicit drops inside specifications should be erased");

    let check_no_drops = |spec: &SpecClosure| {
        let Body::Unstructured(body) = &spec.body else {
            panic!("expected unstructured ULLBC spec body");
        };
        for block in &body.body {
            assert!(
                !matches!(block.terminator.kind, u::TerminatorKind::Drop { .. }),
                "unexpected Drop terminator in spec closure: {:?}",
                block.terminator.kind
            );
        }
    };
    let fun = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|e| e.as_ident().is_some_and(|(s, _)| s == "inspect_ref"))
        })
        .expect("inspect_ref function");
    for spec in fun
        .specs
        .preconditions
        .iter()
        .chain(&fun.specs.postconditions)
    {
        check_no_drops(spec);
    }
    for (_, spec) in krate.spec_closures.iter_indexed() {
        check_no_drops(spec);
    }
    assert!(
        !krate
            .fun_decls
            .iter()
            .any(|f| f.item_meta.lang_item.as_deref() == Some("drop_glue")),
        "spec-only drops should not synthesize drop_glue items"
    );

    // 2. Explicit `drop(...)` inside a specification is rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn err_explicit_drop_in_pre(x: NonCopy) -> NonCopy {
            {
                internal::entry();
                internal::precondition(|| {
                    drop(x);
                    true
                });
            }
            x
        }
        "#,
        "explicit `drop` is not allowed in specifications",
    );

    // 3. Explicit `core::mem::drop` inside a quantifier closure is rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn err_explicit_drop_in_quantifier() {
            {
                internal::anchor(0);
                internal::contract_assert(|| {
                    internal::forall(|q: NonCopy| {
                        core::mem::drop(q);
                        true
                    })
                });
            }
        }
        "#,
        "explicit `drop` is not allowed in specifications",
    );

    // 4. Coercing or passing `drop` as a function item inside a specification is rejected.
    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn err_reified_drop_fn(x: NonCopy) -> NonCopy {
            {
                internal::anchor(0);
                internal::contract_assert(|| {
                    let f: fn(NonCopy) = drop;
                    f(x);
                    true
                });
            }
            x
        }
        "#,
        "explicit `drop` is not allowed in specifications",
    );

    // 5. Explicit `core::ptr::drop_in_place` inside a specification is rejected.
    expect_err_containing(
        r#"
        pub fn err_drop_in_place_in_spec(p: *mut i32) {
            {
                internal::entry();
                internal::precondition(|| {
                    unsafe { core::ptr::drop_in_place(p) };
                    true
                });
            }
        }
        "#,
        "explicit `drop` is not allowed in specifications",
    );

    Ok(())
}

#[test]
fn trusted_marker_preserves_precondition_and_postcondition() {
    let krate = expect_ok(
        r#"
        pub fn trusted_body(x: i32) -> i32 {
            {
                internal::entry();
                internal::precondition(|| x >= 0);
            }
            {
                internal::entry();
                internal::trusted(|| true);
            }
            {
                internal::entry();
                internal::postcondition::<i32, _>(|r| r == x);
            }
            core::cmp::max(x, 0)
        }
        "#,
    );

    let fun = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta.name.name.last().is_some_and(|elem| {
                elem.as_ident()
                    .is_some_and(|(name, _)| name == "trusted_body")
            })
        })
        .expect("trusted_body function");
    assert_eq!(fun.specs.preconditions.len(), 1);
    assert_eq!(fun.specs.postconditions.len(), 1);

    assert!(fun.specs.trusted);
    assert!(
        !krate
            .fun_decls
            .iter()
            .any(|f| { f.item_meta.name.equals_ref_name(&["core", "cmp", "max"]) })
    );
}

#[test]
fn old_accepts_a_mutable_parameter_in_a_postcondition() {
    expect_ok(
        r#"
        pub fn increment(p: &mut u32) {
            {
                internal::entry();
                internal::postcondition::<(), _>(|_| *p == *internal::old(&p) + 1);
            }
            *p += 1;
        }

        pub fn preserve(v: &mut [u32]) {
            {
                internal::entry();
                internal::postcondition::<(), _>(|_| internal::forall(|i: usize|
                    i >= v.len() || v[i] == internal::old(&v)[i]));
            }
        }
        "#,
    );
}

#[test]
fn old_rejects_non_parameters_and_non_postconditions() {
    let invalid_arg = "the argument of `old` must be a mutable reference parameter";
    for code in [
        r#"pub fn returned(p: &mut u32) -> &mut u32 {
            { internal::entry(); internal::postcondition::<&mut u32, _>(|r| *internal::old(&r) == 0); }
            p
        }"#,
        r#"pub fn quantified() {
            { internal::entry(); internal::postcondition::<(), _>(|_| internal::forall(|q: &mut u32| *internal::old(&q) == 0)); }
        }"#,
        r#"pub struct Pair<'a> { pub first: &'a mut u32 }
        pub fn field(p: &mut Pair) {
            { internal::entry(); internal::postcondition::<(), _>(|_| *internal::old(&p.first) == 0); }
        }"#,
    ] {
        expect_err_containing(code, invalid_arg);
    }
    for code in [
        r#"pub fn pre(p: &mut u32) {
            { internal::entry(); internal::precondition(|| *internal::old(&p) == 0); }
        }"#,
        r#"pub fn inline(p: &mut u32) {
            { internal::anchor(0); internal::contract_assert(|| *internal::old(&p) == 0); }
        }"#,
    ] {
        expect_err_containing(code, "`old` can only be used in postconditions");
    }
}

#[test]
fn split_case_preserves_the_inline_capture_and_rejects_moved_places() {
    let krate = expect_ok(
        r#"
        pub fn sign(x: i32) -> bool {
            let positive = x > 0;
            {
                internal::anchor(0);
                internal::split_case(|| positive);
            }
            positive
        }
        "#,
    );
    let fun = krate
        .fun_decls
        .iter()
        .find(|f| {
            f.item_meta
                .name
                .name
                .last()
                .is_some_and(|elem| elem.as_ident().is_some_and(|(name, _)| name == "sign"))
        })
        .expect("sign function");
    let body = fun.body.as_structured().unwrap();
    let closures: Vec<_> = body
        .body
        .statements
        .iter()
        .filter_map(|stmt| match &stmt.kind {
            charon_lib::llbc_ast::StatementKind::ContractAssert {
                kind: ContractAssertKind::SplitCase,
                spec_closure_id,
            } => Some(*spec_closure_id),
            _ => None,
        })
        .collect();
    assert_eq!(closures.len(), 1);
    assert_eq!(krate.spec_closures[closures[0]].captures.elem_count(), 1);

    expect_err_containing(
        r#"
        pub struct NonCopy(pub i32);
        pub fn invalid(p: NonCopy) {
            let moved = p;
            {
                internal::anchor(0);
                internal::split_case(|| p.0 >= 0);
            }
            let _ = moved.0;
        }
        "#,
        "cannot read moved or uninitialized value in specification",
    );
}
