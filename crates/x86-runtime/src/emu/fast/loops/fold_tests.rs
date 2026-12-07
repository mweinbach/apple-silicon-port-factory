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
