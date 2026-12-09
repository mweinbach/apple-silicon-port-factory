//! A running total conditioned on the current and previous comparison.
//! Lower the compare to a range and the previous-bit transform to two
//! values. The incoming state on the first trip need not be a bit.

use super::control::{Step, Stop};
use super::*;

#[derive(Clone, Copy)]
struct Test {
    cc: u8,
    reversed: bool,
    threshold: u8,
}

impl Test {
    fn bind(self, cpu: &Cpu) -> (u64, u64, bool) {
        let sign = if self.cc >= 13 { 1 << 31 } else { 0 };
        let t = cpu.rget(self.threshold, 32) ^ sign;
        if matches!(self.cc, 5 | 6) {
            return (0u64.wrapping_sub(t), 1, self.cc == 6);
        }
        // The guest input is an unsigned byte. Treat a signed comparison
        // as unsigned after flipping its sign bit, without truncating the
        // threshold. Normalize either operand order to < or >=.
        let less = matches!(self.cc, 3 | 7 | 13 | 15) ^ self.reversed;
        let equal = matches!(self.cc, 4 | 7 | 14 | 15);
        (sign, t + u64::from(less == equal), !less)
    }
}

pub(super) struct Predicate {
    addr: Address,
    step: Step,
    stop: Stop,
    test: Test,
    input: u8,
    state: u8,
    flag: u8,
    total: u8,
    alternative: u8,
    change: u8,
    imm: u32,
    take: bool,
}

impl Predicate {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [load, change, clear, cmp, set, select, sum, a, b, branch_test] = body else {
            return None;
        };
        let (update, copy) = if b.kind == K_MOV_RR { (a, b) } else { (b, a) };
        let step = Step::parse(update)?;
        let stop = Stop::parse(branch_test, cc, step)?;
        let (input, state, flag, total) = (load.r0, change.r0, set.r0, sum.r0);
        let mutable = [input, state, flag, total, step.reg];
        if !distinct(&mutable)
            || mutable.contains(&stop.other())
            || load.kind != K_MOVZX_RM
            || load.w != 32
            || load.x & 63 != 8
            || change.kind != K_ALU_RI
            || change.w != 32
            || change.x > A_XOR
            || clear.kind != K_ALU_RR
            || clear.w != 32
            || clear.x != A_XOR
            || clear.r0 != flag
            || clear.r1 != flag
            || cmp.kind != K_ALU_RR
            || cmp.x != A_CMP
            || cmp.w != 32
            || set.kind != K_SETCC_R
            || set.w != 8
            || !matches!(set.x, 3..=8 | 13..=16)
            || select.kind != K_CMOV_RR
            || select.w != 32
            || select.r0 != state
            || ![set.x, ((set.x - 1) ^ 1) + 1].contains(&select.x)
            || sum.kind != K_ALU_RR
            || sum.x != A_ADD
            || sum.w != 32
            || sum.r1 != state
            || copy.kind != K_MOV_RR
            || copy.r0 != state
            || copy.r1 != flag
            || copy.w != 32
        {
            return None;
        }
        let reversed = cmp.r1 == input;
        let threshold = if reversed {
            cmp.r0
        } else if cmp.r0 == input {
            cmp.r1
        } else {
            return None;
        };
        let addr = Address::new(load)?;
        if addr.scale(step.reg) * step.delta != 1
            || [input, state, flag, total]
                .iter()
                .any(|&r| addr.scale(r) != 0)
            || stop.changed(addr.base)
            || stop.changed(addr.index)
            || [threshold, select.r1]
                .iter()
                .any(|&r| r >= 16 || mutable.contains(&r) || stop.changed(r))
        {
            return None;
        }
        Some(Self {
            addr,
            step,
            stop,
            test: Test {
                cc: set.x,
                threshold,
                reversed,
            },
            input,
            state,
            flag,
            total,
            alternative: select.r1,
            change: change.x,
            imm: change.imm as u32,
            take: select.x != set.x,
        })
    }

    fn transform(&self, x: u32) -> u32 {
        match self.change {
            A_ADD => x.wrapping_add(self.imm),
            A_SUB => x.wrapping_sub(self.imm),
            A_XOR => x ^ self.imm,
            A_OR => x | self.imm,
            A_AND => x & self.imm,
            _ => unreachable!(),
        }
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let start = self.addr.at(cpu);
        if n == 0 || !is_valid_guest_range(start, n as usize) {
            return 0;
        }
        let (bias, bound, invert) = self.test.bind(cpu);
        let fallback = cpu.rget(self.alternative, 32) as u32;
        let mut sum = cpu.rget(self.total, 32) as u32;
        let mut value = self.transform(cpu.rget(self.state, 32) as u32);
        let (low, high) = (self.transform(0), self.transform(1));
        let mut last = 0;
        let mut condition = false;
        for i in 0..n {
            last = unsafe { mem::load_acq_aligned((start + u64::from(i)) as usize, 8) };
            condition = (last.wrapping_add(bias) < bound) ^ invert;
            sum = sum.wrapping_add(if condition == self.take {
                value
            } else {
                fallback
            });
            value = if condition { high } else { low };
        }
        cpu.rset(self.input, 32, last);
        cpu.rset(self.flag, 32, 0);
        cpu.rset(self.flag, 8, u64::from(condition));
        cpu.rset(self.state, 32, u64::from(condition));
        cpu.rset(self.total, 32, u64::from(sum));
        self.stop.finish(cpu, self.step, n);
        n
    }
}

/// A conditional running counter followed by a signed or unsigned extremum.
/// Prove each unrolled stage uses the same condition, reset and accumulator.
pub(super) struct Runs {
    addr: Address,
    step: Step,
    stop: Stop,
    test: Test,
    input: u8,
    state: u8,
    best: u8,
    reset: u8,
    delta: u32,
    unroll: u32,
    signed: bool,
    maximum: bool,
}

impl Runs {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [ops @ .., update, end] = body else {
            return None;
        };
        let step = Step::parse(update)?;
        let stop = Stop::parse(end, cc, step)?;
        let [load, change, cmp, select, compare, record, ..] = ops else {
            return None;
        };
        let (input, state, best) = (load.r0, change.r0, record.r0);
        let mutable = [input, state, best, step.reg];
        let reversed = cmp.r1 == input;
        let threshold = if reversed { cmp.r0 } else { cmp.r1 };
        let reset = select.r1;
        let addr = Address::new(load)?;
        let unroll = (ops.len() / 6) as u32;
        if ops.len() % 6 != 0
            || !distinct(&mutable)
            || mutable.contains(&stop.other())
            || [threshold, reset]
                .iter()
                .any(|&r| r >= 16 || mutable.contains(&r) || stop.changed(r))
            || [input, state, best].iter().any(|&r| addr.scale(r) != 0)
            || stop.changed(addr.base)
            || stop.changed(addr.index)
            || addr.scale(step.reg) * step.delta != u64::from(unroll)
            || load.kind != K_MOVZX_RM
            || load.x & 63 != 8
            || cmp.kind != K_ALU_RR
            || cmp.x != A_CMP
            || (!reversed && cmp.r0 != input)
            || select.kind != K_CMOV_RR
            || select.r0 != state
            || !matches!(select.x, 3..=8 | 13..=16)
            || compare.kind != K_ALU_RR
            || compare.x != A_CMP
            || ![(state, best), (best, state)].contains(&(compare.r0, compare.r1))
            || record.kind != K_CMOV_RR
            || record.r1 != state
            || !matches!(record.x, 3 | 4 | 7 | 8 | 13..=16)
        {
            return None;
        }
        let delta = match change.kind {
            K_INC_R => 1,
            K_DEC_R => u32::MAX,
            K_ALU_RI if change.x == A_ADD => change.imm as u32,
            K_ALU_RI if change.x == A_SUB => (change.imm as u32).wrapping_neg(),
            _ => return None,
        };
        for (i, stage) in ops.chunks_exact(6).enumerate() {
            if !Address::new(&stage[0])?.follows(&addr, i as u64) {
                return None;
            }
            for (actual, pattern) in stage.iter().zip(ops) {
                if actual.w != 32
                    || (actual.kind, actual.x, actual.r0, actual.r1, actual.imm)
                        != (pattern.kind, pattern.x, pattern.r0, pattern.r1, pattern.imm)
                {
                    return None;
                }
            }
        }
        Some(Self {
            addr,
            step,
            stop,
            input,
            state,
            best,
            reset,
            delta,
            unroll,
            test: Test {
                cc: select.x,
                threshold,
                reversed,
            },
            signed: record.x >= 13,
            // On a tie either value is identical, including the 32-bit write.
            maximum: matches!(record.x, 4 | 8 | 14 | 16) ^ (compare.r0 == best),
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let start = self.addr.at(cpu);
        let len = (n * self.unroll) as usize;
        if n == 0 || !is_valid_guest_range(start, len) {
            return 0;
        }
        let (bias, bound, invert) = self.test.bind(cpu);
        let reset = cpu.rget(self.reset, 32) as u32;
        let mut value = cpu.rget(self.state, 32) as u32;
        // Transform each ordering to an unsigned maximum.
        let order =
            (if self.signed { 1 << 31 } else { 0 }) ^ (if self.maximum { 0 } else { u32::MAX });
        let mut best = cpu.rget(self.best, 32) as u32 ^ order;
        let mut last = 0;
        for i in 0..len {
            last = unsafe { mem::load_acq_aligned(start as usize + i, 8) };
            value = if (last.wrapping_add(bias) < bound) ^ invert {
                reset
            } else {
                value.wrapping_add(self.delta)
            };
            best = best.max(value ^ order);
        }
        cpu.rset(self.input, 32, last);
        cpu.rset(self.state, 32, u64::from(value));
        cpu.rset(self.best, 32, u64::from(best ^ order));
        self.stop.finish(cpu, self.step, n);
        n
    }
}
