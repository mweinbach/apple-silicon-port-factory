//! Keep the independent texture, sampler and null checks at every call.
//! The field and coordinates are dyadic so the CPU oracle needs no tolerance.
use super::super::{sample_run::layout, shared_zero::CODE};
use super::*;

const BYTES: usize = 32 * 6 * 16;
const PACKED: MTLPixelFormat = MTLPixelFormat::RG11B10Float;

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn array_zero_endpoint() {
    let g = Gpu::new();
    let rs = layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::shared_zero::ARRAY, Some(&rs), &opts);
    let tr = translate_with_passes(
        &req,
        Passes {
            array_zero_runs: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert!(tr.msl.contains("pf_array_fast = true;"));
    let k = g.native(&tr);
    let (t, packed) = array_textures(&g);
    check_array_samples(&g, &rs, &k, &t, &packed);
}

fn array_textures(g: &Gpu) -> (Texture, Texture) {
    let d = MTLTextureDescriptor::new();
    d.setTextureType(MTLTextureType::Type2DArray);
    d.setPixelFormat(MTLPixelFormat::RGBA32Float);
    d.setStorageMode(MTLStorageMode::Shared);
    d.setUsage(MTLTextureUsage::ShaderRead);
    unsafe {
        d.setWidth(2);
        d.setHeight(2);
        d.setArrayLength(4);
        d.setMipmapLevelCount(2);
    }
    let t = g.device.newTextureWithDescriptor(&d).unwrap();
    d.setPixelFormat(PACKED);
    let packed = g.device.newTextureWithDescriptor(&d).unwrap();
    for z in 0..4 {
        for level in 0..2 {
            let width = 2 >> level;
            for (image, stride) in [(&t, 16), (&packed, 4)] {
                let mut pixels = Vec::new();
                for j in 0..width * width {
                    if stride == 16 {
                        pixels
                            .extend([j as f32 / 8., z as f32, level as f32, 1.].map(f32::to_bits));
                    } else {
                        // Unsigned e5m6, e5m6, e5m5 for the same dyadic values.
                        let r = [0, 12 << 6, 13 << 6, (13 << 6) + 32][j];
                        let g = [0, 15 << 6, 16 << 6, (16 << 6) + 32][z];
                        let b = [0, 15 << 5][level];
                        pixels.push(r | g << 11 | b << 22);
                    }
                }
                // One complete slice with a unique layer and mip in G and B.
                unsafe {
                    image.replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                        region(width, width),
                        level,
                        z,
                        NonNull::new(pixels.as_mut_ptr().cast()).unwrap(),
                        width * stride,
                        pixels.len() * 4,
                    );
                }
            }
        }
    }
    (t, packed)
}

fn check_array_samples(g: &Gpu, rs: &RootSignature, k: &Kernel, t: &Texture, packed: &Texture) {
    for (bias, min, missing, tagged) in [
        (0., 0., false, false),
        (1., 0., false, false),
        (0., 1., false, false),
        (0., 0., true, false),
        (0., 0., false, true),
        (1., 0., false, true),
    ] {
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setMipFilter(MTLSamplerMipFilter::Nearest);
        d.setLodMinClamp(min);
        let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
        let mut state = Slot::sampler(rid(sampler.gpuResourceID()), bias);
        state.metadata |= u64::from(sampler::limits(0, 1, min, f32::MAX).unwrap()) << 32;
        let samplers = g.table(&[state]);
        const SIZE: usize = 32 * 5 * 16;
        let out = g.buffer(&[0xcd; SIZE + 16]);
        let mut slots = [Slot::NULL; 7];
        let (image, tag) = if tagged {
            (packed, packed_filter::mapped_image(8, 15) as u32)
        } else {
            (t, 0)
        };
        if !missing {
            slots[2] = Slot::texture(rid(image.gpuResourceID()), 0., tag);
        }
        slots[6] = Slot::buffer(out.gpuAddress(), SIZE as u64);
        let heap = g.table(&slots);
        let layout = rs.layout();
        let mut root = layout.new_argument_buffer();
        root.set_descriptor_table(layout, 0, heap.gpuAddress());
        root.set_descriptor_table(layout, 1, samplers.gpuAddress());
        g.dispatch(
            k,
            &root.bytes,
            &[&out, &heap, &samplers],
            &[image],
            [1, 1, 1],
        );
        let words = read(&out);
        assert_eq!(&words[SIZE / 4..], &[0xcdcd_cdcd; 4]);
        for lane in 0..32 {
            let u = (lane & 7) as f32 * 0.25 - 0.375;
            let v = (lane >> 3) as f32 * 0.25 - 0.125;
            let z = (lane & 7) as f32 - 1.5;
            let color = |x: f32, y: f32, slice: f32, level: f32| {
                if missing {
                    return [0.; 4];
                }
                // Address the stored texel. In particular, -0.5 selects layer 0,
                // whose green channel was initialized from an unsigned index.
                let layer = slice.round_ties_even().clamp(0., 3.) as usize;
                let mip = (level + bias).clamp(min, 1.) as usize;
                let width = 2usize >> mip;
                let axis =
                    |p: f32| (p * width as f32).floor().clamp(0., (width - 1) as f32) as usize;
                let index = axis(x) + width * axis(y);
                [index as f32 / 8., layer as f32, mip as f32, 1.]
            };
            let a = color(u, v, z, 0.);
            let expected = [
                a,
                color(v - 0.5, u + 0.5, z, 0.),
                color(u + 0.5, v, z + 1., 0.),
                color(u + a[0], v, z, 0.),
                color(u, v, z, 1.),
            ];
            for (j, pixel) in expected.iter().enumerate() {
                let start = 4 * (lane * 5 + j);
                assert_eq!(
                    &words[start..start + 4],
                    &pixel.map(f32::to_bits),
                    "lane {lane} sample {j} bias {bias} min {min} null {missing} tagged {tagged}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn active_array_endpoint() {
    use super::super::shared_zero::{active_layout, ACTIVE};
    let g = Gpu::new();
    let rs = active_layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ACTIVE, Some(&rs), &opts);
    let tr = translate_with_passes(
        &req,
        Passes {
            array_zero_runs: true,
            active_array_zero: true,
            hardware_zero_lod: true,
            ..Passes::NONE
        },
    )
    .unwrap();
    assert!(tr.msl.contains("uint pf_slice ="));
    let guards = inactive::contract(&tr.access).unwrap();
    assert_eq!(guards.len(), 1);
    let offset = guards[0].offset as usize;
    let k = g.native(&tr);
    let (plain, packed) = array_textures(&g);
    const SIZE: usize = 32 * 4 * 16;
    // Rebind one pipeline. Some private calls have an inactive descriptor,
    // including a stale exclusion where the shader must report failure.
    for (enabled, private, exclude, tagged, missing, bias, min, linear) in [
        (1u32, false, false, true, false, 0., 0., true),
        (1, true, false, false, false, 0., 0., true),
        (0, true, true, true, true, 0., 0., true),
        (1, true, true, true, true, 0., 0., true),
        (0, false, false, false, false, 0., 0., true),
        (1, false, false, false, true, 0., 0., true),
        (1, true, false, true, false, 1., 0., true),
        (1, false, false, true, false, 0., 1., true),
        (1, false, false, true, false, 0., 0., false),
    ] {
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setMipFilter(MTLSamplerMipFilter::Nearest);
        d.setLodMinClamp(min);
        if linear {
            d.setMinFilter(MTLSamplerMinMagFilter::Linear);
            d.setMagFilter(MTLSamplerMinMagFilter::Linear);
        }
        let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
        let mut state = Slot::sampler(rid(sampler.gpuResourceID()), bias);
        let (spatial, limits) = sampler::native_words(
            if linear { 0x14 } else { 0 },
            1,
            min,
            f32::MAX,
            [3; 3],
            false,
        );
        state.texture_view_id = spatial;
        state.metadata |= u64::from(limits) << 32;
        let samplers = g.table(&[state]);
        let out = g.buffer(&[0xcd; SIZE + 16]);
        let report = g.buffer(&[0; 16]);
        let mut data = [0; 256];
        data[..4].copy_from_slice(&enabled.to_le_bytes());
        let settings = g.buffer(&data);
        let (image, tag) = if tagged {
            (&packed, packed_filter::mapped_image(8, 15) as u32)
        } else {
            (&plain, 0)
        };
        let heap = g.table(&[
            if missing {
                Slot::NULL
            } else {
                Slot::texture(rid(image.gpuResourceID()), 0., tag)
            },
            Slot::buffer(out.gpuAddress(), SIZE as u64),
            Slot::buffer(settings.gpuAddress(), 256),
        ]);
        let layout = rs.layout();
        let mut root = layout.new_argument_buffer();
        root.set_descriptor_table(layout, 0, heap.gpuAddress());
        root.set_descriptor_table(layout, 1, samplers.gpuAddress());
        let original = g.buffer(&root.bytes);
        let mut wrapper = vec![0; offset];
        for word in [
            mip::MARKER,
            original.gpuAddress(),
            if exclude { report.gpuAddress() } else { 0 },
            0,
            0,
            0,
        ] {
            wrapper.extend(word.to_le_bytes());
        }
        g.dispatch(
            &k,
            if private { &wrapper } else { &root.bytes },
            &[&original, &heap, &samplers, &settings, &out, &report],
            &[image],
            [1, 1, 1],
        );
        let status = if !exclude {
            0
        } else if enabled == 0 {
            mip::PASSED
        } else {
            mip::FAILED
        };
        assert_eq!(
            read(&report),
            [status, if exclude { enabled } else { 0 }, 0, 0]
        );
        let words = read(&out);
        assert_eq!(&words[SIZE / 4..], &[0xcdcd_cdcd; 4]);
        if enabled == 0 || exclude {
            assert!(words.iter().all(|&w| w == 0xcdcd_cdcd));
            continue;
        }
        for lane in 0..32 {
            let u = (lane & 7) as f32 * 0.25 - 0.125;
            let v = (lane >> 3) as f32 * 0.25 - 0.125;
            let layer = ((lane & 7) as f32 - 1.5).round_ties_even().clamp(0., 3.) as usize;
            let color = |x: f32, y: f32| {
                if missing {
                    return [0.; 4];
                }
                if min > 0. || bias > 0. {
                    return [0., layer as f32, 1., 1.];
                }
                let axis = |p: f32| {
                    if linear {
                        (2. * p - 0.5).clamp(0., 1.)
                    } else {
                        (2. * p).floor().clamp(0., 1.)
                    }
                };
                [(axis(x) + 2. * axis(y)) / 8., layer as f32, 0., 1.]
            };
            let a = color(u, v);
            for (j, pixel) in [
                a,
                color(v, u),
                color(u + 0.25, v + 0.25),
                color(u + a[0], v),
            ]
            .into_iter()
            .enumerate()
            {
                let start = (lane * 4 + j) * 4;
                assert_eq!(
                    &words[start..start + 4],
                    &pixel.map(f32::to_bits),
                    "lane {lane} sample {j} tagged {tagged} linear {linear} bias {bias} min {min}"
                );
            }
        }
    }
}

fn texture(g: &Gpu, slot: usize, contrast: bool) -> Texture {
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
                // Move one red corner from 1 to 2^-12 so interpolation
                // can distinguish device rounding from the exact plane.
                let r = if contrast && k == 0 {
                    3 << 6
                } else {
                    (15 << 6) + k * 2
                };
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
    check_filter(g, k, rs, projected, false);
}

fn check_filter(g: &Gpu, k: &Kernel, rs: &RootSignature, projected: bool, hardware_zero: bool) {
    let textures: Vec<_> = (0..4).map(|j| texture(g, j, hardware_zero)).collect();
    // The sampler and views vary without relinking the pipeline. Null
    // accesses and fractional view floors require native descriptor checks.
    let cases = [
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
    ];
    // Exercise ordinary nearest mips and three ways to miss the guard.
    let extra = [
        (0x14, 1, 31., false),
        (0x55, 2, 31., false),
        (0x15, 1, 2.1, false),
        (0x15, 1, 31., true),
    ];
    let ordinary = cases
        .into_iter()
        .map(|c| (c, (if c.0 { 0x15 } else { 0 }, 1, f32::MAX, false)));
    for ((linear, bias, min_lod, floor, missing), (filter, ratio, max, wrap)) in ordinary.chain(
        extra
            .into_iter()
            .filter(|_| hardware_zero)
            .map(|s| (cases[0], s)),
    ) {
        if k.reference && (missing.is_some() || floor != 0. || bias != 0.) {
            continue;
        }
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        let address = if wrap {
            MTLSamplerAddressMode::Repeat
        } else {
            MTLSamplerAddressMode::ClampToEdge
        };
        d.setSAddressMode(address);
        d.setTAddressMode(address);
        d.setMaxAnisotropy(ratio);
        d.setLodMaxClamp(max);
        d.setLodMinClamp(min_lod);
        if linear {
            d.setMinFilter(MTLSamplerMinMagFilter::Linear);
            d.setMagFilter(MTLSamplerMinMagFilter::Linear);
        }
        if filter & 1 != 0 {
            d.setMipFilter(MTLSamplerMipFilter::Linear);
        } else {
            d.setMipFilter(MTLSamplerMipFilter::Nearest);
        }
        let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
        let mut state = Slot::sampler(rid(sampler.gpuResourceID()), bias);
        if !k.reference {
            let modes = if wrap { [1, 1, 3] } else { [3; 3] };
            let (spatial, limits) =
                sampler::native_words(filter, ratio as u32, min_lod, max, modes, false);
            state.texture_view_id = spatial;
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
        let direct = hardware_zero
            && linear
            && bias.to_bits() == 0
            && min_lod == 0.
            && floor == 0.
            && ratio == 1
            && !wrap
            && max >= 31.;
        let hardware = (direct || k.reference && min_lod.fract() != 0.)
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
                if wrap {
                    // Two texels, alternating between 0 and 1 on each interval.
                    1. - ((loc + offset).rem_euclid(2.) - 1.).abs()
                } else {
                    (loc + offset).clamp(0., 1.)
                }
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
                    let mut red = 1. + value / 32.;
                    if hardware_zero && j == 0 {
                        let weight = (1. - axis(x, offset)) * (1. - axis(y, -offset));
                        red -= (1. - 1. / 4096.) * weight * (1. - fraction);
                    }
                    [red, 1. + value / 64., 1. + value / 32., 1.]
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
                let expected = if let Some(raw) = hardware
                    .as_ref()
                    .filter(|_| j % 2 == 0 && missing != Some(j))
                {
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
fn snapped_zero_boundaries() {
    let g = Gpu::new();
    let helper = include_str!("../../texture/snapped_point.metal");
    let probe = r#"
struct Probe { device const uint4 *in; device uint2 *out; };
kernel void probe(constant Probe& root [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    uint4 q = root.in[i];
    root.out[i] = pf_snapped_point(as_type<float2>(q.xy), q.zw);
}"#;
    let k = g.probe(format!(
        "#include <metal_stdlib>\nusing namespace metal;\n{helper}\n{probe}"
    ));
    let mut control = 0;
    for index in 0..10 {
        let cases: Vec<_> = (1..=16384u32)
            .map(|n| {
                let across = 16385 - n;
                let pos = |width| {
                    let t = ((f64::from(width / 2) - 1. / 512.) / f64::from(width)) as f32;
                    [
                        t.next_down(),
                        t,
                        t.next_up(),
                        0.,
                        -0.,
                        1.,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        f32::NAN,
                        f32::from_bits(1),
                    ][index]
                        .to_bits()
                };
                [pos(n), pos(across), n, across]
            })
            .collect();
        let input = g.buffer(&bytes(cases.as_flattened()));
        let out = g.buffer(&vec![0xcd; (cases.len() + 1) * 8]);
        let root: Vec<_> = [input.gpuAddress(), out.gpuAddress()]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        g.dispatch(&k, &root, &[&input, &out], &[], [512, 1, 1]);
        let got = read(&out);
        assert_eq!(&got[cases.len() * 2..], &[0xcdcd_cdcd; 2]);
        for (i, q) in cases.iter().enumerate() {
            for axis in 0..2 {
                let size = q[axis + 2];
                let x = f64::from(f32::from_bits(q[axis])) * f64::from(size);
                let want = (((x * 256.).round_ties_even() as u32) >> 8).min(size - 1);
                control += usize::from(want != (x as u32).min(size - 1));
                assert_eq!(got[2 * i + axis], want, "{q:?} axis {axis}");
            }
        }
    }
    assert!(control > 0);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn paired_zero_endpoint() {
    compare_pairs(super::super::shared_zero::PAIRED, false, false, 8);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn sample_loop_endpoint() {
    compare_pairs(super::super::shared_zero::LOOP, true, false, 1);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn paired_weights_endpoint() {
    compare_pairs(super::super::shared_zero::WEIGHTS, false, true, 1);
}

fn compare_pairs(code: &[u8], folded: bool, weights: bool, rows: usize) {
    compare_reads(code, folded, weights, rows, false);
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn view_run_endpoint() {
    compare_reads(super::super::shared_zero::PAIRED, false, false, 8, true);
}

fn compare_reads(code: &[u8], folded: bool, weights: bool, rows: usize, views: bool) {
    use crate::native_dxil::tests::shared_zero::paired_layout;
    let g = Gpu::new();
    let rs = paired_layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(code, Some(&rs), &opts);
    let kernels = [false, true].map(|trial| {
        let paired_zero = !views && (weights || folded || trial);
        let tr = translate_with_passes(
            &req,
            Passes {
                paired_zero,
                view_runs: views && trial,
                inline_zero_view: views,
                reciprocal: weights,
                unit_ratio: weights,
                paired_floor: weights && trial,
                sample_loop: folded && trial,
                share_zero_lod: true,
                hardware_zero_lod: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(tr.msl.contains("if (pf_pair)"), paired_zero);
        assert_eq!(tr.msl.contains("if (direct)"), views && trial);
        assert_eq!(tr.msl.contains("for (uint pf_base"), folded && trial);
        assert_eq!(tr.msl.contains("pf_rcp(min("), weights && trial);
        g.native(&tr)
    });
    let images = [texture(&g, 0, true), texture(&g, 2, false)];
    let samplers = [false, true].map(|linear| {
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        d.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        d.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        if linear {
            d.setMinFilter(MTLSamplerMinMagFilter::Linear);
            d.setMagFilter(MTLSamplerMinMagFilter::Linear);
        }
        d.setMipFilter(MTLSamplerMipFilter::Linear);
        g.device.newSamplerStateWithDescriptor(&d).unwrap()
    });
    let size = rows * 32 * 16;
    let mut control = Vec::new();
    // Rebind one PSO. Each miss must fall back before any sample in the run.
    for case in [0, 1, 2, 3, 4, 5, 6, 7, 0] {
        let states = [0, 1].map(|j| {
            let linear = match case {
                1 => 1 - j,
                2 => 0,
                3 => 1,
                _ => j,
            };
            let bias = if case == 4 && j == 1 { 1. } else { 0. };
            let mut state = Slot::sampler(rid(samplers[linear].gpuResourceID()), bias);
            let (spatial, limits) = sampler::native_words(
                if linear == 1 { 0x15 } else { 1 },
                1,
                0.,
                f32::MAX,
                [3; 3],
                false,
            );
            state.texture_view_id = spatial;
            state.metadata |= u64::from(limits) << 32;
            state
        });
        let samplers = g.table(&states);
        let results = kernels.each_ref().map(|k| {
            let report = g.buffer(&vec![0xcd; size + 16]);
            let mut slots = [Slot::NULL; 3];
            for j in 0..2 {
                if case == 5 + j {
                    continue;
                }
                let floor = if case == 7 && j == 0 { 1. } else { 0. };
                slots[j] = Slot::texture(
                    rid(images[j].gpuResourceID()),
                    floor,
                    packed_filter::mapped_image(8, 15) as u32,
                );
            }
            slots[2] = Slot::buffer(report.gpuAddress(), size as u64);
            let views = g.table(&slots);
            let layout = rs.layout();
            let mut root = layout.new_argument_buffer();
            root.set_descriptor_table(layout, 0, views.gpuAddress());
            root.set_descriptor_table(layout, 1, samplers.gpuAddress());
            g.dispatch(
                k,
                &root.bytes,
                &[&report, &views, &samplers],
                &[&images[0], &images[1]],
                [1, 1, 1],
            );
            let words = read(&report);
            assert_eq!(&words[size / 4..], &[0xcdcd_cdcd; 4]);
            assert!(!words[..size / 4].contains(&0xcdcd_cdcd));
            words
        });
        assert_eq!(results[0], results[1], "case {case}");
        if control.is_empty() {
            control = results[0].clone();
            if !folded && !weights {
                // The even tie rounds X to texel one; Y stays at zero.
                assert_eq!(control[0], (1.0f32 + 1. / 32.).to_bits());
            }
        }
        if (!folded && !weights) || case == 0 || case == 5 {
            assert_eq!(control == results[1], case == 0);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn hardware_zero_endpoint() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let rs = layout();
    for (bytes, projected) in [
        (CODE, false),
        (crate::native_dxil::tests::level_calls::RGB_PLANES, true),
    ] {
        let req = CompileRequest::new(bytes, Some(&rs), &opts);
        for (share_zero_lod, inline_zero_view) in [(false, false), (true, false), (true, true)] {
            let tr = translate_with_passes(
                &req,
                Passes {
                    hardware_zero_lod: true,
                    share_zero_lod,
                    inline_zero_view,
                    packed_zero_lod: true,
                    plane_fma: true,
                    rgb_words: true,
                    sample_components: projected,
                    ..Passes::NONE
                },
            )
            .unwrap();
            assert!(tr
                .optimizations
                .iter()
                .any(|o| o.pass == "hardware_zero_lod"));
            check_filter(&g, &g.native(&tr), &rs, projected, true);
        }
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
