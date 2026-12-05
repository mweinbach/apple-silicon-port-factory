// Independent CPU oracle. Scale the original coordinates in f64 and
// enumerate corners, including all eight corners of each volume mip.
use super::*;

const PLANE: u32 = 0x1000 | 2 | (5 << 3) | (4 << 9); // B, one, R, zero
const VOLUME: u32 = 0x1000 | 3 | (1 << 3) | (4 << 6) | (2 << 9); // A, G, zero, B

fn texel(_: u32, mip: u32, x: u32, y: u32, z: u32) -> u32 {
    if mip == 0 {
        return NAN;
    }
    let n = 17 * mip + 7 * x + 3 * y + z;
    (0x380 + n) | ((0x370 + 2 * n) << 11) | ((0x1b0 + n) << 22)
}

fn address(i: i64, size: i64, mode: u32) -> Option<u32> {
    let v = match mode {
        1 => i.rem_euclid(size),
        2 => {
            if i.div_euclid(size) & 1 == 0 {
                i.rem_euclid(size)
            } else {
                size - 1 - i.rem_euclid(size)
            }
        }
        3 => i.clamp(0, size - 1),
        4 if (0..size).contains(&i) => i,
        4 => return None,
        5 => ((2 * i + 1).abs() / 2).min(size - 1),
        _ => unreachable!(),
    };
    Some(v as u32)
}

fn sample(d: SamplerDesc, uv: [f32; 4], offset: [i64; 3], axes: usize, last: u32) -> [u32; 4] {
    let lod = (uv[3] + d.mip_lod_bias).clamp(d.min_lod, d.max_lod);
    let linear = d.filter & if lod <= 0. { 4 } else { 16 } != 0;
    let l = f64::from(lod.clamp(0., last as f32));
    let l = if d.filter & 1 == 0 { l.round() } else { l };
    let mut total = [0.; 4];
    for m in l.floor() as u32..=l.ceil() as u32 {
        for corner in 0..if linear { 1 << axes } else { 1 } {
            let mut weight = 1. - (l - f64::from(m)).abs();
            let mut p = [Some(0); 3];
            for k in 0..axes {
                let size = ([3i64, 5, 3][k] >> m).max(1);
                let u = f64::from(uv[k]) * size as f64 - if linear { 0.5 } else { 0. };
                let fixed = (u * 256.).round_ties_even() / 256.;
                let bit = (corner >> k) & 1;
                if linear {
                    weight *= 1. - (fixed - fixed.floor() - bit as f64).abs();
                }
                p[k] = address(fixed.floor() as i64 + offset[k] + bit, size, d.address[k]);
            }
            let c = match p {
                [Some(x), Some(y), Some(z)] => color(texel(0, m + 1, x, y, z)),
                _ => d.border.map(f64::from),
            };
            // The original format has no alpha. Apply its default one
            // before the mapping, including for a transparent border.
            let mapped = if axes == 2 {
                [c[2], 1., c[0], 0.]
            } else {
                [1., c[1], 0., c[2]]
            };
            for j in 0..4 {
                total[j] += weight * mapped[j];
            }
        }
    }
    bits(total)
}

pub(super) fn run(q: &Queue) {
    let mut inputs = Vec::new();
    for xyz in [
        [-2.125, 3.25, -4.5],
        [0., 0., 1.],
        [1., 1., 0.],
        [-0.3, 0.04, -0.015625],
        [0.25, 0.75, 0.625],
        [0.5, 0.5, 0.5],
        [16777216., -16777216., 131072.5],
        [1. / 512., -3. / 512., 5. / 512.],
        // A rounded f32 product masks which side of a fixed-point tie
        // the original value occupies on a three- or five-texel axis.
        [f32::from_bits(0x3eab0001), 0.30039063, 0.50065106],
    ] {
        for l in [-2., 0., 1. / 256., 0.5, 0.8125, 1.5, 8.] {
            inputs.push([xyz[0], xyz[1], xyz[2], l]);
        }
    }
    let plane = image(q, dim::TEXTURE2D, [6, 10, 1], 4, texel);
    let volume = image(q, dim::TEXTURE3D, [6, 10, 6], 4, texel);
    let p = Probe::new(
        include_bytes!("../../fixtures/packed_filter.edges.dxil"),
        &inputs,
        4 * inputs.len(),
    );
    let mut states = Vec::new();
    for (i, filter) in [0, 1, 4, 5, 0x10, 0x11, 0x14, 0x15, 0x55, 0x15, 0x15]
        .into_iter()
        .enumerate()
    {
        let (min_lod, max_lod, mip_lod_bias) = match i {
            3 => (0.01, 1.123, 0.25),
            4 => (-4., -0.1, 0.),
            5 => (-0.25, 0.625, -0.5),
            6 => (0.5, 1.4, 0.),
            9 => (4., 6., -0.25),
            _ => (-f32::MAX, f32::MAX, 0.),
        };
        let address = [[1, 2, 5], [2, 1, 4], [3, 5, 2], [4, 4, 1], [5, 3, 3]][i % 5];
        let d = SamplerDesc {
            filter,
            address,
            min_lod,
            max_lod,
            mip_lod_bias,
            max_anisotropy: 4,
            border: if i % 2 == 0 { [1.; 4] } else { [0.; 4] },
            ..state()
        };
        p.sampler(0, d);
        states.push(d);
    }
    for levels in [1, 3] {
        p.image(2, Some(&plane), &[26, 4, PLANE, 0, 1, levels]);
        p.image(4, Some(&volume), &[26, 8, VOLUME, 0, 1, levels]);
        for &d in &states {
            let list = p.record(inputs.len() as u32);
            // All replacements happen after Close. Every round must
            // retain the original root bindings and the new sampler.
            p.sampler(0, d);
            let got = p.read(q, &list);
            for (&uv, row) in inputs.iter().zip(got.chunks_exact(4)) {
                for ((axes, offset), actual) in
                    [(2, [0; 3]), (2, [-8, 7, 0]), (3, [0; 3]), (3, [7, -8, -3])]
                        .into_iter()
                        .zip(row)
                {
                    let expected = sample(d, uv, offset, axes, levels - 1);
                    // The spatial sums of these nearby values fit in f64.
                    // Require the exact rounded result unless two mips
                    // participate. Those levels round before the f32 blend.
                    let lod = (uv[3] + d.mip_lod_bias)
                        .clamp(d.min_lod, d.max_lod)
                        .clamp(0., (levels - 1) as f32);
                    let two_mips = d.filter & 1 != 0 && lod.fract() != 0.;
                    for k in 0..4 {
                        let tolerance =
                            if expected[k] == 0 || expected[k] == 1f32.to_bits() || !two_mips {
                                0
                            } else {
                                3
                            };
                        assert!(actual[k].abs_diff(expected[k]) <= tolerance,
                            "channel {k}, {axes}D, {offset:?}, {levels} levels, {uv:?}, {d:?}, got {:?}, expected {:?}",
                            actual.map(f32::from_bits), expected.map(f32::from_bits));
                    }
                }
            }
        }
    }
}
