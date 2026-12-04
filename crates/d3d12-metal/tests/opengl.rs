//! Compare optimized and reference GLSL on Metal, including device readback.
//! The Windows guest path is exercised separately by port-loader's opengl_e2e.
#![cfg(target_os = "macos")]
use d3d12_metal::metal::opengl::{Cull, Draw, Program, Resources};
use dxil_metal::pso_manifest::OpenGlRecipe;
use dxil_metal::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline, ShaderStage::*};

const VS: &str = r#"#version 450 core
uniform float z;
layout(location=0) out vec2 uv;
void main(){
    vec2 p = vec2(-1,-1);
    if(gl_VertexID==1) p.x=3.0;
    if(gl_VertexID==2) p.y=3.0;
    uv=0.5*p+0.5;
    gl_Position=vec4(p,z,1);
    if(gl_VertexID==0) return;
}
"#;
const FS: &str = r#"#version 450 core
layout(location=0) in vec2 uv;
layout(location=0) out vec4 rgba;
void main(){
    if(false) rgba=vec4(0);
    else rgba=vec4(uv.y,gl_FragCoord.y/8.0,gl_FragCoord.z,gl_FrontFacing?1.0:0.0);
}
"#;
const CS: &str = r#"#version 430
layout(local_size_x=4) in;
layout(std430,binding=4) buffer Data { uint values[]; } buf;
shared uint scratch[4];
void main(){
    uint i=gl_LocalInvocationIndex;
    scratch[i]=gl_GlobalInvocationID.x+10u;
    barrier();
    uint j=gl_GlobalInvocationID.x;
    if(j<uint(buf.values.length())) buf.values[j]=scratch[3u-i]+gl_WorkGroupID.x;
}
"#;

fn render(program: &Program, z: f32) -> Vec<u8> {
    let mut pixels = vec![17; 8 * 8 * 4];
    let mut words = [0; 16];
    words[0] = z.to_bits();
    let mut resources = Resources::default();
    resources.uniforms.insert("z", &words);
    program
        .draw(
            Draw {
                width: 8,
                height: 8,
                pixels: &mut pixels,
                viewport: [0, 0, 8, 8],
                depth_range: [0., 1.],
                scissor: None,
                clockwise: false,
                cull: Cull::None,
                strip: false,
                first: 0,
                count: 3,
                indices: None,
                vertices: &[],
            },
            &resources,
        )
        .unwrap();
    pixels
}

#[test]
#[ignore = "requires Xcode Metal tools and a physical Metal 4 device"]
fn optimized_and_reference_gl_agree_on_pixels_and_shared_memory() {
    let pipe = ShaderPipeline::with_policy(
        CacheConfig::memory_only(),
        BackendKind::InProcess,
        CompilerPolicy::Native,
    )
    .unwrap();
    let mut reference = None;
    for optimize in [false, true] {
        let vs = pipe.compile_opengl(VS, Vertex, optimize).unwrap();
        let fs = pipe.compile_opengl(FS, Fragment, optimize).unwrap();
        let cs = pipe.compile_opengl(CS, Compute, optimize).unwrap();
        let cache = d3d12_metal::metal::pipeline::pso_cache().unwrap();
        let recipe = OpenGlRecipe::from_compiled(&[(&vs, VS), (&fs, FS)]).unwrap();
        assert!(OpenGlRecipe::from_compiled(&[(&vs, FS), (&fs, VS)]).is_err());
        assert!(Program::link_prepared(cache, &recipe, &[&fs, &vs]).is_err());
        let mut damaged = (*fs).clone();
        damaged.metallib[0] ^= 1;
        assert!(Program::link_prepared(cache, &recipe, &[&vs, &damaged]).is_err());
        let graphics = Program::link_prepared(cache, &recipe, &[&vs, &fs]).unwrap();
        let pixels = render(&graphics, -0.5);
        for y in 0..8 {
            let value = ((y as f32 + 0.5) * 255. / 8.).round() as u8;
            assert_eq!(
                &pixels[y * 32..y * 32 + 4],
                &[value, value, 64, 255],
                "GL row {y}"
            );
        }
        assert_eq!(
            render(&graphics, -1.25),
            vec![17; 8 * 8 * 4],
            "GL near clip"
        );
        assert_eq!(render(&graphics, 1.25), vec![17; 8 * 8 * 4], "GL far clip");
        let recipe = OpenGlRecipe::from_compiled(&[(&cs, CS)]).unwrap();
        let compute = Program::link_prepared(cache, &recipe, &[&cs]).unwrap();
        assert_eq!(compute.local_size(), Some([4, 1, 1]));
        let mut resources = Resources::default();
        assert!(compute.dispatch([2, 1, 1], &resources).is_err());
        resources.blocks.insert((true, 4), &[0; 2]);
        assert!(compute.dispatch([2, 1, 1], &resources).is_err());
        resources.blocks.insert((true, 4), &[0; 28]);
        let output = compute.dispatch([2, 1, 1], &resources).unwrap();
        let expected: Vec<u8> = [13u32, 12, 11, 10, 18, 17, 16]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(output, vec![(4, expected)]);
        let result = (pixels, output);
        if let Some(prev) = reference.replace(result.clone()) {
            assert_eq!(prev, result);
        }
    }
}
