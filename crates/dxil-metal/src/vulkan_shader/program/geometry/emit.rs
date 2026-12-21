//! Generate the compute and raster wrappers from the same wire layout
//! returned to the host. All vertex and geometry transforms use Vulkan
//! coordinates. Only the final Metal position changes viewport convention.

use super::{
    import::Module,
    layout::{self, Layout},
    *,
};
use std::fmt::Write;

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
            let sub = if f.lanes == 1 {
                String::new()
            } else {
                format!("[{c}]")
            };
            writeln!(s, "    dst[{}] = as_type<uint>({src}{sub});", offset + c).unwrap();
        }
    }
    writeln!(
        s,
        "    assemble(stream, {}u, index);\n}}",
        i.modes.output.arity()
    )
    .unwrap();
    Ok(())
}

fn expand(s: &mut String, vs: Option<&StageCode>, gs: &StageCode, i: &Interface) -> Result<()> {
    let n = i.modes.input.vertices();
    let k = i.modes.invocations;
    writeln!(
        s,
        r#"
kernel void pf_geometry_expand(device const uint *input [[buffer(0)]],
    device uint *vertices [[buffer(1)]], device uint *indices [[buffer(2)]],
    device Draw *draws [[buffer(3)]]{}, uint tid [[thread_position_in_grid]]) {{
    uint primitive = tid / {k}u;
    uint indexBase = tid * {}u;
    Stream stream = {{ vertices, indices + indexBase, tid * {}u, indexBase, 0, 0, 0, 0 }};
    gs::State s;"#,
        entry_resources(i, false),
        i.indices_per_invocation,
        i.modes.max_vertices
    )
    .unwrap();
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
        "    for (uint v = 0; v < {n}u; ++v) {{\n      uint base = (primitive * {n}u + v) * {}u;",
        i.input.words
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
        let value = layout::read_words("input", &format!("base + {offset}u"), f.scalar, f.lanes);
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
        r#"    }}
    gs::run(s, stream{});
    draws[tid] = Draw{{stream.overflow ? 0u : stream.count, 1u, stream.indexBase,
                      0u, stream.emitted, stream.overflow}};
}}"#,
        stage_run_args(i, Source::Geometry)
    )
    .unwrap();
    Ok(())
}

fn raster(s: &mut String, fs: &StageCode, i: &Interface) -> Result<()> {
    let read = |semantic| -> Result<String> {
        let (offset, f) = i
            .vertex
            .fields
            .iter()
            .find(|(_, f)| f.semantic == semantic)
            .ok_or_else(|| invalid(format!("missing raster field {semantic:?}")))?;
        Ok(layout::read_words(
            "vertices",
            &format!("base + {offset}u"),
            f.scalar,
            f.lanes,
        ))
    };
    s.push_str("struct Raster {\n  float4 position [[position]];\n");
    let mut fetch = format!(
        "  out.position = {};\n  out.position.y = -out.position.y;\n",
        read(Semantic::Position)?
    );
    if i.modes.output == Output::Points {
        s.push_str("  float size [[point_size]];\n");
        let size = if i
            .vertex
            .fields
            .iter()
            .any(|(_, f)| f.semantic == Semantic::PointSize)
        {
            read(Semantic::PointSize)?
        } else {
            "1.0f".into()
        };
        writeln!(fetch, "  out.size = {size};").unwrap();
    }
    let mut shade = fs.layout.unpack.clone();
    // point_size is vertex-only, so keep fragment varyings in their own record.
    let mut fragment = String::from("struct Varyings {\n");
    for f in fs.info.inputs.iter().filter(|f| f.defined) {
        let Semantic::Location(n) = f.semantic else {
            return Err(unsupported("fragment builtin"));
        };
        let qualifier = match f.interpolation {
            Interpolation::Perspective => "center_perspective",
            Interpolation::Linear => "center_no_perspective",
            Interpolation::Flat => "flat",
        };
        let member = format!(
            "  {} v{n} [[user(loc{n}), {qualifier}]];\n",
            f.scalar.msl(f.lanes)
        );
        s.push_str(&member);
        fragment.push_str(&member);
        writeln!(fetch, "  out.v{n} = {};", read(f.semantic)?).unwrap();
        writeln!(
            shade,
            "  {} = input.v{n};",
            fs.layout.lookup(true, f.semantic)?
        )
        .unwrap();
    }
    fragment.push_str("};");
    let has_inputs = fs.info.inputs.iter().any(|f| f.defined);
    let mut args = if has_inputs {
        ", Varyings input [[stage_in]]".to_owned()
    } else {
        String::new()
    };
    args.push_str(&entry_resources(i, true));
    let fs_args = stage_run_args(i, Source::Fragment);
    writeln!(
        s,
        r#"}};
{fragment}
vertex Raster pf_geometry_fetch(device const uint *vertices [[buffer(1)]],
    device const uint *indices [[buffer(2)]], uint id [[vertex_id]]) {{
    uint base = indices[id] * {}u;
    Raster out;
{fetch}
    return out;
}}
fragment float4 pf_geometry_shade({}) {{
    fs::State s;
{shade}
    fs::run(s{fs_args});
    return {};
}}"#,
        i.vertex.words,
        args.trim_start_matches(", "),
        fs.layout.lookup(false, Semantic::Location(0))?
    )
    .unwrap();
    Ok(())
}

pub(super) fn program(stages: &[StageCode], i: &Interface) -> Result<String> {
    let mut s = include_str!("stream.metal").to_owned();
    for stage in stages {
        writeln!(
            s,
            "namespace {} {{\n{}",
            stage.info.stage.ns(),
            stage.layout.state
        )
        .unwrap();
        let stream = if stage.modes.is_some() {
            append(&mut s, stage, i)?;
            ", thread Stream& stream"
        } else {
            ""
        };
        let res_params = stage_run_params(i, stage.info.stage);
        writeln!(
            s,
            "inline void run(thread State& s{stream}{res_params}) {{\n{}\n}}\n}}",
            stage.body
        )
        .unwrap();
    }
    let get = |kind| stages.iter().find(|s| s.info.stage == kind);
    expand(
        &mut s,
        get(Source::Vertex),
        get(Source::Geometry).ok_or_else(|| invalid("missing geometry"))?,
        i,
    )?;
    if let Some(fs) = get(Source::Fragment) {
        raster(&mut s, fs, i)?;
    }
    Ok(s)
}
