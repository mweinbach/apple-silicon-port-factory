//! Compare linked paths with FastOp, including the outer dispatcher's
//! precise resume position and the effect of reading an indirect target.
use super::*;

pub(super) fn compare_cuts<const N: usize>(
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
fn scalar_direct_links_span_the_full_arena_in_both_directions() {
    let head = guest(|a| {
        let mut start = a.create_label();
        let mut via = a.create_label();
        a.set_label(&mut start).unwrap();
        a.add(rax, 1).unwrap();
        a.cmp(edx, 7).unwrap();
        a.jb(via).unwrap();
        a.set_label(&mut via).unwrap();
        a.add(r8, rax).unwrap();
        a.mov(r9, r8).unwrap();
        a.jmp(start).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<2>(head);
    let [first, second] = ips.map(|ip| bc.index[BlockCache::slot(ip)]);
    assert_eq!((first.off, first.len, second.len), (0, 3, 3));
    // Place valid entries at the extremes of both arrays. Direct links
    // use the checked hints, so no search for a particular IP hash is needed.
    let last = bc.index.len() - 1;
    let high = bc.ops.len() - 3;
    let old = second.off as usize;
    bc.ops.copy_within(old..old + 3, high);
    bc.arm_tokens.copy_within(old..old + 3, high);
    bc.index[0] = first;
    bc.index[0].taken_slot = last as u32 + 1;
    bc.index[0].fall_slot = last as u32 + 1;
    bc.index[last] = second;
    bc.index[last].off = high as u32;
    bc.index[last].taken_slot = 1;
    bc.scalar_edges.publish(first.burst_tag);

    // Both outcomes have the same guest destination. Populate each
    // half of the pair, then force the remaining cuts to use warm hits.
    for input in [0, 7] {
        for budget in (3..=130).rev() {
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = head;
            cpu.jx.lb_on = 0;
            cpu.gpr[2] = input;
            let p = unsafe { scalar::run_chain(&mut cpu, &bc, 0, epoch, budget) };
            let blocks = budget / 3;
            let via = u64::from(blocks / 2);
            let sum = via * (via + 1) / 2;
            assert_eq!(
                (p.steps, p.done, p.table_chains),
                (blocks * 3 - 1, 2, blocks - 1)
            );
            assert_eq!(
                (cpu.gpr[0], cpu.gpr[8], cpu.gpr[9]),
                (u64::from(blocks.div_ceil(2)), sum, sum)
            );
            if blocks % 2 == 1 {
                assert_eq!((p.slot, cpu.rip), (0, head));
                assert_eq!((cpu.cf, cpu.zf), (input < 7, input == 7));
            } else {
                assert_eq!((p.slot, cpu.rip), (last, second.ip));
                assert!(!cpu.cf && !cpu.zf);
            }
            if input < 7 {
                bc.index[0].taken_slot = 0;
            } else {
                bc.index[0].fall_slot = 0;
            }
            bc.index[last].taken_slot = 0;
        }
    }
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
            assert_eq!(p.table_chains, if track == 0 { hops } else { 0 });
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
    cpu.jx.lb_on = 0;
    compare_cuts(&mut bc, ips, epoch, &cpu, &mut [], 48);
    let p = unsafe { scalar::run_chain(&mut cpu, &bc, BlockCache::slot(head), epoch, 1000) };
    assert_eq!(
        (p.slot, p.steps, p.chains, p.done),
        (BlockCache::slot(ips[1]), 998, 997, 0)
    );
    assert_eq!(p.table_chains, 997);
    assert_eq!((cpu.gpr[0], cpu.cf, cpu.zf), (0, true, true));
}

#[test]
fn scalar_transfer_requires_a_matching_single_jump_marker() {
    for conditional in [false, true] {
        let head = guest(|a| {
            let mut stop = a.create_label();
            a.cmp(eax, 7).unwrap();
            a.jne(stop).unwrap();
            if conditional {
                a.jbe(stop)
            } else {
                a.jmp(stop)
            }
            .unwrap();
            a.set_label(&mut stop).unwrap();
            a.nop().unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<2>(head);
        let [start, via] = ips.map(BlockCache::slot);
        let tail = bc.index[start].off as usize + 1;
        let entry = bc.index[via];
        let off = entry.off as usize;
        let (op, marker) = (bc.ops[off], bc.arm_tokens[off]);
        assert_eq!((entry.len, entry.burst_tag), (1, scalar::FIRST));
        bc.scalar_edges.publish(entry.burst_tag);
        for change in 0..=7 {
            bc.index[via] = entry;
            bc.ops[off] = op;
            bc.arm_tokens[off] = marker;
            match change {
                1 => bc.index[via].burst_tag |= scalar::KILLED,
                2 => bc.index[via].len = 2,
                3 => bc.arm_tokens[off] ^= 1 << 8,
                4 => bc.arm_tokens[off] = 0,
                5 => bc.ops[off].kind = fast::K_NOP,
                6 if conditional => bc.ops[off].x = 11, // parity
                6 => bc.index[via].fast_gen = 0,
                _ => {}
            }
            bc.scalar_edges.invalidate();
            for _ in 0..2 {
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                cpu.rip = head;
                cpu.gpr[0] = 7;
                let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 8) };
                let valid = matches!(change, 0 | 7);
                assert_eq!(p.table_chains, u32::from(valid), "change={change}");
                assert_eq!(bc.scalar_edges.cached(&bc.ops[tail], false), valid);
                assert_eq!(cpu.rip, bc.index[p.slot].ip);
                assert!(cpu.zf && !cpu.cf);
            }
        }
    }
}

#[test]
fn scalar_transfer_checks_the_incoming_flag_producer_before_using_it() {
    for (single, set) in [(true, false), (false, false), (false, true)] {
        for form in 0..=7 {
            let head = guest(|a| {
                let mut via = a.create_label();
                let mut yes = a.create_label();
                match form {
                    0 => a.cmp(al, dl),
                    1 => a.test(ax, dx),
                    2 => a.sub(eax, edx),
                    3 => a.mov(rax, rdx), // CPU flags only
                    4 => a.add(rax, rdx),
                    5 => a.shl(rax, cl),
                    6 => {
                        a.cmp(rax, rdx).unwrap();
                        a.inc(r8d)
                    }
                    _ => {
                        a.test(rax, rax).unwrap();
                        a.bt(rax, 3)
                    }
                }
                .unwrap();
                a.jmp(via).unwrap();
                a.set_label(&mut via).unwrap();
                if !single {
                    a.mov(eax, 0).unwrap();
                    a.mov(edx, 1).unwrap();
                }
                if set {
                    a.setbe(r11b).unwrap();
                }
                a.jbe(yes).unwrap();
                a.mov(r9d, 1).unwrap();
                a.jmp(r10).unwrap();
                a.set_label(&mut yes).unwrap();
                a.mov(r9d, 2).unwrap();
                a.jmp(r10).unwrap();
            });
            let (mut bc, ips, epoch) = stamp::<4>(head);
            let start = BlockCache::slot(head);
            for (a, b) in [(0, 1), (1, 1), (0xff, 0), (0x8000, 1), (u64::MAX, 8)] {
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                cpu.rip = head;
                cpu.cf = b & 1 != 0;
                cpu.zf = a == 0;
                cpu.gpr[0] = a;
                cpu.gpr[1] = b & 1;
                cpu.gpr[2] = b;
                cpu.gpr[8] = a;
                cpu.gpr[10] = 0x1234;
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut [], 10);
                let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 10) };
                if set {
                    if form > 2 {
                        // No full comparison reached SETcc. Retire only
                        // the two moves and leave the consumer for FastOp.
                        assert_eq!((p.chains, p.done, cpu.gpr[11]), (1, 2, 0));
                        continue;
                    }
                    assert_eq!(cpu.gpr[11], u64::from(cpu.cf || cpu.zf));
                }
                assert_eq!(p.chains, 2);
                assert_eq!(
                    p.table_chains,
                    1 + u32::from(form <= 2),
                    "form={form} single={single}"
                );
                assert_eq!(cpu.gpr[9], if cpu.cf || cpu.zf { 2 } else { 1 });
            }
        }
    }
}

#[test]
fn scalar_cached_join_rechecks_the_producer_before_each_setcc() {
    let head = guest(|a| {
        let mut via = a.create_label();
        let mut join = a.create_label();
        let mut yes = a.create_label();
        a.cmp(al, dl).unwrap();
        a.jmp(via).unwrap();
        a.test(ax, dx).unwrap();
        a.jmp(via).unwrap();
        a.cmp(al, dl).unwrap();
        a.inc(r8d).unwrap();
        a.jmp(via).unwrap();
        // Even the immediate predecessor of the SETcc block is identical.
        a.set_label(&mut via).unwrap();
        a.jmp(join).unwrap();
        a.set_label(&mut join).unwrap();
        a.mov(eax, 0x125a).unwrap();
        a.mov(edx, 0x34a5).unwrap();
        a.setbe(al).unwrap();
        a.seta(dl).unwrap();
        a.jbe(yes).unwrap();
        a.mov(r9d, 1).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut yes).unwrap();
        a.mov(r9d, 2).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<7>(head);
    let slots = ips.map(BlockCache::slot);
    let start = |producer: usize, lhs, rhs| {
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = ips[producer];
        cpu.gpr[0] = lhs;
        cpu.gpr[2] = rhs;
        cpu.gpr[8] = u64::from(u32::MAX);
        cpu.gpr[10] = 0x1234;
        cpu
    };
    let cases = [(0, 3, 7), (1, 3, 7), (2, 7, 3), (0, 7, 3), (1, 0, 7)];
    for (producer, lhs, rhs) in cases {
        let mut order = ips;
        order.swap(0, producer);
        let cpu = start(producer, lhs, rhs);
        compare_cuts(&mut bc, order, epoch, &cpu, &mut [], 12);
    }

    // Now switch producers without invalidating the shared link. CMP and
    // TEST disagree on 3 and 7. INC supplies ZF but preserves CMP's carry.
    bc.scalar_edges.publish(bc.index[slots[0]].burst_tag);
    let via = &bc.ops[bc.index[slots[3]].off as usize];
    for (producer, lhs, rhs) in cases {
        let mut cpu = start(producer, lhs, rhs);
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, slots[producer], epoch, 12) };
        assert!(bc.scalar_edges.cached(via, true));
        if producer == 2 {
            assert_eq!((p.slot, p.done, p.table_chains), (slots[4], 2, 2));
            assert_eq!((cpu.gpr[0], cpu.gpr[2]), (0x125a, 0x34a5));
            assert!(cpu.zf && !cpu.cf);
        } else {
            let take = if producer == 0 {
                lhs <= rhs
            } else {
                lhs & rhs == 0
            };
            assert_eq!((p.slot, p.table_chains), (slots[5 + usize::from(take)], 3));
            assert_eq!(cpu.gpr[0], 0x1200 | u64::from(take));
            assert_eq!(cpu.gpr[2], 0x3400 | u64::from(!take));
            assert_eq!(cpu.gpr[9], 1 + u64::from(take));
        }
    }
}

#[test]
fn scalar_logical_tails_use_the_saved_operands_at_every_width() {
    for xor in [false, true] {
        let head = guest(|a| {
            let mut yes = a.create_label();
            if xor { a.xor(rax, rdx) } else { a.or(rax, rdx) }.unwrap();
            a.mov(rax, 42u64).unwrap();
            a.mov(rdx, 13u64).unwrap();
            a.jz(yes).unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut yes).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let [start, no, yes] = ips.map(BlockCache::slot);
        let off = bc.index[start].off as usize;
        for w in [8, 16, 32, 64] {
            bc.ops[off].w = w;
            let sign = 1u64 << (w - 1);
            for cc in 1..=16 {
                bc.ops[off + 3].x = cc;
                let (tag, writes) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 4).unwrap();
                bc.index[start].burst_data = writes;
                bc.scalar_edges.publish(tag);
                for (a, b) in [
                    (0, 0),
                    (1, 1),
                    (sign - 1, sign),
                    (sign, 0),
                    (!sign, u64::MAX),
                ] {
                    let mut cpu = Cpu::new_zeroed();
                    cpu.jx.lb_on = 0;
                    cpu.rip = head;
                    cpu.gpr[0] = a;
                    cpu.gpr[2] = b;
                    cpu.gpr[10] = 0x1234;
                    let mut reference = cpu.clone();
                    assert!(matches!(
                        unsafe { fast::exec(&mut reference, &bc.ops[off]) },
                        fast::Fx::Done
                    ));
                    let target = if reference.eval_cc_u8(cc) { yes } else { no };
                    let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 6) };
                    assert_eq!(
                        (p.slot, p.steps, p.chains),
                        (target, 5, 1),
                        "w={w} cc={cc} a={a:x} b={b:x}"
                    );
                    assert_eq!(p.table_chains, u32::from(!matches!(cc, 11 | 12)));
                    assert_eq!((cpu.gpr[0], cpu.gpr[2]), (42, 13));
                    assert_eq!((cpu.rflags(), cpu.pfv), (reference.rflags(), reference.pfv));
                }
            }
        }
    }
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

#[test]
fn scalar_single_call_and_ret_keep_the_real_stack_and_incoming_flags() {
    let head = guest(|a| {
        let mut via = a.create_label();
        let mut leaf = a.create_label();
        a.cmp(rax, rdx).unwrap();
        a.jmp(via).unwrap();
        a.set_label(&mut via).unwrap();
        a.call(leaf).unwrap();
        a.setbe(r11b).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut leaf).unwrap();
        a.ret_1(16).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<4>(head);
    let [start, via, after, leaf] = ips.map(BlockCache::slot);
    let off = bc.index[via].off as usize;
    let call = scalar::prepare_region(&bc.ops, &mut bc.arm_tokens, off, 1);
    assert_eq!(call, (scalar::REGION_CALL, 0));
    bc.index[via].burst_tag = call.0;
    let mut memory = [0xa5u8; 64];
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = head;
    cpu.gpr[10] = 0x1234;
    cpu.gpr[2] = 1;
    for skew in [0, 1, 7] {
        cpu.gpr[4] = memory.as_mut_ptr() as u64 + 24 + skew;
        for lhs in [0, 2] {
            cpu.gpr[0] = lhs;
            for track in [1, 0] {
                cpu.jx.lb_on = track;
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut memory, 9);
            }
            // Each transfer has a zero-length prefix. The minimum
            // fitting budget must behave identically on the first
            // visit, a warm revisit and at the full u32 limit.
            bc.scalar_edges.invalidate();
            for budget in [6, 6, u32::MAX] {
                let mut run = cpu.clone();
                let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, budget) };
                assert_eq!((p.slot, p.steps, p.table_chains), (after, 5, 3));
                assert_eq!(run.gpr[11], u64::from(lhs <= 1));
                assert_eq!(run.gpr[4], cpu.gpr[4] + 16);
            }
            let slot = (cpu.gpr[4] - 8) as *const u64;
            assert_eq!(unsafe { core::ptr::read_unaligned(slot) }, ips[2]);
        }
    }
    cpu.gpr[4] = 0;
    let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 9) };
    assert_eq!((p.slot, p.done, p.steps, cpu.gpr[4]), (via, 0, 2, 0));

    // A different single-transfer marker must fail the cold proof before
    // a cached entry could turn a jump into a stack operation or vice versa.
    for (from, to) in [(start, via), (via, leaf)] {
        let source = bc.index[from];
        let tail = source.off as usize + source.len as usize - 1;
        let token = bc.index[to].off as usize;
        bc.arm_tokens[token] ^= 1 << 8;
        bc.scalar_edges.invalidate();
        let mut run = cpu.clone();
        run.gpr[4] = memory.as_mut_ptr() as u64 + 24;
        unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 9) };
        assert!(!bc.scalar_edges.cached(&bc.ops[tail], true));
        bc.arm_tokens[token] ^= 1 << 8;
    }
}

#[test]
fn scalar_short_region_header_links_both_arms_but_rejects_other_high_tags() {
    let head = guest(|a| {
        let mut check = a.create_label();
        let mut yes = a.create_label();
        a.mov(r8, rax).unwrap();
        a.jmp(check).unwrap();
        a.set_label(&mut check).unwrap();
        a.cmp(r8, rdx).unwrap();
        a.je(yes).unwrap();
        a.mov(r9d, 1).unwrap();
        a.jmp(r10).unwrap();
        a.set_label(&mut yes).unwrap();
        a.mov(r9d, 2).unwrap();
        a.jmp(r10).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<4>(head);
    let [start, check, no, yes] = ips.map(BlockCache::slot);
    let off = bc.index[check].off as usize;
    assert!(loops::region::candidate(&bc.ops[off..off + 2]));
    let stamp = scalar::prepare_region(&bc.ops, &mut bc.arm_tokens, off, 2);
    assert_eq!(stamp, (scalar::REGION_BRANCH, 0));
    bc.index[check].burst_tag = stamp.0;
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = head;
    cpu.jx.lb_on = 0;
    cpu.gpr[10] = 0x1234;
    for n in [0, 1, 0] {
        cpu.gpr[2] = n;
        compare_cuts(&mut bc, ips, epoch, &cpu, &mut [], 8);
        let mut run = cpu.clone();
        let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 8) };
        assert_eq!((p.slot, p.table_chains), (if n == 0 { yes } else { no }, 2));
    }
    for tag in [scalar::REGION_BRANCH + 1, loops::region::TAG, loops::TAG] {
        bc.index[check].burst_tag = tag;
        bc.scalar_edges.invalidate();
        let mut run = cpu.clone();
        let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 8) };
        assert_eq!((p.slot, p.table_chains), (start, 0));
    }
}

#[test]
fn scalar_single_jump_respects_every_successor_length_and_guard_exit() {
    // A jump-only block needs two steps on entry, but retires exactly
    // one. Its destination can use every bit of the five-bit length field.
    for n in 1..BLK_MAX_INSNS as u32 {
        let head = guest(|a| {
            let mut gate = a.create_label();
            let mut body = a.create_label();
            a.add(rax, 1).unwrap();
            a.jmp(gate).unwrap();
            a.set_label(&mut gate).unwrap();
            a.jmp(body).unwrap();
            a.set_label(&mut body).unwrap();
            for _ in 1..n {
                a.add(r9, 1).unwrap();
            }
            a.mov(r8, qword_ptr(rdi)).unwrap();
            a.jmp(r10).unwrap();
            a.mov(r12, r8).unwrap();
            a.jmp(r11).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<4>(head);
        let [start, gate, body, tail] = ips.map(BlockCache::slot);
        let mut memory = [0x5a; 9];
        let mut initial = Cpu::new_zeroed();
        initial.rip = head;
        initial.jx.lb_on = 0;
        initial.gpr[7] = memory.as_mut_ptr() as u64 | 1;
        initial.gpr[8] = 0x1234;
        initial.gpr[10] = ips[3];
        initial.gpr[11] = 0x4321;
        compare_cuts(&mut bc, ips, epoch, &initial, &mut memory, n + 7);

        let run =
            |cpu: &mut Cpu, budget| unsafe { scalar::run_chain(cpu, &bc, start, epoch, budget) };
        let p = run(&mut initial.clone(), n + 3);
        assert_eq!((p.slot, p.done, p.steps, p.table_chains), (gate, 0, 2, 1));
        for budget in [n + 6, u32::MAX] {
            let mut cpu = initial.clone();
            let p = run(&mut cpu, budget);
            assert_eq!(
                (p.slot, p.done, p.steps, p.table_chains),
                (tail, 1, n + 5, 3)
            );
            assert_eq!(cpu.gpr[12], u64::from_le_bytes([0x5a; 8]));

            // The failed final load must leave the previous additions
            // committed and must not consume either the load or its jump.
            let mut cpu = initial.clone();
            cpu.gpr[7] = 1;
            let p = run(&mut cpu, budget);
            assert_eq!((p.slot, p.done, p.table_chains), (body, n as usize - 1, 2));
            assert_eq!(p.steps, n + 2);
            assert_eq!((cpu.gpr[8], cpu.gpr[9]), (0x1234, u64::from(n - 1)));
        }
    }
}
