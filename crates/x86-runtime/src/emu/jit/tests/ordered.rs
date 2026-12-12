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
