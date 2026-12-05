//! Check both the storage words and the 32-bit values observed by DXIL.
use super::{
    mips::{self, Expected, Shape, REPORT, ROW, WORDS},
    Queue, GUARD,
};

pub(super) fn run(q: &Queue, native: bool) {
    for (shape, uint, float, unorm) in [
        (
            Shape::Plane,
            &include_bytes!("../../fixtures/packed_uint2.cs.dxil")[..],
            &include_bytes!("../../fixtures/packed_float2.cs.dxil")[..],
            &include_bytes!("../../fixtures/packed_unorm2.cs.dxil")[..],
        ),
        (
            Shape::Volume,
            &include_bytes!("../../fixtures/packed_uint3.cs.dxil")[..],
            &include_bytes!("../../fixtures/packed_float3.cs.dxil")[..],
            &include_bytes!("../../fixtures/packed_unorm3.cs.dxil")[..],
        ),
    ] {
        for format in [17, 36, 50] {
            mips::run(q, native, shape, format, uint, 5, |subview| {
                oracle(shape, format, subview)
            });
        }
        for format in [35, 49] {
            for (shader, component) in [(float, 9), (unorm, 14)] {
                mips::run(q, native, shape, format, shader, component, |subview| {
                    oracle(shape, format, subview)
                });
            }
        }
    }
}

fn oracle(shape: Shape, format: u32, subview: bool) -> Expected {
    let (bits, normalized) = match format {
        17 => (32, false),
        36 => (16, false),
        50 => (8, false),
        35 => (16, true),
        49 => (8, true),
        _ => unreachable!(),
    };
    let max = u32::MAX >> (32 - bits);
    let put = |data: &mut [u32], row: usize, x: usize, pair: [u32; 2]| {
        for (c, value) in pair.into_iter().enumerate() {
            assert!(value <= max);
            let bit = bits * (2 * x + c);
            let word = &mut data[row * ROW + bit / 32];
            let shift = bit % 32;
            *word = (*word & !(max << shift)) | (value << shift);
        }
    };
    let decode = |code: u32| {
        if normalized {
            (code as f32 / max as f32).to_bits()
        } else {
            code
        }
    };
    let one = if normalized { 1f32.to_bits() } else { 1 };
    let (dst, rw) = mips::output_rows(subview);
    let mut input = [0x12345678; WORDS];
    let mut report = [GUARD; REPORT];
    let bias = if normalized { max } else { max ^ 0x46 };
    put(&mut input, mips::GUIDE, 0, [bias, 0]);
    let mut expected = input;
    let count = if shape == Shape::Volume { 24 } else { 8 };
    for i in 0..count {
        let (x, y, z) = (i % 4, i / 4 % 2, i / 8);
        let n = i as u32;
        let src = [max - n, max / 2 + 1 + 3 * n];
        let prior = [if x == 0 { 0 } else { max - n }, max - 5 - 2 * n];
        put(&mut input, 4 * z + y, x, src);
        put(&mut expected, 4 * z + y, x, src);
        put(&mut input, rw + 2 * z + y, x, prior);
        let (shifted, updated) = if normalized {
            // Adding one clamps. A quarter scales to an integer plus 0.75
            // at both widths, away from an ambiguous rounding boundary.
            let red = if i % 2 == 0 { max / 4 + 1 } else { 0 };
            ([src[1], max], [red, prior[1]])
        } else {
            // Unsigned arithmetic wraps at 32 bits. Narrower stores clamp.
            let red = if i % 2 == 0 {
                src[0].wrapping_add(1)
            } else {
                0x80010001
            };
            ([src[1], prior[0] ^ bias], [red.min(max), prior[1] ^ src[1]])
        };
        match shape {
            Shape::Plane if y == 0 => put(&mut expected, dst + 1, x, shifted),
            Shape::Volume if z < 2 => put(&mut expected, dst + 2 * (z + 1) + y, x, shifted),
            _ => {} // Out-of-range store.
        }
        put(&mut expected, rw + 2 * z + y, x, updated);
        let lane = &mut report[12 * i..12 * (i + 1)];
        lane[..4].copy_from_slice(&[decode(src[0]), decode(src[1]), 0, one]);
        lane[4..8].copy_from_slice(&[decode(updated[0]), decode(updated[1]), 0, one]);
        lane[8..].copy_from_slice(&[0, 0, 0, one]);
    }
    (input, expected, report)
}
