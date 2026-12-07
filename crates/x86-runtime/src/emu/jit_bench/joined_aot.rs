//! Exercise joined regions through independent native entries. Keep the
//! baseline and optimized batches alive together so the guest addresses,
//! initial bytes and side-exit routes are identical for every comparison.

use super::*;

struct Pair {
    base: u64,
    baseline: aot::VerifyAotBatch,
    optimized: aot::VerifyAotBatch,
}

impl Pair {
    fn build(code: &[u8], entries: &[usize], counts: [usize; 2], light: bool, lazy: bool) -> Self {
        let ptr = arena_alloc(0x1000, 64);
        assert!(code.len() <= 0x1000);
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len()) };
        let base = ptr as u64;
        let ips: Vec<_> = entries.iter().map(|&i| base + i as u64).collect();
        let text = [(ptr as usize, ptr as usize + 0x1000)];
        let build = |enabled| {
            jit::test_set_knobs(jit::TestKnobs {
                aot_opt: Some(enabled),
                budget_be: Some(true),
                budget_light: Some(light),
                flaglazy: Some(lazy),
                last_bits: Some(true),
                memchk: Some(15),
                hw_range: Some(false),
                ..KNOBS_DEFAULT
            });
            let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
            jit::test_set_knobs(KNOBS_DEFAULT);
            assert_eq!(
                batch.guest_count(base),
                Some(counts[usize::from(enabled)]),
                "{code:x?}"
            );
            unsafe { batch.apply_intra_links() };
            batch
        };
        Self {
            base,
            baseline: build(false),
            optimized: build(true),
        }
    }

    fn check(&self, bc: &mut BlockCache, cache: &mut jit::JitCache, cpu: &Cpu, budget: i64) -> Cpu {
        let mut run = |batch: &aot::VerifyAotBatch| {
            let (enter, code) = batch.block_entry(cpu.rip).unwrap();
            let mut copy = cpu.clone();
            let exit =
                unsafe { cache.run_code_for_verify(&mut copy, bc, Some(enter), code, budget) };
            (exit, copy)
        };
        let (control, expected) = run(&self.baseline);
        let (actual, result) = run(&self.optimized);
        assert_eq!(
            actual,
            control,
            "entry={:#x}, budget={budget}",
            cpu.rip - self.base
        );
        assert_eq!(result.rip, expected.rip);
        assert_eq!(result.gpr, expected.gpr);
        assert_eq!(result.rflags(), expected.rflags());
        assert_eq!(result.pfv, expected.pfv);
        assert_eq!(result.last_bits, expected.last_bits);
        result
    }
}

#[test]
fn frame_adjustments_keep_stack_aliases_flags_and_the_successors_guard() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let mut bytes = [0u8; 32];
    for (adjust, delta) in [
        (&[0x48, 0x83, 0xec, 40][..], -40i64), // sub rsp,40
        (&[0x48, 0x83, 0xc4, 24], 24),         // add rsp,24
        (&[0x48, 0x83, 0xec, 3], -3),          // sub rsp,3
        (&[0x48, 0x8d, 0x64, 0x24, 0xf8], -8), // lea rsp,[rsp-8]
    ] {
        let mut code = vec![
            0x49, 0x89, 0xe1, // mov r9,rsp
            0x83, 0xc2, 17, // add edx,17
            0xeb, 1, 0xcc, // jmp adjust
        ];
        let middle = code.len();
        code.extend_from_slice(adjust);
        code.extend([0xeb, 1, 0xcc]);
        let tail = code.len();
        code.extend([
            0x45, 0x8b, 0x01, // mov r8d,[r9]
            0x41, 0x83, 0xf8, 1, // cmp r8d,1
            0x74, 1, 0xcc, 0xcc,
        ]);
        let entries = [0, middle, tail];
        for light in [false, true] {
            for lazy in [false, true] {
                let pair = Pair::build(&code, &entries, [3, 8], light, lazy);
                for offset in entries {
                    for skew in [None, Some(0), Some(1), Some(15)] {
                        for value in [0, 1] {
                            bytes.fill(0);
                            let saved = if let Some(i) = skew {
                                bytes[i] = value;
                                bytes.as_ptr() as u64 + i as u64
                            } else {
                                3
                            };
                            let mut cpu = Cpu::new_zeroed();
                            cpu.rip = pair.base + offset as u64;
                            cpu.jx.lb_on = 1;
                            cpu.last_bits.fill(16);
                            cpu.gpr[2] = 0xffff_fff0;
                            cpu.gpr[4] = saved;
                            cpu.gpr[8] = u64::MAX;
                            cpu.gpr[9] = if offset == 0 { 7 } else { saved };
                            cpu.cf = true;
                            cpu.of = true;
                            let before = bytes;
                            for budget in 0..=9 {
                                let result = pair.check(&mut bc, &mut cache, &cpu, budget);
                                assert_eq!(&result.last_bits[3..8], &cpu.last_bits[3..8]);
                                let expected_sp = if offset == tail {
                                    saved
                                } else {
                                    saved.wrapping_add_signed(delta)
                                };
                                assert_eq!((result.gpr[4], result.gpr[9]), (expected_sp, saved));
                                if skew.is_none() {
                                    assert_eq!(result.rip, pair.base + tail as u64);
                                    assert_eq!(result.gpr[8], u64::MAX);
                                } else {
                                    assert_eq!(
                                        result.rip,
                                        pair.base + code.len() as u64 - 2 + u64::from(value)
                                    );
                                    assert_eq!(result.gpr[8], u64::from(value));
                                }
                                assert_eq!(bytes, before);
                            }
                        }
                    }
                }
            }
        }
    }
}
