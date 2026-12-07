//! Stay inside the scalar interpreter over already-stamped branch targets.
//! Always leave an actual instruction for the outer dispatcher. A missed
//! successor, budget cut or failed memory guard resumes at that instruction.

use super::*;

pub(in crate::emu) struct Progress {
    pub slot: usize,
    pub done: usize,
    pub steps: u32,
    #[cfg(test)]
    pub chains: u32,
}

// SAFETY: the caller validated the initial stamp and allowed a complete
// prefix plus its following instruction. A burst cannot decode, reallocate
// the arenas or change the mode epoch.
#[inline(never)]
pub(in crate::emu) unsafe fn run_chain(
    cpu: &mut Cpu,
    cache: &BlockCache,
    mut slot: usize,
    epoch: u32,
    mut budget: u32,
) -> Progress {
    let start = budget;
    let mut flags = Pending::default();
    let mut links = 0;
    let mut entry = &cache.index[slot];
    let done = loop {
        let n = count(entry.burst_tag);
        let off = entry.off as usize;
        let ops = unsafe { cache.ops.as_ptr().add(off) };
        let tokens = unsafe { cache.arm_tokens.as_ptr().add(off) };
        debug_assert!(n > 0 && n < entry.len as usize && (n as u32) < budget);
        debug_assert_eq!(entry.fast_gen, epoch);
        let done = unsafe {
            one(
                cpu,
                ops,
                tokens,
                entry.burst_tag,
                entry.burst_data,
                &mut flags,
            )
        };
        budget -= done as u32;
        if done + 1 != entry.len as usize || budget < 3 {
            break done;
        }
        // A flag-killing suffix can never be one of these terminators.
        let branch = unsafe { &*ops.add(done) };
        let target = match branch.kind {
            K_JCC if !unsafe { flags.taken(cpu, branch.x) } => {
                branch.ip.wrapping_add(u64::from(branch.len))
            }
            K_JCC | K_JMP => branch.imm,
            K_JMP_R => cpu.gpr[(branch.r0 & 15) as usize],
            _ => break done,
        };
        let next = BlockCache::slot(target);
        let e = &cache.index[next];
        let len = count(e.burst_tag);
        if e.ip != target
            || e.fast_gen != epoch
            || e.gen != 0
            || !(FIRST..=LAST).contains(&e.burst_tag)
            || len == 0
            || len >= e.len as usize
            || len as u32 + 1 >= budget
            || cache.ops[e.off as usize].ip != target
        {
            break done;
        }
        // Both paths have a current stamp. Charge the real branch only
        // after proving we can enter the next prefix in this same burst.
        cpu.rip = target;
        budget -= 1;
        slot = next;
        entry = e;
        links += 1;
    };
    unsafe { flags.commit(cpu) };
    let steps = start - budget;
    SCALAR_PREFIX.record(u64::from(steps - links));
    if links != 0 {
        SCALAR_LINK.record(u64::from(links));
    }
    Progress {
        slot,
        done,
        steps,
        #[cfg(test)]
        chains: links,
    }
}
