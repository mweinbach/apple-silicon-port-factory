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
        assert_eq!(used > 0, budget >= 5, "budget={budget}");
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
