use super::*;

const COLORS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.colors.dxil");
const SWAPPED: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.swapped.dxil");
const ALTERED: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.altered.dxil");
const EFFECT: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.effect.dxil");

fn expected(red: f32, y: f32, first: bool, altered: bool, kill: bool) -> [f32; 4] {
    if kill && !first && red < 0.0 {
        return [-1.; 4];
    }
    // The lane coordinates are dyadic fractions. Evaluate the two quantizers
    // independently at higher precision, including exact halfway cases.
    let (mut u, mut v) = (f64::from(red) / 8.0, f64::from(y));
    if (red < 0.0) ^ (altered && !first) {
        let signed = |x: f64, n: f64| if x < 0. { -n } else { n };
        (u, v) = (signed(u, 1.0 - v.abs()), signed(v, 1.0 - u.abs()));
    }
    let a = ((u + 1.0) * 127.0).round_ties_even() as f32;
    let b = ((v + 1.0) * 255.0).round_ties_even() as f32;
    if first {
        [a, b, red, y]
    } else {
        [a, b, -17., 1.]
    }
}

pub(super) fn run(q: &Queue) {
    let red = [-4.0, 2.0];
    let tex = red.map(|x| colors_resource(q, [x; 2]));
    for (ps, altered, kill) in [
        (COLORS, false, false),
        (SWAPPED, false, false),
        (ALTERED, true, false),
        (EFFECT, false, true),
    ] {
        let draw = Draw::with(q, VS, ps);
        draw.sampler();
        for (i, t) in tex.iter().enumerate() {
            draw.write(TILE + 31 + i, Some(t), mip(1));
        }
        for mesh in [false, true] {
            for (side, y) in [(0, 0.25f32), (1, 0.25), (0, -0.0), (1, -0.75)] {
                draw.submit(
                    q,
                    draw.direct(mesh, 4, [0, 0, y.to_bits(), side]),
                    [7, 8],
                    None,
                    None,
                );
                let row = std::array::from_fn(|x| {
                    let first = (x & 1) == side as usize;
                    let mut pixel = expected(red[x & 1], y, first, altered, kill);
                    if ps == SWAPPED && !first {
                        pixel.swap(0, 1);
                    }
                    pixel
                });
                draw.expect(row);
                // Include signed zeros, which compare equal as Rust floats.
                for line in read::<128>(&draw.pixels).chunks_exact(64) {
                    for (x, pixel) in row.iter().enumerate() {
                        assert_eq!(line[x * 4..x * 4 + 4], pixel.map(f32::to_bits));
                    }
                }
            }
            draw.submit(
                q,
                draw.direct(mesh, 4, [0, 1, 0, 0]),
                [7, 8],
                None,
                Some("texture SRV t33"),
            );
        }
    }
}
