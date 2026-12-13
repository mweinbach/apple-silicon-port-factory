//! Independent CPU expectations for dimensions, coordinate conversion,
//! offsets, gather order and mip choice. All pixels are exactly representable.
use super::*;

mod level_calls;
mod repeated_texels;

fn image(g: &Gpu, ty: MTLTextureType, write: bool, mips: usize) -> Texture {
    let d = MTLTextureDescriptor::new();
    let cube = ty == MTLTextureType::TypeCube || ty == MTLTextureType::TypeCubeArray;
    d.setTextureType(ty);
    d.setPixelFormat(MTLPixelFormat::RGBA32Float);
    d.setUsage(if write {
        MTLTextureUsage::ShaderWrite
    } else {
        MTLTextureUsage::ShaderRead
    });
    d.setStorageMode(MTLStorageMode::Shared);
    // Positive extents, at most two levels, cube faces are square.
    unsafe {
        d.setWidth(4);
        d.setHeight(if cube { 4 } else { 2 });
        d.setMipmapLevelCount(mips);
        if ty == MTLTextureType::Type3D {
            d.setDepth(3);
        }
        if ty == MTLTextureType::Type2DArray || ty == MTLTextureType::TypeCubeArray {
            d.setArrayLength(3);
        }
    }
    g.device.newTextureWithDescriptor(&d).unwrap()
}

pub(super) fn plane(t: &Texture, z: usize, mip: usize) -> (MTLRegion, usize) {
    let mut r = region(t.width() >> mip, t.height() >> mip);
    if t.textureType() == MTLTextureType::Type3D {
        r.origin.z = z;
        (r, 0)
    } else {
        (r, z)
    }
}

pub(super) fn put(t: &Texture, z: usize, mip: usize, data: &[[u32; 4]]) {
    let (r, slice) = plane(t, z, mip);
    let n = r.size.width * r.size.height;
    assert_eq!(data.len(), n);
    // One complete RGBA32 plane with contiguous rows.
    unsafe {
        t.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
            r,
            mip,
            slice,
            NonNull::new(data.as_ptr().cast_mut().cast()).unwrap(),
            r.size.width * 16,
            n * 16,
        );
    }
}

pub(super) fn get(t: &Texture, z: usize) -> Vec<[u32; 4]> {
    let (r, slice) = plane(t, z, 0);
    let n = r.size.width * r.size.height;
    let mut data = vec![[0; 4]; n];
    // Read one complete plane from shared storage after queue completion.
    unsafe {
        t.getBytes_bytesPerRow_bytesPerImage_fromRegion_mipmapLevel_slice(
            NonNull::new(data.as_mut_ptr().cast()).unwrap(),
            r.size.width * 16,
            n * 16,
            r,
            0,
            slice,
        );
    }
    data
}

fn dispatch(
    g: &Gpu,
    k: &Kernel,
    rs: &RootSignature,
    images: &[&Texture],
    report: &Buffer,
    bias: f32,
    groups: [u32; 3],
) {
    let d = MTLSamplerDescriptor::new();
    d.setSupportArgumentBuffers(true);
    d.setMipFilter(MTLSamplerMipFilter::Nearest);
    d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
    let samplers = g.table(&[Slot::sampler(rid(sampler.gpuResourceID()), bias)]);
    let mut slots: Vec<_> = images
        .iter()
        .map(|t| Slot::texture(rid(t.gpuResourceID()), 0., 0))
        .collect();
    slots.push(Slot::buffer(report.gpuAddress(), report.length() as u64));
    let resources = g.table(&slots);
    let l = rs.layout();
    let mut root = l.new_argument_buffer();
    root.set_descriptor_table(l, 0, resources.gpuAddress());
    root.set_descriptor_table(l, 1, samplers.gpuAddress());
    g.dispatch(
        k,
        &root.bytes,
        &[report, &resources, &samplers],
        images,
        groups,
    );
}

fn color(base: usize) -> [u32; 4] {
    [0, 1, 2, 3].map(|n| ((base * 4 + n) as f32).to_bits())
}

pub(super) fn layers(g: &Gpu, reference: bool) {
    let rs = image_root(3);
    let src = image(g, MTLTextureType::Type2DArray, false, 2);
    let volume = image(g, MTLTextureType::Type3D, false, 1);
    let dst = image(g, MTLTextureType::Type2DArray, true, 1);
    let copy = image(g, MTLTextureType::Type3D, true, 1);
    let a = |z: usize, x: usize, y: usize| color(8 * z + 4 * y + x);
    let b = |z: usize, x: usize, y: usize| color(100 + 8 * z + 4 * y + x);
    let mip = |z: usize, x: usize| color(200 + 2 * z + x);
    for z in 0..3 {
        put(
            &src,
            z,
            0,
            &(0..8).map(|i| a(z, i % 4, i / 4)).collect::<Vec<_>>(),
        );
        put(&src, z, 1, &[mip(z, 0), mip(z, 1)]);
        put(
            &volume,
            z,
            0,
            &(0..8).map(|i| b(z, i % 4, i / 4)).collect::<Vec<_>>(),
        );
    }
    let mut kernels = g
        .kernels(LAYERS, &rs, reference)
        .into_iter()
        .map(|k| (k, false))
        .collect::<Vec<_>>();
    if reference {
        let opts = CompileOptions {
            compatibility_flags: crate::compat::SAMPLER_LOD_BIAS,
            ..Default::default()
        };
        kernels.push((
            g.reference(&CompileRequest::new(LAYERS, Some(&rs), &opts)),
            true,
        ));
    }
    for (k, bias_enabled) in kernels {
        for bias in [0., 1.] {
            let report = g.buffer(&[0xcd; 24 * 16]);
            dispatch(
                g,
                &k,
                &rs,
                &[&src, &volume, &dst, &copy],
                &report,
                bias,
                [1, 1, 3],
            );
            assert_eq!(
                read(&report),
                [4 | 2 << 16, 3, 4 | 2 << 16, 3 | 1 << 16].repeat(24)
            );
            // D3D11.3 §22.4.18 includes sampler MIPLODBIAS for sample_l.
            // Detect the reference ignoring it, then require the exact mip-0
            // result across both complete textures. Native must select mip 1.
            let ignored_bias =
                k.reference && !bias_enabled && bias == 1. && get(&dst, 0)[0][2] == a(0, 0, 0)[2];
            if ignored_bias {
                eprintln!("reference divergence: SampleLevel ignores sampler bias +1");
            }
            for z in 0..3 {
                let (one, two) = (get(&dst, z), get(&copy, z));
                for i in 0..8 {
                    let (x, y) = (i % 4, i / 4);
                    let slice = [0, 0, 2, 2][x]; // nearest-even for x - 0.5, then clamp
                    let right = (x + 1).min(3);
                    let sampled = if bias == 0. || ignored_bias {
                        a(slice, x, y)
                    } else {
                        mip(slice, x / 2)
                    };
                    let expect = [
                        a(slice, x, y)[1],
                        a(slice, right, y)[1],
                        sampled[2],
                        a(z, x, y)[3],
                    ];
                    assert_eq!(one[i], expect, "layer {z} texel {i} bias {bias}");
                    let expect = [
                        if z == 2 { 0 } else { b(z + 1, x, y)[0] },
                        a(slice, right, 0)[1],
                        a(slice, x, 0)[1],
                        sampled[3],
                    ];
                    assert_eq!(two[i], expect, "volume {z} texel {i} bias {bias}");
                }
            }
        }
    }
}

pub(super) fn cubes(g: &Gpu, reference: bool) {
    let rs = image_root(1);
    let single = image(g, MTLTextureType::TypeCube, false, 1);
    let cubes = image(g, MTLTextureType::TypeCubeArray, false, 1);
    let mut expected = vec![];
    for face in 0..6 {
        put(&single, face, 0, &[color(face); 16]);
        for layer in 0..3 {
            let index = 6 * layer + face;
            put(&cubes, index, 0, &[color(100 + index); 16]);
        }
        let layer = [0, 0, 0, 0, 2, 2][face];
        let c = color(100 + 6 * layer + face);
        expected.extend([color(face)[0], c[1], c[2], color(face)[3]]);
        expected.extend([4., 4., 3., 1.].map(f32::to_bits));
    }
    for k in g.kernels(CUBES, &rs, reference) {
        let report = g.buffer(&[0xcd; 6 * 32]);
        dispatch(g, &k, &rs, &[&single, &cubes], &report, 0., [1, 1, 1]);
        assert_eq!(read(&report), expected);
    }
}

/// A bound R32 view supplies alpha one even on an out-of-bounds fetch.
/// An unbound view returns all zeros. Invalid mip queries retain the level
/// count but lose all three dimensions (D3D11.3 §22.4.6 and §22.4.14).
pub(super) fn bounds(g: &Gpu) {
    let rs = guard_root();
    let l = rs.layout();
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::Type2DArray);
    d.setPixelFormat(MTLPixelFormat::R32Uint);
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::ShaderRead);
    unsafe {
        d.setWidth(2);
        d.setArrayLength(2);
    }
    let src = g.device.newTextureWithDescriptor(&d).unwrap();
    for z in 0..2 {
        let words = [0x70u32 + z as u32, 0x91];
        // One complete 2 x 1 R32 slice from two words.
        unsafe {
            src.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                region(2, 1),
                0,
                z,
                NonNull::new(words.as_ptr().cast_mut().cast()).unwrap(),
                8,
                8,
            );
        }
    }
    for k in g.kernels(include_bytes!("../../fixtures/bounds.dxil"), &rs, false) {
        for bound in [true, false] {
            let report = g.buffer(&[0xcd; 17 * 16]);
            let slot = if bound {
                Slot::texture(rid(src.gpuResourceID()), 0., 0)
            } else {
                Slot::NULL
            };
            let table = g.table(&[slot, Slot::buffer(report.gpuAddress(), 16 * 16)]);
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            g.dispatch(&k, &root.bytes, &[&report, &table], &[&src], [1, 1, 1]);
            let mut expected = vec![];
            for lane in 0..8 {
                if !bound {
                    expected.extend([0; 8]);
                    continue;
                }
                expected.extend([if lane == 0 { 0x71 } else { 0 }, 0, 0, 1]);
                expected.extend(if (1..=3).contains(&lane) {
                    [0, 0, 0, 1]
                } else {
                    [2, 1, 2, 1]
                });
            }
            expected.extend([0xcdcdcdcd; 4]);
            assert_eq!(read(&report), expected, "bound={bound}");
        }
    }
}

pub(super) fn gradients(g: &Gpu, reference: bool) {
    let rs = image_root(1);
    let single = image(g, MTLTextureType::Type2D, false, 2);
    let layers = image(g, MTLTextureType::Type2DArray, false, 2);
    let at = |layer: usize, level: usize, x: usize, y: usize| {
        color(100 * layer + 20 * level + 4 * y + x)
    };
    for (t, count, base) in [(&single, 1, 0), (&layers, 3, 1)] {
        for layer in 0..count {
            for level in 0..2 {
                let width = 4 >> level;
                let plane = (0..width * (2 >> level))
                    .map(|i| at(base + layer, level, i % width, i / width))
                    .collect::<Vec<_>>();
                put(t, layer, level, &plane);
            }
        }
    }
    let mut expected = vec![];
    for y in 0..2 {
        for x in 0..4 {
            let level = x & 1;
            let a = at(0, level, x >> level, y >> level);
            let layer = 1 + [0, 0, 2, 2][x];
            let b = at(layer, y, ((x >> y) + 1).min((4 >> y) - 1), 0);
            expected.extend([a[0], a[1], b[2], b[3]]);
        }
    }
    expected.extend([0xcdcdcdcd; 4]);
    for k in g.kernels(GRADIENTS, &rs, reference) {
        let report = g.buffer(&[0xcd; 9 * 16]);
        dispatch(g, &k, &rs, &[&single, &layers], &report, 0., [1; 3]);
        assert_eq!(read(&report), expected);
    }
}

// D3D11.3 §§7.18 and 22.4.18. Sampler bias also applies to an LOD
// derived from explicit gradients. A converter comparison alone would miss
// implementations that use the raw gradients without this offset.
#[test]
#[ignore = "requires a physical Metal 4 device"]
fn sample_grad_applies_signed_sampler_bias_before_mip_clamping() {
    let g = Gpu::new();
    let rs = image_root(1);
    let single = image(&g, MTLTextureType::Type2D, false, 2);
    let layers = image(&g, MTLTextureType::Type2DArray, false, 2);
    for (texture, slices) in [(&single, 1), (&layers, 3)] {
        for slice in 0..slices {
            put(texture, slice, 0, &[[0f32.to_bits(); 4]; 8]);
            put(texture, slice, 1, &[[1f32.to_bits(); 4]; 2]);
        }
    }
    let d = MTLSamplerDescriptor::new();
    d.setSupportArgumentBuffers(true);
    d.setMipFilter(MTLSamplerMipFilter::Linear);
    d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
    let (spatial, limits) =
        crate::native_dxil::sampler::native_words(1, 1, 0., f32::MAX, [3; 3], false);
    let layout = rs.layout();
    for (pass, k) in g.kernels(GRADIENTS, &rs, false).iter().enumerate() {
        for bias in [0., 1., -1., 0.25, -0.25, 0.5, -0.43725, 1. / 256.] {
            let mut slot = Slot::sampler(rid(sampler.gpuResourceID()), bias);
            slot.texture_view_id = spatial;
            slot.metadata |= u64::from(limits) << 32;
            let samplers = g.table(&[slot]);
            let report = g.buffer(&[0xcd; 9 * 16]);
            let resources = g.table(&[
                Slot::texture(rid(single.gpuResourceID()), 0., 0),
                Slot::texture(rid(layers.gpuResourceID()), 0., 0),
                Slot::buffer(report.gpuAddress(), 8 * 16),
            ]);
            let mut root = layout.new_argument_buffer();
            root.set_descriptor_table(layout, 0, resources.gpuAddress());
            root.set_descriptor_table(layout, 1, samplers.gpuAddress());
            g.dispatch(
                k,
                &root.bytes,
                &[&report, &resources, &samplers],
                &[&single, &layers],
                [1; 3],
            );
            // The longest derivative spans exactly 1 or 2 texels. With
            // constant mip colors 0 and 1, the answer is the biased LOD.
            let mut expected = Vec::new();
            let level = |n: u32| (n as f32 + bias).clamp(0., 1.).to_bits();
            for y in 0..2 {
                for x in 0..4 {
                    expected.extend([level(x & 1), level(x & 1), level(y), level(y)]);
                }
            }
            expected.extend([0xcdcdcdcd; 4]);
            assert_eq!(read(&report), expected, "pass={pass} bias={bias}");
        }
    }
}

pub(super) fn depth(layer: usize, mip: usize, x: usize, y: usize) -> f32 {
    // Constant level one isolates bias from the footprint of linear filtering.
    if mip == 1 {
        return if layer.is_multiple_of(2) { 0. } else { 1. };
    }
    ((x + 2 * y + layer) % 4) as f32 * 0.25
}

pub(super) fn depth_image(g: &Gpu, array: bool) -> Texture {
    let count = if array { 3 } else { 1 };
    let d = MTLTextureDescriptor::new();
    d.setTextureType(if array {
        MTLTextureType::Type2DArray
    } else {
        MTLTextureType::Type2D
    });
    d.setPixelFormat(MTLPixelFormat::Depth32Float);
    d.setStorageMode(MTLStorageMode::Private);
    d.setUsage(MTLTextureUsage::ShaderRead);
    unsafe {
        d.setWidth(4);
        d.setHeight(2);
        d.setArrayLength(count);
        d.setMipmapLevelCount(2);
    }
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    // Two padded 256-byte rows for each slice and mip.
    let mut data = vec![0u32; count * 2 * 128];
    for layer in 0..count {
        for mip in 0..2 {
            for y in 0..(2 >> mip) {
                for x in 0..(4 >> mip) {
                    data[(layer * 2 + mip) * 128 + y * 64 + x] = depth(layer, mip, x, y).to_bits();
                }
            }
        }
    }
    let src = g.buffer(&bytes(&data));
    g.submit([&src], || {}, &[&t], |enc| {
        for layer in 0..count {
            for mip in 0..2 {
                let r = region(4 >> mip, 2 >> mip);
                // Copy only the valid rectangle. Both allocations stay
                // resident until the completion event.
                unsafe {
                    enc.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                        &src, (layer * 2 + mip) * 512, 256, 0, r.size, &t, layer, mip, r.origin,
                    );
                }
            }
        }
    });
    t
}

pub(super) fn comparison(g: &Gpu, reference: bool) {
    let rs = image_root_with_samplers(1, 2);
    let l = rs.layout();
    let single = depth_image(g, false);
    let layers = depth_image(g, true);
    for k in g.kernels(COMPARE, &rs, reference) {
        for reverse in [false, true] {
            let d = MTLSamplerDescriptor::new();
            d.setSupportArgumentBuffers(true);
            d.setMinFilter(MTLSamplerMinMagFilter::Linear);
            d.setMagFilter(MTLSamplerMinMagFilter::Linear);
            d.setMipFilter(MTLSamplerMipFilter::Nearest);
            d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
            d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
            let ordinary = g.device.newSamplerStateWithDescriptor(&d).unwrap();
            d.setCompareFunction(if reverse {
                MTLCompareFunction::Greater
            } else {
                MTLCompareFunction::LessEqual
            });
            let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
            for (mip, bound) in [(0, true), (1, true), (0, false)] {
                // The default reference does not apply separate sampler bias
                // or guarantee zero dimensions for a null view.
                if k.reference && (mip != 0 || !bound) {
                    continue;
                }
                let report = g.buffer(&[0xcd; 17 * 16]);
                let samplers = g.table(&[
                    Slot::sampler(rid(sampler.gpuResourceID()), mip as f32),
                    Slot::sampler(rid(ordinary.gpuResourceID()), 0.),
                ]);
                let slot = |t: &Texture| {
                    if bound {
                        Slot::texture(rid(t.gpuResourceID()), 0., 0)
                    } else {
                        Slot::NULL
                    }
                };
                let resources = g.table(&[
                    slot(&single),
                    slot(&layers),
                    Slot::buffer(report.gpuAddress(), 16 * 16),
                ]);
                let mut root = l.new_argument_buffer();
                root.set_descriptor_table(l, 0, resources.gpuAddress());
                root.set_descriptor_table(l, 1, samplers.gpuAddress());
                g.dispatch(
                    &k,
                    &root.bytes,
                    &[&resources, &samplers, &report],
                    &[&single, &layers],
                    [1; 3],
                );
                let mut expected = vec![];
                for y in 0..2 {
                    let threshold = (y + 1) as f32 * 0.25;
                    let cmp = |layer, x| {
                        let pass = threshold <= depth(layer, mip, x, y);
                        u32::from(pass != reverse) as f32
                    };
                    for x in 0usize..4 {
                        let layer = [0, 0, 2, 2][x];
                        let a = cmp(0, x);
                        let b = (a + cmp(0, (x + 1).min(3))) * 0.5;
                        let c = cmp(layer, x.saturating_sub(1));
                        let result = if bound { [a, b, c, 50.] } else { [0.; 4] };
                        expected.extend(result.map(f32::to_bits));
                        let values = if bound {
                            [depth(0, 0, x, y), depth(1, 0, x, y), depth(1, 1, x, y), 0.]
                        } else {
                            [0.; 4]
                        };
                        expected.extend(values.map(f32::to_bits));
                    }
                }
                expected.extend([0xcdcdcdcd; 4]);
                assert_eq!(
                    read(&report),
                    expected,
                    "comparison mip={mip} bound={bound} reverse={reverse}"
                );
            }
        }
    }
}
