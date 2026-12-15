//! Probe a single linked compute shader under changing descriptor contents.
//! All coordinates and the affine test field are exact binary fractions.
use super::super::sample_run::{layout, CODE};
use super::*;

mod projected;

const THREADS: usize = 32;
const BYTES: usize = THREADS * 4 * 16;
const PACKED: MTLPixelFormat = MTLPixelFormat::RG11B10Float;

fn volume(g: &Gpu, index: usize, depth: usize, packed: bool, contrast: bool) -> Texture {
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::Type3D);
    d.setPixelFormat(if packed {
        PACKED
    } else {
        MTLPixelFormat::RGBA32Float
    });
    d.setUsage(MTLTextureUsage::ShaderRead);
    d.setStorageMode(MTLStorageMode::Shared);
    // Two columns and rows, two or three planes.
    unsafe {
        d.setWidth(2);
        d.setHeight(2);
        d.setDepth(depth);
    }
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    for z in 0..depth {
        let mut raw = Vec::new();
        for xy in 0..4 {
            let k = (index * 5 + z * 4 + xy) as u32;
            // Unsigned e5m6, e5m6, e5m5 all in the binade [1,2).
            if packed {
                // A red corner at 2^-12 makes hardware rounding observable.
                let r = if contrast && k == 0 {
                    3 << 6
                } else {
                    (15 << 6) + 2 * k
                };
                let g = (15 << 6) + k;
                let b = (15 << 5) + k;
                raw.push(r | g << 11 | b << 22);
            } else {
                raw.extend(
                    [
                        1.0 + k as f32 / 32.,
                        1.0 + k as f32 / 64.,
                        1.0 + k as f32 / 32.,
                        2.0,
                    ]
                    .map(f32::to_bits),
                );
            }
        }
        // One tightly packed, fully initialized plane. Shared storage,
        // disjoint depth slices, no command buffer in flight.
        unsafe {
            t.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                images::plane(&t, z, 0).0,
                0,
                0,
                NonNull::new(raw.as_ptr().cast_mut().cast()).unwrap(),
                row_words(&t) * 4,
                raw.len() * 4,
            );
        }
    }
    t
}

fn check(g: &Gpu, k: &Kernel, rs: &RootSignature) {
    check_address(g, k, rs, false, false);
}

// Use a direct Metal sample as the hardware oracle. The reference color for
// the software path below is the exact trilinear sum, including the Z seam.
fn volume_samples(g: &Gpu, t: &Texture, sampler: u64) -> Vec<u32> {
    let probe = g.probe(
        r#"#include <metal_stdlib>
using namespace metal;
struct Inputs { texture3d<float> t; sampler s; device float4 *out; };
kernel void probe(constant Inputs& v [[buffer(2)]], uint i [[thread_index_in_threadgroup]]) {
    float3 p = float3(i & 7u, i >> 3, (i * 3u) & 7u) - float3(2, 1, 2);
    v.out[i] = v.t.sample(v.s, p * 0.25f + 0.125f, level(0.0f));
}"#
        .into(),
    );
    let out = g.buffer(&[0xae; THREADS * 16]);
    let root: Vec<_> = [rid(t.gpuResourceID()), sampler, out.gpuAddress()]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect();
    g.dispatch(&probe, &root, &[&out], &[t], [1, 1, 1]);
    read(&out)
}

fn check_address(g: &Gpu, k: &Kernel, rs: &RootSignature, contrast: bool, wrap_z: bool) {
    let textures: Vec<_> = (0..4).map(|j| volume(g, j, 2, true, contrast)).collect();
    let tall = volume(g, 2, 3, true, false);
    let ordinary = volume(g, 1, 2, false, false);
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setRAddressMode(if wrap_z {
        MTLSamplerAddressMode::Repeat
    } else {
        MTLSamplerAddressMode::ClampToEdge
    });
    desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMipFilter(MTLSamplerMipFilter::Linear);
    let state = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
    let hardware = contrast.then(|| volume_samples(g, &textures[0], rid(state.gpuResourceID())));
    let mut sampler_slot = Slot::sampler(rid(state.gpuResourceID()), 0.);
    if !k.reference {
        let address = if wrap_z { [3, 3, 1] } else { [3; 3] };
        let (spatial, limits) = sampler::native_words(0x15, 1, 0., f32::MAX, address, false);
        sampler_slot.texture_view_id = spatial;
        sampler_slot.metadata = u64::from(limits) << 32;
    }
    let samplers = g.table(&[sampler_slot]);
    for case in 0..5 {
        if k.reference && case >= 3 {
            continue;
        }
        let mut views = std::array::from_fn::<_, 4, _>(|j| Some(&textures[j]));
        match case {
            0 => {}
            1 => views[2] = Some(&tall),
            2 => views[1] = Some(&ordinary),
            3 => views[0] = None,
            _ => views[3] = None,
        }
        let report = g.buffer(&[0xcd; BYTES + 16]);
        let mut slots = vec![Slot::NULL; 2];
        slots.extend(views.map(|view| match view {
            Some(t) => {
                let meta = if !k.reference && t.pixelFormat() == PACKED {
                    packed_filter::mapped_image(8, 15) as u32
                } else {
                    0
                };
                Slot::texture(rid(t.gpuResourceID()), 0., meta)
            }
            None => Slot::NULL,
        }));
        slots.push(Slot::buffer(report.gpuAddress(), BYTES as u64));
        let slots = g.table(&slots);
        let l = rs.layout();
        let mut root = l.new_argument_buffer();
        root.set_descriptor_table(l, 0, slots.gpuAddress());
        root.set_descriptor_table(l, 1, samplers.gpuAddress());
        let resident = views.into_iter().flatten().collect::<Vec<_>>();
        g.dispatch(
            k,
            &root.bytes,
            &[&report, &slots, &samplers],
            &resident,
            [1, 1, 1],
        );
        let words = read(&report);
        assert_eq!(&words[BYTES / 4..], &[0xcdcd_cdcd; 4]);
        for id in 0..THREADS {
            let axis = |i: usize, base: f32, size: usize| {
                let t = ((i as f32 - base) * 0.25 + 0.125) * size as f32 - 0.5;
                t.clamp(0., (size - 1) as f32)
            };
            for (j, view) in views.iter().enumerate() {
                let expected = match view {
                    None => [0; 4],
                    Some(t) => {
                        // Interpolate the two wrapped planes independently
                        // when the depth coordinate crosses the seam.
                        let z = (id * 3) & 7;
                        let depth = if wrap_z {
                            let n = t.depth() as f32;
                            let pos = ((z as f32 - 2.) * 0.25 + 0.125) * n - 0.5;
                            let lo = pos.floor().rem_euclid(n);
                            let hi = (lo + 1.).rem_euclid(n);
                            lo + (pos - pos.floor()) * (hi - lo)
                        } else {
                            axis(z, 2., t.depth())
                        };
                        let x = axis(id & 7, 2., 2);
                        let y = axis(id >> 3, 1., 2);
                        let m = 5. * j as f32 + x + 2. * y + 4. * depth;
                        let mut red = 1. + m / 32.;
                        if j == 0 && contrast {
                            red -= (1. - 1. / 4096.) * (1. - x) * (1. - y) * (1. - depth);
                        }
                        [
                            red,
                            1. + m / 64.,
                            1. + m / 32.,
                            if t.pixelFormat() == PACKED { 1. } else { 2. },
                        ]
                        .map(f32::to_bits)
                    }
                };
                let expected = if let Some(raw) = hardware
                    .as_ref()
                    .filter(|_| j == 0 && view.is_some() && !wrap_z)
                {
                    raw[4 * id..4 * id + 4].try_into().unwrap()
                } else {
                    expected
                };
                let offset = (id * 4 + j) * 4;
                assert_eq!(
                    &words[offset..offset + 4],
                    &expected,
                    "case {case} thread {id} sample {j}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn hardware_volume_endpoint() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let tr = translate_with_passes(
        &req,
        Passes {
            hardware_volume_zero: true,
            rgb_words: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert_eq!(
        tr.optimizations
            .iter()
            .filter(|o| o.pass == "hardware_volume_zero")
            .count(),
        4
    );
    let k = g.native(&tr);
    check_address(&g, &k, &rs, true, false);
    check_address(&g, &k, &rs, true, true);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn volume_runs() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let fused = Passes {
        volume_weights: true,
        volume_fma: true,
        ..Passes::NONE
    };
    for (sample_runs, rgb_words, base) in [
        (false, false, Passes::NONE),
        (true, false, Passes::NONE),
        (true, true, Passes::default()),
        (false, true, fused),
        (true, true, fused),
    ] {
        let t = translate_with_passes(
            &req,
            Passes {
                sample_runs,
                rgb_words,
                ..base
            },
        )
        .unwrap();
        assert_eq!(t.msl.contains("pf_batch"), sample_runs && rgb_words);
        assert_eq!(
            t.msl.contains("return fma(b - a, fz, a);"),
            rgb_words
                && base.volume_weights
                && base.volume_fma
                && !(base.projected_planes && base.volume_planes)
        );
        check(&g, &g.native(&t), &rs);
    }
}

#[test]
#[ignore = "requires a physical Metal 4.1 device"]
fn volume_interior_with_both_language_versions() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for (sample_runs, volume_fma, volume_planes, projected_planes) in [
        (false, false, false, false),
        (false, true, false, false),
        (true, true, false, false),
        (false, false, true, false),
        (false, true, true, false),
        (true, true, true, false),
        (false, true, true, true),
        (true, true, true, true),
    ] {
        let t = translate_with_passes(
            &req,
            Passes {
                sample_runs,
                volume_fma,
                volume_planes,
                projected_planes,
                volume_interior: true,
                volume_offsets: true,
                fixed_axis: true,
                volume_weights: true,
                rgb_words: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert!(t.msl.contains("return pf_dense_volume("));
        assert_eq!(t.msl.contains("plane_add(t111,"), volume_planes);
        assert_eq!(t.msl.contains("uint4 n = uint4(a * inv)"), projected_planes);
        // Check the selected language in the same compilation as the
        // generated body. These readbacks never spawn offline tools.
        for (version, expected) in [(4 << 16, 400), ((4 << 16) + 1, 410)] {
            let source = format!("#if __METAL_VERSION__ != {expected}\n#error unexpected Metal language version\n#endif\n{}", t.msl);
            let lib = g.compile_library(&source, &t.source_entry, MTLLanguageVersion(version));
            check(&g, &g.pipeline(&lib, &t.reflection), &rs);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_volume_runs() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    check(&g, &g.reference(&req), &rs);
}
