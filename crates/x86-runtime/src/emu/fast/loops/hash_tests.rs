use super::*;

fn hash64(signed: bool, fold: bool, before: bool, cmp: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if signed {
            a.movsx(r8, byte_ptr(rdi + rcx + 3)).unwrap();
        } else {
            a.movzx(r8d, byte_ptr(rdi + rcx + 3)).unwrap();
        }
        if before {
            a.inc(rcx).unwrap();
        }
        if fold {
            if signed {
                a.or(r8, 0x1a).unwrap();
            } else {
                a.or(r8d, 0x1a).unwrap();
            }
        }
        a.xor(rax, r8).unwrap();
        a.imul_2(rax, rdx).unwrap();
        if !before {
            a.inc(rcx).unwrap();
        }
        a.cmp(rcx, r9).unwrap();
        if cmp {
            a.jne(top).unwrap();
        } else {
            a.jb(top).unwrap();
        }
    })
}

fn hash32() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movsx(edx, byte_ptr(rcx)).unwrap();
        a.or(edx, 0x20).unwrap();
        a.xor(edx, eax).unwrap();
        a.imul_3(eax, edx, -0x33569).unwrap();
        a.lea(rcx, qword_ptr(rcx + 2)).unwrap();
        a.sub(r10d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

fn table(low_first: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if low_first {
            a.movzx(r9d, al).unwrap();
        }
        a.movzx(edx, byte_ptr(rcx)).unwrap();
        if !low_first {
            a.lea(rcx, qword_ptr(rcx + 1)).unwrap();
            a.movzx(r9d, al).unwrap();
        }
        a.xor(r9, rdx).unwrap();
        a.shr(eax, 11).unwrap();
        a.xor(eax, dword_ptr(r8 + r9 * 4 + 3)).unwrap();
        if low_first {
            a.lea(rcx, qword_ptr(rcx + 1)).unwrap();
        }
        a.sub(r10, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn multiply_hash_supports_both_orders_and_exact_live_temporaries() {
    let mut data: [u8; 384] = core::array::from_fn(|i| (137 * i + 91) as u8);
    for variant in 0..16 {
        let ops = hash64(
            variant & 1 == 0,
            variant & 2 == 0,
            variant & 4 == 0,
            variant & 8 == 0,
        );
        for end in [0, 1, 19, 63, 255] {
            for factor in [0, 1, 0x8000_0000, u64::MAX, 0x100_0000_01b3] {
                let mut cpu = input();
                cpu.gpr[1] = 0;
                cpu.gpr[2] = factor;
                cpu.gpr[7] = data.as_ptr() as u64;
                cpu.gpr[9] = end;
                cpu.jx.lb_on = u8::from(factor & 1 != 0);
                for limit in [1, 4, 111] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
    let ops = hash32();
    for count in [0, 1, 53, 128, 1u64 << 32, u64::MAX] {
        let mut cpu = input();
        cpu.gpr[1] = data.as_ptr() as u64 + 1;
        cpu.gpr[10] = count;
        for limit in [1, 2, 32, 130] {
            compare(&ops, &cpu, limit, &mut data);
        }
    }
}

#[test]
fn table_hash_uses_guest_table_and_respects_alignment_and_aliasing() {
    for low_first in [false, true] {
        let ops = table(low_first);
        for skew in 0..8 {
            for count in [0, 1, 3, 37, 255, u64::MAX] {
                let mut data: [u8; 1392] = core::array::from_fn(|i| (139 * i + i / 13 + 5) as u8);
                let mut cpu = input();
                cpu.gpr[1] = data.as_ptr() as u64 + 1;
                cpu.gpr[8] = data.as_ptr() as u64 + 289 + skew;
                cpu.gpr[10] = count;
                for limit in [1, 3, 255] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

#[test]
fn hash_shapes_reject_writable_multipliers_and_hidden_dependencies() {
    for change in 0..11 {
        let mut bad = hash64(true, false, false, true);
        match change {
            0 => bad[0].base = 0, // load depends on evolving hash
            1 => bad[0].index = 8,
            2 => bad[1].r1 = 4,
            3 => bad[2].r1 = 8,
            4 => bad[2].r1 = 1,
            5 => bad[2].r1 = 0,
            6 => bad[4].r1 = 8,
            7 => bad[4].r1 = 0,
            8 => bad[4].r1 = 1,
            9 => bad[4].w = 16,
            _ => bad[5].x = 5,
        }
        assert!(Kernel::compile(&bad).is_none(), "change={change}");
    }
    for change in 0..10 {
        let mut bad = table(false);
        match change {
            0 => bad[0].base |= B_GS,
            1 => bad[0].base |= B_ADDR32,
            2 => bad[5].base = 1,
            3 => bad[5].base = 0,
            4 => bad[5].index = 3,
            5 => bad[4].w = 64,
            6 => bad[6].r0 = 9,
            7 => bad[4].imm = 32,
            8 => bad[3].r0 = 4,
            _ => bad[1].disp = -1,
        }
        assert!(Kernel::compile(&bad).is_none(), "change={change}");
    }
}

#[test]
fn low_word_termination_keeps_the_full_hash_cursor_and_original_cmp_direction() {
    for reverse in [false, true] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.movsx(r8, byte_ptr(rdi + rcx + 3)).unwrap();
            a.xor(rax, r8).unwrap();
            a.imul_2(rax, rdx).unwrap();
            a.inc(rcx).unwrap();
            if reverse {
                a.cmp(r9d, ecx)
            } else {
                a.cmp(ecx, r9d)
            }
            .unwrap();
            a.jne(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Multiply(_))));
        let mut data: [u8; 128] = core::array::from_fn(|i| (7 * i + i / 11) as u8);
        let mut cpu = input();
        cpu.gpr[1] = 0x8765_4321_ffff_fff0;
        cpu.gpr[7] = (data.as_ptr() as u64).wrapping_sub(cpu.gpr[1]);
        cpu.gpr[9] = 0x1234_5678_0000_0005;
        for limit in [0, 1, 7, 15, 16, 17, 20, 21, 60] {
            assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(21));
        }
    }
}
