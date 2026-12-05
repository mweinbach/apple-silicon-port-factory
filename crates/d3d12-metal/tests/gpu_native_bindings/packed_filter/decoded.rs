//! D3D11.3 §§19.3.2, 19.5.13, 7.18.16. Observe integer-coordinate
//! loads as well as samples. A converter result is never the oracle.
use super::*;

const TAPS: &[u8] = include_bytes!("../../fixtures/decoded_float.taps.dxil");
const SHAPES: &[u8] = include_bytes!("../../fixtures/decoded_float.shapes.dxil");

// BC6H one-subset mode 11. Index zero selects the first 10-bit endpoint.
fn mode11([r, g, b]: [u32; 3]) -> [u8; 16] {
    (3u128 | u128::from(r | g << 10 | b << 20) << 5).to_le_bytes()
}

// Mode 14 has a 16-bit first endpoint. The high six bits of each
// channel run backwards after the four delta bits. Use zero deltas.
fn mode14(rgb: [u16; 3]) -> [u8; 16] {
    let mut block = 15u128;
    for (i, c) in rgb.into_iter().enumerate() {
        block |= u128::from(c & 1023) << (5 + 10 * i);
        block |= u128::from(c.reverse_bits() & 63) << (39 + 10 * i);
    }
    block.to_le_bytes()
}

fn shared(e: u32, [r, g, b]: [u32; 3]) -> [u8; 4] {
    (r | g << 9 | b << 18 | e << 27).to_le_bytes()
}

// Two constant regions meet at x=width/2. G runs from zero to one,
// witnessing the actual filter weight at every step. All expected
// products and sums in the ramp are exactly representable in binary32.
fn endpoints(fmt: u32) -> [[f64; 4]; 2] {
    match fmt {
        95 | 96 => {
            let sign = if fmt == 95 { 1. } else { -1. };
            [
                [sign, 0., 1. - 31. / 2048., 1.],
                [sign * (1. + 31. / 1024.), 1., 1., 1.],
            ]
        }
        67 => [
            [1. / 32768., 0., 511. / 32768., 1.],
            [1., 1., 257. / 256., 1.],
        ],
        _ => unreachable!(),
    }
}

fn ramp(
    q: &Queue,
    fmt: u32,
    dimension: u32,
    extent: [u32; 3],
    levels: u32,
    side: impl Fn(u32, u32, u32, u32, u32) -> usize,
) -> Box<Resource> {
    match fmt {
        95 => upload_bytes(q, dimension, extent, levels, 0, fmt, |l, m, x, y, z| {
            mode11([[495, 0, 494], [496, 495, 495]][side(l, m, x * 4, y * 4, z)])
        }),
        96 => upload_bytes(q, dimension, extent, levels, 0, fmt, |l, m, x, y, z| {
            mode14(
                [
                    [(-15856i16) as u16, 0, 15824],
                    [(-15888i16) as u16, 15856, 15856],
                ][side(l, m, x * 4, y * 4, z)],
            )
        }),
        67 => upload_bytes(q, dimension, extent, levels, 0, fmt, |l, m, x, y, z| {
            [shared(9, [1, 0, 511]), shared(16, [256, 256, 257])][side(l, m, x, y, z)]
        }),
        _ => unreachable!(),
    }
}

fn queries() -> Vec<[f32; 4]> {
    (0..=256)
        .map(|i| [(3.5 + i as f32 / 256.) / 8., 0.5, 0., 0.])
        .collect()
}

fn weights(q: &Queue, producer: ShaderProducer) {
    let mut input = queries();
    for (i, v) in input.iter_mut().enumerate() {
        v[2] = f32::from_bits(3 + (i as u32 & 1));
    }
    let p = Probe::with_producer(TAPS, &input, input.len() * 2, producer);
    let mut wrong = 0;
    for fmt in [95, 96, 67] {
        let tex = ramp(q, fmt, dim::TEXTURE2D, [8, 8, 1], 1, |_, _, x, _, _| {
            usize::from(x >= 4)
        });
        p.image(2, Some(&tex), &[fmt, 4, ID, 0, 0, 1]);
        let ends = endpoints(fmt);
        for filter in [0, 0x15] {
            p.sampler(0, SamplerDesc { filter, ..state() });
            let values = p.read(q, &p.record(input.len() as u32));
            let mut bad = 0;
            for (i, row) in values.chunks_exact(2).enumerate() {
                assert_eq!(row[0], bits(ends[i & 1]), "DXGI {fmt} Load");
                let f = if filter == 0 {
                    f64::from(i >= 128)
                } else {
                    i as f64 / 256.
                };
                let expected = bits(blend(ends[0], ends[1], f));
                assert_eq!(row[1][1], expected[1], "weight");
                assert_eq!(row[1][3], expected[3], "alpha");
                bad += usize::from(row[1] != expected);
            }
            eprintln!(
                "{producer:?} DXGI {fmt} filter {filter:#x} midpoint {:?}, {bad}/257 mismatches",
                values[257].map(f32::from_bits)
            );
            wrong += bad;
        }
    }
    assert_eq!(wrong, 0, "source filtering mismatch");
}

fn shapes(q: &Queue) {
    let mut input = queries();
    input.extend([[0.46875, 0.5, 1., 0.], [0.46875, 0.5, 0.5, 0.5]]);
    let p = Probe::new(SHAPES, &input, input.len() * 5);
    p.sampler(0, state());
    for fmt in [95, 96, 67] {
        // View level zero starts at resource level one. The second
        // cube and second volume slice reverse the ramp.
        let side = |m, x, reverse| usize::from(m != 1 || ((x >= 4) ^ reverse));
        let faces = ramp(q, fmt, dim::TEXTURE2D, [16, 16, 12], 3, |l, m, x, _, _| {
            side(m, x, l >= 6)
        });
        let plane = ramp(q, fmt, dim::TEXTURE2D, [16, 16, 1], 3, |_, m, x, _, _| {
            side(m, x, false)
        });
        let volume = ramp(q, fmt, dim::TEXTURE3D, [16, 16, 4], 3, |_, m, x, _, z| {
            side(m, x, z == 1)
        });
        let single = [fmt, 9, ID, 0, 1, 2];
        let flat = [fmt, 4, ID, 0, 1, 2];
        p.image(0, Some(&faces), &single);
        p.image(1, Some(&faces), &[fmt, 10, ID, 0, 1, 2, 0, 2]);
        p.image(2, Some(&plane), &flat);
        p.image(3, Some(&faces), &[fmt, 5, ID, 0, 1, 2, 5, 2]);
        p.image(4, Some(&volume), &[fmt, 8, ID, 0, 1, 2]);
        for projected in [false, true] {
            let list = p.record(input.len() as u32);
            if projected {
                // This dimension mismatch has no portable D3D result.
                // Check the renderer's selected single-slice interpretation.
                p.image(0, Some(&faces), &[fmt, 10, ID, 0, 1, 2, 6, 1]);
                p.image(1, Some(&faces), &single);
                p.image(2, Some(&faces), &[fmt, 5, ID, 0, 1, 2, 6, 1]);
                p.image(3, Some(&plane), &flat);
            }
            let got = p.read(q, &list);
            let [a, b] = endpoints(fmt);
            for (v, row) in input.iter().zip(got.chunks_exact(5)) {
                let f = f64::from(v[0]) * 8. - 3.5;
                let sample = |x| bits(blend(blend(a, b, x), b, f64::from(v[3])));
                let single = sample(if projected { 1. - f } else { f });
                let array = sample(if !projected && v[2] > 0.5 { 1. - f } else { f });
                let z = f64::from((v[2] * 2. - 0.5).clamp(0., 1.));
                let volume = sample((1. - z) * f + z * (1. - f));
                assert_eq!(
                    row,
                    [single, array, single, array, volume],
                    "DXGI {fmt} projected={projected} {v:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "physical Metal readbacks against exact source values"]
fn physical() {
    let q = Queue::new(ListType::Direct, "decoded float filtering").unwrap();
    weights(&q, ShaderProducer::NativeDxil);
    shapes(&q);
    converters::assert_no_converters();
}

#[test]
#[ignore = "forced MSC comparison, fails on hardware that rounds the spatial result to half"]
fn reference() {
    let q = Queue::new(ListType::Direct, "reference decoded float samples").unwrap();
    weights(&q, ShaderProducer::Msc);
}
