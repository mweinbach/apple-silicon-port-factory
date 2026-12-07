//! Join straight-line blocks separated only by the decoder's length limit.
//! Any of the two or three entries may be stamped last. A plan records all
//! arena offsets, so eviction or re-decoding forces a miss in the same epoch.
//! Only immutable, independently admitted entries can participate.

use super::*;

impl Plans {
    #[cold]
    pub(in crate::emu) fn attach_split(
        &mut self,
        index: &mut [BlkEntry],
        arena: &[FastOp],
        stamped: usize,
        epoch: u32,
    ) -> Option<()> {
        if epoch == 0 {
            return None;
        }
        let blocks = Blocks {
            index,
            arena,
            epoch,
        };
        let ip = index.get(stamped)?.ip;
        let (_, ops) = blocks.get(ip)?;
        let last = ops.last()?;
        let head = if last.kind == K_JCC && last.imm < ip {
            last.imm
        } else if ops.len() == BLK_MAX_INSNS {
            // The newly stamped block may be in the middle of a loop.
            let (_, after) = blocks.get(next(last))?;
            let end = after.last()?;
            if end.kind == K_JCC && end.imm < ip {
                end.imm
            } else {
                ip
            }
        } else {
            return None;
        };
        let (slot, first) = blocks.get(head)?;
        if first.len() != BLK_MAX_INSNS
            || !matches!(
                first[0].kind,
                K_MOVZX_RM | K_MOV_MR | K_ALU_RM | K_ALU_RI | K_PMOVX | K_VINT_RM | K_VSHUF_RM
            )
        {
            return None;
        }
        let (mut tail, second) = blocks.get(next(first.last()?))?;
        let mut joined = [FastOp::default(); MAX_LOOP_INSNS];
        let mut len = first.len() + second.len();
        joined[..first.len()].copy_from_slice(first);
        joined[first.len()..len].copy_from_slice(second);
        let mut middle_off = u32::MAX;
        let mut branch = second.last()?;
        if second.len() == BLK_MAX_INSNS && branch.kind != K_JCC {
            let (third_slot, third) = blocks.get(next(branch))?;
            if slot == tail || tail == third_slot {
                return None;
            }
            middle_off = index[tail].off;
            tail = third_slot;
            joined[len..len + third.len()].copy_from_slice(third);
            len += third.len();
            branch = third.last()?;
        }
        if slot == tail || branch.kind != K_JCC || branch.imm != head {
            return None;
        }
        // Preserve all blocks' existing FastOps. Fusing across the boundary
        // would change the baseline interpreter's budget and resume behavior.
        let id = self.prepare_cached(&joined[..len], index[slot].off, arena, index, epoch)?;
        let plan = self.slots[usize::from(id)].as_mut()?;
        plan.middle_off = middle_off;
        plan.tail_off = index[tail].off;
        index[slot].burst_tag = SPLIT_TAG;
        index[slot].burst_data = id;
        Some(())
    }

    /// # Safety
    /// The same guest memory and routing guarantees as the enclosing burst
    /// must hold until it dispatches the final conditional branch.
    #[inline(never)]
    pub(in crate::emu) unsafe fn run_split(
        &self,
        cpu: &mut Cpu,
        index: &[BlkEntry],
        arena: &[FastOp],
        head: u64,
        epoch: u32,
        budget: u32,
    ) -> Option<Progress> {
        if epoch == 0 || budget <= BLK_MAX_INSNS as u32 {
            return None;
        }
        let blocks = Blocks {
            index,
            arena,
            epoch,
        };
        let (slot, first) = blocks.get(head)?;
        let entry = index[slot];
        if entry.burst_tag != SPLIT_TAG || first.len() != BLK_MAX_INSNS {
            return None;
        }
        let id = entry.burst_data;
        let plan = self.slots.get(usize::from(id))?.as_ref()?;
        if budget < u32::from(plan.len) {
            return None;
        }
        let (mut tail, mut suffix) = blocks.get(next(first.last()?))?;
        let mut len = first.len();
        if plan.middle_off != u32::MAX {
            if suffix.len() != BLK_MAX_INSNS || plan.middle_off != index[tail].off {
                return None;
            }
            len += suffix.len();
            (tail, suffix) = blocks.get(next(suffix.last()?))?;
        }
        len += suffix.len();
        if plan.tail_off != index[tail].off || suffix.last()?.imm != head {
            return None;
        }
        let trips = unsafe { self.run(cpu, id, entry.off, len, budget) };
        if trips == 0 {
            return None;
        }
        Some(Progress {
            steps: trips * len as u32 - 1,
            #[cfg(test)]
            chains: trips * len.div_ceil(BLK_MAX_INSNS) as u32 - 1,
            resume: Resume::Branch(tail),
        })
    }
}
