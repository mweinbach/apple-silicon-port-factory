use super::*;

fn token_and_fragment(q: &Queue) {
    for fmt in [95, 96, 67] {
        let [a, b] = endpoints(fmt);
        let mid = bits(blend(a, b, 0.5));
        let faces = ramp(q, fmt, dim::TEXTURE2D, [8, 8, 6], 1, |_, _, x, _, _| {
            usize::from(x >= 4)
        });
        for (dim, view) in [
            (3, &[fmt, 4, ID, 0, 0, 1][..]),
            (6, &[fmt, 9, ID, 0, 0, 1][..]),
            (8, &[fmt, 5, ID, 0, 0, 1, 0, 6][..]),
        ] {
            let p = Probe::with_producer(
                &half::routes::tokens(dim),
                &[],
                1,
                ShaderProducer::NativeDxbc,
            );
            p.image(2, Some(&faces), view);
            p.sampler(1, state());
            assert_eq!(
                p.read(q, &p.record(1)),
                [mid],
                "SM5 dimension {dim}, DXGI {fmt}"
            );
        }
        let image = ramp(q, fmt, dim::TEXTURE2D, [16, 16, 2], 3, |l, m, x, _, _| {
            usize::from(l == 1 && (m == 2 || x >= 4))
        });
        let swap = |[r, g, b, a]: [u32; 4]| [g, r, b, a].map(f32::from_bits);
        crate::view_lod::decoded_floor(q, &image, fmt, swap(mid), swap(bits(b)));
    }
}

// Both signs of the largest finite value cancel, leaving only the
// smallest subnormal. Exercise the cube seam and the signed 3D sum
// with actual compressed reads. No expanded texture participates.
fn cancellation(q: &Queue) {
    const MAX: u16 = 32767;
    const MIN: u16 = (-32767i16) as u16;
    const INF: u16 = 0x8000;
    let small = 2f64.powi(-24);
    let cube = upload_bytes(q, dim::TEXTURE2D, [8, 8, 6], 1, 0, 96, |f, _, _, _, _| {
        mode14(match f {
            0 => [MAX, 2, 0],   // +X
            2 => [MIN, 2, INF], // +Y
            4 => [2, 2, 0],     // +Z
            5 => [MIN, 4, 0],   // -Z
            _ => [INF; 3],
        })
    });
    let volume = upload_bytes(q, dim::TEXTURE3D, [8, 8, 2], 1, 0, 96, |_, _, x, y, z| {
        mode14(match (x, y, z) {
            (0, 0, 0) => [MAX, INF, MIN],
            (1, 1, 1) => [MIN, 2, MAX],
            (0, 1, 1) => [2, 0, (-2i16) as u16],
            _ => [0; 3],
        })
    });
    let input = [
        [0.96875, 0.5, 0., 0.],
        [0., 0., 0., 0.],
        [0.5, 0.5, 0.5, 0.],
    ];
    let p = Probe::new(SHAPES, &input, 15);
    p.image(0, Some(&cube), &[96, 9, ID, 0, 0, 1]);
    p.image(1, Some(&cube), &[96, 10, ID, 0, 0, 1, 0, 1]);
    p.image(2, None, &[96, 4, ID, 0, 0, 1]);
    p.image(3, None, &[96, 5, ID, 0, 0, 1, 0, 1]);
    p.image(4, Some(&volume), &[96, 8, ID, 0, 0, 1]);
    p.sampler(
        0,
        SamplerDesc {
            address: [4; 3],
            border: [-0.; 4],
            ..state()
        },
    );
    let got = p.read(q, &p.record(3));
    // D3D11.3 §7.18.12 also allows a different corner split. Check
    // this renderer's reference choice of equal thirds at the corner.
    let faces = [
        [32752., 1.5 * small, 0., 1.],
        [small / 3., small, f64::NEG_INFINITY, 1.],
        [65504., small, 0., 1.],
    ];
    for (row, expected) in got.chunks_exact(5).zip(faces) {
        assert_eq!(row[..2], [bits(expected); 2]);
    }
    assert_eq!(
        got[14],
        bits([small / 8., f64::NEG_INFINITY, -small / 8., 1.])
    );
}

pub(super) fn run(q: &Queue) {
    token_and_fragment(q);
    cancellation(q);
}
