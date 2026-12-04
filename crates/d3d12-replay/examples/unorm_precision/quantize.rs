//! Independent CPU check of a Metal store. Never use this model as a tolerance.

const SCALE: [f64; 4] = [1023., 1023., 1023., 3.];

fn rgba(pixel: &[u8]) -> [f32; 4] {
    std::array::from_fn(|i| f32::from_le_bytes(pixel[4 * i..4 * i + 4].try_into().unwrap()))
}

fn scaled(x: f32, channel: usize) -> f64 {
    // A binary32 significand times a ten-bit integer fits exactly in binary64.
    // Scaling in binary32 can introduce a false tie before integer rounding.
    f64::from(x.clamp(0., 1.)) * SCALE[channel]
}

fn pack(pixel: [f32; 4]) -> u32 {
    let mut word = 0;
    for (i, x) in pixel.into_iter().enumerate() {
        // For 1023 and 3, the only exact half-step at a binary input
        // is x = 0.5. Both upper codes are even.
        word |= (scaled(x, i).round() as u32) << (10 * i);
    }
    word
}

/// A changed view is only a useful probe if *every* observed value accounts
/// for its own original packed output. Reject unwritten NaN sentinels too.
pub(crate) fn check(label: &str, packed: &[u8], wide: &[u8]) -> Result<(), String> {
    if packed.is_empty() || !packed.len().is_multiple_of(4) || packed.len().checked_mul(4) != Some(wide.len())
    {
        return Err(format!("{label} image sizes do not describe matching complete texels"));
    }
    for (i, (word, pixel)) in packed.chunks_exact(4).zip(wide.chunks_exact(16)).enumerate() {
        let value = rgba(pixel);
        if !value.iter().all(|x| x.is_finite()) {
            return Err(format!("{label} texel {i} is unwritten or nonfinite {value:?}"));
        }
        let expected = u32::from_le_bytes(word.try_into().unwrap());
        let got = pack(value);
        if got != expected {
            return Err(format!(
                "{label} texel {i} repacks to {got:#010x}, observed {expected:#010x}. Inconclusive probe"
            ));
        }
    }
    Ok(())
}

// Count adjacent finite floats, treating both signs of zero as one value.
fn rank(x: f32) -> i32 {
    let magnitude = x.abs().to_bits() as i32;
    if x.is_sign_negative() {
        -magnitude
    } else {
        magnitude
    }
}

/// Both complete images have passed check() against their respective stores.
pub(crate) fn report(width: usize, height: usize, recorded: &[u8], native: &[u8]) -> String {
    use std::fmt::Write;

    let mut lines = String::new();
    let mut floats = [0usize; 4];
    let mut codes = [0usize; 4];
    let mut shown = 0;
    for (i, (a, b)) in recorded.chunks_exact(16).zip(native.chunks_exact(16)).enumerate() {
        for (c, (x, y)) in rgba(a).into_iter().zip(rgba(b)).enumerate() {
            if x.to_bits() == y.to_bits() {
                continue;
            }
            floats[c] += 1;
            let (sx, sy) = (scaled(x, c), scaled(y, c));
            if sx.round() == sy.round() {
                continue;
            }
            codes[c] += 1;
            if shown < 32 {
                let xyz = [i % width, i / width % height, i / width / height];
                writeln!(
                    lines,
                    "texel={xyz:?} {} code={}->{} bits={:#010x}->{:#010x} steps={} scaled={sx:.10}->{sy:.10}",
                    ["R", "G", "B", "A"][c],
                    sx.round(),
                    sy.round(),
                    x.to_bits(),
                    y.to_bits(),
                    rank(x).abs_diff(rank(y))
                )
                .unwrap();
                shown += 1;
            }
        }
    }
    writeln!(lines, "RGBA differences by float bits={floats:?} by packed codes={codes:?} shown={shown}")
        .unwrap();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(pixel: [f32; 4]) -> Vec<u8> {
        pixel.into_iter().flat_map(f32::to_le_bytes).collect()
    }

    #[test]
    fn authored_multiply_add_crosses_a_cut_before_the_same_store() {
        let d = 2f32.powi(-13);
        let (a, b) = (1. + d, 1. - d);
        let split = a * b - 1.;
        let fused = a.mul_add(b, -1.);
        assert_eq!(split, 0.);
        assert_eq!(fused, -2f32.powi(-26));
        let encode = |x| x * 1024. + (0.5 + 2f32.powi(-17));
        assert_eq!(
            pack([encode(split), encode(fused), 0.25, 0.5]),
            512 | (511 << 10) | (256 << 20) | (2 << 30)
        );
    }

    #[test]
    fn distinguish_real_and_rounded_ties_across_the_entire_format() {
        for (c, scale) in SCALE.into_iter().enumerate() {
            for lower in 0..scale as u32 {
                let cut = (f64::from(lower) + 0.5) / scale;
                let near = cut as f32;
                for x in [near.next_down(), near, near.next_up()] {
                    let mut p = [0.; 4];
                    p[c] = x;
                    let want = lower + u32::from(f64::from(x) >= cut);
                    assert_eq!(pack(p), want << (10 * c), "channel {c}, cut {cut}, x={x}");
                }
            }
        }
        let below = f32::from_bits(0x3ac0_300c);
        assert_eq!(below * 1023., 1.5);
        assert_eq!(pack([below, -1., 2., 0.5]), 1 | (1023 << 20) | (2 << 30));
    }

    #[test]
    fn reject_partial_nonfinite_and_inconsistent_probes() {
        let black = [0; 4];
        assert!(check("test", &black, &[0; 16]).is_ok());
        for bad in [vec![], vec![0; 17], vec![255; 16], bytes([f32::INFINITY; 4]), bytes([1.; 4])] {
            assert!(check("test", &black, &bad).is_err());
        }
        assert!(check("test", &[], &[]).is_err());
    }

    #[test]
    fn locate_a_code_change_and_count_hidden_float_changes_separately() {
        assert_eq!(rank(-f32::from_bits(1)).abs_diff(rank(f32::from_bits(1))), 2);
        let a = vec![0; 12 * 16];
        let mut b = a.clone();
        b[11 * 16..].copy_from_slice(&bytes([0., -0., 0.5, 0.]));
        let text = report(3, 2, &a, &b);
        assert!(text.contains("[2, 1, 1] B code=0->512"));
        assert!(text.contains("bits=[0, 1, 1, 0] by packed codes=[0, 0, 1, 0]"));
    }
}
