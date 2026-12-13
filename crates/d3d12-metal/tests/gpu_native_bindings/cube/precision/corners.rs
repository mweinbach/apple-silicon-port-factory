//! A one-texel cube mip still filters across face boundaries. Exercise
//! every pair of snapped distances to a corner, including both axes.
use super::*;

// On the +Z face the distances towards +X and +Y are i/256 and j/256.
// Three taps exist. The missing fourth contributes a third to each.
// Use spatial weights only, independent of face traversal or tap order.
fn weights(i: u32, j: u32) -> [u32; 3] {
    let missing = i * j;
    [
        3 * i * (256 - j) + missing,
        3 * (256 - i) * j + missing,
        3 * (256 - i) * (256 - j) + missing,
    ]
}

const SUM: u32 = 3 * 256 * 256;

// Each channel has a one on its own axis and the smallest positive
// packed subnormal on both others. Form the integer numerator exactly.
// A nontie is at least 1/(3*2^36) from a binary32 midpoint, much more
// than the binary64 division error. A tie is exactly representable.
fn blend(w: u32, shift: u32) -> f32 {
    let units = 1u64 << shift;
    let n = u64::from(w) * units + u64::from(SUM - w);
    (n as f64 / (u64::from(SUM) * units) as f64) as f32
}

pub(super) fn run(q: &Queue, mut check: impl FnMut(&Resource, &[[f32; 5]], &[[f32; 4]])) {
    // All components in this control are exactly representable in half.
    // A corner that duplicates one face instead of sharing the diagonal
    // fails even with unlimited arithmetic precision.
    let axes = upload_with(q, |_, face, mip, _, _| match (mip, face / 2) {
        (2, 0) => 960,
        (2, 1) => 960 << 11,
        (2, 2) => 480 << 22,
        _ => u32::MAX,
    });
    let mut rays = Vec::new();
    let mut want = Vec::new();
    for p in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let [x, y, z] = p.map(|k| [0.75, 0.5, 1.][k]);
        let [r, g, b] = p.map(|k| [5. / 16., 3. / 16., 0.5][k]);
        for sx in [-x, x] {
            for sy in [-y, y] {
                for sz in [-z, z] {
                    rays.push([sx, sy, sz, 0., 1.]);
                    want.extend([[r, g, b, 1.]; 2]);
                }
            }
        }
    }
    check(&axes, &rays, &want);

    let tiny = upload_with(q, |_, face, mip, _, _| match (mip, face) {
        (2, 0) => 960 | (1 << 11) | (1 << 22),
        (2, 2) => 1 | (960 << 11) | (1 << 22),
        (2, 4) => 1 | (1 << 11) | (480 << 22),
        _ => u32::MAX,
    });
    rays.clear();
    want.clear();
    for i in 0..=128 {
        for j in 0..=128 {
            let [x, y, z] = weights(i, j);
            assert_eq!(x + y + z, SUM);
            rays.push([i as f32 / 128., j as f32 / 128., 1., 0., 1.]);
            want.extend([[blend(x, 20), blend(y, 20), blend(z, 19), 1.]; 2]);
            if rays.len() == COUNT {
                check(&tiny, &rays, &want);
                rays.clear();
                want.clear();
            }
        }
    }
    if !rays.is_empty() {
        check(&tiny, &rays, &want);
    }
}

#[test]
fn distinguish_missing_corner_taps_and_half_rounding() {
    assert_eq!(weights(96, 64), [5, 3, 8].map(|v| v * (SUM / 16)));
    assert_eq!(weights(0, 0), [0, 0, SUM]);
    assert_eq!(weights(128, 128), [SUM / 3; 3]);
    for i in 1..=128 {
        for j in 0..=128 {
            let [x, y, z] = weights(i, j);
            assert_eq!(x + y + z, SUM);
            assert_eq!(weights(j, i), [y, x, z]);
            // All positive red transfers here are normal in binary16.
            // A result rounded through half must clear the low 13 bits.
            let r = blend(x, 20);
            assert!((1. / 16384.0..1.).contains(&r));
            assert_ne!(r.to_bits() & 0x1fff, 0, "i={i} j={j}");
        }
    }
}
