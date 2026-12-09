//! Follow the same interleaved readers through both sides of a count
//! diamond, a frame spill, a register cursor and the loop's exit test.
use super::*;

#[path = "guarded_tests.rs"]
mod guarded_tests;

fn cycle() -> (Box<BlockCache>, Vec<usize>, u32, u32) {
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
        a.mov(edx, ecx).unwrap();
        a.shr(edx, 3).unwrap();
        a.sub(r10, rdx).unwrap();
        a.mov(rax, rdi).unwrap();
        a.add(rax, 4).unwrap();
        a.mov(r9, qword_ptr(r10)).unwrap();
        a.or(r9, 1).unwrap();
        a.and(cl, 7).unwrap();
        a.shl(r9, cl).unwrap();
        a.lea(rsi, ptr(rsi + 4)).unwrap();
        a.mov(rdi, rax).unwrap();
        a.cmp(rax, qword_ptr(rbp + 40)).unwrap();
        a.jae(exit).unwrap();
        for n in 0..4 {
            for (reg, dest) in [(r8, rsi), (r9, rdi)] {
                a.mov(rcx, reg).unwrap();
                a.shr(rcx, 60).unwrap();
                a.movzx(ecx, word_ptr(r12 + rcx * 2)).unwrap();
                a.shl(reg, cl).unwrap();
                a.mov(byte_ptr(dest + n), ch).unwrap();
            }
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
        a.mov(r11d, ecx).unwrap();
        a.shr(r11d, 3).unwrap();
        a.mov(r8, qword_ptr(rbp + 8)).unwrap();
        a.sub(r8, r11).unwrap();
        a.mov(qword_ptr(rbp + 8), r8).unwrap();
        a.mov(r8, qword_ptr(r8)).unwrap();
        a.or(r8, 1).unwrap();
        a.and(cl, 7).unwrap();
        a.shl(r8, cl).unwrap();
        a.test(r9d, r9d).unwrap();
        a.jne(low).unwrap();
        a.shr(r9, 32).unwrap();
        a.tzcnt(ecx, r9d).unwrap();
        a.or(ecx, 32).unwrap();
        a.jmp(latch).unwrap();
        a.set_label(&mut exit).unwrap();
    });
    warm_cycle(begin)
}

fn warm_cycle(begin: u64) -> (Box<BlockCache>, Vec<usize>, u32, u32) {
    let head = {
        let mut bc = Box::new(BlockCache::new());
        let (off, len) = unsafe { BlockCache::get(&mut *bc, begin, &mut 0) }
            .ok()
            .unwrap();
        let end = bc.ops[off + len - 1];
        assert_eq!(end.kind, fast::K_JCC);
        end.ip + u64::from(end.len)
    };
    let (mut bc, mut slots, epoch, full) = warm_head(head);
    let mut visit = vec![*slots.last().unwrap()];
    while let Some(slot) = visit.pop() {
        let e = bc.index[slot];
        let op = bc.ops[e.off as usize + e.len as usize - 1];
        let next = op.ip + u64::from(op.len);
        if next == head {
            continue;
        }
        assert!(matches!(op.kind, fast::K_JCC | fast::K_JMP));
        for ip in [op.imm, next]
            .into_iter()
            .take(if op.kind == fast::K_JCC { 2 } else { 1 })
        {
            let slot = BlockCache::slot(ip);
            if slots.contains(&slot) {
                assert_eq!(bc.index[slot].ip, ip);
                continue;
            }
            assert!(slots.len() < 12);
            unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
                .ok()
                .unwrap();
            bc.index[slot].fast_gen = epoch;
            slots.push(slot);
            visit.push(slot);
        }
    }
    (bc, slots, epoch, full)
}

fn setup(data: &mut [u8; 768], ip: u64, skew: usize, alias: bool) -> Cpu {
    let base = data.as_mut_ptr() as u64;
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = ip;
    cpu.jx.lb_on = 1;
    cpu.last_bits.fill(16);
    cpu.df = true;
    cpu.pfv = 0x35;
    let frame = 80 + skew;
    cpu.gpr[5] = base + frame as u64;
    cpu.gpr[6] = base + 448;
    cpu.gpr[7] = base + 512;
    cpu.gpr[10] = base + 355 + skew as u64;
    cpu.gpr[12] = base;
    let cursor = if alias {
        base + frame as u64 + 8
    } else {
        base + 259 + skew as u64
    };
    data[frame + 8..frame + 16].copy_from_slice(&cursor.to_le_bytes());
    data[frame + 40..frame + 48].copy_from_slice(&(base + 524).to_le_bytes());
    for (i, word) in data[..32].chunks_exact_mut(2).enumerate() {
        word.copy_from_slice(&[(i * 7) as u8, (i * 5 + 13) as u8]);
    }
    cpu
}

fn compare(bc: &mut BlockCache, epoch: u32, init: &Cpu, data: &mut [u8; 768], budget: u32) -> u64 {
    let slot = BlockCache::slot(init.rip);
    let e = bc.index[slot];
    let saved = *data;
    let mut run = |tag| {
        *data = saved;
        bc.index[slot].burst_tag = tag;
        let mut cpu = init.clone();
        loops::EXECUTED.with(|c| c.set(0));
        TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
        let exit = unsafe {
            interp_burst(
                &mut cpu,
                &mut *bc,
                slot,
                e.off as usize,
                e.len as usize,
                epoch,
                budget,
            )
        };
        let fx = match exit.fx {
            fast::Fx::Done => (0, 0),
            fast::Fx::JccNear(ip) => (1, ip),
            fast::Fx::Jmp(ip) => (2, ip),
            _ => panic!("unexpected control transfer"),
        };
        (
            (exit.steps, exit.last_ip, exit.next_off, exit.next_left, fx),
            (cpu.gpr, cpu.last_bits, cpu.rflags(), cpu.pfv, cpu.rip),
            TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
            *data,
        )
    };
    let expected = run(0);
    let got = run(streams::TAG);
    assert_eq!(got.0, expected.0, "budget {budget}");
    assert_eq!(got.1, expected.1, "budget {budget}");
    assert_eq!(got.2, expected.2, "budget {budget}");
    assert_eq!(got.3, expected.3, "budget {budget}");
    *data = saved;
    loops::EXECUTED.with(|c| c.get())
}

#[test]
fn repeated_refills_match_all_cuts_both_arms_and_overlapping_cursors() {
    let (mut bc, slots, epoch, full) = cycle();
    let ip = bc.index[slots[0]].ip;
    for skew in 0..16 {
        let mut data = core::array::from_fn(|i| (i * 53 + 3) as u8);
        let mut cpu = setup(&mut data, ip, skew, skew & 1 != 0);
        cpu.jx.lb_on = (skew & 2 == 0) as u8;
        cpu.gpr[8] = [0, 8, 1 << 46, 1 << 31][skew % 4];
        cpu.gpr[9] = [1 << 42, 0, 3, 1 << 27][skew % 4];
        for budget in 1..=240 {
            compare(&mut bc, epoch, &cpu, &mut data, budget);
        }
        assert!(compare(&mut bc, epoch, &cpu, &mut data, 500) > u64::from(full) * 3);
    }
}

#[test]
fn cached_refills_require_all_arms_and_stop_at_the_exact_refused_load() {
    let (mut bc, slots, epoch, full) = cycle();
    let ip = bc.index[slots[0]].ip;
    let mut data = [0u8; 768];
    let mut cpu = setup(&mut data, ip, 3, false);
    cpu.gpr[8] = 1 << 24;
    cpu.gpr[9] = 1 << 47;
    let saved = data;
    let accelerated = |bc: &mut BlockCache| {
        let mut c = cpu.clone();
        let p = unsafe {
            bc.loops
                .streams
                .run(&mut c, &bc.index, &bc.ops, ip, epoch, 500)
        }
        .unwrap();
        (p.steps, c.gpr[10])
    };
    assert!(accelerated(&mut bc).0 > full * 3);
    for &slot in &slots[2..] {
        let e = bc.index[slot];
        for change in 0..5 {
            data = saved;
            bc.index[slot] = e;
            match change {
                0 => bc.index[slot].fast_gen = 0,
                1 => bc.index[slot].r#gen = 1,
                2 => bc.index[slot].ip ^= 8,
                3 => bc.index[slot].off = bc.index[slots[0]].off,
                _ => bc.index[slot].len = 1,
            }
            assert_eq!(accelerated(&mut bc), (full - 1, cpu.gpr[10]));
            assert_eq!(data[91..99], saved[91..99]);
            bc.index[slot] = e;
            assert!(accelerated(&mut bc).0 > full * 3);
        }
    }
    data = saved;
    data[91..99].copy_from_slice(&3u64.to_le_bytes());
    let p = unsafe {
        bc.loops
            .streams
            .run(&mut cpu, &bc.index, &bc.ops, ip, epoch, 500)
    }
    .unwrap();
    let loops::region::Resume::Before(slot, 5) = p.resume else {
        panic!("expected exact load exit")
    };
    let entry = bc.index[slot];
    let load = bc.ops[entry.off as usize + entry.len as usize - 6];
    assert_eq!(load.kind, fast::K_MOV_RM);
    assert_eq!((cpu.gpr[1], cpu.gpr[8], cpu.gpr[11]), (24, 0, 3));
    assert_eq!(data[91..99], [0; 8]);
    assert_eq!(p.steps, full + 7);
}

#[test]
fn refills_reject_unproved_cursor_dependencies_and_divergent_arms() {
    let (mut bc, slots, epoch, full) = cycle();
    let ip = bc.index[slots[0]].ip;
    let mut data = [0u8; 768];
    let init = setup(&mut data, ip, 1, false);
    let saved = data;
    // The last count path falls through into the register-cursor update.
    let latch = slots
        .iter()
        .map(|&s| bc.index[s])
        .find(|e| {
            let op = bc.ops[e.off as usize + e.len as usize - 1];
            op.ip + u64::from(op.len) == ip && bc.ops[e.off as usize].kind == fast::K_TZCNT_RR
        })
        .unwrap();
    let at = latch.off as usize;
    for (delta, edit) in [0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]
        .into_iter()
        .enumerate()
    {
        let orig = bc.ops[at + edit];
        let op = &mut bc.ops[at + edit];
        match delta {
            0 => op.r1 = 8,
            1 => op.imm = 2,
            2 => op.r1 = 9,
            3 => op.r1 = 9,
            4 => op.r0 = 1,
            5 => op.index = 3,
            6 => op.imm = 3,
            7 => op.w = 32,
            8 => op.x ^= 1,
            9 => op.index = 0,
            10 => op.r0 = 5,
            11 => op.base = 7,
            _ => op.len += 1,
        }
        data = saved;
        bc.loops.clear();
        let mut cpu = init.clone();
        let p = unsafe {
            bc.loops
                .streams
                .run(&mut cpu, &bc.index, &bc.ops, ip, epoch, 500)
        }
        .unwrap();
        assert_eq!(p.steps, full - 1, "edit {edit}");
        assert_eq!(data[89..97], saved[89..97]);
        bc.ops[at + edit] = orig;
    }
}
