//! Keep the independent texture, sampler and null checks at every call.
//! The field and coordinates are dyadic so the CPU oracle needs no tolerance.
use super::super::{sample_run::layout, shared_zero::CODE};
use super::*;

const BYTES: usize = 32 * 6 * 16;
const PACKED: MTLPixelFormat = MTLPixelFormat::RG11B10Float;

fn texture(g: &Gpu, slot: usize) -> Texture {
    let packed = slot % 2 == 0;
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::Type2D);
    d.setPixelFormat(if packed {
        PACKED
    } else {
        MTLPixelFormat::RGBA32Float
    });
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::ShaderRead);
    // Two complete levels, with a different affine field at each level.
    unsafe {
        d.setWidth(2);
        d.setHeight(2);
        d.setMipmapLevelCount(2);
    }
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    for level in 0..2 {
        let width = 2 >> level;
        let mut bytes = Vec::new();
        for i in 0..width * width {
            let k = (slot * 6 + level * 5 + i) as u32;
            if packed {
                // e5m6, e5m6 and e5m5, with values in the binade [1,2).
                let r = (15 << 6) + k * 2;
                let green = (15 << 6) + k;
                let b = (15 << 5) + k;
                bytes.push(r | green << 11 | b << 22);
            } else {
                let v = k as f32;
                bytes.extend([v, 3. * v, 20. - v, 2.].map(f32::to_bits));
            }
        }
        // One complete shared image at this mip, tightly packed and
        // initialized before the texture becomes resident in a dispatch.
        unsafe {
            t.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(width, width),
                level,
                NonNull::new(bytes.as_ptr().cast_mut().cast()).unwrap(),
                bytes.len() * 4 / width,
            );
        }
    }
    t
}

// The converter samples untagged packed views in hardware. A fractional
// sampler clamp can round those channels even for dyadic inputs. Measure
// the three packed fetches directly, independent of either DXIL compiler.
fn packed_samples(g: &Gpu, textures: &[Texture], sampler: u64) -> Vec<u32> {
    let probe = g.probe(
        r#"#include <metal_stdlib>
using namespace metal;
struct Inputs {
    texture2d<float> a;
    texture2d<float> c;
    sampler s;
    device float4 *out;
};
kernel void probe(constant Inputs& v [[buffer(2)]], uint i [[thread_index_in_threadgroup]]) {
    float2 uv = (float2(i & 7u, i >> 3) - float2(2, 1)) * 0.25f + 0.125f;
    v.out[3*i] = v.a.sample(v.s, uv, level(0.0f));
    v.out[3*i+1] = v.c.sample(v.s, uv, level(0.0f));
    v.out[3*i+2] = v.a.sample(v.s, uv, level(0.0f), int2(1, -1));
}"#
        .into(),
    );
    let out = g.buffer(&[0xae; 32 * 3 * 16]);
    let root: Vec<_> = [
        rid(textures[0].gpuResourceID()),
        rid(textures[2].gpuResourceID()),
        sampler,
        out.gpuAddress(),
    ]
    .into_iter()
    .flat_map(u64::to_le_bytes)
    .collect();
    g.dispatch(
        &probe,
        &root,
        &[&out],
        &[&textures[0], &textures[2]],
        [1, 1, 1],
    );
    read(&out)
}

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature, projected: bool) {
    let textures: Vec<_> = (0..4).map(|j| texture(g, j)).collect();
    // The sampler and views vary without relinking the pipeline. Null
    // accesses and fractional view floors require native descriptor checks.
    for (linear, bias, min_lod, floor, missing) in [
        (true, 0., 0., 0., None),
        (false, 0., 0., 0., None),
        (true, 0., 1., 0., None),
        (true, 0., 1. / 64., 0., None),
        (true, -0., 0., 0., None),
        (true, -0.5, 0., 0., None),
        (true, 0.5, 0., 0., None),
        (true, 0., 0., 0.5, None),
        (true, 0., 0., 0., Some(0)),
        (false, 0., 0., 0., Some(3)),
    ] {
        if k.reference && (missing.is_some() || floor != 0. || bias != 0.) {
            continue;
        }
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setLodMinClamp(min_lod);
        if linear {
            d.setMinFilter(MTLSamplerMinMagFilter::Linear);
            d.setMagFilter(MTLSamplerMinMagFilter::Linear);
            d.setMipFilter(MTLSamplerMipFilter::Linear);
        } else {
            d.setMipFilter(MTLSamplerMipFilter::Nearest);
        }
        let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
        let mut state = Slot::sampler(rid(sampler.gpuResourceID()), bias);
        if !k.reference {
            let filter = if linear { 0x15 } else { 0 };
            let limits = sampler::limits(filter, 1, min_lod, f32::MAX).unwrap();
            state.texture_view_id = if linear { packed_filter::LINEAR } else { 0 };
            state.metadata |= u64::from(limits) << 32;
        }
        let samplers = g.table(&[state]);
        let report = g.buffer(&[0xcd; BYTES + 16]);
        let mut slots = [Slot::NULL; 7];
        for (j, t) in textures.iter().enumerate() {
            if missing == Some(j) {
                continue;
            }
            let tag = if !k.reference && t.pixelFormat() == PACKED {
                packed_filter::mapped_image(8, 15) as u32
            } else {
                0
            };
            slots[j + 2] = Slot::texture(rid(t.gpuResourceID()), floor, tag);
        }
        slots[6] = Slot::buffer(report.gpuAddress(), BYTES as u64);
        let heap = g.table(&slots);
        let layout = rs.layout();
        let mut root = layout.new_argument_buffer();
        root.set_descriptor_table(layout, 0, heap.gpuAddress());
        root.set_descriptor_table(layout, 1, samplers.gpuAddress());
        let resident = textures.iter().collect::<Vec<_>>();
        g.dispatch(
            k,
            &root.bytes,
            &[&report, &heap, &samplers],
            &resident,
            [1, 1, 1],
        );
        let words = read(&report);
        assert_eq!(&words[BYTES / 4..], &[0xcdcd_cdcd; 4]);
        let hardware = (k.reference && min_lod.fract() != 0.)
            .then(|| packed_samples(g, &textures, rid(sampler.gpuResourceID())));
        let mut differences = 0;
        for lane in 0..32 {
            let u = ((lane & 7) as f32 - 2.) * 0.25 + 0.125;
            let v = ((lane >> 3) as f32 - 1.) * 0.25 + 0.125;
            let axis = |pos: f32, offset: f32| {
                let loc = if linear {
                    pos * 2. - 0.5
                } else {
                    (pos * 2.).floor()
                };
                (loc + offset).clamp(0., 1.)
            };
            for (sample, (j, x, y, offset, lod)) in [
                (0, u, v, 0., 0.),
                (1, v, u, 0., 0.),
                (2, u, v, 0., 0.),
                (3, 1. - u, 1. - v, 0., 0.),
                (0, u, v, 1., 0.),
                (1, u, v, 0., 1.),
            ]
            .into_iter()
            .enumerate()
            {
                let fraction = (lod + bias).clamp(min_lod.max(floor), 1.);
                let base = axis(x, offset) + 2. * axis(y, -offset);
                let value = 6. * j as f32 + (1. - fraction) * base + 5. * fraction;
                let expected = if missing == Some(j) {
                    [0.; 4]
                } else if j % 2 == 0 {
                    [1. + value / 32., 1. + value / 64., 1. + value / 32., 1.]
                } else {
                    [value, 3. * value, 20. - value, 2.]
                };
                let project = |rgba: [u32; 4]| {
                    if !projected {
                        return rgba;
                    }
                    let [r, g, b, _] = rgba;
                    match sample {
                        0 => [r; 4],
                        1 => [r, g, r, g],
                        2 => [r, g, b, b],
                        3 => [r, g, g, r],
                        _ => rgba,
                    }
                };
                let exact = project(expected.map(f32::to_bits));
                let expected = if let Some(raw) = hardware.as_ref().filter(|_| j % 2 == 0) {
                    let start = 4 * (3 * lane + sample / 2);
                    project(raw[start..start + 4].try_into().unwrap())
                } else {
                    exact
                };
                let first = 4 * (lane * 6 + sample);
                differences += expected
                    .iter()
                    .zip(exact)
                    .filter(|(a, b)| **a != *b)
                    .count();
                assert_eq!(&words[first..first+4],&expected,
                    "lane {lane} sample {sample} linear={linear} bias={bias} min={min_lod} floor={floor} null={missing:?}");
            }
        }
        if hardware.is_some() {
            eprintln!("min={min_lod} projected={projected}: hardware vs exact {differences} differing words");
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn repeated_planes() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let root = layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    for (share_zero_lod, rgb_words, level_calls) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (false, true, true),
        (true, true, true),
    ] {
        let tr = translate_with_passes(
            &req,
            Passes {
                share_zero_lod,
                level_calls,
                rgb_words,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(tr.msl.contains("= pf_zero_view("), share_zero_lod);
        assert_eq!(
            tr.msl.matches("= pf_compute_level").count(),
            if level_calls && !share_zero_lod { 4 } else { 0 }
        );
        check(&g, &g.native(&tr), &root, false);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn packed_zero_endpoint() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    for (bytes, projected) in [
        (CODE, false),
        (crate::native_dxil::tests::level_calls::RGB_PLANES, true),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        let tr = translate_with_passes(
            &req,
            Passes {
                share_zero_lod: true,
                packed_zero_lod: true,
                plane_fma: true,
                rgb_words: true,
                sample_components: projected,
                plane_words: projected,
                fixed_axis: projected,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert!(tr.msl.contains("(smp.spatial & 255ul) == 1ul"));
        check(&g, &g.native(&tr), &rs, projected);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn live_zero_route() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    for (bytes, projected) in [
        (CODE, false),
        (crate::native_dxil::tests::level_calls::RGB_PLANES, true),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for level_zero_route in [false, true] {
            let tr = translate_with_passes(
                &req,
                Passes {
                    level_calls: true,
                    level_zero_route,
                    sample_components: projected,
                    rgb_words: true,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert_eq!(tr.msl.matches("= pf_compute_level").count(), 4);
            assert_eq!(
                tr.msl.contains("(pf_sampler_limits == 0u) |"),
                level_zero_route
            );
            // The same PSO must handle both packed and ordinary views,
            // changed bias, sampler and view floors, and null images.
            check(&g, &g.native(&tr), &rs, projected);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_repeated_planes() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let root = layout();
    let req = CompileRequest::new(CODE, Some(&root), &opts);
    check(&g, &g.reference(&req), &root, false);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn rgb_planes() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(
        crate::native_dxil::tests::level_calls::RGB_PLANES,
        Some(&rs),
        &opts,
    );
    for (share_zero_lod, sample_components) in [(true, false), (true, true), (false, true)] {
        let tr = translate_with_passes(
            &req,
            Passes {
                share_zero_lod,
                level_calls: true,
                sample_components,
                rgb_words: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(
            tr.optimizations
                .iter()
                .filter(|o| o.pass == "sample_components")
                .count(),
            if sample_components { 4 } else { 0 }
        );
        check(&g, &g.native(&tr), &rs, true);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_rgb_planes() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(
        crate::native_dxil::tests::level_calls::RGB_PLANES,
        Some(&rs),
        &opts,
    );
    check(&g, &g.reference(&req), &rs, true);
}
