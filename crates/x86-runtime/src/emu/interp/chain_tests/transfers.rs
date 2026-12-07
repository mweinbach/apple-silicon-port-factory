//! Compare linked paths with FastOp, including the outer dispatcher's
//! precise resume position and the effect of reading an indirect target.
use super::*;

fn compare_cuts<const N: usize>(
    bc: &mut BlockCache,
    ips: [u64; N],
    epoch: u32,
    initial: &Cpu,
    memory: &mut [u8],
    limit: u32,
) {
    let slots = ips.map(BlockCache::slot);
    let entries = slots.map(|slot| bc.index[slot]);
    let head = entries[0];
    let saved = memory.to_vec();
    bc.scalar_edges.publish(head.burst_tag);
    for budget in 1..=limit {
        let mut run = |enable: bool| {
            memory.copy_from_slice(&saved);
            for (slot, entry) in slots.into_iter().zip(entries) {
                bc.index[slot] = entry;
                if !enable {
                    bc.index[slot].burst_tag = 0;
                }
            }
            let mut cpu = initial.clone();
            TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
            let e = unsafe {
                interp_burst(
                    &mut cpu,
                    bc,
                    slots[0],
                    head.off as usize,
                    head.len as usize,
                    epoch,
                    budget,
                )
            };
            assert!((1..=budget).contains(&e.steps));
            let fx = match e.fx {
                fast::Fx::Done => (0, 0),
                fast::Fx::JccNear(t) => (1, t),
                fast::Fx::Jmp(t) => (2, t),
                fast::Fx::Call(t) => (3, t),
                _ => panic!("unexpected exit"),
            };
            let control = (
                fx,
                e.steps,
                e.last_ip,
                e.next_off,
                e.next_left,
                TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
            );
            (
                control,
                cpu.rip,
                cpu.gpr,
                cpu.last_bits,
                cpu.rflags(),
                cpu.pfv,
                memory.to_vec(),
            )
        };
        let expected = run(false);
        for _ in 0..2 {
            assert_eq!(run(true), expected, "budget={budget}");
        }
    }
    memory.copy_from_slice(&saved);
}

#[test]
fn scalar_transfer_crosses_single_branches_with_the_original_flags() {
    let head = guest(|a| {
        let mut low = a.create_label();
        let mut equal = a.create_label();
        let mut high = a.create_label();
        a.cmp(eax, 4).unwrap();
        a.jb(low).unwrap();
        a.jbe(equal).unwrap();
        a.jmp(high).unwrap();
        a.set_label(&mut low).unwrap();
        a.mov(r8d, 1).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut equal).unwrap();
        a.mov(r8d, 2).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut high).unwrap();
        a.mov(r8d, 3).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<6>(head);
    let slots = ips.map(BlockCache::slot);
    for track in [0, 1] {
        for (lhs, result, hops) in [(3, 1, 1), (4, 2, 2), (5, 3, 3)] {
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = head;
            cpu.gpr[0] = lhs;
            cpu.gpr[10] = 0x1234;
            cpu.jx.lb_on = track;
            cpu.last_bits.fill(8);
            compare_cuts(&mut bc, ips, epoch, &cpu, &mut [], 8);
            let mut expected = cpu.clone();
            expected.update_flags_sub(lhs, 4, 32);
            let p = unsafe { scalar::run_chain(&mut cpu, &bc, slots[0], epoch, 8) };
            assert_eq!(
                (p.slot, p.done, p.chains, p.steps),
                (slots[result + 2], 1, hops, hops + 2)
            );
            assert_eq!(cpu.gpr[8], result as u64);
            assert_eq!(cpu.rflags(), expected.rflags());
        }
    }
    // Neither a stale second hop nor a missing first target can be charged.
    for index in [2, 1] {
        bc.index[slots[index]].fast_gen = 0;
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.gpr[0] = 5;
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, slots[0], epoch, 8) };
        assert_eq!(
            (p.slot, p.steps, p.chains),
            (slots[index - 1], index as u32, index as u32 - 1)
        );
    }
}

#[test]
fn scalar_transfer_budget_bounds_a_jump_only_cycle() {
    let head = guest(|a| {
        let mut spin = a.create_label();
        a.add(rax, 1).unwrap();
        a.jmp(spin).unwrap();
        a.set_label(&mut spin).unwrap();
        a.jmp(spin).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<2>(head);
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = head;
    cpu.gpr[0] = u64::MAX;
    compare_cuts(&mut bc, ips, epoch, &cpu, &mut [], 48);
    let p = unsafe { scalar::run_chain(&mut cpu, &bc, BlockCache::slot(head), epoch, 1000) };
    assert_eq!(
        (p.slot, p.steps, p.chains, p.done),
        (BlockCache::slot(ips[1]), 998, 997, 0)
    );
    assert_eq!((cpu.gpr[0], cpu.cf, cpu.zf), (0, true, true));
}

#[test]
fn scalar_transfer_reads_each_memory_target_once_before_any_push() {
    for call in [false, true] {
        let head = guest(|a| {
            a.cmp(rax, 1).unwrap();
            if call {
                a.call(qword_ptr(r9 + rcx * 8 + 3))
            } else {
                a.jmp(qword_ptr(r9 + rcx * 8 + 3))
            }
            .unwrap();
            a.mov(r8d, 11).unwrap();
            a.jmp(r10).unwrap();
            a.mov(r8d, 12).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let [start, first, second] = ips.map(BlockCache::slot);
        let saved = bc.index[second];
        for track in [0, 1] {
            for skew in [0, 1, 7] {
                let mut bytes = [0x75u8; 64];
                let k = 24 + skew;
                let operand = bytes.as_mut_ptr() as u64 + k as u64;
                let mut initial = Cpu::new_zeroed();
                initial.jx.lb_on = track;
                initial.last_bits.fill(8);
                initial.rip = head;
                initial.gpr[1] = 2;
                initial.gpr[4] = operand + 8;
                initial.gpr[9] = operand - 19;
                initial.gpr[10] = 0x1234;
                // The target word is also the return slot. The target may
                // change, lose its prefix or leave this epoch between runs.
                for state in 0..5 {
                    bc.index[second] = saved;
                    match state {
                        1 => bc.index[second].burst_tag = 0,
                        2 => bc.index[second].fast_gen = 0,
                        3 => bc.index[second].off = bc.index[first].off,
                        _ => {}
                    }
                    let dst = if state == 4 { ips[1] } else { ips[2] };
                    bytes[k..k + 8].copy_from_slice(&dst.to_le_bytes());
                    compare_cuts(&mut bc, ips, epoch, &initial, &mut bytes, 6);
                    let mut cpu = initial.clone();
                    let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 6) };
                    let missed = matches!(state, 2 | 3);
                    if missed {
                        assert_eq!((p.slot, p.steps, p.done, p.chains), (start, 2, 2, 0));
                        match p.exit {
                            fast::Fx::Call(ip) if call => assert_eq!(ip, dst),
                            fast::Fx::Jmp(ip) if !call => assert_eq!(ip, dst),
                            _ => panic!("lost memory transfer"),
                        }
                        assert_eq!(cpu.rip, ips[1]);
                    } else {
                        let extra = usize::from(state != 1);
                        assert_eq!(
                            (p.slot, p.steps, p.done, p.chains),
                            (BlockCache::slot(dst), 2 + extra as u32, extra, 1)
                        );
                        assert!(matches!(p.exit, fast::Fx::Done));
                    }
                    assert_eq!(
                        p.table_chains,
                        u32::from(track == 0 && matches!(state, 0 | 4))
                    );
                    let pushed = call && !missed;
                    assert_eq!(cpu.gpr[4], if pushed { operand } else { operand + 8 });
                    assert_eq!(
                        u64::from_le_bytes(bytes[k..k + 8].try_into().unwrap()),
                        if pushed { ips[1] } else { dst }
                    );
                }
                for bad_stack in [false, true] {
                    if bad_stack && !call {
                        continue;
                    }
                    let mut cpu = initial.clone();
                    if bad_stack {
                        cpu.gpr[4] = 4;
                    } else {
                        cpu.gpr[9] = 0;
                    }
                    let old = bytes;
                    let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 6) };
                    assert_eq!((p.steps, p.done, p.chains), (1, 1, 0));
                    assert!(matches!(p.exit, fast::Fx::Done));
                    assert_eq!(bytes, old);
                }
            }
        }
    }
}

#[test]
fn indirect_hits_check_the_whole_target_and_apply_only_this_transfers_stack_effects() {
    let head = guest(|a| {
        a.cmp(rax, 1).unwrap();
        a.call(r11).unwrap();
        a.cmp(rax, 1).unwrap();
        a.jmp(r11).unwrap();
        a.cmp(rax, 1).unwrap();
        a.ret().unwrap();
        a.push(rbp).unwrap();
        a.mov(rbp, rsp).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<4>(head);
    let slots = ips.map(BlockCache::slot);
    let target = ips[3];
    let first = bc.index[slots[3]].off as usize;
    let setup = bc.arm_tokens[first];
    assert_eq!(setup as u8, 24 | 128);
    bc.scalar_edges.publish(bc.index[slots[0]].burst_tag);

    // A call may forward its new stack pointer to the frame setup. A
    // jump or return to that very same destination must use its own RSP.
    for source in [0, 1, 2, 0, 2, 1] {
        let mut stack = [0x78u64; 16];
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        let top = stack.as_mut_ptr() as u64 + 64;
        stack[8] = target;
        cpu.rip = ips[source];
        cpu.gpr[4] = top;
        cpu.gpr[5] = 0x1234;
        cpu.gpr[10] = 42;
        cpu.gpr[11] = target;
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, slots[source], epoch, 5) };
        let saved = 6 + source;
        let frame = top - 16 + 8 * source as u64;
        assert_eq!(
            (p.slot, p.steps, p.done, p.table_chains),
            (slots[3], 4, 2, 1)
        );
        assert_eq!((cpu.gpr[4], cpu.gpr[5]), (frame, frame));
        assert_eq!(stack[saved], 0x1234);
        if source == 0 {
            assert_eq!(stack[7], ips[1]);
        }
        assert_eq!(bc.scalar_edges.indirect_token(target), Some(setup));
        assert_eq!(bc.arm_tokens[first], setup);
        assert!(cpu.cf);
    }

    // Same hash bucket, then the same low 48 bits. Neither address
    // names a stamped block. A consumed RET has to expose the new IP.
    for wrong in [target ^ (1 << 28), target | (1 << 48), target | (1 << 63)] {
        let mut stack = [wrong; 4];
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = ips[2];
        let top = stack.as_mut_ptr() as u64;
        cpu.gpr[4] = top;
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, slots[2], epoch, 5) };
        assert_eq!((p.slot, p.steps, p.done, p.chains), (slots[2], 2, 2, 0));
        assert_eq!((cpu.rip, cpu.gpr[4]), (wrong, top + 8));
        assert_eq!(bc.scalar_edges.indirect_token(wrong), None);
        assert_eq!(bc.scalar_edges.indirect_token(target), Some(setup));
    }
    bc.scalar_edges.invalidate();
    assert_eq!(bc.scalar_edges.indirect_token(target), None);
}

#[test]
fn pop_return_and_resolved_indirect_loads_keep_exact_budget_and_resume_state() {
    let head = guest(|a| {
        a.pop(rbp).unwrap();
        a.ret_1(16).unwrap();
        a.cmp(rax, 7).unwrap();
        a.jmp(qword_ptr(rsi)).unwrap();
        a.mov(r9d, 5).unwrap();
        a.jmp(r10).unwrap();
        a.mov(r9d, 6).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<4>(head);
    let slots = ips.map(BlockCache::slot);
    let off = bc.index[slots[1]].off as usize;
    let mut stack = [0x98u8; 144];
    let align = stack.as_mut_ptr().align_offset(8);
    let bytes = &mut stack[align..];
    let base = bytes.as_mut_ptr() as u64;
    // Model a resolved RIP-relative address in writable storage.
    bc.ops[off + 1].base = fast::RNONE;
    bc.ops[off + 1].disp = (base + 9) as i64;
    scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 2).unwrap();
    for source in [0, 1] {
        for track in [0, 1] {
            for skew in 0..8 {
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = track;
                cpu.rip = ips[source];
                cpu.gpr[4] = base + 48 + skew;
                cpu.gpr[10] = 42;
                cpu.last_bits.fill(8);
                let at = if source == 0 { 56 + skew as usize } else { 9 };
                for dest in [2, 3, 2] {
                    bytes[at..at + 8].copy_from_slice(&ips[dest].to_le_bytes());
                    let mut order = ips;
                    order.swap(0, source);
                    compare_cuts(&mut bc, order, epoch, &cpu, bytes, 6);
                    if source != 0 || skew == 0 {
                        let mut actual = cpu.clone();
                        let p =
                            unsafe { scalar::run_chain(&mut actual, &bc, slots[source], epoch, 5) };
                        assert_eq!(
                            (p.slot, p.steps, p.table_chains),
                            (slots[dest], 3, u32::from(track == 0))
                        );
                        assert_eq!(actual.gpr[9], dest as u64 + 3);
                        assert_eq!(actual.gpr[4], cpu.gpr[4] + if source == 0 { 32 } else { 0 });
                    }
                }
            }
        }
    }
}
