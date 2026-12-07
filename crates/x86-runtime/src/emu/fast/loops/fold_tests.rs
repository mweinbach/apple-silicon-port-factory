use super::*;

#[test]
fn unscaled_checksum_wraps_and_consumes_each_byte_once() {
    for xor in [false, true] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.movzx(r10d, byte_ptr(rdx + rcx)).unwrap();
            if xor {
                a.xor(rax, r10)
            } else {
                a.add(rax, r10)
            }
            .unwrap();
            a.inc(rcx).unwrap();
            a.cmp(rcx, 1025).unwrap();
            a.jne(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
        let mut bytes: [u8; 1025] = core::array::from_fn(|i| (i * 71 + 29) as u8);
        let mut cpu = input();
        cpu.gpr[1] = 0;
        cpu.gpr[2] = bytes.as_ptr() as u64;
        for limit in [1, 2, 7, 127, 1024, 1026] {
            compare(&ops, &cpu, limit, &mut bytes);
        }
    }
}

fn alternating() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for (to, from, offset) in [(r11, r9, 0), (r9, r11, 1), (r12, r9, 2), (r9, r12, 3)] {
            a.movzx(to, byte_ptr(rcx + rdx + offset)).unwrap();
            a.xor(to, from).unwrap();
            a.imul_2(to, r10).unwrap();
        }
        a.add(rdx, 4).unwrap();
        a.cmp(rdx, 92).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn recover_alternating_accumulators_across_unrolled_lanes() {
    let reverse = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for off in 0..3 {
            a.mov(r11d, eax).unwrap();
            a.shl(r11d, 11).unwrap();
            a.sub(r11d, eax).unwrap();
            a.movzx(eax, word_ptr(rcx + rdx * 2 + off * 2)).unwrap();
            a.add(eax, r11d).unwrap();
        }
        a.add(rdx, 3).unwrap();
        a.sub(r8d, 3).unwrap();
        a.jne(top).unwrap();
    });
    let scheduled = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.imul_3(r9, rax, -0x7fed).unwrap();
        a.mov(eax, dword_ptr(rcx + rdx * 4)).unwrap();
        a.mov(r11d, dword_ptr(rcx + rdx * 4 + 4)).unwrap();
        a.add(rax, r9).unwrap();
        a.imul_3(rax, rax, -0x7fed).unwrap();
        a.add(rax, r11).unwrap();
        a.add(rdx, 2).unwrap();
        a.cmp(rdx, r8).unwrap();
        a.jb(top).unwrap();
    });
    for ops in [alternating(), reverse, scheduled] {
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
        for skew in 0..8 {
            let mut data: [u8; 512] = core::array::from_fn(|i| (i * 103 + i / 7) as u8);
            let mut cpu = input();
            cpu.jx.lb_on = skew & 1;
            cpu.gpr[1] = data.as_ptr() as u64 + u64::from(skew);
            cpu.gpr[2] = 0;
            cpu.gpr[8] = 51;
            for factor in [0, 1, 3, 0x8765_4321_1234_5678, u64::MAX] {
                cpu.gpr[10] = factor;
                for limit in [0, 1, 2, 7, 14, 26, 31] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

#[test]
fn reject_data_dependency_changes_and_out_of_order_reads() {
    let ops = alternating();
    let invalid = |i: usize, change: fn(&mut FastOp)| {
        let mut candidate = ops.clone();
        change(&mut candidate[i]);
        assert!(Kernel::compile(&candidate).is_none(), "operation {i}");
    };
    invalid(3, |op| op.disp = 2);
    invalid(6, |op| op.base = 11);
    invalid(0, |op| op.base = 9);
    invalid(2, |op| op.r1 = 2);
    invalid(2, |op| op.r1 = 11);
    invalid(5, |op| op.r1 = 6);
    invalid(8, |op| op.w = 32);
    invalid(9, |op| op.r0 = 4);
    invalid(10, |op| op.r1 = 10);
    invalid(12, |op| op.imm = 2);
    let mut candidate = ops.clone();
    for i in [0, 3, 6, 9] {
        candidate[i].base = 9;
    }
    assert!(Kernel::compile(&candidate).is_none());
    let mut reordered = ops.clone();
    reordered[0].disp = 1;
    reordered[3].disp = 0;
    assert!(Kernel::compile(&reordered).is_none());
}

fn conditional_input(kind: usize, inverted: bool, inclusive: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for offset in 0..2 {
            a.movzx(r8d, byte_ptr(rcx + rdx + offset)).unwrap();
            a.lea(r9d, ptr(r8 - 231)).unwrap();
            a.mov(r10d, r8d).unwrap();
            match kind {
                0 => a.or(r10d, 0x6f8e9),
                1 => a.and(r10d, 0x1a),
                _ => a.xor(r10d, -87),
            }
            .unwrap();
            a.cmp(r9b, if inclusive { 255 } else { 65 }).unwrap();
            match (inverted, inclusive) {
                (false, false) => a.cmovae(r10d, r8d),
                (false, true) => a.cmova(r10d, r8d),
                (true, false) => a.cmovb(r8d, r10d),
                (true, true) => a.cmovbe(r8d, r10d),
            }
            .unwrap();
            a.imul_3(rax, rax, 271).unwrap();
            a.xor(rax, if inverted { r8 } else { r10 }).unwrap();
        }
        a.add(rdx, 2).unwrap();
        a.cmp(rdx, 256).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn mapped_fold_proves_both_arms_and_byte_wrap_before_combining() {
    for kind in 0..3 {
        for inverted in [false, true] {
            for inclusive in [false, true] {
                let ops = conditional_input(kind, inverted, inclusive);
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
                let mut data: [u8; 256] = core::array::from_fn(|i| (i * 117 + 53) as u8);
                let mut cpu = input();
                cpu.gpr[1] = data.as_ptr() as u64;
                cpu.gpr[2] = 0;
                for cutoff in [1, 2, 3, 127, 128, 151] {
                    compare(&ops, &cpu, cutoff, &mut data);
                }
            }
        }
    }
}

#[test]
fn mapped_fold_rejects_different_inputs_clobbered_flags_and_nonuniform_predicates() {
    let ops = conditional_input(0, false, false);
    for change in 0..9 {
        let mut bad = ops.clone();
        match change {
            0 => bad[1].base = 12,
            1 => bad[1].index = 9,
            2 => bad[2].r1 = 9,
            3 => bad[3].r0 = 12,
            4 => bad[4].r0 = 10,
            5 => bad[4].w = 32,
            6 => bad[5].r1 = 1,
            7 => bad[5].x = 13,
            _ => bad[12].imm += 1,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}

#[test]
fn rotated_hash_preserves_width_multiplication_order_and_uniformity() {
    for wide in [false, true] {
        for right in [false, true] {
            for shift in [1, 13, 31, 63] {
                for product in [false, true] {
                    let ops = assemble(|a| {
                        let mut top = a.create_label();
                        a.set_label(&mut top).unwrap();
                        for off in 0..2 {
                            if wide {
                                a.xor(rax, qword_ptr(rcx + rdx * 8 + 8 * off)).unwrap();
                                if right {
                                    a.ror(rax, shift)
                                } else {
                                    a.rol(rax, shift)
                                }
                                .unwrap();
                                if product {
                                    a.imul_3(rax, rax, -1393).unwrap();
                                }
                            } else {
                                a.add(eax, dword_ptr(rcx + rdx * 4 + 4 * off)).unwrap();
                                if right {
                                    a.ror(eax, shift)
                                } else {
                                    a.rol(eax, shift)
                                }
                                .unwrap();
                                if product {
                                    a.imul_3(eax, eax, -179).unwrap();
                                }
                            }
                        }
                        a.add(rdx, 2).unwrap();
                        a.cmp(rdx, 48).unwrap();
                        a.jne(top).unwrap();
                    });
                    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
                    let mut data: [u8; 400] = core::array::from_fn(|i| (61 * i + i / 9) as u8);
                    let mut cpu = input();
                    cpu.gpr[2] = 0;
                    for skew in [0, 1, 3] {
                        cpu.gpr[1] = data.as_ptr() as u64 + skew;
                        for n in [1, 2, 7, 24, 31] {
                            compare(&ops, &cpu, n, &mut data);
                        }
                    }
                    for change in [0, 1, 2] {
                        let mut bad = ops.clone();
                        match change {
                            0 => bad[1].x ^= 1,
                            1 => bad[1].imm = 2,
                            _ => bad[1].w = if wide { 32 } else { 64 },
                        }
                        assert!(Kernel::compile(&bad).is_none());
                    }
                }
            }
        }
    }
}

#[test]
fn reassociate_strided_fields_without_dropping_or_reusing_inputs() {
    for stride in [1, 3, 4, 12, 21] {
        for xor in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                a.mov(r8d, dword_ptr(rcx + rdx - 3 * stride)).unwrap();
                a.mov(r9d, dword_ptr(rcx + rdx - 2 * stride)).unwrap();
                if xor { a.xor(r8, rax) } else { a.add(r8, rax) }.unwrap();
                a.mov(r10d, dword_ptr(rcx + rdx - stride)).unwrap();
                if xor { a.xor(r10, r9) } else { a.add(r10, r9) }.unwrap();
                if xor { a.xor(r10, r8) } else { a.add(r10, r8) }.unwrap();
                a.mov(eax, dword_ptr(rcx + rdx)).unwrap();
                if xor {
                    a.xor(rax, r10)
                } else {
                    a.add(rax, r10)
                }
                .unwrap();
                a.add(rdx, 4 * stride).unwrap();
                a.cmp(rdx, 83 * stride).unwrap();
                a.jne(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
            let mut bytes: [u8; 1800] = core::array::from_fn(|i| (i * 137 + i / 3) as u8);
            for skew in 0..4 {
                let mut cpu = input();
                cpu.gpr[1] = bytes.as_ptr() as u64 + skew;
                cpu.gpr[2] = 3 * stride as u64;
                for n in [0, 1, 2, 11, 19, 20, 27] {
                    compare(&ops, &cpu, n, &mut bytes);
                }
            }
            for change in 0..6 {
                let mut bad = ops.clone();
                match change {
                    0 => bad[4].r1 = 10,
                    1 => bad[5].r1 = 9,
                    2 => bad[2].x = if xor { A_ADD } else { A_XOR },
                    3 => bad[3].disp += 1,
                    4 => bad[8].imm += 1,
                    _ => bad[3].disp = bad[1].disp,
                }
                assert!(Kernel::compile(&bad).is_none(), "change {change}");
            }
        }
    }
}

fn rounded(shift: i32, bias: i32) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movzx(r8d, byte_ptr(rcx + rdx)).unwrap();
        match shift {
            1 => a.lea(r8d, ptr(r8 + rax * 2)),
            2 => a.lea(r8d, ptr(r8 + rax * 4)),
            _ => a.lea(r8d, ptr(r8 + rax * 8)),
        }
        .unwrap();
        a.sub(r8d, eax).unwrap();
        a.add(r8d, bias).unwrap();
        a.mov(eax, r8d).unwrap();
        a.shr(eax, shift).unwrap();
        a.and(r8d, -1 << shift).unwrap();
        a.sub(r8d, eax).unwrap();
        a.movzx(eax, byte_ptr(rcx + rdx + 1)).unwrap();
        a.add(eax, r8d).unwrap();
        a.add(eax, bias).unwrap();
        a.shr(eax, shift).unwrap();
        a.add(rdx, 2).unwrap();
        a.cmp(rdx, 256).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn rounded_recurrence_preserves_intermediate_wrap_and_exact_shift() {
    let mut bytes: [u8; 256] = core::array::from_fn(|i| (i * 193 + i / 9) as u8);
    let mut cpu = input();
    cpu.gpr[1] = bytes.as_ptr() as u64;
    cpu.gpr[2] = 0;
    for shift in 1..=3 {
        for bias in [0, 1, 4, -1, -263, i32::MIN] {
            let ops = rounded(shift, bias);
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
            for start in [0, 1, 253, 0x8000_0021, 0x2492_4925, u64::MAX] {
                cpu.gpr[0] = start;
                for n in [0, 1, 2, 3, 7, 121, 197] {
                    compare(&ops, &cpu, n, &mut bytes);
                }
            }
        }
    }
    for shift in [1, 5, 16, 23, 31] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.imul_3(eax, eax, -0x3fff_fa19).unwrap();
            a.movzx(r8d, byte_ptr(rcx + rdx)).unwrap();
            a.add(eax, r8d).unwrap();
            a.shr(eax, shift).unwrap();
            a.inc(rdx).unwrap();
            a.cmp(rdx, 256).unwrap();
            a.jb(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
        for n in [2, 17, 123, 267] {
            compare(&ops, &cpu, n, &mut bytes);
        }
    }
}

#[test]
fn rounded_recurrence_requires_matching_mask_sources_and_scales() {
    let ops = rounded(3, 4);
    for change in 0..10 {
        let mut bad = ops.clone();
        match change {
            0 => bad[1].x = 2 << 6,
            1 => bad[1].base = 1,
            2 => bad[2].r1 = 2,
            3 => bad[3].imm += 1,
            4 => bad[4].r1 = 0,
            5 => bad[5].imm = 2,
            6 => bad[6].imm ^= 1,
            7 => bad[6].r0 = 0,
            8 => bad[7].x = A_ADD,
            _ => bad[11].x = S_SAR,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}
