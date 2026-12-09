use super::*;

fn normalization(counter: bool, increment: i32) -> Vec<FastOp> {
    assemble(|a| {
        let mut start = a.create_label();
        a.set_label(&mut start).unwrap();
        a.mov(r9d, dword_ptr(rax + r10 * 8 + 12)).unwrap();
        a.movzx(r11d, word_ptr(rsi + r9 * 2)).unwrap();
        a.lea(ecx, ptr(r11 + increment)).unwrap();
        a.mov(word_ptr(rsi + r9 * 2), cx).unwrap();
        a.bsr(edi, r11d).unwrap();
        a.mov(ecx, r14d).unwrap();
        a.sub(ecx, edi).unwrap();
        a.mov(byte_ptr(rax + r10 * 8 + 11), cl).unwrap();
        a.shl(r11d, cl).unwrap();
        a.sub(r11d, r15d).unwrap();
        a.mov(word_ptr(rax + r10 * 8 + 8), r11w).unwrap();
        a.movzx(ecx, byte_ptr(r8 + r9)).unwrap();
        a.mov(byte_ptr(rax + r10 * 8 + 10), cl).unwrap();
        a.mov(ecx, dword_ptr(rbx + r9 * 4)).unwrap();
        a.mov(dword_ptr(rax + r10 * 8 + 12), ecx).unwrap();
        a.add(r10, 1).unwrap();
        if counter {
            a.sub(edx, 1).unwrap();
        } else {
            a.cmp(rdx, r10).unwrap();
        }
        a.jne(start).unwrap();
    })
}

fn setup(base: u64, skew: u64) -> Cpu {
    let mut cpu = input();
    cpu.gpr[0] = base + skew;
    cpu.gpr[2] = 11;
    cpu.gpr[3] = base + 768 + ((3 * skew) & 7);
    cpu.gpr[6] = base + 256 + ((5 * skew) & 7);
    cpu.gpr[7] = 0x8000_1234_ffff_ffdf;
    cpu.gpr[8] = base + 512;
    cpu.gpr[10] = 0;
    cpu.gpr[15] = 0x8000_4321;
    cpu.last_bits[7] = 8;
    cpu
}

#[test]
fn ranked_records_match_each_cut_with_zero_counts_wraparound_and_unaligned_fields() {
    let mut data = [0u8; 1024];
    let base = data.as_mut_ptr() as u64;
    for (counter, increment) in [(false, 1), (true, -1), (false, 0), (true, 0x4001)] {
        let ops = normalization(counter, increment);
        for skew in 0..8 {
            let mut cpu = setup(base, skew);
            cpu.jx.lb_on = u8::from(skew != 6);
            cpu.gpr[14] = [0, 1, 8, 16, 31, 32, 63, u64::MAX][skew as usize];
            for zero in [false, true] {
                for limit in 1..=12 {
                    data.fill(0);
                    for i in 0..11 {
                        let p = skew as usize + 12 + i * 8;
                        data[p] = if zero { i as u8 } else { (i % 5) as u8 };
                        let k = (cpu.gpr[6] - base) as usize + i * 2;
                        let v = if zero {
                            0
                        } else {
                            [0u16, 1, 0, 0x8000, 0xffff][i % 5]
                        };
                        data[k..k + 2].copy_from_slice(&v.to_le_bytes());
                        data[512 + i] = i as u8 ^ 0xab;
                        let w = (cpu.gpr[3] - base) as usize + i * 4;
                        data[w..w + 4].copy_from_slice(&(0x9a00_fefe + i as u32).to_le_bytes());
                    }
                    assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(11));
                }
            }
        }
    }
}

#[test]
fn ranked_records_keep_overlapping_indirect_effects_in_guest_order() {
    let ops = normalization(false, 1);
    let mut data = [0u8; 1024];
    let base = data.as_mut_ptr() as u64;
    for skew in 0..8 {
        let mut cpu = setup(base, skew);
        cpu.gpr[14] = 11;
        let first = base + skew + 8;
        for offset in 0..=6 {
            data.fill(0);
            cpu.gpr[6] = first + offset;
            cpu.gpr[8] = first + offset;
            cpu.gpr[3] = first;
            assert_eq!(compare(&ops, &cpu, 15, &mut data), 11);
        }
    }
}

#[test]
fn ranked_records_refuse_changed_indices_live_aliases_and_unproved_ranges() {
    let ops = normalization(true, 1);
    let accepted = |ops: &[FastOp]| matches!(Kernel::compile(ops), Some(Kernel::Normalize(_)));
    assert!(accepted(&ops));
    for edit in 0..23 {
        let mut v = ops.clone();
        match edit {
            0 => v[0].disp += 1,
            1 => v[1].index = 8,
            2 => v[2].index = 9,
            3 => v[3].disp -= 1,
            4 => v[4].kind = K_BSF_RR,
            5 => v[5].r1 = 7,
            6 => v[6].x = A_ADD,
            7 => v[7].disp += 1,
            8 => v[8].x = S_SHR,
            9 => v[9].r1 = 2,
            10 => v[10].r1 = 9,
            11 => v[11].x = 16,
            12 => v[12].base = 2,
            13 => v[13].base = 1,
            14 => v[14].w = 16,
            15 => v[15].r0 = 7,
            16 => v[16].r0 = 11,
            17 => v[17].x = 5,
            18 => v[2].base |= B_GS,
            19 => v[3].base |= B_ADDR32,
            20 => v[10].base |= B_GS,
            21 => v[11].base = 10,
            _ => v[1].base = 2,
        }
        assert!(!accepted(&v), "edit={edit}");
    }
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 314).unwrap();
    let mut data = [0u8; 1024];
    let base = data.as_mut_ptr() as u64;
    for reg in [0, 3, 6, 8] {
        for p in [0, u64::MAX, (1 << 47) - 7] {
            let mut cpu = setup(base, 0);
            cpu.gpr[reg] = p;
            let before = cpu.clone();
            assert_eq!(unsafe { plans.run(&mut cpu, id, 314, ops.len(), 512) }, 0);
            same(&cpu, &before);
            assert_eq!(data, [0; 1024]);
        }
    }
}
