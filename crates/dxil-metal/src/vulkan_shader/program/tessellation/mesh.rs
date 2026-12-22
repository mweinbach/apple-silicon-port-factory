//! Subdivide and evaluate patches in Metal object and mesh functions.
//!
//! The object function counts a patch's primitives and launches one mesh threadgroup per
//! [`Meshlets::primitives`] of them. It either reads a control dispatch's buffers
//! ([`buffers`]) or runs the vertex and control stages itself and passes the finished
//! patch record in the payload ([`pipeline`]), which needs no buffer between stages.

use super::{
    emit::{vector, Param, Wrapper},
    *,
};
use std::fmt::Write;

/// Metal limits: 32 KiB of declared mesh output and 16 KiB of payload.
const MESH_BYTES: u32 = 32768;
const PAYLOAD_BYTES: u32 = 16384;
const PAYLOAD_HEADER: u32 = 32;
/// No domain, spacing or point mode generates more primitives per patch.
const MAX_PATCH_PRIMITIVES: u32 = 8192;
const MESH_THREADS: u32 = 32;

/// `PfTessDraw` constants of [`pipeline`], at the buffer slot [`STATE`].
pub const DRAW: usize = STATE;

/// The vertex stage as a function that reads one assembled vertex from thread memory
/// and writes its point record to threadgroup memory.
pub struct VertexStage {
    /// Its declarations, to be placed in `namespace pfVertex`.
    pub source: String,
    /// The name and argument names, in order. Arguments other than the resources in
    /// `resources` are one of the internal names below.
    pub name: String,
    pub arguments: Vec<VertexArgument>,
    pub input_words: u32,
}

pub enum VertexArgument {
    Index,
    Parameters,
    /// The Metal type of the input or output array.
    Input(String),
    Output(String),
    Resource {
        ty: String,
        name: String,
        space: &'static str,
        slot: u32,
    },
}

/// Threadgroup shape of the emitted mesh function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meshlets {
    pub threads: u32,
    pub primitives: u32,
    pub vertices: u32,
    /// Upper bound of the mesh grid of one patch.
    pub per_patch: u32,
}

fn arity(modes: Modes) -> u32 {
    match modes.domain {
        _ if modes.point_mode => 1,
        Some(Domain::Isoline) => 2,
        _ => 3,
    }
}

impl StageLayout {
    /// The mesh function shape for this evaluation stage.
    pub fn meshlets(&self) -> Meshlets {
        let arity = arity(self.modes);
        let bytes = 32 + 16 * self.locations().count() as u32;
        let vertices = (MESH_BYTES / bytes).min(252) / arity * arity;
        let primitives = vertices / arity;
        Meshlets {
            threads: MESH_THREADS,
            primitives,
            vertices,
            per_patch: MAX_PATCH_PRIMITIVES.div_ceil(primitives),
        }
    }
}

fn output(out: &mut String, layout: &StageLayout) {
    let m = layout.meshlets();
    out.push_str(crate::vulkan_tessellator_msl!());
    out.push_str(include_str!("mesh.metal"));
    out.push_str("struct PfTessVertex {\n    float4 position [[position]];\n");
    if layout.modes.point_mode {
        out.push_str("    float point_size [[point_size]];\n");
    }
    for (n, components) in layout.locations() {
        writeln!(out, "    {} loc{n} [[user(loc{n})]];", vector(components)).unwrap();
    }
    let topology = ["point", "line", "triangle"][arity(layout.modes) as usize - 1];
    writeln!(
        out,
        "}};\nusing PfTessMesh = metal::mesh<PfTessVertex, void, {}, {}, metal::topology::{topology}>;",
        m.vertices, m.primitives
    )
    .unwrap();
}

/// Count primitives from `payload.factors` and launch the mesh threadgroups.
fn launch(out: &mut String, layout: &StageLayout, spacing: &str) {
    let m = layout.meshlets();
    writeln!(
        out,
        r#"    uint pf_vertices = 0u, pf_primitives = 0u;
    vk_tess_patch_counts((object_data half*)payload.factors, 0u, {}u, {}, {spacing}, pf_vertices, pf_primitives);
    payload.pid = pid;
    grid.set_threadgroups_per_grid(uint3((pf_primitives + {}u) / {}u, 1u, 1u));
}}"#,
        layout.modes.domain.unwrap().code(),
        layout.modes.point_mode,
        m.primitives - 1,
        m.primitives
    )
    .unwrap();
}

/// The mesh function. `head` lists its leading parameters and `setup` declares `state`,
/// `patches` and `record` for `pfEvaluate`.
fn mesh_function(
    out: &mut String,
    wrapper: &Wrapper,
    layout: &StageLayout,
    name: &str,
    head: &[&str],
    setup: &str,
    (cw, spacing): (&str, &str),
) {
    let m = layout.meshlets();
    let arity = arity(layout.modes);
    let mut params = vec![
        "PfTessMesh out".to_owned(),
        "object_data const PfTessPayload& payload [[payload]]".into(),
    ];
    params.extend(head.iter().map(|s| (*s).to_owned()));
    params.extend(wrapper.params.iter().map(Param::entry));
    params.extend([
        "uint group [[threadgroup_position_in_grid]]".into(),
        "uint lane [[thread_index_in_threadgroup]]".into(),
    ]);
    let barrier = if m.threads <= 32 {
        "metal::simdgroup_barrier(metal::mem_flags::mem_threadgroup)"
    } else {
        "metal::threadgroup_barrier(metal::mem_flags::mem_threadgroup)"
    };
    writeln!(
        out,
        r#"[[mesh, max_total_threads_per_threadgroup({threads})]] void {name}(
    {params}
) {{
    threadgroup metal::packed_float3 coords[{vertices}];
    threadgroup uchar indices[{indices}];
    threadgroup uint2 counts;
    if (lane == 0u) {{
        PfTessWindow window = {{ 0u, group * {primitives}u, (group + 1u) * {primitives}u, 0u, 0u, coords, indices }};
        vk_tess_generate((object_data const half*)payload.factors, 0u, {domain}u, {cw}, {points}, {spacing}, window);
        counts = uint2(window.vertices, window.primitives);
        out.set_primitive_count(window.primitives);
    }}
    {barrier};
{setup}
    for (uint v = lane; v < counts.x; v += {threads}u) {{
        PfEvaluated result = pfEvaluate(state, patches, payload.pid, record, float3(coords[v]){forwarded});
        PfTessVertex o;
        o.position = result.position;
        o.position.y = -o.position.y;"#,
        threads = m.threads,
        vertices = m.vertices,
        indices = m.primitives * arity,
        primitives = m.primitives,
        domain = layout.modes.domain.unwrap().code(),
        points = layout.modes.point_mode,
        params = params.join(",\n    "),
        forwarded = wrapper.forwarded(),
    )
    .unwrap();
    if layout.modes.point_mode {
        out.push_str("        o.point_size = 1.0f;\n");
    }
    for (n, _) in layout.locations() {
        writeln!(out, "        o.loc{n} = result.loc{n};").unwrap();
    }
    writeln!(
        out,
        r#"        out.set_vertex(v, o);
    }}
    for (uint i = lane; i < counts.y * {arity}u; i += {}u) out.set_index(i, indices[i]);
}}"#,
        m.threads
    )
    .unwrap();
}

/// Rasterize the buffers written by a control dispatch.
pub(super) fn buffers(out: &mut String, wrapper: &Wrapper, layout: &StageLayout) -> Result<()> {
    output(out, layout);
    let m = layout.meshlets();
    let factors = layout.modes.domain.unwrap().factor_bytes() / 2;
    writeln!(
        out,
        r#"struct PfTessPayload {{ uint pid; half factors[6]; }};
[[object, max_total_threads_per_threadgroup(1), max_total_threadgroups_per_mesh_grid({})]] void {}(
    object_data PfTessPayload& payload [[payload]],
    metal::mesh_grid_properties grid,
    constant uint* state [[buffer({STATE})]],
    device const half* factors [[buffer({FACTORS})]],
    uint pid [[threadgroup_position_in_grid]]
) {{
    for (uint i = 0u; i < {factors}u; ++i) payload.factors[i] = factors[pid * {factors}u + i];"#,
        m.per_patch,
        layout.object_function().name
    )
    .unwrap();
    launch(out, layout, "state[6]");
    mesh_function(
        out,
        wrapper,
        layout,
        &layout.mesh_function().name,
        &[
            &format!("constant uint* state [[buffer({STATE})]]"),
            &format!("device const float4* patches [[buffer({PATCHES})]]"),
        ],
        "    uint record = payload.pid;",
        ("state[5] != 0u", "state[6]"),
    );
    Ok(())
}

/// Names and shapes of a complete vertex, control and evaluation pipeline.
pub struct PipelineStages {
    pub object: Function,
    pub mesh: Function,
    pub object_threads: u32,
    pub meshlets: Meshlets,
    pub payload_bytes: u32,
    /// Added to the vertex stage's own buffer, texture and sampler slots. Control
    /// resources keep the slots in their layout.
    pub vertex_base: [u32; 3],
}

/// The first slot after `params` in each argument space, starting at `first`.
fn next_slots(params: &[Param], first: [u32; 3]) -> [u32; 3] {
    let mut next = first;
    for p in params {
        let i = ["buffer", "texture", "sampler"]
            .iter()
            .position(|s| *s == p.space)
            .expect("resource argument space");
        next[i] = next[i].max(p.slot + 1);
    }
    next
}

/// Run all three stages in one object and mesh pipeline. `reserved` buffer slots at
/// `fixed..` keep their positions (the vertex stage's push constants and size table).
pub(super) fn pipeline(
    out: &mut String,
    vertex: &VertexStage,
    (control, control_layout): (&Wrapper, &StageLayout),
    (evaluation, layout): (&Wrapper, &StageLayout),
    fixed: u32,
) -> Result<PipelineStages> {
    let modes = control_layout.modes.merge(layout.modes)?;
    let domain = modes.domain.ok_or_else(|| invalid("missing domain"))?;
    let points = modes.output_points.ok_or_else(|| invalid("missing output size"))?;
    let (point, patch) = control_layout.output_slots();
    let slots = control_layout.input_slots();
    let payload_bytes = PAYLOAD_HEADER + 16 * (patch + points * point);
    if payload_bytes > PAYLOAD_BYTES {
        return Err(unsupported("patch record exceeds the Metal object payload"));
    }
    let base = next_slots(&control.params, [FIRST_RESOURCE, 0, 0]);
    let mut vertex_params = vec![];
    let mut call = vec![];
    for a in &vertex.arguments {
        call.push(match a {
            VertexArgument::Index => "uint3(v, 0u, 0u)".to_owned(),
            VertexArgument::Parameters => "vertexParams".into(),
            VertexArgument::Input(ty) => {
                format!("*reinterpret_cast<thread pfVertex::{ty} const*>(&words[0])")
            }
            VertexArgument::Output(ty) => {
                format!("*reinterpret_cast<threadgroup pfVertex::{ty}*>(&vertices[0])")
            }
            VertexArgument::Resource {
                ty,
                name,
                space,
                slot,
            } => {
                let (index, limit) = match *space {
                    "buffer" => (0, fixed),
                    "texture" => (1, 128),
                    _ => (2, 16),
                };
                let slot = if index == 0 && *slot >= fixed {
                    *slot
                } else {
                    slot + base[index]
                };
                if index == 0 && slot > 30 || index != 0 && slot >= limit {
                    return Err(unsupported("too many resources for one object stage"));
                }
                let name = format!("pfv_{name}");
                vertex_params.push(Param {
                    ty: ty.clone(),
                    name: name.clone(),
                    space,
                    slot,
                });
                name
            }
        });
    }
    let used: Vec<_> = vertex_params
        .iter()
        .chain(&control.params)
        .map(|p| (p.space, p.slot))
        .collect();
    if base[0] > fixed || (1..used.len()).any(|i| used[..i].contains(&used[i])) {
        return Err(unsupported("too many buffers for one object stage"));
    }

    output(out, layout);
    out.push_str(crate::vulkan_vertex_pull_msl!());
    let threads = control_layout.threads_per_patch;
    let m = layout.meshlets();
    let id = crate::hash::hash128(
        &serde_json::to_vec(&(SCHEMA, "pipeline/v2", control_layout, layout, &vertex.source))
            .expect("serializable stage layouts"),
    );
    let object = Function {
        name: format!("pf_tess_pipeline_object_{id:032x}"),
        kind: FunctionKind::Object,
    };
    let mesh = Function {
        name: format!("pf_tess_pipeline_mesh_{id:032x}"),
        kind: FunctionKind::Mesh,
    };
    let state = |input: &str| {
        format!(
            "    const uint state[5] = {{ {input}, {points}u, {point}u, {patch}u, {}u }};",
            domain.edges()
        )
    };
    let spacing = format!("{}u", modes.effective_spacing().code());
    let cw = (modes.order == Some(Order::Cw)).to_string();
    let mut params: Vec<String> = vec![
        "object_data PfTessPayload& payload [[payload]]".into(),
        "metal::mesh_grid_properties grid".into(),
        format!("constant PfTessDraw& draw [[buffer({DRAW})]]"),
    ];
    params.extend(control.params.iter().chain(&vertex_params).map(Param::entry));
    params.extend([
        "uint2 group [[threadgroup_position_in_grid]]".into(),
        "uint lane [[thread_index_in_threadgroup]]".into(),
    ]);
    let obj_barrier = if threads <= 32 {
        "metal::simdgroup_barrier(metal::mem_flags::mem_threadgroup)"
    } else {
        "metal::threadgroup_barrier(metal::mem_flags::mem_threadgroup)"
    };
    writeln!(
        out,
        r#"namespace pfVertex {{
{}
}}
struct PfTessPayload {{ uint pid; half factors[6]; uint _pad[4]; float4 patch[{}]; }};
static_assert(sizeof(PfTessPayload) == {payload_bytes}, "tessellation payload");
struct PfTessDraw {{
    vk_unpack_verts_params pull;
    uint first_patch;
    uint input_points;
}};
[[object, max_total_threads_per_threadgroup({threads}), max_total_threadgroups_per_mesh_grid({})]] void {}(
    {}
) {{
    uint pid = draw.first_patch + group.x;
    uint inst = draw.pull.instance_id + group.y;
{}
    threadgroup float4 vertices[{}];
    for (uint v = lane; v < state[0]; v += {threads}u) {{
        uint words[{}] = {{}};
        vk_pull_vertex_inst(draw.pull, pid * state[0] + v, inst, (thread uint*)words);
        pfVertex::PfTessVsParams vertexParams = {{ ~0u, draw.pull.first_vertex, inst, 0u, {slots}u }};
        pfVertex::{}({});
    }}
    {obj_barrier};
    object_data float4* patches = payload.patch;
    object_data half* factors = payload.factors;
    uint record = 0u;"#,
        vertex.source,
        patch + points * point,
        m.per_patch,
        object.name,
        params.join(",\n    "),
        state("draw.input_points"),
        MAX_POINTS * slots,
        vertex.input_words.max(1),
        vertex.name,
        call.join(", ")
    )
    .unwrap();
    control.control_body(out, control_layout);
    launch(out, layout, &spacing);
    mesh_function(
        out,
        evaluation,
        layout,
        &mesh.name,
        &[],
        &format!(
            "{}\n    object_data const float4* patches = payload.patch;\n    uint record = 0u;",
            state("0u")
        ),
        (&cw, &spacing),
    );
    Ok(PipelineStages {
        object,
        mesh,
        object_threads: threads,
        meshlets: m,
        payload_bytes,
        vertex_base: base,
    })
}
