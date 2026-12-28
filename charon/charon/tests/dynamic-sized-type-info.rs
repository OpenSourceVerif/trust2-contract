use std::path::PathBuf;

use charon_lib::ast::*;

mod util;
use util::*;

#[test]
fn ptr_metadata() -> anyhow::Result<()> {
    let crate_data = translate_rust_text(
        r#"
    #![feature(ptr_metadata)]
    use std::ptr::Thin;

    type Alias = str;
    struct StrDst {
      meta : i32,
      str : str
    }

    struct SliceDst {
      meta : u64,
      slice : [u8]
    }

    struct Point { x : i32, y : u32, z : i128 }
    struct MoreSliceDst {
      meta : u128,
      slice : [Point]
    }

    struct Embedded {
      meta : i32,
      more : MoreSliceDst
    }

    trait Showable { fn show(&self) -> &str; }
    // Not supported yet
    // struct DynTrait {
    //   meta : u32,
    //   dynt : dyn Showable
    // }

    struct GenericInLastField<T> {
        x: u32,
        y: T,
    }
    struct GenericWithUnsize<T: ?Sized> {
        x: u32,
        y: T
    }
    struct GenericNotLastField<T> {
        x: u32,
        y: T,
        z: u32,
    }
    struct GenericBehindIndirection<T> {
        x: u32,
        y: Box<T>,
    }
    struct GenericBehindIndirectionUnsized<T: ?Sized> {
        x: u32,
        y: Box<T>,
    }
    // Charon doesn't recognize that we know the metadata in this case. That's ok.
    struct ThinGeneric<T: Thin> {
        x: u32,
        y: T,
    }
    "#,
        &[],
    )?;
    let meta_kinds: SeqHashMap<String, &PtrMetadata> = crate_data
        .type_decls
        .iter()
        .map(|td| {
            let name = repr_name(&crate_data, &td.item_meta.name);
            (name, &td.ptr_metadata)
        })
        .collect();
    let str = serde_json::to_string_pretty(&meta_kinds)?;
    compare_or_overwrite(str, &PathBuf::from("./tests/ptr-metadata.json"))?;
    Ok(())
}

#[test]
fn inherited_vtable_associated_type_keeps_the_object_lifetime() -> anyhow::Result<()> {
    let krate = translate_rust_text(
        "pub trait Parent { type Item; }
         pub trait Child<'a, T: 'a>: Parent<Item = &'a T> {}
         pub struct Tail<'a, T: 'a>(pub dyn Child<'a, T> + 'a);",
        &[],
    )?;
    let tail = krate
        .type_decls
        .iter()
        .find(|d| repr_name(&krate, &d.item_meta.name).ends_with("::Tail"))
        .unwrap();
    let PtrMetadata::VTable(table) = &tail.ptr_metadata else {
        panic!("expected vtable metadata")
    };
    let args = &table.generics;
    assert!(matches!(args.regions[RegionId::ZERO], Region::Var(_)));
    let [element, item] = args.types.raw.as_slice() else {
        panic!("expected T and Parent::Item")
    };
    assert!(
        matches!(item.kind(), TyKind::Ref(region, ty, RefKind::Shared)
        if *region == args.regions[RegionId::ZERO] && ty == element)
    );
    Ok(())
}
