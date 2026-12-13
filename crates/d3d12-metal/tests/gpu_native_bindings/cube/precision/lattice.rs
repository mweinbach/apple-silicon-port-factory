//! Pin both sides of the binary32 plane and u32 corner limits with the
//! original SRV, dynamic sampler and an independently lowered array view.
use super::*;

const UNIT: f32 = 1. / (1 << 20) as f32;

// The first three entries are +Z, +X and +Y for a unit mip. For the
// interior of the two-texel mip use a row-major quad on +Z.
fn taps(corner: bool, wide: bool) -> [u32; 4] {
    if corner {
        let high = if wide { 32512 } else { 16256 };
        [high, 64, high, 0]
    } else {
        [119, 0, 372, if wide { 79872 } else { 39936 }]
    }
}

// In units of the smallest red subnormal, form ordinary bilinear weights
// before distributing the missing tap. These numerators fit in 34 bits.
// Nonties after division by three stay at least a third of a unit in
// this numerator from the nearest integer midpoint when the spacing is
// integral. Finer dyadic spacings have the same bound in their own units.
fn red(t: [u32; 4], i: u32, j: u32, corner: bool) -> f32 {
    let [a, b, c, d] = t.map(u64::from);
    let (u, v) = (u64::from(i), u64::from(j));
    let quad = a * (256 - u) * (256 - v) + b * u * (256 - v) + c * (256 - u) * v + d * u * v;
    let (n, den) = if corner {
        assert_eq!(d, 0);
        (3 * quad + (a + b + c) * u * v, 3u64 << 36)
    } else {
        (quad, 1u64 << 36)
    };
    (n as f64 / den as f64) as f32
}

pub(super) fn run(q: &Queue, mut check: impl FnMut(&Resource, &[[f32; 5]], &[[f32; 4]])) {
    for wide in [false, true] {
        let quad = taps(false, wide);
        let tri = taps(true, wide);
        let r = upload_with(q, |_, face, mip, x, y| {
            let units = match (mip, face) {
                (1, 4) => quad[(x + 2 * y) as usize],
                (2, 4) => tri[0],
                (2, 0) => tri[1],
                (2, 2) => tri[2],
                _ => return u32::MAX,
            };
            packed([units as f32 * UNIT, 0., 1., 1.])
        });
        let mut rays = Vec::new();
        let mut want = Vec::new();
        for i in 0..256 {
            // Cross both full rows with complementary fractions. The
            // two-texel case includes i=251, j=93 at the wider limit.
            let j = (344 - i) & 255;
            rays.push([i as f32 / 256. - 0.5, 0.5 - j as f32 / 256., 1., 0., 0.]);
            want.extend([[red(quad, i, j, false), 0., 1., 1.]; 2]);
        }
        check(&r, &rays, &want);
        rays.clear();
        want.clear();
        for i in 0..=128 {
            for j in [i, 128 - i] {
                rays.push([i as f32 / 128., j as f32 / 128., 1., 0., 1.]);
                want.extend([[red(tri, i, j, true), 0., 1., 1.]; 2]);
            }
        }
        check(&r, &rays, &want);
    }
}

#[test]
fn reject_an_extra_exponent_in_the_plane_and_corner() {
    let quad = taps(false, true);
    let [a, b, c, d] = quad.map(|t| t as f32 * UNIT);
    let lo = (b - a).mul_add(251. / 256., a);
    let hi = (d - c).mul_add(251. / 256., c);
    assert_eq!((hi - lo).mul_add(93. / 256., lo).to_bits(), 0x3cde4acc);
    assert_eq!(red(quad, 251, 93, false).to_bits(), 0x3cde4acd);
    let corner = taps(true, true);
    let n = 32512u64 * (3 * 65536 - 766) + 64 * 766;
    assert!(n > u64::from(u32::MAX));
    assert_eq!(red(corner, 1, 1, true).to_bits(), 0x3cfd0329);
    assert_eq!(
        (f64::from(n as u32) / (3u64 << 36) as f64) as f32,
        f32::from_bits(0x3c24b0fd)
    );
}
