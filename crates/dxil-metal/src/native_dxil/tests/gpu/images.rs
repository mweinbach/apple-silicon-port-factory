//! Independent CPU expectations for dimensions, coordinate conversion,
//! offsets, gather order and mip choice. All pixels are exactly representable.
use super::*;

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

fn plane(t: &Texture, z: usize, mip: usize) -> (MTLRegion, usize) {
    let mut r = region(t.width() >> mip, t.height() >> mip);
    if t.textureType() == MTLTextureType::Type3D {
        r.origin.z = z;
        (r, 0)
    } else {
        (r, z)
    }
}

fn put(t: &Texture, z: usize, mip: usize, data: &[[u32; 4]]) {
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

fn get(t: &Texture, z: usize) -> Vec<[u32; 4]> {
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
