use super::*;

const PLANE: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.plane_taps.dxil");
const SHIFTED: &[u8] = include_bytes!(
    "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.shifted_taps.dxil"
);

// The physical row has adjacent half encodings, an independent signed
// channel and a constant alpha. Interpolate their exact binary32 values.
fn expected(start: f32, end: f32, levels: bool, shifted: bool) -> [[f32; 4]; 4] {
    let row = |x: f32| start + (end - start) * (2. * x - 0.5).clamp(0., 1.);
    std::array::from_fn(|i| {
        let x = (i as f32 + 0.5) / 4.;
        if levels {
            let right = row(x + 0.5);
            [
                row(x),
                row(1. - x),
                row(0.5),
                if shifted { right + right } else { right },
            ]
        } else {
            // Average samples at the centers of equal intervals along
            // this horizontal footprint, clamping each tap individually.
            let pair = (row(x - 0.25) + row(x + 0.25)) / 2.;
            let four = (row(x - 0.75) + row(x - 0.25) + row(x + 0.25) + row(x + 0.75)) / 4.;
            [row(x), pair, pair, four]
        }
    })
}

fn expect(f: &Draw, colors: [[f32; 4]; 4]) {
    f.expect(colors);
    for line in read::<128>(&f.pixels).chunks_exact(64) {
        for (p, rgba) in line[..16].chunks_exact(4).zip(colors) {
            assert_eq!(p, rgba.map(f32::to_bits));
        }
    }
}

pub(super) fn run(q: &Queue, tex: &Resource) {
    for code in [PLANE, SHIFTED] {
        let f = Draw::with(q, VS, code);
        unsafe {
            samplers::write(
                f.samplers.cpu_base,
                &views::SamplerDesc {
                    filter: 0x55,
                    address: [3; 3],
                    max_anisotropy: 4,
                    comparison: 1,
                    max_lod: f32::MAX,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        for mesh in [false, true] {
            for (mapping, lo, hi) in [
                (0x1688, 0.5, 0.50048828125),
                (0x168a, -0.5, -0.50048828125),
                (0x168d, 1., 1.),
            ] {
                let view = desc(&[10, 4, mapping, 0, 0, 1]);
                f.write(TILE + 31, Some(tex), view);
                for levels in [false, true] {
                    let row = expected(lo, hi, levels, code == SHIFTED);
                    let args = [0, 0, u32::from(levels), 0.25f32.to_bits()];
                    if mapping != 0x1688 {
                        let list = f.direct(mesh, 4, args);
                        f.write(TILE + 32, None, view);
                        f.submit(q, list, [7, 8], None, Some("compatible null"));
                        // The copy still runs. Only the rejected lanes
                        // retain the target's clear color. Their valid
                        // neighbors must write the exact filtered result.
                        let clear = [-1.; 4];
                        expect(&f, [row[0], clear, row[2], clear]);
                    }
                    for bound in [true, false] {
                        let list = f.direct(mesh, 4, args);
                        // The indexed table admits only identity-mapped
                        // null views, even beside a swizzled live view.
                        let null = desc(&[10, 4, 0x1688, 0, 0, 1]);
                        let selected = if bound { view } else { null };
                        f.write(TILE + 32, bound.then_some(tex), selected);
                        f.submit(q, list, [7, 8], None, None);
                        let colors = if bound {
                            row
                        } else {
                            [row[0], [0.; 4], row[2], [0.; 4]]
                        };
                        expect(&f, colors);
                    }
                }
            }
        }
    }
}
