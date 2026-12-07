//! Exercise joined regions through independent native entries. Keep the
//! baseline and optimized batches alive together so the guest addresses,
//! initial bytes and side-exit routes are identical for every comparison.

use super::*;

struct Pair {
    base: u64,
    code: Vec<u8>,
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
            code: code.to_vec(),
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
        assert_eq!(
            (result.rflags(), result.pfv),
            (expected.rflags(), expected.pfv),
            "code={:x?} entry={:#x} exit={:#x} budget={budget} input={:x?}",
            self.code,
            cpu.rip - self.base,
            result.rip.wrapping_sub(self.base),
            cpu.gpr,
        );
        assert_eq!(result.last_bits, expected.last_bits);
        result
    }
}

#[test]
fn proved_edges_preserve_carry_parity_and_guard_state() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for body in [
        &[0x0f, 0xb6, 0xc1, 0xff, 0xc0, 0x75][..], // movzx eax,cl / inc eax / jnz
        &[0x31, 0xc0, 0xff, 0xc8, 0x78],           // xor eax,eax / dec eax / js
        &[0x39, 0xd2, 0xff, 0xc0, 0x73],           // cmp edx,edx / inc eax / jnc
        &[0x0f, 0xb6, 0xc1, 0xd1, 0xe0, 0x73],     // movzx eax,cl / shl eax,1 / jnc
        &[0x0f, 0xb6, 0xc1, 0xc1, 0xe8, 8, 0x74],  // movzx eax,cl / shr eax,8 / jz
        &[0x0f, 0xb6, 0xc1, 0xc1, 0xf8, 2, 0x79],  // movzx eax,cl / sar eax,2 / jns
        &[0xb8, 0, 0, 0, 0x80, 0xd1, 0xe8, 0x70],  // mov eax,0x80000000 / shr eax,1 / jo
        &[0x31, 0xc0, 0x85, 0xc0, 0x74],           // xor eax,eax / test eax,eax / jz
        &[0x31, 0xc0, 0x83, 0xf8, 0, 0x7a],        // xor eax,eax / cmp eax,0 / jp
        &[0xb8, 0x7f, 0, 0, 0, 0x3c, 0x7f, 0x7a],  // mov eax,127 / cmp al,127 / jp
        &[0xb8, 1, 0, 0, 0, 0xf7, 0xd8, 0x78],     // mov eax,1 / neg eax / js
        &[0xb8, 1, 0, 0, 0, 0xff, 0xc0, 0x7b],     // mov eax,1 / inc eax / jnp
    ] {
        for taken in [false, true] {
            let mut code = body.to_vec();
            if taken {
                code.extend([1, 0xcc]);
            } else {
                *code.last_mut().unwrap() ^= 1;
                code.push(10); // Invert the condition and fall through to the load.
            }
            let next = code.len();
            // The original flag producer is still observable before the
            // dynamic comparison if the load cannot complete.
            code.extend([0x45, 0x8b, 0x01, 0x41, 0x83, 0xf8, 1, 0x74, 1, 0xcc, 0xcc]);
            for light in [false, true] {
                for lazy in [false, true] {
                    let batch = Pair::build(&code, &[0, next], [3, 6], light, lazy);
                    for input in [2, 0, 1, 0x80, 255, 0x7fff_ffff, u64::MAX] {
                        let mut cpu = Cpu::new_zeroed();
                        cpu.jx.lb_on = 1;
                        cpu.last_bits.fill(16);
                        cpu.rip = batch.base;
                        cpu.gpr[0] = input;
                        cpu.gpr[1] = input;
                        cpu.gpr[8] = u64::MAX;
                        for carry in [false, true] {
                            cpu.cf = carry;
                            cpu.pfv = u8::from(!carry);
                            cpu.of = carry;
                            cpu.zf = carry;
                            for word in [None, Some(0u32), Some(1)] {
                                cpu.gpr[9] =
                                    word.as_ref().map_or(3, |v| core::ptr::from_ref(v) as u64);
                                for budget in 0..=7 {
                                    let out = batch.check(&mut bc, &mut cache, &cpu, budget);
                                    if let Some(value) = word {
                                        assert_eq!(
                                            out.rip,
                                            batch.base + code.len() as u64 - 2 + u64::from(value)
                                        );
                                        assert_eq!(out.gpr[8], u64::from(value));
                                    } else {
                                        assert_eq!(out.rip, batch.base + next as u64);
                                        assert_eq!(out.gpr[8], u64::MAX);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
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
