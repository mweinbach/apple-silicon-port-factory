use super::super::identities::{PRECISE, SAT};
use super::*;

fn joined_arithmetic(reference: bool) {
    use super::super::identities::JOINED;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(JOINED, Some(&rs), &opts);
    // Signed powers of two keep both selected divisions exact. Check
    // every branch direction and the bytes of the conditional store.
    let values: [f32; 12] = [-8., -2., -1., -0.5, -0., 0., 0.125, 0.5, 1., 2., 4., 8.];
    let mut data = Vec::new();
    let mut expected = Vec::new();
    for x in values {
        for y in values {
            for z in values {
                for w in values {
                    data.extend([x, y, z, w].map(f32::to_bits));
                    let a = if x > y { z - y } else { z * x / y.max(0.5) - x };
                    let b = if y < w { z * w / x.max(0.5) - y } else { y - w };
                    let c = if z < x { y - z } else { w * z + x };
                    let d = if w > 0. { z - w } else { x * w - z };
                    expected.extend([a, b, c + d].map(f32::to_bits));
                    expected.push(if w > 0. { d.to_bits() } else { 0xcdcd_cdcd });
                }
            }
        }
    }
    let verify = |k: &Kernel| {
        let actual = super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [(data.len() / 4).try_into().unwrap(), 1, 1],
        );
        assert_eq!(actual.len(), expected.len());
        for (i, (&got, &want)) in actual.iter().zip(&expected).enumerate() {
            let offset = i / 4 * 4;
            assert_eq!(
                got,
                want,
                "word {} inputs {:08x?}",
                i % 4,
                &data[offset..offset + 4]
            );
        }
    };
    if reference {
        verify(&g.reference(&req));
    } else {
        for joined_arithmetic in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    joined_arithmetic,
                    ..Passes::default()
                },
            )
            .unwrap();
            verify(&g.native(&t));
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn common_floating_point_operation() {
    joined_arithmetic(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_common_floating_point_operation() {
    joined_arithmetic(true)
}

fn roots(reference: bool) {
    use super::super::identities::ROOTS;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ROOTS, Some(&rs), &opts);
    // Even exponents give exact roots. Compute their bit patterns without
    // calling a second floating-point sqrt. Comparisons flush subnormals.
    let mut cases = Vec::new();
    for e in (1u32..=253).step_by(2) {
        let x = e << 23;
        cases.push((x, Some(((e + 127) / 2) << 23)));
        cases.push((x | 0x8000_0000, None));
    }
    for bits in [0, 1, 0x007f_ffff, 0x7f80_0001, 0x7fc1_2345, 0x7fff_ffff] {
        cases.extend([(bits, None), (bits | 0x8000_0000, None)]);
    }
    cases.extend([(0x7f80_0000, Some(0x7f80_0000)), (0xff80_0000, None)]);
    for r in 1u32..=256 {
        cases.push((((r * r) as f32).to_bits(), Some((r as f32).to_bits())));
    }
    let mut data = Vec::new();
    let mut expected = Vec::new();
    for n in 0..cases.len() {
        // The third bypass is -0. The fourth must leave memory untouched.
        for (j, fallback) in [0, 0, 0x8000_0000, 0xcdcd_cdcd].into_iter().enumerate() {
            let (input, result) = cases[(n + 37 * j) % cases.len()];
            data.push(input);
            expected.push(result.unwrap_or(fallback));
        }
    }
    let verify = |k: &Kernel| {
        let actual = super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [cases.len().try_into().unwrap(), 1, 1],
        );
        assert_eq!(actual.len(), expected.len());
        for (i, (&got, &want)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(got, want, "component {} input {:08x}", i % 4, data[i]);
        }
    };
    if reference {
        verify(&g.reference(&req));
    } else {
        for guarded_roots in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    guarded_roots,
                    ..Passes::default()
                },
            )
            .unwrap();
            verify(&g.native(&t));
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn guarded_square_roots() {
    roots(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_guarded_square_roots() {
    roots(true)
}

// Compare encodings directly so host floating-point modes cannot change
// the answer. A NaN has no ordered key. Both signs of zero and inputs
// flushed to zero by the D3D comparison have one key.
fn ordered_key(bits: u32) -> Option<u32> {
    match bits & 0x7fff_ffff {
        0..=0x007f_ffff => Some(0x8000_0000),
        0x7f80_0001.. => None,
        _ if bits >> 31 != 0 => Some(!bits),
        _ => Some(bits | 0x8000_0000),
    }
}

fn comparison_words() -> Vec<u32> {
    let mut words = Vec::new();
    for sign in [0, 0x8000_0000] {
        for magnitude in [
            0,
            1,
            0x0040_0000,
            0x007f_ffff,
            0x0080_0000,
            0x0080_0001,
            0x3eff_ffff,
            0x3f00_0000,
            0x3f7f_ffff,
            0x3f80_0000,
            0x3f80_0001,
            0x7f7f_ffff,
            0x7f80_0000,
            0x7f80_0001,
            0x7fbf_ffff,
            0x7fc0_0000,
            0x7fc1_2345,
            0x7fff_ffff,
        ] {
            words.push(magnitude | sign);
        }
    }
    words
}

fn check_words(g: &Gpu, rs: &RootSignature, k: &Kernel, data: &[u32], expected: &[u32]) {
    let actual = super::waves::dispatch(
        g,
        k,
        rs,
        data,
        data.len(),
        [(data.len() / 4).try_into().unwrap(), 1, 1],
    );
    assert_eq!(actual.len(), expected.len());
    for ((input, row), want) in data
        .chunks_exact(4)
        .zip(actual.chunks_exact(4))
        .zip(expected.chunks_exact(4))
    {
        assert_eq!(row, want, "x={:08x}, y={:08x}", input[0], input[1]);
    }
}

fn compare_pairs(reference: bool) {
    use super::super::identities::COMPARE;
    use std::cmp::Ordering::*;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(COMPARE, Some(&rs), &opts);
    let words = comparison_words();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    for &x in &words {
        for &y in &words {
            data.extend([x, y, 0, 0]);
            let order = ordered_key(x).zip(ordered_key(y)).map(|(a, b)| a.cmp(&b));
            expected.extend(match order {
                None => [1, 1, 1, 1],
                Some(Less) => [0, 0, 1, 1],
                Some(Equal) => [0, 1, 0, 1],
                Some(Greater) => [1, 1, 0, 0],
            });
        }
    }
    let verify = |k: &Kernel| check_words(&g, &rs, k, &data, &expected);
    if reference {
        verify(&g.reference(&req));
    } else {
        for complement_comparisons in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    complement_comparisons,
                    ..Passes::default()
                },
            )
            .unwrap();
            verify(&g.native(&t));
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn unordered_inequalities() {
    compare_pairs(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_unordered_inequalities() {
    compare_pairs(true)
}
fn direct_edges(reference: bool) {
    use super::super::identities::DIRECT;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(DIRECT, Some(&rs), &opts);
    let mut data = Vec::new();
    let mut expected = Vec::new();
    for case in 0..256u32 {
        for n in 0..32u32 {
            let mut a = case.wrapping_mul(0x9e37_79b9);
            let mut b = !case.rotate_left(n);
            let tag = b ^ 0xfedc_ba98;
            data.extend([a, b, 0xc000_0000 | n, tag]);
            for i in 0..n {
                (a, b) = (b, a.wrapping_add(b).wrapping_add(i));
            }
            expected.extend([a, b, if n == 0 { 0xcdcd_cdcd } else { b ^ tag }, n]);
        }
    }
    let verify = |k: &Kernel| check_words(&g, &rs, k, &data, &expected);
    if reference {
        verify(&g.reference(&req));
    } else {
        for direct_phi_edges in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    direct_phi_edges,
                    ..Passes::default()
                },
            )
            .unwrap();
            verify(&g.native(&t));
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn conditional_loop_copies() {
    direct_edges(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_conditional_loop_copies() {
    direct_edges(true)
}

fn adjacent(reference: bool) {
    use super::super::identities::ADJACENT;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(ADJACENT, Some(&rs), &opts);
    let words = comparison_words();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    let zero = ordered_key(0).unwrap();
    let one = ordered_key(1.0f32.to_bits()).unwrap();
    for &x in &words {
        for &y in &words {
            let token = u32::try_from(data.len()).unwrap() | 0x1400_0000;
            data.extend([x, y, token, !token]);
            let x = ordered_key(x);
            let y = ordered_key(y);
            let positive = |v: Option<u32>| v.is_some_and(|k| k > zero);
            let below = |v: Option<u32>| v.is_some_and(|k| k < one);
            let outside = |v: Option<u32>| v.is_some_and(|k| k < zero || k >= one);
            let unwritten = 0xcdcd_cdcd;
            expected.extend([
                if outside(x) || outside(y) {
                    unwritten
                } else {
                    token
                },
                if !positive(x) {
                    1
                } else if !positive(y) {
                    2
                } else {
                    !token
                },
                if below(x) { 3 } else { unwritten },
                if below(x) && below(y) { 4 } else { unwritten },
            ]);
        }
    }
    let verify = |k: &Kernel| check_words(&g, &rs, k, &data, &expected);
    if reference {
        verify(&g.reference(&req));
    } else {
        for adjacent_tests in [false, true] {
            let t = translate_with_passes(
                &req,
                Passes {
                    adjacent_tests,
                    ..Passes::default()
                },
            )
            .unwrap();
            verify(&g.native(&t));
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn consecutive_scalar_conditions() {
    adjacent(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_consecutive_scalar_conditions() {
    adjacent(true)
}

fn run(reference: bool) {
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    // Repeat the corpus in each component. Include both NaN classes and
    // signs, both zeros, and the words next to the saturation bounds.
    let mut data = Vec::new();
    for sign in [0u32, 0x8000_0000] {
        for word in [
            0,
            0x0080_0000,
            0x3e00_0000,
            0x3f7f_ffff,
            0x3f80_0000,
            0x3f80_0001,
            0x7f7f_ffff,
            0x7f80_0000,
            0x7fc0_0123,
            0x7fa0_0123,
        ] {
            data.extend([sign | word; 4]);
        }
    }
    let expected: Vec<_> = data
        .iter()
        .map(|&bits| {
            if bits > 0x7f80_0000 {
                0
            } else {
                bits.min(0x3f80_0000)
            }
        })
        .collect();
    let dispatch = |k: &Kernel| {
        super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [(data.len() / 4).try_into().unwrap(), 1, 1],
        )
    };
    for code in [SAT, PRECISE] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for (scalar_identities, native_saturate, ordered_saturate, numeric_saturate) in [
            (false, false, false, false),
            (true, false, false, false),
            (false, true, false, false),
            (true, true, false, false),
            (false, false, true, false),
            (true, false, true, false),
            (false, false, true, true),
            (true, false, true, true),
        ] {
            let t = translate_with_passes(
                &req,
                Passes {
                    scalar_identities,
                    native_saturate,
                    ordered_saturate,
                    numeric_saturate,
                    ..Passes::default()
                },
            )
            .unwrap();
            assert_eq!(dispatch(&g.native(&t)), expected);
        }
        if reference {
            assert_eq!(dispatch(&g.reference(&req)), expected);
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn saturate_special_words() {
    run(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_saturate_special_words() {
    run(true)
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn reversed_min_max_preserves_the_nan_result() {
    use super::super::identities::CLAMPS;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let mut data = Vec::new();
    let mut expected = Vec::new();
    const ONE: u32 = 0x3f80_0000;
    for sign in [0, 0x8000_0000] {
        for word in [
            0,
            0x0080_0000,
            0x3f7f_ffff,
            ONE,
            0x3f80_0001,
            0x7f7f_ffff,
            0x7f80_0000,
            0x7f80_0001,
            0x7fbf_ffff,
            0x7fc0_0000,
            0x7fff_ffff,
        ] {
            let x = sign | word;
            data.extend([x, 0xcccc_cccc, 0xdddd_dddd, 0xeeee_eeee]);
            // Use integer encodings so the CPU never converts or quiets
            // signaling NaNs. The two nested clamps differ on every NaN.
            let (upper, lower, high, low) = if word > 0x7f80_0000 {
                (ONE, 0, ONE, 0)
            } else if sign != 0 {
                (x, 0, 0, 0)
            } else {
                (word.min(ONE), word, word.min(ONE), word.min(ONE))
            };
            expected.extend([high, low, upper, lower]);
        }
    }
    for (ordered_saturate, native_saturate) in [(false, false), (true, false), (false, true)] {
        let t = translate_with_passes(
            &CompileRequest::new(CLAMPS, Some(&rs), &opts),
            Passes {
                ordered_saturate,
                native_saturate,
                scalar_identities: true,
                ..Passes::default()
            },
        )
        .unwrap();
        assert_eq!(
            super::waves::dispatch(
                &g,
                &g.native(&t),
                &rs,
                &data,
                data.len(),
                [(data.len() / 4).try_into().unwrap(), 1, 1]
            ),
            expected
        );
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn bounded_saturates_and_ramps() {
    use super::super::identities::{BOUNDED, BOUNDED_PRECISE};
    // A positive word strictly between 1/2 and 1 has a 23-bit numerator
    // above 1/2. Reflect that integer within the interval before converting.
    fn ramp(x: u32) -> u32 {
        match x {
            0..=0x3f00_0000 | 0x7f80_0001.. => 0x3f80_0000,
            0x3f80_0000..=0x7f80_0000 => 0,
            _ => {
                let n = 0x3f80_0000 - x;
                let bit = 31 - n.leading_zeros();
                ((104 + bit) << 23) | ((n << (23 - bit)) & 0x007f_ffff)
            }
        }
    }
    fn clamp(x: u32) -> u32 {
        if x > 0x7f80_0000 {
            0
        } else {
            x.min(0x3f80_0000)
        }
    }
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let mut data = vec![];
    let mut expected = vec![];
    let words = [
        0,
        0x8000_0000,
        0x0080_0000,
        0x8080_0000,
        0x3eff_ffff,
        0x3f00_0000,
        0x3f00_0001,
        0x3f30_4321,
        0x3f7f_ffff,
        0x3f80_0000,
        0x3f80_0001,
        0x7f7f_ffff,
        0x7f80_0000,
        0xff80_0000,
        0x7fa0_0001,
        0xffc0_0123,
    ];
    for x in words {
        for y in words {
            for z in words {
                data.extend([x, y, z, 0]);
                let first = match x {
                    0 | 0x7f80_0001.. => 0,
                    0x3f00_0000.. => 0x3f80_0000,
                    _ => x + 0x0080_0000,
                };
                expected.extend([first, ramp(x)]);
                let reject = |w: &u32| (0x3f80_0000..=0x7f80_0000).contains(w);
                expected.extend(if reject(&y) || reject(&z) {
                    [0xcdcd_cdcd; 2]
                } else {
                    [clamp(y), clamp(z)]
                });
            }
        }
    }
    for (profile, code) in [("fast", BOUNDED), ("precise", BOUNDED_PRECISE)] {
        let req = CompileRequest::new(code, Some(&rs), &opts);
        for (bounded_saturates, falling_ramps, native_saturate, numeric_saturate) in [
            (false, false, false, false),
            (true, false, false, false),
            (false, true, false, false),
            (true, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
            (true, false, false, true),
            (false, true, false, true),
            (true, true, false, true),
        ] {
            let tr = translate_with_passes(
                &req,
                Passes {
                    ordered_saturate: true,
                    native_saturate,
                    numeric_saturate,
                    bounded_saturates,
                    falling_ramps,
                    ..Passes::default()
                },
            )
            .unwrap();
            let actual = super::waves::dispatch(
                &g,
                &g.native(&tr),
                &rs,
                &data,
                data.len(),
                [(data.len() / 4).try_into().unwrap(), 1, 1],
            );
            assert_eq!(actual.len(), expected.len());
            for (word, (got, want)) in actual.iter().zip(&expected).enumerate() {
                assert_eq!(
                    got, want,
                    "word {word} {profile} edge={bounded_saturates} ramp={falling_ramps} intrinsic={native_saturate} numeric={numeric_saturate}"
                );
            }
        }
    }
}

fn check_normal_bounds(reference: bool) {
    use super::super::identities::NORMAL_BOUNDS;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(NORMAL_BOUNDS, Some(&rs), &opts);
    let mut data = Vec::new();
    let mut expected = Vec::new();
    // Work directly in binary32 encodings. Do not let host arithmetic
    // quiet a signaling NaN, canonicalize a zero or flush a tiny input.
    const SIGN: u32 = 1 << 31;
    const TINY: u32 = 0x0080_0000;
    const FLOOR: u32 = 0x38d1_b717;
    const CEILING: u32 = 0x3e80_0000;
    for sign in [0, SIGN] {
        let powers = (0..=255u32).flat_map(|exp| {
            [0, 1, 0x003f_ffff, 0x0040_0000, 0x007f_ffff].map(|frac| (exp << 23) | frac)
        });
        for mag in powers.chain([
            FLOOR - 1,
            FLOOR,
            FLOOR + 1,
            CEILING - 1,
            CEILING,
            CEILING + 1,
        ]) {
            data.extend([mag | sign, 0xcccc_cccc, 0xdddd_dddd, 0xeeee_eeee]);
            let numeric = mag <= 0x7f80_0000;
            let positive = if numeric && sign == 0 { mag } else { 0 };
            let negative = if numeric && sign != 0 { mag } else { 0 };
            expected.extend([
                positive.max(FLOOR),
                positive.max(TINY),
                SIGN | negative.max(CEILING),
                SIGN | negative.max(TINY),
            ]);
        }
    }
    let verify = |k: &Kernel| {
        let got = super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [(data.len() / 4).try_into().unwrap(), 1, 1],
        );
        for (i, (&a, &b)) in got.iter().zip(&expected).enumerate() {
            assert_eq!(a, b, "input {:08x}, lane {}", data[i & !3], i % 4);
        }
    };
    for normal_bounds in [false, true] {
        let t = translate_with_passes(
            &req,
            Passes {
                normal_bounds,
                ..Passes::default()
            },
        )
        .unwrap();
        verify(&g.native(&t));
    }
    if reference {
        verify(&g.reference(&req));
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn normal_bounds_special_values() {
    check_normal_bounds(false);
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn compare_normal_bounds_special_values() {
    check_normal_bounds(true);
}

fn observed_extrema(reference: bool) {
    use super::super::identities::OBSERVED_EXTREMA;
    let g = Gpu::new();
    let rs = super::super::waves::two_buffers(RootDescriptorKind::Srv);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(OBSERVED_EXTREMA, Some(&rs), &opts);
    let mut data = vec![];
    let mut expected = vec![];
    let mut raw = vec![];
    let values = [
        0.0f32,
        -0.0,
        1.0,
        -1.0,
        0.5,
        -0.5,
        2.0,
        -2.0,
        4.0,
        16.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::from_bits(0x7fc1_2345),
        f32::from_bits(0xff80_0123),
        f32::from_bits(1),
        f32::from_bits(0x807f_ffff),
    ];
    let flush = |x: f32| {
        if x.is_subnormal() {
            0.0f32.copysign(x)
        } else {
            x
        }
    };
    for &x in &values {
        for &y in &values {
            let a = flush(x) + flush(y);
            // The CPU oracle needs no approximate square root. Retain
            // exact positive squares, nonpositive and exceptional values.
            let r = if a <= 0.0 || a.is_nan() {
                0.0f32
            } else if a == 1.0 {
                1.0
            } else if a == 4.0 {
                2.0
            } else if a == 16.0 {
                4.0
            } else if a.is_infinite() {
                a
            } else {
                continue;
            };
            for &z in &values {
                for &w in &values {
                    let b = flush(z) - flush(w);
                    let c = a.max(b);
                    let d = (flush(x) - flush(z)).min(c);
                    let e = d.min(flush(y) + flush(w));
                    let f = (e * 0.5).max(0.0).min(1.0);
                    expected.push([
                        f.to_bits(),
                        (if e <= 0.0 { 1.0f32 } else { 2.0f32 }).to_bits(),
                        r.to_bits(),
                    ]);
                    raw.push(if b.is_nan() || a < b { a } else { b });
                    data.extend([x, y, z, w].map(f32::to_bits));
                }
            }
        }
    }
    let run = |k: &Kernel| {
        let got = super::waves::dispatch(
            &g,
            k,
            &rs,
            &data,
            data.len(),
            [expected.len().try_into().unwrap(), 1, 1],
        );
        assert_eq!(got.len(), data.len());
        let mut different_zero = 0usize;
        let mut different_nan = 0usize;
        for (lane, (out, oracle)) in got.chunks_exact(4).zip(&expected).enumerate() {
            assert_eq!(
                &out[..3],
                oracle,
                "lane {lane} input {:08x?}",
                &data[4 * lane..4 * lane + 4]
            );
            if out[3] != raw[lane].to_bits() {
                let found = f32::from_bits(out[3]);
                if raw[lane].is_nan() && found.is_nan() {
                    different_nan += 1;
                } else if raw[lane] == 0.0 && found == 0.0 {
                    different_zero += 1;
                } else {
                    panic!(
                        "unexpected raw minimum at lane {lane}: {:08x} instead of {:08x}",
                        out[3],
                        raw[lane].to_bits()
                    );
                }
            }
        }
        eprintln!(
            "extrema {} lanes, raw differences from CPU: {different_zero} zero signs, {different_nan} NaN encodings",
            expected.len()
        );
        got
    };

    // Compare all four words, including every sign and payload. Keep
    // the reference comparison separate from converter-free execution.
    let mut baseline = reference.then(|| run(&g.reference(&req)));
    for (observed_extrema, positive_roots) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let t = translate_with_passes(
            &req,
            Passes {
                guarded_roots: true,
                ordered_saturate: true,
                numeric_saturate: true,
                observed_extrema,
                positive_roots,
                ..Passes::NONE
            },
        )
        .unwrap();
        let got = run(&g.native(&t));
        if let Some(before) = &baseline {
            for (i, (&x, &y)) in got.iter().zip(before).enumerate() {
                assert_eq!(
                    x, y,
                    "word {i} with observed_extrema={observed_extrema}, positive_roots={positive_roots}"
                );
            }
        } else {
            baseline = Some(got);
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4 and the Metal compiler"]
fn observed_extrema_readback() {
    observed_extrema(false)
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn reference_observed_extrema_readback() {
    observed_extrema(true)
}
