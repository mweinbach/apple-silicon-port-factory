//! Straight-line controls for optimized operations. No loop accelerator,
//! fused branch, or interpreter plan participates in these comparisons.

use super::*;
use crate::emu::{
    aot,
    avx512::{avx512_restore, avx512_snapshot},
    cpu::GuestFpcrGuard,
    fast,
    jit_tests::arena_alloc,
};
use iced_x86::{code_asm::*, Decoder, DecoderOptions};

fn differential(n: usize, build: impl Fn(&mut CodeAssembler), init: impl Fn(&mut Cpu, usize)) {
    let head = arena_alloc(512, 16);
    let ip = head as u64;
    let mut a = CodeAssembler::new(64).unwrap();
    build(&mut a);
    a.jmp(ip + 256).unwrap();
    let bytes = a.assemble(ip).unwrap();
    assert!(bytes.len() < 256);
    unsafe {
        core::ptr::write_bytes(head, 0xcc, 512);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), head, bytes.len());
    }
    let mut ops: Vec<_> = Decoder::with_ip(64, &bytes, ip, DecoderOptions::NONE)
        .into_iter()
        .map(|i| fast::lower(&i))
        .collect();
    fast::fuse(&mut ops);
    // JitScratch::ymm_dirty conservatively tracks *possibly* nonzero
    // writes. The interpreter inspects the actual bits on every write.
    // These probes never overwrite a 256-bit result with another width.
    let vector_writes = ops
        .iter()
        .filter(|op| {
            matches!(
                op.kind,
                fast::K_VINT_RR | fast::K_VSHUF_RR | fast::K_VSHUF_RM
            ) && op.w & 3 == fast::VM_V256
        })
        .fold(0u16, |mask, op| mask | (1 << op.r0));
    // A VEX.128 clear stores zero in the actual lane and can leave
    // its incoming conservative bit set if this block also uses YMM.
    let cleared = ops
        .iter()
        .filter(|op| {
            matches!(
                op.kind,
                fast::K_VINT_RR | fast::K_VSHUF_RR | fast::K_VSHUF_RM
            ) && op.w & 3 == fast::VM_V128
        })
        .fold(0u16, |mask, op| mask | (1 << op.r0));
    let ext = avx512_snapshot();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
    let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
    let (enter, aot) = batch.block_entry(ip).unwrap();
    for i in 0..n {
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ip;
        cpu.gpr = core::array::from_fn(|r| (r as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        cpu.set_rflags(if i % 2 == 0 { 0xac7 } else { 0x202 });
        init(&mut cpu, i);
        let _guard = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
        let mut expected = cpu.clone();
        avx512_restore(ext);
        for op in &ops {
            expected.rip += op.len as u64;
            match unsafe { fast::exec(&mut expected, op) } {
                fast::Fx::Done => {}
                fast::Fx::Jmp(target) => expected.rip = target,
                _ => panic!("unexpected exit from ordinary op at {:#x}", op.ip),
            }
        }
        let expected_ext = avx512_snapshot();
        for (stub, code) in [(None, jit), (Some(enter), aot)] {
            let mut got = cpu.clone();
            avx512_restore(ext);
            unsafe { cache.run_code_for_verify(&mut got, &mut *blocks, stub, code, 64) };
            assert_eq!(got.rip, ip + 256);
            assert_eq!(got.gpr, expected.gpr, "input {i} stub={stub:?}");
            assert_eq!(got.rflags(), expected.rflags(), "input {i} stub={stub:?}");
            assert_eq!(got.xmm, expected.xmm, "input {i} stub={stub:?}");
            assert_eq!(got.ymm_hi, expected.ymm_hi);
            let required = expected.jx.ymm_dirty | vector_writes;
            let optional = cleared & cpu.jx.ymm_dirty & !required;
            assert_eq!(
                got.jx.ymm_dirty & !optional,
                required,
                "input {i} stub={stub:?}"
            );
            assert_eq!(got.jx.zmm_hi_dirty, expected.jx.zmm_hi_dirty);
            assert_eq!(got.jx.mxcsr, expected.jx.mxcsr);
            assert_eq!(avx512_snapshot(), expected_ext);
        }
    }
    avx512_restore(ext);
}

#[test]
fn bmi_aliases_high_control_bits_and_live_flags() {
    let data = [0x81, 0x01, 0x20, 0x80, 0xfe, 0x20, 0x11, 0x02, 0x88];
    for case in 0..12 {
        differential(
            if case == 6 || case == 7 { 65536 } else { 1024 },
            |a| {
                match case {
                    0 => a.blsr(eax, eax),
                    1 => a.blsmsk(rax, rax),
                    2 => a.blsi(eax, eax),
                    3 => a.blsi(rax, qword_ptr(rdi + 1)),
                    4 => a.bzhi(rax, rax, rbx),
                    5 => a.bzhi(ebx, dword_ptr(rdi + 1), ebx),
                    6 => a.bextr(rbx, rax, rbx),
                    7 => a.bextr(eax, eax, ebx),
                    8 => a.bextr(rax, qword_ptr(rdi + 1), rbx),
                    9 => a.mulx(rdx, rax, rax),
                    10 => a.mulx(ebx, edx, dword_ptr(rdi + 1)),
                    _ => a.mulx(rdx, rdx, rdx),
                }
                .unwrap();
                a.setb(r8b).unwrap();
                a.sete(r9b).unwrap();
                a.setbe(r10b).unwrap();
                a.seto(r11b).unwrap();
                a.setp(r12b).unwrap();
                a.sets(r13b).unwrap();
            },
            |cpu, i| {
                cpu.gpr[7] = data.as_ptr() as u64;
                cpu.gpr[3] = 0xbadc_0ffe_1357_0000 | i as u64;
                cpu.gpr[0] = match i % 9 {
                    0 => 0,
                    1 => u64::MAX,
                    2 => 0xffff_ffff_0000_0000,
                    _ => 0x2d2d_2d2d_f0f0_f0f1u64.wrapping_mul(i as u64),
                };
                cpu.gpr[2] ^= cpu.gpr[0];
            },
        );
    }
}

#[test]
fn movemask_compare_and_unrelated_input_widths() {
    for pin in [false, true] {
        test_set_knobs(TestKnobs {
            xmmreg: Some(true),
            xmm_pin: Some(pin),
            ..TestKnobs::NONE
        });
        differential(
            513,
            |a| {
                a.pcmpgtb(xmm1, xmm2).unwrap();
                a.vpmovmskb(eax, ymm1).unwrap();
                a.vpcmpeqw(ymm9, ymm2, ymm4).unwrap();
                a.vpmovmskb(ecx, ymm9).unwrap();
                a.pmovmskb(edx, xmm3).unwrap();
                a.vmovmskps(ebx, ymm3).unwrap();
                a.vmovmskpd(r8d, ymm3).unwrap();
                a.movmskpd(r9d, xmm4).unwrap();
                a.movmskps(r10d, xmm4).unwrap();
            },
            |cpu, i| {
                let lane = |j| {
                    (0xc2b2_ae3d_27d4_eb4f_9e37_79b9_7f4a_7c15u128)
                        .wrapping_mul((i + 1 + j) as u128)
                        .rotate_right(i as u32)
                };
                cpu.xmm = core::array::from_fn(lane);
                cpu.ymm_hi = core::array::from_fn(|j| !lane(j + 5));
                if i % 2 == 0 {
                    cpu.xmm[4] = cpu.xmm[2];
                    cpu.ymm_hi[4] = cpu.ymm_hi[2];
                }
                cpu.jx.ymm_dirty = u16::MAX;
            },
        );
    }
    test_set_knobs(TestKnobs::NONE);
}

#[test]
fn adjacent_scalar_arithmetic_preserves_merges_and_nan_operands() {
    for pin in [false, true] {
        test_set_knobs(TestKnobs {
            xmmreg: Some(true),
            xmm_pin: Some(pin),
            fast_nan: Some(false),
            ..TestKnobs::NONE
        });
        differential(
            1024,
            |a| {
                // First and second input aliases plus non-aliasing VEX outputs.
                a.addss(xmm1, xmm2).unwrap();
                a.mulss(xmm1, xmm1).unwrap();
                a.subss(xmm2, xmm1).unwrap();
                a.vdivss(xmm3, xmm2, xmm4).unwrap();
                a.vsqrtss(xmm4, xmm3, xmm3).unwrap();
                // A packed write invalidates the previous scratch result.
                a.paddw(xmm4, xmm5).unwrap();
                a.divss(xmm5, xmm4).unwrap();
                // Known-zero high lanes with a late quiet/signaling NaN.
                a.movd(xmm6, eax).unwrap();
                a.addss(xmm6, xmm7).unwrap();
                a.cvtss2sd(xmm8, xmm6).unwrap();
                a.addsd(xmm8, xmm9).unwrap();
                a.vsubsd(xmm10, xmm9, xmm8).unwrap();
                a.mulsd(xmm10, xmm10).unwrap();
                a.sqrtsd(xmm10, xmm10).unwrap();
                // Changing precision must not forward stale upper bits.
                a.addss(xmm11, xmm10).unwrap();
                a.addsd(xmm12, xmm11).unwrap();
            },
            |cpu, i| {
                let f = [
                    0,
                    0x8000_0000,
                    0x0000_0001,
                    0x3f80_0001,
                    0x7fc0_4321,
                    0xff80_1234,
                    0x7f80_0000,
                    0xff80_0000,
                    0x4000_0000,
                    0x7f7f_ffff,
                ];
                let d = [
                    0,
                    0x8000_0000_0000_0000,
                    1,
                    0x3ff0_0000_0000_0001,
                    0xfff8_0000_0123_4567,
                    0x7ff0_0000_0000_cdef,
                    0x7ff0_0000_0000_0000,
                    0xfff0_0000_0000_0000,
                    0x4000_0000_0000_0000,
                    0x7fef_ffff_ffff_ffff,
                ];
                cpu.gpr[0] = f[i % f.len()];
                cpu.jx.mxcsr = 0x1f80 | (((i / 100) as u32 & 3) << 13);
                cpu.xmm = core::array::from_fn(|r| {
                    let k = if r % 2 == 0 { i / 10 } else { i };
                    let payload = if r < 8 {
                        f[(k + r) % f.len()] | 0xa2db_1123_0000_0000
                    } else {
                        d[(k + r) % d.len()]
                    };
                    (0xaced_9af0_7f80_babeu128 << 64) | u128::from(payload)
                });
                cpu.ymm_hi = core::array::from_fn(|j| u128::MAX - j as u128);
                cpu.jx.ymm_dirty = u16::MAX;
            },
        );
    }
    test_set_knobs(TestKnobs::NONE);
}

#[test]
fn pack_and_blend_keep_aliases_high_halves_and_unaligned_sources() {
    let data: [u8; 64] = core::array::from_fn(|i| (i as u8).wrapping_mul(83));
    for pin in [false, true] {
        for opt in [0, OPT_SHUFFLE] {
            test_set_knobs(TestKnobs {
                xmmreg: Some(true),
                xmm_pin: Some(pin),
                backend: Some(opt),
                ..TestKnobs::NONE
            });
            for control in [0, 1, 0x37, 0x5a, 0xaa, 0xff] {
                differential(
                    256,
                    |a| {
                        // The second operand aliases the low result, the
                        // first aliases it, or both sources are identical.
                        a.packsswb(xmm2, xmm2).unwrap();
                        a.vpackuswb(xmm4, xmm5, xmm4).unwrap();
                        a.vpackssdw(xmm5, xmm5, xmm14).unwrap();
                        a.vpackusdw(xmm6, xmm6, xmm6).unwrap();
                        a.pblendw(xmm3, xmm4, control).unwrap();
                        a.vpblendw(xmm4, xmm5, xmm4, control).unwrap();
                        a.vpacksswb(ymm0, ymm2, ymm0).unwrap();
                        a.vpackuswb(ymm9, ymm9, ymm2).unwrap();
                        a.vpackssdw(ymm10, ymm10, ymm10).unwrap();
                        a.vpackusdw(ymm7, ymm8, ymm12).unwrap();
                        a.vpblendw(ymm8, ymm11, ymm8, control).unwrap();
                        a.vpblendw(ymm12, ymm8, ymm12, control).unwrap();
                        a.vpackuswb(ymm11, ymm11, ymmword_ptr(rdi + 3)).unwrap();
                        a.vpblendw(ymm15, ymm14, ymmword_ptr(rdi + 9), control)
                            .unwrap();
                        a.vpackssdw(xmm13, xmm15, xmmword_ptr(rdi + 1)).unwrap();
                        a.vpblendw(xmm1, xmm14, xmmword_ptr(rdi + 5), control)
                            .unwrap();
                    },
                    |cpu, i| {
                        cpu.gpr[7] = data.as_ptr() as u64;
                        let mut gen = |j: usize| {
                            let x = (i as u128 + 1)
                                .wrapping_mul(0x9e37_79b9_7f4a_7c15_93c4_6783_52f1_bb55);
                            if i < 3 {
                                [0, u128::MAX, 0x8000_7fff_8000_7fff_ffff_8000_7fff_0000][i]
                            } else {
                                x.rotate_right((j * 17) as u32)
                            }
                        };
                        cpu.xmm = core::array::from_fn(&mut gen);
                        cpu.ymm_hi = core::array::from_fn(|j| gen(8 + j).reverse_bits());
                        // The verification stub derives this entry mask
                        // from the actual high lanes. Match it even in
                        // the all-zero input case.
                        cpu.jx.ymm_dirty = cpu
                            .ymm_hi
                            .iter()
                            .enumerate()
                            .fold(0, |m, (reg, &v)| m | (u16::from(v != 0) << reg));
                    },
                );
            }
        }
    }
    test_set_knobs(TestKnobs::NONE);
}

#[test]
fn two_digit_division_preserves_quotient_remainder_and_the_wide_fallback() {
    let mut memory = [0u8; 16];
    let addr = memory.as_mut_ptr().wrapping_add(1) as usize;
    for signed in [false, true] {
        for operand in 0..3 {
            differential(
                2048,
                |a| match (signed, operand) {
                    (false, 0) => a.div(r8).unwrap(),
                    (true, 0) => a.idiv(r8).unwrap(),
                    (false, 1) => a.div(qword_ptr(r8)).unwrap(),
                    (true, 1) => a.idiv(qword_ptr(r8)).unwrap(),
                    (false, _) => a.div(rax).unwrap(),
                    (true, _) => a.idiv(rax).unwrap(),
                },
                |cpu, i| {
                    let base = (i as u64).wrapping_mul(0xd863_3c1b_189c_2167);
                    let d = match i % 13 {
                        0 => 1,
                        1 => 2,
                        2 => 3,
                        3 => 0xffff,
                        4 => 1 << 16,
                        5 => 1 << 31,
                        6 => 0xffff_ffff,
                        7 => 1 << 32,
                        8 => (1 << 32) + 1,
                        9 => (1 << 63) - 1,
                        _ => 1 | (base >> 32),
                    };
                    let hi = match (i / 13) % 5 {
                        0 => 0,
                        1 => 1 % d,
                        2 => (d - 1) / 2,
                        3 if !signed => d - 1,
                        _ => base % d / 2,
                    };
                    let lo = if operand == 2 {
                        d
                    } else {
                        base.rotate_left(25)
                    };
                    let magnitude = u128::from(hi) << 64 | u128::from(lo);
                    let num = if signed && i & 1 != 0 {
                        magnitude.wrapping_neg()
                    } else {
                        magnitude
                    };
                    let den = if signed && i & 2 != 0 {
                        d.wrapping_neg()
                    } else {
                        d
                    };
                    cpu.gpr[0] = num as u64;
                    cpu.gpr[2] = (num >> 64) as u64;
                    cpu.gpr[8] = if operand == 1 {
                        // SAFETY: The unaligned word fits in the live array.
                        unsafe { core::ptr::write_unaligned(addr as *mut u64, den) };
                        addr as u64
                    } else {
                        den
                    };
                },
            );
        }
    }
}
