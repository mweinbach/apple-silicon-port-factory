//! Differential tests over a real stamped graph. Both arms return to one
//! shared tail. One exits through a direct jump and one through a register.
use super::*;
use crate::emu::fast::loops::scalar;

#[path = "chain_tests/indexed.rs"]
mod indexed;
#[path = "chain_tests/predicates.rs"]
mod predicates;
#[path = "chain_tests/transfers.rs"]
mod transfers;

fn graph(near: bool) -> (Box<BlockCache>, [u64; 4], u32) {
    let head = guest(|a| {
        a.set_prefer_short_branch(!near);
        let mut start = a.create_label();
        let mut odd = a.create_label();
        let mut tail = a.create_label();
        a.set_label(&mut start).unwrap();
        a.add(rax, 1).unwrap();
        a.test(al, 1).unwrap();
        a.jnz(odd).unwrap();
        a.add(r8, rax).unwrap();
        a.mov(r9, r8).unwrap();
        a.jmp(tail).unwrap();
        a.set_label(&mut odd).unwrap();
        a.xor(r8, rax).unwrap();
        a.mov(r9, r8).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut tail).unwrap();
        a.mov(qword_ptr(rdi), r8).unwrap();
        a.sub(ecx, 1).unwrap();
        a.cmp(ecx, 0).unwrap();
        a.jne(start).unwrap();
    });
    stamp(head)
}

fn stamp<const N: usize>(head: u64) -> (Box<BlockCache>, [u64; N], u32) {
    let mut bc = Box::new(BlockCache::new());
    let epoch = bc.sync_fast_gen(loops::MODE_BIT);
    let mut ips = [0; N];
    let mut next = head;
    for ip in &mut ips {
        *ip = next;
        let (off, len) = unsafe { BlockCache::get(&mut *bc, next, &mut 0) }
            .ok()
            .unwrap();
        let (tag, writes) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, len).unwrap();
        assert_eq!(scalar::count(tag) + 1, len);
        let entry = &mut bc.index[BlockCache::slot(next)];
        entry.fast_gen = epoch;
        entry.burst_tag = tag;
        entry.burst_data = writes;
        let end = bc.ops[off + len - 1];
        scalar::prepare_edges(entry, &end);
        next = end.ip + u64::from(end.len);
    }
    for ip in ips {
        assert_eq!(bc.index[BlockCache::slot(ip)].ip, ip);
    }
    (bc, ips, epoch)
}

#[test]
fn scalar_chain_uses_product_overflow_and_retains_earlier_compare_flags() {
    let head = guest(|a| {
        let mut stop = a.create_label();
        a.cmp(al, 5).unwrap();
        a.je(stop).unwrap();
        a.imul_3(r8, rdx, -1).unwrap();
        a.jo(stop).unwrap();
        a.mov(r9, r8).unwrap();
        a.jne(stop).unwrap();
        a.set_label(&mut stop).unwrap();
        a.nop().unwrap();
    });
    let (bc, ips, epoch) = stamp::<3>(head);
    for x in [0, 1, 4, 6, 127, 255] {
        for y in [0, 7, i64::MIN as u64, i64::MAX as u64, u64::MAX] {
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = head;
            cpu.gpr[0] = x;
            cpu.gpr[2] = y;
            let mut expected = cpu.clone();
            expected.update_flags_sub(x, 5, 8);
            let overflow = y == i64::MIN as u64;
            expected.cf = overflow;
            expected.of = overflow;
            let result =
                unsafe { scalar::run_chain(&mut cpu, &bc, BlockCache::slot(head), epoch, 9) };
            let links = if overflow { 1 } else { 2 };
            assert_eq!(
                (result.chains, result.steps, result.done),
                (links, 2 * links + 1, 1)
            );
            assert_eq!(result.slot, BlockCache::slot(ips[links as usize]));
            assert_eq!(cpu.gpr[8], y.wrapping_neg());
            assert_eq!(cpu.gpr[9], if overflow { 0 } else { y.wrapping_neg() });
            assert_eq!(cpu.rflags(), expected.rflags());
            assert_eq!(cpu.pfv, expected.pfv);
        }
    }
}

#[test]
fn scalar_chain_preserves_compare_through_flag_neutral_branch_and_failed_store() {
    let head = guest(|a| {
        let mut stop = a.create_label();
        a.cmp(eax, 1).unwrap();
        a.je(stop).unwrap();
        a.mov(r10, rcx).unwrap();
        a.je(stop).unwrap();
        a.mov(qword_ptr(rdi), r10).unwrap();
        a.sub(rdx, 1).unwrap();
        a.jne(stop).unwrap();
        a.set_label(&mut stop).unwrap();
        a.nop().unwrap();
    });
    let (bc, ips, epoch) = stamp::<3>(head);
    for lhs in [0, 2, 0x8000_0000, u64::MAX] {
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.zf = true;
        cpu.df = true;
        cpu.jx.lb_on = 0;
        cpu.gpr[0] = lhs;
        cpu.gpr[1] = 0x8012_3456_78ab_cdef;
        // An invalid address must decline before the store. A valid
        // unaligned destination now completes in the table.
        cpu.gpr[7] = 1;
        let mut expected = cpu.clone();
        let mut unaligned = cpu.clone();
        expected.update_flags_sub(lhs, 1, 32);
        let result = unsafe { scalar::run_chain(&mut cpu, &bc, BlockCache::slot(head), epoch, 9) };
        assert_eq!((result.chains, result.steps, result.done), (2, 4, 0));
        assert_eq!(result.table_chains, 2);
        assert_eq!(result.slot, BlockCache::slot(ips[2]));
        assert_eq!(cpu.rip, ips[2]);
        assert_eq!(cpu.gpr[10], cpu.gpr[1]);
        assert_eq!(cpu.rflags(), expected.rflags());
        assert_eq!(cpu.pfv, expected.pfv);
        let mut mem = [0xccu8; 10];
        unaligned.gpr[7] = mem.as_mut_ptr() as u64 + 1;
        let advanced =
            unsafe { scalar::run_chain(&mut unaligned, &bc, BlockCache::slot(head), epoch, 9) };
        assert_eq!((advanced.chains, advanced.steps, advanced.done), (2, 6, 2));
        assert_eq!(advanced.table_chains, 2);
        assert_eq!(advanced.slot, BlockCache::slot(ips[2]));
        assert_eq!(unaligned.rip, ips[2]);
        assert_eq!(&mem[1..9], &unaligned.gpr[1].to_le_bytes());
        assert_eq!((mem[0], mem[9]), (0xcc, 0xcc));
        let difference = expected.update_flags_sub(0, 1, 64);
        assert_eq!(unaligned.gpr[2], difference);
        assert_eq!(unaligned.rflags(), expected.rflags());
        assert_eq!(unaligned.pfv, expected.pfv);
    }
}

#[test]
fn scalar_chain_matches_both_arms_register_targets_and_partial_guards_at_every_cut() {
    for near in [false, true] {
        let (mut bc, ips, epoch) = graph(near);
        let slots = ips.map(BlockCache::slot);
        let entries = slots.map(|slot| bc.index[slot]);
        let start = entries[0];
        bc.scalar_edges.publish(start.burst_tag);
        for track in [0, 1] {
            for misalignment in [0, 1, 7] {
                let mut memory = [0u64; 4];
                let mut initial = Cpu::new_zeroed();
                initial.gpr[0] = u64::MAX - 3;
                initial.gpr[1] = 9;
                initial.gpr[7] = memory.as_mut_ptr() as u64 + misalignment;
                initial.gpr[8] = 0x98bc_1f23_ffff_ffff;
                initial.gpr[10] = ips[3];
                initial.last_bits.fill(8);
                initial.jx.lb_on = track;
                initial.df = true;
                initial.rip = ips[0];
                for budget in 1..=94 {
                    let mut run = |enabled: bool| {
                        memory.fill(0xcafe_beef_1357_2468);
                        for (slot, entry) in slots.into_iter().zip(entries) {
                            bc.index[slot] = entry;
                            if !enabled {
                                bc.index[slot].burst_tag = 0;
                            }
                        }
                        let mut cpu = initial.clone();
                        TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                        let e = unsafe {
                            interp_burst(
                                &mut cpu,
                                &mut *bc,
                                slots[0],
                                start.off as usize,
                                start.len as usize,
                                epoch,
                                budget,
                            )
                        };
                        assert!((1..=budget).contains(&e.steps));
                        let fx = match e.fx {
                            fast::Fx::Done => (0, 0),
                            fast::Fx::JccNear(t) => (1, t),
                            fast::Fx::Jmp(t) => (2, t),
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
                            memory,
                        )
                    };
                    let expected = run(false);
                    for _ in 0..2 {
                        assert_eq!(
                            expected,
                            run(true),
                            "budget={budget} near={near} align={misalignment} tracking={track}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_calls_and_returns_follow_real_guest_stack_at_every_cut() {
    for indirect in [false, true] {
        for pop in [0, 16] {
            for rewrite in [false, true] {
                let head = guest(|a| {
                    let mut callee = a.create_label();
                    a.cmp(eax, 9).unwrap();
                    if indirect {
                        a.call(r11)
                    } else {
                        a.call(callee)
                    }
                    .unwrap();
                    a.mov(r9d, 13).unwrap();
                    a.jmp(r10).unwrap();
                    a.set_label(&mut callee).unwrap();
                    a.mov(r8, qword_ptr(rsp)).unwrap();
                    if rewrite {
                        a.mov(qword_ptr(rsp), r10).unwrap();
                    }
                    if pop == 0 { a.ret() } else { a.ret_1(pop) }.unwrap();
                });
                let (mut bc, ips, epoch) = stamp::<3>(head);
                let slots = ips.map(BlockCache::slot);
                let entries = slots.map(|s| bc.index[s]);
                let first = entries[0];
                for (change, track) in (0..5).flat_map(|change| [(change, 0), (change, 1)]) {
                    for misalign in [0, 1, 7] {
                        let mut stack = [0x85u64; 8];
                        let mut initial = Cpu::new_zeroed();
                        initial.rip = head;
                        initial.gpr[0] = 10;
                        initial.gpr[4] = stack.as_mut_ptr() as u64 + 24 + misalign;
                        initial.gpr[10] = 0x10; // replacement return destination, never dereferenced
                        initial.gpr[11] = ips[2];
                        initial.last_bits.fill(8);
                        initial.jx.lb_on = track;
                        initial.df = true;
                        for budget in 1..=11 {
                            let mut run = |enabled: bool| {
                                stack.fill(0x85);
                                for (s, entry) in slots.into_iter().zip(entries) {
                                    bc.index[s] = entry;
                                    if !enabled {
                                        bc.index[s].burst_tag = 0;
                                    }
                                }
                                match change {
                                    1 => bc.index[slots[2]].fast_gen = 0,  // no callee stamp
                                    2 => bc.index[slots[1]].fast_gen = 0,  // no return stamp
                                    3 => bc.index[slots[1]].burst_tag = 0, // ordinary continuation
                                    4 => bc.index[slots[2]].burst_tag = 0, // ordinary callee
                                    _ => {}
                                }
                                let mut cpu = initial.clone();
                                TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                                let e = unsafe {
                                    interp_burst(
                                        &mut cpu,
                                        &mut *bc,
                                        slots[0],
                                        first.off as usize,
                                        first.len as usize,
                                        epoch,
                                        budget,
                                    )
                                };
                                assert!((1..=budget).contains(&e.steps));
                                let fx = match e.fx {
                                    fast::Fx::Done => (0, 0),
                                    fast::Fx::Call(t) => (1, t),
                                    fast::Fx::Jmp(t) => (2, t),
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
                                    stack,
                                )
                            };
                            assert_eq!(
                                run(false), run(true),
                                "call_reg={indirect} pop={pop} track={track} change={change} overwrite={rewrite} misalign={misalign} budget={budget}"
                            );
                        }
                    }
                }
            }
        }
    }
}

fn call_graph(indirect: bool) -> (Box<BlockCache>, [u64; 3], u32) {
    let head = guest(|a| {
        let mut callee = a.create_label();
        a.cmp(eax, 7).unwrap();
        if indirect {
            a.call(r11)
        } else {
            a.call(callee)
        }
        .unwrap();
        a.mov(r9d, 13).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut callee).unwrap();
        a.mov(r8, rsp).unwrap();
        a.ret_1(16).unwrap();
    });
    stamp::<3>(head)
}

#[test]
fn cached_direct_calls_pass_the_new_stack_pointer_into_the_callee() {
    for framed in [false, true] {
        let head = guest(|a| {
            let mut callee = a.create_label();
            a.cmp(eax, 1).unwrap();
            a.call(callee).unwrap();
            a.mov(r9d, 7).unwrap();
            a.ret().unwrap();
            a.set_label(&mut callee).unwrap();
            a.push(rbp).unwrap();
            if framed {
                a.push(r15).unwrap();
                a.sub(rsp, 40).unwrap();
                a.lea(rbp, qword_ptr(rsp + 24)).unwrap();
            } else {
                a.mov(rbp, rsp).unwrap();
            }
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let [call, _, callee] = ips.map(BlockCache::slot);
        bc.scalar_edges.publish(bc.index[call].burst_tag);
        let first = bc.index[callee].off as usize;
        let setup = bc.arm_tokens[first];
        assert_eq!(setup as u8, 24 | 128);
        let n = if framed { 4 } else { 2 };
        for (shift, budget) in [(0, n + 3), (8, n + 3), (1, n + 3), (16, n + 2), (24, n + 3)] {
            let mut stack = [0x7777_8888_9999_aaaau64; 24];
            let mut expected = stack;
            let base = stack.as_mut_ptr() as u64;
            let top = base + 128 + shift;
            let mut cpu = Cpu::new_zeroed();
            cpu.jx.lb_on = 0;
            cpu.rip = head;
            cpu.gpr[4] = top;
            cpu.gpr[5] = 0x1234_0000_5678_9999;
            cpu.gpr[15] = 0xfefe_caca_8080_eeee;
            let mut reference = cpu.clone();
            reference.update_flags_sub(0, 1, 32);
            let p = unsafe { scalar::run_chain(&mut cpu, &bc, call, epoch, budget) };
            if budget == n + 2 {
                assert_eq!((p.slot, p.steps, p.done, p.table_chains), (call, 1, 1, 0));
            } else {
                reference.gpr[4] = top - 8;
                unsafe {
                    core::ptr::write_unaligned(
                        expected.as_mut_ptr().byte_add((top - base - 8) as usize),
                        ips[1],
                    )
                };
                if shift == 1 {
                    // The call accepts the unaligned slot. The callee's
                    // PUSH must still decline it without writing anything.
                    assert_eq!((p.slot, p.steps, p.done, p.table_chains), (callee, 2, 0, 1));
                } else {
                    let k = ((top - base) / 8) as usize;
                    expected[k - 2] = reference.gpr[5];
                    if framed {
                        expected[k - 3] = reference.gpr[15];
                        reference.gpr[4] = reference.update_flags_sub(top - 24, 40, 64);
                        reference.gpr[5] = reference.gpr[4] + 24;
                    } else {
                        reference.gpr[4] = top - 16;
                        reference.gpr[5] = top - 16;
                    }
                    assert_eq!(
                        (p.slot, p.steps, p.done, p.table_chains),
                        (callee, n + 2, n as usize, 1)
                    );
                }
            }
            assert_eq!(stack, expected);
            assert_eq!(cpu.gpr, reference.gpr);
            assert_eq!(cpu.rflags(), reference.rflags());
            assert_eq!(cpu.pfv, reference.pfv);
            let branch = &bc.ops[bc.index[call].off as usize + 1];
            assert_eq!(bc.scalar_edges.first_token(branch, true), Some(setup | 2));
            assert_eq!(bc.arm_tokens[first], setup);
        }
    }
}

#[test]
fn scalar_calls_link_both_edges_and_guard_the_original_stack_access() {
    for indirect in [false, true] {
        let (mut bc, ips, epoch) = call_graph(indirect);
        let head = ips[0];
        let [call, after, callee] = ips.map(BlockCache::slot);
        let good = bc.index[callee];
        for skew in 0..16 {
            for change in 0..5 {
                bc.index[callee] = good;
                let mut stack = [0x85u8; 96];
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                let stack_top = stack.as_mut_ptr() as u64 + 24 + skew;
                cpu.gpr[4] = stack_top;
                cpu.gpr[11] = ips[2];
                cpu.rip = head;
                match change {
                    1 => bc.index[callee].gen = 1,
                    2 => bc.index[callee].fast_gen = 0,
                    3 => bc.index[callee].off = bc.index[call].off,
                    4 => bc.index[callee].len = 1,
                    _ => {}
                }
                let r = unsafe { scalar::run_chain(&mut cpu, &bc, call, epoch, 6) };
                let mut expected = [0x85u8; 96];
                if change == 0 {
                    assert_eq!(
                        (r.slot, r.steps, r.chains, r.table_chains),
                        (after, 5, 2, 2)
                    );
                    assert_eq!(
                        (cpu.gpr[4], cpu.gpr[8], cpu.gpr[9]),
                        (stack_top + 16, stack_top - 8, 13)
                    );
                    expected[16 + skew as usize..24 + skew as usize]
                        .copy_from_slice(&ips[1].to_le_bytes());
                } else {
                    assert_eq!((r.slot, r.steps, r.chains), (call, 1, 0));
                    assert_eq!(cpu.gpr[4], stack_top);
                }
                assert_eq!(stack, expected);
            }
        }
        bc.index[callee] = good;
        for slot in [call, callee] {
            for stack_top in [0, 7, 0xffff, (1 << 47) + 1, u64::MAX] {
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                cpu.gpr[4] = stack_top;
                cpu.gpr[11] = ips[2];
                cpu.rip = bc.index[slot].ip;
                let r = unsafe { scalar::run_chain(&mut cpu, &bc, slot, epoch, 6) };
                assert_eq!((r.slot, r.steps, r.chains), (slot, 1, 0));
                assert_eq!(cpu.gpr[4], stack_top);
            }
        }
    }
}

#[test]
fn warmed_calls_guard_each_new_stack_and_the_live_budget_before_writing() {
    let (mut bc, ips, epoch) = call_graph(false);
    let head = ips[0];
    let [call, after, callee] = ips.map(BlockCache::slot);
    let tail = bc.index[call].off as usize + 1;
    bc.scalar_edges.publish(bc.index[call].burst_tag);
    let mut stack = [0x85u8; 96];
    let mut cpu = Cpu::new_zeroed();
    cpu.jx.lb_on = 0;
    cpu.rip = head;
    cpu.gpr[4] = stack.as_mut_ptr() as u64 + 24;
    let cold = unsafe { scalar::run_chain(&mut cpu, &bc, call, epoch, 6) };
    assert_eq!((cold.slot, cold.steps, cold.chains), (after, 5, 2));
    assert!(bc.scalar_edges.cached(&bc.ops[tail], true));
    // A cold native transfer could no longer prove the callee.
    bc.index[call].taken_slot = 0;
    for skew in 0..16 {
        for budget in 2..=6 {
            stack.fill(0x85);
            let mut cpu = Cpu::new_zeroed();
            cpu.jx.lb_on = 0;
            cpu.rip = head;
            let stack_top = stack.as_mut_ptr() as u64 + 24 + skew;
            cpu.gpr[4] = stack_top;
            let r = unsafe { scalar::run_chain(&mut cpu, &bc, call, epoch, budget) };
            let mut expected = [0x85; 96];
            if budget >= 4 {
                let at = 16 + skew as usize;
                expected[at..at + 8].copy_from_slice(&ips[1].to_le_bytes());
                assert_eq!(cpu.gpr[8], stack_top - 8);
            }
            let actual = (r.slot, r.steps, r.chains, r.table_chains, cpu.gpr[4]);
            let want = match budget {
                2 | 3 => (call, 1, 0, 0, stack_top),
                4 | 5 => (callee, 3, 1, 1, stack_top - 8),
                _ => (after, 5, 2, 2, stack_top + 16),
            };
            assert_eq!(actual, want, "skew={skew} budget={budget}");
            assert_eq!(stack, expected);
        }
    }
    for stack_top in [0, 7, 0x1_0007, (1 << 47) + 1, u64::MAX] {
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = head;
        cpu.gpr[4] = stack_top;
        let r = unsafe { scalar::run_chain(&mut cpu, &bc, call, epoch, 6) };
        assert_eq!(
            (r.slot, r.steps, r.chains, cpu.gpr[4]),
            (call, 1, 0, stack_top)
        );
    }
}

#[test]
fn register_call_resolves_old_rsp_before_pushing_the_return() {
    let head = guest(|a| {
        a.test(eax, eax).unwrap();
        a.call(rsp).unwrap();
        a.mov(r8, rsp).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, [start, end], epoch) = stamp::<2>(head);
    let from = BlockCache::slot(start);
    // Give the synthetic callee the IP held in RSP. The actual
    // instruction bytes and the writable guest stack stay separate.
    let mut stack = [0x85u64; 8];
    let base = stack.as_mut_ptr() as u64;
    let mut e = bc.index[BlockCache::slot(end)];
    for i in 1..stack.len() {
        let stack_top = base + (i * 8) as u64;
        let to = BlockCache::slot(stack_top);
        if to == from {
            continue;
        }
        e.ip = stack_top;
        bc.index[to] = e;
        bc.ops[e.off as usize].ip = stack_top;
        bc.scalar_edges.publish(e.burst_tag);
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = start;
        cpu.gpr[4] = stack_top;
        let r = unsafe { scalar::run_chain(&mut cpu, &bc, from, epoch, 4) };
        assert_eq!((r.slot, r.steps, r.table_chains), (to, 3, 1));
        assert_eq!(
            (cpu.gpr[4], cpu.gpr[8], stack[i - 1]),
            (stack_top - 8, stack_top - 8, end)
        );
        return;
    }
    panic!("no distinct cache slot for the synthetic stack");
}

#[test]
fn scalar_conflicting_terminators_replace_only_the_selected_arm_and_charge_the_right_prefix() {
    let head = guest(|a| {
        for (nops, result) in [(0, 1), (30, 3)] {
            let mut taken = a.create_label();
            for _ in 0..nops {
                a.nop().unwrap();
            }
            a.test(eax, eax).unwrap();
            a.je(taken).unwrap();
            a.mov(r8d, result).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut taken).unwrap();
            a.mov(r8d, result + 1).unwrap();
            a.jmp(r10).unwrap();
        }
    });
    let (mut bc, ips, epoch) = stamp::<6>(head);
    let slots = ips.map(BlockCache::slot);
    let short = bc.index[slots[0]];
    let long = bc.index[slots[3]];
    assert_eq!((short.len, long.len), (2, 32));
    // A 4,096-operation separation aliases the direct map on both
    // platforms. Keep both blocks and the generation live throughout.
    let first = short.off as usize + 1;
    let other = first + 4096;
    let original = long.off as usize;
    bc.ops.copy_within(original..original + 32, other - 31);
    bc.arm_tokens
        .copy_within(original..original + 32, other - 31);
    bc.index[slots[3]].off = (other - 31) as u32;
    bc.scalar_edges.publish(short.burst_tag);
    let run = |bc: &BlockCache, big: bool, take: bool, budget: u32| {
        let from = if big { 3 } else { 0 };
        let len = if big { 32 } else { 2 };
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ips[from];
        cpu.gpr[0] = u64::from(!take);
        cpu.gpr[10] = 0x1234;
        cpu.jx.lb_on = 0;
        let p = unsafe { scalar::run_chain(&mut cpu, bc, slots[from], epoch, budget) };
        if budget <= len + 1 {
            assert_eq!((p.table_chains, p.steps, p.slot), (0, len - 1, slots[from]));
            assert_eq!(cpu.gpr[8], 0);
        } else {
            assert_eq!((p.table_chains, p.steps), (1, len + 1));
            assert_eq!(p.slot, slots[from + 1 + usize::from(take)]);
            assert_eq!(cpu.gpr[8], 1 + 2 * u64::from(big) + u64::from(take));
        }
    };
    for take in [false, true] {
        run(&bc, false, take, 4);
    }
    for (big, take) in [(true, false), (true, true), (false, true), (false, false)] {
        let (own, evicted, len) = if big {
            (other, first, 32)
        } else {
            (first, other, 2)
        };
        let opposite = bc.scalar_edges.cached(&bc.ops[own], !take);
        for budget in [len + 2, len + 1, len + 2, len + 1] {
            run(&bc, big, take, budget);
            assert!(bc.scalar_edges.cached(&bc.ops[own], take));
            assert!(!bc.scalar_edges.cached(&bc.ops[evicted], take));
            assert_eq!(bc.scalar_edges.cached(&bc.ops[own], !take), opposite);
        }
    }
}

#[test]
fn direct_links_reuse_only_the_matching_arm_and_recheck_the_live_budget() {
    let (mut bc, ips, epoch) = graph(false);
    let [start, fall, taken, _] = ips.map(BlockCache::slot);
    let entry = bc.index[start];
    let terminal = entry.off as usize + usize::from(entry.len) - 1;
    bc.scalar_edges.publish(entry.burst_tag);
    let run = |bc: &BlockCache, odd: bool, budget: u32| {
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = ips[0];
        cpu.gpr[0] = u64::from(!odd);
        let p = unsafe { scalar::run_chain(&mut cpu, bc, start, epoch, budget) };
        (p.table_chains, p.slot, p.steps, cpu.gpr[8])
    };
    assert_eq!(run(&bc, true, 5), (0, start, 2, 0));
    assert!(!bc.scalar_edges.cached(&bc.ops[terminal], true));
    assert_eq!(run(&bc, true, 6), (1, taken, 5, 1));
    assert!(bc.scalar_edges.cached(&bc.ops[terminal], true));
    assert!(!bc.scalar_edges.cached(&bc.ops[terminal], false));
    assert_eq!(run(&bc, false, 6), (1, fall, 5, 2));
    assert!(bc.scalar_edges.cached(&bc.ops[terminal], false));
    // Dropping the non-semantic hints forces a cold table transfer to
    // miss. Warm proofs remain usable in either direction.
    bc.index[start].taken_slot = 0;
    bc.index[start].fall_slot = 0;
    for odd in [false, true] {
        assert_eq!(run(&bc, odd, 5), (0, start, 2, 0));
        assert_eq!(
            run(&bc, odd, 6),
            if odd {
                (1, taken, 5, 1)
            } else {
                (1, fall, 5, 2)
            }
        );
    }
    bc.scalar_edges.publish(0);
    assert!(!bc.scalar_edges.cached(&bc.ops[terminal], false));
    assert!(!bc.scalar_edges.cached(&bc.ops[terminal], true));
    assert_eq!(run(&bc, true, 6), (0, taken, 5, 1));
    bc.index[taken].fast_gen = 0;
    assert_eq!(run(&bc, true, 6), (0, start, 2, 0));
}

#[test]
fn xmm_transfers_can_cross_a_cached_branch_and_stop_at_the_store() {
    let head = guest(|a| {
        let mut taken = a.create_label();
        a.cmp(ecx, 1).unwrap();
        a.movups(xmm15, xmmword_ptr(rsi)).unwrap();
        a.je(taken).unwrap();
        a.movups(xmmword_ptr(rdi), xmm15).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut taken).unwrap();
        a.movdqu(xmmword_ptr(rdi + 1), xmm15).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<3>(head);
    let start = BlockCache::slot(head);
    bc.scalar_edges.publish(bc.index[start].burst_tag);
    for taken in [false, true] {
        let offset = usize::from(taken);
        for valid in [true, false, true] {
            let mut data: [u8; 32] = core::array::from_fn(|i| i as u8 ^ 0xf7);
            let mut expected = data;
            let loaded = u128::from_le_bytes(data[3..19].try_into().unwrap());
            if valid {
                expected.copy_within(3..19, 4 + offset);
            }
            let mut cpu = Cpu::new_zeroed();
            cpu.jx.lb_on = 0;
            cpu.gpr[1] = offset as u64;
            cpu.gpr[6] = data.as_mut_ptr() as u64 + 3;
            cpu.gpr[7] = if valid {
                data.as_mut_ptr() as u64 + 4
            } else {
                (1 << 47) - 15
            };
            cpu.ymm_hi[15] = u128::MAX;
            cpu.jx.ymm_dirty = 1 << 15;
            cpu.rip = head;
            let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 5) };
            assert_eq!(p.table_chains, 1);
            assert_eq!(p.slot, BlockCache::slot(ips[1 + offset]));
            assert_eq!(
                (p.steps, p.done),
                (3 + u32::from(valid), usize::from(valid))
            );
            assert_eq!(cpu.zf, taken);
            assert_eq!((cpu.xmm[15], cpu.ymm_hi[15]), (loaded, u128::MAX));
            assert_eq!(cpu.jx.ymm_dirty, 1 << 15);
            assert_eq!(data, expected);
        }
    }
}

#[test]
fn colliding_direct_sources_do_not_share_a_destination() {
    let (mut bc, ips, epoch) = graph(false);
    let [start, fall, taken, tail] = ips.map(BlockCache::slot);
    let entry = bc.index[start];
    // Place the second three-op block exactly one macOS bank farther
    // into the same arena (also collides in the smaller iOS bank).
    let other = entry.off as usize + (1 << 12);
    let from = bc.index[fall].off as usize;
    assert_eq!((entry.len, bc.index[fall].len), (3, 3));
    bc.ops.copy_within(from..from + 3, other);
    bc.arm_tokens.copy_within(from..from + 3, other);
    bc.index[fall].off = other as u32;
    bc.scalar_edges.publish(entry.burst_tag);
    for slot in [start, fall, start, fall] {
        let mut dst = 0u64;
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = bc.index[slot].ip;
        cpu.gpr[7] = core::ptr::from_mut(&mut dst) as u64;
        cpu.gpr[8] = 4;
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, slot, epoch, 7) };
        assert_eq!(p.table_chains, 1);
        if slot == start {
            assert_eq!((p.slot, p.steps, dst), (taken, 5, 0));
        } else {
            assert_eq!((p.slot, p.steps, dst), (tail, 6, 4));
        }
        for source in [start, fall] {
            let op = &bc.ops[bc.index[source].off as usize + 2];
            assert_eq!(bc.scalar_edges.cached(op, true), source == slot);
        }
    }
}

#[test]
fn decoding_and_mode_changes_retire_cached_scalar_destinations() {
    let (mut bc, ips, epoch) = graph(true);
    let start = BlockCache::slot(ips[0]);
    let entry = bc.index[start];
    let terminal = entry.off as usize + usize::from(entry.len) - 1;
    bc.scalar_edges.publish(entry.burst_tag);
    let prime = |bc: &BlockCache| {
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = ips[0];
        let p = unsafe { scalar::run_chain(&mut cpu, bc, start, epoch, 6) };
        assert_eq!(p.table_chains, 1);
        assert!(bc.scalar_edges.cached(&bc.ops[terminal], true));
    };
    prime(&bc);
    let missing = guest(|a| {
        a.mov(eax, 4).unwrap();
    });
    assert!(unsafe { BlockCache::get(&mut *bc, missing, &mut 0) }.is_ok());
    assert!(!bc.scalar_edges.cached(&bc.ops[terminal], true));
    prime(&bc);
    assert_ne!(epoch, bc.sync_fast_gen(0));
    assert!(!bc.scalar_edges.cached(&bc.ops[terminal], true));
}

#[test]
fn scalar_chain_checks_target_stamp_and_budget_before_charging_the_branch() {
    let (mut bc, ips, epoch) = graph(false);
    let start = BlockCache::slot(ips[0]);
    let target = BlockCache::slot(ips[2]);
    let good = bc.index[target];
    for (bad, track) in (0..9).flat_map(|bad| [(bad, 0), (bad, 1)]) {
        bc.index[target] = good;
        bc.index[start].len = 3;
        let mut budget = 6;
        match bad {
            0 => bc.index[target].ip ^= 1,
            1 => bc.index[target].fast_gen = epoch.wrapping_sub(1),
            2 => bc.index[target].gen = 1,
            3 => bc.index[target].burst_tag = loops::TAG,
            4 => bc.index[target].off = bc.index[start].off,
            5 => bc.index[target].len = 1,
            6 => budget -= 1,
            8 => bc.index[start].len += 1,
            _ => {}
        }
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ips[0];
        cpu.jx.lb_on = track;
        let result = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, budget) };
        assert_eq!(result.table_chains, u32::from(bad == 7 && track == 0));
        if bad == 7 {
            assert_eq!(
                (result.slot, result.steps, result.done, result.chains),
                (target, 5, 2, 1)
            );
            assert_eq!(cpu.gpr[8], 1);
        } else {
            assert_eq!(
                (result.slot, result.steps, result.done, result.chains),
                (start, 2, 2, 0)
            );
            assert_eq!(cpu.gpr[8], 0);
        }
    }
}

#[test]
fn scalar_table_links_choose_the_same_successor_for_every_width_and_condition() {
    let (mut bc, ips, epoch) = graph(false);
    let [start, fall, taken, tail] = ips.map(BlockCache::slot);
    let off = bc.index[start].off as usize;
    let mut reference = Cpu::new_zeroed();
    assert_eq!(bc.ops[off + 2].kind, fast::K_JCC);
    let add = bc.ops[off].x;
    let test = bc.ops[off + 1].x;
    let cmp = bc.ops[bc.index[tail].off as usize + 2].x;
    assert_ne!(test, cmp);
    for track in [0, 1] {
        for (sub, same) in [(test, false), (test, true), (cmp, false), (add, false)] {
            for w in [8, 16, 32, 64] {
                let sign = 1u64 << (w - 1);
                let cases = [
                    0,
                    1,
                    3,
                    129,
                    sign - 1,
                    sign,
                    sign + 1,
                    u64::MAX,
                    0xb608_421f_8694_1242,
                ];
                let cmp = &mut bc.ops[off + 1];
                cmp.kind = if sub == add {
                    fast::K_ALU_RR
                } else {
                    fast::K_CMPJ_RR
                };
                cmp.w = w;
                cmp.x = sub;
                cmp.r1 = if same { cmp.r0 } else { 2 };
                for cc in 1..=16 {
                    bc.ops[off + 2].x = cc;
                    let (tag, mask) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 3).unwrap();
                    assert_eq!(tag, bc.index[start].burst_tag);
                    bc.index[start].burst_data = mask;
                    for a in cases {
                        for b in cases {
                            if sub == add {
                                reference.update_flags_add(a, b, w as u32);
                            } else {
                                reference.cmp_or_test(sub, a, if same { a } else { b }, w as u32);
                            }
                            let target = if reference.eval_cc_u8(cc) {
                                taken
                            } else {
                                fall
                            };
                            let mut cpu = Cpu::new_zeroed();
                            cpu.jx.lb_on = track;
                            cpu.gpr[0] = a.wrapping_sub(1);
                            cpu.gpr[2] = b;
                            cpu.rip = ips[0];
                            let r = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 6) };
                            assert_eq!(
                                (r.slot, r.steps, r.done, r.chains),
                                (target, 5, 2, 1),
                                "track={track} sub={sub} w={w} cc={cc} a={a:x} b={b:x}"
                            );
                            assert_eq!(
                                r.table_chains,
                                u32::from(track == 0 && !matches!(cc, 11 | 12))
                            );
                            assert_eq!(cpu.rip, bc.index[target].ip);
                            // A cut after the condition must retain the real
                            // operands, including unused upper GPR bits.
                            if same && b == 0 {
                                let mut cut = Cpu::new_zeroed();
                                cut.jx.lb_on = track;
                                cut.rip = ips[0];
                                cut.gpr[0] = a.wrapping_sub(1);
                                let r =
                                    unsafe { scalar::run_chain(&mut cut, &bc, start, epoch, 3) };
                                assert_eq!((r.steps, r.done, r.chains), (2, 2, 0));
                                assert_eq!(cut.rflags(), reference.rflags());
                                assert_eq!(cut.pfv, reference.pfv);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn immediate_compare_links_preserve_narrow_flags_on_either_arm_or_budget_cut() {
    let (mut bc, ips, epoch) = graph(true);
    let [start, fall, taken, tail] = ips.map(BlockCache::slot);
    let off = bc.index[start].off as usize;
    let cmp = bc.ops[bc.index[tail].off as usize + 2].x;
    let mut reference = Cpu::new_zeroed();
    for w in [8, 16, 32, 64] {
        let sign = 1u64 << (w - 1);
        for cc in 1..=16 {
            for imm in [0, 1, sign - 1, sign, u64::MAX] {
                bc.ops[off + 1].kind = fast::K_CMPJ_RI;
                bc.ops[off + 1].x = cmp;
                bc.ops[off + 1].imm = imm;
                bc.ops[off + 1].w = w;
                bc.ops[off + 2].x = cc;
                let (tag, writes) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 3).unwrap();
                bc.index[start].burst_tag = tag;
                bc.index[start].burst_data = writes;
                bc.scalar_edges.publish(tag);
                let row = bc.arm_tokens[off + 1] as u8;
                if matches!(cc, 3..=8 | 13..=16) {
                    assert!((114..=123).contains(&(row & 127)) && row & 128 != 0);
                } else {
                    assert_eq!(row, 65);
                }
                for a in [
                    0,
                    1,
                    sign - 1,
                    sign,
                    sign + 1,
                    u64::MAX,
                    0xdead_beef_8001_1280,
                ] {
                    reference.cmp_or_test(cmp, a, imm, w as u32);
                    let target = if reference.eval_cc_u8(cc) {
                        taken
                    } else {
                        fall
                    };
                    // Repeat the full budget for a second visit to a warm edge.
                    for (track, budget) in [(0, 3), (0, 5), (0, 6), (0, 6), (1, 3), (1, 6)] {
                        let mut cpu = Cpu::new_zeroed();
                        cpu.jx.lb_on = track;
                        cpu.gpr[0] = a.wrapping_sub(1);
                        cpu.rip = ips[0];
                        let r = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, budget) };
                        if budget < 6 {
                            assert_eq!((r.slot, r.steps, r.done, r.chains), (start, 2, 2, 0));
                            assert_eq!(cpu.rflags(), reference.rflags());
                            assert_eq!(cpu.pfv, reference.pfv);
                        } else {
                            assert_eq!((r.slot, r.steps, r.done, r.chains), (target, 5, 2, 1));
                            assert_eq!(
                                r.table_chains,
                                u32::from(track == 0 && !matches!(cc, 11 | 12))
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_table_links_require_a_proven_final_flag_producer() {
    for form in 0..15 {
        let head = guest(|a| {
            let mut taken = a.create_label();
            match form {
                0 => a.cmp(qword_ptr(rdi), rax),
                1 => a.test(qword_ptr(rdi), rax),
                2 => a.sub(eax, edx),
                3 => a.and(eax, edx),
                4 => a.cmp(rax, rdx),
                5 => a.cmp(word_ptr(rdi), 0x101),
                6 => a.sub(qword_ptr(rdi), 1),
                7 => a.and(byte_ptr(rdi), 15),
                8 => a.add(qword_ptr(rdi), rax),
                9 => a.add(eax, dword_ptr(rdi)),
                10 => a.add(word_ptr(rdi), 0x101),
                11 => {
                    a.cmp(rax, rdx).unwrap();
                    a.adc(edx, 0)
                }
                12 => {
                    a.cmp(rax, rdx).unwrap();
                    a.sbb(rax, 0)
                }
                13 => {
                    a.cmp(rax, rdx).unwrap();
                    a.shl(rdx, cl)
                }
                _ => {
                    a.cmp(rax, rdx).unwrap();
                    a.imul_2(rax, rdx)
                }
            }
            .unwrap();
            // Overwrite the old operands. Branching must use the snapshots.
            a.mov(eax, 6).unwrap();
            a.mov(edx, 7).unwrap();
            a.jbe(taken).unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut taken).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (bc, ips, epoch) = stamp::<3>(head);
        let [first, fall, taken] = ips.map(BlockCache::slot);
        let e = bc.index[first];
        let off = e.off as usize;
        let len = e.len as usize;
        for x in [0u64, 1, 2, 0x8000_0000, 0xffff_ffff_ffff_fffc, u64::MAX] {
            for y in [0u64, 1, 63, 64, 0x8000_0001, u64::MAX] {
                let mut word = y;
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                cpu.rip = head;
                cpu.gpr[0] = x;
                cpu.gpr[1] = y;
                cpu.gpr[2] = y;
                cpu.gpr[7] = core::ptr::addr_of_mut!(word) as u64;
                let mut reference = cpu.clone();
                for op in &bc.ops[off..off + len - 1] {
                    assert!(matches!(
                        unsafe { fast::exec(&mut reference, op) },
                        fast::Fx::Done
                    ));
                }
                let target = if reference.eval_cc_u8(bc.ops[off + len - 1].x) {
                    taken
                } else {
                    fall
                };
                let expected = word;
                word = y;
                let r = unsafe { scalar::run_chain(&mut cpu, &bc, first, epoch, len as u32 + 2) };
                assert_eq!(
                    (r.slot, r.done, r.steps, r.chains),
                    (target, 1, len as u32 + 1, 1),
                    "form={form} x={x:x} y={y:x}"
                );
                assert_eq!(r.table_chains, u32::from(form < 13), "form={form}");
                assert_eq!(cpu.rflags(), reference.rflags());
                assert_eq!(cpu.gpr[9], if target == taken { 2 } else { 1 });
                assert_eq!(word, expected);
            }
        }
    }
}

#[test]
fn scalar_switch_forwards_only_the_matching_index_and_reloads_each_offset() {
    for spill in [false, true] {
        for matching in [false, true] {
            let head = guest(|a| {
                let mut other = a.create_label();
                a.cmp(if matching { r13 } else { r12 }, 3).unwrap();
                a.ja(other).unwrap();
                a.lea(rcx, qword_ptr(rdx)).unwrap();
                a.movsxd(rax, dword_ptr(rcx + r13 * 4)).unwrap();
                a.add(rax, rcx).unwrap();
                if spill {
                    a.mov(qword_ptr(rdi + 3), rax).unwrap();
                }
                a.jmp(rax).unwrap();
                a.mov(r9d, 1).unwrap();
                a.ret().unwrap();
                a.set_label(&mut other).unwrap();
                a.mov(r9d, 2).unwrap();
            });
            let (mut bc, ips, epoch) = stamp::<4>(head);
            let [start, lookup, first, second] = ips.map(BlockCache::slot);
            let source = bc.index[start].off as usize;
            let off = bc.index[lookup].off as usize;
            let len = bc.index[lookup].len as usize;
            // The test arena has 2 KiB of writable storage per guest.
            // Model a resolved RIP-relative LEA and negative signed offsets.
            let base = head + 1025;
            bc.ops[off].base = fast::RNONE;
            bc.ops[off].disp = base as i64;
            let (tag, mask) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, len).unwrap();
            bc.index[lookup].burst_tag = tag;
            bc.index[lookup].burst_data = mask;
            bc.scalar_edges.publish(tag);
            let token = bc.arm_tokens[off];
            assert_eq!(token >> 12, 2 + u16::from(spill));
            let before_jump = 5 + u32::from(spill);
            for (index, dest, valid) in [
                (0, 2, true),
                (1, 3, true),
                (1, 2, false),
                (1, 2, true),
                (0, 3, true),
            ] {
                let delta = ips[dest].wrapping_sub(base) as i32;
                unsafe { core::ptr::write_unaligned((base + index * 4) as *mut i32, delta) };
                for budget in [
                    before_jump + 3,
                    before_jump,
                    before_jump + 1,
                    before_jump + 2,
                ] {
                    let mut output = [0x55u8; 16];
                    let mut cpu = Cpu::new_zeroed();
                    cpu.jx.lb_on = 0;
                    cpu.rip = head;
                    cpu.gpr[7] = if valid { output.as_mut_ptr() as u64 } else { 0 };
                    cpu.gpr[13] = index;
                    let mut expected = cpu.clone();
                    let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, budget) };
                    let mut bytes = [0x55u8; 16];
                    if budget == before_jump {
                        assert_eq!((p.slot, p.steps, p.done, p.table_chains), (start, 1, 1, 0));
                        expected.update_flags_sub(if matching { index } else { 0 }, 3, 64);
                    } else {
                        expected.gpr[1] = base;
                        expected.gpr[0] = expected.update_flags_add(delta as u64, base, 64);
                        if spill && valid {
                            bytes[3..11].copy_from_slice(&ips[dest].to_le_bytes());
                        }
                        if spill && !valid {
                            assert_eq!(
                                (p.slot, p.steps, p.done, p.table_chains),
                                (lookup, 5, 3, 1)
                            );
                        } else if budget < before_jump + 3 {
                            assert_eq!(
                                (p.slot, p.steps, p.done, p.table_chains),
                                (lookup, before_jump, len - 1, 1)
                            );
                        } else {
                            let next = if dest == 2 { first } else { second };
                            assert_eq!(
                                (p.slot, p.steps, p.done, p.table_chains),
                                (next, before_jump + 2, 1, 2)
                            );
                            expected.gpr[9] = (dest - 1) as u64;
                        }
                    }
                    assert_eq!(output, bytes);
                    assert_eq!(cpu.gpr, expected.gpr);
                    assert_eq!(cpu.rflags(), expected.rflags());
                    assert_eq!(cpu.pfv, expected.pfv);
                    let cached = bc
                        .scalar_edges
                        .first_token(&bc.ops[source + 1], false)
                        .unwrap();
                    assert_eq!(cached, token | (u16::from(matching) << 14));
                    assert_eq!(bc.arm_tokens[off], token);
                }
            }
        }
    }
}

#[test]
fn scalar_table_links_validate_a_register_target_on_each_taken_arm() {
    let (mut bc, ips, epoch) = graph(true);
    let [first, _, via, tail] = ips.map(BlockCache::slot);
    let saved = bc.index[tail];
    let mut word = 0u64;
    for bad in 0..6 {
        bc.index[tail] = saved;
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = ips[0];
        cpu.gpr[7] = core::ptr::addr_of_mut!(word) as u64;
        cpu.gpr[10] = ips[3];
        match bad {
            0 => cpu.gpr[10] = 0x10,
            1 => bc.index[tail].ip ^= 1,
            2 => bc.index[tail].fast_gen = 0,
            3 => bc.index[tail].gen = 1,
            4 => bc.index[tail].off = bc.index[via].off,
            _ => {}
        }
        word = u64::MAX;
        let r = unsafe { scalar::run_chain(&mut cpu, &bc, first, epoch, 10) };
        if bad == 5 {
            assert_eq!((r.slot, r.steps, r.done, r.table_chains), (tail, 9, 3, 2));
            assert_eq!(word, 1);
        } else {
            assert_eq!((r.slot, r.steps, r.done, r.table_chains), (via, 5, 2, 1));
            assert_eq!(word, u64::MAX);
        }
    }
}

#[test]
fn scalar_partial_links_use_only_the_flag_supplied_by_the_last_producer() {
    for producer in 0..8 {
        for cc in 1..=8 {
            let head = guest(|a| {
                let mut target = a.create_label();
                a.cmp(ebx, 17).unwrap();
                match producer {
                    0 => a.bt(ax, cx),
                    1 => a.bt(edx, 37i32),
                    2 => a.imul_2(rax, rcx),
                    3 => a.imul_3(rax, rdx, -3),
                    4 => a.bsf(r8, rax),
                    5 => a.bsr(r8, rax),
                    6 => a.tzcnt(r8, rax),
                    _ => a.lzcnt(r8, rax),
                }
                .unwrap();
                a.mov(eax, 0).unwrap();
                a.mov(ecx, 0).unwrap();
                match cc {
                    1 => a.jo(target),
                    2 => a.jno(target),
                    3 => a.jb(target),
                    4 => a.jae(target),
                    5 => a.je(target),
                    6 => a.jne(target),
                    7 => a.jbe(target),
                    _ => a.ja(target),
                }
                .unwrap();
                a.mov(r9d, 1).unwrap();
                a.jmp(r10).unwrap();
                a.set_label(&mut target).unwrap();
                a.mov(r9d, 2).unwrap();
                a.jmp(r10).unwrap();
            });
            let (bc, ips, epoch) = stamp::<3>(head);
            let [start, fall, taken] = ips.map(BlockCache::slot);
            let off = bc.index[start].off as usize;
            let proved = match cc {
                1 | 2 => matches!(producer, 2 | 3),
                3 | 4 => producer != 5,
                5 | 6 => producer >= 4,
                _ => false,
            };
            for x in [0, 1, 17, 32, 0x8000, 1u64 << 63, u64::MAX] {
                for y in [0, 1, 15, 16, 31, 63, 255, u64::MAX] {
                    let mut cpu = Cpu::new_zeroed();
                    cpu.jx.lb_on = 0;
                    cpu.rip = head;
                    cpu.gpr[0] = x;
                    cpu.gpr[1] = y;
                    cpu.gpr[2] = x;
                    cpu.gpr[3] = x;
                    let mut expected = cpu.clone();
                    for op in &bc.ops[off..off + 4] {
                        assert!(matches!(
                            unsafe { fast::exec(&mut expected, op) },
                            fast::Fx::Done
                        ));
                    }
                    let take = expected.eval_cc_u8(cc);
                    let r = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 7) };
                    assert_eq!(r.slot, if take { taken } else { fall });
                    assert_eq!(
                        (r.steps, r.chains, r.table_chains),
                        (6, 1, u32::from(proved)),
                        "producer={producer} cc={cc} x={x:x} y={y:x}"
                    );
                    expected.gpr[9] = if take { 2 } else { 1 };
                    assert_eq!(cpu.gpr, expected.gpr);
                    assert_eq!(cpu.rflags(), expected.rflags());
                    assert_eq!(cpu.pfv, expected.pfv);
                }
            }
        }
    }
}

#[test]
fn scalar_increment_keeps_old_carry_across_links_and_guard_exits() {
    let head = guest(|a| {
        let mut b = a.create_label();
        a.cmp(rax, rdx).unwrap();
        a.jmp(b).unwrap();
        a.set_label(&mut b).unwrap();
        let mut c = a.create_label();
        a.inc(r9b).unwrap();
        a.jmp(c).unwrap();
        a.set_label(&mut c).unwrap();
        let mut d = a.create_label();
        a.dec(r10d).unwrap();
        a.jmp(d).unwrap();
        a.set_label(&mut d).unwrap();
        a.mov(r11w, word_ptr(rdi)).unwrap();
        a.jmp(r12).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<4>(head);
    let start = BlockCache::slot(head);
    bc.scalar_edges.publish(bc.index[start].burst_tag);
    for track in [0, 1] {
        for x in [0, 1] {
            for y in [0x7f, 0xff, 0x8000_0000, u64::MAX] {
                for budget in 2..=9 {
                    let mut cpu = Cpu::new_zeroed();
                    cpu.jx.lb_on = track;
                    cpu.rip = head;
                    cpu.cf = x != 0;
                    cpu.gpr[0] = x;
                    cpu.gpr[2] = 1;
                    cpu.gpr[7] = 1;
                    cpu.gpr[9] = y;
                    cpu.gpr[10] = y;
                    let mut expected = cpu.clone();
                    let links = ((budget - 2) / 2).min(3);
                    for &ip in &ips[..(links as usize + 1).min(3)] {
                        let e = bc.index[BlockCache::slot(ip)];
                        assert!(matches!(
                            unsafe { fast::exec(&mut expected, &bc.ops[e.off as usize]) },
                            fast::Fx::Done
                        ));
                    }
                    let actual = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, budget) };
                    let done = usize::from(links < 3);
                    assert_eq!(
                        (actual.chains, actual.steps, actual.done),
                        (links, 2 * links + done as u32, done)
                    );
                    assert_eq!(actual.table_chains, if track == 0 { links } else { 0 });
                    assert_eq!(cpu.rip, ips[links as usize]);
                    assert_eq!(cpu.gpr, expected.gpr);
                    assert_eq!(cpu.last_bits, expected.last_bits);
                    assert_eq!(cpu.rflags(), expected.rflags());
                    assert_eq!(cpu.pfv, expected.pfv);
                }
            }
        }
    }
}

#[test]
fn scalar_partial_flags_cross_stamped_jumps_and_restart_before_a_guard() {
    let head = guest(|a| {
        let mut next = a.create_label();
        a.sub(rax, rdx).unwrap();
        a.jmp(next).unwrap();
        a.set_label(&mut next).unwrap();
        let mut next = a.create_label();
        a.tzcnt(r10d, ecx).unwrap();
        a.jmp(next).unwrap();
        a.set_label(&mut next).unwrap();
        let mut next = a.create_label();
        a.imul_3(r11, rsi, -1).unwrap();
        a.jmp(next).unwrap();
        a.set_label(&mut next).unwrap();
        let mut next = a.create_label();
        a.bsr(r9, rdi).unwrap();
        a.jmp(next).unwrap();
        a.set_label(&mut next).unwrap();
        a.mov(rax, qword_ptr(r8)).unwrap();
        a.jmp(r12).unwrap();
    });
    let (bc, ips, epoch) = stamp::<5>(head);
    for track in [0, 1] {
        for x in [0, 1, 2, 1 << 63, u64::MAX] {
            for y in [0, 8, 1 << 32, u64::MAX] {
                for z in [1, 1 << 63] {
                    for scan in [0, 1, 1 << 46] {
                        for budget in 2..=11 {
                            let mut cpu = Cpu::new_zeroed();
                            cpu.jx.lb_on = track;
                            cpu.rip = head;
                            cpu.gpr[0] = x;
                            cpu.gpr[1] = y;
                            cpu.gpr[2] = 1;
                            cpu.gpr[6] = z;
                            cpu.gpr[7] = scan;
                            cpu.gpr[8] = 1;
                            cpu.gpr[9] = u64::MAX;
                            cpu.last_bits[9] = 8;
                            let mut expected = cpu.clone();
                            let links = ((budget - 2) / 2).min(4);
                            for &ip in &ips[..(links as usize + 1).min(4)] {
                                let entry = bc.index[BlockCache::slot(ip)];
                                let op = &bc.ops[entry.off as usize];
                                assert!(matches!(
                                    unsafe { fast::exec(&mut expected, op) },
                                    fast::Fx::Done
                                ));
                            }
                            let actual = unsafe {
                                scalar::run_chain(
                                    &mut cpu,
                                    &bc,
                                    BlockCache::slot(head),
                                    epoch,
                                    budget,
                                )
                            };
                            let done = usize::from(links < 4);
                            assert_eq!(
                                (actual.chains, actual.steps, actual.done),
                                (links, 2 * links + done as u32, done)
                            );
                            assert_eq!(actual.table_chains, if track == 0 { links } else { 0 });
                            assert_eq!(cpu.rip, ips[links as usize]);
                            assert_eq!(cpu.gpr, expected.gpr);
                            assert_eq!(cpu.last_bits, expected.last_bits);
                            assert_eq!(cpu.rflags(), expected.rflags());
                            assert_eq!(cpu.pfv, expected.pfv);
                        }
                    }
                }
            }
        }
    }
}
