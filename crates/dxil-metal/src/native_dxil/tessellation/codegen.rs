//! Keep the linked ABI independent of a particular graphics recipe. Object
//! and mesh libraries may be cached separately. Only the object knows the
//! control-point stride, so it travels with the patch.
use super::super::{
    arrays,
    bindings::Plan,
    emit,
    graphics::{Component, Field, Semantic},
};
use super::*;
use crate::StageInfo;
use std::fmt::Write;

// Bytes 28..32 of the native buffer-5 record hold layer and viewport counts.
pub(super) const ROUTE_DRAW: &str = ", constant ushort* pf_draw [[buffer(5)]]";

pub(in crate::native_dxil) fn is_adapter(req: &CompileRequest<'_>, stage: ShaderStage) -> bool {
    let opts = req.options;
    opts.geometry_tessellation_emulation
        && match stage {
            ShaderStage::Vertex => opts.input_topology == Some(InputTopology::Patch),
            ShaderStage::Geometry => opts.metal_function_name.as_deref() == Some(GEOMETRY_ENTRY),
            _ => false,
        }
}

pub(in crate::native_dxil) fn adapter(
    req: &CompileRequest<'_>,
    ir: &Shader,
    stage: ShaderStage,
    plan: Plan,
    optimizations: Vec<Optimization>,
) -> Result<Translation> {
    let name = if stage == ShaderStage::Vertex {
        VERTEX_ENTRY
    } else {
        GEOMETRY_ENTRY
    };
    if (stage == ShaderStage::Vertex && req.options.stage_in_mode != StageInMode::SeparateFunction)
        || req
            .options
            .metal_function_name
            .as_deref()
            .is_some_and(|n| n != name)
    {
        return Err(unsupported(
            "incompatible linked tessellation adapter options",
        ));
    }
    if ir.globals.values().any(|g| g.initial.is_none()) {
        return Err(unsupported("group storage in tessellation"));
    }
    let mut args = String::from("root");
    for (heap, _) in arrays::heaps(&plan) {
        write!(args, ", {heap}").unwrap();
    }
    let mut t = geometry::translate(
        req,
        ir,
        stage,
        name,
        geometry::Mode::Linked,
        plan,
        optimizations,
    )?;
    t.reflection.function_name = name.into();
    if stage == ShaderStage::Geometry {
        let routed = geometry::routed(&t.reflection.info);
        payload(&mut t.msl, Layout::Full, None);
        t.msl.push_str(
            &include_str!("geometry.metal")
                .replace("PF_HEAPS", &arrays::linked_parameters())
                .replace("PF_ARGS", &args)
                .replace("PF_DRAW", if routed { ROUTE_DRAW } else { "" })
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
        return Ok(t);
    }
    // The HS library is cached independently. Its visible VS import
    // always includes both heaps, even when the VS only reads one.
    writeln!(
        t.msl,
        r#"
extern "C" [[visible]] PFRegisters {VERTEX_ENTRY}(constant uint* root,
        constant ulong* pf_resources, constant ulong* pf_samplers, constant PFVertexInputs& ia,
        uint vertexID, uint instanceID, uint base, uint first) {{
    return pf_run_vertex({args}, ia, vertexID, instanceID, base, first);
}}
"#
    )
    .unwrap();
    Ok(t)
}

pub(super) fn payload(s: &mut String, layout: Layout, domain: Option<u32>) {
    s.push_str(geometry::REGISTER_MSL);
    payload_body(s, layout, domain);
}

pub(super) fn payload_body(s: &mut String, layout: Layout, domain: Option<u32>) {
    let rows = layout.rows();
    let bytes = layout.bytes();
    let width = layout.width();
    if let Some(d) = domain {
        writeln!(s, "#define PF_TESS_DOMAIN {d}u").unwrap();
    }
    s.push_str(include_str!("pattern.metal"));
    if domain.is_some() {
        s.push_str("\n#undef PF_TESS_DOMAIN\n");
    }
    if layout.patches() > 1 {
        let patches = layout.patches();
        let const_rows = layout.const_rows();
        let static_bytes = layout.static_bytes();
        let pad_u32 = static_bytes / 4 - (patches + 1);
        let total_bytes = static_bytes + patches * bytes;
        writeln!(
            s,
            r#"
[[maybe_unused]] constant constexpr uint pfPerGroup = {width}u;
[[maybe_unused]] constant constexpr uint pfGroupsPerObject = {GROUPS_PER_OBJECT}u;
[[maybe_unused]] constant constexpr uint pfPatches = {patches}u;
struct PFConstRegs {{ uint4 row[{const_rows}]; }};
struct alignas(16) PFTessPatch {{
    uint4 point[{rows}];
    PFConstRegs constants;
    PFPattern pattern;
    uint patchID, stride, first, instances;
}};
static_assert(sizeof(PFTessPatch) == {bytes}, "tessellation patch ABI");
struct PFTessPayload {{
    uint prefix[{prefix_len}];
    uint _pad[{pad_u32}];
    PFTessPatch patch[{patches}];
}};
static_assert(sizeof(PFTessPayload) == {total_bytes}, "tessellation payload ABI");
"#,
            prefix_len = patches + 1
        )
        .unwrap();
    } else {
        writeln!(
            s,
            r#"
[[maybe_unused]] constant constexpr uint pfPerGroup = {width}u;
[[maybe_unused]] constant constexpr uint pfGroupsPerObject = {GROUPS_PER_OBJECT}u;
struct PFTessPayload {{
    uint4 point[{rows}];
    PFRegisters constants;
    PFPattern pattern;
    uint patchID, stride, first, instances;
}};
static_assert(sizeof(PFTessPayload) == {bytes}, "tessellation payload ABI");
"#
        )
        .unwrap();
    }
}

fn body(s: &mut String, ir: &Shader, plan: &Plan, scope: &str) -> Result<()> {
    s.push_str("PFRegisters result = {};\n");
    emit::body_in(s, ir, plan, "return result;", scope)?;
    s.push_str("}\n");
    Ok(())
}

impl Interface {
    pub(super) fn object(
        &self,
        ir: &Shader,
        plan: &Plan,
        pc: &Shader,
        pc_plan: &Plan,
        layout: Layout,
    ) -> Result<(String, StageInfo)> {
        let Phase::Hull(h) = self.phase else {
            return Err(invalid("expected hull function"));
        };
        let mut s = emit::preamble_with_fast_math(plan.fast_math && pc_plan.fast_math);
        let patch_rows = signature::rows(&self.patch);
        let tpp = self.inputs.max(h.outputs);
        if signature::rows(&self.output) * h.outputs > layout.rows()
            || patch_rows > layout.const_rows()
            || tpp > layout.max_tpp()
            || (layout.triangles_only() && !matches!(h.topology, 3 | 4))
        {
            return Err(invalid("hull output exceeds linked tessellation layout"));
        }
        payload(&mut s, layout, None);
        s.push_str(geometry::VERTEX_FETCH_MSL);
        s.push_str(include_str!("draw.metal"));
        let stride = signature::rows(&self.output);
        let input_rows = signature::rows(&self.input);
        let multi = layout.patches() > 1;
        for (name, n) in [
            ("Inputs", self.inputs),
            ("Outputs", h.outputs),
            ("Stride", stride),
            ("InputRows", input_rows),
            ("OutputRows", (stride * h.outputs).max(1)),
            ("PatchRows", patch_rows),
        ] {
            writeln!(s, "constant constexpr uint pf{name} = {n}u;").unwrap();
        }
        let in_ty = if multi {
            writeln!(s, "constant constexpr uint pfTpp = {tpp}u;").unwrap();
            writeln!(
                s,
                "struct PFInRegs {{ uint4 row[{}u]; }};",
                input_rows.max(1)
            )
            .unwrap();
            "PFInRegs"
        } else {
            "PFRegisters"
        };
        super::super::memory::constant_declarations(&mut s, ir, "t_hull");
        writeln!(
            s,
            "inline PFRegisters pf_hull(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, threadgroup const {in_ty}* input, uint pointID, uint patchID) {{"
        )
        .unwrap();
        body(&mut s, ir, plan, "t_hull")?;
        super::super::memory::constant_declarations(&mut s, pc, "t_patch");
        writeln!(
            s,
            "inline PFRegisters pf_patch(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, threadgroup const {in_ty}* input, threadgroup const uint4* output, uint patchID) {{"
        )
        .unwrap();
        body(&mut s, pc, pc_plan, "t_patch")?;
        s.push_str("inline PFPattern pf_factors(thread const PFRegisters& c) {\n  float factors[6] = {};\n");
        for f in &self.patch {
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
            "  return pf_pattern({}u, {}u, {}u, as_type<float>({}u), factors);\n}}",
            self.domain,
            h.partition,
            h.topology,
            h.limit.to_bits()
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
                max_object_threads_per_patch: tpp,
                patch_constants_size: patch_rows * 16,
                patch_constant_function: pc.entry.clone(),
                static_payload_size: layout.static_bytes(),
                payload_size_per_patch: layout.bytes(),
                input_control_point_count: self.inputs,
                output_control_point_count: h.outputs,
                output_control_point_size: stride * 16,
                tessellator_domain: self.domain,
                tessellator_partitioning: h.partition,
                tessellator_output_primitive: h.topology,
                tessellation_type_half: false,
                max_tessellation_factor: h.limit,
            },
        ))
    }

    pub(super) fn mesh(
        &self,
        ir: &Shader,
        plan: &Plan,
        layout: Layout,
    ) -> Result<(String, StageInfo)> {
        let mut s = emit::preamble_with_fast_math(plan.fast_math);
        if layout.triangles_only()
            && (self.domain == 1
                || self.output.len() > layout.max_fields()
                || signature::rows(&self.input) * self.inputs > layout.rows()
                || signature::rows(&self.patch) > layout.const_rows()
                || self.inputs > layout.max_tpp()
                || (layout.dedup() && self.output.iter().any(|f| matches!(f.kind, 4 | 5))))
        {
            return Err(invalid("domain exceeds compact tessellation layout"));
        }
        payload(&mut s, layout, Some(self.domain));
        super::super::memory::constant_declarations(&mut s, ir, "t_domain");
        let patch_ty = if layout.patches() > 1 {
            "PFTessPatch"
        } else {
            "PFTessPayload"
        };
        writeln!(
            s,
            r#"
inline PFRegisters pf_domain(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, object_data const {patch_ty}& payload, uint2 uv) {{
    [[maybe_unused]] uint patchID = payload.patchID;
    [[maybe_unused]] float3 location = float3(uv.x, uv.y, 65536u - uv.x - uv.y) * (1.0f / 65536.0f);"#
        )
        .unwrap();
        body(&mut s, ir, plan, "t_domain")?;
        writeln!(
            s,
            r#"
extern "C" [[visible]] PFRegisters {domain_entry}(constant uint* root, constant ulong* pf_resources, constant ulong* pf_samplers, object_data const {patch_ty}& payload, uint2 uv) {{
    return pf_domain(root, pf_resources, pf_samplers, payload, uv);
}}"#,
            domain_entry = layout.domain()
        )
        .unwrap();
        // A preceding domain function may omit position when GS supplies
        // it. Only create raster entries when the output can be rasterized.
        if self.output.iter().any(|f| f.kind == 3) {
            if !layout.dedup() {
                self.raster(&mut s, 1, "point", layout)?;
            }
            if self.domain == 1 {
                self.raster(&mut s, 2, "line", layout)?;
            } else {
                self.raster(&mut s, 3, "triangle", layout)?;
            }
        }
        Ok((
            s,
            StageInfo::Domain {
                tessellator_domain: self.domain,
                max_input_prims_per_mesh_threadgroup: layout.width(),
                input_control_point_count: self.inputs,
                input_control_point_size: signature::rows(&self.input) * 16,
                patch_constants_size: signature::rows(&self.patch) * 16,
                tessellation_type_half: false,
            },
        ))
    }

    pub(super) fn raster(&self, s: &mut String, width: u32, topology: &str, layout: Layout) -> Result<()> {
        let vertex = format!("PFTessVertex{width}");
        writeln!(s, "struct {vertex} {{").unwrap();
        // All generated primitives inherit the input patch ID. Use the same
        // Metal primitive attribute as explicit geometry shader outputs.
        let mut unpack = String::new();
        let mut draw = "";
        let mut primitive = String::from("  uint patchID [[primitive_id]];\n");
        let mut leading = String::from("route.patchID = payload.patchID;\n");
        for f in &self.output {
            let (component, ty) = match f.component {
                4 => (Component::Int, "int"),
                5 => (Component::Uint, "uint"),
                _ => (Component::Float, "float"),
            };
            let field = Field {
                id: f.id,
                row: f.row,
                name: f.name.clone(),
                index: f.index,
                semantic: match f.kind {
                    3 => Semantic::Position,
                    4 => Semantic::Layer,
                    5 => Semantic::Viewport,
                    _ => Semantic::Varying,
                },
                component,
                width: f.width,
                interpolation: "",
                register: f.register,
                mask: ((1 << f.width) - 1) << f.column,
            };
            if matches!(field.semantic, Semantic::Layer | Semantic::Viewport) {
                draw = ROUTE_DRAW;
                primitive.push_str(&field.declaration(false)?);
                let m = field.member();
                // The PS sees the unmodified leading value via the same
                // flat varying used by a linked GS. Only raster selection
                // folds an out-of-range index to zero.
                let varying = super::super::graphics::varying(&f.name, f.index)?;
                writeln!(s, "  uint raw_{m} [[user({varying})]];").unwrap();
                writeln!(
                    unpack,
                    "v.raw_{m} = result.row[{}][{}];",
                    f.register, f.column
                )
                .unwrap();
                if field.semantic == Semantic::Layer {
                    writeln!(
                        leading,
                        "route.{m} = v.raw_{m} < pf_draw[14] ? v.raw_{m} : 0u;"
                    )
                    .unwrap();
                } else {
                    // An in-range but unbound D3D viewport is disabled.
                    // Keep Metal's index valid even for the culled primitive.
                    primitive.push_str("  bool culled [[primitive_culled]];\n");
                    writeln!(leading, "uint viewport = v.raw_{m} < 16u ? v.raw_{m} : 0u;").unwrap();
                    writeln!(leading, "route.culled = viewport >= pf_draw[15];").unwrap();
                    writeln!(leading, "route.{m} = route.culled ? 0u : viewport;").unwrap();
                }
                continue;
            }
            s.push_str(&field.declaration(false)?);
            for col in 0..f.width {
                let suffix = if f.width == 1 {
                    String::new()
                } else {
                    format!("[{col}]")
                };
                if field.semantic == Semantic::Position && matches!(component, Component::Float) {
                    writeln!(
                        unpack,
                        "uint pf_pos_{col} = result.row[{}][{}]; v.{}{suffix} = as_type<{ty}>((pf_pos_{col} & 0x7fffffffu) == 0x7f800000u ? 0x7fc00000u : pf_pos_{col});",
                        f.register,
                        f.column + col,
                        field.member(),
                    )
                    .unwrap();
                } else {
                    writeln!(
                        unpack,
                        "v.{}{suffix} = as_type<{ty}>(result.row[{}][{}]);",
                        field.member(),
                        f.register,
                        f.column + col
                    )
                    .unwrap();
                }
            }
        }
        if width == 1 {
            s.push_str("  float size [[point_size]];\n");
            unpack.push_str("v.size = 1.0f;\n");
        }
        s.push_str("};\n");
        // D3D takes both routing indices from the leading vertex. The
        // tessellator preserves it when changing triangle winding.
        let route = format!("PFTessRoute{width}");
        writeln!(s, "struct {route} {{\n{primitive}}};").unwrap();
        if layout.dedup() && width == 3 && draw.is_empty() {
            let template = if layout.patches() > 1 {
                include_str!("mesh_dedup_multi.metal")
            } else {
                include_str!("mesh_dedup.metal")
            };
            s.push_str(
                &template
                    .replace("PF_ENTRY", mesh_entry(width)?)
                    .replace("PF_HEAPS", &arrays::linked_parameters())
                    .replace("PF_DRAW", draw)
                    .replace("PF_VERTEX", &vertex)
                    .replace("PF_ROUTE", &route)
                    .replace("PF_MAX_VERTS", &format!("{}u", layout.max_verts()))
                    .replace("PF_HT_SIZE", &format!("{}u", layout.ht_size()))
                    .replace("PF_TOPOLOGY", topology)
                    .replace("PF_LEADING", &leading)
                    .replace("PF_UNPACK", &unpack),
            );
            return Ok(());
        }
        writeln!(
            unpack,
            "if (i == 0) {{ {route} route;\n{leading}output.set_primitive(lane, route); }}"
        )
        .unwrap();
        s.push_str(
            &include_str!("mesh.metal")
                .replace("PF_ENTRY", mesh_entry(width)?)
                .replace("PF_HEAPS", &arrays::linked_parameters())
                .replace("PF_DRAW", draw)
                .replace("PF_VERTEX", &vertex)
                .replace("PF_ROUTE", &route)
                .replace("PF_WIDTH", &format!("{width}u"))
                .replace("PF_TOPOLOGY", topology)
                .replace("PF_UNPACK", &unpack),
        );
        Ok(())
    }
}
