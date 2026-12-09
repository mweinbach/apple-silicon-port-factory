use super::*;

fn vectors(lanes: usize, split: bool, wide: bool, vex: bool, pair: bool) -> Vec<FastOp> {
    let size = if wide { 16 } else { 4 };
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let lhs = [xmm9, xmm0, xmm6, xmm3];
        let rhs = [xmm1, xmm12, xmm14, xmm8];
        let sum = [xmm5, xmm11, xmm10, xmm15];
        for k in 0..lanes * 2 {
            let i = if split { k % lanes } else { k / 2 };
            let second = if split { k >= lanes } else { k % 2 != 0 };
            let reg = if second { rhs[i] } else { lhs[i] };
            let base = if second { rdx } else { rcx };
            let addr = base + rax + i as i32 * size;
            match (wide, vex) {
                (false, false) => a.pmovzxbd(reg, dword_ptr(addr)),
                (false, true) => a.vpmovzxbd(reg, dword_ptr(addr)),
                (true, false) => a.movups(reg, xmmword_ptr(addr)),
                (true, true) => a.vmovdqu(reg, xmmword_ptr(addr)),
            }
            .unwrap();
        }
        // Schedule the arithmetic in reverse order. Each original read
        // must still be issued in the order the guest selected.
        for i in (0..lanes).rev() {
            match (vex, pair) {
                (false, false) => a.pmulld(lhs[i], rhs[i]),
                (false, true) => a.pmaddwd(lhs[i], rhs[i]),
                (true, false) => a.vpmulld(lhs[i], rhs[i], lhs[i]),
                (true, true) => a.vpmaddwd(lhs[i], rhs[i], lhs[i]),
            }
            .unwrap();
            if vex {
                a.vpaddd(sum[i], lhs[i], sum[i]).unwrap();
            } else {
                a.paddd(sum[i], lhs[i]).unwrap();
            }
        }
        a.add(rax, size * lanes as i32).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn split_and_interleaved_products_keep_every_lane_and_final_vector_temporary() {
    for lanes in [1, 2, 4] {
        for variant in 0..16 {
            let wide = variant & 2 != 0;
            let ops = vectors(
                lanes,
                variant & 1 != 0,
                wide,
                variant & 4 != 0,
                variant & 8 != 0,
            );
            assert!(
                matches!(Kernel::compile(&ops), Some(Kernel::Product(_))),
                "lanes={lanes} variant={variant}"
            );
            for skew in 0..8 {
                let mut data: [u8; 4096] = core::array::from_fn(|i| (i * 59 + i / 3) as u8);
                if skew == 3 {
                    for word in data.chunks_exact_mut(2) {
                        word.copy_from_slice(&i16::MIN.to_le_bytes());
                    }
                }
                let mut cpu = input();
                let step = lanes as u64 * if wide { 16 } else { 4 };
                cpu.gpr[0] = (step * 17).wrapping_neg();
                cpu.gpr[1] = data.as_ptr() as u64 + 1200 + skew;
                cpu.gpr[2] = cpu.gpr[1] + 326 + skew;
                for limit in [0, 1, 2, 7, 19] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

#[test]
fn scalar_products_preserve_increment_carry_and_independent_end_tests() {
    for variant in 0..5 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            if variant < 2 {
                a.movzx(r8d, byte_ptr(rcx + rax)).unwrap();
                a.movzx(r9d, byte_ptr(rdx + rax)).unwrap();
                a.imul_2(r9d, r8d).unwrap();
                a.add(r10d, r9d).unwrap();
                a.inc(rax).unwrap();
                if variant == 1 {
                    a.cmp(rax, r11).unwrap();
                }
            } else {
                a.mov(r8, qword_ptr(rcx + rax * 8)).unwrap();
                a.mov(r9, qword_ptr(rdx + rax * 8)).unwrap();
                a.imul_2(r8, r9).unwrap();
                a.add(r10, r8).unwrap();
                a.add(rax, 1).unwrap();
                if variant == 3 {
                    a.sub(r11d, 5).unwrap();
                }
                if variant == 4 {
                    a.cmp(rax, r11).unwrap();
                }
            }
            a.jne(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Product(_))));
        for skew in 0..8 {
            let mut data: [u8; 2048] = core::array::from_fn(|i| (i * 97 + i / 7) as u8);
            let mut cpu = input();
            cpu.gpr[0] = u64::MAX - 44;
            cpu.gpr[1] = data.as_ptr() as u64 + 640 + skew;
            cpu.gpr[2] = cpu.gpr[1] - 5;
            cpu.gpr[10] = u64::MAX - 1;
            cpu.gpr[11] = if variant == 3 { 90 } else { 5 };
            for limit in [0, 1, 2, 18, 44, 50, 89] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    }
}

#[test]
fn product_proof_rejects_reused_terms_changed_width_and_cross_lane_carries() {
    let ops = vectors(2, true, true, false, true);
    for i in 0..9 {
        let mut bad = ops.clone();
        match i {
            0 => bad[0].index = 9,
            1 => bad[1].disp += 1,
            2 => bad[2].r0 = 9,
            3 => bad[3].r0 = 1,
            4 => bad[4].r1 = 1,
            5 => bad[5].r0 = 5,
            6 => bad[6].x = VI_PMULLD,
            7 => bad[7].w |= VM_V128,
            _ => bad[8].imm += 2,
        }
        let (branch, body) = bad.split_last().unwrap();
        assert!(
            product::Product::compile(body, branch.x).is_none(),
            "case {i}"
        );
        // A general column program can still implement changed load
        // layouts and maps. It must use the modified operands verbatim.
        if let Some(kernel) = Kernel::compile(&bad) {
            assert!(matches!(kernel, Kernel::Batch(_)), "case {i}");
            let mut data: [u8; 4096] = core::array::from_fn(|j| (j * 73 + j / 7) as u8);
            let mut cpu = input();
            cpu.gpr[0] = (-640i64) as u64;
            cpu.gpr[1] = data.as_ptr() as u64 + 1204;
            cpu.gpr[2] = cpu.gpr[1] + 901;
            cpu.gpr[9] = 3;
            for limit in [1, 15, 16, 17] {
                compare(&bad, &cpu, limit, &mut data);
            }
        }
    }
}

#[test]
fn narrow_word_products_carry_only_the_proven_upper_accumulator_lanes() {
    vector_tests::with_upper_state(|mut cpu| {
        let mut data: [u8; 2048] = core::array::from_fn(|i| (i * 73 + i / 7) as u8);
        for lanes in [1, 2, 4] {
            for wide in [false, true] {
                let ops = assemble(|a| {
                    let mut top = a.create_label();
                    a.set_label(&mut top).unwrap();
                    let source = [xmm4, xmm5, xmm6, xmm7];
                    for i in 0..lanes {
                        a.vpmovzxbw(source[i], qword_ptr(rcx + rax + 8 * i as i32))
                            .unwrap();
                    }
                    for i in 0..lanes {
                        a.vpmovzxbw(xmm8, qword_ptr(rdx + rax + 8 * i as i32))
                            .unwrap();
                        a.vpmaddwd(source[i], xmm8, source[i]).unwrap();
                    }
                    for i in 0..lanes {
                        if wide {
                            let sum = [ymm0, ymm1, ymm2, ymm3][i];
                            a.vpaddd(sum, [ymm4, ymm5, ymm6, ymm7][i], sum).unwrap();
                        } else {
                            let sum = [xmm0, xmm1, xmm2, xmm3][i];
                            a.vpaddd(sum, source[i], sum).unwrap();
                        }
                    }
                    a.add(rax, 8 * lanes as i32).unwrap();
                    a.jne(top).unwrap();
                });
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Product(_))));
                for skew in 0..8 {
                    cpu.gpr[0] = (8 * 17 * lanes as u64).wrapping_neg();
                    cpu.gpr[1] = data.as_ptr() as u64 + 640 + skew;
                    cpu.gpr[2] = cpu.gpr[1] + 607 + skew;
                    for limit in [0, 1, 2, 7, 19] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
                if wide {
                    let mut bad = ops.clone();
                    bad[lanes + 1].x = VI_PMULLD;
                    assert!(Kernel::compile(&bad).is_none());
                    let mut legacy = ops.clone();
                    for op in &mut legacy[..3 * lanes] {
                        op.w &= !3;
                    }
                    assert!(Kernel::compile(&legacy).is_none());
                    if lanes > 1 {
                        let mut mixed = ops.clone();
                        mixed[3 * lanes].w = VM_V128;
                        assert!(Kernel::compile(&mixed).is_none());
                    }
                }
            }
        }
    });
}

#[test]
fn final_products_publish_both_sources_and_only_the_surviving_multiply() {
    let ops = assemble(|a| {
        a.vmovdqu(xmm3, xmmword_ptr(rcx + rax)).unwrap();
        a.vmovdqu(xmm4, xmmword_ptr(rdx + rax)).unwrap();
        a.vpmulld(xmm5, xmm4, xmm3).unwrap();
        a.vpaddd(ymm0, ymm5, ymm0).unwrap();
        a.vmovdqu(xmm6, xmmword_ptr(rcx + rax + 16)).unwrap();
        a.vmovdqu(xmm7, xmmword_ptr(rdx + rax + 16)).unwrap();
        a.vpmulld(xmm5, xmm6, xmm7).unwrap();
        a.vpaddd(ymm1, ymm1, ymm5).unwrap();
        a.add(rax, 32).unwrap();
        a.jne(BASE).unwrap();
    });
    let Some(Kernel::Product(product)) = Kernel::compile(&ops) else {
        panic!("renamed vector products must be recognized")
    };
    assert_eq!(product.heap_bytes(), 0);
    vector_tests::with_upper_state(|mut cpu| {
        let mut data: [u8; 2048] = core::array::from_fn(|i| (i * 89 + i / 17) as u8);
        cpu.gpr[0] = (-512i64) as u64;
        for skew in 0..16 {
            cpu.gpr[1] = data.as_ptr() as u64 + 512 + skew;
            cpu.gpr[2] = cpu.gpr[1] + 101;
            for limit in 0..=17 {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    });
}
