//! A single dependent scalar lane. Keep the active guest FPCR and the
//! exact order of all arithmetic. Other lanes have no loop-carried reads.

use super::*;
use crate::emu::cpu::{x86_nan32, x86_nan64};

/// Proposed penultimate and final encodings for a run of equal ulp steps.
/// The caller must still perform and verify the proposed final step.
///
/// In the interior of one signed normal binade the spacing is uniform.
/// In units of that spacing every permitted operation on a fixed operand
/// has affine exact displacement D(i) = F(i) - i. A rounded step d at
/// both endpoints forces every intermediate displacement into the same
/// rounding interval. The only subtlety is a constant half-way tie and
/// nearest-even: for odd d, the first and last input have opposite parity
/// (WINDOW is even), so they cannot both pass. For even d, parity never
/// changes. Directed rounding is translation-invariant within one sign.
///
/// Keep away from underflow and overflow when probing the final step.
/// With WINDOW <= 256 the displacement of two same-binade encodings
/// times WINDOW fits in signed 32 or 64 bits, including subtraction.
#[inline]
fn progression(x: u64, y: u64, double: bool) -> Option<(u64, u64)> {
    const _: () = assert!(WINDOW <= 256 && WINDOW >= 2 && WINDOW % 2 == 0);
    let (frac, max) = if double { (52, 2047) } else { (23, 255) };
    let step = y.wrapping_sub(x);
    let end = x.wrapping_add(step.wrapping_mul(u64::from(WINDOW)));
    let exp = (x >> frac) & max;
    let mantissa = (1 << frac) - 1;
    if ((x ^ y) | (x ^ end)) >> frac != 0
        || !(2..max - 1).contains(&exp)
        || x & mantissa == 0
        || end & mantissa == 0
    {
        return None;
    }
    Some((end.wrapping_sub(step), end))
}

#[derive(Clone, Copy)]
pub(in crate::emu) struct Scalar {
    pub dst: u8,
    pub rhs: u8,
    pub double: bool,
    /// 0..=3 are ADD/SUB/MUL/DIV. None is a unary square root.
    pub binary: Option<u8>,
    pub sqrt: bool,
    vex: bool,
}

impl Scalar {
    pub(in crate::emu) fn parse(expr: &[FastOp]) -> Option<Self> {
        let [first, rest @ ..] = expr else {
            return None;
        };
        let dst = first.r0;
        if dst >= 16
            || first.r1 >= 16
            || !expr.iter().all(|op| {
                op.kind == K_VFP_RR
                    && matches!(op.w & 3, VM_LEG | VM_V128)
                    && op.r0 == dst
                    && ((op.imm >> 8) & 15) as u8 == dst
            })
        {
            return None;
        }
        let (double, binary) = match first.x & 63 {
            op @ 0..=3 => (false, Some(op)),
            op @ 6..=9 => (true, Some(op - 6)),
            VF_SQRTSS => (false, None),
            VF_SQRTSD => (true, None),
            _ => return None,
        };
        // A binary operand is invariant. SQRT must take its input
        // from the feedback lane, not merely preserve its upper bits.
        if binary.is_some() == (first.r1 == dst) {
            return None;
        }
        let sqrt = match rest {
            [] => binary.is_none(),
            [s] if binary.is_some()
                && s.r1 == dst
                && (s.x & 63) == if double { VF_SQRTSD } else { VF_SQRTSS } =>
            {
                true
            }
            _ => return None,
        };
        Some(Self {
            dst,
            rhs: first.r1,
            double,
            binary,
            sqrt,
            vex: expr.iter().any(|op| op.w & 3 == VM_V128),
        })
    }

    pub(super) fn run(self, cpu: &mut Cpu, trips: u32) {
        let dst = self.dst as usize;
        let old = cpu.xmm[dst];
        let rhs = cpu.xmm[self.rhs as usize];
        macro_rules! eval {
            ($f:ty, $bits:ty, $nan:ident) => {{
                let x = <$f>::from_bits(old as $bits);
                let y = <$f>::from_bits(rhs as $bits);
                macro_rules! repeat {
                    ($op:expr) => {{
                        let mut z = x;
                        if self.sqrt {
                            for _ in 0..trips {
                                let next = ($op)(z).sqrt();
                                // Stability is bitwise, including the sign of zero.
                                if z.to_bits() == next.to_bits() {
                                    break;
                                }
                                z = next;
                            }
                        } else {
                            let mut left = trips;
                            while left >= WINDOW {
                                let first = ($op)(z);
                                left -= WINDOW;
                                if let Some((prev, end)) = progression(
                                    z.to_bits() as u64,
                                    first.to_bits() as u64,
                                    self.double,
                                ) {
                                    let last = ($op)(<$f>::from_bits(prev as $bits));
                                    if last.to_bits() as u64 == end {
                                        z = last;
                                        continue;
                                    }
                                }
                                if z.to_bits() == first.to_bits() {
                                    left = 0;
                                    break;
                                }
                                if let Some(op @ (2 | 3)) = self.binary {
                                    if let Some(end) = super::scale::window(
                                        z.to_bits() as u64,
                                        y.to_bits() as u64,
                                        self.double,
                                        op == 3,
                                        cpu.jx.mxcsr,
                                    ) {
                                        z = <$f>::from_bits(end as $bits);
                                        continue;
                                    }
                                }
                                z = first;
                                // A changing multiplicative step rarely
                                // becomes uniform again. Stop probing for
                                // this burst and run every remaining step
                                // in the original order.
                                if matches!(self.binary, Some(2 | 3)) {
                                    left += WINDOW - 1;
                                    break;
                                }
                                for _ in 1..WINDOW {
                                    z = ($op)(z);
                                }
                            }
                            for _ in 0..left {
                                z = ($op)(z);
                            }
                        }
                        z
                    }};
                }
                let result = match self.binary {
                    Some(0) => repeat!(|z: $f| z + y),
                    Some(1) => repeat!(|z: $f| z - y),
                    Some(2) => repeat!(|z: $f| z * y),
                    Some(3) => repeat!(|z: $f| z / y),
                    _ => repeat!(|z: $f| z),
                };
                // Once a NaN occurs it is the first operand of every
                // later operation. If both original inputs were numeric,
                // only an invalid operation can be its source.
                let result = $nan(x, y, result);
                (old & !(<$bits>::MAX as u128)) | result.to_bits() as u128
            }};
        }
        cpu.xmm[dst] = if self.double {
            eval!(f64, u64, x86_nan64)
        } else {
            eval!(f32, u32, x86_nan32)
        };
        if self.vex {
            cpu.clear_ymm_hi_reg(dst);
        }
    }
}
