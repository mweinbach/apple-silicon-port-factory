//! Generate the compute and raster wrappers from the same wire layout
//! returned to the host. All vertex and geometry transforms use Vulkan
//! coordinates. Only the final Metal position changes viewport convention.

use super::{
    import::Module,
    layout::{self, Layout},
    *,
};
use std::fmt::Write;

/// `GeometryMeshDraw` constants. The compute expansion uses this slot for its input.
pub const MESH_DRAW_SLOT: usize = 0;

pub(super) struct StageCode {
    pub info: StageInfo,
    pub modes: Option<Modes>,
    layout: Layout,
    body: String,
}

pub(super) fn stage(
    m: &Module,
    producer: Option<&StageCode>,
    resources: &mut Resources,
) -> Result<StageCode> {
    let layout = layout::build(m, producer.map(|p| &p.info), resources)?;
    let (info, body) = body::lower(m, &layout)?;
    Ok(StageCode {
        info,
        modes: m.modes,
        layout,
        body,
    })
}

fn entry_resources(i: &Interface, fragment: bool) -> String {
    let mut args = String::new();
    for b in &i.bindings {
        if b.views
            .iter()
            .any(|v| (v.stage == Source::Fragment) == fragment)
        {
            let qual = if b.resource.is_writable() {
                "device"
            } else {
                "device const"
            };
            write!(args, ", {qual} uint *b{0} [[buffer({0})]]", b.slot).unwrap();
        }
    }
    for t in &i.textures {
        if t.stages.iter().any(|&s| (s == Source::Fragment) == fragment) {
            write!(
                args,
                ", metal::texture2d<{0}, metal::{1}> t{2} [[texture({2})]]",
                t.kind.msl_scalar(),
                t.access.msl(),
                t.slot
            )
            .unwrap();
        }
    }
    for smp in &i.samplers {
        if smp
            .stages
            .iter()
            .any(|&s| (s == Source::Fragment) == fragment)
        {
            write!(args, ", metal::sampler smp{0} [[sampler({0})]]", smp.slot).unwrap();
        }
    }
    args
}

fn stage_run_params(i: &Interface, stage: Source) -> String {
    let mut args = String::new();
    for b in &i.bindings {
        if b.resource.is_storage() && b.views.iter().any(|v| v.stage == stage) {
            let qual = if b.resource.is_writable() {
                "device"
            } else {
                "device const"
            };
            write!(args, ", {qual} uint *b{}", b.slot).unwrap();
        }
    }
    for t in &i.textures {
        if t.stages.contains(&stage) {
            write!(
                args,
                ", metal::texture2d<{0}, metal::{1}> t{2}",
                t.kind.msl_scalar(),
                t.access.msl(),
                t.slot
            )
            .unwrap();
        }
    }
    for smp in &i.samplers {
        if smp.stages.contains(&stage) {
            write!(args, ", metal::sampler smp{}", smp.slot).unwrap();
        }
    }
    args
}

fn stage_run_args(i: &Interface, stage: Source) -> String {
    let mut args = String::new();
    for b in &i.bindings {
        if b.resource.is_storage() && b.views.iter().any(|v| v.stage == stage) {
            write!(args, ", b{}", b.slot).unwrap();
        }
    }
    for t in &i.textures {
        if t.stages.contains(&stage) {
            write!(args, ", t{}", t.slot).unwrap();
        }
    }
    for smp in &i.samplers {
        if smp.stages.contains(&stage) {
            write!(args, ", smp{}", smp.slot).unwrap();
        }
    }
    args
}

fn append(s: &mut String, gs: &StageCode, i: &Interface) -> Result<()> {
    writeln!(
        s,
        r#"inline void append(thread Stream& stream, thread const State& s) {{
    if (stream.emitted >= {}u) {{ stream.overflow = 1; return; }}
    uint index = stream.vertexBase + stream.emitted++;
    device uint *dst = stream.vertices + index * {}u;
    dst[0] = stream.strip;"#,
        i.modes.max_vertices, i.vertex.words
    )
    .unwrap();
    for (offset, f) in &i.vertex.fields {
        let src = gs.layout.lookup(false, f.semantic)?;
        for c in 0..f.lanes {
            writeln!(
                s,
                "    dst[{}] = as_type<uint>({src}{});",
                offset + c,
                lane(f.lanes, c)
            )
            .unwrap();
        }
    }
    let arity = i.modes.output.arity();
    writeln!(s, "    assemble(stream, {arity}u, index);\n}}").unwrap();
    if !i.mesh {
        return Ok(());
    }
    writeln!(
        s,
        r#"inline void append(thread MeshStream& stream, thread const State& s) {{
    if (stream.emitted >= {}u) {{ stream.overflow = 1; return; }}
    uint index = stream.emitted++;
    Raster out;"#,
        i.modes.max_vertices
    )
    .unwrap();
    raster_values(s, i, |semantic| {
        let (_, f) = vertex_field(i, semantic)?;
        let src = gs.layout.lookup(false, semantic)?;
        let lanes: Vec<_> = (0..f.lanes)
            .map(|c| format!("{src}{}", lane(f.lanes, c)))
            .collect();
        Ok(format!("{}({})", f.scalar.msl(f.lanes), lanes.join(", ")))
    })?;
    writeln!(
        s,
        "    stream.mesh.set_vertex(stream.vertexBase + index, out);\n    assemble(stream, {arity}u, index);\n}}"
    )
    .unwrap();
    Ok(())
}

fn lane(lanes: u32, c: u32) -> String {
    if lanes == 1 {
        String::new()
    } else {
        format!("[{c}]")
    }
}

fn vertex_field(i: &Interface, semantic: Semantic) -> Result<&(u32, Field)> {
    i.vertex
        .fields
        .iter()
        .find(|(_, f)| f.semantic == semantic)
        .ok_or_else(|| invalid(format!("missing raster field {semantic:?}")))
}

fn varyings(i: &Interface) -> impl Iterator<Item = &Field> {
    i.stages
        .iter()
        .filter(|s| s.stage == Source::Fragment)
        .flat_map(|s| s.inputs.iter().filter(|f| f.defined))
}

/// Fill `Raster out` from a source of final geometry outputs.
fn raster_values(
    s: &mut String,
    i: &Interface,
    read: impl Fn(Semantic) -> Result<String>,
) -> Result<()> {
    writeln!(
        s,
        "  out.position = {};\n  out.position.y = -out.position.y;",
        read(Semantic::Position)?
    )
    .unwrap();
    if i.modes.output == Output::Points {
        let size = if vertex_field(i, Semantic::PointSize).is_ok() {
            read(Semantic::PointSize)?
        } else {
            "1.0f".into()
        };
        writeln!(s, "  out.size = {size};").unwrap();
    }
    for f in varyings(i) {
        let Semantic::Location(n) = f.semantic else {
            return Err(unsupported("fragment builtin"));
        };
        writeln!(s, "  out.v{n} = {};", read(f.semantic)?).unwrap();
    }
    Ok(())
}

/// Declare the rasterizer record and, for a mesh program, its output stream.
fn raster_types(s: &mut String, i: &Interface) -> Result<()> {
    let mut members = String::new();
    for f in varyings(i) {
        let Semantic::Location(n) = f.semantic else {
            return Err(unsupported("fragment builtin"));
        };
        let qualifier = match f.interpolation {
            Interpolation::Perspective => "center_perspective",
            Interpolation::Linear => "center_no_perspective",
            Interpolation::Flat => "flat",
        };
        writeln!(
            members,
            "  {} v{n} [[user(loc{n}), {qualifier}]];",
            f.scalar.msl(f.lanes)
        )
        .unwrap();
    }
    // point_size is vertex-only, so keep fragment varyings in their own record.
    let size = if i.modes.output == Output::Points {
        "  float size [[point_size]];\n"
    } else {
        ""
    };
    writeln!(
        s,
        "struct Raster {{\n  float4 position [[position]];\n{size}{members}}};\nstruct Varyings {{\n{members}}};"
    )
    .unwrap();
    if i.mesh {
        s.push_str(crate::vulkan_vertex_pull_msl!());
        let topology = match i.modes.output {
            Output::Points => "point",
            Output::LineStrip => "line",
            Output::TriangleStrip => "triangle",
        };
        let pack = i.mesh_pack();
        writeln!(
            s,
            r#"using RasterMesh = metal::mesh<Raster, void, {}, {}, metal::topology::{topology}>;"#,
            i.modes.max_vertices * pack,
            i.max_primitives().max(1) * pack
        )
        .unwrap();
        s.push_str(include_str!("mesh.metal"));
    }
    Ok(())
}

/// Run geometry invocation `tid` over `stream`. `fetch` names the word array and
/// base expression that hold assembled vertex `primitive * n + v`.
fn invocation(
    s: &mut String,
    vs: Option<&StageCode>,
    gs: &StageCode,
    i: &Interface,
    fetch: (&str, &str),
) -> Result<()> {
    let n = i.modes.input.vertices();
    let k = i.modes.invocations;
    let (words, base) = fetch;
    s.push_str("    gs::State s;");
    s.push_str(&gs.layout.unpack);
    for f in &gs.info.inputs {
        let value = match f.semantic {
            Semantic::PrimitiveId => "as_type<int>(primitive)".into(),
            Semantic::InvocationId => format!("int(tid % {k}u)"),
            _ => continue,
        };
        writeln!(s, "    {} = {value};", gs.layout.lookup(true, f.semantic)?).unwrap();
    }
    writeln!(
        s,
        "    for (uint v = 0; v < {n}u; ++v) {{\n      {base}"
    )
    .unwrap();
    if let Some(vs) = vs {
        s.push_str("      vs::State vs_state;\n");
        s.push_str(&vs.layout.unpack.replace("s.g", "vs_state.g"));
    }
    for (offset, f) in &i.input.fields {
        let mut dst = vs
            .unwrap_or(gs)
            .layout
            .lookup(true, f.semantic)?
            .to_string();
        if vs.is_some() {
            dst = dst.replace("s.g", "vs_state.g");
        }
        let value = layout::read_words(words, &format!("base + {offset}u"), f.scalar, f.lanes);
        writeln!(s, "      {dst} = {value};").unwrap();
    }
    if let Some(vs) = vs {
        writeln!(
            s,
            "      vs::run(vs_state{});",
            stage_run_args(i, Source::Vertex)
        )
        .unwrap();
        for f in gs.info.inputs.iter().filter(|f| {
            f.defined && !matches!(f.semantic, Semantic::PrimitiveId | Semantic::InvocationId)
        }) {
            let dst = gs.layout.lookup(true, f.semantic)?;
            let src = vs
                .layout
                .lookup(false, f.semantic)?
                .replace("s.g", "vs_state.g");
            writeln!(s, "      {dst} = {src};").unwrap();
        }
    }
    writeln!(
        s,
        "    }}\n    gs::run(s, stream{});",
        stage_run_args(i, Source::Geometry)
    )
    .unwrap();
    Ok(())
}

fn expand(s: &mut String, vs: Option<&StageCode>, gs: &StageCode, i: &Interface) -> Result<()> {
    writeln!(
        s,
        r#"
kernel void pf_geometry_expand(device const uint *input [[buffer(0)]],
    device uint *vertices [[buffer(1)]], device uint *indices [[buffer(2)]],
    device Draw *draws [[buffer(3)]]{}, uint tid [[thread_position_in_grid]]) {{
    uint primitive = tid / {}u;
    uint indexBase = tid * {}u;
    Stream stream = {{ vertices, indices + indexBase, tid * {}u, indexBase, 0, 0, 0, 0 }};"#,
        entry_resources(i, false),
        i.modes.invocations,
        i.indices_per_invocation,
        i.modes.max_vertices
    )
    .unwrap();
    let base = format!(
        "uint base = (primitive * {}u + v) * {}u;",
        i.modes.input.vertices(),
        i.input.words
    );
    invocation(s, vs, gs, i, ("input", &base))?;
    s.push_str(
        r#"    draws[tid] = Draw{stream.overflow ? 0u : stream.count, 1u, stream.indexBase,
                      0u, stream.emitted, stream.overflow};
}
"#,
    );
    Ok(())
}

/// The same invocation as [`expand`], with vertices pulled from the bound vertex
/// buffers and results handed to the rasterizer inside the render pass.
fn mesh(s: &mut String, vs: Option<&StageCode>, gs: &StageCode, i: &Interface) -> Result<()> {
    let pack = i.mesh_pack();
    let inv = i.modes.invocations;
    let arity = i.modes.output.arity();
    let max_v = i.modes.max_vertices.max(1);
    let idx_per_inv = (i.max_primitives().max(1) * arity).max(1);
    let base = format!(
        "const uint base = 0u;\n      uint words[{}] = {{}};\n      vk_pull_vertex_inst(draw.pull, primitive * {}u + v, inst, (thread uint*)words);",
        i.input.words,
        i.modes.input.vertices()
    );
    if pack == 1 {
        writeln!(
            s,
            r#"
[[mesh, max_total_threads_per_threadgroup(1)]] void pf_geometry_mesh(RasterMesh out,
    constant GeometryMeshDraw& draw [[buffer({MESH_DRAW_SLOT})]]{}, uint2 group [[threadgroup_position_in_grid]]) {{
    uint tid = draw.first + group.x;
    if (tid >= draw.count) {{ out.set_primitive_count(0u); return; }}
    uint inst = draw.pull.instance_id + group.y;
    uint primitive = tid / {inv}u;
    MeshStream stream = {{ out, 0u, nullptr, 0, 0, 0, 0 }};"#,
            entry_resources(i, false),
        )
        .unwrap();
        invocation(s, vs, gs, i, ("words", &base))?;
        s.push_str("    out.set_primitive_count(stream.overflow ? 0u : stream.primitives);\n}\n");
    } else {
        writeln!(
            s,
            r#"
[[mesh, max_total_threads_per_threadgroup({pack})]] void pf_geometry_mesh(RasterMesh out,
    constant GeometryMeshDraw& draw [[buffer({MESH_DRAW_SLOT})]]{}, uint2 group [[threadgroup_position_in_grid]],
    uint lane [[thread_index_in_threadgroup]]) {{
    uint tid = draw.first + group.x * {pack}u + lane;
    uint inst = draw.pull.instance_id + group.y;
    uint primitive = tid / {inv}u;
    thread uchar local_idx[{idx_per_inv}];
    MeshStream stream = {{ out, lane * {max_v}u, local_idx, 0, 0, 0, 0 }};
    if (tid < draw.count) {{"#,
            entry_resources(i, false),
        )
        .unwrap();
        invocation(s, vs, gs, i, ("words", &base))?;
        writeln!(
            s,
            r#"    }}
    uint my_prims = (tid < draw.count && !stream.overflow) ? stream.primitives : 0u;
    uint prim_base = metal::simd_prefix_exclusive_sum(my_prims);
    uint total_prims = metal::simd_sum(my_prims);
    if (my_prims > 0u) {{
        uint out_base = prim_base * {arity}u;
        uint v_base = lane * {max_v}u;
        for (uint k = 0u; k < my_prims * {arity}u; ++k) {{
            out.set_index(out_base + k, v_base + uint(local_idx[k]));
        }}
    }}
    if (lane == 0u) out.set_primitive_count(total_prims);
}}"#
        )
        .unwrap();
    }
    Ok(())
}

fn raster(s: &mut String, fs: &StageCode, i: &Interface) -> Result<()> {
    writeln!(
        s,
        r#"vertex Raster pf_geometry_fetch(device const uint *vertices [[buffer(1)]],
    device const uint *indices [[buffer(2)]], uint id [[vertex_id]]) {{
    uint base = indices[id] * {}u;
    Raster out;"#,
        i.vertex.words
    )
    .unwrap();
    raster_values(s, i, |semantic| {
        let (offset, f) = vertex_field(i, semantic)?;
        Ok(layout::read_words(
            "vertices",
            &format!("base + {offset}u"),
            f.scalar,
            f.lanes,
        ))
    })?;
    let mut shade = fs.layout.unpack.clone();
    for f in varyings(i) {
        let Semantic::Location(n) = f.semantic else {
            return Err(unsupported("fragment builtin"));
        };
        writeln!(
            shade,
            "  {} = input.v{n};",
            fs.layout.lookup(true, f.semantic)?
        )
        .unwrap();
    }
    let mut args = if varyings(i).next().is_some() {
        ", Varyings input [[stage_in]]".to_owned()
    } else {
        String::new()
    };
    args.push_str(&entry_resources(i, true));
    writeln!(
        s,
        r#"    return out;
}}
fragment float4 pf_geometry_shade({}) {{
    fs::State s;
{shade}
    fs::run(s{});
    return {};
}}"#,
        args.trim_start_matches(", "),
        stage_run_args(i, Source::Fragment),
        fs.layout.lookup(false, Semantic::Location(0))?
    )
    .unwrap();
    Ok(())
}

pub(super) fn program(stages: &[StageCode], i: &Interface) -> Result<String> {
    let mut s = include_str!("stream.metal").to_owned();
    if i.renders() {
        raster_types(&mut s, i)?;
    }
    for stage in stages {
        writeln!(
            s,
            "namespace {} {{\n{}",
            stage.info.stage.ns(),
            stage.layout.state
        )
        .unwrap();
        // The same body emits into buffers or directly into a mesh.
        let (template, stream) = if stage.modes.is_some() {
            append(&mut s, stage, i)?;
            ("template<typename S>\n", ", thread S& stream")
        } else {
            ("", "")
        };
        let res_params = stage_run_params(i, stage.info.stage);
        writeln!(
            s,
            "{template}inline void run(thread State& s{stream}{res_params}) {{\n{}\n}}\n}}",
            stage.body
        )
        .unwrap();
    }
    let get = |kind| stages.iter().find(|s| s.info.stage == kind);
    let vs = get(Source::Vertex);
    let gs = get(Source::Geometry).ok_or_else(|| invalid("missing geometry"))?;
    expand(&mut s, vs, gs, i)?;
    if i.mesh {
        mesh(&mut s, vs, gs, i)?;
    }
    if let Some(fs) = get(Source::Fragment) {
        raster(&mut s, fs, i)?;
    }
    Ok(s)
}
