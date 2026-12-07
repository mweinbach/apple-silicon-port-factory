//! Join straight-line blocks separated only by the decoder's length limit.
//! Any of the two or three entries may be stamped last. A plan records all
//! arena offsets, so eviction or re-decoding forces a miss in the same epoch.
//! Only immutable, independently admitted entries can participate.

use super::super::TAG as LOOP_TAG;
use super::*;

// On the first trip, an initialization sequence and the first part of a
// loop can fill one decoder block. The branch may therefore be in a later
// block even when the loop would fit by itself. Adjacent arena allocations
// are only a discovery hint. Both layouts must have live routing stamps.
#[cold]
fn remember_setup(index: &mut [BlkEntry], arena: &[FastOp], tail: usize, epoch: u32) -> Option<()> {
    let blocks = Blocks {
        index,
        arena,
        epoch,
    };
    let end = *index.get(tail)?;
    let (_, suffix) = blocks.get(end.ip)?;
    let branch = suffix.last()?;
    if branch.kind != K_JCC || branch.imm >= end.ip {
        return None;
    }
    let off = (end.off as usize).checked_sub(BLK_MAX_INSNS)?;
    let (slot, first) = blocks.get(arena.get(off)?.ip)?;
    if index[slot].off as usize != off
        || first.len() != BLK_MAX_INSNS
        || next(first.last()?) != end.ip
        || matches!(index[slot].burst_tag, LOOP_TAG | SPLIT_TAG)
    {
        return None;
    }
    let prefix = first.iter().position(|op| op.ip == branch.imm)?;
    if prefix == 0 || first[..prefix].iter().any(|op| op.kind == K_GENERIC) {
        return None;
    }
    let body = arena.get(off + prefix..end.off as usize + suffix.len())?;
    if suffix.len() == 1 {
        // A decoder cut may be exactly between CMP and Jcc. Recreate
        // the independent head's encoding only in the planning copy.
        // A nonempty prefix leaves room for the branch in this array.
        let mut scratch = [FastOp::default(); BLK_MAX_INSNS];
        let joined = scratch.get_mut(..body.len())?;
        joined.copy_from_slice(body);
        fuse(joined);
        Kernel::compile(joined)?;
    } else {
        Kernel::compile(body)?;
    }
    index[slot].burst_tag = ENTRY_TAG;
    index[slot].burst_data = u16::from_le_bytes([prefix as u8, end.len]);
    Some(())
}

impl Plans {
    // Verify the original fallthrough edge as well as the independently
    // decoded loop. An old stamp, a replaced tail or an insufficient budget
    // must retain the ordinary layout and its exact partial resume slot.
    #[inline(never)]
    pub(in crate::emu) fn setup_boundary(
        &self,
        index: &[BlkEntry],
        arena: &[FastOp],
        start: u64,
        epoch: u32,
        budget: u32,
    ) -> Option<usize> {
        let blocks = Blocks {
            index,
            arena,
            epoch,
        };
        let (outer, first) = blocks.get(start)?;
        if epoch == 0 || index[outer].burst_tag != ENTRY_TAG {
            return None;
        }
        let [prefix, rest] = index[outer].burst_data.to_le_bytes();
        let prefix = usize::from(prefix);
        let total = BLK_MAX_INSNS + usize::from(rest);
        if first.len() != BLK_MAX_INSNS || prefix == 0 || rest == 0 || budget < total as u32 {
            return None;
        }
        let head = first.get(prefix)?.ip;
        let (old, suffix) = blocks.get(next(first.last()?))?;
        let branch = suffix.last()?;
        if suffix.len() != usize::from(rest)
            || branch.kind != K_JCC
            || branch.imm != head
            || index[old].off != index[outer].off.checked_add(BLK_MAX_INSNS as u32)?
        {
            return None;
        }
        let (main, body) = blocks.get(head)?;
        let entry = index[main];
        let plan = self.slots.get(usize::from(entry.burst_data))?.as_ref()?;
        let len = total - prefix;
        if plan.off != entry.off || usize::from(plan.len) != len {
            return None;
        }
        let end = if len <= BLK_MAX_INSNS {
            if entry.burst_tag != LOOP_TAG || body.len() != len {
                return None;
            }
            body.last()?
        } else {
            if entry.burst_tag != SPLIT_TAG || body.len() != BLK_MAX_INSNS {
                return None;
            }
            let (tail, part) = blocks.get(next(body.last()?))?;
            if plan.middle_off != u32::MAX
                || plan.tail_off != index[tail].off
                || part.len() + BLK_MAX_INSNS != len
            {
                return None;
            }
            part.last()?
        };
        (end.ip == branch.ip && end.kind == K_JCC && end.imm == head).then_some(prefix)
    }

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
        let _ = remember_setup(index, arena, stamped, epoch);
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
        // Normalize a compare split from its branch only for the proof.
        // Executing the cached blocks at a partial cut must still see the
        // original, unfused compare and the separate branch entry.
        fuse(&mut joined[len - 2..len]);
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
