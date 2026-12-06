//! Exhaustive immediates, independent little-endian lane model and native execution.

use super::*;
use crate::emu::{aot, jit_tests::arena_alloc};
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
