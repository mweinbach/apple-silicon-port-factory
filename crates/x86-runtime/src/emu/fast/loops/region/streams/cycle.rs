//! Stitch a decoded table loop to its bit-buffer reloads. Each incoming
//! branch tests one low word. The two paths count low or high zeros and
//! converge on the very same cursor update, possibly in different blocks.
//! A converged diamond proves both paths. The guarded form leaves the
//! unproved arm at its own branch and only follows stamped high words.

use super::*;

mod guarded;
use guarded::Guarded;

// A byte count moves each cursor, so unaligned reloads are common.
#[inline(always)]
unsafe fn reload_word(ptr: u64) -> u64 {
    if ptr & 7 == 0 {
        unsafe { mem::load_acq_aligned(ptr as usize, 64) }
    } else {
        unsafe { mem::load_acq_misaligned(ptr as usize, 64) }
    }
}

#[derive(Clone, Copy, Default)]
struct Witness {
    ip: u64,
    off: u32,
    len: u8,
}

#[derive(Clone, Copy, Default)]
struct Path {
    slot: usize,
    steps: u32,
    links: u32,
}

#[derive(Clone, Copy, Default)]
struct Refill {
    paths: [Path; 2],
    source: u8,
    scratch: u8,
    base: u8,
    disp: i64,
}

#[derive(Clone, Copy, Default)]
struct Assignment {
    dst: u8,
    src: u8,
    disp: u64,
}

#[derive(Default)]
struct Proof {
    // One count block and at most one continuation on each arm.
    witnesses: [Witness; LANES * 4],
    used: usize,
}

pub(super) struct Cycle {
    proof: Proof,
    refill: RefillPlan,
}

enum RefillPlan {
    Diamond(Diamond),
    Guarded(Guarded),
}

#[derive(Default)]
struct Diamond {
    lanes: [Refill; LANES],
    len: usize,
    setup: [Assignment; 12],
    nsetup: usize,
    test: FastOp,
    latch: FastOp,
    max_steps: u32,
}

fn self_test(op: &FastOp) -> bool {
    (op.kind, op.w, op.x) == (K_CMPJ_RR, 32, A_TEST)
        && writable(op.r0)
        && op.r0 != 1
        && op.r0 == op.r1
}

impl Proof {
    fn block<'a>(&mut self, blocks: &Blocks<'a>, ip: u64) -> Option<(usize, &'a [FastOp])> {
        let (slot, ops) = blocks.get(ip)?;
        if ops.len() > BLK_MAX_INSNS {
            return None;
        }
        *self.witnesses.get_mut(self.used)? = Witness {
            ip,
            off: blocks.index[slot].off,
            len: ops.len().try_into().ok()?,
        };
        self.used += 1;
        Some((slot, ops))
    }

    #[inline]
    pub(super) fn valid(&self, blocks: &Blocks<'_>) -> bool {
        self.witnesses[..self.used].iter().all(|w| {
            blocks.get(w.ip).is_some_and(|(slot, ops)| {
                blocks.index[slot].off == w.off && ops.len() == usize::from(w.len)
            })
        })
    }

    fn arm<'a>(
        &mut self,
        blocks: &Blocks<'a>,
        branch: &FastOp,
        reg: u8,
        high: bool,
    ) -> Option<(Path, &'a [FastOp])> {
        let ip = if (branch.x == 5) == high {
            branch.imm
        } else {
            next(branch)
        };
        let (slot, ops) = self.block(blocks, ip)?;
        let mut path = Path {
            slot,
            steps: ops.len() as u32,
            links: 1,
        };
        let remainder = if high {
            let [shr, count, set, rest @ ..] = ops else {
                return None;
            };
            if (shr.kind, shr.w, shr.r0, shr.x, shr.imm) != (K_SHIFT_RI, 64, reg, S_SHR, 32)
                || (count.kind, count.w, count.r0, count.r1) != (K_TZCNT_RR, 32, 1, reg)
                || (set.kind, set.w, set.r0, set.x, set.imm) != (K_ALU_RI, 32, 1, A_OR, 32)
            {
                return None;
            }
            rest
        } else {
            let [count, rest @ ..] = ops else { return None };
            if (count.kind, count.w, count.r0, count.r1) != (K_TZCNT_RR, 32, 1, reg) {
                return None;
            }
            rest
        };
        if let [jump] = remainder {
            if jump.kind != K_JMP {
                return None;
            }
            let (slot, body) = self.block(blocks, jump.imm)?;
            path.slot = slot;
            path.steps += body.len() as u32;
            path.links += 1;
            return Some((path, body));
        }
        Some((path, remainder))
    }
}

impl Diamond {
    fn moves(&mut self, ops: &[FastOp], before_load: Option<Refill>) -> Option<()> {
        for op in ops {
            if op.w != 64 || !writable(op.r0) {
                return None;
            }
            let (src, disp) = match op.kind {
                K_MOV_RR => (op.r1, 0),
                K_LEA if op.index == RNONE => (op.base, op.disp as u64),
                K_ALU_RI if op.x == A_ADD => (op.r0, op.imm),
                _ => return None,
            };
            if src >= RNONE {
                return None;
            }
            if let Some(lane) = before_load {
                // These are scheduled after the load and shift. Neither
                // the count, stream nor the cursor may be observed or changed.
                if [1, lane.source, lane.base]
                    .iter()
                    .any(|&v| v == op.r0 || v == src)
                {
                    return None;
                }
            }
            *self.setup.get_mut(self.nsetup)? = Assignment {
                src,
                dst: op.r0,
                disp,
            };
            self.nsetup += 1;
        }
        Some(())
    }

    #[cold]
    fn compile<'a>(
        proof: &mut Proof,
        blocks: &Blocks<'a>,
        head: u64,
        mut test: &'a FastOp,
        mut branch: &'a FastOp,
    ) -> Option<Self> {
        let mut result = Self::default();
        for i in 0..LANES {
            if !self_test(test) || branch.kind != K_JCC || !matches!(branch.x, 5 | 6) {
                return None;
            }
            let source = test.r0;
            let (low, body) = proof.arm(blocks, branch, source, false)?;
            let (high, other) = proof.arm(blocks, branch, source, true)?;
            if body != other {
                return None;
            }
            let [copy, shr, rest @ .., cmp, jcc] = body else {
                return None;
            };
            let scratch = copy.r0;
            if !writable(scratch)
                || [source, 1].contains(&scratch)
                || (copy.kind, copy.w, copy.r1) != (K_MOV_RR, 32, 1)
                || (shr.kind, shr.w, shr.r0, shr.x, shr.imm) != (K_SHIFT_RI, 32, scratch, S_SHR, 3)
                || jcc.kind != K_JCC
            {
                return None;
            }
            let mut lane = Refill {
                source,
                scratch,
                paths: [low, high],
                ..Refill::default()
            };
            let (base, sub, load, mask_ops, updates) = match rest {
                [old, sub, save, load, set, mask, left] if old.kind == K_MOV_RM => {
                    lane.base = old.base;
                    lane.disp = old.disp;
                    if lane.base >= RNONE
                        || [1, source, scratch].contains(&lane.base)
                        || (old.w, old.r0, old.index) != (64, source, RNONE)
                        || (save.kind, save.w, save.r1, save.base, save.index, save.disp)
                            != (K_MOV_MR, 64, source, lane.base, RNONE, old.disp)
                        || !self_test(cmp)
                    {
                        return None;
                    }
                    (source, sub, load, [set, mask, left], None)
                }
                [sub, rest @ ..] if sub.kind == K_ALU_RR => {
                    lane.base = sub.r0;
                    if !writable(lane.base) || [1, source, scratch].contains(&lane.base) {
                        return None;
                    }
                    let pos = rest.iter().position(|op| op.kind == K_MOV_RM)?;
                    result.moves(&rest[..pos], Some(lane))?;
                    let [load, set, mask, left, after @ ..] = &rest[pos..] else {
                        return None;
                    };
                    (lane.base, sub, load, [set, mask, left], Some(after))
                }
                _ => return None,
            };
            let [set, mask, left] = mask_ops;
            if (sub.kind, sub.w, sub.r0, sub.r1, sub.x) != (K_ALU_RR, 64, base, scratch, A_SUB)
                || (load.kind, load.w, load.r0, load.base, load.index, load.disp)
                    != (K_MOV_RM, 64, source, base, RNONE, 0)
                || (set.kind, set.w, set.r0, set.x, set.imm) != (K_ALU_RI, 64, source, A_OR, 1)
                || (mask.kind, mask.w, mask.r0, mask.x, mask.imm) != (K_ALU_RI, 8, 1, A_AND, 7)
                || (left.kind, left.w, left.r0, left.x) != (K_SHIFT_RCL, 64, source, S_SHL)
            {
                return None;
            }
            result.lanes[i] = lane;
            result.len += 1;
            result.max_steps += low.steps.max(high.steps);
            if let Some(after) = updates {
                result.moves(after, None)?;
                if (cmp.kind, cmp.w, cmp.x, cmp.index) != (K_CMPJ_RM, 64, A_CMP, RNONE)
                    || cmp.r0 >= RNONE
                    || cmp.base >= RNONE
                    || [1, source, scratch, base].contains(&cmp.base)
                    || result.setup[..result.nsetup]
                        .iter()
                        .any(|a| a.dst == cmp.base)
                    || !(1..=16).contains(&jcc.x)
                    || next(jcc) != head
                {
                    return None;
                }
                result.latch = *jcc;
                result.test = *cmp;
                return Some(result);
            }
            test = cmp;
            branch = jcc;
        }
        None
    }

    #[inline(always)]
    unsafe fn advance(
        &self,
        cpu: &mut Cpu,
        steps: &mut u32,
        links: &mut u32,
        tail: &mut usize,
    ) -> Result<(), usize> {
        for (i, lane) in self.lanes[..self.len].iter().enumerate() {
            let x = cpu.gpr[lane.source as usize];
            let high = x as u32 == 0;
            // A nonzero high word contributes its low count plus 32.
            // The all-zero pair instead executes TZCNT32(0) | 32.
            let count = if x == 0 { 32 } else { x.trailing_zeros() };
            let delta = u64::from(count >> 3);
            let path = lane.paths[usize::from(high)];
            let cursor = cpu.gpr[lane.base as usize].wrapping_add_signed(lane.disp);
            let spilled = i + 1 != self.len;
            if (spilled && !is_valid_guest_range(cursor, 8))
                || (!spilled
                    && (!is_valid_guest_range(cursor.wrapping_sub(delta), 8)
                        || !is_valid_guest_range(cpu.faddr(&self.test), 8)))
            {
                cpu.cmp_or_test(A_TEST, x as u32 as u64, x as u32 as u64, 32);
                return Err(0);
            }
            // The spilled address is guest data. Commit its update before
            // reading the new word, including when both addresses alias.
            let old = if spilled {
                unsafe { mem::load_acq(cursor as usize, 64) }
            } else {
                cursor
            };
            let ptr = old.wrapping_sub(delta);
            *steps += path.steps;
            *links += path.links;
            *tail = path.slot;
            cpu.rset(lane.scratch, 32, delta);
            if spilled {
                unsafe { mem::store_rel(cursor as usize, 64, ptr) };
                if !is_valid_guest_range(ptr, 8) {
                    cpu.rset(1, 32, u64::from(count));
                    cpu.rset(lane.source, 64, ptr);
                    cpu.update_flags_sub(old, delta, 64);
                    return Err(5);
                }
            } else {
                cpu.rset(lane.base, 64, ptr);
            }
            let value = unsafe { reload_word(ptr) };
            // The 32-bit count write already cleared the high bytes. The count
            // is at most 63. AND CL,7 leaves a byte-width last write.
            cpu.gpr[1] = u64::from(count & 7);
            if cpu.jx.lb_on != 0 {
                cpu.last_bits[1] = 8;
            }
            cpu.rset(lane.source, 64, (value | 1) << (count & 7));
        }
        for a in &self.setup[..self.nsetup] {
            cpu.rset(a.dst, 64, cpu.gpr[a.src as usize].wrapping_add(a.disp));
        }
        let rhs = unsafe { mem::load_acq(cpu.faddr(&self.test) as usize, 64) };
        cpu.cmp_or_test(A_CMP, cpu.gpr[self.test.r0 as usize], rhs, 64);
        Ok(())
    }
}
impl Cycle {
    pub(super) fn valid(&self, blocks: &Blocks<'_>) -> bool {
        self.proof.valid(blocks)
    }

    #[cold]
    pub(super) fn compile<'a>(
        plan: &Plan,
        blocks: &Blocks<'a>,
        head: u64,
        test: &'a FastOp,
        branch: &'a FastOp,
    ) -> Option<Self> {
        let mut proof = Proof::default();
        let refill = match plan {
            Plan::Fixed(_) => {
                RefillPlan::Diamond(Diamond::compile(&mut proof, blocks, head, test, branch)?)
            }
            Plan::Projected(_) => {
                RefillPlan::Guarded(Guarded::compile(&mut proof, blocks, head, test, branch)?)
            }
        };
        Some(Self { proof, refill })
    }

    #[inline(never)]
    pub(super) unsafe fn run(
        &self,
        cpu: &mut Cpu,
        plan: &Plan,
        parts: &[&[FastOp]],
        full: u32,
        slot: usize,
        budget: u32,
    ) -> Option<Progress> {
        let (max_steps, cc) = match &self.refill {
            RefillPlan::Diamond(d) => (d.max_steps, d.latch.x),
            RefillPlan::Guarded(g) => (g.cost, g.cc),
        };
        // Reserve a complete pass, including the most expensive arm at
        // each fork. Charge each Jcc only when its successor can run.
        let (mut steps, mut links, mut tail, mut left) = (0, 0, slot, 0);
        let mut scratch = projected::Scratch::default();
        while budget - steps >= full + max_steps + u32::from(steps != 0) {
            if unsafe { plan.execute(cpu, parts, &mut scratch) }.is_none() {
                break;
            }
            links += (parts.len() - 1) as u32 + u32::from(steps != 0);
            steps += full - u32::from(steps == 0);
            tail = slot;
            let result = unsafe {
                match &self.refill {
                    RefillPlan::Diamond(d) => d.advance(cpu, &mut steps, &mut links, &mut tail),
                    RefillPlan::Guarded(g) => g.advance(cpu, &mut steps, &mut links, &mut tail),
                }
            };
            if let Err(remaining) = result {
                // advance counted the full block, excluding its final
                // branch. Remove exactly the suffix still to execute.
                steps -= remaining as u32;
                left = remaining;
                break;
            }
            if cpu.eval_cc_u8(cc) {
                break;
            }
        }
        (steps != 0).then(|| {
            progress(
                &STREAMS,
                steps,
                links,
                if left == 0 {
                    Resume::Branch(tail)
                } else {
                    Resume::Before(tail, left)
                },
            )
        })
    }
}
