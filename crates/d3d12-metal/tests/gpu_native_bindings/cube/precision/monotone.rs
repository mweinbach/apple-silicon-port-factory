//! D3D11.3 §7.18.16.3 requires a monotone result in each bilinear weight.
//! These rays select exact subtexel weights without depending on a derivative.
use super::*;

pub(super) fn run(q: &Queue, mut check: impl FnMut(&Resource, &[[f32; 5]], &[[f32; 4]])) {
    // Both a late ordinary cube and a static array lookup must give the
    // same raw words. Green and blue expose the independently varied axes.
    let checker = upload_with(q, |_, _, _, x, y| {
        let red = if x == y { 1 } else { 1185 };
        red | ((x & 1) * 960) << 11 | ((y & 1) * 480) << 22
    });
    // Codes 1 and 1185 decode to 2^-20 and 97/8. With one weight
    // fixed at half, both endpoints have this mean. Even a one-ULP
    // excursion violates monotonicity. Rounding rows first failed at 85.
    let mean = (1. / 1_048_576. + 97. / 8.) / 2.;
    for axis in 0..3 {
        let mut rays = vec![];
        let mut want = vec![];
        for i in 0..=256 {
            let t = i as f32 / 256.;
            let (ray, u, v) = match axis {
                0 => ([1., 0., 0.5 - t], t, 0.5),
                1 => ([1., 0.5 - t, 0.], 0.5, t),
                // +Z top row against +Y bottom row, in the same X order.
                _ => ([t - 0.5, 1., 1.], t, 0.5),
            };
            rays.push([ray[0], ray[1], ray[2], 0., 0.]);
            want.extend([[mean, u, v, 1.]; 2]);
        }
        check(&checker, &rays, &want);
    }

    // On the +Z/+Y seam, move from the last column center to the +X
    // corner. With the missing tap shared equally, the result is
    // ((3-2t)*(Z+Y) + 4t*X)/6. Red must decrease, even where changes
    // are smaller than one ULP. Green and blue exercise both large
    // and tiny numerators. Also run on the one-texel last mip.
    let corner = upload_with(q, |_, face, _, _, _| match face {
        4 => 1 | (1983 << 11),
        0 => 850 | (1 << 11) | (1 << 22),
        2 => 914,
        _ => 0,
    });
    for lod in [0., 1.] {
        let mut rays = vec![];
        let mut want = vec![];
        for i in 0..=128 {
            let t = f64::from(i) / 256.;
            let x = if lod == 0. { 0.5 + t } else { 2. * t };
            rays.push([x as f32, 1., 1., 0., lod]);
            // Here the dyadic numerators are exact in f64, and any
            // non-tie after division is well clear of a binary32 midpoint.
            let small = 1. / 1_048_576.;
            let r = 82. / 256. + (3. - 2. * t) * small / 6.;
            let g = ((3. - 2. * t) * 65024. + 4. * t * small) / 6.;
            let b = 4. * t * (2. * small) / 6.;
            want.extend([[r as f32, g as f32, b as f32, 1.]; 2]);
        }
        check(&corner, &rays, &want);
    }

    // Just above a tie. At distances (1, 71)/256 the weights for +Z,
    // +X and +Y are (141596, 626, 54386) / 196608. In units of 2^-36
    // red is 47558137346 / 3. Dropping the remainder of two would land
    // exactly on a halfway case and round down to 0x3e6c394c.
    let sticky = upload_with(q, |_, face, _, _, _| match face {
        4 => 850,
        0 => 9,
        _ => 0,
    });
    check(
        &sticky,
        &[[129. / 256., 199. / 256., 1., 0., 0.]],
        &[[f32::from_bits(0x3e6c394d), 0., 0., 1.]; 2],
    );

    // Every other tap, including the unused mip, contains NaNs. Each
    // positive-weight infinity must affect only its own channel.
    let specials = upload_with(q, |_, face, mip, x, y| match (face, mip, x, y) {
        (4, 1, 1, 0) => 960,
        (0, 1, 0, 0) => (1984 << 11) | (480 << 22),
        (2, 1, 1, 1) => 1984 | (960 << 11),
        _ => u32::MAX,
    });
    let inf = f32::INFINITY;
    for (x, y, color) in [
        (0.5, 0.5, [1., 0., 0., 1.]),
        (1., 0.5, [0.5, inf, 0.5, 1.]),
        (0.5, 1., [inf, 0.5, 0., 1.]),
        (1., 1., [inf, inf, 1. / 3., 1.]),
    ] {
        check(&specials, &[[x, y, 1., 0., 0.]], &[color; 2]);
    }
}
