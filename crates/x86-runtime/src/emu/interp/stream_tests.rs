//! Differential checks for ordered interleaved bit streams spanning
//! multiple real decoder blocks. Include every incomplete budget.
use super::*;
use loops::region::streams;

fn warm(lanes: usize, rounds: i32, near: bool) -> (Box<BlockCache>, Vec<usize>, u32, u32) {
    let head = guest(|a| {
        a.set_prefer_short_branch(!near);
        let mut exit = a.create_label();
        a.mov(rbx, rax).unwrap();
        a.mov(rax, r13).unwrap();
        for n in 0..rounds {
            for i in 0..lanes {
                let stream = [r8, r9, r10, r11][i];
                let target = [rax, rdx, rbx, rdi][i];
                a.mov(rcx, stream).unwrap();
                a.shr(rcx, 60).unwrap();
                a.movzx(ecx, word_ptr(r12 + rcx * 2 + 6)).unwrap();
                a.shl(stream, cl).unwrap();
                if n == rounds - 1 && i == 1 {
                    a.mov(r14, rdx).unwrap();
                }
                if n == rounds - 1 && i == lanes - 1 {
                    a.mov(r13, rdi).unwrap();
                }
                a.mov(byte_ptr(target + n - 1), ch).unwrap();
            }
        }
        if near {
            a.cmp(r8, 3).unwrap();
        } else {
            a.test(r8d, r8d).unwrap();
        }
        a.je(exit).unwrap();
        a.nop().unwrap();
        a.set_label(&mut exit).unwrap();
    });
    let mut bc = Box::new(BlockCache::new());
    let epoch = bc.sync_fast_gen(loops::MODE_BIT);
    let mut slots = Vec::new();
    let mut ip = head;
    let mut full = 0;
    loop {
        let slot = BlockCache::slot(ip);
        let (off, len) = unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
            .ok()
            .unwrap();
        full += len as u32;
        assert!(!slots.contains(&slot));
        slots.push(slot);
        let end = bc.ops[off + len - 1];
        bc.index[slot].fast_gen = epoch;
        if ip == head {
            assert!(streams::candidate(&bc.ops[off..off + len]));
            bc.index[slot].burst_tag = streams::TAG;
        }
        if end.kind == fast::K_JCC {
            break;
        }
        assert_eq!(len, BLK_MAX_INSNS);
        ip = end.ip + u64::from(end.len);
    }
    (bc, slots, epoch, full)
}

fn input(base: u64, alias: bool) -> Cpu {
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr = core::array::from_fn(|i| 0x7131_6265_9001_4832u64.wrapping_mul(i as u64 + 3));
    cpu.gpr[12] = base;
    for (i, r) in [0, 2, 7, 13].into_iter().enumerate() {
        cpu.gpr[r] = base
            + if alias {
                7 + i as u64
            } else {
                65 + 16 * i as u64
            };
    }
    cpu.last_bits.fill(16);
    cpu.jx.lb_on = 1;
    cpu.df = true;
    cpu.cf = true;
    cpu.pfv = 0xad;
    cpu
}

#[test]
fn interleaved_streams_match_all_cuts_lane_counts_aliases_and_shift_widths() {
    for (lanes, rounds) in [(1, 7), (2, 5), (3, 6), (4, 5), (4, 6)] {
        for near in [false, true] {
            let (mut bc, slots, epoch, full) = warm(lanes, rounds, near);
            assert!((2..=4).contains(&slots.len()));
            let first = slots[0];
            let e = bc.index[first];
            let mut words = [0u16; 80];
            for (alias, count, track) in [
                (false, 0, 1),
                (true, 1, 1),
                (true, 63, 0),
                (false, 64, 1),
                (true, 127, 1),
                (false, 255, 0),
            ] {
                let mut init = input(words.as_mut_ptr() as u64, alias);
                init.jx.lb_on = track;
                init.rip = e.ip;
                if count == 64 {
                    init.gpr[8] = if near { 3 } else { 0 };
                }
                for budget in 1..=full + 1 {
                    let mut run = |tag| {
                        for (i, word) in words.iter_mut().enumerate() {
                            *word = ((i as u16 * 37 + 19) << 8) | count;
                        }
                        bc.index[first].burst_tag = tag;
                        let mut cpu = init.clone();
                        TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                        loops::EXECUTED.with(|c| c.set(0));
                        let exit = unsafe {
                            interp_burst(
                                &mut cpu,
                                &mut *bc,
                                first,
                                e.off as usize,
                                e.len as usize,
                                epoch,
                                budget,
                            )
                        };
                        let fx = match exit.fx {
                            fast::Fx::Done => None,
                            fast::Fx::JccNear(t) => Some(t),
                            _ => panic!("unexpected stream exit"),
                        };
                        (
                            (exit.steps, exit.last_ip, exit.next_off, exit.next_left, fx),
                            (cpu.gpr, cpu.last_bits, cpu.rflags(), cpu.pfv, cpu.rip),
                            TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
                            words,
                        )
                    };
                    assert_eq!(
                        run(0),
                        run(streams::TAG),
                        "lanes={lanes} rounds={rounds} budget={budget}"
                    );
                    let accelerated = loops::EXECUTED.with(|c| c.get());
                    assert_eq!(
                        accelerated,
                        if budget >= full {
                            u64::from(full - 1)
                        } else {
                            0
                        }
                    );
                }
            }
        }
    }
}

#[test]
fn interleaved_streams_revalidate_addresses_all_stamps_and_replaced_decode_slots() {
    let (mut bc, slots, epoch, full) = warm(4, 5, false);
    let head = bc.index[slots[0]].ip;
    let mut data = [0x2901u16; 80];
    let init = input(data.as_mut_ptr() as u64, false);
    let run = |bc: &mut BlockCache, cpu: &mut Cpu, epoch, budget| {
        let before = (cpu.gpr, cpu.last_bits, cpu.rflags(), cpu.rip, cpu.pfv, data);
        let result = unsafe {
            bc.loops
                .streams
                .run(cpu, &bc.index, &bc.ops, head, epoch, budget)
        };
        if result.is_none() {
            assert_eq!(
                before,
                (cpu.gpr, cpu.last_bits, cpu.rflags(), cpu.rip, cpu.pfv, data)
            );
        }
        result.is_some()
    };
    assert!(run(&mut bc, &mut init.clone(), epoch, full));
    assert!(!run(&mut bc, &mut init.clone(), epoch, full - 1));
    assert!(!run(&mut bc, &mut init.clone(), 0, full));
    for (r, addr) in [
        (0, 1),
        (2, 0),
        (7, 0x8000_0000_0000),
        (13, 0x7fff_ffff_ffff),
        (12, 0),
        (12, init.gpr[12] + 1),
        (12, 0x7fff_ffff_fff0),
    ] {
        let mut cpu = init.clone();
        cpu.gpr[r] = addr;
        assert!(!run(&mut bc, &mut cpu, epoch, full));
    }
    for idx in slots {
        let saved = bc.index[idx];
        for n in 0..5 {
            match n {
                0 => bc.index[idx].ip += 1,
                1 => bc.index[idx].fast_gen = epoch + 1,
                2 => bc.index[idx].gen = 1,
                3 => bc.index[idx].len -= 1,
                _ => {
                    let off = saved.off as usize;
                    let dst = 512;
                    bc.ops.copy_within(off..off + saved.len as usize, dst);
                    bc.ops[dst].kind = fast::K_GENERIC;
                    bc.index[idx].off = dst as u32;
                }
            }
            assert!(
                !run(&mut bc, &mut init.clone(), epoch, full),
                "slot={idx} edit={n}"
            );
            bc.index[idx] = saved;
            assert!(run(&mut bc, &mut init.clone(), epoch, full));
        }
    }
}

#[test]
fn interleaved_streams_reject_unproved_dataflow_and_keep_the_original_memory_order() {
    let (mut bc, slots, epoch, full) = warm(4, 5, false);
    let first = bc.index[slots[0]];
    let raw = first.off as usize;
    let mut data = [0x4600u16; 80];
    let mut cpu = input(data.as_mut_ptr() as u64, false);
    let base = data.as_mut_ptr() as u64;
    // The first lane reads 0x4600 and overwrites the low byte of the
    // second lane's table entry with 0x46. Its shift must now be six.
    cpu.gpr[8] = 0;
    cpu.gpr[9] = 1 << 60;
    cpu.gpr[13] = base + 9;
    let original = cpu.clone();
    assert!(unsafe {
        bc.loops
            .streams
            .run(&mut cpu, &bc.index, &bc.ops, first.ip, epoch, full)
    }
    .is_some());
    assert_eq!(data[4], 0x4646);
    assert_eq!(cpu.gpr[9], 0);
    assert_eq!(cpu.last_bits[9], 64);
    assert_eq!(cpu.last_bits[8], 16);

    let saved = data;
    for edit in 0..16 {
        let at = [
            0,
            1,
            2,
            3,
            4,
            5,
            6,
            6,
            7,
            9,
            12,
            22,
            26,
            26,
            full as usize - 2,
            full as usize - 1,
        ][edit];
        let old = bc.ops[raw + at];
        let op = &mut bc.ops[raw + at];
        match edit {
            0 => op.r0 = 8,  // a queued move writes a stream
            1 => op.r1 = 10, // or reads one
            2 => op.r1 = 1,
            3 => op.imm = 47,
            4 => op.base = 8,
            5 => op.r0 = 7,
            6 => op.r1 = 0x80, // AH instead of CH
            7 => op.index = 9,
            8 => op.r1 = 8, // same stream used twice
            9 => op.disp += 8,
            10 => op.w = 32,
            11 => op.r1 = 11, // wrong lane in next group
            12 => op.base = 9,
            13 => op.disp -= 1,          // non-consecutive store
            14 => op.kind = fast::K_NOP, // shifts would leave live flags
            _ => op.kind = fast::K_JMP,
        }
        // Replacing the decode arena clears every cached proof.
        bc.loops.clear();
        let mut got = original.clone();
        let result = unsafe {
            bc.loops
                .streams
                .run(&mut got, &bc.index, &bc.ops, first.ip, epoch, full)
        };
        assert!(result.is_none(), "edit={edit}");
        assert_eq!(got.gpr, original.gpr);
        assert_eq!(got.rflags(), original.rflags());
        assert_eq!(data, saved);
        bc.ops[raw + at] = old;
    }
}
