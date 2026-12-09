use super::*;

fn lookup() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movzx(r8d, byte_ptr(rcx + rax)).unwrap();
        a.movzx(r9d, byte_ptr(rdx + r8 * 4)).unwrap();
        a.imul_3(r9d, r9d, -5).unwrap();
        a.movzx(r10d, byte_ptr(rdx + r8 * 4 + 1)).unwrap();
        a.lea(r10d, ptr(r10 + r10 * 4 - 7)).unwrap();
        a.add(r9d, r10d).unwrap();
        // The key may die at the last lookup. Its resulting register is live.
        a.movzx(r8d, byte_ptr(rdx + r8 * 2 + 2)).unwrap();
        a.shl(r8d, 24).unwrap();
        a.sub(r9d, r8d).unwrap();
        a.shr(r9d, 3).unwrap();
        a.add(r11d, r9d).unwrap();
        a.add(rax, 1).unwrap();
        a.cmp(rax, 33).unwrap();
        a.jne(top).unwrap();
    })
}

fn fractional(bits: u32) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(r10d, eax).unwrap();
        a.shr(r10d, bits).unwrap();
        if bits == 8 {
            a.movzx(r11d, al).unwrap();
        } else {
            a.movzx(r11d, ax).unwrap();
        }
        a.movzx(esi, byte_ptr(r9 + r10)).unwrap();
        a.mov(edi, 1i32 << bits).unwrap();
        a.sub(edi, r11d).unwrap();
        a.imul_2(edi, esi).unwrap();
        a.movzx(r10d, byte_ptr(r9 + r10 + 1)).unwrap();
        a.imul_2(r10d, r11d).unwrap();
        a.add(r10d, edi).unwrap();
        a.add(r10d, 1i32 << (bits - 1)).unwrap();
        a.shr(r10d, bits).unwrap();
        a.add(edx, r10d).unwrap();
        a.add(eax, ecx).unwrap();
        a.add(r8d, -1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn weighted_stream_handles_overlap_signed_weights_and_modular_rounding() {
    let ops = lookup();
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Weighted(_))));
    for offset in [0, 3, 319, 1121] {
        let mut data: [u8; 2304] = core::array::from_fn(|i| (i * 53 + i / 3) as u8);
        let mut cpu = input();
        cpu.gpr[0] = 0;
        cpu.gpr[1] = data.as_mut_ptr() as u64 + 1;
        cpu.gpr[2] = cpu.gpr[1] + offset;
        for limit in [0, 1, 2, 8, 33, 39] {
            assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(33));
        }
    }
}

#[test]
fn weighted_fixed_point_preserves_live_taps_and_phase_widths() {
    for bits in [8, 16] {
        let ops = fractional(bits);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Weighted(_))));
        for step in [-731i32, -1, 0, 1, 313, 905] {
            let mut data: [u8; 4096] = core::array::from_fn(|i| (i * 241 + i / 11) as u8);
            let mut cpu = input();
            cpu.gpr[0] = 0x1234_5678_0000_0001 + (128 << bits);
            cpu.gpr[1] = step as u64;
            cpu.gpr[8] = 0xffff_0000_0000_0021;
            cpu.gpr[9] = data.as_mut_ptr() as u64 + 1;
            for limit in [0, 1, 2, 8, 32, 33, 39] {
                assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(33));
            }
        }
    }
}

#[test]
fn complementary_weights_require_both_coefficients_and_unit_stride() {
    for change in 0..7 {
        let mut ops = fractional(8);
        match change {
            0 => ops[4].imm = 511, // arbitrary left intercept
            1 => ops[5].x = A_ADD,
            2 => ops[7].x |= 1 << 6, // stride two only on the second tap
            3 => ops[3].x |= 2 << 6, // stride four only on the first
            4 => ops[7].disp = 0,    // same address, still two reads
            5 => ops[10].imm = u64::from(u32::MAX),
            _ => ops[11].imm = 5,
        }
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Weighted(_))));
        let mut bytes: [u8; 4096] = core::array::from_fn(|i| (i * 159 + 71) as u8);
        let mut cpu = input();
        cpu.gpr[0] = (59 << 8) + 231;
        cpu.gpr[1] = 149;
        cpu.gpr[8] = 65;
        cpu.gpr[9] = bytes.as_ptr() as u64 + 3;
        for n in [1, 2, 3, 19, 64, 65, 99] {
            assert_eq!(compare(&ops, &cpu, n, &mut bytes), n.min(65));
        }
    }
}

#[test]
fn weighted_rejects_unproven_keys_aliases_products_and_taps_before_execution() {
    for i in 0..8 {
        let mut ops = lookup();
        match i {
            0 => ops[1].r0 = 8,    // overwrites the index before a later read
            1 => ops[1].base = 10, // mutable on the next trip
            2 => ops[3].index = 9,
            3 => ops[4].w = 64,
            4 => ops[5].kind = K_IMUL_RR,
            5 => ops[9].r0 = 11,
            6 => ops[1].x = 16,
            _ => ops[0].base = 11,
        }
        assert!(
            weighted::Weighted::compile(&ops[..ops.len() - 1], 6).is_none(),
            "case {i}"
        );
    }
    for i in 0..5 {
        let mut ops = fractional(8);
        match i {
            0 => ops[2].x = 16,
            1 => ops[5].r0 = 1,
            2 => ops[6].r1 = 11, // produces a squared fraction
            3 => ops[1].imm = 32,
            _ => ops[3].base = 0,
        }
        assert!(
            weighted::Weighted::compile(&ops[..ops.len() - 1], 6).is_none(),
            "case {i}"
        );
    }
    let ops = lookup();
    let mut cpu = input();
    cpu.gpr[0] = 0;
    cpu.gpr[1] = 1;
    cpu.gpr[2] = u64::MAX - 12;
    let original = cpu.clone();
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 314).unwrap();
    assert_eq!(unsafe { plans.run(&mut cpu, id, 314, ops.len(), 500) }, 0);
    same(&cpu, &original);
}
