//! Physical checks for stage interfaces that change during Metal emission.

use super::*;

/// The first primitive is degenerate, so visible fragments must read record
/// one. Clip W varies by vertex. A conventional interpolated color provides
/// a second oracle independent of the triangle adapter.
const TRIANGLES: &str = r#"
    struct V { @builtin(position) p:vec4<f32>, @location(0) color:vec3<f32> }
    @vertex fn main(@builtin(vertex_index) index:u32)->V {
        let i=select(0u,index-3u,index>=3u);
        let w=f32(1u<<i);
        let color=vec3<f32>(vec3<bool>(i==0u,i==1u,i==2u));
        return V(vec4((2.*color.yz-1.)*w,0.,w),color);
    }
"#;

fn triangle(lanes: [u32; 3]) -> Triangle {
    let clip_w = lanes.map(|i| (1u32 << i) as f32);
    let mut attributes = std::collections::BTreeMap::new();
    attributes.insert(
        0,
        lanes.map(|i| {
            let mut rgb = [0u32; 4];
            rgb[i as usize] = 1f32.to_bits();
            rgb
        }),
    );
    Triangle {
        metal_lane: lanes,
        clip_w,
        attributes,
    }
}

#[test]
#[ignore = "requires pinned Vulkan-Samples inputs, Metal 4, Xcode Metal tools and spirv-val"]
fn external_vulkan_paired_barycentric_readback() {
    let gpu = Gpu::new();
    let (vl, v, _) = gpu.shader(ShaderSource::Wgsl(TRIANGLES), &selected("main"));
    let (cl,c,_)=gpu.shader(ShaderSource::Wgsl("@fragment fn main(@location(0) c:vec3<f32>) -> @location(0) vec4<f32>{return vec4(c,1.);}"),&selected("main"));
    let reference = render_rgba(&gpu, (&vl, &v), (&cl, &c), 0..6, &gpu.table(), &[], &[]);
    let tex = gpu.texture(2, MTLTextureUsage::ShaderRead);
    let sd = MTLSamplerDescriptor::new();
    sd.setSupportArgumentBuffers(true);
    let sampler = gpu.device.newSamplerStateWithDescriptor(&sd).unwrap();
    let weights = bytes(&paired_weights());
    validate_spirv(&weights);
    for (file, input) in [
        ("weights", weights),
        (
            "glsl",
            pinned_sample(
                "fragment_shader_barycentric/glsl/object.frag.spv",
                "b69f337eb93ddcbc2b1b987d0e79939f5f2eafeeee66ed40cf6d3bb18addb747",
            ),
        ),
        (
            "slang",
            pinned_sample(
                "fragment_shader_barycentric/slang/object.frag.spv",
                "f7a5695872f79f3b5dcf0d957e8c8fc8213d67b9017d9d71fd5e50fa32e7e9b6",
            ),
        ),
    ] {
        let source = ShaderSource::Spirv(&input);
        let mut denied = ShaderOptions::default();
        denied
            .capabilities
            .remove(ShaderCapabilities::SHADER_BARYCENTRICS);
        assert!(prepare(source, &denied).is_err());
        for optimize in [false, true] {
            let opts = ShaderOptions {
                optimize,
                ..Default::default()
            };
            let ir = prepare(source, &opts).unwrap();
            assert!(ir.has_extensions());
            assert_eq!(
                ir.barycentric_location(),
                Some(if file == "weights" { 0 } else { 1 })
            );
            let (fl, f, t) = gpu.shader(source, &opts);
            assert!(t.requirements().contains_key("triangle_table.v1"));
            assert!(!t.translation().msl_source.contains("vertex_value<"));
            let layout = t.triangle_table().unwrap();
            assert_eq!(
                layout.words_per_primitive,
                if file == "weights" { 6 } else { 15 }
            );
            for (mode, order, truncate) in [
                (0u32, [0, 1, 2], false),
                (0, [2, 0, 1], false),
                (1, [0, 1, 2], false),
                (1, [2, 0, 1], false),
                (0, [0, 1, 2], true),
            ] {
                let params = gpu.buffer(&[mode]);
                let mut words = layout
                    .pack(&[triangle([1, 2, 0]), triangle(order)])
                    .unwrap();
                if truncate {
                    words.truncate(layout.words_per_primitive as usize);
                }
                let mut sizes = vec![0; t.bindings().sizes_word_count as usize];
                layout.set_size(&words, &mut sizes).unwrap();
                let (data, sizes) = (gpu.buffer(&words), gpu.buffer(&sizes));
                let table = gpu.table();
                unsafe {
                    table.setAddress_atIndex(data.gpuAddress(), layout.buffer.into());
                    table.setAddress_atIndex(sizes.gpuAddress(), layout.sizes_buffer.into());
                    if let Some(push) = t.bindings().push_constants {
                        table.setAddress_atIndex(params.gpuAddress(), push.buffer.into());
                    }
                    for r in &t.bindings().resources {
                        match r.slot {
                            MetalSlot::Texture(i) => {
                                table.setTexture_atIndex(tex.gpuResourceID(), i.into())
                            }
                            MetalSlot::Sampler(i) => {
                                table.setSamplerState_atIndex(sampler.gpuResourceID(), i.into())
                            }
                            _ => panic!("unexpected barycentric resource"),
                        }
                    }
                }
                let pixels = render_rgba(
                    &gpu,
                    (&vl, &v),
                    (&fl, &f),
                    0..6,
                    &table,
                    &[&params, &data, &sizes],
                    &[&tex],
                );
                if truncate {
                    assert!(pixels.iter().all(|p| *p == [0, 0, 0, 255]));
                    continue;
                }
                let mut checked = 0;
                for (i, pixel) in pixels.iter().enumerate() {
                    let u = (i % 4) as f64 * 0.25 + 0.125;
                    let v = 1. - ((i / 4) as f64 * 0.25 + 0.125);
                    if u + v >= 1. {
                        continue;
                    }
                    let linear = [1. - u - v, u, v];
                    let weighted = [linear[0], u / 2., v / 4.];
                    let p = order.map(|n| weighted[n as usize] / weighted.iter().sum::<f64>());
                    let q = order.map(|n| linear[n as usize]);
                    let expected = if file == "weights" {
                        [p[0], p[1], q[0], q[1]].map(unorm)
                    } else if mode == 0 {
                        reference[i]
                    } else {
                        let value = |c: usize| unorm(1. - (-10. * (p[c] - q[c])).exp());
                        [value(0), value(1), value(2), 255]
                    };
                    for c in 0..4 {
                        assert!(pixel[c].abs_diff(expected[c])<=1,"{file}, mode {mode}, pixel {i}, order {order:?}: {pixel:?} vs {expected:?}");
                    }
                    checked += 1;
                }
                assert_eq!(checked, 6);
            }
        }
    }
}

fn unorm(v: f64) -> u8 {
    (255. * v.clamp(0., 1.)).round() as u8
}
