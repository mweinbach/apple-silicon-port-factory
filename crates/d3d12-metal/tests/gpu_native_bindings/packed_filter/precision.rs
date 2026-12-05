use super::*;

fn sample(
    q: &Queue,
    texel: impl Fn(u32, u32, u32, u32, u32) -> u32,
    levels: u32,
    mapping: u32,
    inputs: &[[f32; 4]],
) -> Vec<[[u32; 4]; 2]> {
    let plane = image(q, dim::TEXTURE2D, [2, 2, 1], levels, &texel);
    let volume = image(q, dim::TEXTURE3D, [2, 2, 2], levels, texel);
    let p = Probe::new(
        include_bytes!("../../fixtures/packed_filter.edges.dxil"),
        inputs,
        4 * inputs.len(),
    );
    p.image(2, Some(&plane), &[26, 4, mapping, 0, 0, levels]);
    p.image(4, Some(&volume), &[26, 8, mapping, 0, 0, levels]);
    p.sampler(0, state());
    p.read(q, &p.record(inputs.len() as u32))
        .chunks_exact(4)
        .map(|row| [row[0], row[2]])
        .collect()
}

// Opposite slopes cancel exactly at the center. Separately rounding
// horizontal sums used to reverse this constant ramp at six weights.
fn opposing_slopes(q: &Queue) {
    let inputs: Vec<_> = (0..=256)
        .flat_map(|i| {
            let t = 0.25 + i as f32 / 512.;
            [[t, 0.5, 0.5, 0.], [0.5, t, 0.5, 0.]]
        })
        .collect();
    let texel = |_, _, x: u32, y: u32, _| [1, 1185][(x ^ y) as usize];
    let expected = bits(blend(color(1), color(1185), 0.5));
    for (uv, pair) in inputs.iter().zip(sample(q, texel, 1, ID, &inputs)) {
        assert_eq!(pair, [expected; 2], "opposing slopes at {uv:?}");
    }
}

fn wide_range(q: &Queue) {
    // At (1,1,1)/256 within the volume footprint the green numerator is
    // exactly halfway (even below). The last red tap puts red one unit
    // above that midpoint. Even an f64 intermediate loses the last bit.
    let rg = |code: u32| code | (code << 11);
    let corners = [rg(30 << 6), 0, 0, rg(29 << 6), 0, 0, 0, 1 | (0x3df << 22)];
    let texel = |_, _, x, y, z| corners[(x + 2 * y + 4 * z) as usize];
    let weights: Vec<[u32; 3]> = (0..=256)
        .map(|i| [i, (73 * i + 185) % 257, (19 * i + 239) % 257])
        .collect();
    assert_eq!(weights[1], [1; 3]);
    let inputs: Vec<_> = weights
        .iter()
        .map(|w| {
            let [u, v, z] = w.map(|x| 0.25 + x as f32 / 512.);
            [u, v, z, 0.]
        })
        .collect();
    let got = sample(q, texel, 1, ID, &inputs);
    assert_eq!(got[1][1][0], got[1][1][1] + 1);
    for (w, pair) in weights.into_iter().zip(got) {
        for (axes, actual) in [2, 3].into_iter().zip(pair) {
            let mut sum = [0u64; 4];
            for (i, word) in corners.iter().enumerate().take(1 << axes) {
                let mut weight = 1u64;
                for (axis, &f) in w[..axes].iter().enumerate() {
                    weight *= u64::from(if i & (1 << axis) == 0 { 256 - f } else { f });
                }
                for (dst, x) in sum.iter_mut().zip(color(*word)) {
                    *dst += weight * (x * 1048576.) as u64;
                }
            }
            let scale = 2f32.powi(-20 - 8 * axes as i32);
            assert_eq!(
                actual,
                sum.map(|x| (x as f32 * scale).to_bits()),
                "{axes}D {w:?}"
            );
        }
    }
}

fn exceptional(q: &Queue) {
    let texel = |_, m, x, _, _| match (m, x) {
        (0, 0) => 0x7c0 << 11,                           // 0, inf, 0
        (0, _) => 0x7c0 | (0x7e0 << 11) | (0x1e0 << 22), // inf, NaN, 1
        _ => 0x7e0 | (0x3e0 << 22),                      // NaN, 0, inf
    };
    // Put the green exception in alpha and force green to one. Check
    // both contributing exceptions and exact spatial/mip endpoints.
    let mapping = 0x1000 | (5 << 3) | (2 << 6) | (1 << 9);
    let inputs = [
        [0.25, 0.5, 0.5, 0.],
        [0.5, 0.5, 0.5, 0.],
        [0.25, 0.5, 0.5, 0.5],
        [0.5, 0.5, 0.5, 0.5],
        [0.5, 0.5, 0.5, 1.],
    ];
    let inf = f32::INFINITY;
    let nan = f32::NAN;
    let expected = [
        [0., 1., 0., inf],
        [inf, 1., 0.5, nan],
        [nan, 1., inf, inf],
        [nan, 1., inf, nan],
        [nan, 1., inf, 0.],
    ];
    for (i, pair) in sample(q, texel, 2, mapping, &inputs)
        .into_iter()
        .enumerate()
    {
        for v in pair {
            for (got, want) in v.map(f32::from_bits).into_iter().zip(expected[i]) {
                assert!(
                    got == want || (got.is_nan() && want.is_nan()),
                    "{i} {got} vs {want}"
                );
            }
        }
    }
}

pub(super) fn run(q: &Queue) {
    opposing_slopes(q);
    wide_range(q);
    exceptional(q);
}
