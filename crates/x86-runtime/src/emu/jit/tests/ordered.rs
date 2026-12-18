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

#[test]
fn returning_lse_amos_and_cmpxchg_fence_only_cold_paths() {
    const DMB_ISH: u32 = 0xd503_3bbf;
    let _reset = signed_policy();
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());

    // Returning LSE AMOs (LOCK XADD/ADD/SUB/AND/OR/XOR/INC/DEC/NOT/BTS/BTR/BTC).
    let amo_builders: Vec<(&str, fn(&mut CodeAssembler))> = vec![
        ("xadd", |a| a.lock().xadd(dword_ptr(rcx), edx).unwrap()),
        ("add", |a| a.lock().add(dword_ptr(rcx), edx).unwrap()),
        ("sub", |a| a.lock().sub(dword_ptr(rcx), edx).unwrap()),
        ("and", |a| a.lock().and(dword_ptr(rcx), edx).unwrap()),
        ("or", |a| a.lock().or(dword_ptr(rcx), edx).unwrap()),
        ("xor", |a| a.lock().xor(dword_ptr(rcx), edx).unwrap()),
        ("inc", |a| a.lock().inc(dword_ptr(rcx)).unwrap()),
        ("dec", |a| a.lock().dec(dword_ptr(rcx)).unwrap()),
        ("not", |a| a.lock().not(dword_ptr(rcx)).unwrap()),
        ("bts", |a| a.lock().bts(dword_ptr(rcx), edx).unwrap()),
        ("btr", |a| a.lock().btr(dword_ptr(rcx), edx).unwrap()),
        ("btc", |a| a.lock().btc(dword_ptr(rcx), edx).unwrap()),
    ];
    for (name, build) in amo_builders {
        let mut a = CodeAssembler::new(64).unwrap();
        build(&mut a);
        let ip = program(a);
        // SAFETY: The guest code and its exit remain in the test arena.
        let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
        let hot = batch.hot_words(ip);
        let cold = batch.cold_words(ip);
        assert!(!hot.contains(&DMB_ISH), "{name}: hot path kept redundant DMB ISH");
        assert!(cold.contains(&DMB_ISH), "{name}: split-lock cold path missing DMB ISH");
        let lse = hot
            .iter()
            .copied()
            .find(|&w| w & 0x3fe0_8c00 == 0x38e0_0000)
            .unwrap_or_else(|| panic!("{name}: missing acquire-release LSE AMO"));
        assert_ne!(lse & 31, 31, "{name}: writing ZR suppresses acquire");
    }

    // LOCK CMPXCHG (32/64-bit, live and dead flags): with `last_bits=false`
    // (production default), hot path has 0 DMB ISH and cold path carries fences
    // for both split-lock and failed CASAL.
    test_set_knobs(TestKnobs {
        aot_opt: Some(true),
        hw_range: Some(true),
        lse2_trap: Some(false),
        backend: Some(OPT_ATOMIC),
        last_bits: Some(false),
        ..TestKnobs::NONE
    });
    let mut data = [0u8; 64];
    let base = data.as_mut_ptr() as u64;
    for wide in [false, true] {
        for live_flags in [false, true] {
            let mut a = CodeAssembler::new(64).unwrap();
            if wide {
                a.lock().cmpxchg(qword_ptr(rcx), rdx).unwrap();
            } else {
                a.lock().cmpxchg(dword_ptr(rcx), edx).unwrap();
            }
            if live_flags {
                a.sete(r8b).unwrap();
            }
            let ip = program(a);
            // SAFETY: The guest code and memory remain live through all runs.
            let jit = unsafe { cache.compile_single_for_verify(ip, &mut *blocks) }.unwrap();
            let batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.unwrap();
            let (enter, aot) = batch.block_entry(ip).unwrap();
            assert!(!batch.hot_words(ip).contains(&DMB_ISH));
            assert_eq!(
                batch.cold_words(ip).iter().filter(|&&w| w == DMB_ISH).count(),
                2,
                "expected split-lock and failed-CASAL cold fences (wide={wide}, live_flags={live_flags})"
            );
            let width = if wide { 8 } else { 4 };
            for offset in [0usize, 14] {
                for matched in [true, false] {
                    let start = (base.next_multiple_of(16) - base) as usize + offset;
                    let init_rax = 0x1122_3344_aabb_ccdd_u64;
                    let mem_val = if matched { init_rax } else { 0x5566_7788_1234_5678_u64 };
                    let desired = 0x9988_7766_fedc_ba98_u64;
                    for (stub, code) in [(None, jit), (Some(enter), aot)] {
                        data.fill(0x2a);
                        data[start..start + width].copy_from_slice(&mem_val.to_le_bytes()[..width]);
                        let mut cpu = Cpu::new_zeroed();
                        cpu.rip = ip;
                        cpu.gpr[0] = init_rax;
                        cpu.gpr[1] = base + start as u64;
                        cpu.gpr[2] = desired;
                        // SAFETY: Operand lies strictly inside `data`.
                        unsafe { cache.run_code_for_verify(&mut cpu, &mut *blocks, stub, code, 16) };
                        let want_mem = if matched { desired } else { mem_val };
                        assert_eq!(&data[start..start + width], &want_mem.to_le_bytes()[..width]);
                        let want_rax = if matched {
                            init_rax
                        } else if wide {
                            mem_val
                        } else {
                            mem_val & 0xffff_ffff
                        };
                        assert_eq!(cpu.gpr[0], want_rax);
                        if live_flags {
                            assert_eq!(cpu.gpr[8] & 1, u64::from(matched));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn lse2_unaligned_rva_guards_only_recorded_block() {
    use crate::emu::features::{host, HostFeatures};
    if !host().has(HostFeatures::LSE2) || !host().has(HostFeatures::LRCPC2) {
        return;
    }
    test_set_knobs(TestKnobs {
        hw_range: Some(true),
        lse2_trap: Some(true),
        ..TestKnobs::NONE
    });
    let _reset = Reset;
    let build_load = || {
        let mut a = CodeAssembler::new(64).unwrap();
        a.mov(eax, dword_ptr(rcx + 8)).unwrap();
        program(a)
    };
    let ip_guard = build_load();
    let ip_fast = build_load();
    let lo = ip_guard.min(ip_fast) & !0xfff;
    let hi = (ip_guard.max(ip_fast) + 0x1000) & !0xfff;
    aot::test_register_lse2_unaligned(lo, hi - lo, &[(ip_guard - lo) as u32]);
    let mut blocks = Box::new(BlockCache::new());
    // SAFETY: Both blocks live in the test arena.
    let w_guard = unsafe { test_translate_live_words(ip_guard, &mut *blocks) }.unwrap();
    let w_fast = unsafe { test_translate_live_words(ip_fast, &mut *blocks) }.unwrap();
    aot::test_unregister_lse2_unaligned(lo);
    let is_cbnz = |w: u32| (w & 0x7f00_0000) == 0x3500_0000;
    let is_ldapur32 = |w: u32| (w & 0xffe0_0c00) == 0x9940_0000;
    assert!(w_guard.iter().copied().any(is_cbnz), "recorded block must emit alignment check");
    assert!(!w_fast.iter().copied().any(is_cbnz), "unrecorded block must omit alignment check");
    assert!(w_fast.iter().copied().any(is_ldapur32), "unrecorded block must emit ldapur");
}
