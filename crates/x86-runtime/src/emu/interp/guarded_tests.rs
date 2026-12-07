//! Variable-width lookups followed by a trace of high-word refills.
//! Keep the off-trace targets real, including a TEST separated from
//! its branch by a load and a count block with its own jump.
use super::*;

fn trace(reload: bool) -> (Box<BlockCache>, Vec<usize>, u32, u32) {
    trace_with_entry(reload, false)
}

fn trace_with_entry(reload: bool, side: bool) -> (Box<BlockCache>, Vec<usize>, u32, u32) {
    let begin = guest(|a| {
        a.set_prefer_short_branch(false);
        let mut low = a.create_label();
        let mut high = a.create_label();
        let mut join = a.create_label();
        let mut latch = a.create_label();
        let mut exit = a.create_label();
        a.set_label(&mut low).unwrap();
        a.tzcnt(ecx, r9d).unwrap();
        a.set_label(&mut latch).unwrap();
        a.mov(r11, qword_ptr(rbp + 24)).unwrap();
        a.add(r11, qword_ptr(rbp + 32)).unwrap();
        a.shr(edx, 24).unwrap();
        a.add(r11, rdx).unwrap();
        if reload {
            a.shr(r11d, 24).unwrap();
            a.add(r11, rdx).unwrap();
        }
        a.mov(edx, ecx).unwrap();
        a.shr(edx, 3).unwrap();
        a.mov(r9, qword_ptr(rbp + 16)).unwrap();
        a.sub(r9, rdx).unwrap();
        a.mov(qword_ptr(rbp + 16), r9).unwrap();
        a.mov(r9, qword_ptr(r9)).unwrap();
        a.or(r9, 1).unwrap();
        a.and(cl, 7).unwrap();
        a.shl(r9, cl).unwrap();
        a.add(r14, r15).unwrap();
        a.mov(rax, r14).unwrap();
        a.cmp(rax, qword_ptr(rbp + 40)).unwrap();
        a.jae(exit).unwrap();
        if side {
            // A complete extra decoder block makes the original pass
            // reachable as a side entry. Only the first head owns the latch.
            for n in 0..4 {
                a.mov(rax, rdi).unwrap();
                a.shr(rax, 60).unwrap();
                a.mov(edx, dword_ptr(r12 + rax * 4)).unwrap();
                a.mov(word_ptr(r14 + 24 + 2 * n), dx).unwrap();
                a.mov(ecx, edx).unwrap();
                a.shr(ecx, 16).unwrap();
                a.shl(rdi, cl).unwrap();
                a.mov(r11, rdi).unwrap();
            }
        }
        for (i, stream) in [r8, r9, rdi, rdi, rdi, rdi].into_iter().enumerate() {
            a.mov(rax, stream).unwrap();
            a.shr(rax, 60).unwrap();
            a.mov(edx, dword_ptr(r12 + rax * 4)).unwrap();
            a.mov(word_ptr(r14 + 2 * i as i32), dx).unwrap();
            a.mov(ecx, edx).unwrap();
            a.shr(ecx, 16).unwrap();
            a.shl(stream, cl).unwrap();
        }
        a.test(r8d, r8d).unwrap();
        a.je(high).unwrap();
        a.tzcnt(ecx, r8d).unwrap();
        a.jmp(join).unwrap();
        a.set_label(&mut high).unwrap();
        a.shr(r8, 32).unwrap();
        a.tzcnt(ecx, r8d).unwrap();
        a.or(ecx, 32).unwrap();
        a.set_label(&mut join).unwrap();
        a.shr(edx, 24).unwrap();
        a.mov(r10d, ecx).unwrap();
        a.shr(r10d, 3).unwrap();
        a.mov(rsi, r14).unwrap();
        a.mov(rax, qword_ptr(rbp + 8)).unwrap();
        a.sub(rax, r10).unwrap();
        a.mov(qword_ptr(rbp + 8), rax).unwrap();
        a.mov(r8, qword_ptr(rax)).unwrap();
        a.or(r8, 1).unwrap();
        a.and(cl, 7).unwrap();
        a.shl(r8, cl).unwrap();
        a.add(rsi, rdx).unwrap();
        a.mov(rcx, rdi).unwrap();
        a.shr(rcx, 60).unwrap();
        a.mov(edx, dword_ptr(r13 + rcx * 4)).unwrap();
        a.mov(word_ptr(rsi + 1), dx).unwrap();
        a.mov(ecx, edx).unwrap();
        a.shr(ecx, 16).unwrap();
        a.shl(rdi, cl).unwrap();
        a.test(r9d, r9d).unwrap();
        if reload {
            a.mov(r11, qword_ptr(rbp + 48)).unwrap();
        }
        a.jne(low).unwrap();
        a.shr(r9, 32).unwrap();
        a.tzcnt(ecx, r9d).unwrap();
        a.or(ecx, 32).unwrap();
        a.jmp(latch).unwrap();
        a.set_label(&mut exit).unwrap();
    });
    warm_cycle(begin)
}

fn initial(bytes: &mut [u8; 768], ip: u64, skew: usize, amount: u8) -> Cpu {
    let base = bytes.as_mut_ptr() as u64;
    let mut cpu = setup(bytes, ip, skew, false);
    for word in bytes[..64].chunks_exact_mut(4) {
        word.copy_from_slice(&[0x26, 0xf3, amount, 2]);
    }
    cpu.gpr[7] = 0xacdc_e215_d001_f211;
    cpu.gpr[8] = 1 << (skew + 1);
    cpu.gpr[9] = 0x0100_0000_0000_0080;
    cpu.gpr[13] = base;
    cpu.gpr[14] = base + 496 + skew as u64;
    cpu.gpr[15] = 4;
    cpu.jx.lb_on = (skew & 2 == 0) as u8;
    let frame = 80 + skew;
    bytes[frame + 16..frame + 24].copy_from_slice(&(base + 384 + skew as u64).to_le_bytes());
    bytes[frame + 40..frame + 48].copy_from_slice(&(cpu.gpr[14] + 12).to_le_bytes());
    if skew & 1 != 0 {
        // The first refill reads back its just-written cursor.
        let delta = ((skew + 1) / 8 + 4) as u64;
        bytes[frame + 8..frame + 16]
            .copy_from_slice(&(base + frame as u64 + 8 + delta).to_le_bytes());
    }
    cpu
}

#[test]
fn projected_refills_match_every_cut_on_and_off_trace() {
    for reload in [false, true] {
        let (mut bc, slots, epoch, full) = trace(reload);
        let ip = bc.index[slots[0]].ip;
        for skew in 0..12 {
            for amount in [0, 32, 63] {
                let mut data = core::array::from_fn(|i| (i * 13 + 37) as u8);
                let mut cpu = initial(&mut data, ip, skew, amount);
                if amount == 0 && skew & 4 != 0 {
                    cpu.gpr[8] = 1 << 43;
                }
                for budget in 1..=310 {
                    compare(&mut bc, epoch, &cpu, &mut data, budget);
                }
                if amount == 32 {
                    assert!(compare(&mut bc, epoch, &cpu, &mut data, 500) > u64::from(full) * 4);
                }
            }
        }
    }
}

fn first_fork(bc: &BlockCache, slots: &[usize]) -> (usize, usize, usize) {
    let tail = slots
        .iter()
        .copied()
        .find(|&slot| {
            let e = bc.index[slot];
            bc.ops[e.off as usize + usize::from(e.len) - 1].kind == fast::K_JCC
        })
        .unwrap();
    let e = bc.index[tail];
    let branch = bc.ops[e.off as usize + usize::from(e.len) - 1];
    (
        tail,
        BlockCache::slot(branch.imm),
        BlockCache::slot(branch.ip + u64::from(branch.len)),
    )
}

fn run(bc: &mut BlockCache, cpu: &mut Cpu, epoch: u32) -> loops::region::Progress {
    let head = cpu.rip;
    unsafe {
        bc.loops
            .streams
            .run(cpu, &bc.index, &bc.ops, head, epoch, 500)
    }
    .unwrap()
}

#[test]
fn a_side_entry_without_its_own_latch_preserves_the_validated_cycle() {
    let (mut bc, slots, epoch, full) = trace_with_entry(false, true);
    let head = bc.index[slots[0]].ip;
    let side = bc.index[slots[1]].ip;
    bc.index[slots[1]].burst_tag = streams::TAG;
    for ip in [head, side, head, side] {
        let mut bytes = [0; 768];
        let mut init = initial(&mut bytes, ip, 0, 32);
        let progress = run(&mut bc, &mut init, epoch);
        if ip == side {
            assert_eq!(progress.steps, full - BLK_MAX_INSNS as u32 - 1);
            assert_eq!(bc.loops.streams.retained(side), (true, false));
        } else {
            assert!(progress.steps > full * 2);
        }
        assert_eq!(bc.loops.streams.retained(head), (true, true));
    }
    // A retained continuation still requires every successor stamp.
    let (_, taken, _) = first_fork(&bc, &slots);
    bc.index[taken].fast_gen = 0;
    let mut bytes = [0; 768];
    let mut init = initial(&mut bytes, head, 0, 32);
    assert_eq!(run(&mut bc, &mut init, epoch).steps, full - 1);
}

#[test]
fn only_the_executed_arm_can_extend_a_cached_table_pass() {
    let (mut bc, slots, epoch, full) = trace(true);
    let head = bc.index[slots[0]].ip;
    let (tail, taken, fall) = first_fork(&bc, &slots);
    let mut bytes = [0; 768];
    let init = initial(&mut bytes, head, 0, 32);
    let saved = bytes;
    bc.index[fall].fast_gen = 0;
    assert!(run(&mut bc, &mut init.clone(), epoch).steps > full * 4);
    let good = bc.index[taken];
    let head_off = bc.index[slots[0]].off;
    for bad in 0..5 {
        bytes = saved;
        let e = &mut bc.index[taken];
        match bad {
            0 => e.ip ^= 1,
            1 => e.fast_gen = epoch.wrapping_add(1),
            2 => e.r#gen = 1,
            3 => e.len = 3,
            _ => e.off = head_off,
        }
        let p = run(&mut bc, &mut init.clone(), epoch);
        assert_eq!(p.steps, full - 1);
        assert!(matches!(p.resume,loops::region::Resume::Branch(slot) if slot==tail));
        assert_eq!(bytes[88..104], saved[88..104]);
        bc.index[taken] = good;
        assert!(run(&mut bc, &mut init.clone(), epoch).steps > full * 4);
    }
    // An unobserved fallthrough with no stamp stays outside the trace.
    let mut cpu = initial(&mut bytes, head, 0, 0);
    let p = run(&mut bc, &mut cpu, epoch);
    assert_eq!(p.steps, full - 1);
    assert!(!cpu.zf);
    assert!(matches!(p.resume,loops::region::Resume::Branch(slot) if slot==tail));
}

#[test]
fn declined_refills_and_outputs_restart_after_the_last_committed_operation() {
    let (mut bc, slots, epoch, full) = trace(true);
    let head = bc.index[slots[0]].ip;
    let (_, taken, _) = first_fork(&bc, &slots);
    let e = bc.index[taken];
    let start = e.off as usize;
    let n = usize::from(e.len);
    let ops = bc.ops[start..start + n].to_vec();
    for failure in 0..4 {
        let mut bytes = [0; 768];
        let mut cpu = initial(&mut bytes, head, 0, 32);
        bc.loops.streams = streams::Cache::default();
        bc.ops[start..start + n].copy_from_slice(&ops);
        match failure {
            0 => bytes[88..96].copy_from_slice(&4u64.to_le_bytes()),
            1 => cpu.gpr[13] = 0,
            2 => {
                let mov = ops
                    .iter()
                    .position(|op| op.kind == fast::K_MOV_RR && op.r0 == 6)
                    .unwrap();
                bc.ops[start + mov].r1 = 3;
                cpu.gpr[3] = 0;
            }
            _ => cpu.gpr[5] = 0,
        }
        let old = u64::from_le_bytes(bytes[88..96].try_into().unwrap());
        let p = run(&mut bc, &mut cpu, epoch);
        if failure == 3 {
            assert_eq!(p.steps, full - 1);
            assert_eq!(u64::from_le_bytes(bytes[88..96].try_into().unwrap()), old);
            assert!(cpu.zf);
            continue;
        }
        let loops::region::Resume::Before(slot, rest) = p.resume else {
            panic!("missing side exit")
        };
        assert_eq!(slot, taken);
        let done = n - rest - 1;
        let next = ops[done];
        assert_eq!(p.steps, full + done as u32);
        assert_eq!(
            u64::from_le_bytes(bytes[88..96].try_into().unwrap()),
            old - 4
        );
        if failure == 0 {
            assert_eq!((next.kind, next.r0, next.base), (fast::K_MOV_RM, 8, 0));
            assert_eq!((cpu.gpr[0], cpu.gpr[1], cpu.gpr[8]), (0, 33, 2));
            assert!(cpu.zf);
        } else {
            assert_eq!((next.kind, next.r0, next.r1), (fast::K_MOV_RR, 1, 7));
            assert_eq!(cpu.gpr[1], 1);
            assert_eq!(cpu.gpr[6], if failure == 2 { 2 } else { cpu.gpr[14] + 2 });
            assert!(!cpu.zf);
        }
    }
}

#[test]
fn the_high_arm_needs_a_stable_frame_and_ordered_refill_and_emit_operands() {
    let (mut bc, slots, epoch, full) = trace(true);
    let head = bc.index[slots[0]].ip;
    let (_, taken, _) = first_fork(&bc, &slots);
    let e = bc.index[taken];
    let start = e.off as usize;
    let n = usize::from(e.len);
    let ops = bc.ops[start..start + n].to_vec();
    let cursor = ops
        .iter()
        .position(|op| op.kind == fast::K_MOV_MR && op.w == 64)
        .unwrap();
    let output = ops
        .iter()
        .position(|op| op.kind == fast::K_MOV_MR && op.w == 16)
        .unwrap();
    for change in 0..9 {
        bc.loops.streams = streams::Cache::default();
        let arm = &mut bc.ops[start..start + n];
        arm.copy_from_slice(&ops);
        match change {
            0 => arm[0].imm = 31,
            1 => arm[cursor - 3].r0 = 5,
            2 => arm[cursor].disp += 1,
            3 => arm[cursor + 1].base = 8,
            4 => arm[cursor + 3].imm = 15,
            5 => arm[output - 1].r0 = 6,
            6 => arm[output].index = 3,
            7 => arm[output + 2].imm = 15,
            _ => arm[n - 2].r0 = 9,
        }
        let mut data = [0; 768];
        let mut cpu = initial(&mut data, head, 0, 32);
        let saved = data;
        assert_eq!(
            run(&mut bc, &mut cpu, epoch).steps,
            full - 1,
            "mutation {change}"
        );
        assert_eq!(data[88..104], saved[88..104]);
    }
}
