//! Differential tests over a real stamped graph. Both arms return to one
//! shared tail. One exits through a direct jump and one through a register.
use super::*;
use crate::emu::fast::loops::scalar;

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
    let mut mem = [0x9807_6543_210f_edcbu64; 2];
    for lhs in [0, 2, 0x8000_0000, u64::MAX] {
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.zf = true;
        cpu.df = true;
        cpu.gpr[0] = lhs;
        cpu.gpr[1] = 0x8012_3456_78ab_cdef;
        cpu.gpr[7] = mem.as_mut_ptr() as u64 + 1;
        let mut expected = cpu.clone();
        expected.update_flags_sub(lhs, 1, 32);
        let result = unsafe { scalar::run_chain(&mut cpu, &bc, BlockCache::slot(head), epoch, 9) };
        assert_eq!((result.chains, result.steps, result.done), (2, 4, 0));
        assert_eq!(result.slot, BlockCache::slot(ips[2]));
        assert_eq!(cpu.rip, ips[2]);
        assert_eq!(cpu.gpr[10], cpu.gpr[1]);
        assert_eq!(cpu.rflags(), expected.rflags());
        assert_eq!(cpu.pfv, expected.pfv);
        assert_eq!(mem, [0x9807_6543_210f_edcb; 2]);
    }
}

#[test]
fn scalar_chain_matches_both_arms_register_targets_and_partial_guards_at_every_cut() {
    for near in [false, true] {
        let (mut bc, ips, epoch) = graph(near);
        let slots = ips.map(BlockCache::slot);
        let entries = slots.map(|slot| bc.index[slot]);
        let start = entries[0];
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
                    assert_eq!(
                        run(false),
                        run(true),
                        "budget={budget} near={near} align={misalignment} tracking={track}"
                    );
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
                for change in 0..5 {
                    for misalign in [0, 1, 7] {
                        let mut stack = [0x85u64; 8];
                        let mut initial = Cpu::new_zeroed();
                        initial.rip = head;
                        initial.gpr[0] = 10;
                        initial.gpr[4] = stack.as_mut_ptr() as u64 + 24 + misalign;
                        initial.gpr[10] = 0x10; // replacement return destination, never dereferenced
                        initial.gpr[11] = ips[2];
                        initial.last_bits.fill(8);
                        initial.jx.lb_on = 1;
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
                                "call_reg={indirect} pop={pop} change={change} overwrite={rewrite} misalign={misalign} budget={budget}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_chain_checks_target_stamp_and_budget_before_charging_the_branch() {
    let (mut bc, ips, epoch) = graph(false);
    let start = BlockCache::slot(ips[0]);
    let target = BlockCache::slot(ips[2]);
    let good = bc.index[target];
    for bad in 0..8 {
        bc.index[target] = good;
        let mut budget = 6;
        match bad {
            0 => bc.index[target].ip ^= 1,
            1 => bc.index[target].fast_gen = epoch.wrapping_sub(1),
            2 => bc.index[target].gen = 1,
            3 => bc.index[target].burst_tag = loops::TAG,
            4 => bc.index[target].off = bc.index[start].off,
            5 => bc.index[target].len = 1,
            6 => budget -= 1,
            _ => {}
        }
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ips[0];
        let result = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, budget) };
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
