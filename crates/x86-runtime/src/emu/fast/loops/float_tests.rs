use super::*;
use crate::emu::cpu::GuestFpcrGuard;

const SPECIAL32: [u32; 16] = [
    0x3f80_0000,
    0x3380_0000,
    0,
    0x8000_0000,
    1,
    0x8000_0001,
    0x0080_0000,
    0x7f7f_ffff,
    0x7f80_0000,
    0xff80_0000,
    0xffc0_00a5,
    0x7f80_0123,
    0x7fc0_00e1,
    0xbf80_0001,
    0x3e99_999a,
    0x402d_f854,
];
const SPECIAL64: [u64; 16] = [
    0x3ff0_0000_0000_0000,
    0x3ca0_0000_0000_0000,
    0,
    1 << 63,
    1,
    (1 << 63) | 1,
    0x0010_0000_0000_0000,
    0x7fef_ffff_ffff_ffff,
    0x7ff0_0000_0000_0000,
    0xfff0_0000_0000_0000,
    0xfff8_0000_0000_00a5,
    0x7ff0_0000_0000_0123,
    0x7ff8_0000_0000_00e1,
    0xbff0_0000_0000_0001,
    0x3fd3_3333_3333_3333,
    0x4005_bf0a_8b14_5769,
];

fn samples(double: bool, offset: usize) -> Vec<u8> {
    let mut bytes = vec![0; offset];
    for _ in 0..16 {
        if double {
            bytes.extend(SPECIAL64.iter().flat_map(|v| v.to_le_bytes()));
        } else {
            bytes.extend(SPECIAL32.iter().flat_map(|v| v.to_le_bytes()));
        }
    }
    bytes
}

fn modes(mut f: impl FnMut(&mut Cpu)) {
    vector_tests::with_upper_state(|mut cpu| {
        for rc in 0..4 {
            for flush in [0, 1 << 6, 1 << 15, (1 << 6) | (1 << 15)] {
                cpu.jx.mxcsr = 0x1f80 | (rc << 13) | flush;
                if crate::emu::denorm::software_mode(cpu.jx.mxcsr) {
                    continue;
                }
                let _fpcr = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                f(&mut cpu);
            }
        }
    });
}

fn simple(lanes: u8, vex: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        match (lanes, vex) {
            (0, false) => a.addss(xmm4, dword_ptr(rcx)).unwrap(),
            (0, true) => a.vaddss(xmm4, xmm4, dword_ptr(rcx)).unwrap(),
            (1, false) => a.addsd(xmm4, qword_ptr(rcx)).unwrap(),
            (1, true) => a.vaddsd(xmm4, xmm4, qword_ptr(rcx)).unwrap(),
            (2, false) => a.addps(xmm4, xmmword_ptr(rcx)).unwrap(),
            (2, true) => a.vaddps(xmm4, xmm4, xmmword_ptr(rcx)).unwrap(),
            (3, false) => a.addpd(xmm4, xmmword_ptr(rcx)).unwrap(),
            (3, true) => a.vaddpd(xmm4, xmm4, xmmword_ptr(rcx)).unwrap(),
            _ => unreachable!(),
        }
        a.add(rcx, [4, 8, 16, 16][lanes as usize]).unwrap();
        a.sub(rdx, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn ordered_scalar_and_packed_reductions_match_rounding_denormals_nans_and_upper_lanes() {
    for lanes in 0..4 {
        for vex in [false, true] {
            let mut ops = simple(lanes, vex);
            let offset = usize::from(vex) * 3;
            let mut data = samples(lanes & 1 != 0, offset);
            for op in 0..6 {
                ops[0].x = lanes * 6 + op;
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Float(_))));
                modes(|cpu| {
                    cpu.gpr[1] = data.as_ptr() as u64 + offset as u64;
                    cpu.gpr[2] = 19;
                    cpu.xmm[4] = 0x7f81_001a_7fc0_0233_fff8_0000_3f80_0000;
                    for limit in [0, 1, 2, 3, 5, 10, 13, 18, 19, 30] {
                        compare(&ops, cpu, limit, &mut data);
                    }
                });
            }
        }
    }
}

#[test]
fn ordered_reductions_prove_all_inputs_even_when_compiler_renames_temporaries() {
    for variant in 0..4 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            match variant {
                0 | 1 => {
                    a.vmovss(xmm1, dword_ptr(rcx + rax * 4)).unwrap();
                    a.movss(xmm2, dword_ptr(rcx + rax * 4 + 4)).unwrap();
                    if variant == 0 {
                        a.mulss(xmm1, dword_ptr(rcx + rax * 4 + 160)).unwrap();
                        a.mulss(xmm2, dword_ptr(rcx + rax * 4 + 164)).unwrap();
                    } else {
                        a.mulss(xmm1, xmm1).unwrap();
                        a.mulss(xmm2, xmm2).unwrap();
                    }
                    a.addss(xmm1, xmm0).unwrap();
                    a.vmovaps(xmm0, xmm2).unwrap();
                    a.addss(xmm0, xmm1).unwrap();
                }
                2 => {
                    a.mulss(xmm0, xmm4).unwrap();
                    a.addss(xmm0, dword_ptr(rcx + rax * 4)).unwrap();
                    a.mulss(xmm0, xmm4).unwrap();
                    a.addss(xmm0, dword_ptr(rcx + rax * 4 + 4)).unwrap();
                }
                _ => {
                    a.movss(xmm2, dword_ptr(rcx + rax * 4)).unwrap();
                    a.movaps(xmm3, xmm2).unwrap();
                    a.minss(xmm3, xmm0).unwrap();
                    a.movss(xmm0, dword_ptr(rcx + rax * 4 + 4)).unwrap();
                    a.maxss(xmm2, xmm1).unwrap();
                    a.movaps(xmm1, xmm0).unwrap();
                    a.minss(xmm0, xmm3).unwrap();
                    a.maxss(xmm1, xmm2).unwrap();
                }
            }
            a.add(rax, 2).unwrap();
            a.jne(top).unwrap();
        });
        let mut data = samples(false, 3);
        assert!(
            matches!(Kernel::compile(&ops), Some(Kernel::Float(_))),
            "variant {variant}"
        );
        modes(|cpu| {
            cpu.gpr[0] = (-32i64) as u64;
            cpu.gpr[1] = data.as_ptr() as u64 + 131;
            cpu.xmm[0] = 0xa0a0_0000_9999_8888_3e00_0000;
            cpu.xmm[1] = 0x7f80_0567;
            cpu.xmm[4] = 0x3f7f_fffd;
            for limit in 0..=18 {
                compare(&ops, cpu, limit, &mut data);
            }
        });
    }
}

#[test]
fn unmatched_expression_mixed_precision_and_bad_numeric_spans_fall_back() {
    let mut ops = simple(0, false);
    let extra = ops[0];
    ops.insert(1, extra);
    assert!(
        Kernel::compile(&ops).is_none(),
        "duplicate input is a separate read"
    );
    ops[1].x = 6;
    ops[1].w = 3 << 4;
    assert!(Kernel::compile(&ops).is_none());
    ops[1] = simple(0, true)[0];
    ops[1].disp = 4;
    ops[1].r0 = 9;
    assert!(Kernel::compile(&ops).is_none(), "dead extra computation");
    let ops = simple(0, false);
    let kernel = Kernel::compile(&ops).unwrap();
    let mut cpu = input();
    cpu.gpr[1] = u64::MAX - 2;
    cpu.gpr[2] = 4;
    let before = cpu.clone();
    assert_eq!(unsafe { kernel.run(&mut cpu, 40) }, 0);
    same(&cpu, &before);
}

fn map_shape(variant: usize) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        match variant {
            0 => {
                a.lea(rcx, ptr(rcx + 4)).unwrap();
                a.movaps(xmm0, xmm2).unwrap();
                a.mulss(xmm0, dword_ptr(rcx - 4)).unwrap();
                a.movss(dword_ptr(rdx), xmm0).unwrap();
                a.lea(rdx, ptr(rdx + 4)).unwrap();
            }
            1 => {
                a.vmovsd(xmm4, qword_ptr(rcx)).unwrap();
                a.vmulsd(xmm5, xmm2, xmm4).unwrap();
                a.vaddsd(xmm4, xmm6, xmm5).unwrap();
                a.vmovsd(qword_ptr(rdx), xmm4).unwrap();
                a.add(rcx, 8).unwrap();
                a.add(rdx, 8).unwrap();
            }
            2 => {
                a.movups(xmm1, xmmword_ptr(rcx)).unwrap();
                a.movups(xmm2, xmmword_ptr(rcx + 16)).unwrap();
                a.vmovups(xmm3, xmmword_ptr(rcx + 336)).unwrap();
                a.vmovups(xmm4, xmmword_ptr(rcx + 352)).unwrap();
                a.mulps(xmm3, xmm0).unwrap();
                a.addps(xmm3, xmm1).unwrap();
                a.mulps(xmm4, xmm0).unwrap();
                a.addps(xmm4, xmm2).unwrap();
                a.movups(xmmword_ptr(rdx), xmm3).unwrap();
                a.movups(xmmword_ptr(rdx + 16), xmm4).unwrap();
                a.add(rcx, 32).unwrap();
                a.add(rdx, 32).unwrap();
            }
            3 => {
                a.vmovupd(xmm1, xmmword_ptr(rcx)).unwrap();
                a.vsubpd(xmm1, xmm1, xmmword_ptr(rcx + 96)).unwrap();
                a.vmovupd(xmmword_ptr(rdx), xmm1).unwrap();
                a.add(rcx, 16).unwrap();
                a.add(rdx, 16).unwrap();
            }
            4 => {
                a.movups(xmm0, xmmword_ptr(rcx)).unwrap();
                a.mulps(xmm0, xmm2).unwrap();
                a.movaps(xmm5, xmm4).unwrap();
                a.minps(xmm5, xmm0).unwrap();
                a.cmpps(xmm0, xmm3, 1).unwrap();
                a.vblendvps(xmm5, xmm5, xmm3, xmm0).unwrap();
                a.movups(xmmword_ptr(rdx), xmm5).unwrap();
                a.add(rcx, 16).unwrap();
                a.add(rdx, 16).unwrap();
            }
            _ => {
                for (i, r) in [xmm3, xmm4, xmm5, xmm6].into_iter().enumerate() {
                    a.movups(r, xmmword_ptr(rcx + 16 * i as i32)).unwrap();
                    a.mulps(r, xmm2).unwrap();
                }
                for (i, r) in [xmm3, xmm4, xmm5, xmm6].into_iter().enumerate() {
                    a.movups(xmmword_ptr(rdx + 16 * i as i32), r).unwrap();
                }
                a.add(rcx, 64).unwrap();
                a.add(rdx, 64).unwrap();
            }
        }
        a.sub(r8, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn transforms_keep_order_for_aliases_misalignment_and_signed_nan_payloads() {
    for variant in 0..6 {
        let ops = map_shape(variant);
        assert!(
            matches!(Kernel::compile(&ops), Some(Kernel::Float(_))),
            "variant {variant}"
        );
        modes(|cpu| {
            let splat = |bits: u32| u128::from(bits) * 0x0000_0001_0000_0001_0000_0001_0000_0001;
            cpu.xmm[0] = splat(0x3e99_999a);
            cpu.xmm[2] = if variant == 1 {
                0x3fe0_0000_0000_0001
            } else {
                splat(0x3f7f_fffb)
            };
            cpu.xmm[3] = splat(0xbf80_0000);
            cpu.xmm[4] = splat(0x3f80_0000);
            cpu.xmm[6] = 0x3fe0_0000_0000_0001;
            cpu.gpr[8] = 9;
            for off in [-17, -1, 0, 1, 8, 16, 31, 96, 336] {
                for limit in [0, 1, 2, 8, 9, 10] {
                    let mut data = samples(matches!(variant, 1 | 3), 3);
                    cpu.gpr[1] = data.as_mut_ptr() as u64 + 67;
                    cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(off);
                    compare(&ops, cpu, limit, &mut data);
                }
            }
        });
    }
}

fn set_map_constants(cpu: &mut Cpu) {
    let splat = |v: u32| u128::from(v) * 0x0000_0001_0000_0001_0000_0001_0000_0001;
    cpu.xmm[0] = splat(0x3e99_999a);
    cpu.xmm[2] = splat(0x3f7f_fffb);
    cpu.xmm[3] = splat(0xbf80_0000);
    cpu.xmm[4] = splat(0x3f80_0000);
}

#[test]
fn long_maps_keep_overlapping_reads_and_partial_budgets_in_order() {
    // Exercise one, two and four vectors per row around the software
    // prefetch threshold, including a destination inside the second input.
    for variant in [2, 4, 5] {
        let ops = map_shape(variant);
        modes(|cpu| {
            set_map_constants(cpu);
            cpu.gpr[8] = 1031;
            for limit in [512, 513, 1031] {
                let mut data = samples(false, 0).repeat(66);
                cpu.gpr[1] = data.as_mut_ptr() as u64 + 67;
                cpu.gpr[2] = cpu.gpr[1] + 337;
                assert_eq!(compare(&ops, cpu, limit, &mut data), limit);
            }
        });
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires an entitled arm64 macOS test binary with PORT_INTERP_HW_TSO=1"]
fn entitled_maps_preserve_rounding_nan_payloads_overlap_and_last_row() {
    // Two-input multiply-add, clamp and scale. Each row must complete all
    // its reads before the first write, including on partial overlaps.
    for (variant, width, threshold) in [(2, 2, 1024), (4, 1, 512), (5, 4, 512)] {
        let ops = map_shape(variant);
        modes(|cpu| {
            set_map_constants(cpu);
            let trips = threshold / width + 1;
            cpu.gpr[8] = u64::from(trips);
            for delta in [-17, 0, 1, 336] {
                for limit in [trips - 1, trips] {
                    let mut data = samples(false, 0).repeat(20);
                    cpu.gpr[1] = data.as_mut_ptr() as u64 + 67;
                    cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(delta);
                    let before = hw_tso::COMPLETED.get();
                    let fpcr = crate::emu::cpu::read_fpcr();
                    assert_eq!(compare(&ops, cpu, limit, &mut data), limit);
                    assert_eq!(crate::emu::cpu::read_fpcr(), fpcr);
                    let eligible =
                        limit == trips && !(variant == 4 && crate::emu::denorm::minmax_flush());
                    let expected = if eligible { threshold as usize } else { 0 };
                    assert_eq!(hw_tso::COMPLETED.get() - before, expected);
                }
            }
        });
    }
}

#[test]
fn transform_refuses_observable_reordering_and_out_of_range_destinations() {
    let mut ops = map_shape(2);
    ops.swap(3, 8);
    assert!(Kernel::compile(&ops).is_none());
    let mut ops = map_shape(4);
    ops[4].imm ^= 1;
    assert!(Kernel::compile(&ops).is_none(), "wrong predicate");
    let mut ops = map_shape(2);
    ops[9].r1 = ops[8].r1;
    assert!(Kernel::compile(&ops).is_none(), "wrong output register");
    let mut ops = map_shape(2);
    ops[3].disp += 1;
    assert!(Kernel::compile(&ops).is_none(), "nonadjacent group");
    let mut ops = map_shape(0);
    ops[3].w = 6 << 4;
    assert!(Kernel::compile(&ops).is_none(), "high half store");
    let mut data = samples(false, 0);
    let mut cpu = input();
    cpu.gpr[1] = data.as_mut_ptr() as u64;
    cpu.gpr[2] = u64::MAX - 9;
    cpu.gpr[8] = 3;
    let before = cpu.clone();
    let kernel = Kernel::compile(&map_shape(3)).unwrap();
    assert_eq!(unsafe { kernel.run(&mut cpu, 3) }, 0);
    same(&cpu, &before);
}

#[test]
fn packed_scale_checks_every_multiplier_lane_and_keeps_nan_sign_and_payload() {
    let reversed = assemble(|a| {
        a.vmulps(xmm1, xmm2, xmmword_ptr(rcx)).unwrap();
        a.vmovups(xmmword_ptr(rdx), xmm1).unwrap();
        a.add(rcx, 16).unwrap();
        a.add(rdx, 16).unwrap();
        a.sub(r8, 1).unwrap();
        a.jne(BASE).unwrap();
    });
    let pack = |v: [u32; 4]| {
        v.into_iter()
            .rev()
            .fold(0u128, |r, x| (r << 32) | u128::from(x))
    };
    for ops in [map_shape(5), reversed, map_shape(4)] {
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Float(_))));
        modes(|cpu| {
            cpu.gpr[8] = 7;
            for lane in 0..4 {
                for scale in SPECIAL32 {
                    let mut factors = [0x3f7f_fffd, 0xff7f_ffff, 0x0080_0000, 0xc02d_f854];
                    factors[lane] = scale;
                    cpu.xmm[2] = pack(factors);
                    // Equal signed zeros, unordered comparisons, and
                    // reversed limits all distinguish a true SSE clip
                    // from a host clamp.
                    cpu.xmm[3] = pack([0x8000_0000, 0x7f80_aabb, scale, 0x4080_0000]);
                    cpu.xmm[4] = pack([0, scale, 0xffc0_dead, 0xbf80_0000]);
                    let mut data = samples(false, 1);
                    cpu.gpr[1] = data.as_mut_ptr() as u64 + 1 + lane as u64 * 4;
                    cpu.gpr[2] = cpu.gpr[1] + 493;
                    assert_eq!(compare(&ops, cpu, 8, &mut data), 7);
                }
            }
        });
    }
}

#[test]
fn packed_multiply_add_keeps_both_operand_orders_and_rounds_twice() {
    for second in [false, true] {
        for scale_left in [false, true] {
            for sum_left in [false, true] {
                let ops = assemble(|a| {
                    a.vmovups(xmm1, xmmword_ptr(rcx)).unwrap();
                    a.vmovups(xmm2, xmmword_ptr(rcx + 272)).unwrap();
                    let (value, term) = if second { (xmm2, xmm1) } else { (xmm1, xmm2) };
                    if scale_left {
                        a.vmulps(xmm3, xmm0, value).unwrap();
                    } else {
                        a.vmulps(xmm3, value, xmm0).unwrap();
                    }
                    if sum_left {
                        a.vaddps(xmm4, term, xmm3).unwrap();
                    } else {
                        a.vaddps(xmm4, xmm3, term).unwrap();
                    }
                    a.vmovups(xmmword_ptr(rdx), xmm4).unwrap();
                    a.add(rcx, 16).unwrap();
                    a.add(rdx, 16).unwrap();
                    a.sub(r8, 1).unwrap();
                    a.jne(BASE).unwrap();
                });
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Float(_))));
                modes(|cpu| {
                    cpu.gpr[8] = 11;
                    for scale in SPECIAL32 {
                        cpu.xmm[0] = (u128::from(scale) << 96) | 0xbf80_0001_0080_0000_3f80_0001;
                        let mut data = samples(false, 3);
                        // (1 + 2^-23) * (1 - 2^-23) - 1 must be
                        // evaluated with a rounded intermediate product.
                        for (i, bits) in [(0, 0x3f7f_fffeu32), (1, 0xbf80_0000)] {
                            let pos = 3 + (i ^ usize::from(second)) * 272;
                            data[pos..pos + 4].copy_from_slice(&bits.to_le_bytes());
                        }
                        cpu.gpr[1] = data.as_mut_ptr() as u64 + 3;
                        cpu.gpr[2] = cpu.gpr[1] + 545;
                        assert_eq!(compare(&ops, cpu, 12, &mut data), 11);
                    }
                });
            }
        }
    }
}

#[test]
fn ordered_two_load_folds_keep_gaps_and_overlaps_between_rows() {
    for stride in [4, 8, 13, 16] {
        let ops = assemble(|a| {
            a.addss(xmm4, dword_ptr(rcx)).unwrap();
            a.addss(xmm4, dword_ptr(rcx + 4)).unwrap();
            a.add(rcx, stride).unwrap();
            a.sub(rdx, 1).unwrap();
            a.jne(BASE).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Float(_))));
        modes(|cpu| {
            let mut data = samples(false, 3);
            cpu.gpr[1] = data.as_ptr() as u64 + 3;
            cpu.gpr[2] = 16;
            cpu.xmm[4] = 0xfedc_ba98_fedc_ba98_0000_0000_3f80_0000;
            for limit in 0..=17 {
                compare(&ops, cpu, limit, &mut data);
            }
        });
    }
}
