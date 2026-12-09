//! Reference arithmetic starts at the stored half bits. Keep a signed
//! rational through all spatial weights, even a cube corner's thirds.
//! Casting the numerator to double first can lose which side of a tie
//! it was on. Round by comparing the exact remainder with half a unit.
use super::*;

fn rounded(sum: i128, denom: u128, minus_zero: bool) -> u32 {
    if sum == 0 {
        return if minus_zero { (-0f32).to_bits() } else { 0 };
    }
    let n = sum.unsigned_abs();
    let mut e = denom.leading_zeros() as i32 - n.leading_zeros() as i32;
    if n << (-e).max(0) < denom << e.max(0) {
        e -= 1;
    }
    let a = n << (23 - e).max(0);
    let b = denom << (e - 23).max(0);
    let q = a / b;
    let rem = (a % b) * 2;
    let mantissa = q + u128::from(rem > b || rem == b && q & 1 != 0);
    (u32::from(sum < 0) << 31) | (((e + 126) as u32) << 23) + mantissa as u32
}

pub(super) fn expect(got: [u32; 4], taps: &[([u16; 4], u32)]) {
    for (lane, actual) in got.into_iter().enumerate() {
        let (mut n, mut d) = (0i128, 0u128);
        let (mut neg_zero, mut pos_inf, mut neg_inf) = (true, false, false);
        for &(color, w) in taps {
            if w == 0 {
                continue;
            }
            let bits = color[lane];
            let sign = bits & 0x8000 != 0;
            let exp = bits >> 10 & 31;
            let frac = i128::from(bits & 1023);
            neg_zero &= bits == 0x8000;
            if exp == 31 {
                pos_inf |= !sign || frac != 0;
                neg_inf |= sign || frac != 0;
            } else {
                let mag = if exp == 0 {
                    frac
                } else {
                    (1024 + frac) << (exp - 1)
                };
                n += (if sign { -mag } else { mag }) * i128::from(w);
            }
            d += u128::from(w) << 24;
        }
        assert_ne!(d, 0);
        let want = match (pos_inf, neg_inf) {
            (true, true) => {
                assert!(f32::from_bits(actual).is_nan(), "lane {lane} {taps:?}");
                continue;
            }
            (true, false) => f32::INFINITY.to_bits(),
            (false, true) => f32::NEG_INFINITY.to_bits(),
            (false, false) => rounded(n, d, neg_zero),
        };
        assert_eq!(actual, want, "lane {lane} {taps:?}");
    }
}

// Every binary16 encoding appears as a positive-weight source. The
// adjacent component varies independently in sign, exponent and class.
fn all_encodings(q: &Queue) {
    let pair = |i: u32| {
        let a: [u16; 4] = std::array::from_fn(|c| (4 * i + c as u32) as u16);
        [a, a.map(|v| v.wrapping_mul(31991).wrapping_add(0x5337))]
    };
    let weight = |i: u32| 1 + i % 255;
    let plane = upload_bytes(
        q,
        dim::TEXTURE2D,
        [256, 128, 1],
        1,
        0,
        10,
        |_, _, x, y, _| rgba(pair(128 * y + x / 2)[(x % 2) as usize]),
    );
    let inputs: Vec<_> = (0..16384)
        .map(|i| {
            [
                ((2 * (i % 128)) as f32 + 0.5 + weight(i) as f32 / 256.) / 256.,
                ((i / 128) as f32 + 0.5) / 128.,
                0.,
                0.,
            ]
        })
        .collect();
    let p = Probe::new(EDGES, &inputs, 4 * inputs.len());
    p.image(2, Some(&plane), &[10, 4, ID, 0, 0, 1]);
    p.image(4, None, &[10, 8, ID, 0, 0, 1]);
    p.sampler(0, state());
    let got = p.read(q, &p.record(inputs.len() as u32));
    for (i, row) in got.chunks_exact(4).enumerate() {
        let [a, b] = pair(i as u32);
        let f = weight(i as u32);
        expect(row[0], &[(a, 256 - f), (b, f)]);
        assert_eq!(row[2..], [[0; 4]; 2]);
    }
}

// Exercise every pair of eight-bit bilinear fractions. The two large
// terms cancel at the horizontal midpoint. The remaining tiny signed
// contribution can then determine the entire result. Also exercise exact
// halfway ties, a full low-word carry and four negative zeros.
fn planar_cancellation(q: &Queue) {
    let colors = [
        [0x7bff, 0xfbff, 0x3c00, 0x8000],
        [0xfbff, 0x7bff, 0x3c01, 0x8000],
        [0x0001, 0x8001, 0x0001, 0x8000],
        [0x0002, 0x8002, 0x8001, 0x8000],
    ];
    let plane = upload_bytes(q, dim::TEXTURE2D, [2, 2, 1], 1, 0, 10, |_, _, x, y, _| {
        rgba(colors[(2 * y + x) as usize])
    });
    for first_y in (0..256).step_by(64) {
        let inputs: Vec<_> = (first_y..first_y + 64)
            .flat_map(|y| {
                (0..256).map(move |x| [0.25 + x as f32 / 512., 0.25 + y as f32 / 512., 0., 0.])
            })
            .collect();
        let p = Probe::new(EDGES, &inputs, 4 * inputs.len());
        p.image(2, Some(&plane), &[10, 4, ID, 0, 0, 1]);
        p.image(4, None, &[10, 8, ID, 0, 0, 1]);
        p.sampler(0, state());
        let got = p.read(q, &p.record(inputs.len() as u32));
        assert_eq!(got.len(), inputs.len() * 4);
        for (i, row) in got.chunks_exact(4).enumerate() {
            let x = (i % 256) as u32;
            let y = first_y + (i / 256) as u32;
            expect(
                row[0],
                &[
                    (colors[0], (256 - x) * (256 - y)),
                    (colors[1], x * (256 - y)),
                    (colors[2], (256 - x) * y),
                    (colors[3], x * y),
                ],
            );
            assert_eq!(row[2..], [[0; 4]; 2]);
        }
    }
}

// Cross the signed 64-bit boundary in both directions. Exercise
// exact cancellation, tie-breaking residuals and exceptional neighbors
// with zero and positive weights on the same coordinates.
fn volume(q: &Queue) {
    let points: Vec<[u32; 3]> = (0..=256)
        .flat_map(|x| {
            [
                [x, 128, 128],
                [x, 1, 255],
                [x, 256 - x, 17],
                [x, 0, 0],
                [x, 256, 256],
            ]
        })
        .collect();
    let inputs: Vec<_> = points
        .iter()
        .map(|p| {
            let [x, y, z] = p.map(|v| 0.25 + v as f32 / 512.);
            [x, y, z, 0.]
        })
        .collect();
    let p = Probe::new(EDGES, &inputs, 4 * inputs.len());
    p.image(2, None, &[10, 4, ID, 0, 0, 1]);
    p.sampler(0, state());
    let cases: [[[u16; 4]; 8]; 2] = [
        std::array::from_fn(|i| {
            [
                0x7bff - i as u16,
                0xfbff - i as u16,
                [0xfbff, 0x7bff][i % 2],
                [0x7bff, 0xfbff, 0x3c00, 1, 0x8001, 0x3401, 0x9000, 0][i],
            ]
        }),
        std::array::from_fn(|i| {
            [
                [0x8000, 0x8000, 0x0000, 0, 1, 0x8001, 0x8000, 0x8000][i],
                [0x7c00, 0xfc00, 1, 2, 3, 4, 0x7e55, 0][i],
                [1, 0x7e00, 0x7c00, 1, 0xfc00, 2, 3, 4][i],
                0x8000,
            ]
        }),
    ];
    for texels in cases {
        let volume = upload_bytes(q, dim::TEXTURE3D, [2; 3], 1, 0, 10, |_, _, x, y, z| {
            rgba(texels[(x + 2 * y + 4 * z) as usize])
        });
        p.image(4, Some(&volume), &[10, 8, ID, 0, 0, 1]);
        let got = p.read(q, &p.record(inputs.len() as u32));
        for (f, row) in points.iter().zip(got.chunks_exact(4)) {
            let taps: [_; 8] = std::array::from_fn(|i| {
                let w = f
                    .iter()
                    .enumerate()
                    .map(|(k, &n)| if i & (1 << k) == 0 { 256 - n } else { n })
                    .product();
                (texels[i], w)
            });
            expect(row[2], &taps);
            assert_eq!(row[..2], [[0; 4]; 2]);
        }
    }
}

pub(super) fn run(q: &Queue) {
    all_encodings(q);
    planar_cancellation(q);
    volume(q);
}
