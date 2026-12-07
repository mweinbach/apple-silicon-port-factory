//! A stream feeding either two dependent running sums or a conditional
//! minimum/maximum. The two live registers and their renamed temporaries
//! must be independent of addressing and the trip count.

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

/// Convert a signed or unsigned min/max CMOV into an unsigned maximum.
/// Both operands must already be of the stated width.
pub(super) fn selection(
    cmp: &FastOp,
    select: &FastOp,
    source: u8,
    dest: u8,
    width: u8,
) -> Option<(u64, bool)> {
    if (cmp.kind, cmp.x, cmp.w) != (K_ALU_RR, A_CMP, width)
        || (select.kind, select.r0, select.r1, select.w) != (K_CMOV_RR, dest, source, width)
    {
        return None;
    }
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
    Some((flip, inclusive))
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
            [load, cmp, select] if matches!(load.kind, K_MOV_RM | K_MOVZX_RM) => {
                let (flip, inclusive) = selection(cmp, select, source, dest, width)?;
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

struct Write {
    load: u8,
    width: u8,
    sum: u8,
}

pub(super) struct Aggregate {
    addr: Address,
    step: Step,
    stop: Stop,
    lane: Lane,
    unroll: u32,
    writes: Box<[Write]>,
}

impl Aggregate {
    pub(super) fn compile(body: &[FastOp], cc: u8) -> Option<Self> {
        let [ops @ .., update, test] = body else {
            return None;
        };
        let step = Step::parse(update)?;
        let (ops, stop) = if let Some(stop) = Stop::parse(test, cc, step) {
            (ops, stop)
        } else {
            let (dec, rest) = ops.split_first()?;
            (rest, Stop::remaining(dec, test, cc, step)?)
        };
        let group = match ops.first()?.kind {
            K_ALU_RM => 2,
            K_MOV_RM | K_MOVZX_RM => 3,
            _ => return None,
        };
        let addr = Address::new(&ops[0])?;
        let (lane, writes) = if let Some(lane) = Lane::parse(ops.get(..group)?) {
            (lane, Box::default())
        } else if group == 3 {
            Self::renamed(ops, addr, step, stop)?
        } else {
            return None;
        };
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
            if (writes.is_empty() && Lane::parse(ops)? != lane)
                || !Address::new(&ops[0])?.follows(&addr, i as u64 * size)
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
            writes,
        })
    }

    /// Follow the first sum through register allocation. A load may
    /// become the new sum or feed the previous sum in place. Require the
    /// last update to close the recurrence at its original entry register.
    fn renamed(
        ops: &[FastOp],
        addr: Address,
        step: Step,
        stop: Stop,
    ) -> Option<(Lane, Box<[Write]>)> {
        let [load, add, total, ..] = ops else {
            return None;
        };
        let source = if add.r0 == load.r0 { add.r1 } else { add.r0 };
        let width = add.w;
        let dest = total.r0;
        if !matches!(width, 32 | 64) || !distinct(&[source, dest]) {
            return None;
        }
        let bits = |op: &FastOp| match op.kind {
            K_MOV_RM if matches!(op.w, 32 | 64) => Some(op.w),
            K_MOVZX_RM if matches!(op.w, 32 | 64) && matches!(op.x & 63, 8 | 16) => Some(op.x & 63),
            _ => None,
        };
        let input = bits(load)?;
        let is_add = |op: &FastOp| op.kind == K_ALU_RR && op.w == width && op.x == A_ADD;
        let mut current = source;
        let mut writes = Vec::new();
        for triplet in ops.chunks_exact(3) {
            let [load, add, sum] = triplet else {
                unreachable!()
            };
            if bits(load)? != input
                || !distinct(&[load.r0, current, dest])
                || load.r0 == step.reg
                || load.r0 == stop.other()
                || addr.scale(load.r0) != 0
                || !is_add(add)
                || !is_add(sum)
                || !((add.r0 == load.r0 && add.r1 == current)
                    || (add.r0 == current && add.r1 == load.r0))
                || sum.r0 != dest
                || sum.r1 != add.r0
            {
                return None;
            }
            current = add.r0;
            writes.push(Write {
                load: load.r0,
                width: load.w,
                sum: current,
            });
        }
        if current != source {
            return None;
        }
        Some((
            Lane {
                source,
                dest,
                width,
                bits: input,
                op: Op::PrefixSum,
            },
            writes.into(),
        ))
    }

    pub(super) fn heap_bytes(&self) -> usize {
        core::mem::size_of_val(&*self.writes)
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
        let count = count as usize;
        // Consecutive elements have the same alignment, including when
        // the first one starts at a non-native offset in a packed record.
        if first % bytes == 0 {
            self.combine(cpu, count, |i| unsafe {
                mem::load_acq_aligned(first + i * bytes, W)
            });
        } else {
            self.combine(cpu, count, |i| unsafe {
                mem::load_acq_misaligned(first + i * bytes, W)
            });
        }
    }

    #[inline(always)]
    fn combine(&self, cpu: &mut Cpu, count: usize, load: impl Fn(usize) -> u64) {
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
                // The last iteration's write list has no more entries
                // than one unrolled trip. Split the bounds before the hot
                // loop so it needs only one exit test per input.
                let prefix = count - self.writes.len();
                for i in 0..prefix {
                    let value = load(i);
                    sum = sum.wrapping_add(value);
                    total = total.wrapping_add(sum);
                }
                // Retain all outputs of the final unrolled iteration,
                // including unused load temporaries and their ABI widths.
                for (i, write) in self.writes.iter().enumerate() {
                    let value = load(prefix + i);
                    cpu.rset(write.load, write.width, value);
                    sum = sum.wrapping_add(value);
                    total = total.wrapping_add(sum);
                    cpu.rset(write.sum, width, sum);
                }
                cpu.rset(source, width, sum);
                cpu.rset(dest, width, total);
            }
            Op::Select { flip, inclusive } => {
                let mut last = 0;
                let mut best = 0;
                for i in 0..count {
                    let value = load(i);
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
