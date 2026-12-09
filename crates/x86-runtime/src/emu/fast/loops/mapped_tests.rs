use super::vector_tests::with_upper_state;
use super::*;

fn exercise(ops: &[FastOp], step: u64) {
    assert!(matches!(Kernel::compile(ops), Some(Kernel::Mapped(_))));
    with_upper_state(|mut cpu| {
        let mut data: [u8; 1536] = core::array::from_fn(|i| (i * 103 ^ i / 3 ^ (i >> 4)) as u8);
        for skew in [0, 1, 2, 3, 7, 8, 15] {
            cpu.gpr[1] = data.as_ptr() as u64 + skew;
            cpu.gpr[2] = 0;
            cpu.gpr[9] = 17 * step;
            for bits in [0u64, 1, 0x80, 0xff, 0x1234_5678_9abc_def0] {
                for (i, reg) in cpu.xmm.iter_mut().enumerate() {
                    *reg = (0x129f_78d2_0e80_8080_7f55_8cae_8383_c671_u128
                        .wrapping_mul(1 + i as u128))
                    .rotate_left((i * 7) as u32)
                        ^ u128::from(bits);
                }
                for budget in [0, 1, 2, 7, 16, 17, 23] {
                    compare(ops, &cpu, budget, &mut data);
                }
            }
        }
    });
}

fn select(reversed: bool, invert: bool, equal: bool, legacy: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for (dest, off) in [(xmm0, 0), (xmm2, 4)] {
            if legacy {
                a.pmovzxbd(xmm4, dword_ptr(rcx + rdx + off)).unwrap();
                a.movdqa(xmm5, if reversed { xmm3 } else { xmm4 }).unwrap();
                let rhs = if reversed { xmm4 } else { xmm3 };
                if equal {
                    a.pcmpeqd(xmm5, rhs)
                } else {
                    a.pcmpgtd(xmm5, rhs)
                }
                .unwrap();
                if invert {
                    a.pandn(xmm5, xmm4)
                } else {
                    a.pand(xmm5, xmm4)
                }
                .unwrap();
                a.paddd(dest, xmm5).unwrap();
            } else {
                a.vpmovsxbd(xmm4, dword_ptr(rcx + rdx + off)).unwrap();
                let (lhs, rhs) = if reversed { (xmm3, xmm4) } else { (xmm4, xmm3) };
                if equal {
                    a.vpcmpeqd(xmm5, lhs, rhs)
                } else {
                    a.vpcmpgtd(xmm5, lhs, rhs)
                }
                .unwrap();
                if invert {
                    a.vpandn(xmm5, xmm5, xmm4)
                } else {
                    a.vpand(xmm5, xmm4, xmm5)
                }
                .unwrap();
                a.vpaddd(dest, xmm5, dest).unwrap();
            }
        }
        a.add(rdx, 8).unwrap();
        a.cmp(rdx, r9).unwrap();
        a.jb(top).unwrap();
    })
}

#[test]
fn select_lanes_preserves_signed_comparisons_operand_order_and_upper_state() {
    for bits in 0..16 {
        exercise(
            &select(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0),
            8,
        );
    }
}

fn tables(shift: i32, raw: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let width = if raw { 16 } else { 8 };
        for (acc, d) in [(xmm0, 0), (xmm2, width)] {
            if raw {
                a.movdqu(xmm5, xmmword_ptr(rcx + rdx + d)).unwrap();
            } else {
                a.pmovzxdq(xmm5, qword_ptr(rcx + rdx + d)).unwrap();
            }
            a.movdqa(xmm7, xmm5).unwrap();
            a.pand(xmm7, xmm3).unwrap();
            a.movdqa(xmm8, xmm4).unwrap();
            a.pshufb(xmm8, xmm7).unwrap();
            a.psrlw(xmm5, shift).unwrap();
            a.pand(xmm5, xmm3).unwrap();
            a.movdqa(xmm7, xmm9).unwrap();
            a.pshufb(xmm7, xmm5).unwrap();
            a.paddb(xmm7, xmm8).unwrap();
            a.psadbw(xmm7, xmm1).unwrap();
            a.paddq(acc, xmm7).unwrap();
        }
        a.add(rdx, width * 2).unwrap();
        a.cmp(rdx, r9).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn lookup_sums_use_actual_tables_masks_shifts_and_bias() {
    for raw in [false, true] {
        for shift in [0, 1, 4, 7, 15, 16, 255] {
            exercise(&tables(shift, raw), if raw { 32 } else { 16 });
        }
    }
}

fn distance(split: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let mut inputs = [(xmm2, 0), (xmm3, 2), (xmm4, 512), (xmm5, 514)];
        if !split {
            inputs.swap(1, 2);
        }
        for (reg, disp) in inputs {
            a.movzx(r8d, word_ptr(rcx + rdx + disp)).unwrap();
            a.movd(reg, r8d).unwrap();
        }
        for (x, y, acc) in [(xmm2, xmm4, xmm1), (xmm3, xmm5, xmm0)] {
            a.movdqa(xmm6, x).unwrap();
            a.pminub(xmm6, y).unwrap();
            a.pmaxub(y, x).unwrap();
            a.psubb(y, xmm6).unwrap();
            a.pmovzxbq(x, y).unwrap();
            a.paddq(acc, x).unwrap();
        }
        a.add(rdx, 4).unwrap();
        a.cmp(rdx, r9).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn absolute_differences_retain_load_order_and_gpr_widths() {
    for split in [false, true] {
        exercise(&distance(split), 4);
    }
}

#[test]
fn invalid_maps_refuse_aliases_mixed_operations_and_inconsistent_terms() {
    for (ops, index, change) in [
        (distance(true), 0, 0),
        (distance(true), 1, 1),
        (distance(true), 4, 2),
        (distance(true), 10, 1),
        (distance(true), 11, 3),
        (distance(true), 12, 4),
        (tables(4, false), 5, 5),
        (tables(4, false), 6, 1),
        (tables(4, false), 10, 1),
        (select(true, false, false, true), 1, 1),
        (select(true, false, false, true), 2, 1),
        (select(true, false, false, true), 3, 3),
        (select(true, false, false, true), 5, 2),
        (select(true, false, false, true), 1, 6),
    ] {
        let mut bad = ops;
        match change {
            0 => {
                bad[0].r0 = 2;
                bad[1].r1 = 2;
            }
            1 => bad[index].r1 = 13,
            2 => bad[index].disp += 1,
            3 => bad[index].x ^= 1,
            4 => bad[index].w = 3 << 2,
            5 => bad[index].imm += 1,
            _ => bad[index].r1 = 0,
        }
        assert!(
            Kernel::compile(&bad).is_none(),
            "index {index}, change {change}"
        );
    }
}
