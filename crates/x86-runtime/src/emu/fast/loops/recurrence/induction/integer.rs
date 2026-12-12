//! Wrapping sums over an independently stepping register. The final
//! ordinary iteration is responsible for all temporary registers.

use super::sum_shifted;

fn series(n: u32, x: u64, d: u64) -> u64 {
    let n = u64::from(n);
    x.wrapping_mul(n)
        .wrapping_add(d.wrapping_mul(n * n.saturating_sub(1) / 2))
}

/// The high field moves down by k. After subtracting the carries out
/// of the input width, shift the other field around into the freed bits.
pub(super) fn rotate(n: u32, x: u64, d: u64, width: u32, k: u32) -> u64 {
    let sum = series(n, x, d);
    if k == 0 {
        return sum;
    }
    let shifted = |s| sum_shifted(n, x.into(), d.into(), s);
    shifted(k).wrapping_add(sum.wrapping_sub(shifted(width)) << (width - k))
}

/// Sum a transform whose only changing input is the low log2(period)
/// bits. A non-coprime increment shortens the cycle further.
#[inline]
pub(super) fn cyclic(n: u32, mut x: u64, d: u64, period: u32, f: impl Fn(u64) -> u64) -> u64 {
    let len = period >> d.trailing_zeros().min(period.trailing_zeros());
    let tail = n & (len - 1);
    let mut prefix = 0u64;
    for _ in 0..tail {
        prefix = prefix.wrapping_add(f(x));
        x = x.wrapping_add(d);
    }
    if n < len {
        return prefix;
    }
    let mut cycle = prefix;
    for _ in tail..len {
        cycle = cycle.wrapping_add(f(x));
        x = x.wrapping_add(d);
    }
    prefix.wrapping_add(cycle.wrapping_mul(u64::from(n / len)))
}

/// Only the position of the lowest set bit is needed. Factor out the
/// shared zeros. An odd step has an inverse modulo every power of two,
/// so its remaining valuations equal those of consecutive integers.
pub(super) fn trailing(n: u32, x: u64, d: u64, width: u32, count_zeros: bool) -> u64 {
    let z = d.trailing_zeros().min(width);
    let first = x.trailing_zeros().min(width);
    if first < z || z == width {
        let v = if count_zeros {
            u64::from(first)
        } else {
            1u64.checked_shl(first).unwrap_or(0)
        };
        return u64::from(n).wrapping_mul(v);
    }
    let odd = d >> z;
    // For odd d, d*d = 1 mod 8. Each Newton step doubles the
    // number of correct bits. Five iterations cover all 64 bits.
    let mut inv = odd;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u64.wrapping_sub(odd.wrapping_mul(inv)));
    }
    let bits = width - z;
    let mask = u64::MAX >> (64 - bits);
    let before = (x >> z).wrapping_mul(inv).wrapping_sub(1) & mask;
    let end = u128::from(before) + u128::from(n);
    if count_zeros {
        // For v != 0, tz(v) = 1 + pop(v - 1) - pop(v). At zero
        // the guest returns the width, one less than that identity.
        let zeros = (end >> bits) as u64;
        return u64::from(n) * u64::from(z + 1) + u64::from(before.count_ones())
            - u64::from(((end as u64) & mask).count_ones())
            - zeros;
    }
    // The difference between successive counts of multiples of 2^j
    // counts inputs whose first one is exactly at j. Zero adds nothing.
    let mut total = 0u64;
    let mut remaining = u64::from(n);
    for j in 0..bits {
        let next = ((end >> (j + 1)) - (u128::from(before) >> (j + 1))) as u64;
        total = total.wrapping_add((remaining - next) << (j + z));
        remaining = next;
        if remaining == 0 {
            break;
        }
    }
    total
}

pub(super) fn reset_lowest(n: u32, x: u64, d: u64, width: u32) -> u64 {
    series(n, x, d).wrapping_sub(trailing(n, x, d, width, false))
}

/// Only the high half needs a full multiplication each iteration.
/// The low halves form an independent wrapping progression even across
/// a carry out of the source.
pub(super) fn products(n: u32, mut x: u64, d: u64, arg: u64) -> u64 {
    let mut low = x.wrapping_mul(arg);
    let step = d.wrapping_mul(arg);
    let mut sum = 0u64;
    for _ in 0..n {
        let high = ((u128::from(x) * u128::from(arg)) >> 64) as u64;
        sum = sum.wrapping_add(high ^ low);
        x = x.wrapping_add(d);
        low = low.wrapping_add(step);
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_progressions_include_wrap_zero_and_repeated_periods() {
        let mut seed = 0xfb8e_2235_b788_5651u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for width in [32, 64] {
            let mask = u64::MAX >> (64 - width);
            for shift in 0..=width {
                for (i, n) in [0, 1, 2, 63, 64, 127, 255, 256, 257, 1025, 2079, 4097]
                    .into_iter()
                    .enumerate()
                {
                    let d = if shift == width {
                        0
                    } else {
                        ((random() | 1) << shift) & mask
                    };
                    let x = match i % 5 {
                        0 => 0,
                        1 => mask,
                        2 => random() & mask,
                        3 => d.wrapping_mul(random()) & mask,
                        _ => d.wrapping_mul((u64::from(n) / 2).wrapping_neg()) & mask,
                    };
                    let k = shift % width;
                    let mult = random();
                    let mut want = [0u64; 6];
                    let mut v = x;
                    for _ in 0..n {
                        let p = u128::from(v) * u128::from(mult);
                        let additions = [
                            u64::from(v.trailing_zeros().min(width)),
                            v & v.wrapping_neg(),
                            v & v.wrapping_sub(1),
                            if width == 64 {
                                v.rotate_right(k)
                            } else {
                                u64::from((v as u32).rotate_right(k))
                            },
                            mult >> (v & (width - 1) as u64),
                            (p >> 64) as u64 ^ (p as u64),
                        ];
                        for (out, contribution) in want.iter_mut().zip(additions) {
                            *out = out.wrapping_add(contribution) & mask;
                        }
                        v = v.wrapping_add(d) & mask;
                    }
                    let got = [
                        trailing(n, x, d, width, true),
                        trailing(n, x, d, width, false),
                        reset_lowest(n, x, d, width),
                        rotate(n, x, d, width, k),
                        cyclic(n, x, d, width, |v| mult >> (v & (width - 1) as u64)),
                        if width == 64 {
                            products(n, x, d, mult)
                        } else {
                            want[5]
                        },
                    ]
                    .map(|v| v & mask);
                    assert_eq!(got, want, "width={width}, n={n}, x={x:x}, d={d:x}, k={k}");
                }
            }
        }
    }
}
