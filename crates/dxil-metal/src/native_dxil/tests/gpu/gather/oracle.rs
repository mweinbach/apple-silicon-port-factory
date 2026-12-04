//! D3D11.3 §§3.2.4.1, 7.18 and 22.4. Compute fixed-point addresses in
//! f64, then address each signed tap independently. No normalized relookup.
use super::{Grid, Mode};

#[derive(Clone, Copy, Debug)]
pub(super) struct Probe {
    pub uv: [f32; 2],
    pub layer: f32,
    pub offset: [i32; 2],
}

impl Probe {
    pub fn words(self) -> [u32; 6] {
        [
            self.uv[0].to_bits(),
            self.uv[1].to_bits(),
            self.layer.to_bits(),
            0, // unused comparison reference
            self.offset[0] as u32,
            self.offset[1] as u32,
        ]
    }

    pub fn slice(self) -> usize {
        self.layer.round_ties_even().clamp(0., 2.) as usize
    }

    pub fn taps(
        self,
        size: [usize; 2],
        mode: [Mode; 2],
        offset: [i32; 2],
        fetch: impl Fn(Option<[usize; 2]>) -> u32,
    ) -> [u32; 4] {
        let [x, y] = [0, 1].map(|i| {
            let n = size[i] as i64;
            let u = f64::from(self.uv[i]);
            let reduced = match mode[i] {
                Mode::Repeat => u % 1.0,
                Mode::MirrorRepeat => u % 2.0,
                _ => u.clamp(-64., 64.),
            };
            let fixed = ((reduced * n as f64 - 0.5) * 256.).round_ties_even() as i64;
            let delta = (i64::from(offset[i]) + 32).rem_euclid(64) - 32;
            let left = fixed.div_euclid(256) + delta;
            [left, left + 1].map(|t| {
                let mirror = |t: i64| if t < 0 { -1 - t } else { t };
                Some(match mode[i] {
                    Mode::Repeat => t.rem_euclid(n),
                    Mode::MirrorRepeat => mirror((t + n).rem_euclid(2 * n) - n),
                    Mode::MirrorClampToEdge => mirror(t).min(n - 1),
                    Mode::ClampToEdge => t.clamp(0, n - 1),
                    Mode::ClampToBorderColor if (0..n).contains(&t) => t,
                    Mode::ClampToBorderColor => return None,
                    _ => unreachable!(),
                } as usize)
            })
        });
        [(0, 1), (1, 1), (1, 0), (0, 0)].map(|(i, j)| fetch(x[i].zip(y[j]).map(|(x, y)| [x, y])))
    }
}

pub(super) fn probes(size: [usize; 2], grid: Grid) -> Vec<Probe> {
    let mut v = vec![];
    let mut push = |uv, offset| {
        let i = v.len();
        v.push(Probe {
            uv,
            offset,
            layer: [-8., -0.5, 0., 0.5, 1., 1.5, 2., 8.][i % 8],
        });
    };
    // The finite grid is exactly representable in the explicit-load shader.
    for (i, delta) in [
        [0, 0],
        [8, 9],
        [11, -7],
        [-32, 31],
        [31, -32],
        [-9, 8],
        [-1, 1],
        [9, 11],
    ]
    .into_iter()
    .enumerate()
    {
        push([i as f32 * 0.25 - 0.75, 1.5 - i as f32 * 0.25], delta);
    }
    if grid == Grid::Loads {
        for i in 0..4096i32 {
            let uv = [i % 49 - 24, i / 49 % 37 - 18].map(|c| c as f32 / 8.);
            push(uv, [i | i32::MIN, (i >> 6) - 1024]);
        }
    } else {
        // All 4096 possible low-bit pairs, including negative and high-bit
        // aliases. Place a different axis just below/on/above a snap edge.
        for i in 0..4096i32 {
            let uv = [0, 1].map(|axis| {
                let n = size[axis] as f64;
                let k = ((i * (37 + 10 * axis as i32)) % (size[axis] as i32 * 3)) as f64 - n;
                let tie = ((k + 0.5 - 1.0 / 512.0) / n) as f32;
                match (i / (1 + 8 * axis as i32)) % 4 {
                    0 => tie.next_down(),
                    1 => tie,
                    2 => tie.next_up(),
                    _ => ((k + 0.5) / n) as f32,
                }
            });
            push(uv, [i | i32::MIN, (i >> 6) - 1024]);
        }
        for u in [
            -0.,
            0.,
            -36.75,
            37.5,
            -10_000.25,
            10_000.75,
            -f32::MAX,
            f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1.,
            32.,
            -31.,
            -1.,
            2.,
        ] {
            push([u, -u], [-32, 31]);
        }
        // A translated normalized UV loses the distinction between these
        // two footprints. Repeat makes the difference visible on a 2-wide
        // texture. Also test exceptional array indices.
        let tie = 255.0f32 / 1024.;
        assert_eq!(tie + 4., tie.next_down() + 4.);
        for (i, f) in [
            0.,
            -0.,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::from_bits(1),
            -f32::from_bits(1),
            1.,
        ]
        .into_iter()
        .enumerate()
        {
            for u in [tie.next_down(), tie] {
                v.push(Probe {
                    uv: [u, 0.],
                    layer: f,
                    offset: [8, i as i32],
                });
            }
        }
    }
    assert!(v.len().is_multiple_of(8));
    v
}
