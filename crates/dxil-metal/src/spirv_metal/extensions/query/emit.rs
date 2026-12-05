//! Resolve the typed calls in the pinned writer's output. Only declarations
//! in the reserved namespace may be edited. Match each one to the selected
//! IR, check its complete signature and reject any shape drift.

use super::*;
use crate::spirv_metal::{MetalBindingType, MetalSlot, ResourceAccess, ShaderCapabilities};
use crate::ResourceType;
use std::fmt::Write;

fn preamble() -> String {
    // Apple module imports must be at global scope. Keep the shared runtime
    // declarations in our reserved namespace, away from source identifiers.
    let header = crate::native_dxil::ACCELERATION_STRUCTURE_MSL;
    let mut src = String::new();
    for line in header.lines().filter(|s| s.starts_with("#include ")) {
        writeln!(src, "{line}").unwrap();
    }
    src.push_str("namespace pfvkq {\nusing namespace metal;\n");
    for line in header.lines().filter(|s| !s.starts_with("#include ")) {
        writeln!(src, "{line}").unwrap();
    }
    src.push_str(include_str!("../../../native_dxil/ray_query/query.metal"));
    src.push_str(include_str!("inline.metal"));
    src.push_str("\n}\n");
    src
}

fn operation(op: Op, committed: bool, args: &[String]) -> Result<String, Error> {
    use Op::*;
    let mut s = std::string::String::new();
    let hit = |candidate: &str, saved: &str, metal: &str| {
        if committed {
            format!("(r.boxes ? r.hit.{saved} : q.{metal}())")
        } else {
            candidate.to_owned()
        }
    };
    let expr = match op {
        RayQueryInitializeKHR => {
            writeln!(s, "    {}.initialize({}.address, uint({}), uint({}), metal::raytracing::ray({}, {}, {}, {}));",
                args[0], args[1], args[2], args[3], args[4], args[6], args[5], args[7]).unwrap();
            return Ok(s);
        }
        RayQueryProceedKHR => return Ok(format!("    return {}.proceed();\n", args[0])),
        RayQueryTerminateKHR => return Ok(format!("    {}.state.abort_search();\n", args[0])),
        RayQueryConfirmIntersectionKHR => {
            return Ok(format!(
                "    {}.state.commit_triangle(*{}.query);\n",
                args[0], args[0]
            ))
        }
        RayQueryGenerateIntersectionKHR => {
            return Ok(format!("    {}.generate({});\n", args[0], args[1]))
        }
        RayQueryGetIntersectionTypeKHR if committed => "r.status(q)".into(),
        RayQueryGetIntersectionTypeKHR => "uint(r.boxes)".into(),
        RayQueryGetRayTMinKHR => "r.world.min_distance".into(),
        RayQueryGetRayFlagsKHR => "r.flags".into(),
        RayQueryGetWorldRayOriginKHR => "r.world.origin".into(),
        RayQueryGetWorldRayDirectionKHR => "r.world.direction".into(),
        RayQueryGetIntersectionTKHR if committed => "r.committed_t(q)".into(),
        RayQueryGetIntersectionTKHR => "q.get_candidate_triangle_distance()".into(),
        RayQueryGetIntersectionInstanceShaderBindingTableRecordOffsetKHR if committed => {
            "r.committed_contribution(q)".into()
        }
        RayQueryGetIntersectionInstanceShaderBindingTableRecordOffsetKHR => {
            "r.candidate_contribution(q)".into()
        }
        RayQueryGetIntersectionCandidateAABBOpaqueKHR => {
            "!q.is_candidate_non_opaque_bounding_box()".into()
        }
        RayQueryGetIntersectionInstanceIdKHR => hit(
            "q.get_candidate_instance_id()",
            "index",
            "get_committed_instance_id",
        ),
        RayQueryGetIntersectionInstanceCustomIndexKHR => hit(
            "q.get_candidate_user_instance_id()",
            "user_id",
            "get_committed_user_instance_id",
        ),
        RayQueryGetIntersectionGeometryIndexKHR => hit(
            "q.get_candidate_geometry_id()",
            "geometry",
            "get_committed_geometry_id",
        ),
        RayQueryGetIntersectionPrimitiveIndexKHR => hit(
            "q.get_candidate_primitive_id()",
            "primitive",
            "get_committed_primitive_id",
        ),
        RayQueryGetIntersectionBarycentricsKHR => hit(
            "q.get_candidate_triangle_barycentric_coord()",
            "barycentrics",
            "get_committed_triangle_barycentric_coord",
        ),
        RayQueryGetIntersectionFrontFaceKHR => hit(
            "q.is_candidate_triangle_front_facing()",
            "front",
            "is_committed_triangle_front_facing",
        ),
        RayQueryGetIntersectionObjectRayOriginKHR => hit(
            "q.get_candidate_ray_origin()",
            "origin",
            "get_committed_ray_origin",
        ),
        RayQueryGetIntersectionObjectRayDirectionKHR => hit(
            "r.candidate_direction(q)",
            "direction",
            "get_committed_ray_direction",
        ),
        RayQueryGetIntersectionObjectToWorldKHR => hit(
            "q.get_candidate_object_to_world_transform()",
            "object_to_world",
            "get_committed_object_to_world_transform",
        ),
        RayQueryGetIntersectionWorldToObjectKHR => hit(
            "q.get_candidate_world_to_object_transform()",
            "world_to_object",
            "get_committed_world_to_object_transform",
        ),
        _ => return Err(unsupported(format!("missing Metal query operation {op:?}"))),
    };
    writeln!(
        s,
        "    thread auto& r = {}.state;\n    thread auto& q = *{}.query;\n    return {expr};",
        args[0], args[0]
    )
    .unwrap();
    Ok(s)
}

fn drift(what: &str) -> Error {
    unsupported(format!(
        "unrecognized or ambiguous Metal ray query declaration {what}"
    ))
}

fn replace(src: &mut String, old: &str, new: &str, what: &str) -> Result<(), Error> {
    let mut hits = src.match_indices(old);
    let Some((at, _)) = hits.next() else {
        return Err(drift(what));
    };
    if hits.next().is_some() {
        return Err(drift(what));
    }
    src.replace_range(at..at + old.len(), new);
    Ok(())
}

fn ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn spelling(m: &naga::Module, ty: naga::Handle<naga::Type>) -> Result<&str, Error> {
    use naga::{Scalar as S, TypeInner as T, VectorSize as V};
    let t = &m.types[ty];
    Ok(match t.inner {
        T::Pointer { .. } if Shape::QueryPtr.accepts(m, ty) => "thread pfvkqState&",
        T::Struct { .. } if Shape::Handle.accepts(m, ty) => HANDLE,
        T::Scalar(S::BOOL) => "bool",
        T::Scalar(S::I32) => "int",
        T::Scalar(S::U32) => "uint",
        T::Scalar(S::U64) => "ulong",
        T::Scalar(S::F32) => "float",
        T::Vector {
            size: V::Bi,
            scalar: S::U32,
        } => "metal::uint2",
        T::Vector {
            size: V::Bi,
            scalar: S::F32,
        } => "metal::float2",
        T::Vector {
            size: V::Tri,
            scalar: S::F32,
        } => "metal::float3",
        T::Matrix {
            columns: V::Quad,
            rows: V::Tri,
            scalar: S::F32,
        } => "metal::float4x3",
        _ => return Err(drift("operand type")),
    })
}

// A descriptor intrinsic reads exactly one checked original binding. Naga
// passes that global as a trailing reference. Check its entire load and
// return, including use of the same temporary, before returning its address.
fn descriptor_load(src: &mut String, name: &str) -> Result<(), Error> {
    let prefix = format!("\npfvkqHandle {name}(\n    device pfvkqHeader const& ");
    let tail = src.split_once(&prefix).ok_or_else(|| drift(name))?.1;
    let (global, tail) = tail
        .split_once("\n) {\n    pfvkqHeader ")
        .ok_or_else(|| drift(name))?;
    let (tmp, _) = tail.split_once(" = ").ok_or_else(|| drift(name))?;
    if !ident(global) || !ident(tmp) {
        return Err(drift(name));
    }
    let signature = format!("{prefix}{global}\n) {{\n");
    let old = format!("{signature}    pfvkqHeader {tmp} = {global};\n    return pfvkqHandle {{{tmp}.member}};\n}}\n");
    let new = format!("{signature}    return pfvkqHandle {{&{global}}};\n}}\n");
    replace(src, &old, &new, name)
}

fn define(
    src: &mut String,
    m: &naga::Module,
    f: &naga::Function,
    op: Intrinsic,
) -> Result<(), Error> {
    let name = f.name.as_deref().ok_or_else(|| drift("function"))?;
    if let Intrinsic::Load(_) = op {
        return descriptor_load(src, name);
    }
    let ret = f
        .result
        .as_ref()
        .map(|r| spelling(m, r.ty))
        .transpose()?
        .unwrap_or("void");
    let mut args = Vec::new();
    let mut params = Vec::new();
    for a in &f.arguments {
        let arg = a
            .name
            .as_ref()
            .filter(|s| ident(s))
            .ok_or_else(|| drift(name))?;
        params.push(format!("    {} {arg}", spelling(m, a.ty)?));
        args.push(arg.clone());
    }
    let signature = format!("\n{ret} {name}(\n{}\n) {{\n", params.join(",\n"));
    let body = match op {
        Intrinsic::Load(_) => unreachable!(),
        Intrinsic::Address => format!("    return pfvkqHandle {{reinterpret_cast<const device pfvkq::PFAccelerationStructure*>(as_type<ulong>({}))}};\n", args[0]),
        Intrinsic::Query(op, committed) => operation(op, committed, &args)?,
    };
    replace(
        src,
        &format!("{signature}}}\n"),
        &format!("{signature}{body}}}\n"),
        name,
    )
}

// MSL 2.17.8 forbids copying an intersection_query or embedding one in a
// struct. Give every Function variable and active per-invocation Private
// variable its own local object. A thread pointer follows the original
// query reference across ordinary function calls.
fn allocate(
    src: &mut String,
    m: &naga::Module,
    ty: naga::Handle<naga::Type>,
    name: Option<&str>,
) -> Result<(), Error> {
    let t = &m.types[ty];
    let Some(kind) = t.name.as_deref() else {
        return Ok(());
    };
    if kind != STATE && !kind.starts_with("pfvkqArray") {
        return Ok(());
    }
    let v = name
        .filter(|s| ident(s) && s.starts_with("pfvkqV"))
        .ok_or_else(|| drift("query variable"))?;
    let storage = if kind == STATE {
        format!("\n    pfvkq::PFIntersectionQuery {v}Traversal;\n    pfvkqState {v};\n    {v}.query = &{v}Traversal;\n")
    } else {
        let naga::TypeInner::Array {
            base,
            size: naga::ArraySize::Constant(n),
            ..
        } = t.inner
        else {
            return Err(drift(kind));
        };
        let decl = format!("\nstruct {kind} {{\n    pfvkqState inner[{n}];\n}};\n");
        if m.types[base].name.as_deref() != Some(STATE) || src.matches(&decl).count() != 1 {
            return Err(drift(kind));
        }
        // Keep Naga's dynamic indexing of state. The corresponding Metal
        // objects have to be a separate local array (MSL section 2.17.8).
        format!("\n    pfvkq::PFIntersectionQuery {v}Traversal[{n}];\n    {kind} {v};\n    for (uint pfvkqI = 0; pfvkqI < {n}u; ++pfvkqI) {v}.inner[pfvkqI].query = &{v}Traversal[pfvkqI];\n")
    };
    replace(src, &format!("\n    {kind} {v} = {{}};\n"), &storage, v)
}

pub(super) fn finish(queries: &Queries, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
    if out.msl.naga_lang_version < (2, 4)
        || !out
            .options
            .effective_capabilities()
            .contains(ShaderCapabilities::RAY_QUERY)
    {
        return Err(unsupported(
            "inline ray queries require MSL 2.4 and RAY_QUERY",
        ));
    }
    let m = out.prepared.module();
    let info = out.prepared.info();
    let active = info.get_entry_point(0);
    let src = &mut *out.msl_source;
    let mut contract = Requirements {
        descriptors: Vec::new(),
        device_addresses: false,
        reads_sbt_offset: false,
        ray_tracing_from_render: m.entry_points[0].stage != naga::ShaderStage::Compute,
        layout: Layout::StaticTlas,
    };
    for (_, t) in m.types.iter() {
        match t.name.as_deref() {
            Some(STATE) => replace(src, "\nstruct pfvkqState {\n    uint member;\n};\n",
                "\nusing pfvkqState = pfvkq::QueryState;\n", STATE)?,
            Some(HANDLE) => replace(src, "\nstruct pfvkqHandle {\n    metal::uint4 member;\n};\n",
                "\nstruct pfvkqHandle { const device pfvkq::PFAccelerationStructure* address; };\n", HANDLE)?,
            Some(HEADER) => replace(src, "\nstruct pfvkqHeader {\n    metal::uint4 member;\n    metal::uint4 member_1;\n    metal::uint4 member_2;\n    metal::uint4 member_3;\n};\n",
                "\nusing pfvkqHeader = pfvkq::PFAccelerationStructure;\n", HEADER)?,
            _ => {}
        }
    }
    for (h, f) in m.functions.iter() {
        let Some(&op) = f.name.as_ref().and_then(|n| queries.functions.get(n)) else {
            continue;
        };
        match op {
            Intrinsic::Load(id) => {
                let &(set, binding) = queries
                    .descriptors
                    .get(&id)
                    .ok_or_else(|| drift("descriptor identity"))?;
                let mut used = m
                    .global_variables
                    .iter()
                    .filter(|(g, _)| !info[h][*g].is_empty());
                let Some((g, var)) = used.next() else {
                    return Err(drift("descriptor use"));
                };
                let rb = var.binding.map(|rb| out.prepared.original_binding(rb));
                if used.next().is_some()
                    || info[h][g] != ResourceAccess::READ
                    || m.types[var.ty].name.as_deref() != Some(HEADER)
                    || rb
                        != Some(naga::ResourceBinding {
                            group: set,
                            binding,
                        })
                {
                    return Err(drift("descriptor identity"));
                }
                if !active[g].is_empty() {
                    let mut found = out
                        .bindings
                        .resources
                        .iter()
                        .filter(|r| (r.source.space, r.source.slot) == (set, binding));
                    let r = found.next().ok_or_else(|| drift("active descriptor"))?;
                    let MetalSlot::Buffer(buffer) = r.slot else {
                        return Err(drift("descriptor slot"));
                    };
                    if found.next().is_some()
                        || r.ty != MetalBindingType::Buffer
                        || r.combined
                        || r.source.resource_type != ResourceType::Srv
                        || r.source.size_bytes != HEADER_BYTES as u64
                        || r.alignment != HEADER_ALIGNMENT
                        || r.access != ResourceAccess::READ
                    {
                        return Err(drift("read-only 64-byte TLAS header"));
                    }
                    contract.descriptors.push(Descriptor {
                        set,
                        binding,
                        buffer,
                    });
                }
            }
            Intrinsic::Address => contract.device_addresses = true,
            Intrinsic::Query(
                Op::RayQueryGetIntersectionInstanceShaderBindingTableRecordOffsetKHR,
                _,
            ) => contract.reads_sbt_offset = true,
            _ => {}
        }
        define(src, m, f, op)?;
    }
    for (_, f) in m.functions.iter() {
        for (_, v) in f.local_variables.iter() {
            allocate(src, m, v.ty, v.name.as_deref())?;
        }
    }
    for (h, g) in m.global_variables.iter() {
        if !active[h].is_empty() {
            allocate(src, m, g.ty, g.name.as_deref())?;
        }
    }
    contract.descriptors.sort_by_key(|d| (d.set, d.binding));
    out.requirements.insert(
        REQUIREMENT.into(),
        serde_json::to_string(&contract).map_err(invalid)?,
    );
    src.insert_str(0, &preamble());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_resolution_needs_one_exact_definition_and_the_correct_load() {
        let source="\npfvkqHandle pfvkqF1x(\n    device pfvkqHeader const& scene\n) {\n    pfvkqHeader tmp = scene;\n    return pfvkqHandle {tmp.member};\n}\n";
        for mut bad in [
            source.repeat(2),
            source.replace("tmp.member", "other.member"),
            source.replace(" = scene;", " = other;"),
            source.replace("device ", "constant "),
            source.replace("tmp = scene;", "tmp = scene;\n    mutate();"),
        ] {
            let before = bad.clone();
            assert!(descriptor_load(&mut bad, "pfvkqF1x").is_err());
            assert_eq!(bad, before);
        }
        let mut valid = source.to_owned();
        descriptor_load(&mut valid, "pfvkqF1x").unwrap();
        assert!(valid.contains("return pfvkqHandle {&scene};"));
    }
}
