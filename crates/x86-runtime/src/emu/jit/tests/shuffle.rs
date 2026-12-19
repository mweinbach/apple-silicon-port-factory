//! Exhaustive immediates, independent little-endian lane model and native execution.

use super::*;
use crate::emu::{aot, jit_tests::arena_alloc, mem};
use iced_x86::code_asm::*;

fn probe(imm: i32) -> u64 {
    let ip = arena_alloc(512, 16);
    let mut a = CodeAssembler::new(64).unwrap();
    a.pshufd(xmm0, xmm0, imm).unwrap();
    a.vpshufd(xmm1, xmm2, imm).unwrap();
    a.vpshufd(ymm3, ymm3, imm).unwrap();
    a.shufps(xmm4, xmm4, imm).unwrap();
    a.vshufps(ymm5, ymm6, ymm7, imm).unwrap();
    a.vshufps(xmm6, xmm6, xmm2, imm).unwrap();
    a.vshufps(ymm7, ymm9, ymm7, imm).unwrap();
    a.vpshufd(ymm8, ymm9, imm).unwrap();
    a.vshufps(ymm10, ymm10, ymm9, imm).unwrap();
    a.vpshufhw(ymm11, ymm9, imm).unwrap();
    a.vpshuflw(ymm12, ymm9, imm).unwrap();
    a.vpunpckhdq(ymm13, ymm9, ymm2).unwrap();
    a.vpunpcklwd(ymm14, ymm9, ymm2).unwrap();
    a.vmovddup(ymm15, ymm2).unwrap();
    a.jmp(ip as u64 + 256).unwrap();
    let bytes = a.assemble(ip as u64).unwrap();
    assert!(bytes.len() < 256);
    unsafe {
        core::ptr::write_bytes(ip, 0xcc, 512);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ip, bytes.len());
    }
    ip as u64
}

fn reference(v: &[u128; 16], imm: usize, upper: bool) -> [u128; 16] {
    let mut out = *v;
    let sel = |i| (imm >> (2 * i)) & 3usize;
    let words = |a: u128, b: u128| {
        (0..4).fold(0, |z, i| {
            let src = if i < 2 { a } else { b };
            z | ((src >> (32 * sel(i))) & 0xffff_ffff) << (32 * i)
        })
    };
    let half = |a: u128, first: usize| {
        (0..8).fold(0, |z, i| {
            let j = if (first..first + 4).contains(&i) {
                first + sel(i - first)
            } else {
                i
            };
            z | ((a >> (16 * j)) & 0xffff) << (16 * i)
        })
    };
    if !upper {
        out[0] = words(v[0], v[0]);
        out[4] = words(v[4], v[4]);
    }
    out[1] = if upper { 0 } else { words(v[2], v[2]) };
    out[3] = words(v[3], v[3]);
    out[5] = words(v[6], v[7]);
    out[6] = if upper { 0 } else { words(v[6], v[2]) };
    out[7] = words(v[9], v[7]);
    out[8] = words(v[9], v[9]);
    out[10] = words(v[10], v[9]);
    out[11] = half(v[9], 4);
    out[12] = half(v[9], 0);
    out[13] = (0..4).fold(0, |z, i| {
        let src = if i % 2 == 0 { v[9] } else { v[2] };
        z | ((src >> (64 + 32 * (i / 2))) & 0xffff_ffff) << (32 * i)
    });
    out[14] = (0..8).fold(0, |z, i| {
        let src = if i % 2 == 0 { v[9] } else { v[2] };
        z | ((src >> (16 * (i / 2))) & 0xffff) << (16 * i)
    });
    out[15] = (v[2] as u64 as u128) | (v[2] << 64);
    out
}

#[test]
fn all_shuffle_immediates_match_lane_model_with_and_without_pinning() {
    let ips: Vec<_> = (0..256).map(probe).collect();
    let seed = |salt: u8| {
        core::array::from_fn(|r| {
            u128::from_le_bytes(core::array::from_fn(|i| (16 * r + i) as u8 ^ salt))
        })
    };
    for pin in [false, true] {
        let knobs = TestKnobs {
            xmmreg: Some(true),
            xmm_pin: Some(pin),
            backend: Some(OPT_SHUFFLE),
            ..TestKnobs::NONE
        };
        test_set_knobs(knobs);
        let mut cache = JitCache::new();
        let mut blocks = Box::new(BlockCache::new());
        let batch = unsafe { aot::VerifyAotBatch::build(&ips, 1) }.unwrap();
        for (imm, &ip) in ips.iter().enumerate() {
            let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
            let (enter, aot) = batch.block_entry(ip).unwrap();
            for (stub, code) in [(None, jit), (Some(enter), aot)] {
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = ip;
                cpu.xmm = seed(0);
                cpu.ymm_hi = seed(0xa5);
                let low = reference(&cpu.xmm, imm, false);
                let high = reference(&cpu.ymm_hi, imm, true);
                unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, stub, code, 32) };
                assert_eq!(
                    cpu.rip,
                    ip + 256,
                    "incomplete block imm={imm:#x} pin={pin} stub={stub:?}"
                );
                assert_eq!(cpu.xmm, low, "low imm={imm:#x} pin={pin} stub={stub:?}");
                assert_eq!(
                    cpu.ymm_hi, high,
                    "high imm={imm:#x} pin={pin} stub={stub:?}"
                );
            }
        }
        let count = |backend| {
            test_set_knobs(TestKnobs {
                backend: Some(backend),
                ..knobs
            });
            unsafe { test_translate_live_words(ips[0x39], &mut *blocks) }
                .unwrap()
                .len()
        };
        let mut count = count;
        let (before, after) = (count(0), count(OPT_SHUFFLE));
        assert!(after < before, "shuffle hot words: {before} -> {after}");
    }
    test_set_knobs(TestKnobs::NONE);
}

fn memory_probe(imm: i32) -> u64 {
    let ip = arena_alloc(512, 16);
    let mut a = CodeAssembler::new(64).unwrap();
    a.vshufps(xmm0, xmm0, xmmword_ptr(rcx + rdx), imm).unwrap();
    a.shufpd(xmm1, xmmword_ptr(rcx + rdx), imm).unwrap();
    a.vshufpd(ymm8, ymm8, ymmword_ptr(rcx + rdx), imm).unwrap();
    a.vshufpd(ymm3, ymm4, ymm3, imm).unwrap();
    a.vshufpd(ymm11, ymm9, ymm10, imm).unwrap();
    a.vpshufd(ymm12, ymmword_ptr(rcx + rdx), imm).unwrap();
    a.vshufps(ymm13, ymm6, ymmword_ptr(rcx + rdx), imm).unwrap();
    a.vmovdqu(xmmword_ptr(r8 + rdx), xmm0).unwrap();
    a.jmp(ip as u64 + 256).unwrap();
    let bytes = a.assemble(ip as u64).unwrap();
    assert!(bytes.len() < 256);
    unsafe {
        core::ptr::write_bytes(ip, 0xcc, 512);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ip, bytes.len());
    }
    ip as u64
}

fn expected_memory(v: &[u128; 16], data: u128, imm: usize, upper: bool) -> [u128; 16] {
    let mut out = *v;
    let doubles = |a: u128, b: u128| {
        let bits = if upper { imm >> 2 } else { imm };
        let x = a >> ((bits & 1) * 64);
        let y = b >> (((bits >> 1) & 1) * 64);
        (x & u128::from(u64::MAX)) | (y << 64)
    };
    let words = |a: u128, b: u128| {
        let mut vec = 0;
        for lane in 0..4 {
            let src = if lane < 2 { a } else { b };
            let index = (imm >> (2 * lane)) & 3;
            vec |= ((src >> (32 * index)) & 0xffff_ffff) << (32 * lane);
        }
        vec
    };
    out[0] = if upper { 0 } else { words(v[0], data) };
    if !upper {
        out[1] = doubles(v[1], data);
    }
    out[8] = doubles(v[8], data);
    out[3] = doubles(v[4], v[3]);
    out[11] = doubles(v[9], v[10]);
    out[12] = words(data, data);
    out[13] = words(v[6], data);
    out
}

#[test]
fn memory_shuffle_aliases_displacements_and_ordering_match_all_immediates() {
    let ips: Vec<_> = (0..256).map(memory_probe).collect();
    let input: [u8; 64] = core::array::from_fn(|i| 23u8.wrapping_mul(i as u8));
    // Include completely unaligned addresses. The masks cover read-modify-
    // write aliases, two different 64-bit selectors per YMM, and VEX zeroing.
    for (pin, hw) in [(false, false), (true, false), (false, true), (true, true)] {
        let knobs = TestKnobs {
            xmmreg: Some(true),
            xmm_pin: Some(pin),
            hw_range: Some(hw),
            backend: Some(OPT_SHUFFLE),
            ..TestKnobs::NONE
        };
        test_set_knobs(knobs);
        mem::TEST_TSO_VEC.with(|v| v.set(Some(true)));
        let mut cache = JitCache::new();
        let mut blocks = Box::new(BlockCache::new());
        let batch = unsafe { aot::VerifyAotBatch::build(&ips, 1) }.unwrap();
        let code_words = unsafe { test_translate_live_words(ips[0xaa], &mut *blocks) }.unwrap();
        let load = |&w: &u32| w & 0xffe0_fc00 == 0x3ce0_6800;
        let store = |&w: &u32| w & 0xffe0_fc00 == 0x3ca0_6800;
        let stlur64 = |&w: &u32| w & 0xffe0_0c00 == 0xd900_0000;
        let use_stlur = crate::emu::features::host().has(crate::emu::features::HostFeatures::LRCPC2);
        assert_eq!(code_words.iter().any(load), hw);
        assert_eq!(code_words.iter().any(store), hw && !use_stlur);
        // All five vector memory sources and the one store stay ordered (`stlur` pair when
        // `FEAT_LRCPC2` is present, with a cold `dmb ishst; stur q` unaligned fallback).
        assert_eq!(code_words.iter().filter(|&&w| w == 0xd503_39bf).count(), 5);
        if use_stlur {
            assert_eq!(code_words.iter().filter(|&w| stlur64(w)).count(), 2);
            assert!(code_words.iter().filter(|&&w| w == 0xd503_3abf).count() <= 1);
        } else {
            assert_eq!(code_words.iter().filter(|&&w| w == 0xd503_3abf).count(), 1);
        }
        for (imm, &ip) in ips.iter().enumerate() {
            let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
            let (enter, aot) = batch.block_entry(ip).unwrap();
            let off = imm % 32 + 1;
            let lane = |i: usize| u128::from_le_bytes(input[i..i + 16].try_into().unwrap());
            for (stub, code) in [(None, jit), (Some(enter), aot)] {
                let mut output = [0x5au8; 64];
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = ip;
                cpu.gpr[1] = input.as_ptr() as u64;
                cpu.gpr[2] = off as u64;
                cpu.gpr[8] = output.as_mut_ptr() as u64;
                cpu.xmm = core::array::from_fn(|i| lane(i));
                cpu.ymm_hi = core::array::from_fn(|i| lane(i + 21));
                let low = expected_memory(&cpu.xmm, lane(off), imm, false);
                let high = expected_memory(&cpu.ymm_hi, lane(off + 16), imm, true);
                let mut expected = output;
                expected[off..off + 16].copy_from_slice(&low[0].to_le_bytes());
                unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, stub, code, 32) };
                assert_eq!(cpu.rip, ip + 256);
                assert_eq!(
                    cpu.xmm, low,
                    "low imm={imm:#x} pin={pin} hw={hw} stub={stub:?}"
                );
                assert_eq!(
                    cpu.ymm_hi, high,
                    "high imm={imm:#x} pin={pin} hw={hw} stub={stub:?}"
                );
                assert_eq!(
                    output, expected,
                    "store imm={imm:#x} pin={pin} hw={hw} stub={stub:?}"
                );
            }
        }
    }
    mem::TEST_TSO_VEC.with(|v| v.set(None));
    test_set_knobs(TestKnobs::NONE);
}

fn assemble_probe(build: impl FnOnce(&mut CodeAssembler, u64)) -> u64 {
    let ip = arena_alloc(512, 16);
    let mut a = CodeAssembler::new(64).unwrap();
    build(&mut a, ip as u64);
    let bytes = a.assemble(ip as u64).unwrap();
    assert!(bytes.len() < 256);
    unsafe {
        core::ptr::write_bytes(ip, 0xcc, 512);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ip, bytes.len());
    }
    ip as u64
}

#[test]
fn entry_zmm_guard_self_loop_and_gather_dirty() {
    let knobs = TestKnobs {
        xmmreg: Some(true),
        xmm_pin: Some(true),
        hw_range: Some(true),
        ..TestKnobs::NONE
    };
    test_set_knobs(knobs);
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());

    // 1) Entry ZMM guard under `hw_range`: memory-first VEX-256 block emits a single `tbnz x8, #1`
    //    and side-exits cleanly at `ops[0].ip` with zero budget debit when `zmm_hi_dirty != 0`.
    let zmm_ip = assemble_probe(|a, ip| {
        a.vmovdqu(ymm0, ymmword_ptr(rcx)).unwrap();
        a.vpaddd(ymm1, ymm0, ymm2).unwrap();
        a.vpaddd(ymm3, ymm1, ymm2).unwrap();
        a.jmp(ip + 256).unwrap();
    });
    let zmm_words = unsafe { test_translate_live_words(zmm_ip, &mut *blocks) }.unwrap();
    let is_tbnz_x8_1 = |&w: &u32| (w & 0x7ff8_001f) == 0x3708_0008;
    assert_eq!(zmm_words.iter().filter(|w| is_tbnz_x8_1(w)).count(), 1);
    let zmm_code = unsafe { cache.compile_single_for_verify(zmm_ip, &mut *blocks) }.unwrap();
    let src_u32 = [1u32, 2, 3, 4, 5, 6, 7, 8];
    let saved_zmm = crate::emu::avx512::avx512_snapshot();
    let mut dirty_zmm = crate::emu::avx512::Avx512State::default();
    dirty_zmm.zmm_hi[5] = [0x1234, 0x5678];
    crate::emu::avx512::avx512_restore(dirty_zmm);
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = zmm_ip;
    cpu.gpr[1] = src_u32.as_ptr() as u64;
    let res = unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, None, zmm_code, 64) };
    let zmm_after = crate::emu::avx512::avx512_snapshot().zmm_hi[5];
    crate::emu::avx512::avx512_reset();
    assert_eq!((res, cpu.rip, cpu.jx.zmm_hi_dirty, zmm_after), ((EXIT_SIDE, 0), zmm_ip, 1 << 5, [0x1234, 0x5678]));
    cpu.jx.zmm_hi_dirty = 0;
    let _ = unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, None, zmm_code, 64) };
    crate::emu::avx512::avx512_restore(saved_zmm);
    assert_eq!(cpu.rip, zmm_ip + 256);
    assert_eq!(cpu.xmm[3], u128::from_le_bytes(unsafe { core::mem::transmute::<[u32; 4], [u8; 16]>([1, 2, 3, 4]) }));
    assert_eq!(cpu.ymm_hi[3], u128::from_le_bytes(unsafe { core::mem::transmute::<[u32; 4], [u8; 16]>([5, 6, 7, 8]) }));

    // 2) Self-loop without 256-bit writes redirects its backedge past entry `XBUD[2:0]` guards.
    let loop_ip = assemble_probe(|a, ip| {
        let mut lbl = a.create_label();
        a.set_label(&mut lbl).unwrap();
        a.vpaddd(xmm0, xmm0, xmm1).unwrap();
        a.dec(ecx).unwrap();
        a.jnz(lbl).unwrap();
        a.jmp(ip + 256).unwrap();
    });
    let loop_words = unsafe { test_translate_live_words(loop_ip, &mut *blocks) }.unwrap();
    let has_backedge_past_entry = loop_words.iter().enumerate().any(|(i, &w)| {
        let rel = if (w & 0xfe00_0000) == 0x5400_0000 {
            Some((((w >> 5) & 0x7_ffff) as i32) << 13 >> 13)
        } else if (w & 0x7e00_0000) == 0x3400_0000 {
            Some((((w >> 5) & 0x7_ffff) as i32) << 13 >> 13)
        } else if (w & 0x7e00_0000) == 0x3600_0000 {
            Some((((w >> 5) & 0x3fff) as i32) << 18 >> 18)
        } else if (w & 0xfc00_0000) == 0x1400_0000 {
            Some(((w & 0x3ff_ffff) as i32) << 6 >> 6)
        } else {
            None
        };
        rel.is_some_and(|r| r < 0 && (i as i32 + r) > 0)
    });
    assert!(has_backedge_past_entry, "expected self-loop backedge past entry guard");
    let loop_code = unsafe { cache.compile_single_for_verify(loop_ip, &mut *blocks) }.unwrap();
    let mut cpu = Cpu::new_zeroed();
    cpu.rip = loop_ip;
    cpu.gpr[1] = 5;
    cpu.xmm[1] = 1;
    cpu.ymm_hi[0] = !0;
    cpu.ymm_hi[5] = 0xdead_beef;
    cpu.jx.ymm_dirty = 0xffff;
    let _ = unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, None, loop_code, 256) };
    assert_eq!(cpu.xmm[0], 5);
    assert_eq!(cpu.ymm_hi[0], 0);
    assert_eq!(cpu.ymm_hi[5], 0xdead_beef);
    assert_eq!(cpu.jx.ymm_dirty, 1 << 5);

    // 3) 256-bit `vpgatherdd` in a self-loop sets `ymm_dirty_written = true` so the second
    //    iteration does NOT skip the entry VEX-128 clear after iteration 1 dirties `ymm_hi[0]`.
    let gather_ip = assemble_probe(|a, ip| {
        let mut lbl = a.create_label();
        a.set_label(&mut lbl).unwrap();
        a.vpaddd(xmm0, xmm0, xmm1).unwrap();
        a.vpgatherdd_3(ymm0, dword_ptr(rcx + ymm4 * 4), ymm5).unwrap();
        a.dec(edx).unwrap();
        a.jnz(lbl).unwrap();
        a.jmp(ip + 256).unwrap();
    });
    let gather_code = unsafe { cache.compile_single_for_verify(gather_ip, &mut *blocks) }.unwrap();
    let idx_lo: [u32; 4] = [0, 1, 2, 3];
    let idx_hi: [u32; 4] = [4, 5, 6, 7];
    let mut run_gather = |iters: u64| {
        let mut c = Cpu::new_zeroed();
        c.rip = gather_ip;
        c.gpr[1] = src_u32.as_ptr() as u64;
        c.gpr[2] = iters;
        c.xmm[4] = u128::from_le_bytes(unsafe { core::mem::transmute(idx_lo) });
        c.ymm_hi[4] = u128::from_le_bytes(unsafe { core::mem::transmute(idx_hi) });
        c.xmm[5] = !0;
        c.ymm_hi[5] = !0;
        c.jx.ymm_dirty = (1 << 4) | (1 << 5);
        unsafe { cache.run_code_for_verify(&mut c, &mut *blocks, None, gather_code, 256) };
        c
    };
    let c1 = run_gather(1);
    assert_eq!(c1.ymm_hi[0], u128::from_le_bytes(unsafe { core::mem::transmute::<[u32; 4], [u8; 16]>([5, 6, 7, 8]) }));
    let c2 = run_gather(2);
    assert_eq!(c2.ymm_hi[0], 0, "vpgatherdd loop must not skip entry v128 clear");

    // 4) `clear_ymm_hi` early-exits without touching `ymm_dirty` or lanes when disjoint bits are set,
    //    and clears only overlapping bits when both the written and another lane are dirty.
    let v128_ip = assemble_probe(|a, ip| {
        a.vpaddd(xmm0, xmm0, xmm1).unwrap();
        a.jmp(ip + 256).unwrap();
    });
    let v128_code = unsafe { cache.compile_single_for_verify(v128_ip, &mut *blocks) }.unwrap();
    let mut c = Cpu::new_zeroed();
    c.rip = v128_ip;
    c.ymm_hi[0] = 0;
    c.ymm_hi[7] = 0x1122;
    unsafe { cache.run_code_for_verify(&mut c, &mut *blocks, None, v128_code, 64) };
    assert_eq!((c.jx.ymm_dirty, c.ymm_hi[0], c.ymm_hi[7]), (1 << 7, 0, 0x1122));
    c.rip = v128_ip;
    c.ymm_hi[0] = 0x3344;
    unsafe { cache.run_code_for_verify(&mut c, &mut *blocks, None, v128_code, 64) };
    assert_eq!((c.jx.ymm_dirty, c.ymm_hi[0], c.ymm_hi[7]), (1 << 7, 0, 0x1122));

    test_set_knobs(TestKnobs::NONE);
}

#[test]
fn vec_store_tso_vint_rm_vshift_imm_and_commutative_xa() {
    let knobs = TestKnobs {
        xmmreg: Some(true),
        xmm_pin: Some(true),
        hw_range: Some(true),
        backend: Some(OPT_SHUFFLE),
        ..TestKnobs::NONE
    };
    test_set_knobs(knobs);
    mem::TEST_TSO_VEC.with(|v| v.set(Some(true)));
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());

    // 1) Aligned + unaligned 128-bit (`vmovdqu`), 128-bit (`vmovntdq`), and 256-bit (`vmovdqu ymm`)
    //    stores preserve NZCV flags across `try_emit_vec_store_tso` and its cold unaligned path.
    let st_ip = assemble_probe(|a, ip| {
        a.cmp(r9, r10).unwrap();
        a.vmovdqu(xmmword_ptr(rcx), xmm0).unwrap();
        a.vmovdqu(ymmword_ptr(rdx), ymm1).unwrap();
        a.vmovntdq(xmmword_ptr(r8), xmm2).unwrap();
        a.setl(al).unwrap();
        a.setz(ah).unwrap();
        a.setb(r11b).unwrap();
        a.jmp(ip + 256).unwrap();
    });
    let st_code = unsafe { cache.compile_single_for_verify(st_ip, &mut *blocks) }.unwrap();
    #[repr(align(16))]
    struct Aligned16([u8; 64]);
    let v0 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128;
    let v1_lo = 0x1111_2222_3333_4444_5555_6666_7777_8888u128;
    let v1_hi = 0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0001u128;
    let v2 = 0xa5a5_5a5a_c3c3_3c3c_0f0f_f0f0_1234_5678u128;
    for off in 0..16usize {
        for &(lhs, rhs) in &[(1i64, 2i64), (5, 5), (9, 3), (-2, 1)] {
            let mut b0 = [0xeeu8; 64];
            let mut b1 = [0xeeu8; 96];
            let mut b2 = Aligned16([0xeeu8; 64]);
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = st_ip;
            cpu.gpr[1] = unsafe { b0.as_mut_ptr().add(off) as u64 };
            cpu.gpr[2] = unsafe { b1.as_mut_ptr().add(off) as u64 };
            cpu.gpr[8] = unsafe { b2.0.as_mut_ptr().add((off & 1) * 16) as u64 };
            cpu.gpr[9] = lhs as u64;
            cpu.gpr[10] = rhs as u64;
            cpu.xmm[0] = v0;
            cpu.xmm[1] = v1_lo;
            cpu.ymm_hi[1] = v1_hi;
            cpu.xmm[2] = v2;
            cpu.jx.ymm_dirty = 1 << 1;
            unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, None, st_code, 64) };
            assert_eq!(&b0[off..off + 16], &v0.to_le_bytes(), "vmovdqu128 off={off}");
            assert_eq!(&b1[off..off + 16], &v1_lo.to_le_bytes(), "vmovdqu256 lo off={off}");
            assert_eq!(&b1[off + 16..off + 32], &v1_hi.to_le_bytes(), "vmovdqu256 hi off={off}");
            let nt_off = (off & 1) * 16;
            assert_eq!(&b2.0[nt_off..nt_off + 16], &v2.to_le_bytes(), "vmovntdq off={off}");
            assert_eq!(cpu.gpr[0] & 0xff, u64::from(lhs < rhs), "SF!=OF off={off}");
            assert_eq!((cpu.gpr[0] >> 8) & 0xff, u64::from(lhs == rhs), "ZF off={off}");
            assert_eq!(cpu.gpr[11] & 0xff, u64::from((lhs as u64) < (rhs as u64)), "CF off={off}");
        }
    }

    // 2) `x_vint_rm`, `x_vshift_imm` (0 / mid / >= ebits), and commutative `[rcx+rdx]`/`[rdx+rcx]`.
    let mem_data: [u32; 8] = [10, 20, 30, 40, 50, 60, 70, 80];
    for imm in [0i32, 1, 7, 15, 16, 31, 32, 64] {
        let alu_ip = assemble_probe(|a, ip| {
            a.vpaddd(xmm0, xmm1, xmmword_ptr(rcx + rdx)).unwrap();
            a.vpaddd(ymm2, ymm3, ymmword_ptr(rdx + rcx)).unwrap();
            a.vpslld(ymm4, ymm2, imm).unwrap();
            a.vpsrld(ymm5, ymm2, imm).unwrap();
            a.vpsrad(ymm6, ymm2, imm).unwrap();
            a.vpsrldq(xmm7, xmm0, imm).unwrap();
            a.vpslldq(xmm8, xmm0, imm).unwrap();
            a.jmp(ip + 256).unwrap();
        });
        let alu_code = unsafe { cache.compile_single_for_verify(alu_ip, &mut *blocks) }.unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = alu_ip;
        cpu.gpr[1] = mem_data.as_ptr() as u64;
        cpu.gpr[2] = 0;
        let a_lo: [u32; 4] = [1, 2, 0xffff_fff0, 4];
        let a_hi: [u32; 4] = [0x8000_0000, 6, 7, 0xffff_ff00];
        cpu.xmm[1] = u128::from_le_bytes(unsafe { core::mem::transmute(a_lo) });
        cpu.xmm[3] = cpu.xmm[1];
        cpu.ymm_hi[3] = u128::from_le_bytes(unsafe { core::mem::transmute(a_hi) });
        cpu.ymm_hi[0] = !0;
        cpu.ymm_hi[7] = !0;
        cpu.jx.ymm_dirty = (1 << 0) | (1 << 3) | (1 << 7);
        unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, None, alu_code, 64) };
        let sum_lo: [u32; 4] = core::array::from_fn(|i| a_lo[i].wrapping_add(mem_data[i]));
        let sum_hi: [u32; 4] = core::array::from_fn(|i| a_hi[i].wrapping_add(mem_data[i + 4]));
        let pack = |v: [u32; 4]| u128::from_le_bytes(unsafe { core::mem::transmute(v) });
        assert_eq!(cpu.xmm[0], pack(sum_lo));
        assert_eq!(cpu.ymm_hi[0], 0);
        assert_eq!((cpu.xmm[2], cpu.ymm_hi[2]), (pack(sum_lo), pack(sum_hi)));
        let ic = imm as u32;
        let shl = |v: [u32; 4]| pack(v.map(|x| if ic >= 32 { 0 } else { x << ic }));
        let shr = |v: [u32; 4]| pack(v.map(|x| if ic >= 32 { 0 } else { x >> ic }));
        let sar = |v: [u32; 4]| pack(v.map(|x| ((x as i32) >> ic.min(31)) as u32));
        assert_eq!((cpu.xmm[4], cpu.ymm_hi[4]), (shl(sum_lo), shl(sum_hi)), "vpslld imm={imm}");
        assert_eq!((cpu.xmm[5], cpu.ymm_hi[5]), (shr(sum_lo), shr(sum_hi)), "vpsrld imm={imm}");
        assert_eq!((cpu.xmm[6], cpu.ymm_hi[6]), (sar(sum_lo), sar(sum_hi)), "vpsrad imm={imm}");
        let s0 = pack(sum_lo);
        let exp_rl = if ic >= 16 { 0 } else { s0 >> (ic * 8) };
        let exp_ll = if ic >= 16 { 0 } else { s0 << (ic * 8) };
        assert_eq!((cpu.xmm[7], cpu.ymm_hi[7]), (exp_rl, 0), "vpsrldq imm={imm}");
        assert_eq!(cpu.xmm[8], exp_ll, "vpslldq imm={imm}");
    }

    mem::TEST_TSO_VEC.with(|v| v.set(None));
    test_set_knobs(TestKnobs::NONE);
}
