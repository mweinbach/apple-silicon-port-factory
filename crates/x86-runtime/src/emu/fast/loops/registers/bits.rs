//! Closed forms and fused shifts for proven, pure register recurrences.
//! The independent counted backedge overwrites all arithmetic flags.
//! No skipped move, shift or combine may read a temporary from a prior trip.

use super::*;

#[derive(Clone, Copy, Default)]
struct Stage {
    temp: u8,
    result: u8,
    shift: u8,
    left: bool,
}

struct Mix {
    input: u8,
    stages: [Stage; COLUMNS],
    len: u8,
    triple: Option<[u8; 3]>,
}

enum Pattern {
    Linear {
        reg: u8,
        step: u64,
    },
    Reverse {
        src: u8,
        dst: u8,
        tmp: u8,
        signed: bool,
    },
    Mix(Mix),
}

pub(super) struct Bits {
    width: u8,
    count: Count,
    pattern: Pattern,
}

impl Bits {
    pub(super) fn compile(ops: &[FastOp], count: Count) -> Option<Self> {
        let width = ops.first()?.w;
        if !matches!(width, 32 | 64)
            || ops
                .iter()
                .any(|op| op.w != width || !writable(op.r0) || op.r0 == count.reg)
        {
            return None;
        }
        let pattern = match ops {
            [op] => {
                let step = match op.kind {
                    K_INC_R => 1,
                    K_DEC_R => u64::MAX,
                    K_ALU_RI if op.x == A_ADD => op.imm,
                    K_ALU_RI if op.x == A_SUB => op.imm.wrapping_neg(),
                    K_LEA if op.base == op.r0 && op.index == RNONE => op.disp as u64,
                    _ => return None,
                };
                Pattern::Linear { reg: op.r0, step }
            }
            [copy, up, mask, down, merge] => {
                let (src, dst, tmp) = (down.r0, up.r0, copy.r0);
                if !distinct(&[src, dst, tmp])
                    || copy.kind != K_MOV_RR
                    || copy.r1 != src
                    || !(up.kind == K_SHIFT_RI && up.x == S_SHL && up.imm == 1
                        || up.kind == K_ALU_RR && up.x == A_ADD && up.r1 == dst)
                    || mask.kind != K_ALU_RI
                    || mask.x != A_AND
                    || mask.imm != 1
                    || mask.r0 != tmp
                    || down.kind != K_SHIFT_RI
                    || !matches!(down.x, S_SHR | S_SAR)
                    || down.imm != 1
                    || merge.kind != K_ALU_RR
                    || !matches!(merge.x, A_OR | A_XOR | A_ADD)
                    || merge.r0 != dst
                    || merge.r1 != tmp
                {
                    return None;
                }
                Pattern::Reverse {
                    src,
                    dst,
                    tmp,
                    signed: down.x == S_SAR,
                }
            }
            _ => Pattern::Mix(Mix::parse(ops, width)?),
        };
        Some(Self {
            width,
            count,
            pattern,
        })
    }

    pub(super) fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.count.trips(cpu, limit);
        let width = self.width;
        match &self.pattern {
            &Pattern::Linear { reg, step } => {
                let result = cpu
                    .rget(reg, width)
                    .wrapping_add(step.wrapping_mul(u64::from(n)));
                cpu.rset(reg, width, result);
            }
            &Pattern::Reverse {
                src,
                dst,
                tmp,
                signed,
            } => {
                let input = cpu.rget(src, width);
                let tail = |bits: u32| {
                    if signed {
                        let extended = super::super::super::exec::sext(input, width) as i64;
                        (extended >> bits.min(63)) as u64
                    } else {
                        input.checked_shr(bits).unwrap_or(0)
                    }
                };
                // The last min(n,width) source bits replace the low part
                // of dst, in reverse order. Earlier source bits have
                // already shifted off the high end, even for SAR.
                let used = n.min(u32::from(width));
                let high = cpu.rget(dst, width).checked_shl(used).unwrap_or(0);
                let low = tail(n - used).reverse_bits() >> (64 - used);
                cpu.rset(dst, width, high | low);
                cpu.rset(tmp, width, tail(n - 1) & 1);
                cpu.rset(src, width, tail(n));
            }
            Pattern::Mix(mix) => mix.run(cpu, n, width),
        }
        self.count.finish(cpu, n);
        n
    }
}

impl Mix {
    fn parse(ops: &[FastOp], width: u8) -> Option<Self> {
        if ops.len() % 3 != 0 || ops.len() > COLUMNS * 3 {
            return None;
        }
        let mut current = ops[0].r1;
        let mut result = Self {
            input: current,
            triple: None,
            stages: [Stage::default(); COLUMNS],
            len: (ops.len() / 3) as u8,
        };
        for (stage, triple) in result.stages.iter_mut().zip(ops.chunks_exact(3)) {
            let [copy, shift, xor] = triple else {
                unreachable!()
            };
            let temp = copy.r0;
            if copy.kind != K_MOV_RR
                || copy.r1 != current
                || temp == current
                || shift.kind != K_SHIFT_RI
                || shift.r0 != temp
                || !matches!(shift.x, S_SHL | S_SHR)
                || !(1..u64::from(width)).contains(&shift.imm)
                || xor.kind != K_ALU_RR
                || xor.x != A_XOR
                || !((xor.r0 == temp && xor.r1 == current) || (xor.r0 == current && xor.r1 == temp))
            {
                return None;
            }
            current = xor.r0;
            *stage = Stage {
                temp,
                result: current,
                left: shift.x == S_SHL,
                shift: shift.imm as u8,
            };
        }
        let stages = &result.stages[..usize::from(result.len)];
        if let [a, b, c, ..] = stages {
            if stages.len() % 3 == 0
                && a.left
                && !b.left
                && c.left
                && stages
                    .iter()
                    .zip([a, b, c].into_iter().cycle())
                    .all(|(x, y)| x.left == y.left && x.shift == y.shift)
            {
                result.triple = Some([a.shift, b.shift, c.shift]);
            }
        }
        // Every read of a mutable value is now accounted for. The only
        // cross-trip dependence must be the final result feeding the head.
        (result.input == current).then_some(result)
    }

    fn run(&self, cpu: &mut Cpu, n: u32, width: u8) {
        let stages = &self.stages[..usize::from(self.len)];
        let mut v = cpu.rget(self.input, width);
        let mask = W_MASK[usize::from(width / 16)];
        // In an unrolled chain there may be several copies of the same
        // shift sequence under different register names.
        let rounds = n - 1;
        if let Some([a, b, c]) = self.triple {
            let times = rounds * (stages.len() / 3) as u32;
            if width == 32 {
                let mut x = v as u32;
                for _ in 0..times {
                    x ^= x << a;
                    x ^= x >> b;
                    x ^= x << c;
                }
                v = u64::from(x);
            } else {
                for _ in 0..times {
                    v ^= v << a;
                    v ^= v >> b;
                    v ^= v << c;
                }
            }
            Self::finish(cpu, stages, width, v, mask);
            return;
        }
        for _ in 0..rounds {
            for s in stages {
                v ^= s.apply(v) & mask;
            }
        }
        Self::finish(cpu, stages, width, v, mask);
    }

    fn finish(cpu: &mut Cpu, stages: &[Stage], width: u8, mut v: u64, mask: u64) {
        for s in stages {
            let shifted = s.apply(v) & mask;
            v ^= shifted;
            cpu.rset(s.temp, width, shifted);
            cpu.rset(s.result, width, v);
        }
    }
}

impl Stage {
    #[inline(always)]
    fn apply(self, v: u64) -> u64 {
        if self.left {
            v << self.shift
        } else {
            v >> self.shift
        }
    }
}

// Count and clear the lowest set bit until the mask is zero. For an
// unbroken run, the last live input is its highest set bit. A truncated
// burst retains every uncleared bit and the exact last LEA destination.
pub(super) struct ClearLow {
    mask: u8,
    width: u8,
    temp: u8,
    total: u8,
    total_width: u8,
}

impl ClearLow {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [a, b, and] = body else {
            return None;
        };
        let (sub, inc) = if a.kind == K_LEA { (a, b) } else { (b, a) };
        if cc != 6
            || and.kind != K_ALU_RR
            || and.x != A_AND
            || !matches!(and.w, 32 | 64)
            || sub.kind != K_LEA
            || sub.w != and.w
            || sub.r0 != and.r1
            || sub.base != and.r0
            || sub.index != RNONE
            || sub.disp != -1
            || !matches!(inc.w, 8 | 16 | 32 | 64)
            || !(inc.kind == K_INC_R || inc.kind == K_ALU_RI && inc.x == A_ADD && inc.imm == 1)
            || !distinct(&[and.r0, and.r1, inc.r0])
        {
            return None;
        }
        Some(Self {
            mask: and.r0,
            width: and.w,
            temp: sub.r0,
            total: inc.r0,
            total_width: inc.w,
        })
    }

    pub(super) fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let mut v = cpu.rget(self.mask, self.width);
        let all = v.count_ones().max(1);
        let n = all.min(limit);
        if n == all && v != 0 {
            v = 1 << (63 - v.leading_zeros());
        } else {
            for _ in 1..n {
                v &= v.wrapping_sub(1);
            }
        }
        let last = v.wrapping_sub(1);
        let result = v & last;
        cpu.rset(
            self.total,
            self.total_width,
            cpu.gpr[self.total as usize].wrapping_add(u64::from(n)),
        );
        cpu.rset(self.temp, self.width, last);
        cpu.rset(self.mask, self.width, result);
        cpu.update_flags_logic(result, u32::from(self.width));
        n
    }
}
