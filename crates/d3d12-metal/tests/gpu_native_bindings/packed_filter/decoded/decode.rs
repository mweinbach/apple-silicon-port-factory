//! Check actual integer-coordinate Metal decodes and spatial midpoints.
//! The oracle starts from the stored integers, never a GPU color.
use super::*;

// D3D11.3 §§19.5.13.8–10. Scale the interpolated integer magnitude,
// truncate towards zero, then interpret sign and magnitude as binary16.
fn finish(value: i32, signed: bool) -> f64 {
    let q = 31 * value / if signed { 32 } else { 64 };
    let magnitude = q.abs();
    let exp = magnitude >> 10;
    let fraction = f64::from(magnitude & 1023);
    let x = match exp {
        0 => fraction * 2f64.powi(-24),
        31 => {
            // Mode 14 SF16 can produce -infinity, never NaN.
            assert_eq!(q, -0x7c00);
            f64::INFINITY
        }
        _ => (1024. + fraction) * 2f64.powi(exp - 25),
    };
    if q < 0 {
        -x
    } else {
        x
    }
}

fn rgb([r, g, b]: [f64; 3]) -> [f64; 4] {
    [r, g, b, 1.]
}

fn sweep(
    q: &Queue,
    tex: &Resource,
    fmt: u32,
    side: u32,
    block: u32,
    expected: impl Fn(u32) -> [f64; 4],
) {
    let extent = (side * block) as f32;
    // Stay within the D3D group-count limit per dimension.
    for first in (0..side * side).step_by(32768) {
        let range = first..(first + 32768).min(side * side);
        let queries: Vec<_> = range
            .clone()
            .map(|i| {
                let x = (i % side + 1) * block - 1;
                let y = (i / side) * block;
                [
                    (x + 1) as f32 / extent,
                    (y as f32 + 0.5) / extent,
                    f32::from_bits(x | y << 16),
                    0.,
                ]
            })
            .collect();
        let p = Probe::new(TAPS, &queries, 2 * queries.len());
        p.image(2, Some(tex), &[fmt, 4, ID, 0, 0, 1]);
        p.sampler(0, state());
        let got = p.read(q, &p.record(queries.len() as u32));
        for (i, row) in range.zip(got.chunks_exact(2)) {
            let a = expected(i);
            let b = expected(i + u32::from(i % side != side - 1));
            assert_eq!(row[0], bits(a), "DXGI {fmt} load {i}");
            assert_eq!(row[1], bits(blend(a, b, 0.5)), "DXGI {fmt} midpoint {i}");
        }
    }
    eprintln!("DXGI {fmt} checked {} loads and midpoints", side * side);
}

fn ranges(q: &Queue) {
    // All mode 14 first endpoints in each channel, with different
    // permutations. The same typeless bytes must decode both ways.
    let codes = |i: u32| [i as u16, (i ^ 0x8000) as u16, (i as u16).reverse_bits()];
    let bc = upload_bytes(
        q,
        dim::TEXTURE2D,
        [1024, 1024, 1],
        1,
        0,
        94,
        |_, _, x, y, _| mode14(codes(x + y * 256)),
    );
    assert!(views::srv_entry(Some(&bc), None).is_err());
    for fmt in [0, 94, 98] {
        assert!(views::srv_entry(Some(&bc), Some(&desc(&[fmt, 4, ID, 0, 0, 1]))).is_err());
    }
    for fmt in [95, 96] {
        sweep(q, &bc, fmt, 256, 4, |i| {
            rgb(codes(i).map(|n| {
                if fmt == 96 {
                    finish(i32::from(n as i16), true)
                } else {
                    finish(i32::from(n), false)
                }
            }))
        });
    }
    // All 32 exponents and all 512 mantissas per channel.
    let mantissas = |i: u32| [i & 511, !i & 511, 257 * i & 511];
    let tex = upload_bytes(
        q,
        dim::TEXTURE2D,
        [128, 128, 1],
        1,
        0,
        67,
        |_, _, x, y, _| {
            let i = x + 128 * y;
            shared(i >> 9, mantissas(i))
        },
    );
    sweep(q, &tex, 67, 128, 1, |i| {
        rgb(mantissas(i).map(|m| f64::from(m) * 2f64.powi((i >> 9) as i32 - 24)))
    });
}

// Exercise all 16 nonuniform palette entries of mode 11, including a
// sign change, and the specified zero RGB for each reserved mode. The
// endpoint expansion here is specialized to this pair of 10-bit codes.
fn palettes(q: &Queue) {
    const WEIGHTS: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let mut block = u128::from_le_bytes(mode11([0, 512, 495]))
        | (u128::from(1023u32 | 511 << 10 | 529 << 20) << 35);
    for i in 1..16 {
        // The anchor at index zero has one fewer bit.
        block |= (i as u128) << (64 + 4 * i);
    }
    let tex = upload_bytes(q, dim::TEXTURE2D, [20, 4, 1], 1, 0, 94, |_, _, x, _, _| {
        if x == 0 {
            block.to_le_bytes()
        } else {
            let mut b = [255; 16];
            b[0] = 0x13 + (x as u8 - 1) * 4;
            b
        }
    });
    let queries: Vec<_> = (0..4)
        .flat_map(|y| {
            (0..20).map(move |x| {
                [
                    (x as f32 + 0.5) / 20.,
                    (y as f32 + 0.5) / 4.,
                    f32::from_bits(x | y << 16),
                    0.,
                ]
            })
        })
        .collect();
    let p = Probe::new(TAPS, &queries, queries.len() * 2);
    p.sampler(0, state());
    for fmt in [95, 96] {
        p.image(2, Some(&tex), &[fmt, 4, ID, 0, 0, 1]);
        let signed = fmt == 96;
        let endpoints = if signed {
            [(0, -96), (-32767, 32767), (495 * 64 + 32, -(495 * 64 + 32))]
        } else {
            [
                (0, 65535),
                (512 * 64 + 32, 511 * 64 + 32),
                (495 * 64 + 32, 529 * 64 + 32),
            ]
        };
        let got = p.read(q, &p.record(queries.len() as u32));
        for (i, row) in got.chunks_exact(2).enumerate() {
            let expected = if i % 20 < 4 {
                let w = WEIGHTS[4 * (i / 20) + i % 20];
                endpoints.map(|(a, b)| finish((a * (64 - w) + b * w + 32) >> 6, signed))
            } else {
                [0.; 3]
            };
            assert_eq!(
                row,
                [bits(rgb(expected)); 2],
                "DXGI {fmt} palette texel {i}"
            );
        }
    }
}

// Mode 1, partition zero splits the block into left and right halves.
// All indices select the first endpoint of their subset. The second
// subset adds (1,1,0) modulo 1024, so G wraps to zero from the largest
// unsigned code or from signed -1. See D3D11.3 §§19.5.13.4–8.
fn partition(q: &Queue) {
    let block = (495u128 << 5) | (1023 << 15) | (1 << 65) | (1 << 41);
    let tex = upload_bytes(q, dim::TEXTURE2D, [4, 4, 1], 1, 0, 94, |_, _, _, _, _| {
        block.to_le_bytes()
    });
    let input: Vec<_> = (0..=256)
        .map(|i| {
            [
                (1.5 + i as f32 / 256.) / 4.,
                0.5,
                f32::from_bits(1 + i % 2),
                0.,
            ]
        })
        .collect();
    let p = Probe::new(TAPS, &input, 2 * input.len());
    p.sampler(0, state());
    for fmt in [95, 96] {
        let signed = fmt == 96;
        let g = if signed { -96 } else { 65535 };
        let a = rgb([finish(495 * 64 + 32, signed), finish(g, signed), 0.]);
        let b = rgb([finish(496 * 64 + 32, signed), 0., 0.]);
        p.image(2, Some(&tex), &[fmt, 4, ID, 0, 0, 1]);
        let got = p.read(q, &p.record(input.len() as u32));
        for (i, row) in got.chunks_exact(2).enumerate() {
            assert_eq!(row[0], bits([a, b][i % 2]));
            assert_eq!(row[1], bits(blend(a, b, i as f64 / 256.)));
        }
    }
}

pub(super) fn run(q: &Queue) {
    ranges(q);
    palettes(q);
    partition(q);
}
