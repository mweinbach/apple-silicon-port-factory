use super::*;

fn ring(variant: u8) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if variant == 0 {
            a.mov(rax, qword_ptr(rcx + rdx * 8)).unwrap();
            a.add(rax, r10).unwrap();
            a.mov(qword_ptr(r8 + rdx * 8), rax).unwrap();
            a.add(edx, 3).unwrap();
            a.and(edx, 31).unwrap();
        } else {
            a.mov(eax, dword_ptr(rcx + rdx * 4 + 5)).unwrap();
            match variant {
                1 => a.xor(eax, r12d),
                2 => a.sub(eax, r10d),
                3 => a.or(eax, -128),
                _ => a.and(eax, 0x1357),
            }
            .unwrap();
            a.mov(dword_ptr(r8 + rdx * 2 + 1), eax).unwrap();
            a.dec(rdx).unwrap();
            a.and(rdx, r11).unwrap();
        }
        a.add(r10d, -2).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn masked_index_honors_initial_value_aliasing_and_counter_truncation() {
    for variant in 0..5 {
        let ops = ring(variant);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Ring(_))));
        for skew in 0..8 {
            for offset in [-13i64, 0, 1, 8, 67, 640] {
                let mut data: [u8; 1400] = core::array::from_fn(|i| (i * 83 + i / 7) as u8);
                let mut cpu = input();
                cpu.gpr[1] = data.as_mut_ptr() as u64 + 24 + skew;
                cpu.gpr[2] = 53; // first access lies outside either mask
                cpu.gpr[8] = cpu.gpr[1].wrapping_add_signed(offset);
                cpu.gpr[10] = 0xc123_4567_0000_0042;
                cpu.gpr[11] = 0x1a;
                for limit in [0, 1, 2, 6, 17, 33, 39] {
                    assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(33));
                }
            }
        }
    }
}

#[test]
fn table_walk_respects_mixed_masks_unroll_and_narrowing() {
    for links in [1, 2, 4, 7, 14, 15, 16] {
        for wide in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                if !wide {
                    a.mov(eax, eax).unwrap();
                }
                for i in 0..links {
                    if wide {
                        a.mov(rax, qword_ptr(rcx + rax * 8 + 3)).unwrap();
                        if i % 2 == 0 {
                            a.and(rax, r8)
                        } else {
                            a.and(rax, 31)
                        }
                        .unwrap();
                    } else {
                        a.mov(eax, dword_ptr(rcx + rax * 4 + 3)).unwrap();
                        if i % 2 == 0 {
                            a.and(eax, r8d)
                        } else {
                            a.and(eax, 31)
                        }
                        .unwrap();
                    }
                }
                a.sub(r10, links).unwrap();
                a.jne(top).unwrap();
            });
            if ops.len() > BLK_MAX_INSNS {
                assert!(Plans::default().prepare(&ops, 0).is_none());
                continue;
            }
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Walk(_))));
            for skew in 0..8 {
                let mut data: [u8; 600] = core::array::from_fn(|i| (i * 43 + i / 11) as u8);
                let mut cpu = input();
                cpu.gpr[0] = if wide { 62 } else { 0x1234_5678_0000_003e };
                cpu.gpr[1] = data.as_mut_ptr() as u64 + skew;
                cpu.gpr[10] = (23 * links) as u64;
                for mask in [0, 7, 0x15, 0x1f, 0x3f] {
                    cpu.gpr[8] = mask;
                    for limit in [1, 2, 3, 12, 30] {
                        assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(23));
                    }
                }
            }
        }
    }
}

fn spread(words: bool, counted: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(r9d, ebx).unwrap();
        a.and(r9d, r8d).unwrap();
        if words {
            a.movzx(r11d, word_ptr(rsi + rdi * 2 + 3)).unwrap();
        } else {
            a.movzx(r11d, byte_ptr(rsi + rdi + 3)).unwrap();
        }
        a.mov(dword_ptr(rax + r9 * 8 + 12), r11d).unwrap();
        a.lea(r9d, rcx + rbx).unwrap();
        a.and(r9d, r8d).unwrap();
        if words {
            a.movzx(r11d, word_ptr(rsi + rdi * 2 + 5)).unwrap();
        } else {
            a.movzx(r11d, byte_ptr(rsi + rdi + 4)).unwrap();
        }
        a.mov(dword_ptr(rax + r9 * 8 + 12), r11d).unwrap();
        a.add(ebx, r10d).unwrap();
        a.and(ebx, r8d).unwrap();
        a.add(rdi, 2).unwrap();
        if counted {
            a.sub(edx, 1).unwrap();
            a.jne(top).unwrap();
        } else {
            a.cmp(rdi, rdx).unwrap();
            a.jb(top).unwrap();
        }
    })
}

#[test]
fn paired_scatter_preserves_aliases_wraparound_and_partial_trips() {
    for words in [false, true] {
        for counted in [false, true] {
            let ops = spread(words, counted);
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Spread(_))));
            for skew in 0..8 {
                for (mask, distance, increment) in [(0, 0, 0), (21, 7, -3), (31, -1, 33)] {
                    for alias in [0, 1, 2, 11, 256] {
                        let mut data: [u8; 576] = core::array::from_fn(|i| (i * 53 + 13) as u8);
                        let mut cpu = input();
                        let base = data.as_mut_ptr() as u64 + 32 + skew;
                        cpu.gpr[0] = base - 12 + alias;
                        cpu.gpr[1] = distance as u64;
                        cpu.gpr[2] = if counted { 19 } else { 37 };
                        cpu.gpr[3] = 0xfeed_cafe_ffff_ffff;
                        cpu.gpr[6] = base - 3;
                        cpu.gpr[7] = 0;
                        cpu.gpr[8] = 0xdead_beef_0000_0000 | mask;
                        cpu.gpr[10] = increment as u64;
                        for limit in [0, 1, 2, 7, 18, 19, 64] {
                            assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(19));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn paired_scatter_rejects_changing_inputs_and_invalid_spans_before_access() {
    let ops = spread(false, true);
    for change in 0..12 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].r1 = 7,
            1 => bad[1].r1 = 9,
            2 => bad[2].base = 11,
            3 => bad[3].kind = K_ATOMIC,
            4 => bad[4].disp = 1,
            5 => bad[5].x = A_XOR,
            6 => bad[6].disp += 1,
            7 => bad[7].x ^= 1 << 6,
            8 => bad[8].r1 = 2,
            9 => bad[9].r1 = 0,
            10 => bad[10].imm = 3,
            _ => bad[11].r0 = 11,
        }
        assert!(Kernel::compile(&bad).is_none(), "mutation {change}");
    }
    let plan = Kernel::compile(&ops).unwrap();
    let mut data = [0x9au8; 128];
    let base = data.as_mut_ptr() as u64;
    for (src, dst) in [
        (0, base),
        (base, u64::MAX - 14),
        ((1 << 47) - 8, base),
        (base, (1 << 47) - 16),
    ] {
        let mut cpu = input();
        cpu.gpr[0] = dst;
        cpu.gpr[2] = 8;
        cpu.gpr[6] = src;
        cpu.gpr[7] = 0;
        cpu.gpr[8] = 7;
        let expected = cpu.clone();
        assert_eq!(unsafe { plan.run(&mut cpu, 8) }, 0);
        same(&cpu, &expected);
        assert_eq!(data, [0x9a; 128]);
    }
}

fn buckets(variant: u8) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for off in 0..3 {
            if variant < 3 {
                a.movzx(r8d, byte_ptr(rcx + rdx + off)).unwrap();
                a.shr(r8d, 3).unwrap();
                match variant {
                    0 => a.add(dword_ptr(r9 + r8 * 4 - 5), 7),
                    1 => a.dec(byte_ptr(r9 + r8)),
                    _ => a.inc(word_ptr(r9 + r8 * 2)),
                }
                .unwrap();
            } else {
                a.movzx(r8, word_ptr(rcx + rdx * 2 + off * 2)).unwrap();
                a.and(r8, 0x39a).unwrap();
                a.shr(r8, 5).unwrap();
                a.sub(qword_ptr(r9 + r8 * 8), -11).unwrap();
            }
        }
        a.add(rdx, 3).unwrap();
        a.cmp(rdx, 101).unwrap();
        a.jb(top).unwrap();
    })
}

#[test]
fn bucket_updates_do_not_commute_with_future_input_loads() {
    for variant in 0..4 {
        let ops = buckets(variant);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Scatter(_))));
        for skew in 0..8 {
            for alias in [0, 1, 13, 49, 320] {
                let mut data: [u8; 768] = core::array::from_fn(|i| (i * 137 + 61) as u8);
                let mut cpu = input();
                cpu.gpr[1] = data.as_mut_ptr() as u64 + 8 + skew;
                cpu.gpr[2] = 0;
                cpu.gpr[9] = cpu.gpr[1] + alias;
                for limit in [0, 1, 2, 17, 33, 64] {
                    assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(34));
                }
            }
        }
    }
}

#[test]
fn table_kernels_refuse_aliases_and_preflight_the_first_index() {
    for (i, mut op) in ring(0).into_iter().enumerate().take(5) {
        let mut ops = ring(0);
        match i {
            0 => op.base = 0,
            1 => op.r1 = 2,
            2 => op.base = 10,
            3 => op.r0 = 10,
            _ => op.x = A_OR,
        }
        ops[i] = op;
        assert!(Kernel::compile(&ops).is_none());
    }
    let ops = ring(0);
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 17).unwrap();
    let mut data = [0x71u8; 1024];
    let mut cpu = input();
    cpu.gpr[1] = data.as_mut_ptr() as u64;
    cpu.gpr[8] = cpu.gpr[1] + 400;
    cpu.gpr[2] = u64::MAX;
    let mut got = cpu.clone();
    assert_eq!(unsafe { plans.run(&mut got, id, 17, ops.len(), 999) }, 0);
    same(&got, &cpu);
    assert_eq!(data, [0x71; 1024]);
    for i in [0, 1, 2, 3] {
        let mut ops = buckets(0);
        match i {
            0 => ops[0].base = 8,
            1 => ops[1].x = S_SHL,
            2 => ops[2].kind = K_ATOMIC,
            _ => ops[3].disp = 0,
        }
        assert!(Kernel::compile(&ops).is_none());
    }
}

fn gather(n: usize, xor: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let mut prev = rax;
        let mut prev32 = eax;
        for (i, (dst, d32)) in [(r9, r9d), (r10, r10d), (r11, r11d), (rax, eax)]
            .into_iter()
            .skip(4 - n)
            .enumerate()
        {
            let reg = if dst == rax { ecx } else { d32 };
            a.imul_3(reg, ecx, 84753 + 3 * i as i32).unwrap();
            if i % 2 == 0 {
                a.add(reg, -773)
            } else {
                a.sub(reg, 107)
            }
            .unwrap();
            if dst == rax {
                a.and(ecx, 127).unwrap();
                a.mov(if n == 1 { r11d } else { eax }, dword_ptr(r8 + rcx * 4))
                    .unwrap();
            } else {
                a.and(reg, 508).unwrap();
                a.mov(d32, dword_ptr(r8 + dst + 4 * i as i32)).unwrap();
            }
            if xor {
                a.xor(dst, if n == 1 { r11 } else { prev })
            } else {
                a.add(d32, if n == 1 { r11d } else { prev32 })
            }
            .unwrap();
            (prev, prev32) = (dst, d32);
        }
        a.add(edx, -2).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn masked_gathers_preserve_partials_wide_keys_and_unaligned_inputs() {
    let mut data: [u8; 544] = core::array::from_fn(|i| (i * 203 ^ i / 5) as u8);
    for n in [1, 2, 4] {
        for xor in [false, true] {
            let ops = gather(n, xor);
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Gather(_))));
            for skew in 0..4 {
                let mut cpu = input();
                cpu.gpr[8] = data.as_ptr() as u64 + skew;
                for count in [0, 1, 2, 6, 30, 202] {
                    cpu.gpr[2] = 0xffff_ffff_0000_0000 | count;
                    for limit in [0, 1, 2, 7, 31, 102] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
        }
    }
}

#[test]
fn gathers_reject_mutable_addresses_cross_arm_reads_and_unchecked_masks() {
    let mut one = gather(1, false);
    one[3].r0 = one[4].r0;
    one[4].r1 = one[4].r0;
    assert!(Kernel::compile(&one).is_none());
    let ops = gather(2, true);
    for change in 0..10 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].r1 = 2,
            1 => bad[1].w = 64,
            2 => bad[2].x = A_ADD,
            3 => bad[3].base = 1,
            4 => bad[4].r1 = 2,
            5 => bad[5].r1 = 9,
            6 => bad[7].r0 = 9,
            7 => bad[8].base = 11,
            8 => bad[9].r1 = 0,
            _ => bad[10].r0 = 1,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}

fn extrema(unroll: i32, pipeline: bool, which: u8) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for i in 0..unroll {
            if !pipeline || i == 0 {
                a.mov(r8d, dword_ptr(rax + rdx * 4 + 4 * i)).unwrap();
            }
            a.imul_3(r9d, r8d, 0x9e37_79b1u32 as i32).unwrap();
            a.shr(r9d, 27).unwrap();
            a.mov(r10d, dword_ptr(rbp + r9 * 4 - 128)).unwrap();
            if which < 2 {
                a.cmp(r8d, r10d).unwrap();
            } else {
                a.cmp(r10d, r8d).unwrap();
            }
            match which {
                0 => a.cmovb(r10d, r8d),
                1 => a.cmovge(r10d, r8d),
                2 => a.cmova(r10d, r8d),
                _ => a.cmovle(r10d, r8d),
            }
            .unwrap();
            if pipeline && i + 1 < unroll {
                a.mov(r8d, dword_ptr(rax + rdx * 4 + 4 * (i + 1))).unwrap();
            }
            a.mov(dword_ptr(rbp + r9 * 4 - 128), r10d).unwrap();
        }
        a.add(rdx, unroll).unwrap();
        a.cmp(rdx, unroll * 17).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn hashed_extrema_preserve_signed_order_collisions_and_aliased_lookahead() {
    for n in 1..=4 {
        for pipeline in [false, true] {
            for which in 0..4 {
                let ops = extrema(n, pipeline, which);
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Extrema(_))));
                for skew in [0, 1, 3] {
                    for offset in [-4i64, 0, 1, 4, 13, 400] {
                        let mut data: [u8; 650] = core::array::from_fn(|i| (i * 53 + i / 7) as u8);
                        let mut cpu = input();
                        cpu.gpr[0] = data.as_mut_ptr() as u64 + 16 + skew;
                        cpu.gpr[2] = 0;
                        cpu.gpr[5] = (cpu.gpr[0] + 128).wrapping_add_signed(offset);
                        for limit in [0, 1, 3, 18] {
                            assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(17));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn hashed_extrema_rejects_mismatched_schedule_and_unstable_addresses() {
    for i in 0..11 {
        let mut ops = extrema(3, true, 0);
        match i {
            0 => ops[0].base = 9,
            1 => ops[1].r0 = 8,
            2 => ops[2].imm = 32,
            3 => ops[3].base = 2,
            4 => ops[4].r1 = 9,
            5 => ops[5].x = 5,
            6 => ops[6].disp += 1,
            7 => ops[7].r1 = 8,
            8 => ops[8].imm += 1,
            9 => ops.swap(13, 14),
            _ => ops[20].disp += 4,
        }
        assert!(
            scatter::Extrema::compile(&ops[..ops.len() - 1], 6).is_none(),
            "case {i}"
        );
    }
}
