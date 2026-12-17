//! The half oracle uses exact powers of two and a search over representable
//! magnitudes. It shares no bit conversion algorithm with the MSL emitter.
use super::*;

fn unpack(h: u32) -> f32 {
    let e = (h >> 10) & 31;
    let m = (h & 1023) as f32;
    let x = match e {
        0 => m * 2f32.powi(-24),
        31 if m == 0. => f32::INFINITY,
        31 => f32::NAN,
        _ => (1. + m / 1024.) * 2f32.powi(e as i32 - 15),
    };
    if h & 0x8000 != 0 {
        -x
    } else {
        x
    }
}

fn pack(x: f32) -> u32 {
    let sign = u32::from(x.is_sign_negative()) << 15;
    if x.is_nan() {
        return 0x7e00;
    }
    if x.is_infinite() {
        return sign | 0x7c00;
    }
    let (mut lo, mut hi) = (0, 0x7c00);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if unpack(mid) <= x.abs() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    sign | lo
}

fn expected(x: f32, y: u32) -> [u32; 12] {
    let a = x.to_bits();
    let z = unpack(y);
    let flags = u32::from(x.is_nan())
        | u32::from(x.is_infinite()) << 1
        | u32::from(x.is_finite()) << 2
        | u32::from(x != 0.) << 3
        | u32::from(x >= 0.) << 4;
    let n = match y & 7 {
        0 => a.reverse_bits(),
        1 => {
            let bits = if (a as i32) < 0 { !a } else { a };
            31u32.wrapping_sub(bits.leading_zeros())
        }
        2 => {
            if a == 0 {
                u32::MAX
            } else {
                a.trailing_zeros()
            }
        }
        3 => a.count_ones(),
        _ => a.wrapping_mul(341).wrapping_add(y) ^ 0x8cfc2af1,
    };
    let sat = if x > 0. { x.min(1.) } else { 0. };
    [
        pack(x),
        z.to_bits(),
        pack(z),
        unpack(pack(x)).to_bits(),
        flags,
        x.min(2.).to_bits(),
        x.max(-3.).to_bits(),
        sat.to_bits(),
        n,
        x.round_ties_even().to_bits(),
        x as u32,
        x as i32 as u32,
    ]
}

fn compare(lane: usize, word: usize, want: u32, got: u32) {
    let same = match word {
        // NaN payloads are implementation-defined. Packed high bits must
        // still be zero. The other cases require every bit, including -0.
        0 | 2 if unpack(want).is_nan() => got <= 65535 && unpack(got).is_nan(),
        1 | 3 | 9 if f32::from_bits(want).is_nan() => f32::from_bits(got).is_nan(),
        _ => want == got,
    };
    assert!(
        same,
        "numeric lane {lane} word {word}: expected {want:#010x}, got {got:#010x}"
    );
}

fn dispatch_numeric(
    g: &Gpu,
    k: &Kernel,
    rs: &RootSignature,
    addresses: bool,
    inputs: &[[u32; 2]],
) -> Vec<u32> {
    let count = inputs.len();
    assert_eq!(count % 64, 0);
    let l = rs.layout();
    let src = g.buffer(&bytes(inputs.as_flattened()));
    let mut params = [0u32; 64];
    params[..2].copy_from_slice(&[count as u32, 64]);
    let cb = g.buffer(&bytes(&params));
    let out = g.buffer(&vec![0xcd; count * 64 + 16]);
    let table = g.table(&[
        Slot::buffer(cb.gpuAddress(), 256),
        Slot::buffer(src.gpuAddress(), src.length() as u64),
        Slot::buffer(out.gpuAddress(), (count * 64) as u64),
    ]);
    let mut root = l.new_argument_buffer();
    if addresses {
        for (i, b) in [&cb, &src, &out].into_iter().enumerate() {
            root.set_root_descriptor(l, i, b.gpuAddress());
        }
    } else {
        root.set_descriptor_table(l, 0, table.gpuAddress());
    }
    g.dispatch(
        k,
        &root.bytes,
        &[&cb, &src, &out, &table],
        &[],
        [(count / 64) as u32, 1, 1],
    );
    read(&out)
}

fn fraction_inputs() -> Vec<[u32; 2]> {
    // Cover both signs, all exponents, adjacent powers of two, conversion
    // boundaries, payloads on either side of the quiet NaN bit and midpoints.
    (0u32..(512 * 64))
        .map(|i| {
            let j = i & 63;
            let m = match j {
                0..=3 => j,
                4..=7 => 0x7fffff - (j - 4),
                8..=11 => 0x3ffffe + (j - 8),
                _ => i.wrapping_mul(0x9e3779b9) & 0x7fffff,
            };
            [((i >> 6) << 23) | m, !i]
        })
        .collect()
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn fractional_parts_and_saturating_casts_preserve_defined_bits() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    let inputs = fraction_inputs();
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(FRACTIONS, Some(&rs), &opts);
        let run = |predicated_scalars, compact_ftou, bounded_fraction| {
            let t = translate_with_passes(
                &req,
                Passes {
                    predicated_scalars,
                    compact_ftou,
                    bounded_fraction,
                    ..Passes::NONE
                },
            )
            .unwrap();
            let kernel = g.native(&t);
            dispatch_numeric(&g, &kernel, &rs, addresses, &inputs)
        };
        let original = run(false, false, false);
        let trial = run(true, false, false);
        let capped = run(true, true, false);
        for compact in [false, true] {
            let bounded = run(true, compact, true);
            assert_eq!(bounded.len(), trial.len());
            for (i, (&a, &b)) in trial.iter().zip(&bounded).enumerate() {
                assert_eq!(
                    a, b,
                    "bounded Frc layout={addresses} compact={compact} word={i}"
                );
            }
        }
        assert_eq!(capped.len(), trial.len());
        for (i, (&a, &b)) in trial.iter().zip(&capped).enumerate() {
            assert_eq!(a, b, "compact cast layout={addresses} word={i}");
        }
        assert_eq!(trial.len(), 16 * inputs.len() + 4);
        for (lane, &[bits, _]) in inputs.iter().enumerate() {
            let x = f32::from_bits(bits);
            let words = &trial[16 * lane..16 * lane + 16];
            let frac = f32::from_bits(words[0]);
            if x.is_finite() {
                // No denorm-preserve request. Pin the GPU's FTZ choice.
                // Subtract in binary64 before rounding to the highest
                // representable value strictly below one when necessary.
                let v = if x.is_subnormal() || x == 0. {
                    0.
                } else {
                    f64::from(x)
                };
                let expected = ((v - v.floor()) as f32).min(1.0f32.next_down());
                assert_eq!(frac.to_bits(), expected.to_bits(), "frac({bits:#010x})");
            } else {
                assert!(frac.is_nan(), "frac({bits:#010x})");
            }
            // Rust's saturating float casts are an independent check of
            // both integer limits, truncated finite inputs and NaN -> 0.
            assert_eq!(
                &words[1..4],
                &[x as u32, x as i32 as u32, bits],
                "bits={bits:#010x}"
            );
            assert_eq!(&words[4..], &[0xcdcdcdcd; 12]);
        }
        assert_eq!(&trial[inputs.len() * 16..], &[0xcdcdcdcd; 4]);
        // Compare even the implementation-defined NaN payloads for a
        // regression on this device, independently of the class check.
        for (i, (&a, &b)) in original.iter().zip(&trial).enumerate() {
            assert_eq!(a, b, "layout={addresses} word={i}");
        }
        assert_eq!(original.len(), trial.len());
    }
}

fn widened_bits(h: u32) -> u32 {
    // Keep the sign and all ten fraction bits, including signaling payloads.
    if h & 0x7fff > 0x7c00 {
        ((h & 0x8000) << 16) | 0x7f80_0000 | ((h & 0x3ff) << 13)
    } else {
        unpack(h).to_bits()
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn draw_half_carry_preserves_every_encoding() {
    // One point per pixel. Complement the high half so both inputs sweep
    // every encoding and an untouched, zero-filled pixel can never match.
    const POINTS: &str = r#"
struct HalfPoint {
    float4 position [[position]];
    float size [[point_size]];
    uint bits [[user(pf_texcoord_0)]];
};
vertex HalfPoint half_point(uint i [[vertex_id]]) {
    float2 xy = (float2(i & 255u, i >> 8) + 0.5f) / 128.0f - 1.0f;
    return {float4(xy.x, -xy.y, 0.5f, 1.0f), 1.0f, i | (~i << 16)};
}
"#;
    let g = Gpu::new();
    let opts = CompileOptions::default();
    for quiet in [false, true] {
        let code: &[u8] = if quiet {
            include_bytes!("../../fixtures/quiet_pair.dxil")
        } else {
            include_bytes!("../../fixtures/draw_half.dxil")
        };
        let req = CompileRequest::new(code, None, &opts);
        for (draw_half_carry, draw_half_pairs) in [(false, false), (true, false), (true, true)] {
            let passes = Passes {
                draw_half_carry,
                draw_half_pairs,
                quiet_draw_pairs: true,
                ..Passes::NONE
            };
            let t = translate_with_passes(&req, passes).unwrap();
            assert_eq!(
                t.msl.contains(" = pf_unpack_pair("),
                draw_half_pairs && !quiet
            );
            assert_eq!(
                t.msl.contains(" = pf_quiet_pair("),
                draw_half_pairs && quiet
            );
            let [pixels] = draw::pixels(
                &g,
                t,
                (POINTS, "half_point"),
                (MTLPrimitiveType::Point, 65536),
                256,
                MTLPixelFormat::RG32Uint,
            );
            assert_eq!(pixels.len(), 65536 * 2);
            for (i, pair) in pixels.chunks_exact(2).enumerate() {
                let h = i as u32;
                assert_eq!(
                    pair,
                    [h, h ^ 0xffff].map(|word| {
                        if quiet {
                            let x = f32::from_bits(widened_bits(word));
                            // Half inputs make the product exact in binary32.
                            ((x * 1.5 + 0.25).max(0.0)).to_bits()
                        } else {
                            widened_bits(word)
                        }
                    }),
                    "half {h:#06x}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn half_widen_preserves_every_encoding() {
    let g = Gpu::new();
    let opts = CompileOptions::default();
    // The first scalar narrows exactly. Vary unrelated high bits of the second
    // scalar while sweeping every binary16 encoding in its low word.
    let inputs: Vec<_> = [0u32, 0xa5a5, 0x7fff, 0xffff]
        .into_iter()
        .flat_map(|upper| (0..=65535).map(move |h| [1f32.to_bits(), (upper << 16) | h]))
        .collect();
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(NUMERIC, Some(&rs), &opts);
        let run = |half_widen, half_carry| {
            let passes = Passes {
                half_widen,
                half_carry,
                ..Passes::NONE
            };
            let translation = translate_with_passes(&req, passes).unwrap();
            let kernel = g.native(&translation);
            dispatch_numeric(&g, &kernel, &rs, addresses, &inputs)
        };
        let original = run(false, false);
        for half_carry in [false, true] {
            let trial = run(true, half_carry);
            assert_eq!(trial.len(), inputs.len() * 16 + 4);
            assert_eq!(original.len(), trial.len());
            for (lane, input) in inputs.iter().enumerate() {
                let h = input[1] & 0xffff;
                let expected = widened_bits(h);
                let at = lane * 16;
                assert_eq!(trial[at + 1], expected, "half input {:#010x}", input[1]);
                assert_eq!(&trial[at..at + 16], &original[at..at + 16], "lane {lane}");
                assert_eq!(&trial[at + 12..at + 16], &[0xcdcdcdcd; 4]);
            }
            for allocation in [&original, &trial] {
                assert_eq!(&allocation[inputs.len() * 16..], &[0xcdcdcdcd; 4]);
            }
        }
    }
}

pub(super) fn run(g: &Gpu, reference: bool) {
    let cases = [
        0.,
        -0.,
        1.,
        -1.,
        -1.5,
        2.5,
        3.5,
        65504.,
        70000.,
        -70000.,
        f32::from_bits(0x3f801fff),
        1.9 * 2f32.powi(-24),
        -2f32.powi(-25),
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
        4294967296.,
        -2147483648.,
        2147483648.,
        -0.25,
        f32::MAX,
        -f32::MAX,
    ];
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        for k in g.kernels(NUMERIC, &rs, reference) {
            // The independent full-domain native oracle covers non-exact
            // conversions and exceptional values. Compare the reference on
            // exact finite, nonnegative conversions defined by LLVM as well.
            let count = if k.reference { 1024 } else { 65536 };
            let inputs: Vec<_> = (0..count)
                .map(|i| {
                    let x = if k.reference {
                        (i % 256) as f32
                    } else {
                        cases[i % cases.len()]
                    };
                    [x.to_bits(), 0xa5a50000 | i as u32]
                })
                .collect();
            let actual = dispatch_numeric(g, &k, &rs, addresses, &inputs);
            for (lane, &[x, y]) in inputs.iter().enumerate() {
                for (j, want) in expected(f32::from_bits(x), y).into_iter().enumerate() {
                    compare(lane, j, want, actual[16 * lane + j]);
                }
                assert_eq!(&actual[16 * lane + 12..16 * lane + 16], &[0xcdcdcdcd; 4]);
            }
            assert_eq!(&actual[16 * count..], &[0xcdcdcdcd; 4]);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn division_and_multiply_add_at_half_texture_boundaries() {
    const DXIL: &[u8] = include_bytes!("../../fixtures/half_store.dxil");
    const N: usize = 16;
    const GUARD: u32 = 0xcdcd_cdcd;

    // Pin the native arithmetic on this device. The source allows contraction.
    // Both direct division and the split sum give exactly 1. Multiplying by a
    // rounded reciprocal or fusing the sum gives the preceding float instead.
    // The two adjacent floats truncate to different halves on a texture write.
    let a = 41f32;
    let e = 1f32 / 4096.;
    // x*y is halfway between adjacent floats. The even one plus z is 1.
    let (x, y, z) = (1. + e, 1.5 - e, -0.5 - e / 2.);
    assert_eq!([a * a.recip(), x.mul_add(y, z)], [1f32.next_down(); 2]);

    let mut input = [GUARD; N * 8];
    let mut words = input;
    let mut fused_words = input;
    let mut pixels = [GUARD; N * 2];
    let mut fused_pixels = pixels;
    for (lane, pixel) in pixels[..N].iter_mut().enumerate() {
        // Move either result across the threshold and vary each sign.
        let (p, bias) = match lane % 4 {
            0 => (a, z),
            1 => (a.next_down(), z),
            2 => (a, z.next_down()),
            _ => (a.next_up(), z.next_up()),
        };
        let p = if lane & 4 == 0 { p } else { -p };
        let (x, bias) = if lane & 8 == 0 {
            (x, bias)
        } else {
            (-x, -bias)
        };
        let (q, sum) = (p / a, x * y + bias);
        let i = lane * 8;
        input[i..i + 5].copy_from_slice(&[p, a, x, y, bias].map(f32::to_bits));
        words[i..i + 5].copy_from_slice(&input[i..i + 5]);
        words[i + 5..i + 7].copy_from_slice(&[q.to_bits(), sum.to_bits()]);
        *pixel = pack(q) | (pack(sum) << 16);
        let fused = x.mul_add(y, bias);
        fused_words[i..i + 6].copy_from_slice(&words[i..i + 6]);
        fused_words[i + 6] = fused.to_bits();
        fused_pixels[lane] = pack(q) | (pack(fused) << 16);
    }
    assert_eq!(pixels[0], 0x3c00_3c00);
    assert_eq!(pixels[1], 0x3c00_3bff);
    assert_eq!(pixels[2], 0x3bff_3c00);
    assert_eq!(fused_pixels[0], 0x3bff_3c00);

    let g = Gpu::new();
    let uavs = range(Class::Uav, 0, 2, 0);
    let rs = root(vec![Param::DescriptorTable(vec![uavs])]);
    let layout = rs.layout();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(DXIL, Some(&rs), &opts);
    // Keep the original unoptimized and optimized split checks, then
    // require the distinct exact CPU result when contraction is requested.
    for passes in [
        Passes::NONE,
        Passes {
            fuse_products: false,
            reciprocal: false,
            ..Passes::default()
        },
        Passes {
            fuse_products: true,
            reciprocal: false,
            ..Passes::default()
        },
    ] {
        let t = translate_with_passes(&req, passes).unwrap();
        let fused = t
            .optimizations
            .iter()
            .filter(|o| o.pass == "fuse_products")
            .count();
        assert_eq!(fused, usize::from(passes.fuse_products));
        let k = g.native(&t);
        let (words, pixels) = if passes.fuse_products {
            (fused_words, fused_pixels)
        } else {
            (words, pixels)
        };
        let rows = g.buffer(&bytes(&input));
        let image = g.texture(
            MTLPixelFormat::RG16Float,
            N,
            2,
            MTLTextureUsage::ShaderWrite,
        );
        upload(&image, &[GUARD; N * 2]);
        let table = g.table(&[
            Slot::buffer(rows.gpuAddress(), rows.length() as u64),
            Slot::texture(rid(image.gpuResourceID()), 0., 0),
        ]);
        let mut args = layout.new_argument_buffer();
        args.set_descriptor_table(layout, 0, table.gpuAddress());
        g.dispatch(&k, &args.bytes, &[&rows, &table], &[&image], [2, 1, 1]);
        assert_eq!(read(&rows), words, "float results, inputs and padding");
        assert_eq!(
            read_texture(&image),
            pixels,
            "half results and untouched row"
        );
    }
}
#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn observed_halves_preserve_all_visible_words() {
    use crate::native_dxil::math;

    let g = Gpu::new();
    let mut source = String::from(
        "#include <metal_stdlib>\nusing namespace metal;\n#pragma clang fp contract(off)\n",
    );
    math::append_helpers(&mut source, math::HalfWiden::Carry, false, None);
    source.push_str(math::OBSERVED_HALF);
    source.push_str(
        r#"
struct HalfProbe { device const uint4* inputs; device uint4* outputs; };
kernel void probe(constant HalfProbe& root [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    uint4 q = root.inputs[i];
    float a = as_type<float>(q.y), b = as_type<float>(q.z), c = as_type<float>(q.w);
    float x = pf_unpack_half(q.x);
    float y = pf_observed_half(q.x);
    uint wrong = ((q.x & 0x7fffu) + 0x0400u) & 0x8000u;
    float z = float(as_type<half>(ushort(q.x | (wrong >> 6u))));
    root.outputs[1 + 3 * i] = uint4(as_type<uint>(x), as_type<uint>(y),
        as_type<uint>(pf_max(x * a, 0.0f)), as_type<uint>(pf_max(y * a, 0.0f)));
    root.outputs[2 + 3 * i] = uint4(
        as_type<uint>(pf_max((x * a + b) - c, 0.0f)),
        as_type<uint>(pf_max((y * a + b) - c, 0.0f)),
        as_type<uint>(pf_max(x * b, 0.0f)), as_type<uint>(pf_max(y * b, 0.0f)));
    root.outputs[3 + 3 * i] = uint4(as_type<uint>(pf_max(z * a, 0.0f)), q.x, i, 0xabcddcbau);
}
"#,
    );
    let k = g.probe(source);
    let mut bad = vec![];
    for (high, a, b, c) in [
        (0u32, 2f32, 0.25f32, 0.5f32),
        (0xa5a5, -1., -0., 0.),
        (0xffff, 0., -2., -0.25),
        (0x7fff, f32::INFINITY, 0., 1.),
    ] {
        let inputs: Vec<_> = (0..65536)
            .map(|h| [h | (high << 16), a.to_bits(), b.to_bits(), c.to_bits()])
            .collect();
        let src = g.buffer(&bytes(inputs.as_flattened()));
        let dst = g.buffer(&vec![0xae; (inputs.len() * 3 + 2) * 16]);
        let root: Vec<_> = [src.gpuAddress(), dst.gpuAddress()]
            .into_iter()
            .flat_map(u64::to_le_bytes)
            .collect();
        g.dispatch(&k, &root, &[&src, &dst], &[], [65536 / 32, 1, 1]);
        let got = read(&dst);
        assert_eq!(&got[..4], &[0xaeaeaeae; 4]);
        assert_eq!(&got[got.len() - 4..], &[0xaeaeaeae; 4]);
        for (i, words) in got[4..got.len() - 4].chunks_exact(12).enumerate() {
            let h = i as u32;
            assert_eq!(&words[9..], &[inputs[i][0], h, 0xabcddcba]);
            if words[8] != words[2] {
                bad.push((high, h));
            }
            let x = unpack(h);
            if x.is_nan() {
                let exact = ((h & 0x8000) << 16) | 0x7f80_0000 | ((h & 0x3ff) << 13);
                assert_eq!(words[0], exact, "carry input {h:#06x}");
                // Diagnostic only. The proof rejects observing the raw
                // native payload. All post-comparison words are bit-exact.
                assert!(f32::from_bits(words[1]).is_nan(), "native input {h:#06x}");
            } else {
                assert_eq!(&words[..2], &[x.to_bits(); 2], "input {h:#06x}");
            }
            for (j, v) in [x * a, (x * a + b) - c, x * b].into_iter().enumerate() {
                let expected = if v >= 0. { v.to_bits() } else { 0 };
                let start = 2 + 2 * j;
                assert_eq!(
                    &words[start..start + 2],
                    &[expected; 2],
                    "input {:#010x}, chain {j}",
                    inputs[i][0]
                );
            }
        }
    }
    // An extra one in the carry threshold corrupts precisely the two
    // infinities. The negative scale exposes the negative input too.
    assert_eq!(bad, [(0, 0x7c00), (0xa5a5, 0xfc00), (0x7fff, 0x7c00)]);
}

fn half_observation_dispatch(reference: bool) {
    use crate::native_dxil::tests::observed_halves::CODE;
    let g = Gpu::new();
    let options = CompileOptions::default();
    for addresses in [false, true] {
        let rs = numeric_root(addresses);
        let req = CompileRequest::new(CODE, Some(&rs), &options);
        let inputs: Vec<_> = (0u32..=65535)
            .map(|h| {
                // The independent converter comparison uses finite operands
                // and keeps the separately stored half strictly positive.
                let y = if reference {
                    0x3c00 | (h & 1023)
                } else {
                    h ^ 0x1234_5678
                };
                let x = if reference && h & 0x7fff >= 0x7c00 {
                    0x4000
                } else {
                    h
                };
                [x | 0x5a5a0000, y]
            })
            .collect();
        let actual = translate_with_passes(
            &req,
            Passes {
                observed_halves: true,
                half_widen: true,
                half_carry: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(actual.msl.matches(" = pf_observed_half(").count(), 1);
        let run = |kernel: Kernel| dispatch_numeric(&g, &kernel, &rs, addresses, &inputs);
        let out = run(g.native(&actual));
        let baseline = if reference {
            run(g.reference(&req))
        } else {
            run(g.native(&translate_unoptimized(&req).unwrap()))
        };
        assert_eq!(out.len(), inputs.len() * 16 + 4);
        assert_eq!(out.len(), baseline.len());
        for (n, &[x, y]) in inputs.iter().enumerate() {
            let at = n * 16;
            let a = unpack(x & 0xffff) * 2.0 - 0.25;
            let b = -unpack(y & 0xffff);
            let clamp = |v: f32| if v >= 0.0 { v.to_bits() } else { 0 };
            assert_eq!(out[at], clamp(a), "first conversion at {n}");
            assert_eq!(out[at + 2], clamp(b), "second maximum at {n}");
            assert_eq!(out[at + 3], x);
            assert_eq!(&out[at..at + 16], &baseline[at..at + 16], "lane {n}");
            assert!(out[at + 4..at + 16].iter().all(|&v| v == 0xcdcdcdcd));
        }
        assert_eq!(&out[inputs.len() * 16..], &[0xcdcdcdcd; 4]);
        assert_eq!(&baseline[inputs.len() * 16..], &[0xcdcdcdcd; 4]);
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn preserve_observed_half_dispatch() {
    half_observation_dispatch(false);
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_observed_half_dispatch() {
    half_observation_dispatch(true);
}

#[test]
#[ignore = "requires Metal 4 hardware"]
fn dispatch_quantized_differences() {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(super::super::reciprocal::QUANTIZED, Some(&rs), &opts);
    let mut input = Vec::new();
    let mut expected = Vec::new();
    let mut push = |words: [u32; 4]| {
        let i = (input.len() / 4) as u32;
        input.extend(words.map(|h| unpack(h).to_bits()));
        let [a, b, c, d] = words.map(|h| h as f32);
        let q = (a - b) / (c - d);
        let bin = (q * 14.93333 + 0.53333).max(0.0).min(15.0) as u32;
        let mut table = [11, 23, 37, 51];
        table[(i & 3) as usize] = i;
        expected.extend([bin, table[((i >> 2) & 3) as usize]]);
    };
    // A raw reciprocal maps the first ratio to 13 instead of 12.
    for (x, y) in [(8880, 10637), (1, 0), (0, 0), (0xfbff, 1), (1, 0xfbff)] {
        for row in [[x, 0, y, 0], [0, x, y, 0], [x, 0, 0, y], [0, x, 0, y]] {
            push(row);
        }
    }
    for h in 0..=u16::MAX as u32 {
        if h & 0x7c00 != 0x7c00 {
            push([h, 1024, (h * 17) & 0x7bff, 33]);
        }
    }
    for quantized_divisions in [false, true] {
        for half_narrow in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    quantized_divisions,
                    half_narrow,
                    ..Passes::NONE
                },
            )
            .unwrap();
            let got = super::waves::dispatch(
                &g,
                &g.native(&t),
                &rs,
                &input,
                expected.len(),
                [(input.len() / 4) as u32, 1, 1],
            );
            for (i, (a, b)) in got
                .chunks_exact(2)
                .zip(expected.chunks_exact(2))
                .enumerate()
            {
                assert_eq!(
                    a, b,
                    "lane {i}, corrected {quantized_divisions}, bounded packing {half_narrow}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires Metal 4 hardware"]
fn dispatch_masked_extrema() {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let code = include_bytes!("../../fixtures/extrema.dxil");
    let req = CompileRequest::new(code, Some(&rs), &opts);
    let fixed = [
        0, 0x80000000, 1, 0x807fffff, 0x00800000, 0x80800000, 0x7f800000, 0xff800000, 0x7fc00001,
        0xffc00002, 0x7fffffff, 0x3f800000, 0xbf800000, 0x40800000, 0x40400000, 0x7f7fffff,
    ];
    let mut input = vec![];
    let mut state = 12345u32;
    for lane in 0..32768 {
        for n in 0..16 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let idx = match lane / 8192 {
                0 => 8 + (lane + n) % 3, // distinct quiet payloads, including the initial seed
                1 => (state >> 30) as usize,
                2 => (lane + n) % 16,
                _ => (state >> 28) as usize,
            };
            input.push(fixed[idx]);
        }
    }
    // Fold from the actual inputs. Skipped lanes do no arithmetic here.
    // Check each denormal policy across the entire dispatch, never per lane.
    let expected = |lane: usize, flush: bool| {
        let read = |n: usize| {
            let x = f32::from_bits(input[lane * 16 + n]);
            if flush && x.is_subnormal() {
                0.0
            } else {
                x
            }
        };
        let (mut lo, mut hi) = (read(0), read(0));
        for i in 0..=lane % 8 {
            let x = read(1 + i);
            if !x.is_nan() {
                if lo.is_nan() || x < lo {
                    lo = x;
                }
                if hi.is_nan() || x > hi {
                    hi = x;
                }
            }
        }
        let (mut a, mut b) = (hi, lo);
        for i in 0..=lane % 7 {
            let y = read(9 + i);
            if lane & (8 << i) == 0 && !y.is_nan() {
                if a.is_nan() || y < a {
                    a = y;
                }
                if b.is_nan() || y > b {
                    b = y;
                }
            }
        }
        let eq = u32::from(lo == hi) | (u32::from(a == b) << 1);
        ([lo, hi, a, b].map(|x| x + 1.0), eq)
    };

    let mut control = None::<Vec<u32>>;
    for numeric_extrema in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                numeric_extrema,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(
            t.optimizations
                .iter()
                .filter(|o| o.pass == "numeric_extrema")
                .count(),
            if numeric_extrema { 4 } else { 0 }
        );
        let got = super::waves::dispatch(&g, &g.native(&t), &rs, &input, 32768 * 8, [32768, 1, 1]);
        assert_eq!(got.len(), 32768 * 8);
        let mut policy = [true, true];
        for (lane, row) in got.chunks_exact(8).enumerate() {
            for (valid, flush) in policy.iter_mut().zip([false, true]) {
                let (values, eq) = expected(lane, flush);
                *valid &= row[4] == eq
                    && values.iter().zip(row).all(|(x, &y)| {
                        x.to_bits() == y || x.is_nan() && f32::from_bits(y).is_nan()
                    });
            }
            assert!(policy.contains(&true), "lane {lane}: {row:x?}");
            if let Some(old) = &control {
                assert_eq!(row, &old[8 * lane..8 * lane + 8], "lane {lane}");
            }
            assert_eq!(&row[5..], &[0xcdcdcdcd; 3]);
        }
        control = Some(got);
    }
}
