//! Compare batched arithmetic and its exact fallback with ordinary FastOps.
use super::*;
use crate::emu::aot::VerifyAotBatch;

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        jit::test_set_knobs(jit::TestKnobs::NONE);
    }
}

fn body(case: usize) -> Vec<u8> {
    loop_bytes(case % 2 != 0, |a| match case {
        0 => {
            for _ in 0..4 {
                a.vaddps(ymm0, ymm0, ymm4).unwrap();
            }
        }
        1 => {
            for _ in 0..2 {
                a.vaddps(ymm0, ymm0, ymm4).unwrap();
                a.vsubps(ymm1, ymm1, ymm0).unwrap();
                a.vmulps(ymm2, ymm2, ymm1).unwrap();
                a.vdivps(ymm3, ymm3, ymm2).unwrap();
            }
        }
        2 => {
            a.vdivpd(ymm7, ymm7, ymm1).unwrap();
            a.vaddpd(ymm1, ymm1, ymm3).unwrap();
            a.vsubpd(ymm7, ymm7, ymm7).unwrap();
        }
        3 => {
            a.addpd(xmm15, xmm14).unwrap();
            a.mulpd(xmm15, xmm15).unwrap();
        }
        4 => a.vaddps(xmm12, xmm12, xmm5).unwrap(),
        5 => a.vaddpd(ymm4, ymm4, ymm4).unwrap(),
        // A rewrite, unpinned input, change in lane width, or MIN can
        // erase or invalidate a NaN witness. Use ordinary emission.
        6 => a.vaddps(ymm0, ymm1, ymm2).unwrap(),
        7 => a.vaddps(ymm7, ymm7, ymm15).unwrap(),
        8 => {
            a.vmulps(ymm0, ymm0, ymm4).unwrap();
            a.vaddpd(ymm0, ymm0, ymm4).unwrap();
        }
        9 => {
            a.vaddps(ymm0, ymm0, ymm4).unwrap();
            a.vminps(ymm0, ymm0, ymm3).unwrap();
        }
        10 => {
            // All eight scratch vectors, including the comparison register.
            for d in [xmm0, xmm2, xmm4, xmm6, xmm8, xmm10, xmm12, xmm15] {
                a.vaddps(d, d, xmm11).unwrap();
            }
        }
        11 => {
            // Five distinct YMM destinations need more than eight temporaries.
            for d in [ymm0, ymm1, ymm2, ymm3, ymm4] {
                a.vaddps(d, d, ymm5).unwrap();
            }
        }
        _ => unreachable!(),
    })
}

#[test]
fn strict_packed_arithmetic_replays_every_lane_and_respects_the_budget() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        memchk: Some(15),
        ..jit::TestKnobs::NONE
    });
    for case in 0..12 {
        let mut native = Native::compile(&body(case));
        // SAFETY: Native owns the live guest loop throughout this linked run.
        let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        // UMINV S7,V7.4S is the speculative guard. Require the positive
        // cases to actually exercise it and the rejected ones to omit it.
        assert_eq!(
            batch.hot_words(native.ip).contains(&0x6eb1_a8e7),
            case < 6 || case == 10,
            "case {case}"
        );
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            vector_tests::with_upper_state(|mut cpu| {
                for rounding in 0..4 {
                    for flush in [0, 0x40, 0x8000, 0x8040] {
                        cpu.jx.mxcsr = 0x1f80 | (rounding << 13) | flush;
                        if crate::emu::denorm::software_mode(cpu.jx.mxcsr) {
                            continue;
                        }
                        let _fpcr = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                        for (i, n) in [1, 4, 5, 8, 17, 255, 256, 257, 258, 513, 645]
                            .into_iter()
                            .enumerate()
                        {
                            let doubles = matches!(case, 2 | 3 | 5);
                            let quad = |r: usize| {
                                if doubles {
                                    let x = (0.125 + r as f64 / 31.0).to_bits();
                                    u128::from(x) | (u128::from(x + 19) << 64)
                                } else {
                                    let v = (0.125 + r as f32 / 31.0).to_bits();
                                    (0..4).fold(0, |bits, j| {
                                        bits | (u128::from(v + j * 11) << (32 * j))
                                    })
                                }
                            };
                            cpu.xmm = core::array::from_fn(quad);
                            cpu.ymm_hi = core::array::from_fn(|r| quad(r + 16));
                            match i {
                                3 => cpu.ymm_hi[4] = 0x7f80_0013_ffa0_0020_7f80_0000_ff80_0000,
                                4 => cpu.xmm[0] = 0x7fc0_0321_0000_0001_8000_0000_0000_0000,
                                5 => {
                                    cpu.ymm_hi[0] = 0x7f80_0000_0080_0000_0000_0001_8000_0000;
                                    cpu.ymm_hi[4] = 0xff80_0000_0000_0001_0000_0000_8000_0001;
                                }
                                6 => cpu.xmm[7] = 0x7ff0_0000_0000_0011_fff8_0000_0000_0007,
                                7 => cpu.ymm_hi[3] = 0x7f80_0000_0000_0001_ff80_0000_8000_0000,
                                8 => {
                                    cpu.xmm[0] = 0x7fc0_0134_7f80_0021_8000_0000_0000_0001;
                                    cpu.xmm[4] = 0x7fa0_0312_7fc0_0003_0000_0000_0080_0000;
                                }
                                _ => {}
                            }
                            cpu.gpr[9] =
                                u64::from(n) | if case % 2 == 0 { 0xfeba_0000_0000 } else { 0 };
                            native.check(&cpu, n);
                            if i == 0 {
                                // A zero entry wraps. A high count must not be
                                // truncated before capping the native window.
                                for count in [0, 1 << 32, (1 << 32) + 65_535] {
                                    cpu.gpr[9] = count;
                                    native.check_partial(&cpu, 258 * native.ops.len() as i64);
                                }
                            }
                            cpu.gpr[9] = 65_535;
                            for offset in [-1, 0, 1] {
                                native.check_partial(
                                    &cpu,
                                    i64::from(n) * native.ops.len() as i64 + offset,
                                );
                            }
                        }
                    }
                }
            });
        }
    }
}

#[test]
fn packed_powers_handle_lane_overflow_zero_selectors_and_aliases() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        memchk: Some(15),
        ..jit::TestKnobs::NONE
    });
    for case in 0..13 {
        let bytes = loop_bytes(case % 2 == 0, |a| {
            match case {
                0 => a.pmulld(xmm0, xmm1),
                1 => a.pmullw(xmm0, xmm1),
                2 => a.vpmulld(xmm0, xmm0, xmm1),
                3 => a.vpmulld(ymm0, ymm0, ymm1),
                4 => a.pshufb(xmm0, xmm1),
                5 => a.vpshufb(xmm0, xmm0, xmm1),
                6 => a.vpshufb(ymm0, ymm0, ymm1),
                7 => a.vperm2f128(ymm0, ymm0, ymm0, 1),
                8 => a.vperm2i128(ymm0, ymm0, ymm0, 0x22),
                9 => a.vperm2f128(ymm0, ymm0, ymm0, 0x08),
                10 => a.vpshufb(xmm0, xmm1, xmm0),
                11 => a.pshufb(xmm0, xmm0),
                _ => a.pmulld(xmm0, xmm0),
            }
            .unwrap();
        });
        let mut native = Native::compile(&bytes);
        // SAFETY: Both entries refer to the same live, immutable guest code.
        let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        let emitted = batch
            .hot_words(native.ip)
            .iter()
            .any(|word| word & 0x7fff_fc1f == 0x7104_001f);
        assert_eq!(emitted, case < 9, "window for case {case}");
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            vector_tests::with_upper_state(|mut cpu| {
                cpu.xmm[0] = 0x2736_fe0f_9685_0a68_7504_ba40_8108_7fed;
                cpu.ymm_hi[0] = !cpu.xmm[0];
                for mask in [
                    0x807e_ff0d_640b_7c08_1706_25f4_3382_1101u128,
                    0x000f_0e0d_0c0b_0a09_0807_0605_0403_0201,
                    0xf009_0705_8003_8511_0b01_097f_0701_f37b,
                ] {
                    cpu.xmm[1] = mask;
                    cpu.ymm_hi[1] = mask.rotate_right(32);
                    for n in [1u32, 255, 256, 257, 258, 513, 1029] {
                        cpu.gpr[9] = n.into();
                        native.check(&cpu, n);
                    }
                    cpu.gpr[9] = u64::MAX;
                    for extra in [-1, 0, 1] {
                        native.check_partial(&cpu, 257 * native.ops.len() as i64 + extra);
                    }
                }
            });
        }
    }
}
