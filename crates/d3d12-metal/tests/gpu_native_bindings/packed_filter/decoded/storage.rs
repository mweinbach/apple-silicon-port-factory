use super::*;
use d3d12_metal::format::{self, support1, Num};
use dxil_metal::native_dxil::packed_filter::{half_channels, half_image};

const OTHERS: [u32; 7] = [2, 10, 16, 26, 34, 41, 54];

#[test]
fn sampled_float_classes() {
    let actual: Vec<_> = format::TABLE
        .iter()
        .filter(|f| f.num == Num::Float && format::support(f.dxgi).0 & support1::SHADER_SAMPLE != 0)
        .map(|f| f.dxgi)
        .collect();
    assert_eq!(actual, [2, 10, 16, 26, 34, 41, 54, 67, 95, 96]);
    for fmt in actual {
        assert_eq!(
            half_channels(fmt),
            match fmt {
                2 | 16 | 26 | 41 => None,
                _ => Some(format::info(fmt).channels as u8),
            }
        );
    }
    for fmt in [95, 96, 67] {
        let identity = half_image(fmt, [2, 3, 4, 5]).unwrap();
        assert_eq!(identity & 255, u64::from(fmt));
        assert_eq!(identity, half_image(fmt, [2, 3, 4, 1]).unwrap());
        assert_eq!(half_image(fmt, [6, 1, 2, 3]), None);
    }
    for fmt in [0, 2, 6, 26, 28, 66, 70, 94, 97] {
        assert_eq!(half_image(fmt, [2, 3, 4, 5]), None);
    }
}

fn pair<const N: usize>(q: &Queue, fmt: u32, data: [[u8; N]; 2]) -> Box<Resource> {
    upload_bytes(q, dim::TEXTURE2D, [8, 8, 1], 1, 0, fmt, |_, _, x, _, _| {
        data[usize::from(x >= 4)]
    })
}

// Full-float red contains bits that cannot fit in the half decoder. Every
// intermediate on this particular ramp remains representable in f32.
pub(super) fn other(q: &Queue, fmt: u32) -> (Box<Resource>, [[f64; 4]; 2]) {
    let full = [[1f32, 0., -1., 0.5], [1. + 1. / 32768., 1., -2., 0.75]];
    let half = [
        [0x3c00u16, 0, 0xbc00, 0x3800],
        [0x3c01, 0x3c00, 0xc000, 0x3a00],
    ];
    fn bytes<const N: usize, const M: usize>(v: [[u8; M]; 4]) -> [u8; N] {
        std::array::from_fn(|i| v[i / M][i % M])
    }
    let f = full.map(|v| v.map(f32::to_le_bytes));
    let h = half.map(|v| v.map(u16::to_le_bytes));
    let tex = match fmt {
        2 => pair::<16>(q, fmt, f.map(bytes)),
        16 => pair::<8>(q, fmt, f.map(bytes)),
        41 => pair::<4>(q, fmt, f.map(bytes)),
        10 => pair::<8>(q, fmt, h.map(bytes)),
        34 => pair::<4>(q, fmt, h.map(bytes)),
        54 => pair::<2>(q, fmt, h.map(bytes)),
        26 => {
            return (
                pair(q, fmt, [LOW, HIGH].map(u32::to_le_bytes)),
                [LOW, HIGH].map(color),
            )
        }
        _ => unreachable!(),
    };
    let mut ends = full.map(|v| v.map(f64::from));
    let info = format::info(fmt);
    if info.chan_bits == 16 {
        ends[1][0] = 1. + 1. / 1024.;
    }
    for e in &mut ends {
        let n = info.channels as usize;
        e[n..].copy_from_slice(&[0., 0., 0., 1.][n..]);
    }
    (tex, ends)
}

pub(super) fn controls(q: &Queue) {
    let input = tap_queries();
    let p = Probe::new(TAPS, &input, 2 * input.len());
    p.sampler(0, state());
    for fmt in OTHERS {
        let (tex, [a, b]) = other(q, fmt);
        p.image(2, Some(&tex), &[fmt, 4, ID, 0, 0, 1]);
        let got = p.read(q, &p.record(257));
        for (i, row) in got.chunks_exact(2).enumerate() {
            assert_eq!(row[0], bits([a, b][i & 1]), "DXGI {fmt} load {i}");
            assert_eq!(
                row[1],
                bits(blend(a, b, i as f64 / 256.)),
                "DXGI {fmt} linear {i}"
            );
        }
        eprintln!("DXGI {fmt} control matched 257 loads and weights");
    }
}

pub(super) const SWEEP: &[u8] = include_bytes!("../../../fixtures/packed_filter.sweep.dxil");

pub(super) fn line_expected() -> Vec<[u32; 4]> {
    let [a, b] = endpoints(67);
    (0..=256)
        .flat_map(|i| {
            let mut row = [bits(blend(a, b, f64::from(i) / 256.)); 8];
            row[7] = bits(b);
            row
        })
        .collect()
}

// Use the existing sweep, including an offset into a clamped array and
// fractional LOD. The first array layer outside each view is a control.
pub(super) fn lines(q: &Queue, producer: ShaderProducer) {
    let a = ramp(q, 67, dim::TEXTURE1D, [2, 1, 1], 2, |_, m, x, _, _| {
        (m + x) as usize
    });
    let b = ramp(q, 67, dim::TEXTURE1D, [2, 1, 4], 1, |l, _, x, _, _| {
        if l == 1 {
            x as usize
        } else {
            1
        }
    });
    let c = ramp(q, 67, dim::TEXTURE2D, [2, 2, 1], 1, |_, _, x, y, _| {
        (x ^ y) as usize
    });
    let d = ramp(q, 67, dim::TEXTURE2D, [2, 2, 4], 1, |l, _, _, y, _| {
        if l == 3 {
            y as usize
        } else {
            1
        }
    });
    let e = ramp(q, 67, dim::TEXTURE3D, [2, 2, 2], 1, |_, _, _, _, z| {
        z as usize
    });
    let p = Probe::with_producer(SWEEP, &[], 257 * 8, producer);
    p.image(0, Some(&a), &[67, 2, ID, 0, 0, 2]);
    p.image(1, Some(&b), &[67, 3, ID, 0, 0, 1, 1, 3]);
    p.image(2, Some(&c), &[67, 4, ID, 0, 0, 1]);
    p.image(3, Some(&d), &[67, 5, ID, 0, 0, 1, 1, 3]);
    p.image(4, Some(&e), &[67, 8, ID, 0, 0, 1]);
    p.sampler(0, state());
    let got = p.read(q, &p.record(257));
    if producer == ShaderProducer::NativeDxil {
        for (i, (a, b)) in got.iter().zip(line_expected()).enumerate() {
            assert_eq!(*a, b, "line sweep entry {i}");
        }
    }
}
