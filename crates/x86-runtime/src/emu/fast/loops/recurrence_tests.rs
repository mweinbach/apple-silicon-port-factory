use super::*;
use crate::emu::avx512::{avx512_restore, avx512_snapshot};
use crate::emu::cpu::GuestFpcrGuard;
use crate::emu::{jit, jit_tests};

fn loop_bytes(wide: bool, f: impl FnOnce(&mut CodeAssembler)) -> Vec<u8> {
    let mut a = CodeAssembler::new(64).unwrap();
    let mut top = a.create_label();
    a.set_label(&mut top).unwrap();
    f(&mut a);
    if wide {
        a.add(r9, -1).unwrap();
    } else {
        a.sub(r9d, 1).unwrap();
    }
    a.jne(top).unwrap();
    a.assemble(BASE).unwrap()
}

fn plan(ops: &[FastOp]) -> Option<recurrence::Plan> {
    let (branch, body) = ops.split_last().unwrap();
    recurrence::Plan::compile(body, branch.x)
}

/// Compile the real block, including the backedge. Compare the number of
/// retired guest instructions and every architectural result with repeated
/// ordinary FastOps. No interpreter plans run on the reference side.
struct Native {
    cache: Box<jit::JitCache>,
    blocks: Box<BlockCache>,
    ip: u64,
    enter: Option<usize>,
    code: usize,
    ops: Vec<FastOp>,
}

impl Native {
    fn new(bytes: &[u8]) -> Self {
        assert!(plan(&decode(bytes)).is_some());
        Self::compile(bytes)
    }

    fn compile(bytes: &[u8]) -> Self {
        let ops = decode(bytes);
        let mut cache = Box::new(jit::JitCache::new());
        let mut blocks = Box::new(BlockCache::new());
        let p = jit_tests::arena_alloc(bytes.len() + 16, 16);
        let ip = p as u64;
        let code = unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            core::ptr::write_bytes(p.add(bytes.len()), 0xcc, 16);
            cache
                .compile_single_for_verify(ip, &mut *blocks)
                .expect("loop translation")
        };
        Self {
            cache,
            blocks,
            ip,
            enter: None,
            code,
            ops,
        }
    }

    fn check(&mut self, initial: &Cpu, trips: u32) {
        let ext = avx512_snapshot();
        let mut expected = initial.clone();
        let mut got = initial.clone();
        let ops = &self.ops;
        for _ in 0..trips {
            for op in ops {
                assert_eq!(expected.rip, op.ip);
                expected.rip += op.len as u64;
                match unsafe { exec(&mut expected, op) } {
                    Fx::Done | Fx::FuseJcc => {}
                    Fx::JccNear(target) => expected.rip = target,
                    _ => panic!("unexpected control transfer"),
                }
            }
        }
        let expected_ext = avx512_snapshot();
        avx512_restore(ext);
        got.rip = self.ip;
        let budget = i64::from(trips) * ops.len() as i64;
        let (exit, used) = unsafe {
            self.cache.run_code_for_verify(
                &mut got,
                &mut *self.blocks,
                self.enter,
                self.code,
                budget,
            )
        };
        let actual_ext = avx512_snapshot();
        avx512_restore(ext);
        assert!(
            matches!(exit, jit::EXIT_JCC | jit::EXIT_RIP | jit::EXIT_JMP),
            "exit={exit} used={used}"
        );
        assert_eq!(used, budget);
        assert_eq!(actual_ext, expected_ext);
        assert_eq!(got.rip, self.ip + (expected.rip - BASE));
        assert_eq!(got.gpr, expected.gpr);
        assert_eq!(got.rflags(), expected.rflags());
        assert_eq!(got.xmm, expected.xmm);
        assert_eq!(got.ymm_hi, expected.ymm_hi);
        // The JIT tracks potentially nonzero upper halves for packed
        // arithmetic, even when the computed bits all happen to be zero.
        // FastOp checks the actual bits. The entire vector was checked above.
        let written = ops
            .iter()
            .filter(|op| {
                matches!(op.kind, K_VFP_RR | K_VINT_RR | K_VSHUF_RR) && op.w & 3 == VM_V256
                    || op.kind == K_YMM_LANE && op.x & 63 == 2
            })
            .fold(0u16, |mask, op| mask | (1 << op.r0));
        assert_eq!(got.jx.ymm_dirty, expected.jx.ymm_dirty | written);
        assert_eq!(got.jx.zmm_hi_dirty, expected.jx.zmm_hi_dirty);
        assert_eq!(got.jx.mxcsr, expected.jx.mxcsr);
    }
}

#[test]
fn scalar_feedback_keeps_all_roundings_lanes_and_budget() {
    for variant in 0..10 {
        let wide = variant & 1 != 0;
        let bytes = loop_bytes(wide, |a| match variant {
            0 => a.addss(xmm15, xmm5).unwrap(),
            1 => a.subsd(xmm15, xmm5).unwrap(),
            2 => a.vmulss(xmm15, xmm15, xmm5).unwrap(),
            3 => a.divsd(xmm15, xmm5).unwrap(),
            4 => a.sqrtss(xmm15, xmm15).unwrap(),
            5 => a.vsqrtsd(xmm15, xmm15, xmm15).unwrap(),
            6 => {
                a.vaddss(xmm15, xmm15, xmm5).unwrap();
                a.sqrtss(xmm15, xmm15).unwrap();
            }
            7 => {
                a.subsd(xmm15, xmm5).unwrap();
                a.vsqrtsd(xmm15, xmm15, xmm15).unwrap();
            }
            8 => a.vdivss(xmm15, xmm15, xmm5).unwrap(),
            _ => a.mulsd(xmm15, xmm5).unwrap(),
        });
        let mut native = Native::new(&bytes);
        vector_tests::with_upper_state(|mut cpu| {
            for rc in 0..4 {
                for flush in [0, 1 << 6, 1 << 15, (1 << 6) | (1 << 15)] {
                    cpu.jx.mxcsr = 0x1f80 | (rc << 13) | flush;
                    if crate::emu::denorm::software_mode(cpu.jx.mxcsr) {
                        continue;
                    }
                    let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                    for n in [1, 255, 256, 257, 511, 524] {
                        cpu.gpr[9] = u64::from(n) | if wide { 0 } else { 0xface_0000_0000 };
                        let (a, b) = if wide {
                            (1.125f64.to_bits(), 1.000_000_1f64.to_bits())
                        } else {
                            (1.125f32.to_bits() as u64, 1.000_000_1f32.to_bits() as u64)
                        };
                        cpu.xmm[15] = 0xf1ef_1234_4321_beef_0000_0000_0000_0000 | u128::from(a);
                        cpu.xmm[5] = u128::from(b);
                        assert_eq!(compare(&native.ops, &cpu, n.min(259), &mut []), n.min(259));
                        native.check(&cpu, n);
                    }
                }
            }
        });
    }
}

#[test]
fn nan_ties_indefinite_and_signed_zero_survive() {
    let bytes = loop_bytes(false, |a| a.vdivss(xmm15, xmm15, xmm5).unwrap());
    let mut native = Native::new(&bytes);
    vector_tests::with_upper_state(|mut cpu| {
        cpu.gpr[9] = 279;
        cpu.jx.mxcsr = 0x1f80;
        let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
        for (lhs, rhs) in [
            (0, 0),
            (0x7f80_0001, 0xffc0_0312),
            (0x7fc0_0345, 0x7f80_0023),
            (0x7f80_0000, 0x7f80_0000),
            (0x8000_0000, 0xbf80_0000),
            (1, 0x4000_0000),
        ] {
            cpu.xmm[15] = 0xadaf_6262_3434_9595_9123_4567_0000_0000 | lhs;
            cpu.xmm[5] = rhs;
            compare(&native.ops, &cpu, 279, &mut []);
            native.check(&cpu, 279);
        }
    });
}

#[test]
fn reject_unproven_scalar_recurrences() {
    for variant in 0..6 {
        let code = loop_bytes(false, |a| match variant {
            0 => a.vaddss(xmm1, xmm2, xmm3).unwrap(),
            1 => a.sqrtss(xmm1, xmm3).unwrap(),
            2 => a.addss(xmm1, dword_ptr(rax)).unwrap(),
            3 => a.minss(xmm1, xmm3).unwrap(),
            4 => {
                a.mulsd(xmm1, xmm2).unwrap();
                a.sqrtss(xmm1, xmm1).unwrap();
            }
            _ => {
                a.addsd(xmm1, xmm3).unwrap();
                a.mov(rdx, r10).unwrap();
            }
        });
        assert!(plan(&decode(&code)).is_none());
    }
}

fn check_integer_loop(bytes: &[u8]) {
    let mut native = Native::new(bytes);
    vector_tests::with_upper_state(|mut cpu| {
        let mut seed = 0x6475_ae62_48df_7b63_9d25_498b_7ca3_0001u128;
        for n in [1, 2, 17, 127, 255, 256, 257, 258, 479, 514, 771, 1507] {
            cpu.gpr[9] = u64::from(n);
            cpu.xmm = core::array::from_fn(|_| {
                seed ^= seed << 17;
                seed ^= seed >> 29;
                seed ^= seed << 37;
                seed
            });
            if n & 1 == 0 {
                cpu.xmm[11] = u128::MAX - 1;
            }
            for limit in [n.min(13), n.min(516), n + 1] {
                assert_eq!(compare(&native.ops, &cpu, limit, &mut []), n.min(limit));
            }
            native.check(&cpu, n);
        }
    });
}

#[test]
fn invariant_reductions_with_overflow_saturation_and_live_outs() {
    for variant in 0..12 {
        let bytes = loop_bytes(variant & 1 == 0, |a| {
            if variant < 8 {
                a.movdqa(xmm7, xmm3).unwrap();
                match variant {
                    0 => a.pmaddwd(xmm7, xmm4).unwrap(),
                    1 => a.pmaddubsw(xmm7, xmm4).unwrap(),
                    2 => a.psadbw(xmm7, xmm4).unwrap(),
                    3 => a.packuswb(xmm7, xmm4).unwrap(),
                    4 => a.punpckhbw(xmm7, xmm4).unwrap(),
                    5 => a.pblendw(xmm7, xmm4, 0xa7).unwrap(),
                    6 => a.pcmpgtb(xmm7, xmm4).unwrap(),
                    _ => a.paddsw(xmm7, xmm4).unwrap(),
                }
                match variant {
                    0 => a.paddd(xmm11, xmm7).unwrap(),
                    1 => a.vpaddw(xmm11, xmm11, xmm7).unwrap(),
                    2 => a.paddq(xmm11, xmm7).unwrap(),
                    3 => a.paddb(xmm11, xmm7).unwrap(),
                    4 => a.psubb(xmm11, xmm7).unwrap(),
                    5 => a.vpsubd(xmm11, xmm11, xmm7).unwrap(),
                    6 => {
                        a.pmovmskb(eax, xmm7).unwrap();
                        a.add(r8, rax).unwrap();
                        return;
                    }
                    _ => {
                        a.movmskpd(r12d, xmm7).unwrap();
                        a.sub(esi, r12d).unwrap();
                        return;
                    }
                }
                a.vmovdqa(xmm7, xmm11).unwrap();
            } else {
                match variant {
                    8 => a.psubq(xmm11, xmm12).unwrap(),
                    9 => a.vpaddd(xmm11, xmm11, xmm14).unwrap(),
                    10 => {
                        a.vpmaddwd(xmm5, xmm4, xmm3).unwrap();
                        a.paddq(xmm11, xmm5).unwrap();
                        a.movaps(xmm8, xmm5).unwrap();
                    }
                    _ => {
                        a.movdqu(xmm7, xmm3).unwrap();
                        a.por(xmm7, xmm5).unwrap();
                        a.pandn(xmm7, xmm4).unwrap();
                        a.psubw(xmm11, xmm7).unwrap();
                    }
                }
            }
        });
        check_integer_loop(&bytes);
    }
}

#[test]
fn composed_shuffles_duplicate_and_zero_bytes() {
    for imm in [
        0, 1, 3, 4, 13, 15, 16, 17, 31, 32, 0x31, 0x93, 0xe4, 0xfe, 0xff,
    ] {
        for mode in 0..5 {
            let bytes = loop_bytes(mode & 1 == 0, |a| match mode {
                0 => a.palignr(xmm11, xmm11, imm).unwrap(),
                1 => a.vpshufd(xmm11, xmm11, imm).unwrap(),
                2 => {
                    a.pshufhw(xmm11, xmm11, imm).unwrap();
                    a.pshuflw(xmm11, xmm11, 0x36).unwrap();
                }
                3 => {
                    a.psrldq(xmm11, imm).unwrap();
                    a.vpalignr(xmm11, xmm11, xmm11, 6).unwrap();
                }
                _ => {
                    a.pshufd(xmm11, xmm11, imm).unwrap();
                    a.punpcklbw(xmm11, xmm11).unwrap();
                }
            });
            check_integer_loop(&bytes);
        }
    }
}

#[test]
fn reject_packed_backedge_dependencies_and_nonwrapping_sums() {
    for variant in 0..9 {
        let bytes = loop_bytes(false, |a| match variant {
            0 => a.paddd(xmm9, xmm9).unwrap(),
            1 => a.paddusb(xmm3, xmm4).unwrap(),
            2 => a.palignr(xmm1, xmm2, 3).unwrap(),
            3 => a.vpaddd(ymm5, ymm5, ymm6).unwrap(),
            4 => {
                a.movdqa(xmm1, xmm2).unwrap();
                a.paddw(xmm2, xmm1).unwrap();
            }
            5 => {
                a.pmulhw(xmm1, xmm3).unwrap();
                a.psubw(xmm7, xmm1).unwrap();
            }
            6 => {
                a.movdqa(xmm1, xmm2).unwrap();
                a.paddb(xmm3, xmm1).unwrap();
                a.movdqa(xmm2, xmm3).unwrap();
            }
            7 => {
                a.pmovmskb(r9d, xmm1).unwrap();
                a.add(rax, r9).unwrap();
            }
            _ => {
                a.pmovmskb(edx, xmm1).unwrap();
                a.add(r9, rdx).unwrap();
            }
        });
        assert!(plan(&decode(&bytes)).is_none(), "variant {variant}");
    }
}

fn bit_program(variant: usize, data64: bool, count64: bool) -> Vec<u8> {
    bit_sequence(variant, data64, count64, None)
}

fn bit_sequence(variant: usize, data64: bool, count64: bool, step: Option<usize>) -> Vec<u8> {
    loop_bytes(count64, |a| {
        macro_rules! program {
            ($tmp:expr, $acc:expr, $cnt:expr, $arg:expr, $prod:expr) => {{
                match variant {
                    0 => a.andn($tmp, $cnt, $arg).unwrap(),
                    1 => a.andn($tmp, $arg, $cnt).unwrap(),
                    2 => a.tzcnt($tmp, $cnt).unwrap(),
                    3 => a.blsr($tmp, $cnt).unwrap(),
                    4 => a.blsmsk($tmp, $cnt).unwrap(),
                    5 => a.blsi($tmp, $cnt).unwrap(),
                    6 => a.bextr($tmp, $cnt, $arg).unwrap(),
                    7 => a.bzhi($tmp, $arg, $cnt).unwrap(),
                    8 => a.shlx($tmp, $arg, $cnt).unwrap(),
                    9 => a.shrx($tmp, $arg, $cnt).unwrap(),
                    10 => a.sarx($tmp, $arg, $cnt).unwrap(),
                    11 => a.rorx($tmp, $cnt, 19u32).unwrap(),
                    12 => a.pdep($tmp, $cnt, $arg).unwrap(),
                    13 => a.pext($tmp, $cnt, $arg).unwrap(),
                    14 => {
                        a.mulx($tmp, $prod, $cnt).unwrap();
                        a.xor($tmp, $prod).unwrap();
                    }
                    _ => {
                        a.mulx($prod, $tmp, $cnt).unwrap();
                        a.xor($tmp, $prod).unwrap();
                    }
                }
                if count64 {
                    a.sub($acc, $tmp).unwrap();
                } else {
                    a.add($acc, $tmp).unwrap();
                }
            }}
        }
        if let Some(form) = step {
            macro_rules! series {
                ($tmp:expr, $acc:expr, $cnt:expr, $arg:expr, $prod:expr, $add:expr) => {{
                    program!($tmp, $acc, $cnt, $arg, $prod);
                    match form {
                        0 => a.add($cnt, $add).unwrap(),
                        1 => a.sub($cnt, $add).unwrap(),
                        2 => a.add($cnt, -53).unwrap(),
                        3 => a.sub($cnt, 31).unwrap(),
                        4 => a.inc($cnt).unwrap(),
                        _ => a.dec($cnt).unwrap(),
                    }
                }};
            }
            if data64 {
                series!(r14, r8, r10, rbx, r12, r13);
            } else {
                series!(r14d, r8d, r10d, ebx, r12d, r13d);
            }
        } else if data64 {
            program!(r14, r8, r9, rbx, r12);
        } else {
            program!(r14d, r8d, r9d, ebx, r12d);
        }
    })
}

#[test]
fn counter_projections_keep_live_results_widths_and_invariant_operands() {
    let mut seed = 0x750c_1cde_4953_ba85u64;
    for variant in 0..16 {
        for data64 in [false, true] {
            for count64 in [false, true] {
                let mut native = Native::new(&bit_program(variant, data64, count64));
                for (idx, arg) in [
                    0,
                    1,
                    u64::MAX,
                    0x8000_0000,
                    0x807f_300c,
                    0x8000_0000_0000_0001,
                    0x4020,
                    0x4040,
                    0x013f,
                    0x1406,
                    0xff00,
                    0xf0f0_f0f0_f0f0_f0f0,
                    seed,
                    !seed,
                    seed.rotate_left(29),
                ]
                .into_iter()
                .enumerate()
                {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let mut cpu = input();
                    cpu.gpr[8] = seed;
                    cpu.gpr[2] = arg;
                    cpu.gpr[3] = arg;
                    let n = [1, 259, 257, 514, 513, 1237, 516, 271, 1755, 983][idx % 10];
                    cpu.gpr[9] = u64::from(n);
                    if !count64 && idx % 3 == 1 {
                        cpu.gpr[9] |= 0xfa70_0003_0000_0000;
                    }
                    compare(&native.ops, &cpu, n, &mut []);
                    native.check(&cpu, n);
                    // Enter at zero, above 32-bit wrap, or far from the
                    // eventual loop exit. Budgets may cut a period short.
                    cpu.gpr[9] = match idx % 5 {
                        0 => 0,
                        1 => 0x1_0000_0007,
                        2 => 0xffff_ffff_0000_0000,
                        3 => 0x8000_0000_0000_0010,
                        _ => seed,
                    };
                    compare(&native.ops, &cpu, 1009, &mut []);
                }
            }
        }
    }
}

#[test]
fn reject_aliases_carry_inputs_memory_and_mixed_sum_widths() {
    for variant in 0..9 {
        let bytes = loop_bytes(false, |a| {
            match variant {
                0 => a.andn(r14, r9, r8).unwrap(),
                1 => a.pdep(r14, r9, r14).unwrap(),
                2 => a.pext(r14, r9, qword_ptr(rdi)).unwrap(),
                3 => a.bzhi(r14, r9, r9).unwrap(),
                4 => a.shlx(r14d, ebx, r9d).unwrap(),
                5 => a.mulx(r14, r8, r9).unwrap(),
                6 => {
                    a.mulx(r14, rdx, r9).unwrap();
                    a.xor(r14, rdx).unwrap();
                }
                7 => a.blsr(r14, r8).unwrap(),
                _ => a.tzcnt(r14, r9).unwrap(),
            }
            if variant == 8 {
                a.adc(r8, r14).unwrap();
            } else {
                a.add(r8, r14).unwrap();
            }
        });
        assert!(plan(&decode(&bytes)).is_none(), "variant {variant}");
    }
}

#[test]
fn scalar_affine_steps_match_ordinary_ops_at_ties_edges_and_all_signs() {
    let mut seed = 0x9148_4f99_12ad_4239u64;
    for double in [false, true] {
        let (frac, bias, top, sign) = if double {
            (52, 1023u64, 2047, 1u64 << 63)
        } else {
            (23, 127u64, 255, 1u64 << 31)
        };
        let mask = (1u64 << frac) - 1;
        let one = bias << frac;
        for variant in 0..4 {
            let code = loop_bytes(double, |a| match (double, variant) {
                (false, 0) => a.vaddss(xmm6, xmm6, xmm1).unwrap(),
                (false, 1) => a.subss(xmm6, xmm1).unwrap(),
                (false, 2) => a.mulss(xmm6, xmm1).unwrap(),
                (false, _) => a.vdivss(xmm6, xmm6, xmm1).unwrap(),
                (true, 0) => a.addsd(xmm6, xmm1).unwrap(),
                (true, 1) => a.vsubsd(xmm6, xmm6, xmm1).unwrap(),
                (true, 2) => a.vmulsd(xmm6, xmm6, xmm1).unwrap(),
                (true, _) => a.divsd(xmm6, xmm1).unwrap(),
            });
            let mut native = Native::new(&code);
            vector_tests::with_upper_state(|mut cpu| {
                for mode in 0..4 {
                    cpu.jx.mxcsr = 0x1f80 | (mode << 13);
                    let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                    for i in 0..256 {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        let exponent = match i % 13 {
                            0 => 0,
                            1 => 1,
                            2 => 2,
                            3 => top,
                            4 => top - 1,
                            5 => top - 2,
                            6 => (seed % (top - 1)) + 1,
                            _ => bias,
                        };
                        let mantissa = match i % 9 {
                            0 => 0,
                            1 => 1,
                            2 => 2,
                            3 => mask,
                            4 => mask - 255,
                            _ => seed & mask,
                        };
                        let x = (exponent << frac) | mantissa | if i & 1 != 0 { sign } else { 0 };
                        let y = match variant {
                            0 | 1 => {
                                let half_ulp = (bias - frac - 1) << frac;
                                match i % 8 {
                                    0 => one,
                                    1 => 1,
                                    2 => half_ulp,
                                    3 => half_ulp | sign,
                                    4 => half_ulp + (1 << frac) + (1 << (frac - 1)),
                                    5 => half_ulp + ((seed & 15) << frac) + (seed & mask),
                                    _ => half_ulp + (1 << frac) + (seed & mask) + (seed & sign),
                                }
                            }
                            _ => match i % 8 {
                                0 => 0,
                                1 => one | sign,
                                2 => one,
                                3 => one + 1,
                                4 => one - 1,
                                5 => one + (seed & 1023),
                                6 => one - (seed & 1023),
                                _ => (seed & mask) | ((seed % top) << frac) | (seed & sign),
                            },
                        };
                        let n = 257 + (seed as u32 & 511);
                        cpu.gpr[9] = u64::from(n);
                        cpu.xmm[6] = (u128::from(seed) << 64) | u128::from(x);
                        cpu.xmm[1] = u128::from(y);
                        compare(&native.ops, &cpu, n, &mut []);
                        native.check(&cpu, n);
                    }
                }
            });
        }
    }
}

impl Native {
    fn check_partial(&mut self, initial: &Cpu, budget: i64) {
        let mut actual = initial.clone();
        actual.rip = self.ip;
        let ext = avx512_snapshot();
        let (exit, used) = unsafe {
            self.cache.run_code_for_verify(
                &mut actual,
                &mut *self.blocks,
                self.enter,
                self.code,
                budget,
            )
        };
        let got_ext = avx512_snapshot();
        avx512_restore(ext);
        let len = self.ops.len() as i64;
        let tail = if jit::budget_backedge_enabled() {
            len - 1
        } else {
            0
        };
        assert_eq!(
            used,
            budget / len * len + tail,
            "exit={exit}, budget={budget}"
        );
        let mut expected = initial.clone();
        for op in self.ops.iter().cycle().take(used as usize) {
            assert_eq!(op.ip, expected.rip);
            expected.rip += u64::from(op.len);
            match unsafe { exec(&mut expected, op) } {
                Fx::Done | Fx::FuseJcc => {}
                Fx::JccNear(target) => expected.rip = target,
                _ => panic!("unexpected transfer"),
            }
        }
        let expected_ext = avx512_snapshot();
        avx512_restore(ext);
        assert_eq!(got_ext, expected_ext);
        assert_eq!(actual.rip, self.ip + (expected.rip - BASE));
        assert_eq!(actual.gpr, expected.gpr);
        assert_eq!(actual.xmm, expected.xmm);
        assert_eq!(actual.jx.mxcsr, expected.jx.mxcsr);
        assert_eq!(actual.ymm_hi, expected.ymm_hi);
        assert_eq!(actual.rflags(), expected.rflags());
    }
}

#[test]
fn budget_exits_match_single_stepping_at_every_window_boundary() {
    for variant in 0..20 {
        let code = match variant {
            0..=15 => bit_program(variant, true, false),
            16 => loop_bytes(true, |a| a.vaddsd(xmm7, xmm7, xmm1).unwrap()),
            17 => loop_bytes(true, |a| a.pshufd(xmm14, xmm14, 0x52).unwrap()),
            18 => loop_bytes(true, |a| {
                a.vpmaddwd(xmm6, xmm1, xmm2).unwrap();
                a.paddd(xmm4, xmm6).unwrap();
                a.movdqa(xmm6, xmm4).unwrap();
            }),
            _ => loop_bytes(false, |a| {
                a.pmovmskb(r12d, xmm5).unwrap();
                a.sub(rsi, r12).unwrap();
            }),
        };
        let mut native = Native::new(&code);
        vector_tests::with_upper_state(|mut cpu| {
            cpu.jx.mxcsr = 0x1f80;
            let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
            cpu.xmm[7] = 1.25f64.to_bits() as u128;
            cpu.xmm[1] = 0.03125f64.to_bits() as u128;
            for counter in [0, 0x1234_0000_0000_9001, 0xffff_ffff, 0x0201_8888] {
                cpu.gpr[9] = counter;
                for n in [1, 24, 255, 256, 257, 258, 513, 514] {
                    for offset in [-1, 0, 1] {
                        native.check_partial(&cpu, n * native.ops.len() as i64 + offset);
                    }
                }
            }
        });
    }
}

#[test]
fn unrolled_dependencies_execute_every_iteration_and_respect_exact_budgets() {
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        memchk: Some(15),
        ..jit::TestKnobs::NONE
    });
    for variant in 0..16 {
        let wide = variant % 2 == 0;
        let bytes = loop_bytes(wide, |a| match variant {
            0 => {
                a.addss(xmm1, xmm2).unwrap();
                a.mulss(xmm2, xmm1).unwrap();
                a.sqrtss(xmm1, xmm2).unwrap();
            }
            1 => {
                a.vsubsd(xmm12, xmm12, xmm8).unwrap();
                a.vdivsd(xmm8, xmm12, xmm8).unwrap();
            }
            2 => {
                a.xor(r14, r9).unwrap();
                a.bzhi(rcx, r14, r9).unwrap();
                a.sub(r14, rcx).unwrap();
            }
            3 => {
                a.tzcnt(r8, r9).unwrap();
                a.add(rax, r8).unwrap();
                a.blsr(r14, rax).unwrap();
            }
            4 => {
                a.pdep(rcx, r9, r8).unwrap();
                a.pext(r14, r8, rcx).unwrap();
                a.xor(r8, r14).unwrap();
            }
            5 => {
                a.mulx(r8, rdx, r9).unwrap();
                a.xor(rdx, r8).unwrap();
            }
            6 => {
                a.lzcnt(r8d, r9d).unwrap();
                a.vaddss(xmm3, xmm1, xmm3).unwrap();
                a.or(r10, r8).unwrap();
            }
            7 => {
                a.bextr(rax, r9, r8).unwrap();
                a.shlx(r8, rax, r9).unwrap();
            }
            8 => {
                a.xor(rdi, r9).unwrap();
                a.pext(r14, rdi, r8).unwrap();
                a.add(rdi, r14).unwrap();
            }
            9 => {
                a.pdep(edi, edi, r8d).unwrap();
                a.xor(edi, r9d).unwrap();
            }
            10 => {
                a.pext(rdi, rax, r9).unwrap();
                a.xor(rax, rdi).unwrap();
            }
            11 => {
                a.blsi(r8d, r9d).unwrap();
                a.pdep(rdi, rdi, r8).unwrap();
            }
            12 => {
                a.divsd(xmm12, xmm8).unwrap();
                a.pext(rdi, r14, r8).unwrap();
                a.add(r14, rdi).unwrap();
            }
            // Negative controls: the counter is overwritten, or an
            // iteration reads carry from the preceding countdown.
            13 => a.mov(r9, rdx).unwrap(),
            14 => a.mulx(rdx, r9, r10).unwrap(),
            _ => a.adc(r8, r9).unwrap(),
        });
        let mut native = Native::compile(&bytes);
        assert!(plan(&native.ops).is_none());
        let words =
            unsafe { jit::test_translate_live_words(native.ip, &mut *native.blocks) }.unwrap();
        let has_guard = words.iter().any(|&word| word & 0x7fe0_fc1f == 0x7a40_a000);
        assert_eq!(has_guard, variant < 13, "variant {variant}");
        if variant >= 13 {
            continue;
        }
        vector_tests::with_upper_state(|mut cpu| {
            cpu.jx.mxcsr = 0x1f80;
            let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
            cpu.xmm[1] = u128::from(1.001f32.to_bits()) | (0xfeed_faceu128 << 64);
            cpu.xmm[2] = u128::from(0.75f32.to_bits());
            cpu.xmm[12] = u128::from(1.0001f64.to_bits());
            cpu.xmm[8] = u128::from((-1.0f64).to_bits());
            for n in [
                1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 31, 32, 33, 127, 254, 255, 256, 257, 258, 259, 260,
                511, 512, 513, 514, 515, 791,
            ] {
                cpu.gpr[8] = match n % 5 {
                    0 => 0,
                    1 => u64::MAX,
                    2 => 0x00ff_ffff_0000_0000,
                    3 => 0x8421_8421_1111_aaaa,
                    _ => 0xdead_1221_abac_cc0d,
                };
                cpu.gpr[9] = u64::from(n) | if wide { 0 } else { 0xbeef_ffff_0000_0000 };
                native.check(&cpu, n);
                // Exercise both a long block and the variable-sized
                // last group, including the zero-to-MAX wrap case.
                for counter in [0, 0x8000_1020_0000_1000, u64::from(n + 2)] {
                    cpu.gpr[9] = counter;
                    for offset in [-1, 0, 1] {
                        native.check_partial(&cpu, i64::from(n) * native.ops.len() as i64 + offset);
                    }
                }
            }
        });
    }
    jit::test_set_knobs(jit::TestKnobs::NONE);
}

fn induction(ops: &[FastOp]) -> bool {
    matches!(Kernel::compile(ops), Some(Kernel::Induction(_)))
}

#[test]
fn independent_series_keep_temporaries_overflow_and_implicit_operands() {
    let mut seed = 0xb0d0_4971_01c1_7831u64;
    for variant in 0..16 {
        for data64 in [false, true] {
            for form in 0..6 {
                let count64 = (form + variant) & 1 != 0;
                let bytes = bit_sequence(variant, data64, count64, Some(form));
                let mut native = Native::compile(&bytes);
                assert!(induction(&native.ops), "variant={variant} form={form}");
                let mut cpu = input();
                for (i, operand) in [
                    0,
                    u64::MAX,
                    1,
                    0x4014,
                    0x0522,
                    0x2a02,
                    0x0ff0_0000,
                    0xaaaa_5555_0f80_2f8d,
                    0x8000_0000_ffff_0000,
                ]
                .into_iter()
                .enumerate()
                {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    cpu.gpr[2] = operand;
                    cpu.gpr[3] = operand;
                    cpu.gpr[10] = [0, 1, u64::MAX, seed][i % 4];
                    cpu.gpr[13] = if i == 0 { 0 } else { seed };
                    let n = [1, 2, 3, 63, 127, 256, 257, 521, 2079][i];
                    cpu.gpr[9] = u64::from(n) | if count64 { 0 } else { 0xaced_u64 << 44 };
                    for limit in [n.min(2), n.min(90), n + 1] {
                        assert_eq!(compare(&native.ops, &cpu, limit, &mut []), limit.min(n));
                    }
                    native.check(&cpu, n);
                }
            }
        }
    }
}

#[test]
fn dependent_scalar_arithmetic_keeps_step_order_nan_priority_and_upper_lanes() {
    for variant in 0..10 {
        let bytes = loop_bytes(variant & 1 != 0, |a| match variant {
            0 => {
                a.vaddss(xmm4, xmm4, xmm9).unwrap();
                a.addss(xmm9, xmm2).unwrap();
            }
            1 => {
                a.addsd(xmm4, xmm9).unwrap();
                a.vsubsd(xmm9, xmm9, xmm2).unwrap();
            }
            2 => {
                a.vmulss(xmm4, xmm4, xmm9).unwrap();
                a.vaddss(xmm4, xmm4, xmm2).unwrap();
            }
            3 => {
                a.divsd(xmm4, xmm9).unwrap();
                a.subsd(xmm4, xmm2).unwrap();
            }
            4 => {
                a.addss(xmm4, xmm9).unwrap();
                a.sqrtss(xmm4, xmm4).unwrap();
                a.vaddss(xmm9, xmm9, xmm2).unwrap();
            }
            5 => {
                a.mulsd(xmm4, xmm9).unwrap();
                a.sqrtsd(xmm4, xmm4).unwrap();
                a.subsd(xmm9, xmm2).unwrap();
            }
            6 => {
                a.sqrtss(xmm4, xmm4).unwrap();
                a.addss(xmm4, xmm2).unwrap();
            }
            7 => {
                a.vsqrtsd(xmm4, xmm4, xmm4).unwrap();
                a.subsd(xmm4, xmm2).unwrap();
            }
            8 => {
                a.vsubss(xmm4, xmm4, xmm9).unwrap();
                a.subss(xmm4, xmm2).unwrap();
            }
            _ => {
                a.vdivsd(xmm4, xmm4, xmm9).unwrap();
                a.addsd(xmm9, xmm2).unwrap();
            }
        });
        let mut native = Native::compile(&bytes);
        assert!(induction(&native.ops), "variant {variant}");
        vector_tests::with_upper_state(|mut cpu| {
            let values: &[u64] = if variant & 1 == 0 {
                &[
                    0x3fa00000, 0x3f800009, 0x37000000, 0x80000000, 0, 1, 0x7f800000, 0x7f800054,
                    0x7fc09876, 0xffc00077, 0xbf800000, 0xff800000,
                ]
            } else {
                &[
                    0x3ff4000000000000,
                    0x3ff0000100000000,
                    0x3ef0000000000000,
                    1 << 63,
                    0,
                    1,
                    0x7ff0000000000000,
                    0x7ff0000000000054,
                    0x7ff8000000009876,
                    0xfff8000000000077,
                    0xbff0000000000000,
                    0xfff0000000000000,
                ]
            };
            for rounding in 0..4 {
                for denorm in [0, 0x8040] {
                    cpu.jx.mxcsr = 0x1f80 | (rounding << 13) | denorm;
                    let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                    for (k, &x) in values.iter().enumerate() {
                        for (r, bits) in [
                            (4, x),
                            (9, values[(k + 1) % values.len()]),
                            (2, values[(k + 2) % values.len()]),
                        ] {
                            let width = if variant & 1 == 0 { 32 } else { 64 };
                            cpu.xmm[r] = (u128::MAX << width) | u128::from(bits);
                        }
                        let n = [773, 521, 257, 256, 258, 13, 514, 257, 513, 1, 2, 777][k];
                        cpu.gpr[9] = u64::from(n);
                        compare(&native.ops, &cpu, n.min(67), &mut []);
                        compare(&native.ops, &cpu, n, &mut []);
                        native.check(&cpu, n);
                    }
                }
            }
        });
    }
}

#[test]
fn changing_inputs_reject_cross_dependencies_and_nonregister_sources() {
    for variant in 0..12 {
        let bytes = loop_bytes(true, |a| match variant {
            0..=6 => {
                a.bextr(r14, r10, if variant == 0 { r9 } else { rbx })
                    .unwrap();
                a.add(if variant == 1 { r9 } else { r8 }, r14).unwrap();
                match variant {
                    0 | 1 => a.add(r10, r13).unwrap(),
                    2 => a.add(r10, r8).unwrap(),
                    3 => a.sub(r10, r14).unwrap(),
                    4 => a.add(r10, r9).unwrap(),
                    5 => a.adc(r10, r13).unwrap(),
                    _ => a.add(r10d, r13d).unwrap(),
                }
            }
            7 => {
                a.mulx(r8, r9, r10).unwrap();
                a.xor(r8, r9).unwrap();
                a.add(r14, r8).unwrap();
                a.inc(r10).unwrap();
            }
            _ => {
                a.mulss(xmm1, xmm2).unwrap();
                match variant {
                    8 => a.addss(xmm2, xmm1).unwrap(),
                    9 => a.addsd(xmm1, xmm3).unwrap(),
                    10 => a.vaddss(xmm1, xmm3, xmm4).unwrap(),
                    _ => a.addss(xmm2, dword_ptr(rax)).unwrap(),
                }
            }
        });
        assert!(!induction(&decode(&bytes)), "variant {variant}");
    }
}

#[test]
fn multiple_live_feedback_lanes_commit_together_or_take_the_nan_path() {
    jit::test_set_knobs(jit::TestKnobs {
        fast_nan: Some(false),
        xmm_pin: Some(true),
        xmmreg: Some(true),
        memchk: Some(15),
        ..jit::TestKnobs::NONE
    });
    for which in 0..4 {
        let code = loop_bytes(which % 2 == 1, |a| {
            match which {
                0 => {
                    a.mulss(xmm0, xmm1).unwrap();
                    a.addss(xmm1, xmm2).unwrap();
                    a.subss(xmm2, xmm3).unwrap();
                    a.divss(xmm3, xmm4).unwrap();
                    a.sqrtss(xmm4, xmm15).unwrap();
                    a.addss(xmm15, xmm5).unwrap();
                    a.mulss(xmm5, xmm1).unwrap();
                }
                1 => {
                    a.mulsd(xmm14, xmm4).unwrap();
                    a.sqrtsd(xmm12, xmm14).unwrap();
                    a.subsd(xmm14, xmm7).unwrap();
                    a.addsd(xmm6, xmm12).unwrap();
                    a.addsd(xmm12, xmm12).unwrap();
                }
                2 => {
                    // An overwritten NaN is harmless unless another
                    // destination observed it before the overwrite.
                    a.divss(xmm1, xmm11).unwrap();
                    a.addss(xmm4, xmm1).unwrap();
                    a.sqrtss(xmm1, xmm14).unwrap();
                }
                _ => {
                    // Mixed lane widths and a different merge source
                    // require every architectural high-lane write.
                    a.vaddss(xmm3, xmm13, xmm7).unwrap();
                    a.addsd(xmm7, xmm3).unwrap();
                    a.mulsd(xmm6, xmm7).unwrap();
                }
            }
        });
        let mut native = Native::compile(&code);
        vector_tests::with_upper_state(|mut cpu| {
            for rounding in 0..4 {
                cpu.jx.mxcsr = 0x1f80 | (rounding << 13);
                let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                for (k, n) in [255, 256, 257, 258, 310, 514, 515, 771, 772, 1029]
                    .into_iter()
                    .enumerate()
                {
                    let wide = which % 2 != 0;
                    cpu.xmm = core::array::from_fn(|i| {
                        let val = 1.0 + (i % 3) as f64 * 0.125;
                        let high = 0x1010202030304040_u128 + i as u128;
                        (high << 64)
                            | if wide {
                                u128::from(val.to_bits())
                            } else {
                                u128::from((val as f32).to_bits())
                            }
                    });
                    match k {
                        2 => cpu.xmm[11] = 0,
                        3 => {
                            cpu.xmm[11] = 0;
                            cpu.xmm[1] = 0;
                        }
                        4 => cpu.xmm[2] = u128::from(0xff80_4321u32),
                        5 => cpu.xmm[4] = u128::from(0xfff0_0000_1234_4321u64),
                        6 => cpu.xmm[7] = u128::from(0x7ff0_0000_0000_0000u64),
                        7 => cpu.xmm[15] = u128::from(0x7fc0_2222u32),
                        _ => {}
                    }
                    cpu.gpr[9] = u64::from(n);
                    native.check(&cpu, n);
                    cpu.gpr[9] = 65535;
                    for offset in [-1, 0, 1] {
                        native.check_partial(&cpu, i64::from(n) * native.ops.len() as i64 + offset);
                    }
                }
            }
        });
    }
    jit::test_set_knobs(jit::TestKnobs::NONE);
}

#[path = "recurrence_tests/integer.rs"]
mod integer;

#[path = "recurrence_tests/packed_fp.rs"]
mod packed_fp;

#[path = "recurrence_tests/vector_series.rs"]
mod vector_series;

#[test]
fn near_unity_scales_preserve_rounding_binades_and_signed_results() {
    use recurrence::scale::{self, MIN_SHIFT};
    let mut random = 0x6fb8_af04_ba37_5f37u64;
    for double in [true, false] {
        let (frac, exp, sign) = if double {
            (52, 1023u64, 1u64 << 63)
        } else {
            (23, 127u64, 1u64 << 31)
        };
        let unit = 1u64 << frac;
        let one = exp << frac;
        for divide in [true, false] {
            let mut native = Native::new(&loop_bytes(double, |a| match (double, divide) {
                (false, false) => a.vmulss(xmm0, xmm0, xmm7).unwrap(),
                (true, false) => a.mulsd(xmm0, xmm7).unwrap(),
                (false, true) => a.divss(xmm0, xmm7).unwrap(),
                (true, true) => a.vdivsd(xmm0, xmm0, xmm7).unwrap(),
            }));
            let mut accepted = [0, 0];
            vector_tests::with_upper_state(|mut cpu| {
                for below in [true, false] {
                    for k in MIN_SHIFT - 2..=frac + u32::from(below) {
                        let gap = 1 << (frac + u32::from(below) - k);
                        let rhs = if below { one - gap } else { one + gap };
                        for i in 0..32 {
                            random ^= random << 13;
                            random ^= random >> 7;
                            random ^= random << 17;
                            let mode = if i < 28 { 0 } else { i & 3 };
                            cpu.jx.mxcsr = 0x1f80 | (mode << 13);
                            let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                            let exponent = match i {
                                0 => 0,
                                1 | 2 => 1,
                                3 | 4 => exp * 2,
                                5 => exp * 2 + 1,
                                _ => (random % (2 * exp)) + 1,
                            };
                            let mantissa = match i {
                                1 | 4 | 5 => 0,
                                2 | 3 => unit - 1,
                                6 => unit / 2,
                                7 => 1,
                                8 => unit - 2,
                                9..=12 => ((1 << (k - 1)) + ((i as u64 - 9) << k)) & (unit - 1),
                                _ => random & (unit - 1),
                            };
                            let x = (exponent << frac) | mantissa | (random & sign);
                            let y = match i {
                                25 => rhs | sign,
                                26 => rhs + 3,
                                27 => rhs - 3,
                                _ => rhs,
                            };
                            let scaled = scale::window(x, y, double, divide, cpu.jx.mxcsr);
                            if let Some(end) = scaled {
                                // A perturbed last bit can itself yield a
                                // different valid power-of-two distance.
                                let actual = one.abs_diff(y);
                                assert!(mode == 0 && actual.is_power_of_two());
                                assert!(actual <= (1 << (frac + u32::from(y < one) - MIN_SHIFT)));
                                accepted[below as usize] += 1;
                                macro_rules! ordered {
                                    ($f:ty,$u:ty) => {{
                                        let mut a = <$f>::from_bits(x as $u);
                                        let b = <$f>::from_bits(y as $u);
                                        for _ in 0..recurrence::WINDOW {
                                            a = if divide { a / b } else { a * b };
                                        }
                                        a.to_bits() as u64
                                    }};
                                }
                                let expected = if double {
                                    ordered!(f64, u64)
                                } else {
                                    ordered!(f32, u32)
                                };
                                assert_eq!(end, expected, "x={x:x} y={y:x} k={k} divide={divide}");
                            }
                            let n = 257 + (random as u32 & 511);
                            cpu.gpr[9] = u64::from(n);
                            cpu.xmm[0] = (u128::from(random) << 64) | u128::from(x);
                            cpu.xmm[7] = u128::from(y);
                            compare(&native.ops, &cpu, n, &mut []);
                            native.check(&cpu, n);
                        }
                    }
                }
            });
            assert!(accepted.iter().all(|&a| a > 0));
        }
    }
}

#[test]
fn packed_spans_stop_at_the_first_unaffordable_iteration() {
    for wide in [false, true] {
        for variant in 0..5 {
            let bytes = loop_bytes(wide, |a| match variant {
                0 => a.vpalignr(xmm11, xmm11, xmm11, 3).unwrap(),
                1 => a.pshufd(xmm11, xmm11, 0x39).unwrap(),
                2 => a.vpsubq(xmm11, xmm11, xmm12).unwrap(),
                3 => {
                    a.movdqa(xmm7, xmm3).unwrap();
                    a.packuswb(xmm7, xmm4).unwrap();
                    a.paddb(xmm11, xmm7).unwrap();
                    a.movdqa(xmm7, xmm11).unwrap();
                }
                _ => {
                    a.pmovmskb(r12d, xmm5).unwrap();
                    a.sub(rsi, r12).unwrap();
                }
            });
            let mut native = Native::new(&bytes);
            vector_tests::with_upper_state(|mut cpu| {
                for count in [0, 0x0123_4567_0000_1000, u64::MAX] {
                    cpu.gpr[9] = count;
                    for n in [1, 2, 3, 4, 5, 15, 16, 17, 511, 1031] {
                        for offset in [-1, 0, 1] {
                            native.check_partial(&cpu, n * native.ops.len() as i64 + offset);
                        }
                    }
                }
            });
        }
    }
}

#[test]
fn packed_qword_scale_keeps_counts_above_u32() {
    let bytes = loop_bytes(true, |a| a.psubq(xmm11, xmm12).unwrap());
    let mut native = Native::new(&bytes);
    let mut cpu = input();
    let count = (1u64 << 32) + 37;
    cpu.rip = native.ip;
    cpu.gpr[9] = count;
    cpu.xmm[11] = 0x1234_5678_aabb_ccdd_0000_0000_0000_0001;
    cpu.xmm[12] = 0x0000_0000_0000_0003_0102_0304_0506_0709;
    let lane = |shift: u32| {
        let x = (cpu.xmm[11] >> shift) as u64;
        let y = (cpu.xmm[12] >> shift) as u64;
        u128::from(x.wrapping_sub(y.wrapping_mul(count)))
    };
    let expected = lane(0) | (lane(64) << 64);
    let budget = count as i64 * native.ops.len() as i64;
    let (_, used) = unsafe {
        native
            .cache
            .run_code_for_verify(&mut cpu, &mut *native.blocks, None, native.code, budget)
    };
    assert_eq!(used, budget);
    assert_eq!(cpu.gpr[9], 0);
    assert_eq!(cpu.xmm[11], expected);
    assert_eq!(cpu.rip, native.ip + bytes.len() as u64);
}

#[test]
fn bzhi_spans_cross_each_index_byte_with_partial_budgets() {
    for data64 in [false, true] {
        for count64 in [false, true] {
            let mut native = Native::new(&bit_program(7, data64, count64));
            let mut cpu = input();
            for start in 0..256u32 {
                // The odd multiplier permutes all 256 end indices. Mix
                // partial periods of both signs and full-period boundaries.
                let end = (start * 109 + 31) & 255;
                let n = 256 + (start.wrapping_sub(end) & 255);
                cpu.gpr[9] = 0xa27f_b910_0000_0400 | u64::from(start);
                cpu.gpr[3] = 0x8b26_73b4_e4e3_4119u64.rotate_left(start);
                cpu.gpr[8] = u64::MAX - u64::from(start);
                assert_eq!(compare(&native.ops, &cpu, n, &mut []), n);
                let budget = i64::from(n) * native.ops.len() as i64;
                native.check_partial(&cpu, budget + i64::from(start % 3) - 1);
            }
        }
    }
}

#[test]
fn bzhi_counts_whole_cycles_before_truncating_the_sum() {
    // The count is 64 bits. Narrowing it to the ALU width before
    // dividing by 256 loses the contribution of 2^24 complete cycles.
    let bytes = bit_program(7, false, true);
    let mut native = Native::new(&bytes);
    let input_word = 0x8201_0407u32;
    let prefix = |last: u32| {
        (1..=last).fold(0u32, |sum, j| {
            let bits = if j >= 32 {
                input_word
            } else {
                input_word & ((1u32 << j) - 1)
            };
            sum.wrapping_add(bits)
        })
    };
    for tail in [0, 1, 31, 32, 63, 64, 255] {
        let mut cpu = input();
        let count = (1u64 << 32) + u64::from(tail);
        cpu.rip = native.ip;
        cpu.gpr[9] = count;
        cpu.gpr[3] = u64::from(input_word) | 0xabcd_ef01_0000_0000;
        cpu.gpr[8] = u64::MAX;
        let budget = count as i64 * native.ops.len() as i64;
        let (_, used) = unsafe {
            native.cache.run_code_for_verify(
                &mut cpu,
                &mut *native.blocks,
                None,
                native.code,
                budget,
            )
        };
        let sum = prefix(255).wrapping_mul(1 << 24).wrapping_add(prefix(tail));
        assert_eq!(used, budget);
        assert_eq!(cpu.gpr[8], u64::from(u32::MAX.wrapping_sub(sum)));
        assert_eq!(cpu.gpr[14], 1);
        assert_eq!(cpu.gpr[9], 0);
        assert_eq!(cpu.rip, native.ip + bytes.len() as u64);
    }
}
