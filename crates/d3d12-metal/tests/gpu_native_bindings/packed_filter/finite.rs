//! Compare every finite E5M6 and E5M5 code at the primary tap against
//! an integer-weight oracle. The other taps vary the exponent spread.
use super::*;

const WIDTH: u32 = 128;
const HEIGHT: u32 = 64;
const TILES: u32 = 31 * 64;

fn texel(_: u32, _: u32, x: u32, y: u32, z: u32) -> u32 {
    let tile = ((x / 2) + (WIDTH / 2) * (y / 2)) % TILES;
    let tap = (x & 1) + 2 * (y & 1) + 4 * z;
    let channel = |code: u32, bits: u32| {
        if tap == 0 {
            return code;
        }
        let span = [0, 1, 2, 8, 9, 10, 17, 30][(tile % 8) as usize];
        let e = code >> bits;
        let neighbor = if tap % 2 == 0 {
            e.saturating_sub(span)
        } else {
            (e + span).min(30)
        };
        let mask = (1 << bits) - 1;
        (neighbor << bits) | ((code + 29 * tap) & mask)
    };
    let r = channel(tile, 6);
    let g = channel(TILES - 1 - tile, 6);
    let b = channel(tile % (31 * 32), 5);
    r | (g << 11) | (b << 22)
}

// Exercise the common-scale path on either side of its nine-bit limit.
// Within a tile the first value sets the unit. Its seven neighbors
// alternate the largest and smallest mantissas at the high exponent.
fn boundary(_: u32, _: u32, x: u32, y: u32, z: u32) -> u32 {
    let tile = ((x / 2) + (WIDTH / 2) * (y / 2)) % TILES;
    let tap = (x & 1) + 2 * (y & 1) + 4 * z;
    let gap = [8, 9, 10][(tile % 3) as usize];
    let component = |bits: u32, salt: u32| {
        let base = (tile / 3 + salt) % (31 - gap);
        let mask = (1u32 << bits) - 1;
        if tap == 0 {
            (base << bits) | ((tile / 17 + salt) & mask)
        } else {
            ((base.max(1) + gap) << bits) | if (tap + salt) & 1 == 0 { mask } else { 0 }
        }
    };
    component(6, 0) | (component(6, 7) << 11) | (component(5, 13) << 22)
}

type Texel = fn(u32, u32, u32, u32, u32) -> u32;

// The inputs below are exactly representable in normalized and texel space.
// Keep all sums in units of 2^-20 / 256^axes until the final conversion.
fn reference(texel: Texel, tile: u32, f: [u32; 3], axes: usize, delta: [i32; 3]) -> [u32; 4] {
    let origin = [2 * (tile % (WIDTH / 2)), 2 * (tile / (WIDTH / 2)), 0];
    let mut sum = [0u64; 4];
    for tap in 0..(1 << axes) {
        let mut p = [0; 3];
        let mut weight = 1u64;
        for axis in 0..axes {
            let next = (tap >> axis) & 1;
            let pos = origin[axis] as i32 + delta[axis] + next;
            p[axis] = pos.clamp(0, [WIDTH, HEIGHT, 2][axis] as i32 - 1) as u32;
            weight *= u64::from(if next == 0 { 256 - f[axis] } else { f[axis] });
        }
        let value = color(texel(0, 0, p[0], p[1], p[2]));
        for (lane, v) in sum.iter_mut().zip(value) {
            *lane += weight * (v * 1_048_576.) as u64;
        }
    }
    let scale = 2f32.powi(-20 - 8 * axes as i32);
    sum.map(|v| (v as f32 * scale).to_bits())
}

pub(super) fn run(q: &Queue) {
    check(q, texel);
    check(q, boundary);
}

fn check(q: &Queue, texel: Texel) {
    let plane = image(q, dim::TEXTURE2D, [WIDTH, HEIGHT, 1], 1, texel);
    let volume = image(q, dim::TEXTURE3D, [WIDTH, HEIGHT, 2], 1, texel);
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    for tile in 0..TILES {
        let col = tile % (WIDTH / 2);
        let row = tile / (WIDTH / 2);
        for i in [0, 1, 2, 7, 32, 127, 128, 129, 239, 254, 255, 256] {
            let f = match i {
                0 | 1 | 128 | 255 | 256 => [i; 3],
                _ => [i, (i * 29 + tile) % 257, (i * 137 + tile * 13) % 257],
            };
            let [x, y, z] = f.map(|v| 0.5 + v as f32 / 256.);
            inputs.push([
                (2. * col as f32 + x) / WIDTH as f32,
                (2. * row as f32 + y) / HEIGHT as f32,
                z / 2.,
                0.,
            ]);
            for (axes, delta) in [(2, [0; 3]), (2, [-8, 7, 0]), (3, [0; 3]), (3, [7, -8, -3])] {
                expected.push(reference(texel, tile, f, axes, delta));
            }
        }
    }
    let probe = Probe::new(
        include_bytes!("../../fixtures/packed_filter.edges.dxil"),
        &inputs,
        expected.len(),
    );
    probe.image(2, Some(&plane), &[26, 4, ID, 0, 0, 1]);
    probe.image(4, Some(&volume), &[26, 8, ID, 0, 0, 1]);
    probe.sampler(0, state());
    let got = probe.read(q, &probe.record(inputs.len() as u32));
    assert_eq!(got.len(), expected.len());
    for (i, (actual, want)) in got.into_iter().zip(expected).enumerate() {
        assert_eq!(
            actual,
            want,
            "row {} sample {} at {:?}",
            i / 4,
            i % 4,
            inputs[i / 4]
        );
    }
}
