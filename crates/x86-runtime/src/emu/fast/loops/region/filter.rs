//! Short-circuit unsigned range tests over a stream of records. A failure
//! skips every later field and the conditional sum. Finish at the header's
//! original branch, after materializing the last value written on each path.

use super::*;
use crate::emu::fast::loops::control::{Step, Stop};

pub(super) fn candidate(ops: &[FastOp]) -> bool {
    let [advance, cmp, branch] = ops else {
        return false;
    };
    (branch.kind, branch.x) == (K_JCC, 5)
        && branch.imm > next(branch)
        && matches!(cmp.kind, K_CMPJ_RR | K_CMPJ_RI)
        && cmp.x == A_CMP
        && cmp.r0 == advance.r0
        && Step::parse(advance).is_some()
}

#[derive(Clone, Copy)]
struct Axis {
    lower: Address,
    extent: Address,
    probe: u8,
    delta: u8,
    temp: u8,
}

impl Axis {
    fn parse(ops: &[FastOp], head: u64) -> Option<Self> {
        let [low, copy, sub, size, cmp, branch] = ops else {
            return None;
        };
        let (temp, delta, probe) = (low.r0, copy.r0, copy.r1);
        if (branch.kind, branch.x, branch.imm) != (K_JCC, 4, head)
            || (low.kind, low.x & 63, low.w) != (K_MOVZX_RM, 8, 32)
            || (copy.kind, copy.w) != (K_MOV_RR, 32)
            || (sub.kind, sub.x, sub.w, sub.r0, sub.r1) != (K_ALU_RR, A_SUB, 32, delta, temp)
            || (size.kind, size.x & 63, size.w, size.r0) != (K_MOVZX_RM, 8, 32, temp)
            || (cmp.kind, cmp.x, cmp.w, cmp.r0, cmp.r1) != (K_CMPJ_RR, A_CMP, 32, delta, temp)
            || !distinct(&[temp, delta])
            || probe >= 16
        {
            return None;
        }
        Some(Self {
            lower: Address::new(low)?,
            extent: Address::new(size)?,
            probe,
            delta,
            temp,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Stream {
    first: u64,
    stride: u64,
}

impl Stream {
    fn bind(addr: Address, cpu: &Cpu, step: Step, mutable: u16, rows: u32) -> Option<Self> {
        if [addr.base, addr.index]
            .iter()
            .any(|&r| r != RNONE && mutable & (1 << r) != 0)
        {
            return None;
        }
        let stride = addr.scale(step.reg) * step.delta;
        let first = addr.at(cpu).wrapping_add(stride);
        span(first, stride, 1, rows).then_some(Self { first, stride })
    }

    #[inline(always)]
    unsafe fn read(&self, row: u32) -> u32 {
        let p = self.first + self.stride * u64::from(row);
        unsafe { mem::load_acq_aligned(p as usize, 8) as u32 }
    }
}

#[derive(Clone, Copy, Default)]
struct Test {
    low: Stream,
    size: Stream,
    probe: u32,
    reg: u8,
}

struct Filter {
    step: Step,
    stop: Stop,
    sum: u8,
    bias: u32,
    temp: u8,
    tests: [Test; 3],
    rows: u32,
    update_len: u32,
}

impl Filter {
    // Keep the validated stream parameters local to the row loop.
    // The block recognizer has a much larger working set.
    #[inline(never)]
    unsafe fn apply<const N: usize>(
        &self,
        cpu: &mut Cpu,
        slot: usize,
        budget: u32,
    ) -> Option<Progress> {
        // Include the next header in the cost before issuing a load. A cut
        // in a test or the sum is left to the interpreter, even on failure.
        let worst = 3 + N as u32 * 6 + self.update_len;
        let mut steps = 3;
        if budget < steps + worst {
            return None;
        }
        let mut chains = 0;
        let mut sum = cpu.gpr[self.sum as usize] as u32;
        let mut index = cpu.gpr[self.step.reg as usize] as u32;
        let mut changed = false;
        let mut seen = 0;
        let mut last = [0u32; 3];
        let mut extent = 0;
        let tests = self.tests;
        let mut rows = 0;
        while rows < self.rows && budget - steps >= worst {
            index = index.wrapping_add(self.step.delta as u32);
            let mut accepted = true;
            for (j, value) in last[..N].iter_mut().enumerate() {
                let test = tests[j];
                let delta = test.probe.wrapping_sub(unsafe { test.low.read(rows) });
                extent = unsafe { test.size.read(rows) };
                *value = delta;
                seen = seen.max(j + 1);
                steps += 6;
                chains += 1;
                if delta >= extent {
                    accepted = false;
                    break;
                }
            }
            if accepted {
                sum = sum.wrapping_add(index).wrapping_add(self.bias);
                changed = true;
                steps += self.update_len;
                chains += 1;
            }
            rows += 1;
            steps += 3;
            chains += 1;
        }
        if changed {
            cpu.rset(self.sum, 32, u64::from(sum));
        }
        for (test, &value) in self.tests.iter().zip(&last[..seen]) {
            cpu.rset(test.reg, 32, u64::from(value));
        }
        cpu.rset(self.temp, 32, u64::from(extent));
        self.stop.finish(cpu, self.step, rows + 1);
        Some(progress(&FILTER, steps - 1, chains, Resume::Branch(slot)))
    }
}

pub(super) unsafe fn run(
    cpu: &mut Cpu,
    blocks: &Blocks<'_>,
    slot: usize,
    ops: &[FastOp],
    budget: u32,
) -> Option<Progress> {
    let [advance, cmp, branch] = ops else {
        return None;
    };
    if !mem::tso() || budget < 14 {
        return None;
    }
    let step = Step::parse(advance)?;
    // JE exits. Its inverse is the continuing edge of a JNE loop.
    let stop = Stop::parse(cmp, 6, step)?;
    let max_headers = (1 + (budget - 3) / 9).min(u32::from(u16::MAX));
    let rows = stop.trips(cpu, step, max_headers).checked_sub(1)?;
    if rows == 0 {
        return None;
    }
    let (_, mut part) = blocks.get(next(branch))?;
    let first = Axis::parse(part, advance.ip)?;
    let mut axes = [first; 3];
    let mut count = 1;
    let mut mutable = (1u16 << first.delta) | (1u16 << first.temp);
    loop {
        (_, part) = blocks.get(next(part.last()?))?;
        if part.len() != 6 {
            break;
        }
        let axis = Axis::parse(part, advance.ip)?;
        if axis.temp != first.temp || mutable & (1 << axis.delta) != 0 {
            return None;
        }
        *axes.get_mut(count)? = axis;
        mutable |= 1 << axis.delta;
        count += 1;
    }
    let [add, extra @ .., jump] = part else {
        return None;
    };
    let sum = add.r0;
    if (add.kind, add.x, add.w, add.r1) != (K_ALU_RR, A_ADD, 32, step.reg)
        || !writable(sum)
        || mutable & (1 << sum) != 0
        || (jump.kind, jump.imm) != (K_JMP, advance.ip)
    {
        return None;
    }
    let bias = match extra {
        [] => 0,
        [op] if (op.kind, op.x, op.w, op.r0) == (K_ALU_RI, A_ADD, 32, sum) => op.imm as u32,
        _ => return None,
    };
    mutable |= 1 << sum;
    if mutable & (1 << step.reg) != 0
        || (stop.other() != RNONE && mutable & (1 << stop.other()) != 0)
    {
        return None;
    }
    let mut tests = [Test::default(); 3];
    for (dst, axis) in tests.iter_mut().zip(&axes[..count]) {
        if axis.probe == step.reg || mutable & (1 << axis.probe) != 0 {
            return None;
        }
        *dst = Test {
            low: Stream::bind(axis.lower, cpu, step, mutable, rows)?,
            size: Stream::bind(axis.extent, cpu, step, mutable, rows)?,
            probe: cpu.gpr[axis.probe as usize] as u32,
            reg: axis.delta,
        };
    }
    let filter = Filter {
        step,
        stop,
        sum,
        bias,
        temp: first.temp,
        tests,
        rows,
        update_len: part.len() as u32,
    };
    unsafe {
        match count {
            1 => filter.apply::<1>(cpu, slot, budget),
            2 => filter.apply::<2>(cpu, slot, budget),
            3 => filter.apply::<3>(cpu, slot, budget),
            _ => unreachable!(),
        }
    }
}
