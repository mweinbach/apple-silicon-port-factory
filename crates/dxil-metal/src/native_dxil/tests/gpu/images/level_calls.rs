//! Mip and face colors are dyadic. A single pixel anywhere on the
//! selected face identifies its image, face, mip pair and mip fraction.
use super::*;
use crate::native_dxil::tests::level_calls::{layout, CODE};

const BYTES: usize = 32 * 3 * 16;

fn color_for(image: usize, face: usize, mip: f32) -> [u32; 4] {
    let value = 16. * image as f32 + 2. * face as f32 + mip;
    [1. + value, 32. - value, 2. * value + 2., 0.5 + mip].map(f32::to_bits)
}

fn check_calls(g: &Gpu, k: &Kernel, rs: &RootSignature, projected: bool) {
    let cubes = [0, 1].map(|j| {
        let tex = image(g, MTLTextureType::TypeCube, false, 2);
        for face in 0..6 {
            for mip in 0..2 {
                put(
                    &tex,
                    face,
                    mip,
                    &vec![color_for(j, face, mip as f32); 16 >> (2 * mip)],
                );
            }
        }
        tex
    });
    check_views(g, k, rs, projected, cubes);
}

fn check_views(g: &Gpu, k: &Kernel, rs: &RootSignature, projected: bool, cubes: [Texture; 2]) {
    let desc = MTLSamplerDescriptor::new();
    desc.setSupportArgumentBuffers(true);
    desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
    desc.setMipFilter(MTLSamplerMipFilter::Linear);
    // The cube plan has no linked resource floor. Each physical
    // sampler supplies its own MinLOD, including on a shared image.
    // A separate 2D test checks linked fractional image floors.
    for (bias, minimum, missing) in [
        ([0., 0.], [0., 0.], None),
        ([0., 0.], [0.5, 0.25], None),
        ([-0.25, 0.5], [0., 0.], None),
        ([0.25, -0.5], [0.5, 0.25], None),
        ([0., 0.], [0., 0.], Some(0)),
        ([0., 0.], [0., 0.], Some(1)),
    ] {
        if k.reference && (missing.is_some() || bias != [0., 0.]) {
            continue;
        }
        let states = minimum.map(|lod| {
            desc.setLodMinClamp(lod);
            g.device.newSamplerStateWithDescriptor(&desc).unwrap()
        });
        let mut samplers = [Slot::NULL; 5];
        for (j, state) in states.iter().enumerate() {
            let mut slot = Slot::sampler(rid(state.gpuResourceID()), bias[j]);
            if !k.reference {
                let limits = sampler::limits(0x15, 1, minimum[j], f32::MAX).unwrap();
                slot.texture_view_id = packed_filter::LINEAR;
                slot.metadata |= u64::from(limits) << 32;
            }
            samplers[3 + j] = slot;
        }
        let samplers = g.table(&samplers);
        let report = g.buffer(&[0xcd; BYTES + 16]);
        let mut slots = [Slot::NULL; 4];
        for j in 0..2 {
            if missing != Some(j) {
                let tag = if !k.reference && cubes[j].pixelFormat() == MTLPixelFormat::RGBA16Float {
                    packed_filter::half_image(10, [2, 3, 4, 5]).unwrap() as u32
                } else {
                    0
                };
                slots[j + 1] = Slot::texture(rid(cubes[j].gpuResourceID()), 0., tag);
            }
        }
        slots[3] = Slot::buffer(report.gpuAddress(), BYTES as u64);
        let heap = g.table(&slots);
        let layout = rs.layout();
        let mut root = layout.new_argument_buffer();
        root.set_descriptor_table(layout, 0, heap.gpuAddress());
        root.set_descriptor_table(layout, 1, samplers.gpuAddress());
        g.dispatch(
            k,
            &root.bytes,
            &[&report, &heap, &samplers],
            &[&cubes[0], &cubes[1]],
            [1, 1, 1],
        );
        let words = read(&report);
        assert_eq!(&words[BYTES / 4..], &[0xcdcd_cdcd; 4]);
        for i in 0..32 {
            let face = i % 6;
            let mip = (i % 5) as f32 * 0.25;
            let expected = |view: usize, sampler: usize, face, level: f32| {
                if missing == Some(view) {
                    [0; 4]
                } else {
                    color_for(
                        view,
                        face,
                        (level + bias[sampler]).clamp(minimum[sampler], 1.),
                    )
                }
            };
            for (j, rgba) in [
                expected(0, 0, face, mip),
                expected(1, 1, face ^ 1, 1. - mip),
                if i & 1 == 1 {
                    expected(0, 1, face ^ 1, mip)
                } else {
                    [3., -4., 5., -6.].map(f32::to_bits)
                },
            ]
            .into_iter()
            .enumerate()
            {
                let rgba = if projected && (j != 2 || i & 1 == 1) {
                    [rgba[0]; 4]
                } else {
                    rgba
                };
                let start = (3 * i + j) * 4;
                assert_eq!(
                    &words[start..start + 4],
                    &rgba,
                    "lane {i} site {j} bias {bias:?} minimum {minimum:?} missing {missing:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_uniform_cube() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    let desc = MTLTextureDescriptor::new();
    desc.setTextureType(MTLTextureType::TypeCube);
    desc.setPixelFormat(MTLPixelFormat::RGBA16Float);
    desc.setUsage(MTLTextureUsage::ShaderRead);
    desc.setStorageMode(MTLStorageMode::Shared);
    // Both square mips contain four positive taps at the face center.
    unsafe {
        desc.setWidth(4);
        desc.setHeight(4);
        desc.setMipmapLevelCount(2);
    }
    for (uniform_cube, cached_cube, plane_words) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let tr = translate_with_passes(
            &req,
            Passes {
                uniform_cube,
                cached_cube,
                plane_words,
                rgb_words: true,
                rgb_split: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(
            tr.msl.matches("pf_uniform_cube(pf_cube,").count(),
            if uniform_cube && !cached_cube { 3 } else { 0 }
        );
        assert_eq!(
            tr.msl.matches("return pf_cube_cached(").count(),
            if cached_cube { 3 } else { 0 }
        );
        let cubes = [0, 1].map(|j| {
            let t = g.device.newTextureWithDescriptor(&desc).unwrap();
            for face in 0..6 {
                for mip in 0..2 {
                    let side = 4 >> mip;
                    let color = color_for(j, face, mip as f32).map(f32::from_bits);
                    let mut pixels = Vec::new();
                    for i in 0..side * side {
                        let mut c = color;
                        // The second cube has three low taps and one high tap.
                        // Their average is the CPU oracle, never the first tap.
                        if j == 1 {
                            c[face % 3] += if i == (side / 2) * (side + 1) {
                                3.
                            } else {
                                -1.
                            };
                        }
                        pixels.push(c.map(|x| {
                            // All channels are positive, exactly representable half normals.
                            assert!((0.5..=64.).contains(&x) && x.to_bits() & 8191 == 0);
                            ((x.to_bits() - 0x3800_0000) >> 13) as u16
                        }));
                    }
                    let (r, slice) = plane(&t, face, mip);
                    // One tightly packed RGBA16Float face at the selected level.
                    unsafe {
                        t.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                            r,
                            mip,
                            slice,
                            NonNull::new(pixels.as_mut_ptr().cast()).unwrap(),
                            side * 8,
                            side * side * 8,
                        );
                    }
                }
            }
            t
        });
        check_views(&g, &g.native(&tr), &rs, false, cubes);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn repeated_cube_levels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    for (level_calls, rgb_words) in [(false, false), (true, false), (true, true)] {
        let tr = translate_with_passes(
            &req,
            Passes {
                level_calls,
                rgb_words,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(
            tr.msl.matches("= pf_compute_level").count(),
            if level_calls { 3 } else { 0 }
        );
        check_calls(&g, &g.native(&tr), &rs, false);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_repeated_cube_levels() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(CODE, Some(&rs), &opts);
    check_calls(&g, &g.reference(&req), &rs, false);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn red_cube() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(
        crate::native_dxil::tests::level_calls::RED_CUBE,
        Some(&rs),
        &opts,
    );
    for (share_zero_lod, sample_components) in [(false, false), (false, true)] {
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
            if sample_components { 3 } else { 0 }
        );
        check_calls(&g, &g.native(&tr), &rs, true);
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn reference_red_cube() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    let req = CompileRequest::new(
        crate::native_dxil::tests::level_calls::RED_CUBE,
        Some(&rs),
        &opts,
    );
    check_calls(&g, &g.reference(&req), &rs, true);
}
