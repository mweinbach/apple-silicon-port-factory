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
            assert!(
                (1..=budget).contains(&e.steps),
                "charged {} steps against {budget}",
                e.steps
            );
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn hook() -> u64 {
        CALLS.fetch_add(1, Ordering::Relaxed);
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
    CALLS.store(0, Ordering::Relaxed);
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
    // Two setup instructions and SUB after each return run as scalar
    // prefixes. Every CALL must still enter the registered hook.
    assert_eq!(CALLS.load(Ordering::Relaxed), 1234);
    assert_eq!(hooked, (9001, 2 + 1234));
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
fn setup_across_a_decode_boundary_requires_both_layouts_and_a_full_first_trip() {
    let data: Vec<u8> = (0..8192).map(|i| (i * 41 + i / 13) as u8).collect();
    // CMP can be the final instruction in either the first-trip layout
    // (4 + 26 loads + ADD + CMP) or the independent loop (30 + 2).
    for (loads, compare) in [
        (26, true),
        (28, false),
        (30, false),
        (30, true),
        (31, false),
        (36, false),
    ] {
        let stride = loads * 32;
        let start = guest(|a| {
            a.set_prefer_short_branch(false);
            let mut top = a.create_label();
            a.mov(r8, r9).unwrap();
            a.mov(edx, 7).unwrap();
            a.mov(r10d, 42).unwrap();
            a.nop().unwrap();
            a.set_label(&mut top).unwrap();
            for i in 0..loads {
                a.vpaddq(ymm2, ymm2, ymmword_ptr(rcx + rax + i * 32))
                    .unwrap();
            }
            a.add(rax, stride).unwrap();
            if compare {
                a.cmp(rax, 0).unwrap();
            }
            a.jne(top).unwrap();
        });
        let mut bc = Box::new(BlockCache::new());
        let epoch = bc.sync_fast_gen(loops::MODE_BIT);
        let stamp = |bc: &mut BlockCache, ip: u64| {
            let (off, len) = unsafe { BlockCache::get(bc, ip, &mut 0) }.ok().unwrap();
            let slot = BlockCache::slot(ip);
            bc.index[slot].fast_gen = epoch;
            let last = bc.ops[off + len - 1];
            (slot, off, len, last.ip + u64::from(last.len))
        };
        let (outer, off, len, rest) = stamp(&mut bc, start);
        assert_eq!(len, BLK_MAX_INSNS);
        let head = bc.ops[off + 4].ip;
        let (old_tail, _, _, _) = stamp(&mut bc, rest);
        assert!(bc
            .loops
            .attach_split(&mut bc.index, &bc.ops, old_tail, epoch)
            .is_none());
        assert_eq!(bc.index[outer].burst_tag, loops::ENTRY_TAG);
        assert_eq!(
            bc.loops
                .setup_boundary(&bc.index, &bc.ops, start, epoch, 100),
            None
        );
        let (main, at, body, end) = stamp(&mut bc, head);
        let mut sites = vec![outer, old_tail, main];
        if loads + 2 + i32::from(compare) > BLK_MAX_INSNS as i32 {
            let (tail, _, _, _) = stamp(&mut bc, end);
            sites.push(tail);
            bc.loops
                .attach_split(&mut bc.index, &bc.ops, tail, epoch)
                .unwrap();
        } else {
            let id = bc.loops.prepare(&bc.ops[at..at + body], at as u32).unwrap();
            bc.index[main].burst_tag = loops::TAG;
            bc.index[main].burst_data = id;
        }
        let first_trip = (loads + 6 + i32::from(compare)) as u32;
        if compare {
            let boundary = if loads == 26 { off } else { at };
            assert_eq!(bc.ops[boundary + BLK_MAX_INSNS - 1].kind, fast::K_ALU_RI);
        }
        assert_eq!(
            bc.loops
                .setup_boundary(&bc.index, &bc.ops, start, epoch, first_trip),
            Some(4)
        );
        assert_eq!(
            bc.loops
                .setup_boundary(&bc.index, &bc.ops, start, epoch, first_trip - 1),
            None
        );
        for slot in sites {
            let saved = bc.index[slot];
            for change in 0..5 {
                bc.index[slot] = saved;
                match change {
                    0 => bc.index[slot].fast_gen ^= 1,
                    1 => bc.index[slot].gen = 1,
                    2 => bc.index[slot].ip ^= 1,
                    3 => bc.index[slot].len -= 1,
                    _ => {
                        let from = saved.off as usize;
                        bc.ops.copy_within(from..from + saved.len as usize, 4096);
                        bc.index[slot].off = 4096;
                    }
                }
                assert_eq!(
                    bc.loops
                        .setup_boundary(&bc.index, &bc.ops, start, epoch, 1024),
                    None
                );
            }
            bc.index[slot] = saved;
        }
        let tag = bc.index[main].burst_tag;
        for budget in 1..=4 * first_trip {
            let mut run = |enabled| {
                bc.index[outer].burst_tag = if enabled { loops::ENTRY_TAG } else { 0 };
                bc.index[main].burst_tag = if enabled { tag } else { 0 };
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = start;
                cpu.gpr[0] = (4 * stride as u64).wrapping_neg();
                cpu.gpr[1] = data.as_ptr() as u64 + 4 * stride as u64 + 3;
                cpu.xmm[2] = u128::MAX - 23;
                cpu.set_ymm_hi(2, u128::MAX - 42);
                cpu.jx.lb_on = 1;
                loops::EXECUTED.with(|c| c.set(0));
                let e = unsafe { interp_burst(&mut cpu, &mut *bc, outer, off, len, epoch, budget) };
                let branch = match e.fx {
                    fast::Fx::Done => None,
                    fast::Fx::JccNear(t) => Some(t),
                    _ => panic!("unexpected loop exit"),
                };
                (
                    (e.steps, e.last_ip, e.next_off, e.next_left, branch),
                    (cpu.gpr, cpu.last_bits, cpu.rip, cpu.rflags(), cpu.pfv),
                    (cpu.xmm, cpu.ymm_hi, cpu.jx.ymm_dirty),
                )
            };
            assert_eq!(run(false), run(true), "loads={loads} budget={budget}");
            if budget <= first_trip {
                assert_eq!(loops::EXECUTED.with(|c| c.get()) > 0, budget == first_trip);
            }
        }
    }
}

#[test]
fn fallthrough_setup_enters_only_a_warm_matching_loop_with_a_full_budget() {
    for (near, stop, splat) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (false, false, true),
        (true, false, true),
    ] {
        let memory = [0xe5u8; 10];
        let setup = guest(|a| {
            a.set_prefer_short_branch(!near);
            let mut top = a.create_label();
            if splat {
                a.vmovd(xmm11, r10d).unwrap();
                a.vpbroadcastd(ymm11, xmm11).unwrap();
                a.xor(eax, eax).unwrap();
                a.mov(r9, qword_ptr(rsi + 1)).unwrap();
                a.vmovdqa(ymm1, ymm11).unwrap();
                a.vmovdqa(ymm2, ymm11).unwrap();
                a.nop().unwrap();
            } else {
                a.mov(rax, 7u64).unwrap();
                if stop {
                    // Stop the frame handler after its first operation.
                    a.imul_3(rax, rax, 3).unwrap();
                }
                a.mov(r8d, 9).unwrap();
            }
            a.set_label(&mut top).unwrap();
            a.add(rax, r10).unwrap();
            a.xor(rax, r9).unwrap();
            a.sub(r8d, 1).unwrap();
            a.jne(top).unwrap();
        });
        let size = if splat { 7 } else { 2 + usize::from(stop) };
        let head = instructions(setup)[size].ip();
        let (mut bc, epoch) = warm(setup, [head, head]);
        let outer = BlockCache::slot(setup);
        let inner = BlockCache::slot(head);
        let entry = bc.index[outer];
        let (off, len) = (entry.off as usize, entry.len as usize);
        let prefix = region::entry_prefix(&bc.ops[off..off + len]).unwrap();
        assert_eq!(usize::from(prefix), size);
        let saved = bc.index[inner];
        let start = saved.off as usize;
        let id = bc
            .loops
            .prepare(&bc.ops[start..start + saved.len as usize], saved.off)
            .unwrap();
        bc.index[outer].burst_data = if splat {
            loops::frame::prepare(&bc.ops[off..off + size]).unwrap()
        } else {
            prefix
        };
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
            // Even a very large budget must never interpret a setup tag as a prefix length.
            for budget in (1..=44).chain([8192]) {
                let mut run = |tag| {
                    bc.index[outer].burst_tag = tag;
                    let mut cpu = Cpu::new_zeroed();
                    cpu.rip = setup;
                    cpu.gpr[6] = memory.as_ptr() as u64;
                    cpu.gpr[8] = 9;
                    cpu.ymm_hi.fill(u128::MAX);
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
                        (cpu.xmm, cpu.ymm_hi, cpu.jx.zmm_hi_dirty),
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

fn filter_graph(dims: usize, near: bool, bias: bool) -> (Box<BlockCache>, u32, Vec<u64>) {
    let head = guest(|a| {
        a.set_prefer_short_branch(!near);
        let mut top = a.create_label();
        let mut done = a.create_label();
        a.set_label(&mut top).unwrap();
        a.add(rdx, 1).unwrap();
        a.cmp(rdx, r12).unwrap();
        a.je(done).unwrap();
        for i in 0..dims {
            let base = [r8, r13, r8][i];
            let d = [r11d, esi, edi][i];
            a.movzx(r10d, byte_ptr(base + rdx * 8 + i as i32)).unwrap();
            a.mov(d, [eax, ecx, ebx][i]).unwrap();
            a.sub(d, r10d).unwrap();
            a.movzx(r10d, byte_ptr(base + rdx * 8 + i as i32 + 4))
                .unwrap();
            a.cmp(d, r10d).unwrap();
            a.jae(top).unwrap();
        }
        a.add(r9d, edx).unwrap();
        if bias {
            a.add(r9d, -5).unwrap();
        }
        a.jmp(top).unwrap();
        a.set_label(&mut done).unwrap();
        a.nop().unwrap();
    });
    let mut bc = Box::new(BlockCache::new());
    let epoch = bc.sync_fast_gen(loops::MODE_BIT);
    let mut ips = Vec::new();
    let mut ip = head;
    for _ in 0..dims + 2 {
        ips.push(ip);
        let (off, len) = unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
            .ok()
            .unwrap();
        bc.index[BlockCache::slot(ip)].fast_gen = epoch;
        let branch = &bc.ops[off + len - 1];
        ip = branch.ip + u64::from(branch.len);
    }
    (bc, epoch, ips)
}

fn filter_input(head: u64, bytes: &[u8]) -> Cpu {
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = head;
    cpu.jx.lb_on = 1;
    cpu.gpr.fill(0xa123_4567_ffff_ffff);
    cpu.last_bits.fill(8);
    cpu.cf = true;
    cpu.df = true;
    cpu.pfv = 0x92;
    cpu.gpr[2] = u64::MAX;
    cpu.gpr[8] = bytes.as_ptr() as u64;
    cpu.gpr[13] = cpu.gpr[8];
    cpu.gpr[12] = (bytes.len() / 8) as u64;
    cpu
}

#[test]
fn range_filters_match_all_paths_and_budget_cuts() {
    let bytes: [u8; 8 * 9] = core::array::from_fn(|i| {
        if i % 8 >= 4 {
            (48 + i % 8) as u8
        } else {
            (i * 3) as u8
        }
    });
    for dims in 1..=3 {
        for (near, bias) in [(false, false), (true, true)] {
            let (mut bc, epoch, ips) = filter_graph(dims, near, bias);
            let slot = BlockCache::slot(ips[0]);
            let off = bc.index[slot].off as usize;
            assert!(region::candidate(&bc.ops[off..off + 3]));
            for (x, y, z) in [
                (0, 0, 0),
                (100, 210, 100),
                (101, 85, 82),
                (51, 53, 59),
                (251, 253, 255),
            ] {
                let mut init = filter_input(ips[0], &bytes);
                init.gpr[0] = x;
                init.gpr[1] = y;
                init.gpr[3] = z;
                for budget in 1..=239 {
                    let mut run = |on| {
                        bc.index[slot].burst_tag = if on { region::TAG } else { 0 };
                        let mut cpu = init.clone();
                        loops::EXECUTED.with(|c| c.set(0));
                        TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                        let e = unsafe {
                            interp_burst(&mut cpu, &mut *bc, slot, off, 3, epoch, budget)
                        };
                        let fx = match e.fx {
                            fast::Fx::Done => (0, 0),
                            fast::Fx::Jmp(t) => (1, t),
                            fast::Fx::JccNear(t) => (2, t),
                            _ => panic!("unexpected filter exit"),
                        };
                        let control = (
                            e.steps,
                            fx,
                            e.last_ip,
                            e.next_off,
                            e.next_left,
                            TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
                        );
                        let state = (cpu.gpr, cpu.rip, cpu.rflags(), cpu.pfv, cpu.last_bits);
                        (control, state)
                    };
                    let before = run(false);
                    assert_eq!(run(true), before, "dims={dims} budget={budget}");
                    let used = loops::EXECUTED.with(|c| c.get());
                    assert_eq!(used > 0, budget >= 8 + 6 * dims as u32 + u32::from(bias));
                }
            }
        }
    }
}

#[test]
fn range_filters_require_each_stamp_and_invariant_before_access() {
    let (mut bc, epoch, ips) = filter_graph(2, false, true);
    let bytes = [17u8; 64];
    let init = filter_input(ips[0], &bytes);
    let saved = bc.ops.clone();
    let offsets: Vec<_> = ips
        .iter()
        .map(|&ip| bc.index[BlockCache::slot(ip)].off as usize)
        .collect();
    for change in 0..14 {
        let mut cpu = init.clone();
        let entry = BlockCache::slot(ips[change % ips.len()]);
        let stamp = bc.index[entry];
        match change {
            0..=3 => bc.index[entry].gen = 1,
            4 => bc.ops[offsets[1]].base = 9,
            5 => bc.ops[offsets[1] + 1].r1 = 6,
            6 => bc.ops[offsets[2] + 1].r1 = 2,
            7 => bc.ops[offsets[2] + 5].imm += 1,
            8 => bc.ops[offsets[2] + 4].x ^= 1,
            9 => bc.ops[offsets[3]].r0 = 12,
            10 => bc.ops[offsets[3] + 1].r0 = 2,
            11 => bc.ops[offsets[3] + 2].imm += 3,
            12 => cpu.gpr[13] = 0,
            _ => cpu.gpr[12] = 0,
        }
        let before = cpu.clone();
        let result = unsafe { region::run(&mut cpu, &bc.index, &bc.ops, ips[0], epoch, 8192) };
        assert!(result.is_none(), "change={change}");
        assert_eq!(cpu.gpr, before.gpr);
        assert_eq!(cpu.rflags(), before.rflags());
        bc.ops.copy_from_slice(&saved);
        bc.index[entry] = stamp;
    }
}

#[test]
fn first_range_rejection_skips_protected_second_stream() {
    unsafe extern "C" {
        fn getpagesize() -> i32;
        fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
        fn munmap(addr: *mut u8, len: usize) -> i32;
    }
    let (bc, epoch, ips) = filter_graph(2, false, true);
    let bytes = [0u8; 64];
    let mut cpu = filter_input(ips[0], &bytes);
    // A zero extent rejects every first test. The second stream has a
    // valid numeric range but no read permissions.
    unsafe {
        let len = getpagesize() as usize;
        let p = mmap(core::ptr::null_mut(), len, 0, 0x1002, -1, 0);
        assert!(!p.is_null() && p as isize != -1);
        cpu.gpr[13] = p as u64;
        let result = crate::emu::verify::run_guarded(|| {
            region::run(&mut cpu, &bc.index, &bc.ops, ips[0], epoch, 8192).map(|p| p.steps)
        });
        assert_eq!(munmap(p, len), 0);
        assert_eq!(result, Ok(Some(8 * 9 + 2)));
        assert_eq!(cpu.gpr[2], 8);
        assert!(cpu.zf);
    }
}

#[test]
fn three_blocks_require_all_stamps_in_every_warm_order_and_at_every_cut() {
    let head = guest(|a| {
        a.set_prefer_short_branch(false);
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for i in 0..24 {
            a.movzx(r9d, byte_ptr(rcx + rdx + i)).unwrap();
            a.add(r8d, r9d).unwrap();
            a.add(eax, r8d).unwrap();
        }
        a.add(rdx, 24).unwrap();
        a.cmp(rdx, 72).unwrap();
        a.jne(top).unwrap();
    });
    let mut bc = Box::new(BlockCache::new());
    let mut ip = head;
    let mut slots = [0; 3];
    let mut full = 0;
    for slot in &mut slots {
        *slot = BlockCache::slot(ip);
        let (off, len) = unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
            .ok()
            .unwrap();
        let last = &bc.ops[off + len - 1];
        ip = last.ip + u64::from(last.len);
        full += len as u32;
    }
    assert_eq!(full, 75);
    let data: [u8; 80] = core::array::from_fn(|i| (i * 151 + i / 7) as u8);
    let mut init = Cpu::new_zeroed();
    init.rip = head;
    init.jx.lb_on = 1;
    init.gpr[1] = data.as_ptr() as u64 + 1;
    init.gpr[8] = u64::MAX - 123;
    init.last_bits.fill(16);
    for (i, order) in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ]
    .into_iter()
    .enumerate()
    {
        let epoch = bc.sync_fast_gen(loops::MODE_BIT | (i as u64 + 1));
        for (j, k) in order.into_iter().enumerate() {
            let slot = slots[k];
            bc.index[slot].fast_gen = epoch;
            let plan = bc.loops.attach_split(&mut bc.index, &bc.ops, slot, epoch);
            assert_eq!(plan.is_some(), j == 2, "order={order:?} step={j}");
        }
        let slot = slots[0];
        let off = bc.index[slot].off as usize;
        assert_eq!(bc.index[slot].burst_tag, loops::SPLIT_TAG);
        for budget in 1..=3 * full + 1 {
            let mut run = |tag| {
                bc.index[slot].burst_tag = tag;
                let mut cpu = init.clone();
                loops::EXECUTED.with(|c| c.set(0));
                TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                let e = unsafe {
                    interp_burst(&mut cpu, &mut *bc, slot, off, BLK_MAX_INSNS, epoch, budget)
                };
                let fx = match e.fx {
                    fast::Fx::Done => None,
                    fast::Fx::JccNear(t) => Some(t),
                    _ => panic!("unexpected split exit"),
                };
                (
                    (e.steps, e.last_ip, e.next_off, e.next_left, fx),
                    (cpu.gpr, cpu.last_bits, cpu.rip, cpu.rflags(), cpu.pfv),
                    TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
                )
            };
            assert_eq!(
                run(0),
                run(loops::SPLIT_TAG),
                "order={order:?} budget={budget}"
            );
            assert_eq!(loops::EXECUTED.with(|c| c.get()) > 0, budget >= full);
        }
        for s in slots {
            let saved = bc.index[s];
            for corruption in 0..4 {
                match corruption {
                    0 => bc.index[s].gen = 1,
                    1 => bc.index[s].fast_gen = epoch + 1,
                    2 => bc.index[s].len -= 1,
                    _ => {
                        let start = saved.off as usize;
                        bc.ops.copy_within(start..start + saved.len as usize, 3000);
                        bc.index[s].off = 3000;
                    }
                }
                let mut cpu = init.clone();
                let run = unsafe {
                    bc.loops
                        .run_split(&mut cpu, &bc.index, &bc.ops, head, epoch, 1024)
                };
                assert!(run.is_none());
                assert_eq!(cpu.gpr, init.gpr);
                bc.index[s] = saved;
            }
        }
    }
}

#[path = "expand_tests.rs"]
mod expand_tests;
