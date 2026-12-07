//! Hoist an invariant register setup around a counted series of sentinel
//! scans. Each row may have a different length and the same memory may
//! change between scans. Never cache a loaded value or read ahead.

use super::*;
use crate::emu::fast::loops::{control::Step, scan::Scan};

pub(super) fn candidate(ops: &[FastOp]) -> bool {
    let [setup @ .., inc, cmp, branch] = ops else {
        return false;
    };
    (1..=8).contains(&setup.len())
        && branch.kind == K_JCC
        && branch.imm == inc.ip
        && matches!(branch.x, 5 | 6)
        && matches!(inc.kind, K_INC_R | K_ALU_RI)
        && matches!(cmp.kind, K_ALU_MI | K_ALU_MR)
        && setup
            .iter()
            .all(|op| matches!(op.kind, K_MOV_RR | K_MOV_RI | K_LEA))
}

// Evaluate only pure, full-register writes. Inputs must be invariant or
// have been produced earlier in this same setup. A read before a write
// would introduce an unmodelled dependence on the preceding row.
fn setup_values(
    cpu: &Cpu,
    setup: &[FastOp],
    scan: &Scan,
    count: Count,
    advance: Option<Step>,
) -> Option<[u64; 16]> {
    let mut changing = 1u16 << count.reg;
    if let Some(step) = advance {
        if step.reg == count.reg {
            return None;
        }
        changing |= 1 << step.reg;
    }
    let mut written = 0u16;
    for op in setup {
        if !writable(op.r0) || !matches!(op.w, 32 | 64) || (changing | written) & (1 << op.r0) != 0
        {
            return None;
        }
        written |= 1 << op.r0;
    }
    if written & (1 << scan.cursor) == 0
        || scan.addr.scale(count.reg) != 0
        || (scan.source < 16 && changing & (1 << scan.source) != 0)
    {
        return None;
    }
    let mut pending = changing | written;
    let mut regs = cpu.gpr;
    for op in setup {
        let available = |r| r == RNONE || (r < 16 && pending & (1u16 << r) == 0);
        let value = match op.kind {
            K_MOV_RI => op.imm,
            K_MOV_RR if op.r1 < 16 && available(op.r1) => regs[op.r1 as usize],
            K_LEA if available(op.base) && available(op.index) => Address::new(op)?.at_regs(&regs),
            _ => return None,
        };
        regs[op.r0 as usize] = value & W_MASK[(op.w >> 4) as usize];
        pending &= !(1 << op.r0);
    }
    Some(regs)
}

pub(super) unsafe fn run(
    cpu: &mut Cpu,
    blocks: &Blocks<'_>,
    head_slot: usize,
    ops: &[FastOp],
    budget: u32,
) -> Option<Progress> {
    let budget = budget.min(3 * u32::from(u16::MAX));
    if !mem::tso() || budget < ops.len() as u32 {
        return None;
    }
    let (setup, inner) = ops.split_at(ops.len() - 3);
    let branch = inner.last()?;
    let (inner_slot, body) = blocks.get(branch.imm)?;
    if body != inner {
        return None;
    }
    let scan = Scan::compile(&inner[..2], branch.x)?;
    let (latch_slot, tail) = blocks.get(next(branch))?;
    let (advance, latch_ops) = match tail {
        [op, rest @ ..] if rest.len() == 2 => (Some(Step::parse(op)?), rest),
        _ => (None, tail),
    };
    let count = latch(latch_ops, ops[0].ip)?;
    let regs = setup_values(cpu, setup, &scan, count, advance)?;
    let mut first = scan.addr.at_regs(&regs).wrapping_add(scan.step);
    let stride = advance.map_or(0, |s| scan.addr.scale(s.reg) * s.delta);
    let needle = scan.needle(&regs);
    let rows = count.trips(cpu, budget / ops.len() as u32);
    // This is an address arithmetic check only. The actual reads end at
    // the first matching (or nonmatching) element, even on the last page.
    let span = stride * u64::from(rows - 1) + scan.span(budget / 3);
    if !is_valid_guest_range(first, span as usize) {
        return None;
    }

    let (mut steps, mut chains, mut complete) = (0u32, 0u32, 0u32);
    let (slot, last, value) = loop {
        steps += setup.len() as u32;
        let limit = (budget - steps) / 3;
        let (n, value) = unsafe { scan.read(first, limit, needle) };
        steps += 3 * n;
        chains += n - 1;
        if (value == needle) == scan.repeat_equal || budget - steps < tail.len() as u32 {
            // Leave the inner branch to the burst. The first compare lives
            // in the setup block; later iterations use the inner entry.
            break (if n == 1 { head_slot } else { inner_slot }, n, value);
        }
        steps += tail.len() as u32;
        chains += 1;
        complete += 1;
        if complete == rows || budget - steps < ops.len() as u32 {
            break (latch_slot, n, value);
        }
        chains += 1;
        first += stride;
    };

    for op in setup {
        cpu.rset(op.r0, op.w, regs[op.r0 as usize]);
    }
    cpu.rset(
        scan.cursor,
        64,
        regs[scan.cursor as usize].wrapping_add(u64::from(last)),
    );
    if complete != 0 {
        if let Some(step) = advance {
            step.finish(cpu, complete);
        }
        count.finish(cpu, complete);
    }
    if slot != latch_slot {
        cpu.update_flags_sub(value, needle, u32::from(scan.width));
    }
    Some(progress(&ROW_SCAN, steps - 1, chains, Resume::Branch(slot)))
}
