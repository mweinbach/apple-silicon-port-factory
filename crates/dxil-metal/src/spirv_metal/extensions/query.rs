//! Inline SPV_KHR_ray_query for native Metal stages.
//!
//! Naga's SPIR-V reader has no ray-query instructions. Carry them through
//! import as **calls**, including Proceed when its result is unused. This
//! keeps the original sequencing, branches, loops, argument types, resource
//! usage and barriers. Emission binds these compiler intrinsics to the shared
//! hardware traversal, with separate storage for every query object.
//!
//! The consumer must implement [REQUIREMENT]. No MoltenVK descriptor is
//! interchangeable with the acceleration structure record described here.

use super::{Extension, ExtensionOutput};
use crate::spirv_metal::{spv::instructions, unsupported};
use crate::Error;
use spirv::Op;
use std::collections::BTreeMap;

mod abi;
mod emit;
mod import;

pub use abi::*;
pub(super) use import::lower;

fn invalid(why: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPIR-V ray query: {why}"))
}

const STATE: &str = "pfvkqState";
const HEADER: &str = "pfvkqHeader";
const HANDLE: &str = "pfvkqHandle";

// The two SPIR-V intersection selectors have *different* type enumerants.
// Resolve the constant selector during import. Never speculatively read
// candidate fields for a miss, or triangle fields for a generated hit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Intrinsic {
    Load(u32), // original descriptor variable
    Address,
    Query(Op, bool), // true selects the committed intersection
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Shape {
    Void,
    Bool,
    Int,
    F32,
    Vec2,
    Vec3,
    Mat4x3,
    Handle,
    QueryPtr,
    Address,
}

impl Shape {
    fn accepts(self, m: &naga::Module, ty: naga::Handle<naga::Type>) -> bool {
        use naga::{Scalar as S, TypeInner as T, VectorSize as V};
        let t = &m.types[ty];
        match (self, &t.inner) {
            (Self::Bool, T::Scalar(S::BOOL))
            | (Self::Int, T::Scalar(S::I32 | S::U32))
            | (Self::F32, T::Scalar(S::F32))
            | (
                Self::Vec2,
                T::Vector {
                    size: V::Bi,
                    scalar: S::F32,
                },
            )
            | (
                Self::Vec3,
                T::Vector {
                    size: V::Tri,
                    scalar: S::F32,
                },
            )
            | (
                Self::Mat4x3,
                T::Matrix {
                    columns: V::Quad,
                    rows: V::Tri,
                    scalar: S::F32,
                },
            )
            | (
                Self::Address,
                T::Scalar(S::U64)
                | T::Vector {
                    size: V::Bi,
                    scalar: S::U32,
                },
            ) => true,
            (Self::Handle, T::Struct { .. }) => t.name.as_deref() == Some(HANDLE),
            (
                Self::QueryPtr,
                T::Pointer {
                    base,
                    space: naga::AddressSpace::Private | naga::AddressSpace::Function,
                },
            ) => m.types[*base].name.as_deref() == Some(STATE),
            _ => false,
        }
    }
}

/// Signature after removing a checked, constant Intersection operand.
fn signature(op: Op) -> Option<(Shape, &'static [Shape], bool)> {
    use Op::*;
    use Shape::*;
    Some(match op {
        RayQueryInitializeKHR => (
            Void,
            &[QueryPtr, Handle, Int, Int, Vec3, F32, Vec3, F32],
            false,
        ),
        RayQueryGenerateIntersectionKHR => (Void, &[QueryPtr, F32], false),
        RayQueryConfirmIntersectionKHR | RayQueryTerminateKHR => (Void, &[QueryPtr], false),
        RayQueryProceedKHR | RayQueryGetIntersectionCandidateAABBOpaqueKHR => {
            (Bool, &[QueryPtr], false)
        }
        RayQueryGetRayTMinKHR => (F32, &[QueryPtr], false),
        RayQueryGetRayFlagsKHR => (Int, &[QueryPtr], false),
        RayQueryGetWorldRayOriginKHR | RayQueryGetWorldRayDirectionKHR => {
            (Vec3, &[QueryPtr], false)
        }
        RayQueryGetIntersectionTypeKHR
        | RayQueryGetIntersectionInstanceIdKHR
        | RayQueryGetIntersectionInstanceCustomIndexKHR
        | RayQueryGetIntersectionInstanceShaderBindingTableRecordOffsetKHR
        | RayQueryGetIntersectionGeometryIndexKHR
        | RayQueryGetIntersectionPrimitiveIndexKHR => (Int, &[QueryPtr], true),
        RayQueryGetIntersectionTKHR => (F32, &[QueryPtr], true),
        RayQueryGetIntersectionFrontFaceKHR => (Bool, &[QueryPtr], true),
        RayQueryGetIntersectionBarycentricsKHR => (Vec2, &[QueryPtr], true),
        RayQueryGetIntersectionObjectRayDirectionKHR
        | RayQueryGetIntersectionObjectRayOriginKHR => (Vec3, &[QueryPtr], true),
        RayQueryGetIntersectionObjectToWorldKHR | RayQueryGetIntersectionWorldToObjectKHR => {
            (Mat4x3, &[QueryPtr], true)
        }
        _ => return None,
    })
}

#[derive(Default)]
struct Queries {
    functions: BTreeMap<String, Intrinsic>,
    descriptors: BTreeMap<u32, (u32, u32)>,
}

impl Extension for Queries {
    fn after_import(&self, module: &mut naga::Module) -> Result<(), Error> {
        let mut remaining = self.functions.clone();
        for (_, f) in module.functions.iter() {
            let Some(name) = f.name.as_ref().filter(|s| s.starts_with("pfvkqF")) else {
                continue;
            };
            let op = remaining
                .remove(name)
                .ok_or_else(|| invalid("unknown or duplicate query intrinsic"))?;
            let (ret, args): (_, &[Shape]) = match op {
                Intrinsic::Load(_) => (Shape::Handle, &[]),
                Intrinsic::Address => (Shape::Handle, &[Shape::Address]),
                Intrinsic::Query(op, _) => {
                    let (ret, args, _) = signature(op).unwrap();
                    (ret, args)
                }
            };
            if !f
                .result
                .as_ref()
                .map_or(ret == Shape::Void, |r| ret.accepts(module, r.ty))
                || f.arguments.len() != args.len()
                || !args
                    .iter()
                    .zip(&f.arguments)
                    .all(|(shape, a)| shape.accepts(module, a.ty))
            {
                return Err(invalid(format!("wrong operand or result type for {op:?}")));
            }
        }
        if !remaining.is_empty() {
            return Err(invalid("missing intrinsic after import"));
        }
        Ok(())
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        emit::finish(self, out)
    }
}

#[cfg(test)]
mod tests;
