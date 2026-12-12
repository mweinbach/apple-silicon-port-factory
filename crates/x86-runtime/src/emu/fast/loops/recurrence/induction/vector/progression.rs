//! Sums of subfields of packed arithmetic progressions. The induction
//! step, input to the transform and final accumulator can all have
//! different lane widths.

use super::super::sum_shifted;
use crate::emu::fast::loops::recurrence::packed::add_scaled;

pub(super) struct Progression {
    a: u128,
    d: u128,
    size: u8,
    n: u32,
}

impl Progression {
    pub(super) fn new(x: &mut u128, d: u128, size: u8, n: u32) -> Self {
        let a = *x;
        *x = add_scaled(size, a, d, n.into());
        Self { a, d, size, n }
    }

    /// Sum `bits` at `pos` from each value, modulo the consumer width.
    /// If an input spans multiple step lanes, add their contributions
    /// independently. A carry in the *sum* may still cross that boundary.
    fn field(&self, pos: u32, bits: u32, signed: bool) -> u64 {
        let step_bits = 8 << self.size;
        let piece = bits.min(step_bits);
        let mask = (1u128 << step_bits) - 1;
        let mut value = 0u64;
        for offset in (0..bits).step_by(piece as usize) {
            let p = pos + offset;
            let base = p & !(step_bits - 1);
            let start = p - base;
            let a = (self.a >> base) & mask;
            let d = (self.d >> base) & mask;
            let mut term = sum_shifted(self.n, a, d, start);
            // A full-width unsigned field wraps in the sum itself. A
            // narrower field needs its own carries subtracted. Adding
            // half the range to the quotient numerator sign-extends
            // the top piece without truncating the original sequence.
            if signed || offset + piece < bits {
                let bias = if signed && offset + piece == bits {
                    1 << (start + piece - 1)
                } else {
                    0
                };
                let wraps = sum_shifted(self.n, a + bias, d, start + piece);
                term = term.wrapping_sub(wraps << piece);
            }
            value = value.wrapping_add(term << offset);
        }
        value
    }

    pub(super) fn lanes(&self, size: u8) -> u128 {
        if size == self.size {
            let n = u64::from(self.n);
            let first = add_scaled(size, 0, self.a, n);
            return add_scaled(size, first, self.d, n * n.saturating_sub(1) / 2);
        }
        let bits = 8 << size;
        let mask = (1u128 << bits) - 1;
        let mut total = 0;
        for pos in (0..128).step_by(bits as usize) {
            total |= (u128::from(self.field(pos, bits, false)) & mask) << pos;
        }
        total
    }

    pub(super) fn dot_pairs(&self, b: u128) -> u128 {
        let mut total = 0;
        for i in 0..4 {
            let product = |pos| {
                let sum = self.field(pos, 16, true) as u32;
                let coeff = (b >> pos) as i16 as u32;
                sum.wrapping_mul(coeff)
            };
            let pair = product(i * 32).wrapping_add(product(i * 32 + 16));
            total |= u128::from(pair) << (i * 32);
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emu::simd_kernels as sk;

    #[test]
    fn subfields_match_iterative_adds_in_both_width_directions() {
        let mut random = 0xab27_192f_f639_2b1a_14df_91c9_bbef_b1d7u128;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random
        };
        for step in 0..4 {
            for n in [0, 1, 2, 19, 255, 1023, 1024, 1025, 1789, 4096, 65534] {
                for (a, d) in [
                    (u128::MAX, u128::MAX),
                    (0, u128::MAX / 255),
                    (u128::MAX / 65535 * 0x8000, 0),
                    (1 << 127, 0x8000_8000_8000_8000_8000_8000_8000_8000),
                    (next(), next()),
                    (next(), next()),
                ] {
                    let b = next();
                    let mut expected = [0; 5];
                    let mut curr = a;
                    for _ in 0..n {
                        expected[0] = sk::paddb(expected[0], curr);
                        expected[1] = sk::paddw(expected[1], curr);
                        expected[2] = sk::paddd(expected[2], curr);
                        expected[3] = sk::paddq(expected[3], curr);
                        expected[4] = sk::paddd(expected[4], sk::pmaddwd(curr, b));
                        curr = match step {
                            0 => sk::paddb(curr, d),
                            1 => sk::paddw(curr, d),
                            2 => sk::paddd(curr, d),
                            _ => sk::paddq(curr, d),
                        };
                    }
                    let mut index = a;
                    let p = Progression::new(&mut index, d, step, n);
                    assert_eq!(index, curr);
                    let got = [
                        p.lanes(0),
                        p.lanes(1),
                        p.lanes(2),
                        p.lanes(3),
                        p.dot_pairs(b),
                    ];
                    assert_eq!(got, expected, "step={step}, n={n}, a={a:x}, d={d:x}");
                }
            }
        }
    }
}
