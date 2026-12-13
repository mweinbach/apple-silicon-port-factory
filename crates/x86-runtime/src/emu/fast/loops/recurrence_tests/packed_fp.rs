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
        for trips in [64, 512] {
            let emitted = batch
                .hot_words(native.ip)
                .iter()
                .any(|word| word & 0x7fff_fc1f == 0x7100_001f | (trips << 10));
            assert_eq!(emitted, case < 9, "case {case}, {trips} trips");
        }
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
                    for n in [1u32, 64, 65, 255, 256, 257, 258, 512, 513, 1029] {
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

#[test]
fn scalar_chains_scale_trip_counts_without_reassociating_roundings() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        ..jit::TestKnobs::NONE
    });
    for case in 0..8 {
        let bytes = loop_bytes(case & 1 == 0, |a| match case {
            0 | 1 => {
                for _ in 0..(4 << case) {
                    a.addss(xmm0, xmm4).unwrap();
                }
            }
            2 => {
                for _ in 0..2 {
                    a.vaddss(xmm0, xmm0, xmm4).unwrap();
                    a.addss(xmm1, xmm4).unwrap();
                    a.addss(xmm2, xmm4).unwrap();
                    a.subss(xmm3, xmm5).unwrap();
                }
            }
            3 => {
                for _ in 0..2 {
                    a.subsd(xmm0, xmm4).unwrap();
                    a.vaddsd(xmm1, xmm1, xmm5).unwrap();
                }
            }
            4 => {
                a.addss(xmm0, xmm4).unwrap();
                a.addss(xmm4, xmm5).unwrap();
            }
            5 => {
                a.addss(xmm0, xmm4).unwrap();
                a.subss(xmm0, xmm4).unwrap();
            }
            6 => {
                a.addss(xmm0, xmm4).unwrap();
                a.addss(xmm0, xmm5).unwrap();
            }
            _ => {
                a.addss(xmm0, xmm4).unwrap();
                a.addsd(xmm0, xmm4).unwrap();
            }
        });
        let mut native = Native::compile(&bytes);
        // SAFETY: The guest buffer lives until after both engines finish.
        let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            vector_tests::with_upper_state(|mut cpu| {
                for rounding in 0..4 {
                    cpu.jx.mxcsr = 0x1f80 | (rounding << 13);
                    let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                    for (x, y) in [
                        (0x3f820001, 0x33800000),
                        (0x3fffffff, 0x3a800000),
                        (0xc0450123, 0x39000000),
                        (0xff800000, 0x7f800000),
                        (1, 0x80000001),
                        (0x80000000, 0),
                        (0x7fc01234, 0xff801234),
                        (0x3f800001, 0xffc12345),
                    ] {
                        for i in 0..6 {
                            let bits = if i < 4 { x } else { y };
                            let low = if case == 3 {
                                (f32::from_bits(bits) as f64).to_bits()
                            } else {
                                bits as u64
                            };
                            cpu.xmm[i] = (0xabc0u128 + i as u128) << 64 | u128::from(low);
                        }
                        for n in [31u32, 33, 64, 65, 129, 257, 519] {
                            cpu.gpr[9] = u64::from(n);
                            native.check(&cpu, n);
                        }
                        cpu.gpr[9] = u64::MAX;
                        native.check_partial(&cpu, 130 * native.ops.len() as i64 + 1);
                    }
                }
            });
        }
    }
}

#[test]
fn packed_progressions_require_every_lane_to_agree_with_real_roundings() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        ..jit::TestKnobs::NONE
    });
    let pack = |xs: [u32; 4]| {
        xs.into_iter()
            .rev()
            .fold(0u128, |v, x| v << 32 | u128::from(x))
    };
    for op in 0..4 {
        let bytes = loop_bytes(op & 1 == 0, |a| match op {
            0 => a.addps(xmm2, xmm5).unwrap(),
            1 => a.vsubps(xmm2, xmm2, xmm5).unwrap(),
            2 => a.mulps(xmm2, xmm5).unwrap(),
            _ => a.vdivps(xmm2, xmm2, xmm5).unwrap(),
        });
        let mut native = Native::compile(&bytes);
        // SAFETY: Both code objects and the original loop remain live.
        let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            vector_tests::with_upper_state(|mut cpu| {
                for rc in 0..4 {
                    for flush in [0, 0x8040] {
                        cpu.jx.mxcsr = 0x1f80 | (rc << 13) | flush;
                        let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                        for i in 0..32 {
                            let seed = (i as u32).wrapping_mul(0x932d_01c9);
                            let mut xs = [0x3f88_0001, 0xbf91_0001, 0x3f98_0000, 0xbfa0_0017];
                            let mut ys = if op < 2 {
                                [0x3980_0000, 0xb980_0000, 0x33c0_0000, 0x33c0_0000]
                            } else {
                                [0x3f80_0001, 0x3f80_0010, 0x3f7f_fffe, 0x3f80_0005]
                            };
                            let lane = i & 3;
                            match i / 4 {
                                0 => {}
                                1 => xs[lane] = 0x3fff_ffff,
                                2 => ys[lane] = 0x7f80_0081,
                                3 => xs[lane] = 0x8000_0001,
                                4 => xs[lane] = 0x7f7f_ffff,
                                5 => ys[lane] = 0x3380_0000,
                                6 => xs[lane] ^= seed & 0x007f_ffff,
                                _ => {
                                    xs[lane] = seed;
                                    ys[lane] = seed.rotate_left(19);
                                }
                            }
                            cpu.xmm[2] = pack(xs);
                            cpu.xmm[5] = pack(ys);
                            for n in [255u32, 256, 257, 520] {
                                cpu.gpr[9] = n.into();
                                native.check(&cpu, n);
                            }
                        }
                    }
                }
            });
        }
    }
}

#[test]
fn packed_series_require_invariant_operands_and_exact_conversions() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        ..jit::TestKnobs::NONE
    });
    let pack = |words: [u32; 4]| {
        words
            .into_iter()
            .rev()
            .fold(0u128, |v, x| v << 32 | u128::from(x))
    };
    let floats = |xs: [f32; 4]| pack(xs.map(f32::to_bits));
    for case in 0..10 {
        let bytes = loop_bytes(case & 1 == 0, |a| match case {
            0..=4 => {
                a.movaps(xmm0, if case == 4 { xmm3 } else { xmm1 }).unwrap();
                match case {
                    0 => a.dpps(xmm0, xmm2, 0xff),
                    1 => a.dpps(xmm0, xmm2, 0x6a),
                    2 => a.haddps(xmm0, xmm2),
                    _ => a.hsubps(xmm0, xmm2),
                }
                .unwrap();
                a.addps(xmm3, xmm0).unwrap();
                if case != 3 {
                    a.movaps(xmm0, xmm3).unwrap();
                }
            }
            5 | 6 => {
                a.addps(xmm0, xmm3).unwrap();
                a.maxps(xmm0, xmm1).unwrap();
                a.minps(xmm0, if case == 5 { xmm2 } else { xmm0 }).unwrap();
            }
            _ => {
                a.cvtdq2ps(xmm0, xmm0).unwrap();
                if case == 8 {
                    a.subps(xmm0, xmm1).unwrap();
                    a.cvtps2dq(xmm0, xmm0).unwrap();
                } else {
                    a.addps(xmm0, if case == 7 { xmm1 } else { xmm0 }).unwrap();
                    a.cvttps2dq(xmm0, xmm0).unwrap();
                }
            }
        });
        let mut native = Native::compile(&bytes);
        // SAFETY: Batch and guest code outlive the JIT and AOT runs.
        let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            vector_tests::with_upper_state(|mut cpu| {
                for rc in 0..4 {
                    for flush in [0, 0x8040] {
                        cpu.jx.mxcsr = 0x1f80 | (rc << 13) | flush;
                        let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                        for i in 0..8 {
                            cpu.xmm[0] = if case < 7 {
                                floats([-11., 0., 0.75, 11.])
                            } else {
                                pack([0xffff_ffee, 0, 3, 1539])
                            };
                            cpu.xmm[1] = floats([1., 2., -3., 4.]);
                            cpu.xmm[2] = floats([3., 5., 0.25, 10.]);
                            cpu.xmm[3] = floats([0.125, -0.25, 0.5, 1.]);
                            match i {
                                1 => cpu.xmm[1] = floats([0.5, -2.25, 0., 0.0625]),
                                2 => cpu.xmm[1] = floats([65536., -65535., -1., 1.]),
                                3 => {
                                    cpu.xmm[0] =
                                        pack([0x100_0000, 0xff00_0001, 0x7fff_ffff, 0x8000_0000])
                                }
                                4 => cpu.xmm[1] = pack([1, 0x8000_0000, 0x7fc0_4567, 0]),
                                5 => cpu.xmm[3] = pack([0xff80_0999, 0x8000_0000, 0, 0x7f80_0000]),
                                6 => {
                                    cpu.xmm[0] =
                                        pack([0xffff_f000, 0xff00_0001, 0x00ff_fffe, 0x7fff_fff0])
                                }
                                7 => {
                                    cpu.xmm[2] = floats([0., -0., f32::NEG_INFINITY, f32::INFINITY])
                                }
                                _ => {}
                            }
                            for n in [1u32, 7, 255, 257, 259, 527] {
                                cpu.gpr[9] = n.into();
                                native.check(&cpu, n);
                            }
                            cpu.gpr[9] = u64::MAX;
                            native.check_partial(&cpu, 257 * native.ops.len() as i64 + 1);
                        }
                    }
                }
            });
        }
    }
}

#[test]
fn dot_products_keep_invalid_sums_and_selected_nan_bits_on_both_tiers() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        ..jit::TestKnobs::NONE
    });
    let pack = |xs: [f32; 4]| {
        xs.into_iter()
            .rev()
            .fold(0u128, |v, x| v << 32 | u128::from(x.to_bits()))
    };
    for mask in [0x00, 0x35, 0x5f, 0xcf, 0xf3, 0xff] {
        for ymm in [false, true] {
            let bytes = loop_bytes(false, |a| {
                if ymm {
                    a.vdpps(ymm0, ymm1, ymm2, mask).unwrap();
                } else {
                    a.movaps(xmm0, xmm1).unwrap();
                    a.dpps(xmm0, xmm2, mask).unwrap();
                    a.addps(xmm3, xmm0).unwrap();
                    a.movaps(xmm0, xmm3).unwrap();
                }
            });
            let mut native = Native::compile(&bytes);
            // SAFETY: The guest code and both compiled entries stay live.
            let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
            unsafe { batch.apply_intra_links() };
            let (enter, entry) = batch.block_entry(native.ip).unwrap();
            for (stub, code) in [(None, native.code), (Some(enter), entry)] {
                native.enter = stub;
                native.code = code;
                vector_tests::with_upper_state(|mut cpu| {
                    cpu.jx.mxcsr = 0x1f80;
                    let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                    let inf = f32::INFINITY;
                    let sig = f32::from_bits(0xff80_1234);
                    let quiet = f32::from_bits(0x7fc0_5678);
                    for (x, y) in [
                        ([f32::MAX; 4], [2., 1., 2., -2.]),
                        ([inf, 0., -inf, 1.], [1., 0., 1., 1.]),
                        ([sig, quiet, 0., 1.], [quiet, sig, -inf, -2.]),
                    ] {
                        cpu.xmm[1] = pack(x);
                        cpu.xmm[2] = pack(y);
                        cpu.ymm_hi[1] = pack(y);
                        cpu.ymm_hi[2] = pack(x);
                        cpu.xmm[3] = pack([1.; 4]);
                        for n in [1, 5, 257, 512] {
                            cpu.gpr[9] = n.into();
                            native.check(&cpu, n);
                        }
                    }
                });
            }
        }
    }
}

#[test]
fn packed_chains_validate_all_halves_before_writing_a_single_result() {
    let _reset = Reset;
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        aot_opt: Some(true),
        ..jit::TestKnobs::NONE
    });
    let splat = |x: f32| u128::from(x.to_bits()) * 0x0000_0001_0000_0001_0000_0001_0000_0001;
    for case in 0..7 {
        let bytes = loop_bytes(case % 2 == 0, |a| match case {
            0 => {
                for _ in 0..8 {
                    a.vaddps(ymm0, ymm0, ymm4).unwrap();
                }
            }
            1 => {
                for _ in 0..2 {
                    for dst in [ymm1, ymm0, ymm3, ymm2] {
                        a.vaddps(dst, dst, ymm4).unwrap();
                    }
                }
            }
            2 => {
                a.vaddps(ymm0, ymm0, ymm4).unwrap();
                a.vsubps(ymm1, ymm1, ymm4).unwrap();
                for _ in 0..2 {
                    a.vmulps(ymm2, ymm2, ymm5).unwrap();
                    a.vdivps(ymm3, ymm3, ymm5).unwrap();
                }
            }
            3 => {
                for _ in 0..4 {
                    a.addps(xmm11, xmm4).unwrap();
                    a.subps(xmm12, xmm4).unwrap();
                }
            }
            // Source written by another chain, two sources, two operators.
            4 => {
                a.vaddps(ymm0, ymm0, ymm1).unwrap();
                a.vaddps(ymm1, ymm1, ymm4).unwrap();
            }
            5 => {
                a.vaddps(ymm0, ymm0, ymm4).unwrap();
                a.vaddps(ymm0, ymm0, ymm5).unwrap();
            }
            _ => {
                a.vaddps(ymm0, ymm0, ymm4).unwrap();
                a.vsubps(ymm0, ymm0, ymm4).unwrap();
            }
        });
        let mut native = Native::compile(&bytes);
        // SAFETY: Both code objects and the original loop stay live.
        let mut batch = unsafe { VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        // SHL V2.4S,V1.4S,#8..11 scales the candidate displacement.
        let strides = batch
            .hot_words(native.ip)
            .iter()
            .filter(|&&word| word & 0xfffc_ffff == 0x4f28_5422)
            .count();
        assert!(if case < 4 { strides >= 2 } else { strides == 0 });
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            vector_tests::with_upper_state(|mut cpu| {
                for rc in 0..4 {
                    for flush in [0, 0x8040] {
                        cpu.jx.mxcsr = 0x1f80 | (rc << 13) | flush;
                        let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                        for kind in 0..9 {
                            cpu.xmm.fill(splat(1.25));
                            cpu.ymm_hi.fill(splat(1.375));
                            cpu.xmm[4] = splat(1.0 / 8192.0);
                            cpu.ymm_hi[4] = splat(-1.0 / 8192.0);
                            cpu.xmm[5] = splat(f32::from_bits(0x3f80_0001));
                            cpu.ymm_hi[5] = splat(f32::from_bits(0x3f7f_fffe));
                            match kind {
                                // A 2^21-ulp step times 2048 wraps to zero in
                                // 32 bits. The final probe alone could agree.
                                1 => cpu.ymm_hi[4] = splat(0.25),
                                2 => cpu.xmm[4] = splat(-0.25),
                                3 => cpu.ymm_hi[2] |= u128::from(0x7f80_0213u32) << 96,
                                4 => cpu.ymm_hi[2] = splat(f32::from_bits(0x3fff_ffff)),
                                5 => cpu.xmm[4] = splat(f32::from_bits(0x3380_0000)),
                                6 => cpu.xmm[11] = splat(f32::from_bits(0x3f80_0001)),
                                7 => cpu.ymm_hi[5] = splat(-0.0),
                                8 => cpu.xmm[5] = splat(f32::MIN_POSITIVE),
                                _ => {}
                            }
                            for trips in [255u32, 256, 257, 258, 519] {
                                cpu.gpr[9] = trips.into();
                                native.check(&cpu, trips);
                            }
                            if kind == 0 {
                                cpu.gpr[9] = 725;
                                native.check_partial(&cpu, 257 * native.ops.len() as i64 + 1);
                            }
                        }
                    }
                }
            });
        }
    }
}
