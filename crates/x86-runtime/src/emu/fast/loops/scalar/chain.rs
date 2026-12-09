//! Stay inside the scalar interpreter over already-stamped branch targets.
//! A missed successor, budget cut or failed memory guard leaves a real
//! instruction for the outer dispatcher. A consumed RET exits at the
//! already-loaded address instead of reading the guest stack twice.

use super::*;

// The decode table is direct-mapped. The hints only identify a slot.
// Reuse a validated direct destination while the graph is unchanged.
// A computed jump must always prove its live target and epoch.
pub(in crate::emu) fn prepare_edges(entry: &mut BlkEntry, tail: &FastOp) {
    if !linkable(entry.burst_tag) {
        return;
    }
    if matches!(tail.kind, K_JCC | K_JMP | K_CALL) {
        entry.taken_slot = BlockCache::slot(tail.imm) as u32 + 1;
        if tail.kind == K_JCC {
            entry.fall_slot =
                BlockCache::slot(tail.ip.wrapping_add(u64::from(tail.len))) as u32 + 1;
        }
    }
}

pub(in crate::emu) struct Progress {
    pub slot: usize,
    /// An already consumed return or memory transfer may have to leave
    /// the stamped graph. Only used when done equals the block length.
    pub exit: Fx,
    pub done: usize,
    pub steps: u32,
    #[cfg(test)]
    pub chains: u32,
    #[cfg(test)]
    pub table_chains: u32,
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
    let mut exit = Fx::Done;
    let mut flags = Pending::default();
    let mut links = 0;
    let mut table_entries = 0u32;
    let mut table_chains = 0;
    let mut entry = &cache.index[slot];
    let graph = dispatch::links::Graph::new(cache, epoch);
    let graph = if cpu.jx.lb_on != 0 {
        core::ptr::null()
    } else {
        &graph
    };
    let done = loop {
        let mut ops = unsafe { cache.ops.as_ptr().add(entry.off as usize) };
        // A stamped transfer can be an entire block. Carry the saved
        // flag producer through it without dispatching an empty prefix.
        let mut loaded = None;
        let done = if entry.len == 1 {
            0
        } else {
            let n = count(entry.burst_tag);
            let off = entry.off as usize;
            let tokens = unsafe { cache.arm_tokens.as_ptr().add(off) };
            debug_assert!(n > 0 && n < entry.len as usize && (n as u32) < budget);
            debug_assert_eq!(entry.fast_gen, epoch);
            let mut cursor = dispatch::links::Cursor {
                entry,
                // Reserve the prefix and one stopping instruction. The next
                // link replaces this reservation only after every check.
                budget: budget - (n as u32 + 1),
                links,
                ..Default::default()
            };
            let progress =
                unsafe { dispatch::run(cpu, ops, tokens, n, &mut flags, graph, &mut cursor) };
            table_entries += 1;
            loaded = cursor.loaded_target;
            if cursor.links != links {
                table_chains += cursor.links - links;
                // The signed handler proved each slot and prefix. No guest
                // operation in the table observes RIP or changes the arena.
                slot = unsafe { cursor.entry.offset_from(cache.index.as_ptr()) } as usize;
                entry = &cache.index[slot];
                ops = unsafe { cache.ops.as_ptr().add(entry.off as usize) };
                cpu.rip = entry.ip;
                links = cursor.links;
                // Restore the final reservation. Only the operations
                // that passed their guards will be charged below.
                budget = cursor.budget + count(entry.burst_tag) as u32 + 1;
            }
            unsafe {
                finish(
                    cpu,
                    ops,
                    entry.burst_tag,
                    entry.burst_data,
                    &mut flags,
                    progress,
                )
            }
        };
        budget -= done as u32;
        if done + 1 != entry.len as usize || budget < 3 {
            break done;
        }
        // A flag-killing suffix can never be one of these terminators.
        let branch = unsafe { &*ops.add(done) };
        // A memory call can alias its own return slot. Prove that slot
        // before consuming the target, but leave it untouched until the
        // destination has also been validated.
        debug_assert!(loaded.is_none() || matches!(branch.kind, K_RET | K_JMP_M | K_CALL_M));
        let call = matches!(branch.kind, K_CALL | K_CALL_R | K_CALL_M);
        let new_rsp = cpu.gpr[4].wrapping_sub(8);
        if call && !is_valid_guest_range(new_rsp, 8) {
            break done;
        }
        let (target, hint) = match branch.kind {
            K_JCC if !unsafe { flags.taken(cpu, branch.x) } => (
                branch.ip.wrapping_add(u64::from(branch.len)),
                entry.fall_slot,
            ),
            K_JCC | K_JMP | K_CALL => (branch.imm, entry.taken_slot),
            K_JMP_R | K_CALL_R => (cpu.gpr[(branch.r0 & 15) as usize], 0),
            K_CALL_M | K_JMP_M => {
                let addr = cpu.faddr(branch);
                if !is_valid_guest_range(addr, 8) {
                    break done;
                }
                (
                    loaded.unwrap_or_else(|| unsafe { mem::load_acq(addr as usize, 64) }),
                    0,
                )
            }
            K_RET if is_valid_guest_range(cpu.gpr[4], 8) => {
                // The callee can overwrite the saved return address. Use
                // the real stack value, including for an unaligned frame.
                let rsp = cpu.gpr[4];
                let ip = loaded.unwrap_or_else(|| unsafe { mem::load_acq(rsp as usize, 64) });
                cpu.gpr[4] = rsp.wrapping_add(8 + branch.imm);
                cpu.rip = ip;
                (ip, 0)
            }
            _ => break done,
        };
        let next = if hint == 0 {
            BlockCache::slot(target)
        } else {
            hint as usize - 1
        };
        let e = &cache.index[next];
        if e.ip != target
            || e.fast_gen != epoch
            || e.gen != 0
            || cache.ops[e.off as usize].ip != target
        {
            // A consumed memory operand must never be read twice, even
            // if the next IP is a hook or the cache slot has been reused.
            // Match FastOp's sequential RIP for an outgoing call or jump.
            match branch.kind {
                K_RET => {}
                K_CALL_M | K_JMP_M => {
                    cpu.rip = branch.ip.wrapping_add(u64::from(branch.len));
                    exit = if call {
                        Fx::Call(target)
                    } else {
                        Fx::Jmp(target)
                    };
                }
                _ => break done,
            }
            budget -= 1;
            break done + 1;
        }
        // A counting loop can only return to its call/diamond header
        // through a backward JNE. Leave that edge to the region runner,
        // even when the header is also a legal scalar successor.
        if matches!(e.burst_tag, REGION_CALL | REGION_BRANCH)
            && branch.kind == K_JCC
            && branch.x == 6
            && target < branch.ip
        {
            break done;
        }
        let len = count(e.burst_tag);
        let single_branch = e.len == 1
            && matches!(
                cache.ops[e.off as usize].kind,
                K_JMP | K_JCC | K_CALL | K_RET
            );
        let enter = single_branch
            || (linkable(e.burst_tag)
                && len != 0
                && len < e.len as usize
                && len as u32 + 1 < budget);
        if !enter && !matches!(branch.kind, K_RET | K_CALL_M | K_JMP_M) {
            break done;
        }
        if call {
            let return_ip = branch.ip.wrapping_add(u64::from(branch.len));
            cpu.gpr[4] = new_rsp;
            unsafe { mem::store_rel(new_rsp as usize, 64, return_ip) };
        }
        // The new stamp is current. A consumed transfer to a block with
        // no suitable prefix resumes at that block's first FastOp.
        cpu.rip = target;
        budget -= 1;
        slot = next;
        entry = e;
        links += 1;
        if !enter {
            break 0;
        }
    };
    unsafe { flags.commit(cpu) };
    let steps = start - budget;
    if stats() {
        TABLE_ENTRIES.fetch_add(u64::from(table_entries), Ordering::Relaxed);
        TABLE_LINKS.fetch_add(u64::from(table_chains), Ordering::Relaxed);
    }
    SCALAR_PREFIX.record(u64::from(steps - links));
    if links != 0 {
        SCALAR_LINK.record(u64::from(links));
    }
    Progress {
        exit,
        slot,
        done,
        steps,
        #[cfg(test)]
        chains: links,
        #[cfg(test)]
        table_chains,
    }
}
