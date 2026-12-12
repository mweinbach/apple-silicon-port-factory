//! Independent bit-by-bit model for BMI2. Include zero and all-one masks,
//! both operand widths, unaligned masks, overlapping operands and live flags.

use super::*;
use crate::emu::{aot, features, jit_tests::arena_alloc, simd_kernels};
use iced_x86::code_asm::*;

fn reference(input: u64, mask: u64, width: u32, extract: bool) -> u64 {
    let mut dense = 0;
    let mut result = 0;
    for bit in 0..width {
        if mask >> bit & 1 != 0 {
            let (from, to) = if extract { (bit, dense) } else { (dense, bit) };
            result |= (input >> from & 1) << to;
            dense += 1;
        }
    }
    result
}

fn probe() -> u64 {
    let ip = arena_alloc(512, 16);
    let mut a = CodeAssembler::new(64).unwrap();
    a.cmp(r8, r9).unwrap();
    a.pdep(rax, rcx, rbx).unwrap();
    a.pext(rdx, rcx, rbx).unwrap();
    a.pdep(r10, rcx, qword_ptr(rdi + 1)).unwrap();
    a.pext(r11, rcx, qword_ptr(rdi + 1)).unwrap();
    a.pdep(r12d, ecx, ebx).unwrap();
    a.pext(r13d, ecx, ebx).unwrap();
    a.pdep(r14d, ecx, dword_ptr(rdi + 1)).unwrap();
    a.pext(r15d, ecx, dword_ptr(rdi + 1)).unwrap();
    a.pdep(rbx, rcx, rbx).unwrap();
    a.pext(rcx, rcx, qword_ptr(rdi + 1)).unwrap();
    a.cmovb(rsi, r8).unwrap();
    a.jmp(ip as u64 + 256).unwrap();
    let bytes = a.assemble(ip as u64).unwrap();
    assert!(bytes.len() < 256);
    unsafe {
        core::ptr::write_bytes(ip, 0xcc, 512);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ip, bytes.len());
    }
    ip as u64
}

fn verify_projections() {
    let ip = probe();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let words = unsafe { test_translate_live_words(ip, &mut *blocks) }.unwrap();
    assert_eq!(
        words.iter().any(|word| word & 0xffe0_fc00 == 0x0ee0_e000),
        features::host().has(features::HostFeatures::PMULL)
    );
    let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
    let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
    let (enter, aot) = batch.block_entry(ip).unwrap();
    let mut seed = 0x43db_1ce5_724b_af13u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for i in 0..4096 {
        let src = match i & 15 {
            0 => 0,
            1 => u64::MAX,
            2 => 1 << (i / 16 % 64),
            _ => next(),
        };
        let mask = match i % 11 {
            0 => 0,
            1 => u64::MAX,
            2 => 1 << (i % 64),
            3 => (u64::MAX >> (i % 64)) << (i / 64 % 64),
            4 => 0xaaaa_aaaa_aaaa_aaaa,
            5 => next() & next() & next(),
            6 => next() | next() | next(),
            _ => next(),
        };
        let mut data = [0; 9];
        data[1..].copy_from_slice(&mask.to_le_bytes());
        let mut regs = [u64::MAX; 16];
        regs[1] = src;
        regs[3] = mask;
        regs[7] = data.as_ptr() as u64;
        let (left, right) = (next(), if i % 8 == 0 { 0 } else { next() });
        regs[8] = left;
        regs[9] = if i % 9 == 0 { left } else { right };
        let right = regs[9];
        let mut expected = regs;
        let diff = left.wrapping_sub(right);
        if left < right {
            expected[6] = left;
        }
        for (width, extract, dst) in [
            (64, false, &[0, 3, 10][..]),
            (64, true, &[1, 2, 11]),
            (32, false, &[12, 14]),
            (32, true, &[13, 15]),
        ] {
            let value = reference(src, mask, width, extract);
            let limit = u64::MAX >> (64 - width);
            assert_eq!(
                simd_kernels::bit_permute(src & limit, mask & limit, extract),
                value
            );
            for &j in dst {
                expected[j] = value;
            }
        }
        for (stub, code) in [(None, jit), (Some(enter), aot)] {
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = ip;
            cpu.gpr = regs;
            cpu.xmm = core::array::from_fn(|j| u128::MAX - j as u128);
            cpu.ymm_hi = core::array::from_fn(|j| (j as u128) << 95);
            let vectors = (cpu.xmm, cpu.ymm_hi);
            unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, stub, code, 32) };
            assert_eq!(cpu.rip, ip + 256);
            assert_eq!(
                cpu.gpr, expected,
                "src={src:#x} mask={mask:#x} stub={stub:?}"
            );
            assert_eq!((cpu.xmm, cpu.ymm_hi), vectors);
            assert_eq!(cpu.cf, left < right);
            assert_eq!(cpu.sf, diff >> 63 != 0);
            assert_eq!(cpu.zf, diff == 0);
            assert_eq!(cpu.pf(), (diff as u8).count_ones() % 2 == 0);
            assert_eq!(cpu.of, ((left ^ right) & (left ^ diff)) >> 63 != 0);
        }
    }
}

#[test]
fn bit_permute_jit_aot_and_fast_match_independent_projection() {
    verify_projections();
    features::without_features(features::HostFeatures::PMULL, verify_projections);
}
