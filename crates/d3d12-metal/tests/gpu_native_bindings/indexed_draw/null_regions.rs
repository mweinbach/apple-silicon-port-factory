use super::*;

const PAIR: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.null_pair.dxil");
const LOOP: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.null_loop.dxil");
const NEXT: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.null_next.dxil");

fn exact(f: &Draw, expected: [[f32; 4]; 4]) {
    f.expect(expected);
    // Equality on floats would accept the wrong zero sign.
    for line in read::<128>(&f.pixels).chunks_exact(64) {
        for (actual, reference) in line[..16].chunks_exact(4).zip(expected) {
            assert_eq!(actual, reference.map(f32::to_bits));
        }
    }
}

pub(super) fn run(q: &Queue) {
    let jobs = [7, 8];
    let f = Draw::with(q, VS, PAIR);
    f.sampler();
    for mesh in [false, true] {
        for side in [0, 1, 2, 7] {
            for live in [false, true] {
                let list = f.direct(mesh, 4, [0, 0, u32::MAX, side]);
                f.write(TILE + 32, live.then_some(&f.b), mip(1));
                f.submit(q, list, jobs, None, None);
                let repeat = (1 + (side >> 1)) as f32;
                let a = [33. * repeat, 0.25, 0., 1.];
                let b = [if live { 77. * repeat } else { 0. }, 0.25, 1., 1.];
                exact(&f, [a, b, a, b]);
            }
        }
        f.submit(
            q,
            f.direct(mesh, 4, [0, 1, 0, 1]),
            jobs,
            None,
            Some("texture SRV t33"),
        );
    }

    // The first view contributes 11 + 22, plus another 22 in LOOP.
    // The second contributes 33, plus 33 * 33 in NEXT.
    for (code, a, b) in [(LOOP, 55., 33.), (NEXT, 33., 1122.)] {
        let f = Draw::with(q, VS, code);
        f.sampler();
        for mesh in [false, true] {
            for (first, second, sum) in [
                (true, true, a + b),
                (true, false, a),
                (false, true, b),
                (false, false, 0.),
            ] {
                let list = f.direct(mesh, 4, [0, 0, 1, 0]);
                f.write(TILE + 31, first.then_some(&f.a), mip(1));
                f.write(TILE + 32, second.then_some(&f.b), mip(1));
                f.submit(q, list, jobs, None, None);
                exact(&f, [[sum, 0., 0., 1.]; 4]);
            }
            // Both checked views in the first iteration and the first view
            // in the second are valid nulls. The last view is missing.
            f.submit(
                q,
                f.direct(mesh, 4, [0, 0, 2, 0]),
                jobs,
                None,
                Some("texture SRV t33"),
            );
        }
    }
}
