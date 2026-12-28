//! Recognition and validation of `trust2_contract::math::Int` items.

use std::collections::HashSet;

use charon_lib::ast::{
    FunDeclId, GlobalDeclId, ImplElem, IntTy, LiteralTy, Name, PathElem, ScalarValue, Ty, TyKind,
    TypeDeclId, TypeDeclKind, TypeId, UIntTy,
};

use super::Ctx;

fn path_matches(name: &Name, expected: &[&str]) -> bool {
    name.name.len() == expected.len()
        && name
            .name
            .iter()
            .zip(expected)
            .all(|(elem, seg)| matches!(elem, PathElem::Ident(s, _) if s == seg))
}

pub(super) fn core_num_bound_scalar(name: &Name) -> Option<ScalarValue> {
    let [
        PathElem::Ident(krate, _),
        PathElem::Ident(num, _),
        PathElem::Impl(ImplElem::Ty(ty)),
        PathElem::Ident(bound, _),
    ] = name.name.as_slice()
    else {
        return None;
    };
    if krate != "core" || num != "num" {
        return None;
    }
    let TyKind::Literal(lit_ty) = ty.skip_binder.kind() else {
        return None;
    };
    match (*lit_ty, bound.as_str()) {
        (LiteralTy::Int(IntTy::I8), "MIN") => {
            Some(ScalarValue::Signed(IntTy::I8, i128::from(i8::MIN)))
        }
        (LiteralTy::Int(IntTy::I8), "MAX") => {
            Some(ScalarValue::Signed(IntTy::I8, i128::from(i8::MAX)))
        }
        (LiteralTy::Int(IntTy::I16), "MIN") => {
            Some(ScalarValue::Signed(IntTy::I16, i128::from(i16::MIN)))
        }
        (LiteralTy::Int(IntTy::I16), "MAX") => {
            Some(ScalarValue::Signed(IntTy::I16, i128::from(i16::MAX)))
        }
        (LiteralTy::Int(IntTy::I32), "MIN") => {
            Some(ScalarValue::Signed(IntTy::I32, i128::from(i32::MIN)))
        }
        (LiteralTy::Int(IntTy::I32), "MAX") => {
            Some(ScalarValue::Signed(IntTy::I32, i128::from(i32::MAX)))
        }
        (LiteralTy::Int(IntTy::I64), "MIN") => {
            Some(ScalarValue::Signed(IntTy::I64, i128::from(i64::MIN)))
        }
        (LiteralTy::Int(IntTy::I64), "MAX") => {
            Some(ScalarValue::Signed(IntTy::I64, i128::from(i64::MAX)))
        }
        (LiteralTy::Int(IntTy::I128), "MIN") => Some(ScalarValue::Signed(IntTy::I128, i128::MIN)),
        (LiteralTy::Int(IntTy::I128), "MAX") => Some(ScalarValue::Signed(IntTy::I128, i128::MAX)),
        (LiteralTy::UInt(UIntTy::U8), "MIN") => {
            Some(ScalarValue::Unsigned(UIntTy::U8, u128::from(u8::MIN)))
        }
        (LiteralTy::UInt(UIntTy::U8), "MAX") => {
            Some(ScalarValue::Unsigned(UIntTy::U8, u128::from(u8::MAX)))
        }
        (LiteralTy::UInt(UIntTy::U16), "MIN") => {
            Some(ScalarValue::Unsigned(UIntTy::U16, u128::from(u16::MIN)))
        }
        (LiteralTy::UInt(UIntTy::U16), "MAX") => {
            Some(ScalarValue::Unsigned(UIntTy::U16, u128::from(u16::MAX)))
        }
        (LiteralTy::UInt(UIntTy::U32), "MIN") => {
            Some(ScalarValue::Unsigned(UIntTy::U32, u128::from(u32::MIN)))
        }
        (LiteralTy::UInt(UIntTy::U32), "MAX") => {
            Some(ScalarValue::Unsigned(UIntTy::U32, u128::from(u32::MAX)))
        }
        (LiteralTy::UInt(UIntTy::U64), "MIN") => {
            Some(ScalarValue::Unsigned(UIntTy::U64, u128::from(u64::MIN)))
        }
        (LiteralTy::UInt(UIntTy::U64), "MAX") => {
            Some(ScalarValue::Unsigned(UIntTy::U64, u128::from(u64::MAX)))
        }
        (LiteralTy::UInt(UIntTy::U128), "MIN") => {
            Some(ScalarValue::Unsigned(UIntTy::U128, u128::MIN))
        }
        (LiteralTy::UInt(UIntTy::U128), "MAX") => {
            Some(ScalarValue::Unsigned(UIntTy::U128, u128::MAX))
        }
        _ => None,
    }
}

impl<'a> Ctx<'a> {
    pub(super) fn global_core_num_bound(&self, global_id: GlobalDeclId) -> Option<ScalarValue> {
        core_num_bound_scalar(&self.crate_.global_decls[global_id].item_meta.name)
    }

    pub(super) fn is_core_num_bound_func(&self, func_decl_id: FunDeclId) -> bool {
        core_num_bound_scalar(&self.crate_.fun_decls[func_decl_id].item_meta.name).is_some()
    }

    /// Returns `true` if `type_decl_id` is `trust2_contract::math::Int`.
    pub(super) fn is_math_int_type_decl(&self, type_decl_id: TypeDeclId) -> bool {
        path_matches(
            &self.crate_.type_decls[type_decl_id].item_meta.name,
            &["trust2_contract", "math", "Int"],
        )
    }

    fn is_math_int_ty_direct(&self, ty: &Ty) -> bool {
        matches!(
            ty.kind(),
            TyKind::Adt(type_ref)
                if matches!(type_ref.id, TypeId::Adt(id) if self.is_math_int_type_decl(id))
        )
    }

    /// Returns `true` if `ty` is or recursively contains `trust2_contract::math::Int`.
    pub(super) fn ty_contains_math_int(&self, ty: &Ty) -> bool {
        let mut visited = HashSet::new();
        self.ty_contains_math_int_inner(ty, &mut visited)
    }

    fn ty_contains_math_int_inner(&self, ty: &Ty, visited: &mut HashSet<TypeDeclId>) -> bool {
        match ty.kind() {
            TyKind::Adt(type_ref) => {
                if let TypeId::Adt(id) = type_ref.id {
                    if self.is_math_int_type_decl(id) {
                        return true;
                    }
                    if visited.insert(id) {
                        match &self.crate_.type_decls[id].kind {
                            TypeDeclKind::Struct(fields) | TypeDeclKind::Union(fields) => {
                                if fields
                                    .iter()
                                    .any(|f| self.ty_contains_math_int_inner(&f.ty, visited))
                                {
                                    return true;
                                }
                            }
                            TypeDeclKind::Enum(variants) => {
                                if variants.iter().any(|v| {
                                    v.fields
                                        .iter()
                                        .any(|f| self.ty_contains_math_int_inner(&f.ty, visited))
                                }) {
                                    return true;
                                }
                            }
                            TypeDeclKind::Alias(inner) => {
                                if self.ty_contains_math_int_inner(inner, visited) {
                                    return true;
                                }
                            }
                            TypeDeclKind::Opaque | TypeDeclKind::Error(..) => {}
                        }
                    }
                }
                type_ref
                    .generics
                    .types
                    .iter()
                    .any(|t| self.ty_contains_math_int_inner(t, visited))
            }
            TyKind::Ref(_, inner, _)
            | TyKind::RawPtr(inner, _)
            | TyKind::Array(inner, _)
            | TyKind::Slice(inner)
            | TyKind::Pattern(inner, _)
            | TyKind::PtrMetadata(inner) => self.ty_contains_math_int_inner(inner, visited),
            TyKind::FnPtr(sig) => {
                sig.skip_binder
                    .inputs
                    .iter()
                    .any(|t| self.ty_contains_math_int_inner(t, visited))
                    || self.ty_contains_math_int_inner(&sig.skip_binder.output, visited)
            }
            TyKind::Literal(_)
            | TyKind::Never
            | TyKind::TypeVar(_)
            | TyKind::TraitType(..)
            | TyKind::DynTrait(_)
            | TyKind::FnDef(_)
            | TyKind::Error(_) => false,
        }
    }

    /// Returns `true` if `func_decl_id` is an inherent or trait impl method belonging to
    /// `trust2_contract::math::Int`.
    pub(super) fn is_math_int_func_decl(&self, func_decl_id: FunDeclId) -> bool {
        let name = &self.crate_.fun_decls[func_decl_id].item_meta.name.name;
        if name.len() < 2 {
            return false;
        }
        match &name[name.len() - 2] {
            PathElem::Impl(ImplElem::Ty(ty)) => self.is_math_int_ty_direct(&ty.skip_binder),
            PathElem::Impl(ImplElem::Trait(trait_impl_id)) => {
                let trait_impl = &self.crate_.trait_impls[*trait_impl_id];
                trait_impl
                    .impl_trait
                    .generics
                    .types
                    .first()
                    .is_some_and(|self_ty| self.is_math_int_ty_direct(self_ty))
            }
            _ => false,
        }
    }

    /// Maps a `trust2_contract::math::Int` method or trait impl method to the corresponding
    /// function name in `trust2_contract.math_int.MathInt`.
    pub(super) fn math_int_func_builtin(&self, func_decl_id: FunDeclId) -> Option<&'static str> {
        if !self.is_math_int_func_decl(func_decl_id) {
            return None;
        }
        let func_decl = &self.crate_.fun_decls[func_decl_id];
        let name = &func_decl.item_meta.name.name;
        let PathElem::Ident(method, _) = name.last()? else {
            return None;
        };
        match &name[name.len() - 2] {
            PathElem::Impl(ImplElem::Ty(_)) => match method.as_str() {
                "new" => Some("of_i128"),
                "abs" => Some("abs"),
                "min" => Some("min"),
                "max" => Some("max"),
                "to_i8" => Some("to_i8"),
                "to_i16" => Some("to_i16"),
                "to_i32" => Some("to_i32"),
                "to_i64" => Some("to_i64"),
                "to_i128" => Some("to_i128"),
                "to_u8" => Some("to_u8"),
                "to_u16" => Some("to_u16"),
                "to_u32" => Some("to_u32"),
                "to_u64" => Some("to_u64"),
                "to_u128" => Some("to_u128"),
                _ => None,
            },
            PathElem::Impl(ImplElem::Trait(trait_impl_id)) => {
                let trait_decl_id = self.crate_.trait_impls[*trait_impl_id].impl_trait.id;
                let trait_name = &self.crate_.trait_decls[trait_decl_id].item_meta.name;
                match method.as_str() {
                    "add" if path_matches(trait_name, &["core", "ops", "arith", "Add"]) => {
                        Some("add")
                    }
                    "sub" if path_matches(trait_name, &["core", "ops", "arith", "Sub"]) => {
                        Some("sub")
                    }
                    "mul" if path_matches(trait_name, &["core", "ops", "arith", "Mul"]) => {
                        Some("mul")
                    }
                    "div" if path_matches(trait_name, &["core", "ops", "arith", "Div"]) => {
                        Some("div")
                    }
                    "rem" if path_matches(trait_name, &["core", "ops", "arith", "Rem"]) => {
                        Some("rem")
                    }
                    "neg" if path_matches(trait_name, &["core", "ops", "arith", "Neg"]) => {
                        Some("neg")
                    }
                    "eq" if path_matches(trait_name, &["core", "cmp", "PartialEq"]) => Some("eq"),
                    "ne" if path_matches(trait_name, &["core", "cmp", "PartialEq"]) => Some("ne"),
                    "lt" if path_matches(trait_name, &["core", "cmp", "PartialOrd"]) => Some("lt"),
                    "le" if path_matches(trait_name, &["core", "cmp", "PartialOrd"]) => Some("le"),
                    "gt" if path_matches(trait_name, &["core", "cmp", "PartialOrd"]) => Some("gt"),
                    "ge" if path_matches(trait_name, &["core", "cmp", "PartialOrd"]) => Some("ge"),
                    "clone" if path_matches(trait_name, &["core", "clone", "Clone"]) => Some("id"),
                    "from" if path_matches(trait_name, &["core", "convert", "From"]) => {
                        let input = func_decl.signature.inputs.first()?;
                        match input.kind() {
                            TyKind::Literal(LiteralTy::Int(IntTy::I8)) => Some("of_i8"),
                            TyKind::Literal(LiteralTy::Int(IntTy::I16)) => Some("of_i16"),
                            TyKind::Literal(LiteralTy::Int(IntTy::I32)) => Some("of_i32"),
                            TyKind::Literal(LiteralTy::Int(IntTy::I64)) => Some("of_i64"),
                            TyKind::Literal(LiteralTy::Int(IntTy::I128)) => Some("of_i128"),
                            TyKind::Literal(LiteralTy::UInt(UIntTy::U8)) => Some("of_u8"),
                            TyKind::Literal(LiteralTy::UInt(UIntTy::U16)) => Some("of_u16"),
                            TyKind::Literal(LiteralTy::UInt(UIntTy::U32)) => Some("of_u32"),
                            TyKind::Literal(LiteralTy::UInt(UIntTy::U64)) => Some("of_u64"),
                            TyKind::Literal(LiteralTy::UInt(UIntTy::U128)) => Some("of_u128"),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Returns `true` if `func_decl_id` constructs an `Int` from a machine integer (`Int::new` or
    /// `Int::from`), so constant scalar arguments can be lowered directly to Why3 integer literals.
    pub(super) fn is_math_int_of_machine_int(&self, func_decl_id: FunDeclId) -> bool {
        matches!(
            self.math_int_func_builtin(func_decl_id),
            Some(
                "of_i8"
                    | "of_i16"
                    | "of_i32"
                    | "of_i64"
                    | "of_i128"
                    | "of_u8"
                    | "of_u16"
                    | "of_u32"
                    | "of_u64"
                    | "of_u128"
            )
        )
    }
}
