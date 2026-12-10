//! Share only the normalized part of a footprint. Alternate a square
//! two-level ramp with a rectangular view, a rebased mip or a null.
use super::*;

const PS: &[u8] =
    include_bytes!("../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.footprints.dxil");

enum Shape {
    Local,
    Chain,
    Bypass,
    TwoLines,
}

fn ramp(q: &Queue, f: &Draw) -> Resource {
    let texture = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 2,
            Height: 2,
            DepthOrArraySize: 1,
            MipLevels: 2,
            SampleCount: 1,
            Format: 2,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "two-level ramp",
    )
    .unwrap();
    let mut row = [0; 64];
    row[4] = 48.0f32.to_bits();
    let base = buffer(&[row, row].concat());
    let last = buffer(&[80.0f32.to_bits(); 64]);
    let mut l = CommandList::new(ListType::Direct).unwrap();
    l.begin(&f.alloc).unwrap();
    for (level, src, size) in [(0, &base, 2), (1, &last, 1)] {
        l.copy_texture_region(
            CopyLoc::Subresource(&texture, level),
            [0; 3],
            CopyLoc::Footprint(src, footprint(size, size)),
            None,
        )
        .unwrap();
    }
    l.close().unwrap();
    q.try_submit(&[&l.cb]).unwrap();
    q.wait_idle();
    texture
}

pub(super) fn run(q: &Queue) {
    exercise(q, Shape::Local);
    exercise(q, Shape::Chain);
    exercise(q, Shape::Bypass);
    exercise(q, Shape::TwoLines);
}

fn exercise(q: &Queue, shape: Shape) {
    let ps: &[u8] = match shape {
        Shape::Local => PS,
        Shape::TwoLines => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.twolines.dxil"
        ),
        Shape::Chain => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.chain.dxil"
        ),
        Shape::Bypass => include_bytes!(
            "../../../../dxil-metal/src/native_dxil/fixtures/indexed_draw.bypass.dxil"
        ),
    };
    let f = Draw::with(q, VS, ps);
    let a = ramp(q, &f);
    let b = constant_mips(q, &f);
    let full = desc(&[2, 4, 0x1688, 0, 0, 2]);
    f.write(TILE + 31, Some(&a), full);
    // All footprints are axis-aligned. At limit two the minor
    // length is at least half the major one. Tabulate log2(length)
    // independently for 2x2 and 4x2. Zero gradients select mip zero.
    for (dx, dy, square, rect, pair) in [
        (0.0f32, 0.0f32, f32::NEG_INFINITY, f32::NEG_INFINITY, false),
        (0.25, 0., -2., -1., false),
        (0.5, 0., -1., 0., false),
        (0.5, 0.5, 0., 0., false),
        (-1., 0., 0., 1., true),
        (1., -1., 1., 1., false),
        (2., 0., 1., 2., true),
    ] {
        let words = [0, 0, dx.to_bits(), dy.to_bits()];
        for bias in [-0.5f32, 0., 1. / 256., 0.5] {
            // Repeat the one- and two-tap cases with divergent exits
            // and a bypass, on both sides of a mip threshold.
            if !matches!(shape, Shape::Local) && !(dx.abs() == 1. && bias.abs() == 0.5) {
                continue;
            }
            unsafe {
                samplers::write(
                    f.samplers.cpu_base,
                    &views::SamplerDesc {
                        filter: 0x55,
                        address: [3; 3],
                        max_anisotropy: 2,
                        comparison: 1,
                        mip_lod_bias: bias,
                        max_lod: f32::MAX,
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            let sample = |u: f32| {
                let tap = |p: f32| 48. * (2. * p - 0.5).clamp(0., 1.);
                let color = if pair {
                    (tap(u - dx / 4.) + tap(u + dx / 4.)) / 2.
                } else {
                    tap(u)
                };
                color + (80. - color) * (square + bias).clamp(0., 1.)
            };
            let constant = 8. + 32. * (rect + bias).clamp(0., 1.);
            for mesh in [false, true] {
                for (other, view, color) in [
                    (Some(&b), full, constant),
                    (Some(&a), mip(1), 80.),
                    (None, mip(0), 0.),
                ] {
                    let list = f.direct(mesh, 4, words);
                    f.write(TILE + 32, other, view);
                    f.submit(q, list, [7, 8], None, None);
                    f.expect(std::array::from_fn(|i| {
                        let u = (i as f32 + 0.5) / 4.;
                        let (x, y) = (sample(u), sample(1. - u));
                        let rgba = if i % 2 == 0 {
                            [x, color, y, color]
                        } else {
                            [color, x, color, y]
                        };
                        match (&shape, i) {
                            (Shape::Chain, 0) => [rgba[0], -1., -2., -3.],
                            (Shape::Chain, 2) => [rgba[0], rgba[1], -2., -3.],
                            (Shape::Bypass, 0 | 2) => [-1., rgba[1], rgba[2], rgba[3]],
                            _ => rgba,
                        }
                    }));
                }
            }
        }
    }
}
