use super::*;

const FRACTIONS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.fractions.dxil");

pub(super) fn run(q: &Queue) {
    let f = Draw::with(q, VS, FRACTIONS);
    f.sampler();
    // For a two-texel view, the four pixel centers map to 1/4, 3/4, 5/4, 7/4.
    // A null view gives a zero extent and a shifted coordinate of -1/2.
    for mesh in [false, true] {
        for (level, raw, z, w) in [
            (0.75f32, 1.375f32, 0.75, 0.375),
            (-1.25, -0.5, 0., 0.),
            (1.5, f32::MAX, 0., 0.),
            (f32::INFINITY, f32::INFINITY, 0., -3.),
            (f32::NEG_INFINITY, f32::NEG_INFINITY, 0., 0.),
            (f32::NAN, f32::NAN, 0., 0.),
        ] {
            let a = [0.25, 0.75, z, w];
            let b = [0.75, 0.25, z, w];
            let words = [0, 0, level.to_bits(), raw.to_bits()];
            for bound in [true, false] {
                let list = f.direct(mesh, 4, words);
                f.write(TILE + 32, bound.then_some(&f.a), mip(1));
                f.submit(q, list, [7, 8], None, None);
                let right = if bound { b } else { [0., 0.5, 0., w] };
                f.expect([a, right, a, right]);
            }
        }
        f.submit(
            q,
            f.direct(mesh, 4, [0, 1, 0, 0]),
            [7, 8],
            None,
            Some("texture SRV t33"),
        );
    }
}
