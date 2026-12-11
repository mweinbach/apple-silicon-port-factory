//! The full view has constant colors 8 and 40. A pair of loads therefore
//! yields 16 and 80. The second slot is a separate, mandatory lookup.
use super::*;

const MATCH: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.mip_match.dxil");

fn expect(f: &Draw, r: f32) {
    let pixel = [r.to_bits(), 0, 0, 1.0f32.to_bits()];
    for row in read::<128>(&f.pixels).chunks_exact(64) {
        for got in row[..16].chunks_exact(4) {
            assert_eq!(got, pixel);
        }
        assert!(row[16..].iter().all(|&x| x == GUARD));
    }
}

pub(super) fn run(q: &Queue) {
    let f = Draw::with(q, VS, MATCH);
    f.sampler();
    let t = constant_mips(q, &f);
    let full = desc(&[2, 4, 0x1688, 0, 0, 2]);
    let jobs = [7, 8];
    for mesh in [false, true] {
        for (lod, p) in [
            (f32::NEG_INFINITY, 16.),
            (-0.5, 16.),
            (-0., 16.),
            (0., 16.),
            (1. / 256., 16.25),
            (0.25, 32.),
            (0.5, 48.),
            (255. / 256., 79.75),
            (1., 80.),
            (1.5, 80.),
            (2., 80.),
            (f32::INFINITY, 80.),
            (f32::from_bits(0x7fc01234), 16.),
        ] {
            let words = [0, 0, 1, lod.to_bits()];
            for (resource, view, reference) in [
                (Some(&t), full, p),
                (Some(&t), mip(1), 80.),
                (None, full, 0.),
            ] {
                f.write(TILE + 31, resource, view);
                f.write(TILE + 32, Some(&f.b), mip(1));
                f.submit(q, f.direct(mesh, 4, words), jobs, None, None);
                expect(&f, reference + 33.);
            }
        }
        f.write(TILE + 31, None, full);
        f.write(TILE + 32, None, mip(1));
        f.submit(q, f.direct(mesh, 4, [0, 0, 1, 0]), jobs, None, None);
        expect(&f, 0.);
        // A null first view can omit the pure region, never a later fault.
        f.submit(
            q,
            f.direct(mesh, 4, [0, 0, 2, 0]),
            jobs,
            None,
            Some("texture SRV t33"),
        );
    }
}
