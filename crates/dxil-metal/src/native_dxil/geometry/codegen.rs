//! Stage wrappers around the common verified SSA body. The object shader
//! evaluates one complete input primitive. Every GS instance gets a separate
//! mesh group, so an early return or strip cut cannot affect another invocation.
use super::super::{
    arrays,
    bindings::Plan,
    emit,
    graphics::{Component, Field, Semantic},
    invalid,
    ir::Shader,
    unsupported, Result,
};
use super::{stream, PAYLOAD_BYTES, VERTEX_FETCH_MSL};
use crate::{ShaderStage, StageInfo, VertexAttribute};
use std::fmt::Write;

/// Only the outer entry has Metal buffer attributes. Its inline body uses
/// the same pointer names as the shared resource emitter.
#[derive(Default)]
pub(super) struct HeapArgs {
    pub(super) entry: String,
    helper: String,
    pub(super) pass: String,
}

impl HeapArgs {
    pub(super) fn new(plan: &Plan) -> Self {
        let mut args = Self::default();
        for parameter in arrays::parameters(plan) {
            write!(args.entry, ", {parameter}").unwrap();
        }
        for (name, _) in arrays::heaps(plan) {
            write!(args.helper, ", constant ulong* {name}").unwrap();
            write!(args.pass, ", {name}").unwrap();
        }
        args
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entry.is_empty()
    }
}

fn ty(f: &Field) -> String {
    let scalar = match f.component {
        Component::Float => "float",
        Component::Int => "int",
        Component::Uint => "uint",
    };
    if f.width == 1 {
        scalar.into()
    } else {
        format!("{scalar}{}", f.width)
    }
}

pub(super) fn lanes(mask: u32) -> &'static str {
    let begin = mask.trailing_zeros() as usize;
    &"xyzw"[begin..begin + mask.count_ones() as usize]
}

pub(super) fn vertex(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    heaps: &HeapArgs,
    allow_indices: bool,
) -> Result<StageInfo> {
    let g = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing vertex signature"))?;
    let mut inputs = vec![];
    let mut init = String::new();
    s.push_str(VERTEX_FETCH_MSL);
    s.push_str("struct PFVertexIn {\n");
    for f in &g.inputs {
        let Semantic::Attribute(attribute_index) = f.semantic else {
            continue;
        };
        inputs.push(VertexAttribute {
            name: format!("{}{}", f.name, f.index),
            attribute_index,
        });
        writeln!(s, "  {} {};", ty(f), f.member()).unwrap();
        writeln!(init, "  pf_in.{} = as_type<{}>(pf_fetch(ia, {}u, vertexID + pf_base_vertex, instanceID, pf_base_instance).{});",
            f.member(), ty(f), f.register, lanes(f.mask)).unwrap();
    }
    s.push_str("};\nstruct PFVertexOut {\n");
    let mut pack = String::from("PFRegisters result = {};\n");
    for f in &g.outputs {
        if !(matches!(f.semantic, Semantic::Position | Semantic::Varying)
            || allow_indices && matches!(f.semantic, Semantic::Layer | Semantic::Viewport))
        {
            return Err(unsupported(format!("geometry vertex output {}", f.name)));
        }
        writeln!(s, "  {} {};", ty(f), f.member()).unwrap();
        let uint = if f.width == 1 {
            "uint".into()
        } else {
            format!("uint{}", f.width)
        };
        writeln!(
            pack,
            "result.row[{}].{} = as_type<{uint}>(pf_out.{});",
            f.register,
            lanes(f.mask),
            f.member()
        )
        .unwrap();
    }
    pack.push_str("return result;");
    s.push_str("};\n");
    super::super::memory::constant_declarations(s, ir, "g_vertex");
    writeln!(s, r#"inline PFRegisters pf_run_vertex(constant uint* root{}, constant PFVertexInputs& ia,
                                 uint vertexID, uint instanceID, uint pf_base_vertex, uint pf_base_instance) {{
  uint pf_vertex = vertexID + pf_base_vertex, pf_instance = instanceID + pf_base_instance;
  PFVertexIn pf_in;
  PFVertexOut pf_out;"#, heaps.helper).unwrap();
    s.push_str(&init);
    emit::body_in(s, ir, plan, &pack, "g_vertex")?;
    s.push_str("}\n");
    Ok(StageInfo::Vertex {
        instance_id_index: -1,
        vertex_id_index: -1,
        vertex_output_size_in_bytes: 512,
        needs_draw_params: true,
        inputs,
    })
}

pub(super) fn geometry(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    heaps: &HeapArgs,
) -> Result<StageInfo> {
    let gs = ir
        .geometry
        .ok_or_else(|| invalid("missing geometry state"))?;
    let g = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing geometry signature"))?;
    let info = stream::declare(s, gs, &g.outputs)?;
    super::super::memory::constant_declarations(s, ir, "g_geometry");
    stream::begin(s, &heaps.helper, &info);
    emit::body_in(s, ir, plan, stream::FINISH, "g_geometry")?;
    s.push_str("}\n");
    Ok(info)
}

pub(super) fn entry(
    s: &mut String,
    stage: ShaderStage,
    name: &str,
    heaps: &HeapArgs,
    info: &StageInfo,
) {
    let HeapArgs { entry, pass, .. } = heaps;
    writeln!(
        s,
        r#"
struct PFGeometryPayload {{ PFRegisters vertices[6]; uint primitiveID; }};
static_assert(sizeof(PFGeometryPayload) == {PAYLOAD_BYTES}, "object payload ABI");
"#
    )
    .unwrap();
    if stage == ShaderStage::Vertex {
        s.push_str(
            include_str!("object.metal")
                .replace("PF_ENTRY_HEAPS", entry)
                .replace("PF_PASS_HEAPS", pass)
                .replace("PF_OBJECT_ENTRY", name)
                .as_str(),
        );
    } else {
        let (draw, limits) = if stream::routed(info) {
            (
                ", constant ushort* pf_draw [[buffer(5)]]",
                ", uint2(pf_draw[6], pf_draw[7])",
            )
        } else {
            ("", "")
        };
        writeln!(
            s,
            r#"
[[mesh, max_total_threads_per_threadgroup(1), host_name("{name}")]]
void pf_mesh_main(object_data const PFGeometryPayload& payload [[payload]],
                  uint3 group [[threadgroup_position_in_grid]],
                  constant uint* root [[buffer(2)]]{entry}{draw}, PFGeometryMesh output) {{
    pf_run_geometry(root{pass}, &payload.vertices[0], payload.primitiveID, group.x, output{limits});
}}"#
        )
        .unwrap();
    }
}
