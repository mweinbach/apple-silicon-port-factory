use super::*;

fn program(variant: u8, step: u8) -> Vec<u8> {
    loop_bytes(step & 1 == 1, |a| {
        if variant == 20 {
            a.vpshufd(xmm11, xmm11, 0xb1).unwrap();
            a.palignr(xmm11, xmm11, 7).unwrap();
        } else if variant == 21 {
            a.pslldq(xmm11, 2).unwrap();
        } else {
            if step % 2 == 0 {
                a.movdqa(xmm1, xmm11).unwrap();
            }
            macro_rules! transform {
                ($legacy:ident,$vex:ident) => {
                    if step % 2 == 0 {
                        a.$legacy(xmm1, xmm14).unwrap();
                    } else {
                        a.$vex(xmm1, xmm11, xmm14).unwrap();
                    }
                };
            }
            let size = match variant {
                0 => {
                    transform!(punpcklbw, vpunpcklbw);
                    0
                }
                1 => {
                    transform!(punpckhbw, vpunpckhbw);
                    0
                }
                2 => {
                    transform!(punpcklwd, vpunpcklwd);
                    1
                }
                3 => {
                    transform!(punpckhwd, vpunpckhwd);
                    1
                }
                4 => {
                    transform!(punpckldq, vpunpckldq);
                    2
                }
                5 => {
                    transform!(punpckhdq, vpunpckhdq);
                    2
                }
                6 => {
                    transform!(punpcklqdq, vpunpcklqdq);
                    3
                }
                7 => {
                    transform!(punpckhqdq, vpunpckhqdq);
                    3
                }
                8 => {
                    transform!(packsswb, vpacksswb);
                    0
                }
                9 => {
                    transform!(packuswb, vpackuswb);
                    0
                }
                10 => {
                    transform!(packssdw, vpackssdw);
                    1
                }
                11 => {
                    transform!(packusdw, vpackusdw);
                    1
                }
                12 => {
                    transform!(pmullw, vpmullw);
                    1
                }
                13 => {
                    transform!(pmulld, vpmulld);
                    2
                }
                14 => {
                    transform!(pmaddwd, vpmaddwd);
                    2
                }
                15 => {
                    transform!(pmaddubsw, vpmaddubsw);
                    1
                }
                16 => {
                    transform!(psadbw, vpsadbw);
                    3
                }
                17 => {
                    transform!(pcmpeqb, vpcmpeqb);
                    4
                }
                18 => {
                    transform!(pcmpgtb, vpcmpgtb);
                    4
                }
                _ => {
                    if step % 2 == 0 {
                        a.pblendw(xmm1, xmm14, 0x35).unwrap();
                    } else {
                        a.vpblendw(xmm1, xmm11, xmm14, 0x4b).unwrap();
                    }
                    1
                }
            };
            macro_rules! sum {
                ($add:ident,$sub:ident) => {
                    if step < 4 {
                        a.$add(xmm7, xmm1).unwrap();
                    } else {
                        a.$sub(xmm7, xmm1).unwrap();
                    }
                };
            }
            match size {
                0 => sum!(paddb, psubb),
                1 => sum!(paddw, psubw),
                2 => sum!(paddd, psubd),
                3 => sum!(paddq, psubq),
                _ => {
                    a.pmovmskb(r12d, xmm1).unwrap();
                    if step < 4 {
                        a.sub(ebx, r12d).unwrap();
                    } else {
                        a.add(rbx, r12).unwrap();
                    }
                }
            }
            if variant <= 16 && step % 3 == 2 {
                a.vmovdqu(xmm1, xmm7).unwrap();
            }
        }
        match step {
            0 => a.paddb(xmm11, xmm14).unwrap(),
            1 => a.vpaddw(xmm11, xmm11, xmm3).unwrap(),
            2 => a.paddd(xmm11, xmm14).unwrap(),
            3 => a.vpaddq(xmm11, xmm11, xmm3).unwrap(),
            4 => a.psubb(xmm11, xmm3).unwrap(),
            5 => a.vpsubw(xmm11, xmm11, xmm14).unwrap(),
            6 => a.psubd(xmm11, xmm3).unwrap(),
            _ => a.vpsubq(xmm11, xmm11, xmm14).unwrap(),
        }
    })
}

#[test]
fn vector_steps_produce_every_live_out_with_independent_element_widths() {
    let mut seed = 0xc198_8249_5d17_70ae_17dc_8544_4f1c_470du128;
    for variant in 0..22 {
        for step in 0..8 {
            let mut native = Native::compile(&program(variant, step));
            assert!(induction(&native.ops), "variant {variant} step {step}");
            vector_tests::with_upper_state(|mut cpu| {
                for n in [1, 2, 5, 66, 257, 515, 1025, 2079] {
                    cpu.xmm = core::array::from_fn(|_| {
                        seed ^= seed << 11;
                        seed ^= seed >> 23;
                        seed ^= seed << 35;
                        seed
                    });
                    if n == 2 {
                        cpu.xmm[11] = u128::MAX;
                        cpu.xmm[14] = u128::MAX;
                    }
                    if n == 66 {
                        cpu.xmm[11] = 0x8000_8000_8000_8000_8000_8000_8000_8000;
                        cpu.xmm[14] = cpu.xmm[11];
                    }
                    cpu.gpr[9] = u64::from(n);
                    compare(&native.ops, &cpu, n.min(37), &mut []);
                    compare(&native.ops, &cpu, n + 1, &mut []);
                    native.check(&cpu, n);
                }
            });
        }
    }
}

#[test]
fn vector_steps_reject_live_aliases_dependent_masks_and_saturation() {
    for variant in 0..9 {
        let bytes = loop_bytes(true, |a| {
            a.movdqa(xmm1, xmm11).unwrap();
            a.pmaddwd(xmm1, if variant == 0 { xmm11 } else { xmm14 })
                .unwrap();
            if variant == 1 {
                a.paddsw(xmm7, xmm1).unwrap();
            } else {
                a.paddd(xmm7, xmm1).unwrap();
            }
            if variant == 2 {
                a.movdqa(xmm3, xmm7).unwrap();
            }
            if variant == 3 {
                a.movdqa(xmm14, xmm7).unwrap();
            }
            if variant == 4 {
                a.movdqa(xmm11, xmm7).unwrap();
            }
            match variant {
                5 => a.paddd(xmm11, xmm7).unwrap(),
                6 => a.paddd(xmm11, xmm11).unwrap(),
                7 => a.vpaddd(xmm11, xmm5, xmm3).unwrap(),
                8 => a.paddd(xmm11, xmmword_ptr(rax)).unwrap(),
                _ => a.paddd(xmm11, xmm3).unwrap(),
            }
        });
        assert!(!induction(&decode(&bytes)), "variant {variant}");
    }
}

#[test]
fn horizontal_folds_retain_worst_case_overflow_at_chunk_boundaries() {
    for variant in 14..=18 {
        let mut native = Native::compile(&program(variant, 1));
        assert!(induction(&native.ops));
        for n in [
            1, 127, 128, 129, 130, 254, 255, 256, 257, 510, 511, 1025, 65535,
        ] {
            let mut cpu = input();
            cpu.gpr[9] = n.into();
            cpu.xmm[3] = 0;
            let word_min = u128::MAX / 0xffff * 0x8000;
            let byte_max = u128::MAX / 255 * 127;
            (cpu.xmm[11], cpu.xmm[14]) = match variant {
                14 => (word_min, word_min),
                15 => (u128::MAX, byte_max),
                16 => (u128::MAX, 0),
                17 => (u128::MAX, u128::MAX),
                _ => (byte_max, !byte_max),
            };
            compare(&native.ops, &cpu, n, &mut []);
            native.check(&cpu, n);
        }
    }
}

#[test]
fn moving_reductions_publish_live_registers_on_budget_exits() {
    for variant in 0..20 {
        for step in [1, 6] {
            let mut native = Native::compile(&program(variant, step));
            vector_tests::with_upper_state(|mut cpu| {
                cpu.xmm[3] = 0x0001_0002_0003_0004_0005_0006_0007_0008;
                cpu.xmm[11] = 0xffff_8000_00ff_0000_8000_7fff_7ffe_ff80;
                cpu.xmm[14] = 0x7f7f_8080_0000_0000_ffff_ffff_0000_ffff;
                for trips in [
                    3, 4, 5, 6, 7, 8, 9, 31, 32, 33, 255, 256, 257, 258, 513, 514,
                ] {
                    // A short counter can take a clipped group. A long
                    // counter with the same budget must not overcharge.
                    for count in [trips + 2, 1051] {
                        cpu.gpr[9] = count as u64;
                        for offset in [-1, 0, 1] {
                            native.check_partial(&cpu, trips * native.ops.len() as i64 + offset);
                        }
                    }
                }
            });
        }
    }
}
