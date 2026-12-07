//! Warm real block-cache entries independently. Compare the same stamped
//! graph with region dispatch disabled at every possible burst cut.
use super::*;
use crate::emu::fast::loops::region;

fn instructions(ip: u64) -> Vec<iced_x86::Instruction> {
    let bytes = unsafe { core::slice::from_raw_parts(ip as *const u8, 64) };
    iced_x86::Decoder::with_ip(64, bytes, ip, iced_x86::DecoderOptions::NONE)
        .into_iter()
        .take(10)
        .collect()
}

fn warm(head: u64, targets: [u64; 2]) -> (Box<BlockCache>, u32) {
    let mut bc = Box::new(BlockCache::new());
    let epoch = bc.sync_fast_gen(loops::MODE_BIT);
    for ip in [head, targets[0], targets[1]] {
        let _ = unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
            .ok()
            .unwrap();
        bc.index[BlockCache::slot(ip)].fast_gen = epoch;
    }
    (bc, epoch)
}

fn compare(head: u64, targets: [u64; 2], counter: u64, test_value: u64) {
    let (mut bc, epoch) = warm(head, targets);
    let slot = BlockCache::slot(head);
    let entry = bc.index[slot];
    let (off, len) = (entry.off as usize, entry.len as usize);
    assert!(region::candidate(&bc.ops[off..off + len]));
    let mut stack = [0x85u8; 32];
    let mut init = Cpu::new_zeroed();
    init.rip = head;
    init.jx.lb_on = 1;
    init.last_bits.fill(8);
    init.cf = true;
    init.df = true;
    init.pfv = 0x81;
    init.gpr[0] = 0xcdef_0123_ffff_ffff;
    init.gpr[4] = stack.as_mut_ptr() as u64 + 17;
    init.gpr[8] = test_value;
    init.gpr[9] = 0x155a;
    init.gpr[10] = counter;
    init.gpr[11] = targets[0];
    for budget in 1..=118 {
        let mut run = |on| {
            bc.index[slot].burst_tag = if on { region::TAG } else { 0 };
            let mut cpu = init.clone();
            stack.fill(0x85);
            loops::EXECUTED.with(|c| c.set(0));
            TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
            let e = unsafe { interp_burst(&mut cpu, &mut *bc, slot, off, len, epoch, budget) };
            let fx = match e.fx {
                fast::Fx::Done => (0, 0),
                fast::Fx::Call(t) => (1, t),
                fast::Fx::JccNear(t) => (2, t),
                _ => panic!("unexpected exit"),
            };
            let control = (
                e.steps,
                fx,
                e.last_ip,
                e.next_off,
                e.next_left,
                TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
            );
            let state = (
                cpu.gpr,
                cpu.rip,
                cpu.rflags(),
                cpu.pfv,
                cpu.last_bits,
                cpu.xmm,
                cpu.ymm_hi,
            );
            (control, state, stack)
        };
        let before = run(false);
        assert_eq!(
            run(true),
            before,
            "budget={budget}, head={head:x} counter={counter}"
        );
        let used = loops::EXECUTED.with(|c| c.get());
        let minimum = if len >= 4 { len as u32 } else { 5 };
        assert_eq!(used > 0, budget >= minimum, "budget={budget}");
    }
    // A collision, stale stamp, mutable entry or reused arena slot must
    // decline before the first register change or stack store.
    for ip in [head, targets[0], targets[1]] {
        let s = BlockCache::slot(ip);
        let saved = bc.index[s];
        for change in 0..4 {
            let original = stack;
            let mut cpu = init.clone();
            match change {
                0 => bc.index[s].ip ^= 8,
                1 => bc.index[s].fast_gen = epoch + 1,
                2 => bc.index[s].gen = 17,
                _ => bc.index[s].off += 1,
            }
            let result = unsafe { region::run(&mut cpu, &bc.index, &bc.ops, head, epoch, 100) };
            assert!(result.is_none());
            assert_eq!(cpu.gpr, init.gpr);
            assert_eq!(cpu.rflags(), init.rflags());
            assert_eq!(stack, original);
            bc.index[s] = saved;
        }
    }
}

#[test]
fn counted_scans_match_each_inner_and_outer_budget_cut() {
    for near in [false, true] {
        for advance in [true, false] {
            let ip = guest(|a| {
                a.set_prefer_short_branch(!near);
                let mut top = a.create_label();
                let mut inner = a.create_label();
                a.set_label(&mut top).unwrap();
                if advance {
                    a.mov(ecx, 0x4593).unwrap();
                } else {
                    a.lea(rcx, ptr(r8 + 1)).unwrap();
                }
                a.mov(rdx, -1i64).unwrap();
                a.set_label(&mut inner).unwrap();
                a.inc(rdx).unwrap();
                if advance {
                    a.cmp(word_ptr(r8 + rdx * 2 + 1), cx).unwrap();
                    a.je(inner).unwrap();
                    a.add(r8, 16).unwrap();
                } else {
                    a.cmp(byte_ptr(rcx + rdx), 0).unwrap();
                    a.jne(inner).unwrap();
                }
                a.sub(r10d, 1).unwrap();
                a.jne(top).unwrap();
            });
            let code = instructions(ip);
            let mut bytes = [0x93u8; 16 * 8 + 1];
            for (row, len) in [3, 7, 0, 1, 4, 2, 5, 0].into_iter().enumerate() {
                for j in 0..len {
                    bytes[row * 16 + 2 * j + 2] = 0x45;
                }
            }
            if !advance {
                bytes[6] = 0;
            }
            for count in [1, 2, 3, 7, 8] {
                compare(
                    ip,
                    [code[2].ip(), code[5].ip()],
                    count,
                    bytes.as_ptr() as u64,
                );
            }
        }
    }
}

#[test]
fn nested_scan_refuses_changing_inputs_and_divergent_inner_blocks_before_writing() {
    let head = guest(|a| {
        let mut top = a.create_label();
        let mut inner = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(rcx, r9).unwrap();
        a.mov(rdx, -1i64).unwrap();
        a.set_label(&mut inner).unwrap();
        a.inc(rdx).unwrap();
        a.cmp(byte_ptr(r8 + rdx), cl).unwrap();
        a.jne(inner).unwrap();
        a.add(r8, 8).unwrap();
        a.sub(r10d, 1).unwrap();
        a.jne(top).unwrap();
    });
    let code = instructions(head);
    let (mut bc, epoch) = warm(head, [code[2].ip(), code[5].ip()]);
    let off = |ip| bc.index[BlockCache::slot(ip)].off as usize;
    let start = off(head);
    let inner = off(code[2].ip());
    let tail = off(code[5].ip());
    let bytes = [0u8; 128];
    let mut init = Cpu::new_zeroed();
    init.gpr[8] = bytes.as_ptr() as u64;
    init.gpr[10] = 6;
    init.jx.lb_on = 1;
    let saved = bc.ops.clone();
    for change in 0..8 {
        let mut before = init.clone();
        match change {
            0 => bc.ops[start].r1 = 10,    // live count
            1 => bc.ops[start].r1 = 8,     // cursor of outer row
            2 => bc.ops[start].r1 = 2,     // prior inner result
            3 => bc.ops[start + 1].r0 = 3, // no cursor reset
            4 => bc.ops[inner + 1].disp += 1,
            5 => bc.ops[tail].r0 = 10, // count clobber
            6 => bc.ops[tail + 2].imm += 1,
            _ => before.gpr[8] = 0, // invalid address
        }
        let mut cpu = before.clone();
        let result = unsafe { region::run(&mut cpu, &bc.index, &bc.ops, head, epoch, 8192) };
        assert!(result.is_none(), "change {change}");
        assert_eq!(cpu.gpr, before.gpr);
        assert_eq!(cpu.last_bits, before.last_bits);
        assert_eq!(cpu.rflags(), before.rflags());
        bc.ops.copy_from_slice(&saved);
    }
}

#[test]
fn conditional_regions_charge_the_real_arm_at_every_cut() {
    for variant in 0..5 {
        for near in [true, false] {
            let ip = guest(|a| {
                a.set_prefer_short_branch(!near);
                let mut top = a.create_label();
                let mut skip = a.create_label();
                a.set_label(&mut top).unwrap();
                match variant {
                    0 => a.test(r10d, 1),
                    1 => a.test(r10, r8),
                    2 => a.cmp(r10w, 3),
                    3 => a.cmp(r10b, r8b),
                    _ => a.test(r10d, 0x55),
                }
                .unwrap();
                if variant & 1 == 0 {
                    a.jz(skip)
                } else {
                    a.jnz(skip)
                }
                .unwrap();
                match variant {
                    0 => a.add(rax, 7),
                    1 => a.xor(eax, r9d),
                    2 => a.sub(rax, -5),
                    3 => a.or(eax, 7),
                    _ => a.and(rax, -2),
                }
                .unwrap();
                a.set_label(&mut skip).unwrap();
                a.add(r10, -1).unwrap();
                a.jne(top).unwrap();
            });
            let code = instructions(ip);
            for (counter, value) in [(0, 0), (1, 0), (2, 7), (19, 3), (u64::MAX, 0x4141)] {
                compare(ip, [code[2].ip(), code[3].ip()], counter, value);
            }
        }
    }
}

#[test]
fn direct_and_indirect_leaf_regions_match_stack_and_return_at_every_cut() {
    for indirect in [true, false] {
        for near in [true, false] {
            let ip = guest(|a| {
                a.set_prefer_short_branch(!near);
                let mut top = a.create_label();
                let mut leaf = a.create_label();
                a.set_label(&mut top).unwrap();
                if indirect { a.call(r11) } else { a.call(leaf) }.unwrap();
                a.sub(r10d, 2).unwrap();
                a.jne(top).unwrap();
                a.ret().unwrap();
                a.set_label(&mut leaf).unwrap();
                if indirect {
                    a.inc(eax)
                } else {
                    a.lea(rax, ptr(rax - 13))
                }
                .unwrap();
            });
            let code = instructions(ip);
            for counter in [0, 2, 4, 15, 36, 0x1234_5678_0000_0008] {
                compare(ip, [code[4].ip(), code[1].ip()], counter, 0);
            }
        }
    }
}

#[test]
fn leaf_hook_install_and_remove_invalidate_the_warm_region() {
    unsafe extern "win64" fn hook() -> u64 {
        9001
    }
    let ip = guest(|a| {
        let mut top = a.create_label();
        let mut leaf = a.create_label();
        a.xor(eax, eax).unwrap();
        a.mov(ebx, 1234).unwrap();
        a.set_label(&mut top).unwrap();
        a.call(leaf).unwrap();
        a.sub(ebx, 1).unwrap();
        a.jne(top).unwrap();
        a.ret().unwrap();
        a.set_label(&mut leaf).unwrap();
        a.lea(rax, ptr(rax + 7)).unwrap();
    });
    let target = instructions(ip)[2].near_branch_target();
    let run = || {
        loops::EXECUTED.with(|c| c.set(0));
        let value = unsafe { emu_run(ip, [0; 8]) };
        (value, loops::EXECUTED.with(|c| c.get()))
    };
    jit::force(2);
    loops::FORCE.with(|c| c.set(Some(true)));
    let cold = run();
    let warm = run();
    crate::exe::register_native_va(target, hook as *const () as usize);
    let hooked = run();
    crate::exe::unregister_native_va(target);
    let recovered = run();
    loops::FORCE.with(|c| c.set(None));
    jit::force(0);
    for (value, executed) in [cold, warm, recovered] {
        assert_eq!(value, 1234 * 7);
        assert!(executed > 6000, "executed={executed}");
    }
    assert_eq!(hooked, (9001, 0));
}

#[test]
fn split_reduction_requires_both_stamps_and_matches_all_budget_cuts() {
    // Include a Jcc in a one-instruction tail and a separate trip count
    // update in the tail. Each block is decoded in its real arena slot.
    let data: Vec<u8> = (0..8192).map(|i| (i * 29 + i / 11) as u8).collect();
    for loads in [31, 32, 36] {
        let stride = loads * 32;
        let head = guest(|a| {
            a.set_prefer_short_branch(false);
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            for i in 0..loads {
                a.vpaddq(ymm2, ymm2, ymmword_ptr(rcx + rax + i * 32))
                    .unwrap();
            }
            a.add(rax, stride).unwrap();
            a.jne(top).unwrap();
        });
        let mut bc = Box::new(BlockCache::new());
        let (off, len) = unsafe { BlockCache::get(&mut *bc, head, &mut 0) }
            .ok()
            .unwrap();
        assert_eq!(len, BLK_MAX_INSNS);
        let last = bc.ops[off + len - 1];
        let tail = last.ip + u64::from(last.len);
        let (_, end_len) = unsafe { BlockCache::get(&mut *bc, tail, &mut 0) }
            .ok()
            .unwrap();
        let full = (len + end_len) as u32;
        let a = BlockCache::slot(head);
        let b = BlockCache::slot(tail);
        assert_ne!(a, b);
        let mut initial = Cpu::new_zeroed();
        initial.rip = head;
        initial.gpr[0] = (4 * stride as u64).wrapping_neg();
        initial.gpr[1] = data.as_ptr() as u64 + 4 * stride as u64 + 3;
        initial.xmm[2] = u128::MAX - 23;
        initial.set_ymm_hi(2, u128::MAX - 42);
        initial.jx.lb_on = 1;
        for (first, second) in [(a, b), (b, a)] {
            let epoch = bc.sync_fast_gen(loops::MODE_BIT | first as u64);
            bc.index[first].fast_gen = epoch;
            assert!(bc
                .loops
                .attach_split(&mut bc.index, &bc.ops, first, epoch)
                .is_none());
            bc.index[second].fast_gen = epoch;
            bc.loops
                .attach_split(&mut bc.index, &bc.ops, second, epoch)
                .unwrap();
            assert_eq!(bc.index[a].burst_tag, loops::SPLIT_TAG);
            assert_eq!(bc.loops.name(bc.index[a].burst_data), "packed");
            for budget in 1..=4 * full + 1 {
                let mut run = |tag| {
                    bc.index[a].burst_tag = tag;
                    let mut cpu = initial.clone();
                    loops::EXECUTED.with(|c| c.set(0));
                    TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                    let e = unsafe { interp_burst(&mut cpu, &mut *bc, a, off, len, epoch, budget) };
                    let fx = match e.fx {
                        fast::Fx::Done => None,
                        fast::Fx::JccNear(t) => Some(t),
                        _ => panic!("unexpected exit"),
                    };
                    (
                        (e.steps, e.last_ip, e.next_off, e.next_left, fx),
                        (cpu.gpr, cpu.last_bits, cpu.rip, cpu.rflags(), cpu.pfv),
                        (cpu.xmm, cpu.ymm_hi, cpu.jx.ymm_dirty),
                        TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
                    )
                };
                assert_eq!(
                    run(0),
                    run(loops::SPLIT_TAG),
                    "loads={loads}, budget={budget}"
                );
                assert_eq!(loops::EXECUTED.with(|c| c.get()) > 0, budget >= full);
            }
            for idx in [a, b] {
                let saved = bc.index[idx];
                for corrupt in 0..5 {
                    match corrupt {
                        0 => bc.index[idx].ip ^= 4,
                        1 => bc.index[idx].gen = 1,
                        2 => bc.index[idx].fast_gen = epoch + 1,
                        3 => bc.index[idx].len -= 1,
                        _ => {
                            // Same IP and instructions, different arena allocation.
                            let start = saved.off as usize;
                            bc.ops.copy_within(start..start + saved.len as usize, 2048);
                            bc.index[idx].off = 2048;
                        }
                    }
                    let mut cpu = initial.clone();
                    let result = unsafe {
                        bc.loops
                            .run_split(&mut cpu, &bc.index, &bc.ops, head, epoch, 1024)
                    };
                    assert!(result.is_none(), "corruption {corrupt}");
                    assert_eq!(cpu.gpr, initial.gpr);
                    assert_eq!(cpu.xmm, initial.xmm);
                    assert_eq!(cpu.ymm_hi, initial.ymm_hi);
                    bc.index[idx] = saved;
                }
            }
        }
    }
}

#[test]
fn fallthrough_setup_enters_only_a_warm_matching_loop_with_a_full_budget() {
    for near in [false, true] {
        let setup = guest(|a| {
            a.set_prefer_short_branch(!near);
            let mut top = a.create_label();
            a.mov(rax, 7u64).unwrap();
            a.mov(r8d, 9).unwrap();
            a.set_label(&mut top).unwrap();
            a.add(rax, r10).unwrap();
            a.xor(rax, r9).unwrap();
            a.sub(r8d, 1).unwrap();
            a.jne(top).unwrap();
        });
        let head = instructions(setup)[2].ip();
        let (mut bc, epoch) = warm(setup, [head, head]);
        let outer = BlockCache::slot(setup);
        let inner = BlockCache::slot(head);
        let entry = bc.index[outer];
        let (off, len) = (entry.off as usize, entry.len as usize);
        let prefix = region::entry_prefix(&bc.ops[off..off + len]).unwrap();
        assert_eq!(prefix, 2);
        let saved = bc.index[inner];
        let start = saved.off as usize;
        let id = bc
            .loops
            .prepare(&bc.ops[start..start + saved.len as usize], saved.off)
            .unwrap();
        bc.index[outer].burst_data = prefix;
        for changed in 0..5 {
            bc.index[inner] = saved;
            bc.index[inner].burst_data = id;
            bc.index[inner].burst_tag = loops::TAG;
            match changed {
                0 => (),
                1 => bc.index[inner].ip ^= 8,
                2 => bc.index[inner].fast_gen += 1,
                3 => bc.index[inner].burst_tag = 0,
                _ => bc.index[inner].fast_gen = 0,
            }
            for budget in 1..=44 {
                let mut run = |tag| {
                    bc.index[outer].burst_tag = tag;
                    let mut cpu = Cpu::new_zeroed();
                    cpu.rip = setup;
                    cpu.gpr[9] = 0x651a_7d28_7eb4_2217;
                    cpu.gpr[10] = 90193;
                    cpu.jx.lb_on = 1;
                    loops::EXECUTED.with(|c| c.set(0));
                    let e =
                        unsafe { interp_burst(&mut cpu, &mut *bc, outer, off, len, epoch, budget) };
                    let branch = match e.fx {
                        fast::Fx::Done => None,
                        fast::Fx::JccNear(t) => Some(t),
                        _ => panic!("unexpected exit"),
                    };
                    (
                        (e.steps, e.last_ip, e.next_off, e.next_left, branch),
                        (cpu.gpr, cpu.last_bits, cpu.rip, cpu.rflags(), cpu.pfv),
                    )
                };
                assert_eq!(
                    run(0),
                    run(loops::ENTRY_TAG),
                    "changed={changed} budget={budget}"
                );
                if budget == len as u32 {
                    assert_eq!(loops::EXECUTED.with(|c| c.get()) > 0, changed == 0);
                }
            }
        }
    }
}
