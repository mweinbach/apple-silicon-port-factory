//! Probe a single linked compute shader under changing descriptor contents.
//! All coordinates and the affine test field are exact binary fractions.
use super::super::sample_run::{layout, CODE};
use super::*;

mod projected;

const THREADS: usize = 32;
const BYTES: usize = THREADS * 4 * 16;
const PACKED: MTLPixelFormat = MTLPixelFormat::RG11B10Float;

fn volume(g: &Gpu, index: usize, depth: usize, packed: bool) -> Texture {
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
                let r = (15 << 6) + 2 * k;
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
    let textures: Vec<_> = (0..4).map(|j| volume(g, j, 2, true)).collect();
    let tall = volume(g, 2, 3, true);
    let ordinary = volume(g, 1, 2, false);
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setRAddressMode(MTLSamplerAddressMode::ClampToEdge);
    desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMipFilter(MTLSamplerMipFilter::Linear);
    let state = g.device.newSamplerStateWithDescriptor(&desc).unwrap();
    let mut sampler_slot = Slot::sampler(rid(state.gpuResourceID()), 0.);
    if !k.reference {
        sampler_slot.texture_view_id = packed_filter::LINEAR;
        sampler_slot.metadata = u64::from(sampler::limits(0x15, 1, 0., f32::MAX).unwrap()) << 32;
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
                        // The source is affine, so the trilinear sample is
                        // its exact value at the separately clamped axes.
                        let m = 5. * j as f32
                            + axis(id & 7, 2., 2)
                            + 2. * axis(id >> 3, 1., 2)
                            + 4. * axis((id * 3) & 7, 2., t.depth());
                        [
                            1. + m / 32.,
                            1. + m / 64.,
                            1. + m / 32.,
                            if t.pixelFormat() == PACKED { 1. } else { 2. },
                        ]
                        .map(f32::to_bits)
                    }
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
