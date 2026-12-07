use super::*;

fn shape() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movdqu(xmm7, xmmword_ptr(rcx + rdx)).unwrap();
        a.movdqu(xmm6, xmmword_ptr(r8 + rdx)).unwrap();
        a.pmullw(xmm7, xmm6).unwrap();
        a.pxor(xmm7, xmm3).unwrap();
        a.paddd(xmm0, xmm7).unwrap();
        a.add(rdx, 16).unwrap();
        a.cmp(rdx, 528).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn integer_column_programs_match_all_supported_binary_and_shift_operations() {
    vector_tests::with_upper_state(|mut cpu| {
        let mut data: [u8; 1792] = core::array::from_fn(|i| (i * 131 + i / 3) as u8);
        cpu.gpr[1] = data.as_ptr() as u64 + 9;
        cpu.gpr[8] = cpu.gpr[1] + 525;
        cpu.gpr[2] = 0;
        let mut admitted = 0;
        for kind in [K_VSHUF_RR, K_VINT_RR, K_PMOVX] {
            for sub in 0..64 {
                let mut ops = shape();
                ops[2].kind = kind;
                ops[2].x = if kind == K_PMOVX { 0 } else { sub };
                ops[2].w = if kind == K_PMOVX { sub << 2 } else { VM_V128 };
                if !matches!(Kernel::compile(&ops), Some(Kernel::Batch(_))) {
                    continue;
                }
                admitted += 1;
                for imm in [0, 1, 7, 15, 16, 31, 33, 0xe4, 255] {
                    ops[2].imm = if kind == K_PMOVX { 128 } else { 0x700 | imm };
                    for limit in [0, 1, 15, 16, 17, 31, 32, 35] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
        }
        assert!(admitted >= 43, "too few distinct map forms {admitted}");
    });
}

#[test]
fn mixed_domains_reversed_operands_and_partial_batches_keep_exact_upper_state() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movq(xmm2, qword_ptr(rcx + rdx * 4)).unwrap();
        a.vpmovzxbd(xmm3, dword_ptr(r8 + rdx)).unwrap();
        a.pxor(xmm4, xmm4).unwrap();
        a.pblendw(xmm4, xmm2, 0x55).unwrap();
        a.psrld(xmm2, 16).unwrap();
        a.vpsubd(xmm4, xmm4, xmm2).unwrap();
        a.pmulld(xmm4, xmm4).unwrap();
        a.pmovzxdq(xmm2, xmm4).unwrap();
        a.vpaddq(xmm0, xmm2, xmm0).unwrap();
        a.packusdw(xmm3, xmm3).unwrap();
        a.punpcklwd(xmm3, xmm4).unwrap();
        a.pmaddwd(xmm3, xmm13).unwrap();
        a.paddd(xmm3, xmm8).unwrap();
        a.vpsrld(xmm3, xmm3, 7).unwrap();
        a.pxor(xmm1, xmm3).unwrap();
        a.add(rdx, 4).unwrap();
        a.cmp(rdx, 152).unwrap();
        a.jb(top).unwrap();
    });
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Batch(_))));
    vector_tests::with_upper_state(|mut cpu| {
        let mut data: [u8; 1024] = core::array::from_fn(|i| (i * 73 + i / 19) as u8);
        for skew in 0..16 {
            cpu.gpr[1] = data.as_ptr() as u64 + skew;
            cpu.gpr[8] = cpu.gpr[1] + 11;
            cpu.gpr[2] = 0;
            for limit in [0, 1, 3, 7, 15, 16, 17, 31, 32, 33, 40] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    });
}

#[test]
fn batches_reject_hidden_dependencies_stores_and_unchecked_accesses() {
    let base = shape();
    let declines = |ops: &[FastOp]| {
        let (branch, body) = ops.split_last().unwrap();
        assert!(batch::Batch::compile(body, branch.x).is_none());
    };
    for change in 0..10 {
        let mut bad = base.clone();
        match change {
            0 => bad[1].kind = K_VST,
            1 => bad[0].w |= VM_V256,
            2 => bad[2].r1 = 0,
            3 => bad[4].x = VI_PMULLW,
            4 => bad[3].r1 = 0,
            5 => bad[2].kind = K_VFP_RR,
            6 => bad[1].base |= B_GS,
            7 => bad[1].base |= B_ADDR32,
            8 => bad[4].r1 = 0,
            _ => bad.insert(5, bad[4]),
        }
        declines(&bad);
    }
    let mut data = [0u8; 1024];
    let mut cpu = input();
    cpu.gpr[1] = data.as_mut_ptr() as u64;
    cpu.gpr[2] = 0;
    cpu.gpr[8] = 0x7fff_ffff_ff00;
    let mut plans = Plans::default();
    let id = plans.prepare(&base, 14).unwrap();
    let mut actual = cpu.clone();
    assert_eq!(
        unsafe { plans.run(&mut actual, id, 14, base.len(), 1024) },
        0
    );
    same(&actual, &cpu);
}

#[test]
fn grouped_acquires_keep_unequal_offsets_and_partial_rows_in_order() {
    for wide in [false, true] {
        for four in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                for (r, d) in [(xmm1, 32), (xmm2, 0), (xmm3, 24), (xmm4, 0)] {
                    if wide {
                        a.movq(r, qword_ptr(rcx + rdx + d)).unwrap();
                    } else {
                        a.pmovzxbd(r, dword_ptr(rcx + rdx + d)).unwrap();
                    }
                    if !four && r == xmm2 {
                        break;
                    }
                }
                a.psubd(xmm2, xmm1).unwrap();
                if four {
                    a.pmaddwd(xmm3, xmm4).unwrap();
                    a.paddd(xmm2, xmm3).unwrap();
                }
                a.pmulld(xmm2, xmm2).unwrap();
                a.paddd(xmm0, xmm2).unwrap();
                a.add(rdx, 8).unwrap();
                a.cmp(rdx, 312).unwrap();
                a.jne(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Batch(_))));
            let mut data: [u8; 512] = core::array::from_fn(|i| (i * 29 + i / 3) as u8);
            let mut cpu = input();
            for skew in 0..8 {
                cpu.gpr[1] = ((data.as_ptr() as u64 + 7) & !7) + skew;
                cpu.gpr[2] = 0;
                for limit in [1, 11, 16, 17, 39, 40] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}
