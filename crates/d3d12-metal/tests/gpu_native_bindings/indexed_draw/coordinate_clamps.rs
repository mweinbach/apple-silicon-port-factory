//! Check truncation, the last valid texel and the distinct height bound.
use super::*;

const PS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.clamps.dxil");

fn reference(input: f32, side: u32, width: u32, height: u32) -> [f32; 4] {
    // Independently evaluate the integer clamps at the guest precision.
    let u = if input.is_nan() {
        0.0
    } else {
        input.clamp(0.0, 1.0)
    };
    let scaled = u * width as f32;
    let x = scaled as i32;
    let clamp = |x: i32| x.clamp(0, width as i32);
    let last = width.saturating_sub(1);
    [
        (clamp(x) + 8 * x.min(height as i32)) as f32,
        (clamp(x - 1) + 8 * clamp(x + 1)) as f32,
        (((scaled - 0.5) as u32).min(last) + 8 * (x as u32).min(last)) as f32,
        side.min(width) as f32,
    ]
}

pub(super) fn run(q: &Queue) {
    let f = Draw::with(q, VS, PS);
    f.sampler();
    let mut cases = vec![
        f32::NEG_INFINITY,
        -0.25,
        -0.,
        0.,
        1.5,
        f32::INFINITY,
        f32::NAN,
    ];
    for step in 1..=8 {
        let bits = (step as f32 / 8.).to_bits();
        cases.extend([bits - 1, bits, bits + 1].map(f32::from_bits));
    }
    for mesh in [false, true] {
        for (i, &input) in cases.iter().enumerate() {
            let side = [0, 1, 3, 4, 5, u32::MAX][i % 6];
            let list = f.direct(mesh, 4, [0, 0, input.to_bits(), side]);
            // Each row mixes different extents or a null view. Rebind
            // after recording to keep the proof independent of the heap.
            let bound = i % 2 == 0;
            f.write(TILE + 31, Some(&f.a), mip(0));
            f.write(TILE + 32, bound.then_some(&f.b), mip(1));
            f.submit(q, list, [7, 8], None, None);
            let wide = reference(input, side, 4, 2);
            let small = if bound {
                reference(input, side, 2, 1)
            } else {
                [0.; 4]
            };
            f.expect([wide, small, wide, small]);
        }
    }
}
