use super::*;
use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline};
use ShaderStage::*;

pub(super) const VS: &str = r#"#version 450 core
layout(location=3) in vec2 p;
layout(location=1) out vec2 uv;
uniform mat4 transform;
void main() {
    uv = p * 0.5 + 0.5;
    gl_Position = transform * vec4(p, -0.5, 1.0);
    if (gl_VertexID == 0) return;
}
"#;
pub(super) const FS: &str = r#"#version 450
layout(location=1) in vec2 coord;
out vec4 color;
layout(binding=1) uniform sampler2D tex;
layout(location=5) uniform vec4 tint;
void main() { color = texture(tex, coord) * tint; }
"#;
pub(super) const CS: &str = r#"#version 430
layout(local_size_x=4,local_size_y=2) in;
layout(std140,binding=3) uniform Params { uvec4 bias; } p;
layout(std430,binding=3) buffer Words { uint data[]; } b;
uniform uint factor;
void main() {
    uint i = gl_GlobalInvocationID.x + gl_GlobalInvocationID.y * 8u;
    if (i < uint(b.data.length())) b.data[i] = b.data[i] * factor + p.bias.x;
}
"#;

fn trans(src: &str, stage: ShaderStage) -> Result<Translation, Error> {
    translate(
        src,
        stage,
        true,
        super::super::MetalTarget::macos(27, 0).msl,
    )
}

// Metadata-only fixture. No pretend library is ever handed to Metal.
fn interface(src: &str, stage: ShaderStage) -> CompiledShader {
    let t = trans(src, stage).unwrap();
    let out = t.shader.translation();
    CompiledShader {
        producer: ShaderProducer::Naga,
        native_bindings: Some(NativeBindings::OpenGl(Box::new(t.metadata))),
        metallib: Vec::new(),
        function_name: out.metal_function_name.clone(),
        stage,
        reflection: out.reflection.clone(),
        key: 7,
    }
}

#[test]
fn recipe_preflight_uses_original_translations_without_libraries() {
    use crate::pso_manifest::{OpenGlRecipe, OpenGlStage};
    let v = trans(VS, Vertex).unwrap().metadata;
    let f = trans(FS, Fragment).unwrap().metadata;
    let c = trans(CS, Compute).unwrap().metadata;
    let stage = |m: &StageMetadata| {
        assert!(m.build.is_none());
        OpenGlStage {
            source_hash: m.original_hash,
            optimize: m.optimize,
        }
    };
    let graphics = OpenGlRecipe::Graphics {
        vertex: stage(&v),
        fragment: stage(&f),
    };
    let compute = OpenGlRecipe::Compute { compute: stage(&c) };
    graphics.preflight(&[(Vertex, &v), (Fragment, &f)]).unwrap();
    compute.preflight(&[(Compute, &c)]).unwrap();
    assert!(graphics.preflight(&[(Fragment, &f), (Vertex, &v)]).is_err());
    assert!(graphics.preflight(&[(Vertex, &v)]).is_err());
    let mut other = f.clone();
    other.optimize = !other.optimize;
    assert!(graphics
        .preflight(&[(Vertex, &v), (Fragment, &other)])
        .is_err());
    let changed = trans(&format!("{FS} "), Fragment).unwrap().metadata;
    assert!(graphics
        .preflight(&[(Vertex, &v), (Fragment, &changed)])
        .is_err());
    let bad = trans("#version 450 core\nlayout(location=14) in vec3 x; out vec4 rgba; void main(){rgba=vec4(x,1);}", Fragment).unwrap().metadata;
    let mismatch = OpenGlRecipe::Graphics {
        vertex: stage(&v),
        fragment: stage(&bad),
    };
    assert!(mismatch
        .preflight(&[(Vertex, &v), (Fragment, &bad)])
        .unwrap_err()
        .contains("unmatched"));
}

#[test]
fn original_interfaces_link_and_round_trip() {
    let vs = interface(VS, Vertex);
    let fs = interface(FS, Fragment);
    let cs = interface(CS, Compute);
    let layout = link(&[&vs, &fs]).unwrap();
    assert_eq!(layout.attributes[0].location, 3);
    assert_eq!(layout.uniforms[&5].name, "tint");
    assert!(layout
        .uniforms
        .values()
        .any(|u| u.name == "tex" && u.unit == 1));
    let meta = metadata(&cs).unwrap();
    assert_eq!(meta.blocks.len(), 2);
    assert!(meta.blocks.iter().all(|b| b.binding == 3));
    assert_eq!(meta.sizes_words, 1);
    assert!(meta
        .blocks
        .iter()
        .any(|b| b.writable && b.size_index == Some(0)));
    assert_eq!(cs.reflection.threadgroup_size(), Some([4, 2, 1]));
    for s in [&vs, &fs, &cs] {
        let mut w = crate::wire::Writer::default();
        metadata(s).unwrap().encode(&mut w);
        let decode = |b: &[u8]| StageMetadata::decode(&mut crate::wire::Reader::new(b));
        assert_eq!(&decode(&w.buf).unwrap(), metadata(s).unwrap());
        w.buf.pop();
        assert!(decode(&w.buf).is_err());
        assert!(validate_artifact(s).is_err());
    }
    let wrong = interface(&FS.replace("location=1", "location=0"), Fragment);
    assert!(link(&[&vs, &wrong])
        .unwrap_err()
        .to_string()
        .contains("coord"));
    assert!(link(&[&vs, &cs]).is_err());
    assert!(link(&[&cs]).is_ok());
}

#[test]
fn later_explicit_locations_reserve_their_slots_before_implicit_assignment() {
    let vs = "#version 450\n\
        in vec2 pos; layout(location=0) in vec4 tint; in float z;\n\
        noperspective out vec2 uv; layout(location=0) out vec4 color;\n\
        void main(){gl_Position=vec4(pos,z,1); uv=pos; color=tint;}";
    let fs = "#version 450\n\
        noperspective in vec2 uv; layout(location=0) in vec4 color; out vec4 c;\n\
        void main(){c=vec4(uv,color.ba);}";
    let v = interface(vs, Vertex);
    let f = interface(fs, Fragment);
    let layout = link(&[&v, &f]).unwrap();
    let slots = |vars: &[Variable]| {
        vars.iter()
            .map(|v| (v.location, v.explicit))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        slots(&layout.attributes),
        [(1, false), (0, true), (2, false)]
    );
    assert_eq!(
        slots(&metadata(&v).unwrap().outputs),
        [(1, false), (0, true)]
    );
    assert_eq!(
        slots(&metadata(&f).unwrap().inputs),
        [(1, false), (0, true)]
    );
    assert_eq!(slots(&metadata(&f).unwrap().outputs), [(0, false)]);
    assert!(trans(
        &vs.replace("in vec2 pos", "layout(location=0) in vec2 pos"),
        Vertex
    )
    .is_err());
    let full = (0..MAX_ATTRIBUTES)
        .map(|n| format!("layout(location={n}) in float a{n};\n"))
        .collect::<String>();
    let overflow =
        format!("#version 450\nin vec2 pos; {full}void main(){{gl_Position=vec4(pos,0,1);}}");
    assert!(trans(&overflow, Vertex).is_err());
}

#[test]
fn rejects_vulkan_conventions_and_unsupported_interfaces() {
    for (src, stage, why) in [
        (
            VS.replace("gl_VertexID", "gl_VertexIndex"),
            Vertex,
            "gl_VertexIndex",
        ),
        (CS.replace("std140", "std140,set=0"), Compute, "set"),
        (CS.replace("std430", "std140"), Compute, "std430"),
        (CS.replace("uint data[]", "vec3 data[]"), Compute, "vec3"),
        (
            FS.replace("out vec4", "layout(location=1) out vec4"),
            Fragment,
            "single vec4",
        ),
        (
            FS.replace("texture(tex", "textureLod(bad"),
            Fragment,
            "parse",
        ),
        (FS.replace(" in vec2", " flat in vec2"), Fragment, "flat"),
        (
            VS.replace("void main()", "#define V gl_VertexIndex\nvoid main()"),
            Vertex,
            "#",
        ),
        (VS.replace("gl_Position", "other"), Vertex, "gl_Position"),
        (
            VS.replace("void main()", "float main()"),
            Vertex,
            "void main",
        ),
        (
            CS.replace("b.data[i]", "b.missing[i]"),
            Compute,
            "unknown member",
        ),
        (
            CS.replace("std140,binding=3", "push_constant"),
            Compute,
            "push_constant",
        ),
        (
            FS.replace("tex, coord", "tex, gl_FragCoord.xy"),
            Vertex,
            "gl_FragCoord",
        ),
    ] {
        let e = trans(&src, stage).unwrap_err().to_string();
        assert!(e.contains(why), "{why}: {e}");
    }
    let s = "// gl_VertexIndex\n#version 330 core\nin vec2 pos; void main(void){ gl_Position = vec4(pos,0.,1.); }";
    assert_eq!(
        metadata(&interface(s, Vertex)).unwrap().inputs[0].name,
        "pos"
    );
}

#[test]
fn link_rejects_cross_stage_type_and_location_conflicts() {
    let v = interface(VS, Vertex);
    let wrong_type = interface(&FS.replace("tint", "transform"), Fragment);
    assert!(link(&[&v, &wrong_type])
        .unwrap_err()
        .to_string()
        .contains("incompatible uniform"));
    let occupied = interface(
        &VS.replace("uniform mat4", "layout(location=5) uniform mat4"),
        Vertex,
    );
    assert!(link(&[&occupied, &interface(FS, Fragment)])
        .unwrap_err()
        .to_string()
        .contains("duplicate uniform location"));
    let unnamed = CS.replace("} b;", "};").replace("b.data", "data");
    let m = trans(&unnamed, Compute).unwrap().metadata;
    assert_eq!(m.sizes_words, 1);
}

#[test]
fn keys_and_strict_misses_precede_translation() {
    let k = stage_key("a", VS, Vertex, true);
    for other in [
        stage_key("b", VS, Vertex, true),
        stage_key("a", VS, Fragment, true),
        stage_key("a", VS, Vertex, false),
        stage_key("a", &format!("{VS} "), Vertex, true),
    ] {
        assert_ne!(k, other);
    }
    let pipe = ShaderPipeline::with_policy(
        CacheConfig::memory_only(),
        BackendKind::CacheOnly,
        CompilerPolicy::Msc,
    )
    .unwrap();
    let e = pipe
        .compile_opengl("not source", Vertex, true)
        .unwrap_err()
        .to_string();
    assert!(e.contains("cache-only lookup"), "{e}");
    assert_eq!(pipe.stats().compiles, 0);
}
