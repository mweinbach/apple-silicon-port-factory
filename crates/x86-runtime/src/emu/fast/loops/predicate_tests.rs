use super::*;

fn predicate_body(reverse: bool, early: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movzx(r12d, byte_ptr(rcx + rdx + 5)).unwrap();
        a.xor(r11d, -33).unwrap();
        a.xor(esi, esi).unwrap();
        if reverse {
            a.cmp(eax, r12d)
        } else {
            a.cmp(r12d, eax)
        }
        .unwrap();
        a.setb(sil).unwrap();
        a.cmovae(r11d, edi).unwrap();
        a.add(r8d, r11d).unwrap();
        if early {
            a.inc(rdx).unwrap();
        }
        a.mov(r11d, esi).unwrap();
        if !early {
            a.add(rdx, 1).unwrap();
        }
        a.cmp(rdx, r9).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn predicates_keep_incoming_non_boolean_state_and_arbitrary_alternative() {
    let mut data: [u8; 288] = core::array::from_fn(|i| (193 * i + 177) as u8);
    for reverse in [false, true] {
        for early in [false, true] {
            let mut ops = predicate_body(reverse, early);
            for cc in [3, 4, 5, 6, 7, 8, 13, 14, 15, 16] {
                for same_condition in [false, true] {
                    ops[4].x = cc;
                    ops[5].x = if same_condition {
                        cc
                    } else {
                        ((cc - 1) ^ 1) + 1
                    };
                    for (k, threshold) in [
                        0,
                        1,
                        72,
                        127,
                        255,
                        256,
                        0x7fff_ffff,
                        0x8000_0000,
                        0xffff_ffff,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        ops[1].x = [A_XOR, A_SUB, A_ADD, A_AND, A_OR][k % 5];
                        let mut cpu = input();
                        cpu.gpr[0] = threshold;
                        cpu.gpr[1] = data.as_ptr() as u64;
                        cpu.gpr[2] = 0;
                        cpu.gpr[9] = 256;
                        cpu.gpr[11] = 0xdead_beef_2345_6789;
                        cpu.gpr[7] = 19327;
                        cpu.jx.lb_on = k as u8 & 1;
                        for limit in [1, 2, 13, 261] {
                            compare(&ops, &cpu, limit, &mut data);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn predicates_reject_hidden_dependencies_and_mismatched_condition_codes() {
    let ops = predicate_body(true, true);
    for (i, field) in [
        (0, 0),
        (1, 0),
        (2, 0),
        (3, 0),
        (4, 0),
        (5, 0),
        (5, 1),
        (6, 0),
        (7, 0),
        (8, 0),
        (9, 0),
    ] {
        let mut bad = ops.clone();
        match i {
            0 => bad[i].base = 6,
            1 => bad[i].x = A_ADC,
            2 => bad[i].r1 = 8,
            3 => bad[i].r0 = 11,
            4 => bad[i].r0 = 11,
            5 if field == 1 => bad[i].r1 = 12,
            5 => bad[i].x = 7,
            6 => bad[i].r1 = 6,
            7 => bad[i].r0 = 9,
            8 => bad[i].w = 8,
            _ => bad[i].r1 = 8,
        }
        assert!(Kernel::compile(&bad).is_none(), "case {i}.{field}");
    }
}

fn runs(reverse: bool, swap: bool, unroll: i32) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for d in 0..unroll {
            a.movzx(r11d, byte_ptr(rcx + rdx + d)).unwrap();
            a.add(r10d, -19).unwrap();
            if reverse {
                a.cmp(eax, r11d)
            } else {
                a.cmp(r11d, eax)
            }
            .unwrap();
            a.cmovbe(r10d, esi).unwrap();
            if swap {
                a.cmp(r8d, r10d)
            } else {
                a.cmp(r10d, r8d)
            }
            .unwrap();
            a.cmova(r8d, r10d).unwrap();
        }
        a.add(rdx, unroll).unwrap();
        a.cmp(rdx, r9).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn conditional_runs_preserve_signed_unsigned_order_and_nonzero_reset() {
    let mut bytes: [u8; 288] = core::array::from_fn(|i| (i * 117 + i / 3) as u8);
    let mut cpu = input();
    cpu.gpr[1] = bytes.as_ptr() as u64;
    cpu.gpr[2] = 0;
    for unroll in 1..=4 {
        cpu.gpr[9] = unroll as u64 * 63;
        for reverse in [false, true] {
            for swap in [false, true] {
                let mut ops = runs(reverse, swap, unroll);
                for test in [3, 4, 5, 6, 7, 8, 13, 14, 15, 16] {
                    for record in [3, 4, 7, 8, 13, 14, 15, 16] {
                        for stage in ops.chunks_exact_mut(6) {
                            stage[3].x = test;
                            stage[5].x = record;
                        }
                        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Runs(_))));
                        cpu.gpr[0] =
                            [0, 1, 102, 204, 256, 0x8000_0000, 0xffff_ffff][record as usize % 7];
                        cpu.gpr[6] = if record & 1 != 0 { 9 } else { 0x8000_0031 };
                        cpu.gpr[10] = 0x1_0000_0005;
                        for n in [1, 2, 7, 70] {
                            compare(&ops, &cpu, n, &mut bytes);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn conditional_runs_reject_nonuniform_stages_and_mutable_inputs() {
    let ops = runs(true, false, 2);
    for change in 0..10 {
        let mut bad = ops.clone();
        match change {
            0 => bad[1].imm = 5,
            1 => bad[3].x = 5,
            2 => bad[5].r1 = 11,
            3 => bad[6].disp += 1,
            4 => bad[9].r1 = 8,
            5 => bad[10].r0 = 0,
            6 => bad[12].imm += 2,
            7 => {
                for i in [0, 6] {
                    bad[i].base = 10;
                }
            }
            8 => {
                for i in [2, 8] {
                    bad[i].r0 = 8;
                }
            }
            _ => {
                for i in [3, 9] {
                    bad[i].r1 = 2;
                }
            }
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}

fn fields(sense: u8, scale: u8) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(r11d, edx).unwrap();
        a.movzx(edx, byte_ptr(r9 + r10 * 2 + 1)).unwrap();
        a.mov(esi, edx).unwrap();
        a.and(esi, 0x5b).unwrap();
        a.shl(esi, cl).unwrap();
        a.or(r8d, esi).unwrap();
        a.test(dl, dl).unwrap();
        if sense & 1 == 0 {
            a.setns(dl)
        } else {
            a.sets(dl)
        }
        .unwrap();
        a.cmp(ecx, 27).unwrap();
        if sense & 2 == 0 {
            a.sete(bl)
        } else {
            a.setne(bl)
        }
        .unwrap();
        a.or(bl, dl).unwrap();
        if scale == 0 {
            a.imul_3(edx, r11d, -12345).unwrap();
        } else {
            a.mov(edx, r11d).unwrap();
            a.shl(edx, 17).unwrap();
            if scale == 1 {
                a.sub(edx, r11d)
            } else {
                a.add(edx, r11d)
            }
            .unwrap();
        }
        a.add(edx, r8d).unwrap();
        a.add(ecx, 9).unwrap();
        a.test(bl, bl).unwrap();
        a.cmovne(r8d, eax).unwrap();
        a.cmovne(ecx, edi).unwrap();
        a.cmove(edx, r11d).unwrap();
        a.add(r10, 1).unwrap();
        a.cmp(r10, 61).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn bit_fields_match_partial_registers_count_masking_and_conditional_resets() {
    for sense in 0..4 {
        for scale in 0..3 {
            let ops = fields(sense, scale);
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::BitFields(_))));
            for count in [0, 1, 9, 27, 31, 32, 255, u64::MAX] {
                let mut data: [u8; 128] = core::array::from_fn(|i| (i * 83 + i / 23) as u8);
                let mut cpu = input();
                cpu.gpr[1] = count;
                cpu.gpr[7] = count.wrapping_add(3);
                cpu.gpr[0] = 0xf032_0001;
                cpu.gpr[8] = 0xfe00_0002;
                cpu.gpr[9] = data.as_mut_ptr() as u64;
                cpu.gpr[10] = 0;
                for limit in [0, 1, 2, 7, 31, 60, 64] {
                    assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(61));
                }
            }
        }
    }
}

#[test]
fn bit_fields_refuse_partial_aliases_live_inputs_and_unproven_flags() {
    for i in 0..14 {
        let mut ops = fields(0, 1);
        match i {
            0 => ops[0].r0 = 1,   // shift register
            1 => ops[1].base = 3, // byte flag mutates an address term
            2 => ops[2].r0 = 2,
            3 => ops[4].w = 64,
            4 => ops[6].r1 = 1,
            5 => ops[7].x = 5,
            6 => ops[8].w = 8,
            7 => ops[9].r0 = 6,
            8 => ops[10].x = A_XOR,
            9 => ops[12].imm = 32,
            10 => ops[13].r1 = 1,
            11 => ops[17].r1 = 10,
            12 => ops[18].r1 = 8,
            _ => ops[19].x = 6,
        }
        assert!(
            bitfields::BitFields::compile(&ops[..ops.len() - 1], 6).is_none(),
            "case {i}"
        );
    }
}
