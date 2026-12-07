//! A stream feeding either two dependent running sums or a conditional
//! minimum/maximum. All writes are to two known registers, neither of
//! which may influence addressing or the trip count.

use super::control::{Step, Stop};
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    PrefixSum,
    Select { flip: u64, inclusive: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Lane {
    source: u8,
    dest: u8,
    width: u8,
    bits: u8,
    op: Op,
}

impl Lane {
    fn parse(ops: &[FastOp]) -> Option<Self> {
        let first = ops.first()?;
        let width = first.w;
        let source = first.r0;
        let dest = ops.last()?.r0;
        if !matches!(width, 32 | 64) || !distinct(&[source, dest]) {
            return None;
        }
        let (bits, op) = match ops {
            [load, sum]
                if load.kind == K_ALU_RM
                    && load.x & 63 == A_ADD
                    && sum.kind == K_ALU_RR
                    && sum.x == A_ADD
                    && sum.r1 == source
                    && sum.w == width =>
            {
                (width, Op::PrefixSum)
            }
            [load, cmp, select]
                if matches!(load.kind, K_MOV_RM | K_MOVZX_RM)
                    && cmp.kind == K_ALU_RR
                    && cmp.x == A_CMP
                    && cmp.w == width
                    && select.kind == K_CMOV_RR
                    && select.w == width
                    && select.r1 == source =>
            {
                let reverse = if (cmp.r0, cmp.r1) == (source, dest) {
                    false
                } else if (cmp.r0, cmp.r1) == (dest, source) {
                    true
                } else {
                    return None;
                };
                let cc = select.x;
                if !matches!(cc, 3 | 4 | 7 | 8 | 13..=16) {
                    return None;
                }
                // Map each comparison into unsigned maximum. Flipping the
                // sign bit preserves signed order; complement reverses it.
                let min = matches!(cc, 3 | 7 | 13 | 15) ^ reverse;
                let signed = cc >= 13;
                let sign = if signed { 1u64 << (width - 1) } else { 0 };
                let flip = if min {
                    W_MASK[(width >> 4) as usize]
                } else {
                    0
                } ^ sign;
                let inclusive = matches!(cc, 4 | 7 | 14 | 15);
                let bits = if load.kind == K_MOV_RM {
                    width
                } else {
                    load.x & 63
                };
                if !matches!(bits, 8 | 16 | 32 | 64) || bits > width {
                    return None;
                }
                (bits, Op::Select { flip, inclusive })
            }
            _ => return None,
        };
        Some(Self {
            source,
            dest,
            width,
            bits,
            op,
        })
    }
}

pub(super) struct Aggregate {
    addr: Address,
    step: Step,
    stop: Stop,
    lane: Lane,
    unroll: u32,
}

impl Aggregate {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [ops @ .., update, test] = body else {
            return None;
        };
        let group = match ops.first()?.kind {
            K_ALU_RM => 2,
            K_MOV_RM | K_MOVZX_RM => 3,
            _ => return None,
        };
        let step = Step::parse(update)?;
        let stop = Stop::parse(test, cc, step)?;
        let lane = Lane::parse(ops.get(..group)?)?;
        let addr = Address::new(&ops[0])?;
        let size = u64::from(lane.bits / 8);
        let unroll = ops.len() / group;
        if ops.len() % group != 0
            || addr.scale(step.reg) * step.delta != unroll as u64 * size
            || stop.changed(addr.base)
            || stop.changed(addr.index)
            || [lane.source, lane.dest]
                .iter()
                .any(|&r| r == step.reg || r == stop.other() || addr.scale(r) != 0)
        {
            return None;
        }
        for (i, ops) in ops.chunks_exact(group).enumerate() {
            if Lane::parse(ops)? != lane || !Address::new(&ops[0])?.follows(&addr, i as u64 * size)
            {
                return None;
            }
        }
        Some(Self {
            addr,
            step,
            stop,
            lane,
            unroll: unroll as u32,
        })
    }

    pub(super) unsafe fn run(&self, cpu: &mut Cpu, limit: u32) -> u32 {
        let n = self.stop.trips(cpu, self.step, limit);
        let first = self.addr.at(cpu);
        let count = n * self.unroll;
        if n == 0 || !is_valid_guest_range(first, count as usize * usize::from(self.lane.bits / 8))
        {
            return 0;
        }
        unsafe {
            match self.lane.bits {
                8 => self.reduce::<8>(cpu, first as usize, count),
                16 => self.reduce::<16>(cpu, first as usize, count),
                32 => self.reduce::<32>(cpu, first as usize, count),
                64 => self.reduce::<64>(cpu, first as usize, count),
                _ => unreachable!(),
            }
        }
        self.stop.finish(cpu, self.step, n);
        n
    }

    #[inline(always)]
    unsafe fn reduce<const W: u32>(&self, cpu: &mut Cpu, first: usize, count: u32) {
        let bytes = W as usize / 8;
        let addresses = (0..count as usize).map(|i| first + i * bytes);
        // Consecutive elements have the same alignment, including when
        // the first one starts at a non-native offset in a packed record.
        if first % bytes == 0 {
            self.combine(
                cpu,
                addresses.map(|p| unsafe { mem::load_acq_aligned(p, W) }),
            );
        } else {
            self.combine(
                cpu,
                addresses.map(|p| unsafe { mem::load_acq_misaligned(p, W) }),
            );
        }
    }

    #[inline(always)]
    fn combine(&self, cpu: &mut Cpu, words: impl Iterator<Item = u64>) {
        let Lane {
            source,
            dest,
            width,
            op,
            ..
        } = self.lane;
        let initial = cpu.rget(dest, width);
        match op {
            Op::PrefixSum => {
                // Only low bits feed the final modular sums. Defer both
                // truncations to the architectural register writes.
                let mut sum = cpu.rget(source, width);
                let mut total = initial;
                for value in words {
                    sum = sum.wrapping_add(value);
                    total = total.wrapping_add(sum);
                }
                cpu.rset(source, width, sum);
                cpu.rset(dest, width, total);
            }
            Op::Select { flip, inclusive } => {
                let mut last = 0;
                let mut best = 0;
                for value in words {
                    last = value;
                    best = best.max(value ^ flip);
                }
                cpu.rset(source, width, last);
                let old = initial ^ flip;
                // A failed 32-bit CMOV still zeroes the upper half. A
                // failed 64-bit CMOV preserves even the ABI width marker.
                if width == 32 || best > old || (inclusive && best == old) {
                    cpu.rset(dest, width, best.max(old) ^ flip);
                }
            }
        }
    }
}
