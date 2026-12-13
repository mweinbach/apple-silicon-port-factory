//! Exercise ordered guest memory with signed-code alignment checks enabled.
use super::*;
use crate::emu::{aot, jit_tests::arena_alloc};
use iced_x86::code_asm::*;

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        test_set_knobs(TestKnobs::NONE);
    }
}

fn signed_policy() -> Reset {
    test_set_knobs(TestKnobs {
        aot_opt: Some(true),
        hw_range: Some(true),
        lse2_trap: Some(false),
        backend: Some(OPT_ATOMIC),
        ..TestKnobs::NONE
    });
    Reset
}

fn program(mut a: CodeAssembler) -> u64 {
    let buf = arena_alloc(512, 16);
    let ip = buf as u64;
    a.jmp(ip + 256).unwrap();
    let bytes = a.assemble(ip).unwrap();
    assert!(bytes.len() < 256);
    // SAFETY: Both the code and its exit are in this private allocation.
    unsafe {
        core::ptr::write_bytes(buf, 0xcc, 512);
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    ip
}

#[test]
fn fixed_rep_preserves_progress_overlap_and_live_flags() {
    let _reset = signed_policy();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let mut data = [0u8; 768];
    let base = data.as_mut_ptr() as u64;
    let aligned = (base.next_multiple_of(16) - base) as usize;
    for width in [2usize, 4, 8] {
        for copy in [false, true] {
            for (count, partial) in [
                (0, false),
                (1, false),
                (3, false),
                (8, false),
                (16, false),
                (17, false),
                (5, true),
            ] {
                let mut a = CodeAssembler::new(64).unwrap();
                if partial {
                    a.mov(ecx, 8u32).unwrap();
                    a.mov(cl, count as u32).unwrap();
                } else if count % 2 == 0 {
                    a.mov(ecx, count as u32).unwrap();
                } else {
                    a.mov(rcx, count as u64).unwrap();
                }
                match (copy, width) {
                    (true, 2) => a.rep().movsw(),
                    (true, 4) => a.rep().movsd(),
                    (true, 8) => a.rep().movsq(),
                    (false, 2) => a.rep().stosw(),
                    (false, 4) => a.rep().stosd(),
                    (false, 8) => a.rep().stosq(),
                    _ => unreachable!(),
                }
                .unwrap();
                let ip = program(a);
                // SAFETY: The program and memory operands stay live for both runs.
                let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
                let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
                let (enter, aot) = batch.block_entry(ip).unwrap();
                // The dynamic alignment guard also retains one checked store.
                let stores = batch
                    .hot_words(ip)
                    .iter()
                    .filter(|&&word| word & 0x3fff_fc00 == 0x089f_fc00)
                    .count();
                let expanded = (1..=16).contains(&count) && !partial;
                assert_eq!(stores, 1 + if expanded { count } else { 1 });
                for backwards in [false, true] {
                    let s0 = 192 + aligned;
                    let overlap = if backwards { s0 - width } else { s0 + width };
                    for (src, dst) in [
                        (s0, 512 + aligned),
                        (s0, overlap),
                        (s0 + 15, 511 + aligned),
                        (s0, s0 + 1),
                    ] {
                        let mut cpu = Cpu::new_zeroed();
                        cpu.rip = ip;
                        cpu.set_rflags(if backwards { 0xec7 } else { 0x243 });
                        cpu.gpr[0] = 0xf018_8251_7cb3_001a;
                        cpu.gpr[1] = u64::MAX;
                        cpu.gpr[6] = if count == 0 { 0 } else { base + src as u64 };
                        cpu.gpr[7] = if count == 0 { 0 } else { base + dst as u64 };
                        let init: [u8; 768] = core::array::from_fn(|i| (i * 63 + i / 13) as u8);
                        let mut want = init;
                        let mut regs = cpu.gpr;
                        regs[1] = 0;
                        let advance = |p: usize| if backwards { p - width } else { p + width };
                        let (mut s, mut d) = (src, dst);
                        for _ in 0..count {
                            if copy {
                                want.copy_within(s..s + width, d);
                                s = advance(s);
                                regs[6] = base + s as u64;
                            } else {
                                want[d..d + width].copy_from_slice(&regs[0].to_le_bytes()[..width]);
                            }
                            d = advance(d);
                            regs[7] = base + d as u64;
                        }
                        for (stub, code) in [(None, jit), (Some(enter), aot)] {
                            data = init;
                            let mut got = cpu.clone();
                            // SAFETY: Each iteration accesses one in-bounds element.
                            // A zero count deliberately supplies null pointers.
                            unsafe {
                                cache.run_code_for_verify(&mut got, &mut *blocks, stub, code, 64)
                            };
                            assert_eq!(got.rip, ip + 256);
                            assert_eq!(got.gpr, regs);
                            assert_eq!(got.rflags(), cpu.rflags());
                            assert_eq!(data, want);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn xchg_fences_split_stores_and_returns_the_old_value() {
    let _reset = signed_policy();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let mut data = [0u8; 64];
    let base = data.as_mut_ptr() as u64;
    for width in [1usize, 2, 4, 8] {
        let mut a = CodeAssembler::new(64).unwrap();
        match width {
            1 => a.xchg(byte_ptr(rcx), dl),
            2 => a.xchg(word_ptr(rcx), dx),
            4 => a.xchg(dword_ptr(rcx), edx),
            8 => a.xchg(qword_ptr(rcx), rdx),
            _ => unreachable!(),
        }
        .unwrap();
        let ip = program(a);
        // SAFETY: The guest code and its exit remain in the test arena.
        let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
        let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
        let (enter, aot) = batch.block_entry(ip).unwrap();
        const DMB_ISH: u32 = 0xd503_3bbf;
        let hot = batch.hot_words(ip);
        let swap = hot
            .iter()
            .copied()
            .find(|w| w & 0x3fe0_fc00 == 0x38e0_8000)
            .expect("SWPAL");
        assert_ne!(swap & 31, 31, "writing ZR suppresses acquire");
        assert_eq!(swap >> 30, width.trailing_zeros());
        assert!(!hot.contains(&DMB_ISH));
        assert_eq!(batch.cold_words(ip).contains(&DMB_ISH), width > 1);
        for offset in 0..16 {
            let start = (base.next_multiple_of(16) - base) as usize + offset;
            let old = 0xbed0_a842_73ef_9abc_u64;
            let new = 0x3127_5293_e410_da62_u64;
            let mut want = [0x37; 64];
            want[start..start + width].copy_from_slice(&new.to_le_bytes()[..width]);
            for (stub, code) in [(None, jit), (Some(enter), aot)] {
                data.fill(0x37);
                data[start..start + width].copy_from_slice(&old.to_le_bytes()[..width]);
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = ip;
                cpu.gpr[1] = base + start as u64;
                cpu.gpr[2] = new;
                cpu.set_rflags(if offset % 2 == 0 { 0xec7 } else { 0x202 });
                let flags = cpu.rflags();
                let mut regs = cpu.gpr;
                let mask = u64::MAX >> (64 - width * 8);
                regs[2] = (old & mask) | if width < 4 { new & !mask } else { 0 };
                // SAFETY: This entire possibly unaligned operand is in data.
                unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, stub, code, 16) };
                assert_eq!(cpu.rip, ip + 256);
                assert_eq!(cpu.gpr, regs);
                assert_eq!(cpu.rflags(), flags);
                assert_eq!(data, want);
            }
        }
    }
}

#[test]
fn paired_rep_preserves_order_progress_and_comparison_flags() {
    use crate::emu::features::{host, HostFeatures};
    let _reset = signed_policy();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let mut data = vec![0u8; 24576];
    let base = data.as_mut_ptr() as u64;
    let aligned = (base.next_multiple_of(16) - base) as usize;
    let init: Vec<_> = (0..data.len()).map(|i| (i * 73 + i / 17) as u8).collect();
    for width in [1usize, 2, 4, 8] {
        for copy in [false, true] {
            for bytes in [64usize, 256, 256 + width, 272, 768, 4096] {
                let count = bytes / width;
                let mut a = CodeAssembler::new(64).unwrap();
                a.mov(ecx, count as u32).unwrap();
                a.cmp(r10d, r11d).unwrap();
                match (copy, width) {
                    (true, 1) => a.rep().movsb(),
                    (true, 2) => a.rep().movsw(),
                    (true, 4) => a.rep().movsd(),
                    (true, 8) => a.rep().movsq(),
                    (false, 1) => a.rep().stosb(),
                    (false, 2) => a.rep().stosw(),
                    (false, 4) => a.rep().stosd(),
                    (false, 8) => a.rep().stosq(),
                    _ => unreachable!(),
                }
                .unwrap();
                a.setb(r12b).unwrap();
                a.sete(r13b).unwrap();
                let ip = program(a);
                // SAFETY: Both code and memory remain live through both runs.
                let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
                let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
                let (enter, aot) = batch.block_entry(ip).unwrap();
                let paired = host().has(HostFeatures::LSE2) && count > 16 && bytes % 16 == 0;
                let words = batch.hot_words(ip);
                let stp = 0xa900_0000 | T1 << 10 | g(7) << 5 | T0;
                let ldp = 0xa940_0000 | T1 << 10 | g(6) << 5 | T0;
                let pairs = if !paired {
                    0
                } else if bytes % 256 == 0 {
                    16
                } else {
                    1
                };
                assert_eq!(words.iter().filter(|&&w| w == stp).count(), pairs);
                assert_eq!(
                    words.iter().filter(|&&w| w == ldp).count(),
                    if copy { pairs } else { 0 }
                );
                for (i, &word) in words.iter().enumerate() {
                    if word == stp {
                        assert_eq!(words[i - 1], 0xd503_3bbf); // DMB ISH
                        if copy {
                            assert_eq!(words[i - 2], ldp);
                        }
                    }
                }
                for backwards in [false, true] {
                    let src = 8192 + aligned;
                    let other = 16384 + aligned;
                    for (s0, d0) in [
                        (src, other),
                        (other, src),
                        (src, src + bytes),
                        (src, src + 16),
                        (src, src - 16),
                        (src, src + width),
                        (src, src),
                        (src + 1, other),
                        (src, other - 1),
                    ] {
                        let mut cpu = Cpu::new_zeroed();
                        cpu.rip = ip;
                        cpu.set_rflags(if backwards { 0xec7 } else { 0x202 });
                        cpu.gpr[0] = 0xfc83_c59d_c648_2419;
                        cpu.gpr[6] = base + s0 as u64;
                        cpu.gpr[7] = base + d0 as u64;
                        cpu.gpr[10] = (d0 >= s0) as u64;
                        cpu.gpr[11] = 1;
                        let mut expected = cpu.gpr;
                        expected[12] = 1 - expected[10];
                        expected[13] = expected[10];
                        let mut want = init.clone();
                        let mut dst = d0;
                        let mut src = s0;
                        let step = |i: usize| if backwards { i - width } else { i + width };
                        for _ in 0..count {
                            if copy {
                                want.copy_within(src..src + width, dst);
                                src = step(src);
                                expected[6] = base + src as u64;
                            } else {
                                want[dst..dst + width]
                                    .copy_from_slice(&expected[0].to_le_bytes()[..width]);
                            }
                            dst = step(dst);
                            expected[7] = base + dst as u64;
                        }
                        for (stub, code) in [(None, jit), (Some(enter), aot)] {
                            data.copy_from_slice(&init);
                            let mut got = cpu.clone();
                            // SAFETY: The test allocation covers all touched bytes.
                            unsafe {
                                cache.run_code_for_verify(&mut got, &mut *blocks, stub, code, 64)
                            };
                            assert_eq!(got.rip, ip + 256);
                            assert_eq!(got.gpr, expected);
                            assert_eq!(got.df, backwards);
                            assert!(data == want, "width={width}, count={count}, copy={copy}, src={s0}, dst={d0}, df={backwards}");
                        }
                    }
                }
            }
        }
    }
}

mod runs;
