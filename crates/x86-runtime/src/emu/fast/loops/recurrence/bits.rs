//! A projection of a unit-stride unsigned counter, followed by a wrapping
//! add or subtract. The original last iteration publishes all temporaries.
//! In particular, widening a 32-bit result *after* summing it is invalid,
//! so the transform and the consuming ALU instruction must agree on width.

use super::*;

#[derive(Clone, Copy, Debug)]
pub(in crate::emu) enum Transform {
    AndNot { invert_count: bool },
    Tzcnt,
    Blsr,
    Blsmsk,
    Blsi,
    Bextr,
    Bzhi,
    Shlx,
    Shrx,
    Sarx,
    Rorx(u32),
    Pdep,
    Pext,
    MulXor,
}

pub(in crate::emu) struct Bits {
    pub transform: Transform,
    pub dst: u8,
    pub arg: u8,
    pub wide: bool,
    pub subtract: bool,
    pub(super) expr: Box<[FastOp]>,
}

impl Bits {
    pub(super) fn parse(expr: &[FastOp], counter: u8) -> Option<Self> {
        use Transform::*;
        let (last, inputs) = expr.split_last()?;
        let first = inputs.first()?;
        let dst = last.r0;
        let tmp = first.r0;
        if !matches!(first.w, 32 | 64)
            || last.w != first.w
            || last.kind != K_ALU_RR
            || !matches!(last.x, A_ADD | A_SUB)
            || !writable(dst)
            || !writable(tmp)
            || tmp == dst
            || counter == tmp
            || counter == dst
        {
            return None;
        }
        let aux = first.imm as u8;
        let src = first.r1;
        let (transform, arg) = match (first.kind, first.x) {
            (K_TZCNT_RR, _) if src == counter => (Tzcnt, None),
            (K_BMI_RR, 0) if aux == counter => (AndNot { invert_count: true }, Some(src)),
            (K_BMI_RR, 0) if src == counter => (
                AndNot {
                    invert_count: false,
                },
                Some(aux),
            ),
            (K_BMI_RR, 1) if src == counter => (Shlx, Some(aux)),
            (K_BMI_RR, 2) if src == counter => (Shrx, Some(aux)),
            (K_BMI_RR, 3) if src == counter => (Sarx, Some(aux)),
            (K_BMI_RR, 4) if src == counter => (Rorx(first.imm as u32 % u32::from(first.w)), None),
            (K_BMI_RR, 5) if src == counter => (Blsr, None),
            (K_BMI_RR, 6) if src == counter => (Blsmsk, None),
            (K_BMI_RR, 7) if src == counter => (Blsi, None),
            (K_BMI_RR, 8) if src == counter => (Bzhi, Some(aux)),
            (K_BMI_RR, 9) if aux == counter => (Bextr, Some(src)),
            (K_BIT_EXT, 0) if aux == counter => (Pdep, Some(src)),
            (K_BIT_EXT, 1) if aux == counter => (Pext, Some(src)),
            (K_BMI_RR, 10) if aux == counter => {
                let [_, mix] = inputs else { return None };
                if !writable(src)
                    || [dst, tmp, counter, 2].contains(&src)
                    || mix.kind != K_ALU_RR
                    || mix.x != A_XOR
                    || mix.w != first.w
                    || !((mix.r0 == tmp && mix.r1 == src) || (mix.r0 == src && mix.r1 == tmp))
                {
                    return None;
                }
                (MulXor, Some(2))
            }
            _ => return None,
        };
        if inputs.len() != 1 + usize::from(matches!(transform, MulXor))
            || last.r1 != inputs.last()?.r0
            || arg.is_some_and(|r| r >= 16 || [tmp, dst, counter].contains(&r))
        {
            return None;
        }
        Some(Self {
            transform,
            dst,
            arg: arg.unwrap_or(0),
            wide: first.w == 64,
            subtract: last.x == A_SUB,
            expr: expr.into(),
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.expr)
    }

    pub(super) fn run(&self, cpu: &mut Cpu, count: Count, mut trips: u32) {
        let reg = count.reg as usize;
        let original = cpu.gpr[reg];
        let once = |cpu: &mut Cpu| {
            for o in &self.expr {
                let fx = unsafe { exec(cpu, o) };
                debug_assert!(matches!(fx, Fx::Done));
            }
        };
        // A 64-bit read can see the original high half until the first
        // 32-bit countdown zero-extends it. Peel this iteration explicitly,
        // also when decrementing 0 wraps to 32 (rather than 64) ones.
        if self.wide && count.width == 32 && (original >> 32 != 0 || original == 0) {
            once(cpu);
            trips -= 1;
            if trips == 0 {
                return;
            }
            cpu.gpr[reg] = u64::from((original as u32).wrapping_sub(1));
        }
        if trips > 1 {
            let w = if self.wide { 64 } else { 32 };
            let start = cpu.rget(count.reg, w);
            let arg = cpu.rget(self.arg, w);
            let n = u64::from(trips - 1);
            let sum = self.transform.sum(start, arg, n, w);
            let a = cpu.gpr[self.dst as usize];
            cpu.rset(
                self.dst,
                w,
                if self.subtract {
                    a.wrapping_sub(sum)
                } else {
                    a.wrapping_add(sum)
                },
            );
            let next = cpu.gpr[reg].wrapping_sub(n);
            cpu.gpr[reg] = if count.width == 64 {
                next
            } else {
                next as u32 as u64
            };
        }
        once(cpu);
        // Count::finish derives the penultimate value and flags from the
        // *original* entry state, including the zero-to-MAX wrap.
        cpu.gpr[reg] = original;
    }
}

/// For a one-hot mask q, every 2q values contain q ones. Compute the
/// contribution of the incomplete period as well. A 65th bit lets the
/// caller count a range that crosses zero without a special case.
fn ones_before(end: u128, q: u64) -> u128 {
    let bit = u128::from(q);
    ((end >> 1) & !(bit - 1)) + if end & bit != 0 { end & (bit - 1) } else { 0 }
}

/// Sum of x & -x over 1..=end. Exactly ceil(end/2) values contribute
/// one. Remove those, halve the others, and double their weight.
fn low_sum(mut end: u64) -> u64 {
    let mut weight = 1u64;
    let mut total = 0u64;
    while end != 0 {
        total = total.wrapping_add(((end >> 1) + (end & 1)).wrapping_mul(weight));
        end >>= 1;
        weight <<= 1;
    }
    total
}

/// Sum XORs of the halves of n full products. There is no counter
/// wrap in this interval. Split groups of eight into four descending
/// 128-bit NEON products and two scalar pairs. All sums wrap modulo
/// 2^64. Each vector step subtracts 8 * arg including the low borrow.
fn multiply_sum(mut c: u64, arg: u64, n: u64) -> u64 {
    use core::arch::aarch64::*;
    let stop = c - n;
    let k = u128::from(arg);
    let mix = |p: u128| (p as u64) ^ (p >> 64) as u64;
    let mut sum = 0u64;
    if n >= 8 {
        // SAFETY: this module only builds for AArch64. These intrinsics
        // require baseline NEON and operate exclusively on register data.
        unsafe {
            let mut lo = [vdupq_n_u64(0); 2];
            let mut hi = lo;
            let step_lo = vdupq_n_u64(arg << 3);
            let step_hi = vdupq_n_u64(arg >> 61);
            let mut packed = vdupq_n_u64(0);
            for i in 0..2 {
                let a = k * u128::from(c - 2 * i as u64);
                let b = a - k;
                lo[i] = vcombine_u64(vcreate_u64(a as u64), vcreate_u64(b as u64));
                hi[i] = vcombine_u64(vcreate_u64((a >> 64) as u64), vcreate_u64((b >> 64) as u64));
            }
            while c - stop >= 8 {
                for i in 0..2 {
                    packed = vaddq_u64(packed, veorq_u64(lo[i], hi[i]));
                    let borrow = vcgtq_u64(step_lo, lo[i]);
                    lo[i] = vsubq_u64(lo[i], step_lo);
                    hi[i] = vaddq_u64(vsubq_u64(hi[i], step_hi), borrow);
                }
                for offset in [4, 6] {
                    let p = k * u128::from(c - offset);
                    sum = sum.wrapping_add(mix(p)).wrapping_add(mix(p - k));
                }
                c -= 8;
            }
            sum = sum.wrapping_add(vaddvq_u64(packed));
        }
    }
    while c > stop {
        sum = sum.wrapping_add(mix(k * u128::from(c)));
        c -= 1;
    }
    sum
}

impl Transform {
    fn sum(self, start: u64, arg: u64, n: u64, width: u8) -> u64 {
        use Transform::*;
        let w = u32::from(width);
        let mask = u64::MAX >> (64 - w);
        let before = start.wrapping_sub(n) & mask;
        let end = (1u128 << 64) + u128::from(start) + 1;
        let ones = |bit| (ones_before(end, bit) - ones_before(end - u128::from(n), bit)) as u64;
        let mut sum = 0u64;
        match self {
            Tzcnt => {
                // Sum v2(i) using popcount(i - 1) - popcount(i) + 1.
                // At zero, TZCNT returns the width itself.
                sum = n + u64::from(before.count_ones())
                    - u64::from(start.count_ones())
                    - u64::from(start < n);
            }
            Blsi | Blsr | Blsmsk => {
                // The full-period low-bit sum is width * 2^(width - 1),
                // zero modulo either supported width.
                let low = low_sum(start).wrapping_sub(low_sum(before));
                sum = match self {
                    Blsi => low,
                    Blsr => n
                        .wrapping_mul(start)
                        .wrapping_sub(n * (n - 1) / 2)
                        .wrapping_sub(low),
                    _ => low.wrapping_mul(2).wrapping_sub(n),
                };
            }
            AndNot { .. } | Pext | Pdep | Bextr | Rorx(_) => {
                let mut sparse = match self {
                    Bextr => {
                        let shift = (arg & 255) as u32;
                        let len = ((arg >> 8) & 255) as u32;
                        if shift >= w || len == 0 {
                            return 0;
                        }
                        (mask >> (w - len.min(w))) << shift & mask
                    }
                    AndNot {
                        invert_count: false,
                    } => !arg & mask,
                    Rorx(_) => mask,
                    _ => arg,
                };
                let mut dense = 1u64;
                while sparse != 0 {
                    let bit = sparse & sparse.wrapping_neg();
                    let (src, dst) = match self {
                        Pdep => (dense, bit),
                        Pext | Bextr => (bit, dense),
                        Rorx(r) if width == 32 => (bit, (bit as u32).rotate_right(r) as u64),
                        Rorx(r) => (bit, bit.rotate_right(r)),
                        _ => (bit, bit),
                    };
                    sum = sum.wrapping_add(ones(src).wrapping_mul(dst));
                    sparse &= sparse - 1;
                    dense <<= 1;
                }
                if matches!(self, AndNot { invert_count: true }) {
                    sum = arg.wrapping_mul(n).wrapping_sub(sum);
                }
            }
            Bzhi => {
                // Count the wrap at index 0, including when the last
                // two partial periods straddle the register boundary.
                let cycles = (n + (before & 255)) >> 8;
                sum = bzhi_prefix(arg, 255)
                    .wrapping_mul(cycles)
                    .wrapping_add(bzhi_prefix(arg, start & 255))
                    .wrapping_sub(bzhi_prefix(arg, before & 255));
            }
            Shlx | Shrx | Sarx => {
                let period = u64::from(width);
                // The sum of all logical right shifts is 2*x - popcount(x).
                // Sign extension adds two modulo the operand width.
                let cycle = match self {
                    Shlx => arg.wrapping_neg(),
                    _ => arg
                        .wrapping_mul(2)
                        .wrapping_sub(u64::from(arg.count_ones()))
                        .wrapping_add(if matches!(self, Sarx) && arg >> (w - 1) != 0 {
                            2
                        } else {
                            0
                        }),
                };
                sum = cycle.wrapping_mul(n / period);
                for i in 0..n % period {
                    let j = (start.wrapping_sub(i) & (period - 1)) as u32;
                    sum = sum.wrapping_add(match self {
                        Shlx => arg << j,
                        Shrx => arg >> j,
                        Sarx if width == 64 => ((arg as i64) >> j) as u64,
                        Sarx => ((arg as i32) >> j) as u32 as u64,
                        _ => unreachable!(),
                    });
                }
            }
            MulXor if width == 64 && start >= n => sum = multiply_sum(start, arg, n),
            MulXor => {
                for i in 0..n {
                    let product = u128::from(start.wrapping_sub(i) & mask) * u128::from(arg);
                    sum = sum.wrapping_add((product ^ (product >> w)) as u64);
                }
            }
        }
        sum & mask
    }
}

/// Position i survives exactly 255-i of the 256 possible BZHI indices.
/// Each mask selects positions whose index has its kth bit set.
pub(in crate::emu) const INDEX_MASKS: [u64; 6] = [
    0xaaaa_aaaa_aaaa_aaaa,
    0xcccc_cccc_cccc_cccc,
    0xf0f0_f0f0_f0f0_f0f0,
    0xff00_ff00_ff00_ff00,
    0xffff_0000_ffff_0000,
    0xffff_ffff_0000_0000,
];

/// Sum BZHI(arg, j) for 0 <= j <= r. Only bits below r survive,
/// each for exactly r minus its position in the word.
fn bzhi_prefix(arg: u64, r: u64) -> u64 {
    let arg = arg & !u64::MAX.checked_shl(r as u32).unwrap_or(0);
    let mut result = arg.wrapping_mul(r);
    for (k, mask) in INDEX_MASKS.iter().enumerate() {
        result = result.wrapping_sub((arg & mask) << k);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bzhi_prefix_differences_match_every_pair_of_low_byte_endpoints() {
        for width in [32, 64] {
            let mask = u64::MAX >> (64 - width);
            for word in [0, 1, u64::MAX, 0x8000_0000_8000_0001, 0x8f51_46ef_94ba_d113] {
                let arg = word & mask;
                for start in 0..256u64 {
                    let mut expected = 0u64;
                    for n in 1..=513 {
                        let index = (start.wrapping_sub(n - 1) & 255) as u32;
                        let term = if index >= u32::from(width) {
                            arg
                        } else {
                            arg & ((1u64 << index) - 1)
                        };
                        expected = expected.wrapping_add(term) & mask;
                        assert_eq!(Transform::Bzhi.sum(start, arg, n, width), expected);
                    }
                }
            }
        }
    }
}
