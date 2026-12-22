//! Convert a D3D output strip to explicit Metal primitive indices. A cut
//! resets only the current strip. A short strip consumes vertices but produces
//! no primitives. The first emitted vertex of each window is always leading.
use super::super::{
    graphics::{varying, Field, Semantic},
    invalid, unsupported, Result,
};
use super::{codegen::lanes, State, PAYLOAD_BYTES};
use crate::{StageInfo, VertexAttribute};
use std::fmt::Write;

pub(in crate::native_dxil) fn routed(info: &StageInfo) -> bool {
    matches!(info, StageInfo::Geometry {
        rt_array_index_record_id: layer, viewport_array_index_record_id: viewport, ..
    } if *layer >= 0 || *viewport >= 0)
}

pub(super) fn begin(s: &mut String, heaps: &str, info: &StageInfo) {
    let bounds = if routed(info) {
        ", uint2 pf_limits"
    } else {
        ""
    };
    writeln!(
        s,
        r#"
template<typename Inputs>
inline void pf_run_geometry(constant uint* root{heaps}, Inputs pf_input, uint primitiveID,
                            uint gsInstanceID, PFGeometryMesh output{bounds}) {{
  PFStream pf_stream = {{}};
  PFRegisters pf_out;"#
    )
    .unwrap();
    if routed(info) {
        s.push_str("  pf_stream.limits = pf_limits;\n");
    }
}

pub(crate) const FINISH: &str = "output.set_primitive_count(pf_stream.primitives); return;";
pub(crate) const APPEND: &str = "pf_append(output, pf_stream, pf_out);\n";

pub(in crate::native_dxil) fn declare(
    s: &mut String,
    gs: State,
    fields: &[Field],
) -> Result<StageInfo> {
    let (topology, width) = match gs.topology {
        1 => ("point", 1),
        3 => ("line", 2),
        5 => ("triangle", 3),
        _ => return Err(invalid("unverified geometry output topology")),
    };
    let max = gs.max_vertices;
    let max_primitives = max.saturating_sub(width - 1).max(1);
    if fields.iter().map(|f| f.width).sum::<u32>() * max > 1024 {
        return Err(invalid("geometry output exceeds 1024 components"));
    }
    let mut vertex = String::new();
    let mut primitive = String::new();
    let mut routing = String::new();
    let mut rt = -1;
    let mut viewport = -1;
    let mut outputs = vec![];
    for (i, f) in fields.iter().enumerate() {
        let dst = match f.semantic {
            Semantic::Position | Semantic::Varying => &mut vertex,
            Semantic::PrimitiveId => &mut primitive,
            Semantic::Layer => {
                rt = i as i32;
                &mut primitive
            }
            Semantic::Viewport => {
                viewport = i as i32;
                &mut primitive
            }
            _ => return Err(unsupported(format!("geometry raster output {}", f.name))),
        };
        if f.semantic == Semantic::PrimitiveId {
            writeln!(dst, "  uint {} [[primitive_id]];", f.member()).unwrap();
        } else {
            dst.push_str(&f.declaration(false)?);
        }
        if matches!(f.semantic, Semantic::Layer | Semantic::Viewport) {
            // Rasterization uses the selected index, but the pixel shader
            // sees the original leading value even when it was out of range.
            let m = f.member();
            writeln!(
                vertex,
                "  uint raw_{m} [[user({})]];",
                varying(&f.name, f.index)?
            )
            .unwrap();
            if f.semantic == Semantic::Layer {
                writeln!(
                    routing,
                    "    if (prim.{m} >= stream.limits.x) prim.{m} = 0u;"
                )
                .unwrap();
            } else {
                // D3D has 16 viewport slots. An unbound slot is disabled.
                // Drop this primitive without restarting the output strip.
                writeln!(routing, "    if (prim.{m} >= 16u) prim.{m} = 0u;").unwrap();
                writeln!(routing, "    if (prim.{m} >= stream.limits.y) return;").unwrap();
            }
        }
        outputs.push(VertexAttribute {
            name: format!("{}{}", f.name, f.index),
            attribute_index: f.register as u8,
        });
    }
    if topology == "point" {
        vertex.push_str("  float size [[point_size]];\n");
    }
    writeln!(s, "struct PFGeometryVertex {{\n{vertex}}};").unwrap();
    let (prim_ty, history) = if primitive.is_empty() {
        ("void", "")
    } else {
        writeln!(s, "struct PFGeometryPrimitive {{\n{primitive}}};").unwrap();
        ("PFGeometryPrimitive", "PFGeometryPrimitive history[3];")
    };
    let limits = if routing.is_empty() {
        ""
    } else {
        "uint2 limits;"
    };
    writeln!(s, r#"using PFGeometryMesh = metal::mesh<PFGeometryVertex, {prim_ty}, {max}, {max_primitives}, topology::{topology}>;
struct PFStream {{ uint vertices, strip, primitives; {history} {limits} }};
inline void pf_append(PFGeometryMesh output, thread PFStream& stream, thread const PFRegisters& regs) {{
    if (stream.vertices >= {max}u) return;
    uint index = stream.vertices++;
    PFGeometryVertex v;"#).unwrap();
    if topology == "point" {
        s.push_str("    v.size = 1.0f;\n");
    }
    for f in fields {
        let dst = if matches!(
            f.semantic,
            Semantic::Layer | Semantic::Viewport | Semantic::PrimitiveId
        ) {
            "stream.history[index % 3u]"
        } else {
            "v"
        };
        let member = f.member();
        if f.semantic == Semantic::Position {
            writeln!(
                s,
                "    uint4 pf_pos = regs.row[{}].{};\n    {dst}.{member} = as_type<decltype({dst}.{member})>(select(pf_pos, uint4(0x7fc00000u), (pf_pos & 0x7fffffffu) == 0x7f800000u));",
                f.register,
                lanes(f.mask)
            )
            .unwrap();
        } else {
            writeln!(
                s,
                "    {dst}.{member} = as_type<decltype({dst}.{member})>(regs.row[{}].{});",
                f.register,
                lanes(f.mask)
            )
            .unwrap();
        }
        if matches!(f.semantic, Semantic::Layer | Semantic::Viewport) {
            writeln!(s, "    v.raw_{member} = {dst}.{member};").unwrap();
        }
    }
    writeln!(
        s,
        r#"    output.set_vertex(index, v);
    if (++stream.strip < {width}u) return;
    uint first = index + 1u - {width}u;"#
    )
    .unwrap();
    if !primitive.is_empty() {
        s.push_str("    PFGeometryPrimitive prim = stream.history[first % 3u];\n");
        s.push_str(&routing);
    }
    s.push_str("    uint p = stream.primitives++;\n");
    writeln!(s, "    output.set_index(p * {width}u, uchar(first));").unwrap();
    if width == 2 {
        s.push_str("    output.set_index(p * 2u + 1u, uchar(index));\n");
    } else if width == 3 {
        s.push_str(
            r#"    bool odd = (stream.strip & 1u) == 0u;
    output.set_index(p * 3u + 1u, uchar(odd ? index : index - 1u));
    output.set_index(p * 3u + 2u, uchar(odd ? index - 1u : index));
"#,
        );
    }
    if !primitive.is_empty() {
        s.push_str("    output.set_primitive(p, prim);\n");
    }
    s.push_str("}\n");
    Ok(StageInfo::Geometry {
        outputs,
        is_passthrough: false,
        rt_array_index_record_id: rt,
        viewport_array_index_record_id: viewport,
        input_primitive: gs.input,
        max_input_primitives_per_mesh_threadgroup: 1,
        max_payload_size_in_bytes: PAYLOAD_BYTES,
        instance_count: gs.instances,
    })
}
