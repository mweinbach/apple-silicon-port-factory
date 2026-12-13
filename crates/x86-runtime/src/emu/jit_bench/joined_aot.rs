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
                "{code:x?} enabled={enabled} lazy={lazy} light={light}"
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

/// p taken skips a second conditional comparison. Both successors of q
/// and a distinct p exit overwrite flags before any read. Leave the exit
/// blocks unlinked so we can see the exact destination and remaining debit.
fn decision_bytes(head: &[u8], j1: u8, cmp: &[u8], j2: u8, exit: usize) -> (Vec<u8>, usize, usize) {
    let mut code = head.to_vec();
    code.extend([j1, (cmp.len() + 2 + 3 * exit) as u8]);
    let next = code.len();
    code.extend(cmp);
    code.extend([j2, 3]);
    let end = code.len();
    for _ in 0..3 {
        code.extend([0x39, 0xf6, 0xcc]); // cmp esi,esi / int3
    }
    (code, next, end)
}

#[test]
fn conditional_regions_keep_each_exit_and_charge_only_executed_slots() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let first = [0x83, 0xf9, 3]; // cmp ecx,3
    let inputs = [
        (0, 0),
        (3, 7),
        (3, 2),
        (0xffff_ffff, 7),
        (2, 8),
        (0x8000_0000, 0x8000_0000),
        (0x7fff_ffff, 0x7fff_ffff),
    ];
    for j in 0x70..=0x7f {
        for exit in 0..=2 {
            let (code, next, _) = decision_bytes(&first, j ^ 1, &[0x83, 0xfa, 7], j, exit);
            for light in [false, true] {
                for lazy in [false, true] {
                    let fused = light && exit != 2 && !matches!(j, 0x7a | 0x7b);
                    let pair = Pair::build(
                        &code,
                        &[0, next],
                        [2, if fused { 4 } else { 2 }],
                        light,
                        lazy,
                    );
                    assert_eq!(ccmp_count(&pair), usize::from(fused), "{code:x?}");
                    assert!(!pair.baseline.has_conditional_tail(pair.base));
                    assert_eq!(pair.optimized.has_conditional_tail(pair.base), fused);
                    assert!(!pair.optimized.has_conditional_tail(pair.base + next as u64));
                    for (left, right) in inputs {
                        let mut cpu = Cpu::new_zeroed();
                        cpu.jx.lb_on = 1;
                        cpu.last_bits.fill(8);
                        cpu.gpr[1] = left;
                        cpu.gpr[2] = right;
                        cpu.cf = true;
                        cpu.zf = true;
                        cpu.pfv = 0xa5;
                        for entry in [0, next] {
                            cpu.rip = pair.base + entry as u64;
                            for budget in [0, 1, 2, 3, 4, 100] {
                                pair.check(&mut bc, &mut cache, &cpu, budget);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn guarded_conditional_regions_refund_before_the_first_comparison() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    // mov ecx,r8d / mov eax,[r9] / cmp eax,ecx
    let (code, next, end) = decision_bytes(
        &[0x44, 0x89, 0xc1, 0x41, 0x8b, 0x01, 0x39, 0xc8],
        0x74,
        &[0x85, 0xd2],
        0x75,
        1,
    );
    for light in [false, true] {
        for lazy in [false, true] {
            let pair = Pair::build(
                &code,
                &[0, next],
                [4, if light { 6 } else { 4 }],
                light,
                lazy,
            );
            for input in [None, Some(1u32), Some(2u32)] {
                for right in [0, 1] {
                    let mut cpu = Cpu::new_zeroed();
                    cpu.jx.lb_on = 1;
                    cpu.last_bits.fill(8);
                    cpu.gpr[1] = u64::MAX;
                    cpu.gpr[2] = right;
                    cpu.gpr[8] = 1;
                    cpu.gpr[9] = input.as_ref().map_or(1, |v| core::ptr::from_ref(v) as u64);
                    cpu.rip = pair.base;
                    for budget in 0..=7 {
                        let out = pair.check(&mut bc, &mut cache, &cpu, budget);
                        let offset = match input {
                            None => 3,
                            Some(1) => end + 3,
                            _ => end + 3 * right as usize,
                        };
                        assert_eq!(out.rip, pair.base + offset as u64);
                    }
                }
            }
        }
    }
}

fn time_decision(
    pair: &Pair,
    label: &str,
    warm: i64,
    reps: i64,
    mut run: impl FnMut(&aot::VerifyAotBatch, i64) -> f64,
) {
    run(&pair.baseline, warm);
    run(&pair.optimized, warm);
    for sample in 0..10 {
        let (before, after) = if sample % 2 == 0 {
            (run(&pair.baseline, reps), run(&pair.optimized, reps))
        } else {
            let opt = run(&pair.optimized, reps);
            (run(&pair.baseline, reps), opt)
        };
        eprintln!("linked {label} AOT ns/iteration baseline={before:.3} region={after:.3}");
    }
}

/// An unsigned range check in a linked countdown. The two boundary values
/// each take one exit, the remaining values take the common path. Check
/// path lengths and the independently accumulated sum outside each timing.
#[test]
#[ignore = "release-mode linked AOT execution diagnostic"]
fn bench_linked_aot_decisions() {
    let code = [
        0x44, 0x39, 0xc1, 0x72, 14, // cmp ecx,r8d / jb skip
        0x44, 0x39, 0xc9, 0x77, 9, // cmp ecx,r9d / ja skip
        0x48, 0x01, 0xc8, // add rax,rcx
        0x83, 0xe9, 1, 0x75, 0xee, 0xcc, // sub ecx,1 / jne top / int3
        0x83, 0xe9, 1, 0x75, 0xe8, 0xcc, // skip: sub ecx,1 / jne top / int3
    ];
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let pair = Pair::build(&code, &[0, 5, 10, 19], [2, 4], true, true);
    assert_eq!(ccmp_count(&pair), 1);
    let run = |batch: &aot::VerifyAotBatch, n: i64| {
        let (enter, code) = batch.block_entry(pair.base).unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = pair.base;
        cpu.gpr[1] = n as u64;
        cpu.gpr[8] = 2;
        cpu.gpr[9] = n as u64 - 1;
        let begin = Instant::now();
        let (_, steps) = unsafe {
            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 7 * n + 100)
        };
        let ns = begin.elapsed().as_nanos() as f64;
        assert_eq!(cpu.rip, pair.base + 24);
        assert_eq!(cpu.gpr[0], (n * (n - 1) / 2 - 1) as u64);
        assert_eq!(cpu.gpr[1], 0);
        assert_eq!(steps, 3 * n - 2);
        ns / n as f64
    };
    time_decision(&pair, "decision", 4096, 10_000_000, run);
}

fn ccmp_count(pair: &Pair) -> usize {
    // ARM CCMP (both immediate and register, both operand widths).
    pair.optimized
        .hot_words(pair.base)
        .iter()
        .filter(|&&w| w & 0x7fe0_0410 == 0x7a40_0000)
        .count()
}

#[test]
fn conditional_compare_uses_only_dead_flags_and_representable_operands() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let head = [0x48, 0x39, 0xd9]; // cmp rcx,rbx
    for (cmp, eligible) in [
        (&[0x48, 0x39, 0xf2][..], true),  // cmp rdx,rsi
        (&[0x48, 0x83, 0xfa, 31], true),  // cmp rdx,31
        (&[0x48, 0x85, 0xd2], true),      // test rdx,rdx
        (&[0x48, 0x83, 0xfa, 32], false), // cmp rdx,32
        (&[0x48, 0x85, 0xf2], false),     // test rdx,rsi
        (&[0x66, 0x39, 0xf2], false),     // cmp dx,si
        (&[0x38, 0xca], false),           // cmp dl,cl
    ] {
        for j in 0x70..=0x7f {
            let (mut code, next, end) = decision_bytes(&head, 0x73, cmp, j, 1);
            for live in [false, true] {
                if live {
                    // Only q falls through to this flag reader. p still
                    // exits independently when its condition is true.
                    code[end..end + 2].copy_from_slice(&[0x11, 0xd0]); // adc eax,edx
                }
                let expected = eligible && !live && !matches!(j, 0x7a | 0x7b);
                let pair = Pair::build(
                    &code,
                    &[0, next],
                    [2, if expected { 4 } else { 2 }],
                    true,
                    true,
                );
                assert_eq!(ccmp_count(&pair), usize::from(expected), "{code:x?}");
                for n in [0, 1, 30, 31, 32, 0x8000_0000, 1 << 63, u64::MAX] {
                    for left in [0, u64::MAX] {
                        let mut cpu = Cpu::new_zeroed();
                        cpu.rip = pair.base;
                        cpu.gpr[1] = left;
                        cpu.gpr[2] = n;
                        cpu.gpr[3] = 0xff;
                        cpu.gpr[6] = n.rotate_right(1);
                        cpu.pfv = 0xde;
                        cpu.cf = true;
                        pair.check(&mut bc, &mut cache, &cpu, 3);
                    }
                }
            }
        }
    }
}

/// Use the same distribution of values for both images. The low and high
/// quarters take different exits and the middle half is accumulated.
#[test]
#[ignore = "release-mode linked AOT execution diagnostic"]
fn bench_linked_aot_mixed_decisions() {
    const LEN: usize = 8192;
    let mut seed = 0x76fe_43d1u32;
    let values: Vec<u32> = (0..LEN)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        })
        .collect();
    let lo = 1u32 << 30;
    let hi = 3 * lo - 1;
    let pass = values.iter().copied().filter(|v| (lo..=hi).contains(v));
    let count = pass.clone().count() as i64;
    let sum: u64 = pass.map(u64::from).sum();
    let code = [
        0x89, 0xca, // mov edx,ecx
        0x81, 0xe2, 0xff, 0x1f, 0, 0, // and edx,8191
        0x41, 0x8b, 0x1c, 0x90, // mov ebx,[r8+rdx*4]
        0x44, 0x39, 0xcb, 0x72, 14, // cmp ebx,r9d / jb skip
        0x44, 0x39, 0xd3, 0x77, 9, // cmp ebx,r10d / ja skip
        0x48, 0x01, 0xd8, // add rax,rbx
        0x83, 0xe9, 1, 0x75, 0xe2, 0xcc, // sub ecx,1 / jne top / int3
        0x83, 0xe9, 1, 0x75, 0xdc, 0xcc, // skip: sub ecx,1 / jne top / int3
    ];
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let pair = Pair::build(&code, &[0, 17, 22, 31], [5, 7], true, true);
    assert_eq!(ccmp_count(&pair), 1);
    let run = |batch: &aot::VerifyAotBatch, passes: i64| {
        let (enter, code) = batch.block_entry(pair.base).unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = pair.base;
        let n = passes * LEN as i64;
        cpu.gpr[1] = n as u64;
        cpu.gpr[8] = values.as_ptr() as u64;
        cpu.gpr[9] = lo as u64;
        cpu.gpr[10] = hi as u64;
        let begin = Instant::now();
        let (_, steps) = unsafe {
            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 10 * n + 100)
        };
        let ns = begin.elapsed().as_nanos() as f64;
        let last = if (lo..=hi).contains(&values[1]) {
            30
        } else {
            36
        };
        assert_eq!(cpu.rip, pair.base + last);
        assert_eq!((cpu.gpr[0], cpu.gpr[1]), (sum * passes as u64, 0));
        assert_eq!(steps, 2 * n + count * passes);
        ns / n as f64
    };
    time_decision(&pair, "mixed decision", 1, 256, run);
}

#[test]
fn conditional_tests_keep_low_byte_flags_and_memory_guards() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for (head, memory) in [
        (&[0x84, 0xc9][..], false),        // test cl,cl
        (&[0x66, 0x85, 0xc9], false),      // test cx,cx
        (&[0x41, 0xf6, 0x01, 0x81], true), // test byte ptr [r9],0x81
        (&[0x41, 0x83, 0x39, 1], true),    // cmp dword ptr [r9],1
    ] {
        // TEST clears carry and overflow. The existing constant-branch
        // pass handles those cases before a dynamic pair is considered.
        let start = if head[1] == 0x83 { 0x70 } else { 0x74 };
        for j in start..=0x7f {
            let (code, next, _) = decision_bytes(head, j, &[0x83, 0xfa, 7], 0x75, 1);
            let fused = !matches!(j, 0x7a | 0x7b);
            let pair = Pair::build(
                &code,
                &[0, next],
                [2, if fused { 4 } else { 2 }],
                true,
                true,
            );
            assert_eq!(ccmp_count(&pair), usize::from(fused), "{code:x?}");
            for val in [0u32, 1, 0x7f, 0x80, 0x8000, 0x8000_0000, u32::MAX] {
                for right in [7, 9] {
                    let mut cpu = Cpu::new_zeroed();
                    cpu.rip = pair.base;
                    cpu.gpr[1] = u64::from(val);
                    cpu.gpr[2] = right;
                    cpu.gpr[9] = core::ptr::from_ref(&val) as u64;
                    cpu.pfv = 0x5a;
                    cpu.cf = true;
                    cpu.of = true;
                    pair.check(&mut bc, &mut cache, &cpu, 1);
                    if memory {
                        cpu.gpr[9] = 1;
                        let out = pair.check(&mut bc, &mut cache, &cpu, 1);
                        assert_eq!(out.rip, pair.base);
                    }
                }
            }
        }
    }
}

#[test]
fn predicated_periods_keep_flags_widths_and_exact_partial_budgets() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for (mask, branch, body, wide) in [
        (1, 0x74, &[0x48, 0x83, 0xc2, 0xfb][..], false), // add rdx,-5
        (0x81, 0x75, &[0x83, 0xea, 0x7f][..], true),     // sub edx,127
        (0xff, 0x75, &[0x83, 0xc2, 7, 0x83, 0xea, 7][..], false), // zero net
    ] {
        let mut code = vec![0xf7, 0xc1, mask, 0, 0, 0, branch, body.len() as u8]; // test ecx,mask
        code.extend(body);
        let tail = code.len();
        if wide {
            code.push(0x48);
        }
        code.extend([0x83, 0xe9, 1, 0x75, 0]); // sub (r|e)cx,1 / jne start
        let dist = 0u8.wrapping_sub(code.len() as u8);
        *code.last_mut().unwrap() = dist;
        code.push(0xcc);
        for light in [false, true] {
            for lazy in [false, true] {
                let pair = Pair::build(&code, &[0, 8, tail], [2, 2], light, lazy);
                let size = |a: &aot::VerifyAotBatch| a.hot_words(pair.base).len();
                assert!(size(&pair.optimized) > size(&pair.baseline));
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 1;
                cpu.last_bits.fill(8);
                cpu.gpr[2] = 0x1234_5678_ffff_ffff;
                cpu.cf = true;
                cpu.pfv = 0xaf;
                cpu.rip = pair.base;
                let zeros = 256 >> mask.count_ones();
                let steps = if branch == 0x74 { 256 - zeros } else { zeros };
                let cost =
                    (if light { 2 } else { 4 }) * 256 + steps * if body.len() == 6 { 2 } else { 1 };
                for count in [0, 1, 255, 256, 257, 258, 511, 1029, 0x1_0000_0107, u64::MAX] {
                    cpu.gpr[1] = count;
                    for budget in [1, 2, 3, cost - 1, cost, 2 * cost + 9, 10_000] {
                        pair.check(&mut bc, &mut cache, &cpu, budget);
                    }
                    for budget in cost + 1..=cost + 12 {
                        pair.check(&mut bc, &mut cache, &cpu, budget);
                    }
                }
                for entry in [8, tail] {
                    cpu.rip = pair.base + entry as u64;
                    pair.check(&mut bc, &mut cache, &cpu, 2 * cost + 4);
                }
            }
        }
    }
}

#[test]
fn predicated_periods_require_a_disjoint_accumulator_and_complete_mask() {
    for (imm_hi, op) in [(0, 0xc1), (0, 0xc4), (1, 0xc2), (0, 0xd2)] {
        // Reject counter writes, stack pointers, long periods and ADC.
        let code = [
            0xf7, 0xc1, 1, imm_hi, 0, 0, 0x74, 3, 0x83, op, 1, 0x83, 0xe9, 1, 0x75, 0xf0, 0xcc,
        ];
        let pair = Pair::build(&code, &[0, 8, 11], [2, 2], true, false);
        let size = |a: &aot::VerifyAotBatch| a.hot_words(pair.base).len();
        assert_eq!(size(&pair.optimized), size(&pair.baseline));
    }
}

#[test]
fn forward_register_leaf_keeps_stack_bytes_flags_and_ret_budget_exits() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for leaf in [
        &[0x48, 0x8d, 0x52, 0xfd, 0xc3][..], // lea rdx,[rdx-3]; ret
        &[0x8d, 0x81, 0x45, 0x23, 0x01, 0, 0xc3][..], // lea eax,[rcx+0x12345]; ret
        &[0x49, 0x89, 0xd0, 0xc3][..],       // mov r8,rdx; ret
    ] {
        let mut code = vec![0xe8, 11, 0, 0, 0, 0x83, 0xe9, 1, 0x75, 0xf6]; // call; sub ecx,1; jne
        code.resize(16, 0xcc);
        code.extend(leaf);
        for light in [false, true] {
            for lazy in [false, true] {
                let pair = Pair::build(&code, &[0, 5, 16], [1, 1], light, lazy);
                let size = |a: &aot::VerifyAotBatch| a.hot_words(pair.base).len();
                assert_ne!(size(&pair.optimized), size(&pair.baseline));
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = pair.base;
                cpu.jx.lb_on = 1;
                cpu.last_bits.fill(16);
                cpu.cf = true;
                cpu.pfv = 0x5f;
                cpu.gpr[0] = u64::MAX;
                cpu.gpr[2] = 0x1000_0000_0000_0001;
                for offset in [0, 1, 4, 7] {
                    let mut stack = [0xa5u8; 64];
                    let slot = 16 + offset;
                    cpu.gpr[4] = stack.as_mut_ptr() as u64 + (slot + 8) as u64;
                    for count in [1, 2, 35] {
                        cpu.gpr[1] = count;
                        for budget in (1..=16).chain([174, 175, 176, 1000]) {
                            stack.fill(0xa5);
                            let out = pair.check(&mut bc, &mut cache, &cpu, budget);
                            let mut expected = [0xa5u8; 64];
                            expected[slot..slot + 8]
                                .copy_from_slice(&(pair.base + 5).to_le_bytes());
                            assert_eq!(stack, expected);
                            if budget == 1000 {
                                assert_eq!(out.gpr[4], cpu.gpr[4]);
                                assert_eq!(out.rip, pair.base + 10);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn forward_register_leaf_rejects_stack_aliases_effects_and_adjusted_returns() {
    for leaf in [
        &[0x48, 0x89, 0x04, 0x24, 0xc3][..], // mov [rsp],rax; ret
        &[0x48, 0x89, 0xe0, 0xc3][..],       // mov rax,rsp; ret
        &[0x48, 0x8d, 0x60, 8, 0xc3][..],    // lea rsp,[rax+8]; ret
        &[0x48, 0x89, 0xc2, 0xc2, 8, 0][..], // mov rdx,rax; ret 8
        &[0x48, 0x01, 0xc2, 0xc3][..],       // add rdx,rax; ret
        &[0x48, 0x8b, 0x10, 0xc3][..],       // mov rdx,[rax]; ret
    ] {
        let mut code = vec![0xe8, 3, 0, 0, 0, 0xcc, 0xcc, 0xcc];
        code.extend(leaf);
        let pair = Pair::build(&code, &[0, 8], [1, 1], false, false);
        let size = |a: &aot::VerifyAotBatch| a.hot_words(pair.base).len();
        assert_eq!(size(&pair.optimized), size(&pair.baseline));
    }
}

#[test]
fn predicated_sign_updates_charge_only_executed_ops_and_keep_untouched_upper_bits() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for (wide, branch, mul, add) in [
        (false, 0x78, 0xf9, 127), // js / imul -7
        (true, 0x79, 31, 0x95),   // jns / negative offset
        (false, 0x79, 0, 1),      // no accumulator writes
        (true, 0x78, 1, 0),       // sign can remain invariant
    ] {
        let mut code = Vec::new();
        if wide {
            code.push(0x48);
        }
        code.extend([0x6b, 0xd2, mul]); // imul (r|e)dx,(r|e)dx,k
        if wide {
            code.push(0x48);
        }
        code.extend([0x83, 0xc2, add, branch, 6]); // add (r|e)dx,n / js or jns
        let body = code.len();
        code.extend([0x83, 0xe8, 5, 0x83, 0xc0, 3]); // sub eax,5 / add eax,3
        let tail = code.len();
        code.extend([0x48, 0x83, 0xe9, 1, 0x75, 0]); // sub rcx,1 / jne
        let dist = 0u8.wrapping_sub(code.len() as u8);
        *code.last_mut().unwrap() = dist;
        code.push(0xcc);
        for light in [false, true] {
            for lazy in [false, true] {
                let pair = Pair::build(&code, &[0, body, tail], [3, 3], light, lazy);
                let size = |a: &aot::VerifyAotBatch| a.hot_words(pair.base).len();
                assert!(size(&pair.optimized) > size(&pair.baseline));
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = pair.base;
                cpu.jx.lb_on = 1;
                cpu.last_bits.fill(16);
                cpu.gpr[0] = 0xaaaa_bbbb_0000_0001;
                for input in [0x1_8000_0000, 0, 1, 0x8991_2233_4455_6677, u64::MAX] {
                    cpu.gpr[2] = input;
                    for count in [1, 15, 16, 17, 31, 132, u64::MAX] {
                        cpu.gpr[1] = count;
                        for budget in [1, 3, 62, 69, 70, 115, 118, 119, 120, 133, 2000] {
                            pair.check(&mut bc, &mut cache, &cpu, budget);
                        }
                    }
                }
            }
        }
    }
}
