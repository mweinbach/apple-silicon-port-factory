use super::*;
use dxil_metal::{
    pso_manifest::{OpenGlRecipe, OpenGlStage},
    spirv_metal::opengl as gl,
};

const VS: &str = "/* #version 330 */\n#version 450 core
layout(location=0) out vec2 uv;
void main(){ uv=vec2(0.5); gl_Position=vec4(0.0,0.0,0.0,1.0); }";
const FS: &str = "#version 450 core
layout(location=0) in vec2 uv;
layout(location=0) out vec4 rgba;
void main(){ rgba=vec4(uv,0.0,1.0); }";
const CS: &str = "#version 430
layout(local_size_x=4) in;
layout(std430,binding=0) buffer Words { uint data[]; } buf;
void main(){ uint i=gl_GlobalInvocationID.x; buf.data[i]=i+1u; }";

fn stage(c: &Capture, src: &[u8], optimize: bool) -> OpenGlStage {
    OpenGlStage {
        source_hash: c.put(src),
        optimize,
    }
}

fn draw(c: &Capture, fs: &str) -> PsoRecipe {
    PsoRecipe::OpenGl {
        state: Box::new(OpenGlRecipe::Graphics {
            vertex: stage(c, VS.as_bytes(), true),
            fragment: stage(c, fs.as_bytes(), false),
        }),
    }
}

fn compute(c: &Capture, src: &[u8], optimize: bool) -> PsoRecipe {
    PsoRecipe::OpenGl {
        state: Box::new(OpenGlRecipe::Compute {
            compute: stage(c, src, optimize),
        }),
    }
}

pub fn recipes(c: &Capture) -> [PsoRecipe; 2] {
    [draw(c, FS), compute(c, CS.as_bytes(), true)]
}

#[test]
fn uses_original_glsl_and_portable_stage_identities() {
    let c = Capture::new();
    let mut records = recipes(&c).iter().map(frame).collect::<Vec<_>>();
    records.push(frame(&compute(&c, CS.as_bytes(), false)));
    c.write(&records);
    let fp = format!("pf2-mixed-{:032x}", 5);
    let r = inspect(
        Input::load(&c.0).unwrap(),
        Phase::Translate,
        Ok(Some(fp.clone())),
    );
    r.print();
    assert_eq!(r.exit_code(true), 0);
    assert_eq!(r.summary.distinct_requests, 4);
    assert_eq!(r.summary.verified_blobs, 3);
    assert_eq!(r.summary.distinct_groups, 3);
    for row in &r.recipes {
        assert_eq!(row.kind, "opengl");
        assert_eq!(row.root_hash, None);
        assert_eq!(row.policy_key, None);
        assert_eq!(row.renderer_recipe_key, Some(row.portable_recipe_key));
        assert_eq!(row.required_icb_states, [false]);
        let is_compute = row.stages.len() == 1;
        for s in &row.stages {
            let stage = s.expected_stage.unwrap();
            let opt = s.optimize.unwrap();
            let e = dxil_metal::manifest::ManifestEntry::portable(
                dxil_metal::manifest::ManifestKind::OpenGl { optimize: opt },
                s.shader_hash.0,
                stage,
            )
            .unwrap();
            assert_eq!(
                s.profile.as_deref(),
                Some(if is_compute { "glsl_430" } else { "glsl_450" })
            );
            assert_eq!(s.source_entry.as_deref(), Some("main"));
            assert_eq!(s.producer, Some("naga"));
            assert_eq!(s.request_key, Some(Key(e.key)));
            assert_eq!(
                s.mixed_stage_key,
                Some(Key(gl::request_key(&fp, s.shader_hash.0, stage, opt)))
            );
            assert!(s.msl_hash.is_some() && s.artifact_key.is_none());
        }
    }
}

#[test]
fn rejects_bad_gl_link_malformed_source_and_unknown_abi() {
    let c = Capture::new();
    let mismatch = draw(&c, &FS.replace("location=0) in", "location=1) in"));
    c.write(&[frame(&mismatch)]);
    let r = c.report();
    let row = &r.recipes[0];
    assert!(row.stages.iter().all(|s| s.msl_hash.is_some()));
    assert_eq!(row.translation, Check::Failed);
    let b = row.blocker.as_ref().unwrap();
    assert_eq!((b.category, b.phase), (Category::Invalid, Phase::Preflight));
    assert_eq!(r.exit_code(false), 4);

    let future_version = compute(&c, CS.replace("430", "999").as_bytes(), true);
    c.write(&[frame(&future_version)]);
    let r = c.report();
    assert_eq!(r.summary.totals.unsupported, 1);
    assert_eq!(r.summary.totals.translated, 0);

    let mut opaque = encode_recipe(&draw(&c, FS));
    opaque[2] = 255;
    c.write(&[
        frame(&compute(&c, &[0xff], true)),
        encode_framed_payload(&opaque),
        frame(&draw(&c, FS)),
    ]);
    let r = c.report();
    assert_eq!(r.summary.by_kind["opengl"].invalid, 1);
    assert_eq!(r.summary.by_kind["opengl"].unsupported, 1);
    assert_eq!(r.summary.totals.translated, 1);
    assert!(!r.inventory_complete);
    assert_eq!(r.exit_code(false), 4);
}

pub fn verify_device_programs(c: &Capture, pipe: &ShaderPipeline, report: &Report) {
    use d3d12_metal::metal::opengl::pipeline_key;
    let m = dxil_metal::pso_manifest::PortablePsoManifest::load(&c.0).unwrap();
    for recipe in recipes(c) {
        let key = Key(hash128(&encode_recipe(&recipe)));
        let PsoRecipe::OpenGl { state } = recipe else {
            unreachable!()
        };
        let libraries = state.compile(pipe, |h| m.read_blob(h)).unwrap();
        let mut stages: Vec<_> = libraries.iter().map(AsRef::as_ref).collect();
        let device = pipeline_key(&stages);
        let row = report
            .recipes
            .iter()
            .find(|r| r.portable_recipe_key == key)
            .unwrap();
        assert_eq!(row.device_keys, [Key(device)]);
        assert!(row
            .stages
            .iter()
            .all(|s| s.producer == Some("naga") && s.metallib_hash.is_some()));

        let mut wrong = (*stages[0]).clone();
        wrong.metallib[0] ^= 1;
        let mut generic = (*stages[0]).clone();
        generic.native_bindings = None;
        stages[0] = &wrong;
        assert_ne!(pipeline_key(&stages), device);
        assert!(state.validate_prepared(&stages).is_err());
        stages[0] = &generic;
        assert!(state.validate_prepared(&stages).is_err());
    }
}
