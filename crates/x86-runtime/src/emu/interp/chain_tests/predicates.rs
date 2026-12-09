//! Decoded byte decisions, including direct links to a shared successor.
use super::transfers::compare_cuts;
use super::*;

#[test]
fn scalar_byte_sign_chains_reread_data_and_forward_only_a_matching_base() {
    for (signed, next_signed) in [(false, false), (false, true), (true, false), (true, true)] {
        for same_base in [false, true] {
            let head = guest(|a| {
                let mut check = a.create_label();
                let mut high = a.create_label();
                if signed {
                    a.movsx(r8, byte_ptr(rcx + 1)).unwrap();
                    a.test(r8, r8).unwrap();
                } else {
                    a.movzx(r8d, byte_ptr(rcx + 1)).unwrap();
                    a.test(r8b, r8b).unwrap();
                }
                a.js(check).unwrap();
                a.mov(r9d, 1).unwrap();
                a.jmp(r10).unwrap();
                a.set_label(&mut check).unwrap();
                let base = if same_base { rcx } else { rdx };
                if next_signed {
                    a.movsx(rax, byte_ptr(base + 2)).unwrap();
                    a.test(rax, rax).unwrap();
                } else {
                    a.movzx(eax, byte_ptr(base + 2)).unwrap();
                    a.test(al, al).unwrap();
                }
                a.js(high).unwrap();
                a.and(r8d, 0x7f).unwrap();
                a.shl(r8d, 7).unwrap();
                a.or(r8, rax).unwrap();
                a.mov(al, 2).unwrap();
                a.jmp(r10).unwrap();
                a.set_label(&mut high).unwrap();
                a.mov(r9d, 3).unwrap();
                a.jmp(r10).unwrap();
            });
            let (mut bc, ips, epoch) = stamp::<5>(head);
            let [start, low, check, merge, high] = ips.map(BlockCache::slot);
            let off = |slot: usize| bc.index[slot].off as usize;
            let source = off(start);
            let second = off(check);
            let shared = bc.arm_tokens[second];
            let combine = bc.arm_tokens[off(merge)];
            assert_eq!(combine as u8, 28 | 128);
            assert_eq!(bc.arm_tokens[source] as u8, if signed { 202 } else { 203 });
            assert_eq!(shared as u8, if next_signed { 202 } else { 203 });
            let mut bytes = [0u8; 16];
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = head;
            cpu.gpr[1] = bytes.as_mut_ptr() as u64;
            cpu.gpr[2] = cpu.gpr[1] + 8;
            cpu.gpr[10] = 0x1234;
            cpu.gpr[0] = u64::MAX;
            cpu.gpr[8] = u64::MAX;
            cpu.last_bits.fill(16);
            for track in [1, 0] {
                cpu.jx.lb_on = track;
                for (first, next) in [
                    (0, 255),
                    (127, 0),
                    (128, 0),
                    (255, 127),
                    (129, 128),
                    (128, 255),
                ] {
                    bytes[1] = first;
                    bytes[2] = if same_base { next } else { !next };
                    bytes[10] = next;
                    compare_cuts(&mut bc, ips, epoch, &cpu, &mut bytes, 13);
                }
            }

            // Reuse each edge without restamping. The second byte must
            // still come from a separate, correctly addressed load.
            for byte in 0..=u8::MAX {
                let next = byte.wrapping_mul(3);
                bytes[1] = byte;
                bytes[2] = if same_base { next } else { !next };
                bytes[10] = next;
                let mut run = cpu.clone();
                let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 13) };
                let expected = if byte < 128 {
                    low
                } else if next < 128 {
                    merge
                } else {
                    high
                };
                assert_eq!(p.slot, expected);
                assert_eq!(p.table_chains, if expected == low { 1 } else { 2 });
                if expected == merge {
                    assert_eq!(run.gpr[8], (u64::from(byte & 127) << 7) | u64::from(next));
                } else if expected == high {
                    let extended = if next_signed {
                        next as i8 as u64
                    } else {
                        u64::from(next)
                    };
                    assert_eq!(run.gpr[0], extended);
                }
            }
            assert_eq!(bc.arm_tokens[second], shared);
            assert_eq!(
                bc.scalar_edges.first_token(&bc.ops[source + 2], true),
                Some(shared + 2 * u16::from(same_base))
            );
            assert_eq!(bc.arm_tokens[bc.index[merge].off as usize], combine);
            assert_eq!(
                bc.scalar_edges.first_token(&bc.ops[second + 2], false),
                Some(combine | 1)
            );
            // A direct entry into the second block has no live base.
            cpu.rip = ips[2];
            compare_cuts(
                &mut bc,
                [ips[2], ips[3], ips[4]],
                epoch,
                &cpu,
                &mut bytes,
                11,
            );
        }
    }
}

#[test]
fn scalar_sign_load_overwriting_its_base_cannot_supply_the_next_address() {
    let head = guest(|a| {
        let mut second = a.create_label();
        let mut out = a.create_label();
        a.movsx(rcx, byte_ptr(rcx)).unwrap();
        a.test(cl, cl).unwrap();
        a.js(second).unwrap();
        a.set_label(&mut second).unwrap();
        a.movsx(r8, byte_ptr(rcx + 1)).unwrap();
        a.test(r8, r8).unwrap();
        a.js(out).unwrap();
        a.set_label(&mut out).unwrap();
        a.nop().unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<2>(head);
    let [start, dest] = ips.map(BlockCache::slot);
    let off = bc.index[start].off as usize;
    let first = bc.arm_tokens[bc.index[dest].off as usize];
    bc.scalar_edges.publish(bc.index[start].burst_tag);
    for byte in [0x80u8, 0xff, 0x81] {
        let mut bytes = [byte, 0x40];
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.jx.lb_on = 0;
        cpu.gpr[1] = bytes.as_mut_ptr() as u64;
        cpu.gpr[8] = 0x4567;
        let mut reference = cpu.clone();
        for op in &bc.ops[off..off + 2] {
            unsafe { fast::exec(&mut reference, op) };
        }
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 10) };
        assert_eq!((p.slot, p.steps, p.done), (dest, 3, 0));
        assert_eq!(cpu.gpr, reference.gpr);
        assert_eq!((cpu.rflags(), cpu.pfv), (reference.rflags(), reference.pfv));
        assert_eq!(
            bc.scalar_edges.first_token(&bc.ops[off + 2], true),
            Some(first)
        );
    }
}

#[test]
fn scalar_short_predicates_keep_full_flag_inputs_on_either_arm() {
    // Exercise the ordinary register or memory operation through FastOp
    // at every cut, including the point just before executing the Jcc.
    for (case, selector) in [
        (0, 78),
        (1, 79),
        (2, 80),
        (3, 81),
        (4, 82),
        (5, 83),
        (6, 84),
        (7, 85),
        (8, 86),
        (9, 87),
        (10, 88),
        (11, 89),
        (12, 124),
        (13, 125),
        (14, 126),
        (15, 127),
    ] {
        let head = guest(|a| {
            let mut yes = a.create_label();
            match case {
                0 | 1 => a.cmp(byte_ptr(rcx + 1), -1),
                2 | 3 => a.cmp(byte_ptr(rcx + 1), 0),
                4 | 5 => a.test(r8b, 0x81),
                6 | 7 => a.test(byte_ptr(rcx + rdx * 2 - 1), 0x81),
                8 => a.test(r8, r8),
                9 => a.test(r8d, r8d),
                10 | 11 => a.cmp(word_ptr(rcx + 2), 0),
                12 | 13 => a.cmp(dword_ptr(rcx + 4), 0),
                _ => a.cmp(qword_ptr(rcx + 8), 0),
            }
            .unwrap();
            match case {
                2 | 11 => a.js(yes),
                3 => a.jns(yes),
                8 => a.jle(yes),
                9 => a.jg(yes),
                x if x % 2 == 0 => a.je(yes),
                _ => a.jne(yes),
            }
            .unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut yes).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let off = bc.index[BlockCache::slot(head)].off as usize;
        assert_eq!(bc.arm_tokens[off] as u8, selector | 128, "case={case}");
        let mut words = [0u64; 3];
        // The aligned base exercises the specialized ordered halfword,
        // word and doubleword reads. Byte operands use odd addresses.
        let data = unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), 24) };
        for val in [
            0,
            1,
            0x7f,
            0x80,
            0x81,
            0xff,
            0x8000,
            0x8000_0000,
            1u64 << 63,
            u64::MAX,
        ] {
            data[1] = val as u8;
            data[2..4].copy_from_slice(&(val as u16).to_le_bytes());
            data[4..8].copy_from_slice(&(val as u32).to_le_bytes());
            data[8..16].copy_from_slice(&val.to_le_bytes());
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = head;
            cpu.gpr[1] = data.as_mut_ptr() as u64;
            cpu.gpr[2] = 1;
            cpu.gpr[8] = val;
            cpu.gpr[10] = 0x1234;
            cpu.last_bits.fill(8);
            for track in [0, 1] {
                cpu.jx.lb_on = track;
                compare_cuts(&mut bc, ips, epoch, &cpu, data, 6);
            }
            if case >= 10 {
                cpu.gpr[1] += 1;
                cpu.jx.lb_on = 0;
                compare_cuts(&mut bc, ips, epoch, &cpu, data, 6);
            }
        }
    }
}

#[test]
fn scalar_byte_pairs_observe_both_live_inputs_and_the_final_flags() {
    for subtract in [false, true] {
        let head = guest(|a| {
            let mut yes = a.create_label();
            if subtract {
                a.movzx(r10d, byte_ptr(rsi + r14 * 4 + 2)).unwrap();
                a.movzx(ebx, byte_ptr(rdi + r14 * 4 - 1)).unwrap();
                a.sub(r10d, ebx).unwrap();
                a.jne(yes).unwrap();
            } else {
                // The first byte replaces the first address register.
                a.movzx(eax, byte_ptr(rax)).unwrap();
                a.movzx(edx, byte_ptr(rdi + 3)).unwrap();
                a.xor(dl, al).unwrap();
                a.jns(yes).unwrap();
            }
            a.mov(r9d, 1).unwrap();
            a.jmp(r11).unwrap();
            a.set_label(&mut yes).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r11).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let [start, no, yes] = ips.map(BlockCache::slot);
        let mut bytes = [0u8; 32];
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.gpr[6] = bytes.as_mut_ptr() as u64;
        cpu.gpr[7] = cpu.gpr[6] + 8;
        cpu.gpr[0] = cpu.gpr[6] + 6;
        cpu.gpr[11] = 0x1234;
        cpu.gpr[14] = 1;
        cpu.gpr[2] = u64::MAX;
        cpu.last_bits.fill(64);
        for (first, second) in [(0, 0), (127, 128), (255, 255), (129, 130), (128, 0), (1, 2)] {
            bytes[6] = first;
            bytes[11] = second;
            for track in [1, 0] {
                cpu.jx.lb_on = track;
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut bytes, 7);
            }
            let mut run = cpu.clone();
            let progress = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 6) };
            let taken = if subtract {
                first != second
            } else {
                (first ^ second) < 128
            };
            assert_eq!(progress.table_chains, 1);
            assert_eq!(progress.slot, if taken { yes } else { no });
        }
    }
}

#[test]
fn scalar_memory_comparisons_choose_both_arms_and_keep_raw_flag_inputs() {
    for row in [31, 32, 48, 49, 69, 107, 109, 110, 111, 112, 113] {
        let head = guest(|a| {
            let mut yes = a.create_label();
            match row {
                31 => {
                    a.mov(r8, qword_ptr(rcx)).unwrap();
                    a.cmp(r8, qword_ptr(rcx + 8))
                }
                32 => a.cmp(r8d, dword_ptr(rcx + rdx * 4 + 4)),
                48 | 49 => a.cmp(dword_ptr(rcx + 8), r8d),
                69 | 107 => a.cmp(qword_ptr(rcx + 8), r8),
                109 => a.cmp(r8d, dword_ptr(rcx + 8)),
                110 => a.cmp(r8w, word_ptr(rcx + 8)),
                111 => a.cmp(word_ptr(rcx + 8), -1),
                112 => a.cmp(dword_ptr(rcx + rdx * 4 + 4), 0),
                _ => a.cmp(r8, qword_ptr(rcx + 8)),
            }
            .unwrap();
            match row {
                31 => a.jge(yes),
                48 | 109 => a.jne(yes),
                69 => a.je(yes),
                107 => a.jl(yes),
                111 => a.jb(yes),
                112 => a.jns(yes),
                _ => a.jae(yes),
            }
            .unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut yes).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let start = BlockCache::slot(head);
        let off = bc.index[start].off as usize;
        assert_eq!(bc.arm_tokens[off] as u8, row | 128, "row {row}");
        let mut words = [0u64; 4];
        let data = unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), 32) };
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.gpr[2] = 1;
        cpu.gpr[10] = 0x1234;
        cpu.last_bits.fill(8);
        let mut arms = 0;
        for (a, b) in [
            (0u64, 0u64),
            (0, 1),
            (1, 0),
            (u64::MAX, 1 << 63),
            (1 << 63, u64::MAX),
            (0xffff_ffff_0000_0000, 0x8000_ffff),
            (0x8000, 0xffff_ffff_ffff_8000),
        ] {
            for offset in [0, 7] {
                data[offset..offset + 8].copy_from_slice(&a.to_le_bytes());
                data[offset + 8..offset + 16].copy_from_slice(&b.to_le_bytes());
                cpu.gpr[1] = data.as_mut_ptr() as u64 + offset as u64;
                cpu.gpr[8] = a;
                for track in [1, 0] {
                    cpu.jx.lb_on = track;
                    compare_cuts(&mut bc, ips, epoch, &cpu, data, 7);
                }
                if offset == 0 {
                    let mut run = cpu.clone();
                    let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 7) };
                    assert_eq!(p.table_chains, 1);
                    arms |= run.gpr[9];
                }
            }
        }
        assert_eq!(arms, 3, "row {row}");
    }
}

#[test]
fn scalar_double_read_retires_only_the_completed_load_on_a_guard_exit() {
    for alias in [false, true] {
        let head = guest(|a| {
            let mut end = a.create_label();
            let dst = if alias { rcx } else { r8 };
            a.cmp(rdx, 5).unwrap();
            a.mov(dst, qword_ptr(rcx)).unwrap();
            a.cmp(dst, qword_ptr(rcx + 8)).unwrap();
            a.jge(end).unwrap();
            a.set_label(&mut end).unwrap();
        });
        let (mut bc, _, epoch) = stamp::<1>(head);
        let start = BlockCache::slot(head);
        let off = bc.index[start].off as usize;
        assert_eq!(bc.arm_tokens[off + 1] as u8 == 31 | 128, !alias);
        let value = 17u64;
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.gpr[8] = u64::MAX;
        let mut flags = cpu.clone();
        flags.update_flags_sub(0, 5, 64);
        // Force the second address below the allowed range even when
        // the first load did not replace the base.
        bc.ops[off + 2].disp = -(core::ptr::addr_of!(value) as i64);
        for first in [false, true] {
            let mut run = cpu.clone();
            run.gpr[1] = if first {
                0
            } else {
                core::ptr::addr_of!(value) as u64
            };
            let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 5) };
            assert_eq!(p.done, if first { 1 } else { 2 });
            if !first {
                assert_eq!(run.gpr[if alias { 1 } else { 8 }], value);
            }
            assert_eq!((run.rflags(), run.pfv), (flags.rflags(), flags.pfv));
        }
    }
}

#[test]
fn scalar_result_branches_use_the_shift_or_increment_that_supplied_the_flags() {
    for form in 0..5 {
        let head = guest(|a| {
            let mut yes = a.create_label();
            match form {
                0 => a.inc(r8),
                1 => a.dec(r8),
                2 => a.inc(qword_ptr(rsi)),
                3 => a.dec(qword_ptr(rsi)),
                _ => a.shl(r8, 1),
            }
            .unwrap();
            // The store or register move supersedes the result, but
            // INC/DEC's saved operand must still determine the branch.
            match form {
                0 | 1 => a.mov(r8d, 0).unwrap(),
                2 | 3 => a.mov(qword_ptr(rsi), rdx).unwrap(),
                _ => {}
            }
            a.je(yes).unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut yes).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let start = BlockCache::slot(head);
        let off = bc.index[start].off as usize;
        let len = bc.index[start].len as usize;
        let mut words = [0u64; 2];
        let data = unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), 16) };
        let mut cpu = Cpu::new_zeroed();
        cpu.jx.lb_on = 0;
        cpu.rip = head;
        cpu.gpr[6] = data.as_mut_ptr() as u64;
        cpu.gpr[10] = 0x1234;
        for width in [8, 16, 32, 64] {
            if form == 4 && width < 32 {
                continue;
            }
            bc.ops[off].w = width;
            for cc in [5, 6, 9, 10] {
                bc.ops[off + len - 1].x = cc;
                let stamp = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, len).unwrap();
                (bc.index[start].burst_tag, bc.index[start].burst_data) = stamp;
                let sign = 1u64 << (width - 1);
                let mut arms = 0;
                for value in [0, 1, sign - 1, sign, sign + 1, u64::MAX] {
                    cpu.cf = value & 1 != 0;
                    cpu.gpr[8] = value;
                    data[..8].copy_from_slice(&value.to_le_bytes());
                    compare_cuts(&mut bc, ips, epoch, &cpu, data, 7);
                    let mut run = cpu.clone();
                    let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 7) };
                    assert_eq!(p.table_chains, 1);
                    arms |= run.gpr[9];
                    if form != 4 {
                        assert_eq!(run.cf, cpu.cf);
                    }
                }
                assert_eq!(arms, 3, "form={form} width={width} cc={cc}");
            }
        }
    }
}

// Two successors differ by exactly bit seven of their first token.
// A negative value between -37 and zero takes the register JL and
// falls through the immediate JL. Alternate them on one warm source.
#[test]
fn scalar_warm_links_keep_the_full_compare_selector() {
    let head = guest(|a| {
        let mut immediate = a.create_label();
        let mut less = a.create_label();
        a.test(rax, rax).unwrap();
        a.jne(immediate).unwrap();
        a.cmp(r8, rax).unwrap();
        a.jl(less).unwrap();
        a.set_label(&mut immediate).unwrap();
        a.cmp(r8, -37).unwrap();
        a.jl(less).unwrap();
        a.mov(r9d, 0).unwrap();
        a.jmp(r11).unwrap();
        a.set_label(&mut less).unwrap();
        a.mov(r9d, 1).unwrap();
        a.jmp(r11).unwrap();
    });
    let (mut bc, ips, epoch) = stamp::<5>(head);
    let [start, reg, imm, fall, taken] = ips.map(BlockCache::slot);
    let reg_token = bc.arm_tokens[bc.index[reg].off as usize];
    let imm_token = bc.arm_tokens[bc.index[imm].off as usize];
    assert_eq!(reg_token as u8, 120);
    assert_eq!(reg_token ^ imm_token, 1 << 7);
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = head;
    cpu.jx.lb_on = 0;
    cpu.gpr[11] = 0x1234;
    for x in [i64::MIN, -38, -37, -1, 0, 1, i64::MAX] {
        cpu.gpr[8] = x as u64;
        for choose in [0, 1] {
            cpu.gpr[0] = choose;
            compare_cuts(&mut bc, ips, epoch, &cpu, &mut [], 9);
        }
    }
    cpu.gpr[8] = u64::MAX;
    for choose in [0, 1, 0, 1] {
        let mut run = cpu.clone();
        run.gpr[0] = choose;
        let progress = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 9) };
        assert_eq!(progress.slot, if choose == 0 { taken } else { fall });
        assert_eq!(progress.table_chains, 2);
        assert_eq!(run.gpr[9], 1 - choose);
    }
    let branch = &bc.ops[bc.index[start].off as usize + 1];
    assert_eq!(bc.scalar_edges.first_token(branch, false), Some(reg_token));
    assert_eq!(bc.scalar_edges.first_token(branch, true), Some(imm_token));
}

#[test]
fn scalar_fused_cmov_branches_keep_pre_write_operands_across_budget_cuts() {
    for row in 162..=164 {
        let head = guest(|a| {
            let mut yes = a.create_label();
            // Overwrite an input before branching on the saved comparison.
            match row {
                162 => {
                    a.cmp(byte_ptr(rsi + 1), -1).unwrap();
                    a.cmove(esi, edx).unwrap();
                    a.je(yes).unwrap();
                }
                163 => {
                    a.cmp(eax, ecx).unwrap();
                    a.cmovle(eax, edx).unwrap();
                    a.jle(yes).unwrap();
                }
                _ => {
                    a.test(eax, ecx).unwrap();
                    a.cmovg(ecx, edx).unwrap();
                    a.jg(yes).unwrap();
                }
            }
            a.sete(r8b).unwrap();
            a.mov(r9d, 0).unwrap();
            a.jmp(r11).unwrap();
            a.set_label(&mut yes).unwrap();
            a.setl(r8b).unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r11).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<3>(head);
        let [source, fall, taken] = ips.map(BlockCache::slot);
        let from = bc.index[source];
        assert_eq!(bc.arm_tokens[from.off as usize] as u8, row);
        for (x, y) in [
            (0_i32, 0_i32),
            (-1, 0),
            (1, 1),
            (i32::MIN, 1),
            (i32::MAX, -1),
        ] {
            let mut bytes = [0, x as u8];
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = head;
            cpu.jx.lb_on = 0;
            cpu.gpr[0] = 0x8000_0000_0000_0000 | u64::from(x as u32);
            cpu.gpr[1] = 0x1000_0000_0000_0000 | u64::from(y as u32);
            cpu.gpr[2] = 0xdead_beef;
            cpu.gpr[6] = bytes.as_ptr() as u64;
            cpu.gpr[11] = 0x1234;
            compare_cuts(&mut bc, ips, epoch, &cpu, &mut bytes, 7);
            let choose = match row {
                162 => x as u8 == 255,
                163 => x <= y,
                _ => (x & y) > 0,
            };
            let p = unsafe { scalar::run_chain(&mut cpu, &bc, source, epoch, 6) };
            assert_eq!(p.table_chains, 1);
            assert_eq!(p.slot, if choose { taken } else { fall });
            assert_eq!(cpu.gpr[9], u64::from(choose));
        }
    }
}
