//! The inner accumulation starts from three unequal constants or a
//! lane-dependent value. Exercise zero trips, divergent trip counts,
//! a null view, and a missing descriptor on a nonempty iteration.
use super::*;

pub(super) fn run(q: &Queue) {
    const PS: &[u8] =
        include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.prefill.dxil");
    const VARY: &[u8] = include_bytes!(
        "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.varyfirst.dxil"
    );
    for (code, dynamic) in [(PS, false), (VARY, true)] {
        let f = Draw::with(q, VS, code);
        for i in 8..=10 {
            let tile = if i == 9 { None } else { Some(f.b.as_ref()) };
            f.write(TILE + i, tile, mip(1));
        }
        // A lane taking the real loop still reports the original hole.
        for mesh in [false, true] {
            f.submit(
                q,
                f.direct(mesh, 4, [0, 0, 1, 2]),
                [7, 8],
                None,
                Some("texture SRV t7 space 1, table slot 8"),
            );
        }
        f.write(TILE + 7, Some(&f.a), mip(1));
        for mesh in [false, true] {
            for (count, bias, side) in [(0, 0, 0), (1, 0, 1), (3, 2, 3), (5, 0, 0), (7, 1, 2)] {
                let cmd = f.direct(mesh, 4, [0, bias, count, side]);
                f.submit(q, cmd, [7, 8], None, None);
                f.expect(std::array::from_fn(|x| {
                    let mut sum = [0.0, 0.0, 0.0, 0.25];
                    for j in 0..count {
                        let mut v = [if dynamic { x as f32 + 3.0 } else { -3.0 }, 5.0, 7.0];
                        for k in 0..((x as u32 + side + j) & 3) {
                            let color = [11.0, 33.0, 0.0, 33.0][((k + bias) & 3) as usize];
                            v = [v[1] + color, v[2] - k as f32, v[0] + j as f32];
                        }
                        for (acc, value) in sum.iter_mut().zip(v) {
                            *acc += value;
                        }
                    }
                    sum
                }));
            }
        }
    }
}
