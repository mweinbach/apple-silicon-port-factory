//! Stamped conditional byte expansion with overlapping input and output.
use super::*;
use crate::emu::avx512::{avx512_restore, avx512_snapshot};

fn graph(kind: u8) -> (Box<BlockCache>, u32, [u64; 3]) {
    let vex = kind & 1 != 0;
    let latch = guest(|a| {
        a.set_prefer_short_branch(!vex);
        let mut join = a.create_label();
        let mut exit = a.create_label();
        a.set_label(&mut join).unwrap();
        a.por(xmm3, xmm1).unwrap();
        a.por(xmm2, xmm1).unwrap();
        a.pshufd(xmm3, xmm3, 0x50).unwrap();
        a.movdqu(xmmword_ptr(rax + r14 * 8), xmm3).unwrap();
        a.pshufd(xmm2, xmm2, if vex { 0xee } else { 0x50 }).unwrap();
        a.movdqu(xmmword_ptr(rax + r14 * 8 + 16), xmm2).unwrap();
        a.add(r14, 4).unwrap();
        a.cmp(rbx, r14).unwrap();
        a.je(exit).unwrap();
        match kind / 2 {
            0 => a.movzx(r15d, word_ptr(rdx + r14)),
            1 => a.movzx(r15, byte_ptr(rdx + r14)),
            _ => a.mov(r15d, dword_ptr(rdx + r14)),
        }
        .unwrap();
        if vex {
            a.vmovd(xmm2, r15d).unwrap();
        } else {
            a.movd(xmm2, r15d).unwrap();
        }
        if kind >= 4 {
            a.mov(r15d, dword_ptr(rdx + r14 + 3)).unwrap();
        } else {
            a.movzx(r15d, word_ptr(rdx + r14 + 2)).unwrap();
        }
        a.movd(xmm4, r15d).unwrap();
        if vex {
            a.vpmovzxbd(xmm3, xmm2).unwrap();
        } else {
            a.pmovzxbd(xmm3, xmm2).unwrap();
        }
        match kind {
            0 => a.pmovzxbd(xmm2, xmm4),
            1 => a.pmovzxbw(xmm2, xmm4),
            2 => a.pmovzxbq(xmm2, xmm4),
            3 => a.pmovzxwd(xmm2, xmm4),
            4 => a.pmovzxwq(xmm2, xmm4),
            _ => a.pmovzxdq(xmm2, xmm4),
        }
        .unwrap();
        if vex {
            a.test(ecx, 4).unwrap();
            a.jne(join).unwrap();
        } else {
            a.cmp(ecx, 1).unwrap();
            a.je(join).unwrap();
        }
        a.pslld(xmm3, 8).unwrap();
        if vex {
            a.psrld(xmm2, 8).unwrap();
        } else {
            a.pslld(xmm2, 16).unwrap();
        }
        a.por(xmm3, xmm0).unwrap();
        a.por(xmm2, xmm0).unwrap();
        a.jmp(join).unwrap();
        a.set_label(&mut exit).unwrap();
    });
    let head = instructions(latch)[8].next_ip();
    let side = instructions(head)[7].next_ip();
    let (bc, epoch) = warm(head, [side, latch]);
    let entry = bc.index[BlockCache::slot(head)];
    assert_eq!(entry.len, 8);
    let off = entry.off as usize;
    assert!(region::candidate(&bc.ops[off..off + 8]));
    (bc, epoch, [head, side, latch])
}

fn input(head: u64, buf: &mut [u8], displacement: i64, guard: u64) -> Cpu {
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = head;
    cpu.gpr[1] = guard;
    cpu.gpr[2] = buf.as_mut_ptr() as u64 + 67;
    cpu.gpr[0] = cpu.gpr[2].wrapping_add_signed(displacement);
    cpu.gpr[3] = 20;
    cpu.gpr[15] = u64::MAX;
    cpu.cf = true;
    cpu.df = true;
    cpu.pfv = 17;
    cpu.xmm =
        core::array::from_fn(|i| 0x00030042000100800001002400010004u128.rotate_right(3 * i as u32));
    cpu.ymm_hi = core::array::from_fn(|i| u128::MAX - i as u128);
    cpu.last_bits.fill(8);
    cpu.jx.lb_on = (guard & 1) as u8;
    cpu.jx.ymm_dirty = u16::MAX;
    cpu.jx.zmm_hi_dirty = u16::MAX;
    cpu
}

#[test]
fn byte_expansion_matches_both_arms_every_cut_and_ordered_aliases() {
    let original = avx512_snapshot();
    let mut ext = original;
    ext.zmm_hi.fill([0xf1f2, u128::MAX]);
    for kind in 0..6 {
        let vex = kind & 1 != 0;
        let (mut bc, epoch, [head, ..]) = graph(kind);
        let slot = BlockCache::slot(head);
        let off = bc.index[slot].off as usize;
        for skew in [-33, -1, 0, 1, 4, 15, 123] {
            let saved: [u8; 384] = core::array::from_fn(|i| (i * 73 + (i >> 3)) as u8);
            let mut bytes = saved;
            for guard in [0, 1, 4, u64::MAX] {
                let init = input(head, &mut bytes, skew, guard);
                let skip = if vex {
                    guard & 4 != 0
                } else {
                    guard as u32 == 1
                };
                let cost = if skip { 17 } else { 22 };
                for budget in 1..=117 {
                    let mut run = |tag| {
                        bc.index[slot].burst_tag = tag;
                        avx512_restore(ext);
                        bytes = saved;
                        let mut cpu = init.clone();
                        loops::EXECUTED.with(|c| c.set(0));
                        TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
                        let e = unsafe {
                            interp_burst(&mut cpu, &mut *bc, slot, off, 8, epoch, budget)
                        };
                        let fx = match e.fx {
                            fast::Fx::Done => (0, 0),
                            fast::Fx::JccNear(t) => (1, t),
                            fast::Fx::Jmp(t) => (2, t),
                            _ => panic!("unexpected expansion exit"),
                        };
                        (
                            (
                                e.steps,
                                fx,
                                e.last_ip,
                                e.next_off,
                                e.next_left,
                                TEST_INTERP_BURST_CHAINS.with(|c| c.get()),
                            ),
                            (cpu.gpr, cpu.rip, cpu.rflags(), cpu.pfv, cpu.last_bits),
                            (
                                cpu.xmm,
                                cpu.ymm_hi,
                                cpu.jx.ymm_dirty,
                                cpu.jx.zmm_hi_dirty,
                                avx512_snapshot(),
                            ),
                            bytes,
                        )
                    };
                    let expected = run(0);
                    assert_eq!(
                        run(region::TAG),
                        expected,
                        "budget {budget}, kind {kind}, guard {guard}, skew {skew}"
                    );
                    let used = loops::EXECUTED.with(|c| c.get());
                    assert_eq!(
                        used > 0,
                        budget >= cost,
                        "budget {budget}, vex {vex}, guard {guard}"
                    );
                }
            }
        }
    }
    avx512_restore(original);
}

#[test]
fn byte_expansion_rejects_stale_blocks_changing_masks_bad_addresses_and_bit_shifts() {
    let (mut bc, epoch, ips @ [head, side, latch]) = graph(0);
    let mut bytes = [0x53; 384];
    let init = input(head, &mut bytes, 5, 0);
    let decline = |bc: &BlockCache, init: &Cpu| {
        let mut cpu = init.clone();
        let result = unsafe { region::run(&mut cpu, &bc.index, &bc.ops, head, epoch, 200) };
        assert!(result.is_none());
        assert_eq!(cpu.gpr, init.gpr);
        assert_eq!(cpu.xmm, init.xmm);
        assert_eq!(cpu.rflags(), init.rflags());
        assert_eq!(cpu.last_bits, init.last_bits);
        assert_eq!(bytes, [0x53; 384]);
    };
    for ip in ips {
        let slot = BlockCache::slot(ip);
        let saved = bc.index[slot];
        for kind in 0..4 {
            match kind {
                0 => bc.index[slot].ip ^= 16,
                1 => bc.index[slot].gen = 1,
                2 => bc.index[slot].fast_gen = epoch + 1,
                _ => bc.index[slot].off += 1,
            }
            for guard in [0, 1] {
                let mut cpu = init.clone();
                cpu.gpr[1] = guard;
                decline(&bc, &cpu);
            }
            bc.index[slot] = saved;
        }
    }
    for reg in [0, 2] {
        let mut cpu = init.clone();
        cpu.gpr[reg] = 1;
        decline(&bc, &cpu);
    }
    for (i, (ip, offset)) in [
        (head, 0),
        (head, 6),
        (side, 0),
        (side, 2),
        (latch, 5),
        (latch, 7),
    ]
    .into_iter()
    .enumerate()
    {
        let pos = bc.index[BlockCache::slot(ip)].off as usize + offset;
        let saved = bc.ops[pos];
        match i {
            0 => bc.ops[pos].base = 15,
            1 => bc.ops[pos].r0 = 14,
            2 => bc.ops[pos].imm ^= 1,
            3 => bc.ops[pos].r1 = 2, // OR distinct record bytes
            4 => bc.ops[pos].index = 15,
            _ => bc.ops[pos].r0 = 15,
        }
        decline(&bc, &init);
        bc.ops[pos] = saved;
    }
}
