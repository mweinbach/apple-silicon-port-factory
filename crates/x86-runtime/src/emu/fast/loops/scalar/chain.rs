//! Stay inside the scalar interpreter over already-stamped branch targets.
//! A missed successor, budget cut or failed memory guard leaves a real
//! instruction for the outer dispatcher. A consumed RET exits at the
//! already-loaded address instead of reading the guest stack twice.

use super::*;

pub(in crate::emu) struct Progress {
    pub slot: usize,
    /// Equal to the block length only after a return to an unstamped IP.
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
            K_JCC | K_JMP | K_CALL => branch.imm,
            K_JMP_R | K_CALL_R => cpu.gpr[(branch.r0 & 15) as usize],
            K_RET if is_valid_guest_range(cpu.gpr[4], 8) => {
                // The callee can overwrite the saved return address. Use
                // the real stack value, including for an unaligned frame.
                let rsp = cpu.gpr[4];
                let ip = unsafe { mem::load_acq(rsp as usize, 64) };
                cpu.gpr[4] = rsp.wrapping_add(8 + branch.imm);
                cpu.rip = ip;
                ip
            }
            _ => break done,
        };
        let next = BlockCache::slot(target);
        let e = &cache.index[next];
        if e.ip != target
            || e.fast_gen != epoch
            || e.gen != 0
            || cache.ops[e.off as usize].ip != target
        {
            if branch.kind == K_RET {
                budget -= 1;
                break done + 1;
            }
            break done;
        }
        let len = count(e.burst_tag);
        if !(FIRST..=LAST).contains(&e.burst_tag)
            || len == 0
            || len >= e.len as usize
            || len as u32 + 1 >= budget
        {
            if branch.kind == K_RET {
                // Stamped but not a complete scalar prefix. Let FastOp
                // start the continuation at its first guest instruction.
                budget -= 1;
                links += 1;
                slot = next;
                break 0;
            }
            break done;
        }
        if matches!(branch.kind, K_CALL | K_CALL_R) {
            let rsp = cpu.gpr[4].wrapping_sub(8);
            if !is_valid_guest_range(rsp, 8) {
                break done;
            }
            // We proved the callee independently eligible before changing
            // RSP. An unstamped host or hook goes through normal dispatch.
            let return_ip = branch.ip.wrapping_add(u64::from(branch.len));
            cpu.gpr[4] = rsp;
            unsafe { mem::store_rel(rsp as usize, 64, return_ip) };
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
