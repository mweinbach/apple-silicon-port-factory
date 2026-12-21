//! Wrap checked SM5 `SHEX` hull, domain, vertex and geometry register bodies
//! in the exact same linked Metal tessellation ABI used by `native_dxil`.
use super::super::{arrays, graphics::SignatureRow};
use super::{codegen, signature, Hull, Interface, Layout, Phase, CONTROL_ROWS};
use super::{DOMAIN_ENTRY, GEOMETRY_ENTRY, VERTEX_ENTRY};
use crate::native_dxbc::{
    registers::{PhaseKind, Program},
    Error::{self, Invalid, Unsupported},
    Scalar, SignatureElement as Row,
};
use crate::signature::SignatureKind;
use crate::{DescriptorRangeType, StageInfo};
use std::fmt::Write;

fn convert(e: crate::native_dxil::Error) -> Error {
    if e.is_unsupported() {
        Unsupported(e.to_string())
    } else {
        Invalid(e.to_string())
    }
}

fn reject_counters(p: &Program) -> Result<(), Error> {
    if p.bindings()
        .iter()
        .any(|b| b.class == DescriptorRangeType::Uav && b.counter)
    {
        return Err(Unsupported("UAV counter in a linked tessellation stage".into()));
    }
    Ok(())
}

fn rows_from_elements(
    elems: &[Row],
    domain: u32,
    patch: bool,
) -> Result<Vec<SignatureRow>, Error> {
    let mut out = Vec::with_capacity(elems.len());
    for (i, f) in elems.iter().enumerate() {
        // vPrim stands outside the physical register file.
        if !patch && f.register == u32::MAX && f.semantic_name.eq_ignore_ascii_case("SV_PrimitiveID")
        {
            continue;
        }
        let shifted = f.mask >> f.mask.trailing_zeros();
        if f.register >= 32 || !matches!(shifted, 1 | 3 | 7 | 15) {
            return Err(Unsupported(format!("tessellation register {f:?}")));
        }
        let name = f.semantic_name.to_ascii_uppercase();
        let kind = match (patch, f.system_value, name.as_str(), domain) {
            (_, 0, n, _) if !n.starts_with("SV_") => 0,
            (false, 1, "SV_POSITION", _) => 3,
            (false, 4, "SV_RENDERTARGETARRAYINDEX", _) => 4,
            (false, 5, "SV_VIEWPORTARRAYINDEX", _) => 5,
            (true, 11, "SV_TESSFACTOR", 3)
            | (true, 13, "SV_TESSFACTOR", 2)
            | (true, 15, "SV_TESSFACTOR", 1)
            | (true, 16, "SV_TESSFACTOR", 1) => {
                if domain == 1 && f.semantic_index < 2 && f.system_value != 16 - f.semantic_index {
                    return Err(Invalid(format!(
                        "isoline SV_TessFactor[{}] expects system value {}, got {}",
                        f.semantic_index,
                        16 - f.semantic_index,
                        f.system_value
                    )));
                }
                25
            }
            (true, 12, "SV_INSIDETESSFACTOR", 3) | (true, 14, "SV_INSIDETESSFACTOR", 2) => 26,
            _ => return Err(Unsupported(format!("tessellation semantic {f:?}"))),
        };
        let component = match f.scalar {
            Scalar::Int => 4,
            Scalar::Uint => 5,
            Scalar::Float => 9,
        };
        out.push(SignatureRow {
            id: i as u32,
            row: 0,
            name,
            index: f.semantic_index,
            component,
            kind,
            interpolation: f.interpolation,
            width: f.mask.count_ones(),
            register: f.register,
            column: f.mask.trailing_zeros(),
            stream: 0,
            dynamic_mask: 0,
        });
    }
    Ok(out)
}

pub(crate) fn legacy_vertex(p: &Program, entry: &str) -> Result<(String, StageInfo), Error> {
    if entry != VERTEX_ENTRY {
        return Err(Unsupported(format!(
            "unsupported tessellation vertex entry {entry:?}"
        )));
    }
    let (mut s, info) = super::super::geometry::legacy_body(p)?;
    writeln!(
        s,
        r#"
extern "C" [[visible]] PFRegisters {VERTEX_ENTRY}(constant uint* root,
        constant ulong* pf_resources, constant ulong* pf_samplers, constant PFVertexInputs& ia,
        uint vertexID, uint instanceID, uint base, uint first) {{
    (void)pf_resources; (void)pf_samplers;
    return pf_run_vertex(root, ia, vertexID, instanceID, base, first);
}}
"#
    )
    .unwrap();
    Ok((s, info))
}

pub(crate) fn legacy_geometry(p: &Program, entry: &str) -> Result<(String, StageInfo), Error> {
    if entry != GEOMETRY_ENTRY {
        return Err(Unsupported(format!(
            "unsupported tessellation geometry entry {entry:?}"
        )));
    }
    let (mut s, info) = super::super::geometry::legacy_body(p)?;
    let routed = super::super::geometry::routed(&info);
    codegen::payload_body(&mut s, Layout::Full, None);
    s.push_str(
        &include_str!("geometry.metal")
            .replace("PF_HEAPS", &arrays::linked_parameters())
            .replace("PF_ARGS", "root")
            .replace("PF_DRAW", if routed { codegen::ROUTE_DRAW } else { "" })
            .replace(
                "PF_LIMITS",
                if routed {
                    ", uint2(pf_draw[14], pf_draw[15])"
                } else {
                    ""
                },
            )
            .replace("PF_DOMAIN", DOMAIN_ENTRY)
            .replace("PF_GEOMETRY", GEOMETRY_ENTRY),
    );
    Ok((s, info))
}

pub(crate) fn legacy_hull(p: &Program, entry: &str) -> Result<(String, StageInfo), Error> {
    let layout = Layout::from_stage(true, entry)
        .ok_or_else(|| Unsupported(format!("unsupported legacy hull entry {entry:?}")))?;
    reject_counters(p)?;
    let info_t = p
        .tessellation()
        .ok_or_else(|| Invalid("missing hull tessellation declarations".into()))?;
    let hull = Hull {
        patch: 0,
        outputs: info_t.outputs,
        partition: info_t.partition,
        topology: info_t.topology,
        limit: info_t.limit,
    };
    let iface = Interface {
        phase: Phase::Hull(hull),
        domain: info_t.domain,
        inputs: info_t.inputs,
        input: rows_from_elements(p.inputs(), info_t.domain, false)?,
        output: rows_from_elements(p.outputs(), info_t.domain, false)?,
        patch: rows_from_elements(p.patch_constants(), info_t.domain, true)?,
    };
    iface
        .validate(&iface.input, SignatureKind::Input)
        .map_err(convert)?;
    iface
        .validate(&iface.output, SignatureKind::Output)
        .map_err(convert)?;
    let factors = iface
        .validate(&iface.patch, SignatureKind::PatchConstant)
        .map_err(convert)?;
    let expected = match info_t.domain {
        1 => 0b11,
        2 => 0b1_0111,
        _ => 0b11_1111,
    };
    if factors != expected {
        return Err(Invalid(format!(
            "incomplete domain {} tessellation factors {factors:#x}",
            info_t.domain
        )));
    }
    let stride = signature::rows(&iface.output);
    let input_rows = signature::rows(&iface.input);
    let patch_rows = signature::rows(&iface.patch);
    let tpp = info_t.inputs.max(info_t.outputs);
    if stride * info_t.outputs > layout.rows()
        || patch_rows > layout.const_rows()
        || tpp > layout.max_tpp()
        || (layout.triangles_only() && !matches!(info_t.topology, 3 | 4))
    {
        return Err(if layout == Layout::Full && stride * info_t.outputs > CONTROL_ROWS {
            Unsupported("hull control points exceed Metal object payload".into())
        } else {
            Invalid("hull output exceeds linked tessellation layout".into())
        });
    }

    let mut s = String::from("#include <metal_stdlib>\nusing namespace metal;\n");
    codegen::payload(&mut s, layout, None);
    s.push_str(super::super::geometry::VERTEX_FETCH_MSL);
    s.push_str(include_str!("draw.metal"));
    let multi = layout.patches() > 1;
    for (name, n) in [
        ("Inputs", info_t.inputs),
        ("Outputs", info_t.outputs),
        ("Stride", stride),
        ("InputRows", input_rows),
        ("OutputRows", (stride * info_t.outputs).max(1)),
        ("PatchRows", patch_rows),
    ] {
        writeln!(s, "constant constexpr uint pf{name} = {n}u;").unwrap();
    }
    let in_ty = if multi {
        writeln!(s, "constant constexpr uint pfTpp = {tpp}u;").unwrap();
        writeln!(s, "struct PFInRegs {{ uint4 row[{}u]; }};", input_rows.max(1)).unwrap();
        "PFInRegs"
    } else {
        "PFRegisters"
    };
    let in_limit = if multi { input_rows.max(1) } else { 32 };
    writeln!(
        s,
        r#"
[[maybe_unused]] inline uint4 pf_vicp(threadgroup const {in_ty}* in, uint cp, uint reg) {{
    return cp < pfInputs && reg < {in_limit}u ? in[cp].row[reg] : uint4(0u);
}}
[[maybe_unused]] inline uint4 pf_vocp(threadgroup const uint4* out, uint cp, uint reg) {{
    return cp < pfOutputs && reg < pfStride ? out[cp * pfStride + reg] : uint4(0u);
}}
[[maybe_unused]] inline uint4 pf_vpc(thread const PFRegisters& c, uint reg) {{
    return reg < 32u ? c.row[reg] : uint4(0u);
}}"#
    )
    .unwrap();

    let mut prelude_emitted = false;
    let mut cp_body = None;
    let mut patch_calls = String::new();
    let mut phase_fns = String::new();
    for idx in 0..p.phase_count() {
        let (kind, instances) = p.phase_meta(idx);
        match kind {
            PhaseKind::ControlPoint => {
                let mut pack = String::from("PFRegisters pf_res = {};\n");
                let mut packed = 0u32;
                for f in p.outputs() {
                    if f.register < 32 && packed & (1 << f.register) == 0 {
                        writeln!(pack, "pf_res.row[{}] = o{};", f.register, f.register).unwrap();
                        packed |= 1 << f.register;
                    }
                }
                pack.push_str("return pf_res;");
                let src = p.emit_phase(idx, "", &pack, false)?;
                if !prelude_emitted {
                    s.push_str(&src.prelude);
                    prelude_emitted = true;
                }
                cp_body = Some(src.body);
            }
            PhaseKind::Fork | PhaseKind::Join => {
                let src = p.emit_phase(idx, "", "return;", true)?;
                if !prelude_emitted {
                    s.push_str(&src.prelude);
                    prelude_emitted = true;
                }
                let id_var = if kind == PhaseKind::Fork {
                    "forkInstanceID"
                } else {
                    "joinInstanceID"
                };
                writeln!(
                    phase_fns,
                    "inline void pf_hs_phase_{idx}(constant uint* root, threadgroup const {in_ty}* pf_icp, threadgroup const uint4* pf_ocp, thread const PFRegisters& pf_vpc_in, thread PFRegisters& pf_out, uint {id_var}, uint primitiveID) {{"
                )
                .unwrap();
                writeln!(
                    phase_fns,
                    "  (void)root; (void)pf_icp; (void)pf_ocp; (void)pf_vpc_in; (void)pf_out; (void){id_var}; (void)primitiveID;"
                )
                .unwrap();
                phase_fns.push_str(&src.body);
                phase_fns.push_str("}\n");
                if kind == PhaseKind::Join {
                    writeln!(
                        patch_calls,
                        "  {{ const PFRegisters pf_vpc_snap_{idx} = pf_out;\n    for (uint i = 0u; i < {instances}u; ++i) pf_hs_phase_{idx}(root, input, output, pf_vpc_snap_{idx}, pf_out, i, patchID);\n  }}"
                    )
                    .unwrap();
                } else {
                    writeln!(
                        patch_calls,
                        "  for (uint i = 0u; i < {instances}u; ++i) pf_hs_phase_{idx}(root, input, output, pf_out, pf_out, i, patchID);"
                    )
                    .unwrap();
                }
            }
            _ => {}
        }
    }
    s.push_str(&phase_fns);

    writeln!(
        s,
        "inline PFRegisters pf_hull(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, threadgroup const {in_ty}* pf_icp, uint pointID, uint primitiveID) {{"
    )
    .unwrap();
    s.push_str("  (void)root; (void)pf_resources; (void)pf_samplers; (void)primitiveID;\n");
    if let Some(body) = cp_body {
        s.push_str("  (void)pf_icp; (void)pointID;\n");
        s.push_str(&body);
    } else {
        s.push_str("  PFRegisters pf_res = {};\n");
        s.push_str("  for (uint r = 0u; r < pfStride; ++r) pf_res.row[r] = pf_icp[pointID].row[r];\n");
        s.push_str("  return pf_res;\n");
    }
    s.push_str("}\n");

    writeln!(
        s,
        "inline PFRegisters pf_patch(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, threadgroup const {in_ty}* input, threadgroup const uint4* output, uint patchID) {{\n  (void)root; (void)pf_resources; (void)pf_samplers; (void)input; (void)output; (void)patchID;\n  PFRegisters pf_out = {{}};\n{patch_calls}  return pf_out;\n}}\n"
    )
    .unwrap();

    s.push_str("inline PFPattern pf_factors(thread const PFRegisters& c) {\n  float factors[6] = {};\n");
    for f in &iface.patch {
        if let Some(n) = signature::factor(f) {
            writeln!(
                s,
                "  factors[{n}] = as_type<float>(c.row[{}][{}]);",
                f.register, f.column
            )
            .unwrap();
        }
    }
    writeln!(
        s,
        "  return pf_pattern({}u, {}u, {}u, as_type<float>({}u), factors);\n}}\n",
        info_t.domain,
        info_t.partition,
        info_t.topology,
        info_t.limit.to_bits()
    )
    .unwrap();

    let template = if multi {
        include_str!("object_multi.metal")
    } else {
        include_str!("object.metal")
    };
    s.push_str(
        &template
            .replace("PF_HEAPS", &arrays::linked_parameters())
            .replace("PF_VERTEX_ENTRY", VERTEX_ENTRY)
            .replace("PF_OBJECT_ENTRY", layout.object()),
    );
    Ok((
        s,
        StageInfo::Hull {
            max_patches_per_object_threadgroup: layout.patches(),
            max_object_threads_per_patch: info_t.inputs.max(info_t.outputs),
            patch_constants_size: patch_rows * 16,
            patch_constant_function: "pf_patch".into(),
            static_payload_size: layout.static_bytes(),
            payload_size_per_patch: layout.bytes(),
            input_control_point_count: info_t.inputs,
            output_control_point_count: info_t.outputs,
            output_control_point_size: stride * 16,
            tessellator_domain: info_t.domain,
            tessellator_partitioning: info_t.partition,
            tessellator_output_primitive: info_t.topology,
            tessellation_type_half: false,
            max_tessellation_factor: info_t.limit,
        },
    ))
}

pub(crate) fn legacy_domain(p: &Program, entry: &str) -> Result<(String, StageInfo), Error> {
    let layout = Layout::from_stage(false, entry)
        .ok_or_else(|| Unsupported(format!("unsupported legacy domain entry {entry:?}")))?;
    reject_counters(p)?;
    let info_t = p
        .tessellation()
        .ok_or_else(|| Invalid("missing domain tessellation declarations".into()))?;
    let iface = Interface {
        phase: Phase::Domain,
        domain: info_t.domain,
        inputs: info_t.inputs,
        input: rows_from_elements(p.inputs(), info_t.domain, false)?,
        output: rows_from_elements(p.outputs(), info_t.domain, false)?,
        patch: rows_from_elements(p.patch_constants(), info_t.domain, true)?,
    };
    iface
        .validate(&iface.input, SignatureKind::Input)
        .map_err(convert)?;
    iface
        .validate(&iface.output, SignatureKind::Output)
        .map_err(convert)?;
    iface
        .validate(&iface.patch, SignatureKind::PatchConstant)
        .map_err(convert)?;

    let mut init = String::new();
    if p.has_domain_location() {
        init.push_str(
            "  vDomain = uint4(as_type<uint>(location.x), as_type<uint>(location.y), as_type<uint>(location.z), 0u);",
        );
    }
    let mut pack = String::from("PFRegisters pf_res = {};\n");
    let mut packed = 0u32;
    for f in p.outputs() {
        if f.register < 32 && packed & (1 << f.register) == 0 {
            writeln!(pack, "pf_res.row[{}] = o{};", f.register, f.register).unwrap();
            packed |= 1 << f.register;
        }
    }
    pack.push_str("return pf_res;");
    let src = p.emit(&init, &pack, "", "")?;

    if layout.triangles_only()
        && (info_t.domain == 1
            || iface.output.len() > layout.max_fields()
            || signature::rows(&iface.input) * info_t.inputs > layout.rows()
            || signature::rows(&iface.patch) > layout.const_rows()
            || info_t.inputs > layout.max_tpp()
            || (layout.dedup() && iface.output.iter().any(|f| matches!(f.kind, 4 | 5))))
    {
        return Err(Invalid("domain exceeds compact tessellation layout".into()));
    }
    let patch_ty = if layout.patches() > 1 {
        "PFTessPatch"
    } else {
        "PFTessPayload"
    };
    let const_rows = layout.const_rows();
    let domain_entry = layout.domain();
    let mut s = String::from("#include <metal_stdlib>\nusing namespace metal;\n");
    codegen::payload(&mut s, layout, Some(info_t.domain));
    writeln!(s, "constant constexpr uint pfInputs = {}u;", info_t.inputs).unwrap();
    writeln!(
        s,
        r#"
[[maybe_unused]] inline uint4 pf_vicp(object_data const {patch_ty}& payload, uint cp, uint reg) {{
    return cp < pfInputs && reg < payload.stride ? payload.point[cp * payload.stride + reg] : uint4(0u);
}}
[[maybe_unused]] inline uint4 pf_vpc(object_data const {patch_ty}& payload, uint reg) {{
    return reg < {const_rows}u ? payload.constants.row[reg] : uint4(0u);
}}"#
    )
    .unwrap();
    s.push_str(&src.prelude);
    writeln!(
        s,
        r#"
inline PFRegisters pf_domain(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, object_data const {patch_ty}& payload, uint2 uv) {{
    (void)root; (void)pf_resources; (void)pf_samplers;
    [[maybe_unused]] object_data const {patch_ty}& pf_icp = payload;
    [[maybe_unused]] object_data const {patch_ty}& pf_vpc_in = payload;
    [[maybe_unused]] uint primitiveID = payload.patchID;
    [[maybe_unused]] float3 location = float3(uv.x, uv.y, 65536u - uv.x - uv.y) * (1.0f / 65536.0f);"#
    )
    .unwrap();
    s.push_str(&src.body);
    s.push_str("}\n");
    writeln!(
        s,
        r#"
extern "C" [[visible]] PFRegisters {domain_entry}(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, object_data const {patch_ty}& payload, uint2 uv) {{
    return pf_domain(root, pf_resources, pf_samplers, payload, uv);
}}"#
    )
    .unwrap();
    if iface.output.iter().any(|f| f.kind == 3) {
        if !layout.dedup() {
            iface.raster(&mut s, 1, "point", layout).map_err(convert)?;
        }
        if info_t.domain == 1 {
            iface.raster(&mut s, 2, "line", layout).map_err(convert)?;
        } else {
            iface
                .raster(&mut s, 3, "triangle", layout)
                .map_err(convert)?;
        }
    }
    Ok((
        s,
        StageInfo::Domain {
            tessellator_domain: info_t.domain,
            max_input_prims_per_mesh_threadgroup: layout.width(),
            input_control_point_count: info_t.inputs,
            input_control_point_size: signature::rows(&iface.input) * 16,
            patch_constants_size: signature::rows(&iface.patch) * 16,
            tessellation_type_half: false,
        },
    ))
}
