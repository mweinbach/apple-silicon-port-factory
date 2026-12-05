use super::*;

const A: u16 = 0xb800;
const B: u16 = 0xb801;
const LO: f32 = -0.5;
const HI: f32 = -0.50048828125;
const MID: f32 = (LO + HI) * 0.5;

// Accumulate into f32 on lines, rounded array slices, volume, and
// between levels. A poison layer and unused neighbors catch extra reads.
fn shapes(q: &Queue) {
    let line = upload_bytes(q, dim::TEXTURE1D, [2, 1, 1], 2, 0, 54, |_, m, x, _, _| {
        [A, B][(m + x) as usize].to_le_bytes()
    });
    let layers = upload_bytes(q, dim::TEXTURE1D, [2, 1, 4], 1, 0, 54, |l, _, x, _, _| {
        match l {
            1 => [A, B][x as usize],
            3 => B,
            _ => 0x7e00,
        }
        .to_le_bytes()
    });
    let plane = upload_bytes(q, dim::TEXTURE2D, [2, 2, 1], 1, 0, 54, |_, _, x, y, _| {
        [A, B, 0x7e00][(x + y) as usize].to_le_bytes()
    });
    let array = upload_bytes(q, dim::TEXTURE2D, [2, 2, 4], 1, 0, 54, |l, _, _, y, _| {
        if l == 3 { [A, B][y as usize] } else { 0x7e00 }.to_le_bytes()
    });
    let volume = upload_bytes(q, dim::TEXTURE3D, [2; 3], 1, 0, 54, |_, _, x, y, z| {
        if x + y == 0 {
            [A, B][z as usize]
        } else {
            0x7e00
        }
        .to_le_bytes()
    });
    let p = Probe::new(
        include_bytes!("../../../fixtures/packed_filter.sweep.dxil"),
        &[],
        257 * 8,
    );
    p.image(0, Some(&line), &[54, 2, ID, 0, 0, 2]);
    p.image(1, Some(&layers), &[54, 3, ID, 0, 0, 1, 1, 3]);
    p.image(2, Some(&plane), &[54, 4, ID, 0, 0, 1]);
    p.image(3, Some(&array), &[54, 5, ID, 0, 0, 1, 1, 3]);
    p.image(4, Some(&volume), &[54, 8, ID, 0, 0, 1]);
    p.sampler(0, state());
    for (i, row) in p.read(q, &p.record(257)).chunks_exact(8).enumerate() {
        let x = LO + (HI - LO) * (i as f32 / 256.);
        assert_eq!(row[..7], [[x, 0., 0., 1.].map(f32::to_bits); 7], "step {i}");
        assert_eq!(row[7], [HI, 0., 0., 1.].map(f32::to_bits));
    }
}

fn borders(q: &Queue) {
    let tex = upload_bytes(q, dim::TEXTURE2D, [2, 1, 1], 1, 0, 10, |_, _, x, _, _| {
        rgba([[A, B][x as usize], 0x8000, 0x3800, 0x3400])
    });
    let inputs = [[-1., 0.5, 0., 0.], [0., 0.5, 0., 0.], [0.5, 0.5, 0., 0.]];
    let p = Probe::new(EDGES, &inputs, 12);
    // D3D A,G,one,R. The border must be mapped exactly once too.
    let mapping = 0x1000 | 3 | 1 << 3 | 5 << 6;
    p.image(2, Some(&tex), &[10, 4, mapping, 0, 0, 1]);
    p.image(4, None, &[10, 8, ID, 0, 0, 1]);
    for border in [[0.; 4], [-0., -0., 0., -0.], [-0., -0., 0., 1.], [1.; 4]] {
        p.sampler(
            0,
            SamplerDesc {
                address: [4; 3],
                border,
                ..state()
            },
        );
        let got = p.read(q, &p.record(3));
        let out = [border[3], border[1], 1., border[0]];
        let inside = [0.25, -0., 1., LO];
        let seam = std::array::from_fn(|i| (out[i] + inside[i]) * 0.5);
        assert_eq!(got[0], out.map(f32::to_bits));
        assert_eq!(got[4], seam.map(f32::to_bits));
        assert_eq!(got[8], [0.25, -0., 1., MID].map(f32::to_bits));
        for row in got.chunks_exact(4) {
            assert_eq!(row[1], out.map(f32::to_bits));
        }
    }
    // R16 defaults are resolved before the same mapping. An opaque
    // alpha is present even at the transparent border of an R-only view.
    let red = upload_bytes(q, dim::TEXTURE2D, [2, 1, 1], 1, 0, 54, |_, _, x, _, _| {
        [A, B][x as usize].to_le_bytes()
    });
    p.image(2, Some(&red), &[54, 4, mapping, 0, 0, 1]);
    p.sampler(
        0,
        SamplerDesc {
            address: [4; 3],
            border: [-0.; 4],
            ..state()
        },
    );
    let got = p.read(q, &p.record(3));
    assert_eq!(got[0], [1., 0., 1., -0.].map(f32::to_bits));
    assert_eq!(got[8], [1., 0., 1., MID].map(f32::to_bits));

    // At -1, the two taps address -3,-2. The immediate offset
    // moves these to -11,-10 and shifts Y by seven on a unit extent.
    for (mode, want) in [(1, MID), (2, HI), (3, LO), (5, HI)] {
        p.sampler(
            0,
            SamplerDesc {
                address: [mode; 3],
                ..state()
            },
        );
        let got = p.read(q, &p.record(3));
        assert_eq!(got[0][3], want.to_bits(), "mode {mode}");
        assert_eq!(got[1][3], want.to_bits(), "offset mode {mode}");
    }
}

fn lod(q: &Queue) {
    let tex = upload_bytes(q, dim::TEXTURE2D, [4, 4, 1], 3, 0, 54, |_, m, x, _, _| {
        match m {
            0 if x < 3 => A,
            0 | 1 => B,
            _ => 0x7e00,
        }
        .to_le_bytes()
    });
    let max_lod = 0.9f32;
    let data = [0., 0.5, max_lod, max_lod.next_up(), 4.].map(|lo| [0.5, 0.5, lo, 0.]);
    let p = Probe::new(GRAD, &data, 2 * data.len());
    p.image(2, Some(&tex), &[54, 4, ID, 0, 0, 3]);
    p.sampler(
        0,
        SamplerDesc {
            filter: 0x55,
            max_anisotropy: 4,
            mip_lod_bias: 0.25,
            max_lod,
            ..state()
        },
    );
    let line = LO + (HI - LO) * 0.25;
    for (v, row) in data
        .iter()
        .zip(p.read(q, &p.record(data.len() as u32)).chunks_exact(2))
    {
        let expected = if v[2] > max_lod {
            0.
        } else {
            (HI - line).mul_add(v[2].max(0.25), line)
        };
        assert_eq!(row[0], [expected, 0., 0., 1.].map(f32::to_bits));
        assert_eq!(row[1], [line, 0., 0., 1.].map(f32::to_bits));
    }
    // One level still selects min/mag on the clamped requested LOD.
    // A negative sampler maximum forces magnification on both requests.
    let data = [-1., 0., 0.125].map(|l| [0.75, 0.5, 0., l]);
    let p = Probe::new(EDGES, &data, 12);
    p.image(2, Some(&tex), &[54, 4, ID, 0, 0, 1]);
    p.image(4, None, &[54, 8, ID, 0, 0, 1]);
    for (filter, max_lod, want) in [
        (4, 2., [MID, MID, HI]),
        (0x10, 2., [HI, HI, MID]),
        (4, -0.125, [MID; 3]),
    ] {
        p.sampler(
            0,
            SamplerDesc {
                filter,
                max_lod,
                ..state()
            },
        );
        let got = p.read(q, &p.record(3));
        for (i, x) in want.into_iter().enumerate() {
            assert_eq!(got[4 * i][0], x.to_bits());
        }
    }
}

pub(super) fn run(q: &Queue) {
    shapes(q);
    borders(q);
    lod(q);
}
