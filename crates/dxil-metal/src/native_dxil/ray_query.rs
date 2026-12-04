//! DXR 1.1 inline queries. Keep calls in the shared SSA and control-flow
//! emitter. Even a Proceed with a dead result advances mutable traversal state.
//! No query call can be moved or commoned as a pure scalar expression.
use super::{
    bindings::Plan, dxbc, emit, invalid, ir::*, unsupported, Binding, ResourceKind, Result,
};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

mod state;
pub(super) use state::verify_queries;

/// MSL declaration shared by inline queries and ray stages. A D3D TLAS GPU
/// address points at this header. The Metal resource ID is its first word.
/// Index `contributions` by Metal instance ID (the array index), never user ID.
pub const ACCELERATION_STRUCTURE_MSL: &str = include_str!("ray_query/acceleration.metal");

pub(super) fn has_scene(ir: &Shader) -> bool {
    ir.resources
        .iter()
        .any(|r| r.kind == ResourceKind::AccelerationStructure)
}

pub(super) const ALLOCATE: u32 = 178;

// The opcode selects both an exact DXIL declaration and a Metal operation.
// In particular 213 is GeometryIndex for ray stages, outside this family.
#[derive(Clone, Copy)]
enum Query {
    Allocate,
    Trace,
    Proceed,
    Abort,
    CommitTriangle,
    CommitProcedural,
    Scalar(Ty, Getter),
    Vector(u32, Getter),
    Matrix(Getter),
}

// Metal restricts intersection_query to function-local variables. Its name
// is q<ID>. The companion DXR state is v<ID>.
#[derive(Clone, Copy)]
enum Getter {
    Metal(&'static str),
    Saved(&'static str),
    Committed(&'static str, &'static str),
    Derived(&'static str),
}

impl Getter {
    fn read(self, id: Id) -> String {
        match self {
            Self::Metal(method) => format!("q{id}.{method}()"),
            Self::Committed(field, method) => {
                format!("(v{id}.boxes ? v{id}.hit.{field} : q{id}.{method}())")
            }
            Self::Saved(field) => format!("v{id}.{field}"),
            Self::Derived(method) => format!("v{id}.{method}(q{id})"),
        }
    }
}

fn operation(op: u32) -> Option<Query> {
    use Getter::*;
    use Query::*;
    Some(match op {
        ALLOCATE => Allocate,
        179 => Trace,
        180 => Proceed,
        181 => Abort,
        182 => CommitTriangle,
        183 => CommitProcedural,
        184 => Scalar(UINT, Derived("status")),
        185 => Scalar(UINT, Saved("boxes")),
        186 => Matrix(Metal("get_candidate_object_to_world_transform")),
        187 => Matrix(Metal("get_candidate_world_to_object_transform")),
        188 => Matrix(Committed(
            "object_to_world",
            "get_committed_object_to_world_transform",
        )),
        189 => Matrix(Committed(
            "world_to_object",
            "get_committed_world_to_object_transform",
        )),
        190 => Scalar(BOOL, Metal("is_candidate_non_opaque_bounding_box")),
        191 => Scalar(BOOL, Metal("is_candidate_triangle_front_facing")),
        192 => Scalar(
            BOOL,
            Committed("front", "is_committed_triangle_front_facing"),
        ),
        193 => Vector(2, Metal("get_candidate_triangle_barycentric_coord")),
        194 => Vector(
            2,
            Committed("barycentrics", "get_committed_triangle_barycentric_coord"),
        ),
        195 => Scalar(UINT, Saved("flags")),
        196 => Vector(3, Saved("world.origin")),
        197 => Vector(3, Saved("world.direction")),
        198 => Scalar(FLOAT, Saved("world.min_distance")),
        199 => Scalar(FLOAT, Metal("get_candidate_triangle_distance")),
        200 => Scalar(FLOAT, Derived("committed_t")),
        // DXR's InstanceIndex is Metal's instance ID. InstanceID is user data.
        201 => Scalar(UINT, Metal("get_candidate_instance_id")),
        202 => Scalar(UINT, Metal("get_candidate_user_instance_id")),
        203 => Scalar(UINT, Metal("get_candidate_geometry_id")),
        204 => Scalar(UINT, Metal("get_candidate_primitive_id")),
        205 => Vector(3, Metal("get_candidate_ray_origin")),
        206 => Vector(3, Derived("candidate_direction")),
        207 => Scalar(UINT, Committed("index", "get_committed_instance_id")),
        208 => Scalar(UINT, Committed("user_id", "get_committed_user_instance_id")),
        209 => Scalar(UINT, Committed("geometry", "get_committed_geometry_id")),
        210 => Scalar(UINT, Committed("primitive", "get_committed_primitive_id")),
        211 => Vector(3, Committed("origin", "get_committed_ray_origin")),
        212 => Vector(3, Committed("direction", "get_committed_ray_direction")),
        214 => Scalar(UINT, Derived("candidate_contribution")),
        215 => Scalar(UINT, Derived("committed_contribution")),
        _ => return None,
    })
}

pub(super) fn is_opcode(op: u32) -> bool {
    operation(op).is_some()
}

pub(super) fn uses_queries(ir: &Shader) -> bool {
    ir.blocks
        .iter()
        .flat_map(|b| &b.code)
        .any(|i| matches!(i.op, Op::Dx { opcode, .. } if is_opcode(opcode)))
}

pub(super) fn check_profile(
    ir: &Shader,
    p: dxbc::ProgramInfo,
    c: &dxbc::Container<'_>,
    flags: u64,
) -> Result<()> {
    let tier = flags & (1 << 25) != 0;
    let feature = c.feature_flags() & (1 << 20) != 0;
    if (tier || feature)
        && !has_scene(ir)
        && !ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .any(|i| matches!(i.op, Op::Dx { opcode: 179, .. }))
    {
        return Err(unsupported(
            "raytracing tier 1.1 without an acceleration structure declaration or TraceRayInline",
        ));
    }
    if !uses_queries(ir) {
        return Ok(());
    }
    if p.major != 6 || p.minor < 5 || p.dxil_version < 0x105 {
        return Err(invalid(
            "RayQuery requires shader model 6.5 and DXIL 1.5 or later",
        ));
    }
    if !tier {
        return Err(invalid(
            "RayQuery missing the raytracing tier 1.1 shader flag",
        ));
    }
    if c.part(dxbc::FOURCC_SFI0).is_some() && !feature {
        return Err(invalid(
            "RayQuery missing the SFI0 raytracing tier 1.1 requirement",
        ));
    }
    Ok(())
}

pub(super) fn preamble(out: &mut String, ir: &Shader) {
    if uses_queries(ir) {
        traversal_preamble(out);
    }
}

/// The linked DispatchRays kernel and inline RayQuery use the same traversal
/// state, including the different triangle and procedural endpoint rules.
pub(super) fn traversal_preamble(out: &mut String) {
    out.push_str(ACCELERATION_STRUCTURE_MSL);
    out.push_str(include_str!("ray_query/query.metal"));
}

pub(super) fn verify(
    ir: &Shader,
    plan: &mut Plan,
    i: &Inst,
    opcode: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    use Query::*;
    let a = &i.args;
    let op = operation(opcode).ok_or_else(|| unsupported("unknown RayQuery opcode"))?;
    match op {
        Allocate => signature("allocateRayQuery", UINT, &[UINT])?,
        Trace => signature(
            "rayQuery_TraceRayInline",
            Ty::Void,
            &[
                UINT,
                Ty::Handle,
                UINT,
                UINT,
                FLOAT,
                FLOAT,
                FLOAT,
                FLOAT,
                FLOAT,
                FLOAT,
                FLOAT,
                FLOAT,
            ],
        )?,
        Proceed => signature("rayQuery_Proceed.i1", BOOL, &[UINT])?,
        Abort => signature("rayQuery_Abort", Ty::Void, &[UINT])?,
        CommitTriangle => signature("rayQuery_CommitNonOpaqueTriangleHit", Ty::Void, &[UINT])?,
        CommitProcedural => signature(
            "rayQuery_CommitProceduralPrimitiveHit",
            Ty::Void,
            &[UINT, FLOAT],
        )?,
        Scalar(t, _) => {
            let name = match t {
                BOOL => "rayQuery_StateScalar.i1",
                UINT => "rayQuery_StateScalar.i32",
                FLOAT => "rayQuery_StateScalar.f32",
                _ => return Err(invalid("RayQuery scalar type")),
            };
            signature(name, t, &[UINT])?;
        }
        Vector(_, _) => signature("rayQuery_StateVector.f32", FLOAT, &[UINT, BYTE])?,
        Matrix(_) => signature("rayQuery_StateMatrix.f32", FLOAT, &[UINT, UINT, BYTE])?,
    }
    for &id in a {
        ir.defined(id)?;
    }
    let index = |id, count, what| {
        if matches!(ir.value(id)?.data, Data::Result) {
            return Err(unsupported(format!("dynamic RayQuery {what}")));
        }
        let n = ir.uint(id)?;
        if n >= count {
            return Err(invalid(format!("RayQuery {what} {n} outside 0..{count}")));
        }
        Ok(())
    };
    match op {
        Allocate => state::check_flags(
            ir.uint(a[0])
                .map_err(|_| invalid("RayQuery template flags must be constant"))?,
        )?,
        Trace => {
            state::check_ray(ir, &a[4..])?;
            let n = *plan
                .handles
                .get(&a[1])
                .ok_or_else(|| invalid("unresolved or unannotated TraceRayInline scene"))?;
            let r = &mut plan.access[n];
            if r.class != Class::Srv || r.kind != ResourceKind::AccelerationStructure {
                return Err(invalid(
                    "TraceRayInline requires an acceleration structure SRV",
                ));
            }
            r.read = true;
        }
        Vector(width, _) => index(a[1], width, "component")?,
        Matrix(_) => {
            // As with other dynamic indexing, callers must keep a variable
            // row in bounds. This importer requires a constant i8 column.
            if !matches!(ir.value(a[1])?.data, Data::Result) {
                index(a[1], 3, "matrix row")?;
            }
            index(a[2], 4, "matrix column")?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn emit(s: &mut String, ir: &Shader, plan: &Plan, i: &Inst, opcode: u32) -> Result<()> {
    use Query::*;
    let a = &i.args;
    let v = |n: usize| emit::value(ir, a[n]);
    let id = a[0];
    let expr = match operation(opcode).ok_or_else(|| unsupported("unknown RayQuery opcode"))? {
        // Storage is per invocation, declared at function scope alongside SSA
        // values. Every Trace reinitializes it, including on loop back edges.
        Allocate => return Ok(()),
        Trace => {
            let r = &plan.access[plan.handles[&a[1]]];
            let address =
                match r.binding {
                    Binding::Root { offset } => format!(
                        "reinterpret_cast<constant PFAddress*>(root + {})->data",
                        offset / 4
                    ),
                    Binding::Table { .. } | Binding::Heap { .. } => {
                        format!("{}.data", emit::table(r, "PFBuffer")?)
                    }
                    _ => return Err(unsupported(
                        "RayQuery requires a root, descriptor table or direct heap acceleration structure SRV",
                    )),
                };
            format!("v{id}.trace(reinterpret_cast<const device PFAccelerationStructure*>({address}), {}, {}, metal::raytracing::ray(float3({}, {}, {}), float3({}, {}, {}), {}, {}))",
                v(2)?, v(3)?, v(4)?, v(5)?, v(6)?, v(8)?, v(9)?, v(10)?, v(7)?, v(11)?)
        }
        Proceed => format!("v{id}.proceed(q{id})"),
        Abort => format!("v{id}.abort_search()"),
        CommitTriangle => format!("v{id}.commit_triangle(q{id})"),
        CommitProcedural => format!("v{id}.commit_procedural(q{id}, {})", v(1)?),
        Scalar(_, field) => field.read(id),
        Vector(_, field) => format!("{}[{}]", field.read(id), ir.uint(a[1])?),
        // DXIL supplies row then column. Metal float4x3 is column-major.
        Matrix(field) => format!("{}[{}][{}]", field.read(id), ir.uint(a[2])?, v(1)?),
    };
    s.push_str("  ");
    if let Some(id) = i.result {
        write!(s, "v{id} = ").unwrap();
    }
    writeln!(s, "{expr};").unwrap();
    Ok(())
}

#[cfg(test)]
mod tests;
