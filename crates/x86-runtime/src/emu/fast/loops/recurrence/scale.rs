//! Exact fixed-point steps for a normal input scaled by 1 ± 2^-k.
//! Both signs of the input are permitted. Stay strictly inside one
//! binade and use nearest-even. A rejected window publishes no bits.

use super::WINDOW;

// Over at most 256 steps with k >= 10 even the larger growth factor
// (1024/1023) grows a significand by less than 1.29. At most half a
// unit per rounding adds less than 166 more units. Including the bias,
// the numerator stays below 2^(frac + 2) for both precisions.
pub(in crate::emu) const MIN_SHIFT: u32 = 10;
const _: () = assert!(WINDOW <= 256);

/// Number of significant bits plus one bounds the biased numerator.
/// Its product with a reciprocal error smaller than 2^(64 - bits)
/// cannot reach 2^64.
pub(in crate::emu) const fn reciprocal_bits(frac: u32) -> u32 {
    64 - (frac + 2)
}

pub(in crate::emu::fast::loops) fn window(
    x: u64,
    y: u64,
    double: bool,
    divide: bool,
    mxcsr: u32,
) -> Option<u64> {
    if mxcsr & (3 << 13) != 0 {
        return None;
    }
    let (frac, bias) = if double { (52, 1023u64) } else { (23, 127u64) };
    let unit = 1u64 << frac;
    let one = bias << frac;
    let exponent = (x >> frac) & (2 * bias + 1);
    if exponent == 0 || exponent == 2 * bias + 1 {
        return None;
    }
    let below = y < one;
    let distance = y.abs_diff(one);
    if !distance.is_power_of_two() {
        return None;
    }
    // Encodings below 1 have one extra bit of relative precision.
    let k = (frac + u32::from(below)).checked_sub(distance.trailing_zeros())?;
    if k < MIN_SHIFT {
        return None;
    }
    let mantissa = (x & (unit - 1)) | unit;

    // M*(1 ± 1/P) = M ± M/P. M/(1 ± 1/P) = M ∓ M/(P ± 1).
    // Keep half the denominator added throughout, so one quotient
    // gives the nearest magnitude of the adjustment at each step.
    let p = 1u64 << k;
    let den = if !divide {
        p
    } else if below {
        p - 1
    } else {
        p + 1
    };
    let half = den / 2;
    let mut s = mantissa + half;
    if divide {
        // den is odd, so there are no ties. With r = ceil(2^64/den)
        // and e = den*r - 2^64, floor(s*r/2^64) equals floor(s/den)
        // whenever s*e < 2^64, even one unit before a quotient change.
        let r = u64::MAX / den + 1;
        if r.wrapping_mul(den) >> reciprocal_bits(frac) != 0 {
            return None;
        }
        let q = |s: u64| ((u128::from(s) * u128::from(r)) >> 64) as u64;
        if below {
            for _ in 0..WINDOW {
                s += q(s);
            }
        } else {
            for _ in 0..WINDOW {
                s -= q(s);
            }
        }
    } else {
        // A zero remainder of the biased value means an exact tie.
        // Replay the full window using the original FP path in that case.
        let mut tie = false;
        if below {
            for _ in 0..WINDOW {
                tie |= s & (p - 1) == 0;
                s -= s >> k;
            }
        } else {
            for _ in 0..WINDOW {
                tie |= s & (p - 1) == 0;
                s += s >> k;
            }
        }
        if tie {
            return None;
        }
    }
    // The sequence is monotone. Exclude the lower endpoint too,
    // because spacing on its lower side is different.
    let end = s - half;
    (end > unit && end < 2 * unit).then(|| x - mantissa + end)
}
