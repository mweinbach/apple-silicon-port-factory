use super::*;

#[path = "scalar_tests/access.rs"]
mod access;
#[path = "scalar_tests/bytes.rs"]
mod bytes;
#[path = "scalar_tests/pairs.rs"]
mod pairs;
#[path = "scalar_tests/updates.rs"]
mod updates;

fn check(ops: &[FastOp], cpu: &Cpu, expected: usize, bytes: &mut [u64]) -> u8 {
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(ops, &mut tokens, 0, ops.len()).unwrap();
    let mut reference = cpu.clone();
    let saved = bytes.to_vec();
    for (i, op) in ops[..expected].iter().enumerate() {
        let result = unsafe { exec(&mut reference, op) };
        assert!(
            matches!(result, Fx::Done)
                || (matches!(result, Fx::FuseJcc)
                    && i + 1 == expected
                    && ops[expected].kind == K_JCC)
        );
    }
    let result = bytes.to_vec();
    bytes.copy_from_slice(&saved);
    let mut actual = cpu.clone();
    let done = unsafe { scalar::run(&mut actual, ops.as_ptr(), tokens.as_ptr(), tag, mask) };
    assert_eq!(done, expected);
    same(&actual, &reference);
    assert_eq!(bytes, result);
    tokens[0] as u8
}

#[test]
fn scalar_prefix_stops_inside_its_allocation_for_every_block_length() {
    let nop = FastOp {
        kind: K_NOP,
        r0: 1,
        r1: 15,
        ..FastOp::default()
    };
    let mut ops = [nop; BLK_MAX_INSNS + 2];
    let mut tokens = vec![0xace1; ops.len()].into_boxed_slice();
    for len in 2..=BLK_MAX_INSNS {
        ops.fill(nop);
        ops[len].kind = K_JMP;
        tokens.fill(0xace1);
        let (tag, mask) = scalar::prepare(&ops, &mut tokens, 1, len).unwrap();
        assert_eq!(scalar::count(tag), len - 1);
        assert_eq!(tokens[0], 0xace1);
        assert_eq!(tokens[len + 1], 0xace1);
        let mut cpu = input();
        let done = unsafe {
            scalar::run(
                &mut cpu,
                ops.as_ptr().add(1),
                tokens.as_ptr().add(1),
                tag,
                mask,
            )
        };
        assert_eq!(done, len - 1);
        same(&cpu, &input());
    }
}

#[test]
fn scalar_frames_preserve_stack_order_widths_and_resolved_addresses() {
    let mut words = [0x4142_4344_4546_4748u64; 16];
    let mut cpu = input();
    cpu.gpr[4] = words.as_mut_ptr() as u64 + 112;
    let mut ops = assemble(|a| {
        a.push(rsp).unwrap();
        a.push(rdi).unwrap();
        a.sub(rsp, 40).unwrap();
        a.lea(rbp, qword_ptr(rsp + 32)).unwrap();
        a.mov(qword_ptr(rbp + 8), rsi).unwrap();
        a.add(rsp, 40).unwrap();
        a.pop(rax).unwrap();
        a.pop(rdx).unwrap();
        a.lea(rbx, qword_ptr(rax)).unwrap();
        a.adc(ecx, 0).unwrap();
    });
    ops[8].base = RNONE;
    ops[8].disp = i64::MIN + 0x100;
    assert_eq!(ops[8].index, RNONE);
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        check(&ops, &cpu, 9, &mut words);
        let implicit = [ops[0], ops[1], ops[6], ops[7], ops[9]];
        check(&implicit, &cpu, 4, &mut words);
        let mut pivot = implicit;
        pivot[2].r0 = 4;
        assert!(scalar::prepare(&pivot, &mut Box::default(), 0, pivot.len()).is_none());
    }
}

#[test]
fn scalar_frame_setups_and_restores_handle_every_saved_register_count() {
    let mut words = [0x1213_8485_6061_a2a3u64; 80];
    let mut cpu = input();
    let top = words.as_mut_ptr() as u64 + 40 * 8;
    for saved in 1..=16 {
        let setup = assemble(|a| {
            a.push(rbp).unwrap();
            if saved == 1 {
                a.mov(rbp, rsp).unwrap();
            } else {
                for i in 1..saved {
                    a.push([rsi, r14, rdi, rdx, r11, rbp][i % 6]).unwrap();
                }
                a.sub(rsp, 72).unwrap();
                a.lea(rbp, qword_ptr(rsp + 32)).unwrap();
            }
            a.jmp(rax).unwrap();
        });
        let restore = assemble(|a| {
            a.add(rsp, 72).unwrap();
            for i in 0..saved {
                a.pop([rbp, r10, rcx, r14, rsi][i % 5]).unwrap();
            }
            a.jmp(rax).unwrap();
        });
        for track in [0, 1] {
            cpu.jx.lb_on = track;
            cpu.gpr[4] = top;
            assert_eq!(check(&setup, &cpu, setup.len() - 1, &mut words), 24 | 128);
            assert_eq!(
                check(&restore, &cpu, restore.len() - 1, &mut words),
                25 | 128
            );
            for bad in [0, 8, top + 1, 1 << 48, u64::MAX] {
                cpu.gpr[4] = bad;
                check(&setup, &cpu, 0, &mut words);
                cpu.gpr[4] = bad.wrapping_sub(72);
                check(&restore, &cpu, 1, &mut words);
            }
        }
        if saved > 1 {
            // The intermediate stack pointer is observable. A span
            // containing PUSH RSP must use the ordinary per-slot stores.
            let mut observable = setup.clone();
            observable[saved - 1].r0 = 4;
            cpu.gpr[4] = top;
            assert_eq!(
                check(&observable, &cpu, observable.len() - 1, &mut words),
                27 | 128
            );
        }
    }
}

#[test]
fn scalar_stack_runs_preserve_each_slot_and_restart_at_all_lengths() {
    let mut words = std::array::from_fn::<_, 80, _>(|i| 0xcafe_0000_0000_0000 + i as u64);
    let mut cpu = input();
    let stack = words.as_mut_ptr() as u64 + 40 * 8;
    for pop in [false, true] {
        let mut ops = [FastOp::default(); BLK_MAX_INSNS];
        for n in 1..BLK_MAX_INSNS {
            // Include duplicate destinations, mixed low/high registers and
            // PUSH RSP both in the middle of a run and at a group boundary.
            let r = [4, 6, 7, 15, 4, 13, 1, 1, 12, 2, 9, 10, 4, 0, 5, 4][(n - 1) % 16];
            ops[n - 1] = FastOp {
                kind: if pop { K_POP_R } else { K_PUSH_R },
                r0: if pop && r == 4 { 3 } else { r },
                w: 64,
                ..FastOp::default()
            };
            ops[n].kind = K_JMP;
            let mut tokens = Box::default();
            let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, n + 1).unwrap();
            assert_eq!(scalar::count(tag), n);
            for (i, &token) in tokens[..n].iter().enumerate() {
                let extra = if i % 16 == 0 { 15.min(n - i - 1) } else { 0 };
                assert_eq!((token >> 12) & 15, extra as u16);
            }
            for track in [0, 1] {
                cpu.jx.lb_on = track;
                cpu.gpr[4] = stack;
                check(&ops[..=n], &cpu, n, &mut words);
                for rejected in [0, 8, stack + 1, 1 << 48, u64::MAX] {
                    cpu.gpr[4] = rejected;
                    check(&ops[..=n], &cpu, 0, &mut words);
                }
            }
        }
    }
}

#[test]
fn scalar_stack_guards_leave_the_declined_access_unexecuted() {
    let mut words = [0u64; 8];
    let mut cpu = input();
    for pop in [false, true] {
        let ops = assemble(|a| {
            a.add(ebx, 5).unwrap();
            a.mov(ax, cx).unwrap();
            a.mov(r8, rsp).unwrap();
            if pop {
                a.pop(rdx).unwrap();
            } else {
                a.push(rdx).unwrap();
            }
            a.adc(eax, edx).unwrap();
        });
        for stack_pointer in [
            0,
            8,
            0x7fff_ffff_ffff,
            u64::MAX,
            words.as_mut_ptr() as u64 + 17,
        ] {
            cpu.gpr[4] = stack_pointer;
            check(&ops, &cpu, 3, &mut words);
        }
    }
}

#[test]
fn scalar_native_dispatch_covers_base_rows_narrow_writes_and_both_comparison_forms() {
    let nop = FastOp {
        kind: K_NOP,
        ..Default::default()
    };
    let mut words = [0x82f0_1133_d131_8ebbu64; 5];
    let mut cpu = input();
    let mut visited = [false; 256];
    let mut implicit = [false; 6];
    for k in [
        K_NOP,
        K_ALU_RR,
        K_MOV_RR,
        K_NOT_R,
        K_NEG_R,
        K_ALU_RI,
        K_MOV_RI,
        K_SHIFT_RI,
        K_SHIFT_RCL,
        K_MOVZX_RR,
        K_MOVSX_RR,
        K_MOVSX_RM,
        K_LEA,
        K_MOV_RM,
        K_MOVZX_RM,
        K_MOV_MR,
        K_MOV_MI,
        K_ALU_RM,
        K_ALU_MI,
        K_ALU_MR,
    ] {
        for w in [8, 16, 32, 64] {
            for sub in [0, 1, 2, 3, 4, A_CMP, A_TEST, 8, 16, 32] {
                for iter in 0..8 {
                    let scale = iter & 3;
                    let mut instr = FastOp {
                        kind: k,
                        w,
                        x: sub | (scale << 6),
                        r0: 3,
                        r1: 11,
                        base: 6,
                        index: if iter < 4 { 7 } else { RNONE },
                        disp: if iter < 4 { 16 - (1 << scale) } else { 16 },
                        imm: 0xcaf0_efae_2011_2233,
                        ..Default::default()
                    };
                    if k == K_SHIFT_RI {
                        instr.imm = if iter < 4 { 1 } else { u64::from(w - 1) };
                    }
                    let ops = [
                        instr,
                        nop,
                        nop,
                        nop,
                        FastOp {
                            kind: K_JCC,
                            ..Default::default()
                        },
                    ];
                    if scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none() {
                        continue;
                    }
                    cpu.gpr[1] = [0, 1, 31, 32, 63, 64, 127, 255][iter as usize];
                    cpu.gpr[3] = (0x8000_005a_1f31_7bf1u64).rotate_left(u32::from(iter) * 9);
                    cpu.gpr[6] = words.as_mut_ptr() as u64;
                    cpu.gpr[7] = 1;
                    cpu.gpr[11] = 0xd9e7_ff83_8321_a918;
                    cpu.jx.lb_on = iter & 1;
                    let row = check(&ops, &cpu, 4, &mut words);
                    if k == K_SHIFT_RCL {
                        assert_eq!(row, 34 + sub);
                        implicit[usize::from(sub) + 3 * usize::from(w == 64)] = true;
                    }
                    visited[usize::from(row)] = true;
                }
            }
        }
    }
    for width in [8, 16, 32, 64] {
        let sign = 1u64 << (width - 1);
        for cc in (1..=10).chain(13..=16) {
            let mut ops = assemble(|a| {
                a.cmp(rax, rbx).unwrap();
                // Overwrite both compare operands before observing flags.
                a.mov(rax, r10).unwrap();
                a.mov(ebx, r11d).unwrap();
                a.cmovb(ecx, ebx).unwrap();
                a.cmovb(eax, edx).unwrap();
                a.adc(edx, 1).unwrap();
            });
            ops[0].w = width;
            ops[3].x = cc;
            ops[4].x = cc;
            let mut tokens = Box::default();
            for producer in [A_SUB, A_CMP, A_TEST] {
                ops[0].x = producer;
                scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
                let expected = match (producer == A_TEST, width) {
                    (false, 8) => 141,
                    (false, 16) => 161,
                    (false, 32) => 226,
                    (false, 64) => 227,
                    (true, 8) => 228,
                    (true, 16) => 229,
                    (true, 32) => 232,
                    (true, 64) => 233,
                    _ => unreachable!(),
                };
                for &token in &tokens[3..5] {
                    assert_eq!(token as u8, expected);
                    assert_eq!(token >> 12, u16::from(cc - 1));
                }
                for (a, b) in [
                    (0, 0),
                    (1, 0),
                    (0, 1),
                    (sign, 1),
                    (sign - 1, sign),
                    (u64::MAX, sign),
                    (!sign, u64::MAX),
                ] {
                    cpu.gpr[0] = a;
                    cpu.gpr[3] = b;
                    cpu.gpr[1] = u64::MAX;
                    for dest in [32, 64] {
                        ops[3].w = dest;
                        ops[4].w = dest;
                        for track in [0, 1] {
                            cpu.jx.lb_on = track;
                            check(&ops, &cpu, 5, &mut words);
                        }
                    }
                }
            }
        }
    }
    // The final compare rows can return with the Jcc still live.
    // Exercise the full-width operands even for byte and word tests.
    for w in [8, 16, 32, 64] {
        for x in 1..=16 {
            let branch = FastOp {
                kind: K_JCC,
                x,
                ..FastOp::default()
            };
            for (kind, op, src) in [
                (K_CMPJ_RR, A_TEST, 0),
                (K_CMPJ_RR, A_CMP, 3),
                (K_CMPJ_RI, A_CMP, 0),
            ] {
                let producer = FastOp {
                    kind,
                    w,
                    x: op,
                    r0: 0,
                    r1: src,
                    imm: u64::MAX - 126,
                    ..FastOp::default()
                };
                let row = check(&[producer, branch], &cpu, 1, &mut words);
                visited[usize::from(row)] = true;
            }
        }
    }
    // Check the full selector. Aliasing the high half onto the low
    // half would hide missing narrow and immediate rows. Both CL widths
    // use the same three handlers.
    assert_eq!(implicit, [true; 6]);
    for row in (0..136).chain(144..150).chain(242..252) {
        assert!(visited[row], "missing scalar selector {row}");
    }
}

#[test]
fn scalar_base_displacements_keep_indexed_and_unaligned_accesses_distinct() {
    let mut words = [0x8822_e318_15b5_daf1_u64; 6];
    let mut cpu = input();
    let mut ops = assemble(|a| {
        a.mov(r10, qword_ptr(rsi - 8)).unwrap();
        a.mov(dword_ptr(rsi - 4), r10d).unwrap();
        a.movsxd(r9, dword_ptr(rsi - 4)).unwrap();
        a.movzx(ecx, byte_ptr(rsi - 3)).unwrap();
        a.lea(rax, ptr(rsi - 7)).unwrap();
        a.test(byte_ptr(rsi - 3), 0x80).unwrap();
        a.adc(ebx, ecx).unwrap();
    });
    for indexed in [false, true] {
        for (i, op) in ops[..6].iter_mut().enumerate() {
            let disp = [-8, -4, -4, -3, -7, -3][i];
            if indexed {
                op.index = 7;
                op.x = (op.x & 63) | (2 << 6);
                op.disp = disp - 4;
            } else {
                op.index = RNONE;
                op.disp = disp;
            }
        }
        let mut tokens = Box::default();
        scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        let ids: Vec<_> = tokens[..6].iter().map(|&t| t as u8).collect();
        assert_eq!(
            ids,
            if indexed {
                [45, 48, 95, 42, 41, 82]
            } else {
                [101, 104, 106, 98, 97, 107]
            }
        );
        cpu.gpr[7] = 1;
        for skew in 0..16 {
            cpu.jx.lb_on = (skew & 1) as u8;
            cpu.gpr[6] = words.as_mut_ptr() as u64 + 16 + skew;
            check(&ops, &cpu, 6, &mut words);
        }
        cpu.gpr[6] = 7;
        check(&ops, &cpu, 0, &mut words);
    }
}

#[test]
fn mixed_xmm_copies_preserve_flags_lanes_and_the_first_declined_access() {
    let ops = assemble(|a| {
        a.cmp(r11d, r12d).unwrap();
        a.mov(r9b, bl).unwrap();
        a.movups(xmm4, xmmword_ptr(rsi + rdx * 2 - 2)).unwrap();
        a.movups(xmmword_ptr(rdi), xmm4).unwrap();
        a.movdqu(xmm15, xmmword_ptr(rsi + 3)).unwrap();
        a.movdqu(xmmword_ptr(r8 + rdx * 8), xmm15).unwrap();
        a.cmovb(r9, rdx).unwrap();
        a.adc(ebx, ecx).unwrap();
    });
    for tracking in [0, 1] {
        for skew in 0..16 {
            for offset in [-9i64, 0, 1, 3, 15, 40] {
                let mut data: [u64; 16] =
                    core::array::from_fn(|i| (i as u64 + 109).wrapping_mul(0x3847_d521_eec3_31b7));
                let mut cpu = input();
                cpu.jx.lb_on = tracking;
                let base = data.as_mut_ptr() as u64 + 24 + skew;
                cpu.gpr[2] = 1;
                cpu.gpr[6] = base;
                cpu.gpr[7] = base.wrapping_add_signed(offset);
                cpu.gpr[8] = base - 9;
                cpu.gpr[11] = skew & 1;
                cpu.gpr[12] = 1;
                check(&ops, &cpu, 7, &mut data);
                for invalid in [0xffff, (1 << 47) - 15, u64::MAX] {
                    for (reg, adjustment, count) in [(6, 0, 2), (7, 0, 3), (8, 8, 5)] {
                        let mut bad = cpu.clone();
                        bad.gpr[reg] = invalid - adjustment;
                        check(&ops, &bad, count, &mut data);
                    }
                }
            }
        }
    }
}

#[test]
fn mixed_xmm_moves_require_full_width_legacy_loads_and_ordered_vector_memory() {
    let ops = assemble(|a| {
        a.movups(xmm15, xmmword_ptr(rsi)).unwrap();
        a.movups(xmmword_ptr(rdi), xmm15).unwrap();
        a.mov(rax, rcx).unwrap();
        a.cmp(eax, edx).unwrap();
        a.nop().unwrap();
    });
    let rejects =
        |ops: &[FastOp]| scalar::prepare(ops, &mut Box::default(), 0, ops.len()).is_none();
    assert!(!rejects(&ops));
    for mutation in 0..9 {
        let mut changed = ops.clone();
        match mutation {
            0 => changed[0].w |= VM_V128,
            1 => changed[0].w = 5 << 4 | VM_V256,
            2 => changed[0].w = 3 << 4,
            3 => changed[0].x = VS_PSHUFD,
            4 => changed[0].base = RNONE,
            5 => changed[0].r0 = 16,
            6 => changed[1].r1 = 16,
            7 => changed[1].w = 5 << 4,
            _ => changed[1].index = RNONE + 1,
        }
        assert!(rejects(&changed), "mutation {mutation}");
    }
    let rejected = mem::TEST_TSO_VEC.with(|tso| {
        let old = tso.replace(Some(false));
        let result = rejects(&ops);
        tso.set(old);
        result
    });
    assert!(rejected);
}

#[test]
fn scalar_partial_guards_retain_conditional_widths_and_high_byte_sources() {
    let ops = assemble(|a| {
        a.cmp(rax, rbx).unwrap();
        a.cmovb(r10, r11).unwrap();
        a.shl(r9, cl).unwrap();
        a.mov(byte_ptr(rsi + rdx * 2 + 1), ch).unwrap();
        a.movzx(ebx, ah).unwrap();
        a.movsx(eax, ch).unwrap();
        a.mov(r11, qword_ptr(rdi)).unwrap();
        a.adc(r12d, 1).unwrap();
    });
    let mut words = [0x1234_5678_9abc_def0u64; 4];
    let mut cpu = input();
    cpu.gpr[2] = 1;
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    cpu.gpr[0] = 0x8135_7878_71fe_a500;
    cpu.last_bits[9] = 8;
    cpu.last_bits[10] = 16;
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        for count in [0, 1, 31, 32, 63, 64, 127, 128, 255] {
            cpu.gpr[1] = 0xffff_ffff_ffff_f300 | count;
            for rhs in [0, u64::MAX] {
                cpu.gpr[3] = rhs;
                for (p, done) in [(cpu.gpr[6], 7), (cpu.gpr[6] + 1, 7), (0, 6)] {
                    cpu.gpr[7] = p;
                    check(&ops, &cpu, done, &mut words);
                }
            }
        }
    }
}

#[test]
fn scalar_signed_products_override_only_carry_and_overflow_until_replaced() {
    let extremes = [
        0u64,
        1,
        u64::MAX,
        7,
        0x7fff_ffff,
        0x8000_0000,
        i64::MAX as u64,
        i64::MIN as u64,
        0x8000_0000_ffff_ffff,
        0xc131_4345_6981_1751,
    ];
    for wide in [false, true] {
        for immediate in [false, true] {
            let ops = assemble(|a| {
                a.cmp(al, dl).unwrap();
                a.mov(r8, rax).unwrap();
                a.mov(r9d, edx).unwrap();
                a.nop().unwrap();
                match (wide, immediate) {
                    (false, false) => a.imul_2(eax, edx),
                    (true, false) => a.imul_2(rax, rdx),
                    (false, true) => a.imul_3(eax, eax, -7),
                    (true, true) => a.imul_3(rax, rax, -7),
                }
                .unwrap();
                a.mov(r11, qword_ptr(rdi)).unwrap();
                a.imul_3(r12, rdx, -1).unwrap();
                a.shl(r10, cl).unwrap();
                a.adc(eax, 0).unwrap();
            });
            let mut words = [0x38u64];
            let mut cpu = input();
            for x in extremes {
                for y in extremes {
                    cpu.gpr[0] = x;
                    cpu.gpr[2] = y;
                    cpu.gpr[7] = 0;
                    // A guard commits the product alone or over a deferred CMP.
                    check(&ops, &cpu, 5, &mut words);
                    check(&ops[1..], &cpu, 4, &mut words);
                    cpu.gpr[7] = words.as_mut_ptr() as u64;
                    for count in [0, 1, 63, 64] {
                        cpu.gpr[1] = count;
                        check(&ops, &cpu, 8, &mut words);
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_cmov_requires_a_proved_compare_and_a_full_width_destination() {
    let ops = assemble(|a| {
        a.cmp(eax, ebx).unwrap();
        a.mov(ecx, edx).unwrap();
        a.mov(ebx, edi).unwrap();
        a.cmovb(eax, ecx).unwrap();
        a.adc(eax, 1).unwrap();
    });
    let accepts =
        |ops: &[FastOp]| scalar::prepare(ops, &mut Box::default(), 0, ops.len()).is_some();
    assert!(accepts(&ops));
    for i in 0..10 {
        let mut changed = ops.clone();
        match i {
            0 => changed[0].x = A_ADD,
            1 => changed[0].w = 24,
            2 => changed[3].w = 16,
            3 => changed[3].x = 12,
            4 => changed[3].x = 11,
            5 => changed[1].kind = K_SHIFT_RCL,
            6 => changed[1].kind = K_NEG_R,
            7 => changed[1].kind = K_IMUL_RR,
            8 => changed[1].kind = K_IMUL_RRI,
            _ => changed[0].kind = K_MOV_RR,
        }
        assert!(!accepts(&changed));
    }
}

#[test]
fn scalar_cmov_uses_original_narrow_memory_operands_across_overwrites() {
    for test in [false, true] {
        let ops = assemble(|a| {
            if test {
                a.test(word_ptr(rsi + rdi * 2), 0x8001)
            } else {
                a.cmp(byte_ptr(rsi + rdi * 2), -1)
            }
            .unwrap();
            a.mov(dword_ptr(rsi + rdi * 2), 0).unwrap();
            a.cmovl(rax, r11).unwrap();
            a.cmove(ebx, r12d).unwrap();
            a.cmova(rdx, r13).unwrap();
            a.adc(r8d, 1).unwrap();
        });
        for value in [0, 1, 0x007f, 0x00ff, 0x8080, 0xffff] {
            let mut words = [0u64; 3];
            words[1] = value;
            let mut cpu = input();
            cpu.gpr[6] = words.as_mut_ptr() as u64;
            cpu.gpr[7] = 4;
            check(&ops, &cpu, 5, &mut words);
        }
    }
}

#[test]
fn scalar_guard_restores_flags_and_only_completed_widths_before_fallback() {
    let mut words = [0xc169_ffa0_5a4d_eddau64; 2];
    let mut cpu = input();
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    for kind in [K_MOV_RM, K_MOV_MR, K_ALU_RM] {
        for bad in [0, 0xffff, 0x7fff_ffff_fffc, u64::MAX] {
            for count in [0, 1, 31, 64] {
                let mut ops = assemble(|a| {
                    a.add(eax, ebx).unwrap();
                    a.mov(qword_ptr(rsi), rax).unwrap();
                    a.sar(ebx, cl).unwrap();
                    a.mov(r10, qword_ptr(rdi)).unwrap();
                    a.add(r9d, 1).unwrap();
                    a.cmp(r9d, edx).unwrap();
                });
                ops[3].kind = kind;
                ops[3].r1 = 2;
                ops[3].x = A_XOR;
                cpu.gpr[7] = bad;
                cpu.gpr[1] = count;
                check(&ops, &cpu, 3, &mut words);
            }
        }
    }
}

#[test]
fn scalar_unlocked_logical_updates_observe_overlaps_and_stop_before_unaligned_writes() {
    let ops = assemble(|a| {
        a.or(byte_ptr(rsi + 1), 2).unwrap();
        a.and(dword_ptr(rsi), -17).unwrap();
        a.or(qword_ptr(rsi + rdi), -128).unwrap();
        a.and(word_ptr(rsi + 2), 0x40ff).unwrap();
        a.mov(rbx, qword_ptr(rsi)).unwrap();
        a.adc(ebx, 3).unwrap();
    });
    let mut words = [0x4000_a190_7000_0013u64, 0x2453_6587_9aa0_5fa4];
    let mut cpu = input();
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    for (offset, count) in [(1, 2), (4, 2), (8, 5), (0, 5)] {
        cpu.gpr[7] = offset;
        check(&ops, &cpu, count, &mut words);
    }
    let locked = assemble(|a| {
        a.lock().or(byte_ptr(rsi + 1), 2).unwrap();
        a.mov(eax, ebx).unwrap();
        a.mov(edx, ecx).unwrap();
        a.mov(r9, r8).unwrap();
        a.nop().unwrap();
    });
    assert!(scalar::prepare(&locked, &mut Box::default(), 0, locked.len()).is_none());
}

#[test]
fn scalar_memory_alu_guards_preserve_prior_commits_and_pending_compare() {
    let ops = assemble(|a| {
        a.mov(dword_ptr(rsi), -1).unwrap();
        a.add(word_ptr(rsi + 2), 1).unwrap();
        a.cmp(dword_ptr(rsi), edx).unwrap();
        a.mov(edx, ecx).unwrap();
        a.cmovb(ecx, eax).unwrap();
        a.add(word_ptr(rdi), cx).unwrap();
        a.sub(dword_ptr(rsi), 1).unwrap();
        a.movsx(r11, word_ptr(rsi)).unwrap();
        a.adc(ebx, ecx).unwrap();
    });
    let mut words = [0x8414_f130_7654_3210u64; 2];
    let mut cpu = input();
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        for rhs in [0xffff, 0x1_0000] {
            cpu.gpr[2] = rhs;
            // An odd address must stop before reading the word or
            // changing any flags. Retry with an alias of the first store.
            for (offset, completed) in [(1, 5), (0, 8)] {
                cpu.gpr[7] = cpu.gpr[6] + offset;
                check(&ops, &cpu, completed, &mut words);
            }
        }
    }
    let locked = assemble(|a| {
        a.lock().add(dword_ptr(rsi), eax).unwrap();
        a.nop().unwrap();
        a.nop().unwrap();
        a.nop().unwrap();
        a.nop().unwrap();
    });
    assert!(scalar::prepare(&locked, &mut Box::default(), 0, locked.len()).is_none());
}

#[test]
fn scalar_zero_immediate_carry_uses_the_comparison_width_and_original_inputs() {
    let mut ops = assemble(|a| {
        a.cmp(al, 1).unwrap();
        a.mov(eax, 0).unwrap();
        a.mov(r12, rdx).unwrap();
        a.adc(r12d, 0).unwrap();
        a.mov(esi, dword_ptr(rdi)).unwrap();
        a.sbb(edi, 1).unwrap();
    });
    let mut cpu = input();
    cpu.gpr[7] = 0;
    for w in [8, 16, 32, 64] {
        ops[0].w = w;
        for cmp in [A_CMP, A_SUB, A_TEST] {
            ops[0].x = cmp;
            for below in [false, true] {
                cpu.gpr[0] = if below { !(u64::MAX >> (64 - w)) } else { 1 };
                cpu.cf = !below;
                for width in [32, 64] {
                    ops[3].w = width;
                    for kind in [A_ADC, A_SBB] {
                        ops[3].x = kind;
                        for lhs in [
                            0,
                            1,
                            0x7fff_ffff,
                            0x8000_0000,
                            i64::MAX as u64,
                            i64::MIN as u64,
                            u64::MAX,
                        ] {
                            cpu.gpr[2] = lhs;
                            check(&ops, &cpu, 4, &mut []);
                        }
                    }
                }
            }
        }
    }
    for change in 0..5 {
        let mut invalid = ops.clone();
        match change {
            0 => invalid[0].x = A_ADD,
            1 => invalid[2].kind = K_IMUL_RR,
            2 => invalid[3].w = 16,
            3 => invalid[3].imm = 1,
            _ => invalid[3].kind = K_ALU_RR,
        }
        assert!(scalar::prepare(&invalid, &mut Box::default(), 0, invalid.len()).is_none());
    }
}

#[test]
fn scalar_keeps_unproved_carry_consumers_generic_steps_and_special_addresses_out() {
    let mut ops = assemble(|a| {
        a.mov(eax, ecx).unwrap();
        a.add(ebx, edi).unwrap();
        a.shr(eax, cl).unwrap();
        a.mov(r10, qword_ptr(rdi)).unwrap();
        a.adc(r9d, 1).unwrap();
        a.cmp(r9d, edx).unwrap();
    });
    let classify = |ops: &[FastOp]| {
        scalar::prepare(ops, &mut Box::default(), 0, ops.len()).map(|(tag, _)| scalar::count(tag))
    };
    assert_eq!(classify(&ops), Some(4));
    for change in 0..10 {
        let mut reject = ops.clone();
        match change {
            0 => reject[3].base |= B_ADDR32,
            1 => reject[3].base |= B_GS,
            2 => {
                reject[3].base = RNONE;
                reject[3].index = 3;
            }
            3 => reject[2].w = 16,
            4 => reject[3].r0 = 4,
            5 => reject[1].x = A_SBB,
            6 => reject[2].kind = K_GENERIC,
            7 => reject[2].x = 7,
            8 => reject[3].index = 17,
            _ => reject[4].kind = K_GENERIC,
        }
        assert_eq!(classify(&reject), None);
    }
    ops[4].x = A_SBB;
    let mut words = [1u64];
    let mut cpu = input();
    cpu.gpr[7] = words.as_mut_ptr() as u64;
    check(&ops, &cpu, 4, &mut words);
}

#[test]
fn scalar_resolved_loads_reread_both_widths_and_stop_at_each_guard() {
    let mut ops = decode(&[
        0x3b, 0xc2, // cmp eax,edx
        0x4c, 0x8b, 0x15, 0x78, 0x56, 0x34, 0x12, // mov r10,[rip+0x12345678]
        0x8b, 0x0d, 0xf1, 0xff, 0xff, 0xff, // mov ecx,[rip-15]
        0x4c, 0x89, 0xd0, // mov rax,r10
        0x11, 0xc1, // adc ecx,eax
    ]);
    assert_eq!(ops[1].disp as u64, BASE + 9 + 0x1234_5678);
    assert_eq!(ops[2].disp as u64, BASE);
    for op in &ops[1..=2] {
        assert_eq!((op.kind, op.base, op.index), (K_MOV_RM, RNONE, RNONE));
    }
    let mut words = [0u64; 6];
    let base = words.as_mut_ptr() as i64;
    for track in [0, 1] {
        let mut cpu = input();
        cpu.jx.lb_on = track;
        for skew in 0..32 {
            ops[1].disp = base + skew;
            ops[2].disp = base + skew + 3;
            let mut tokens = Box::default();
            let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
            assert_eq!(scalar::count(tag), 4);
            for value in [0xf2a4_0c3b_8571_9960u64, u64::MAX, 0, 0xa1c0_3512] {
                words.fill(value);
                let mut expected = cpu.clone();
                for op in &ops[..4] {
                    assert!(matches!(unsafe { exec(&mut expected, op) }, Fx::Done));
                }
                let mut actual = cpu.clone();
                let n =
                    unsafe { scalar::run(&mut actual, ops.as_ptr(), tokens.as_ptr(), tag, mask) };
                assert_eq!(n, 4);
                same(&actual, &expected);
            }
        }
        for bad in [0, 0xffff, (1i64 << 47) - 7, 1 << 48, -1] {
            for index in 1..=2 {
                let mut blocked = ops.clone();
                blocked[index].disp = bad;
                check(&blocked, &cpu, index, &mut words);
            }
        }
        for flag in [B_ADDR32, B_GS, B_GS | B_ADDR32] {
            let mut other = ops.clone();
            other[1].base |= flag;
            assert!(scalar::prepare(&other, &mut Box::default(), 0, other.len()).is_none());
        }
    }
}

#[test]
fn scalar_resolved_movsxd_sign_extends_each_fresh_word() {
    let mut ops = decode(&[
        0x4c, 0x63, 0x15, 0xf9, 0xff, 0xff, 0xff, // movsxd r10,[rip-7]
        0xff, 0xe0, // jmp rax
    ]);
    assert_eq!(
        (ops[0].kind, ops[0].base, ops[0].index),
        (K_MOVSX_RM, RNONE, RNONE)
    );
    assert_eq!(ops[0].disp as u64, BASE);
    let mut words = [0u64; 3];
    let base = words.as_mut_ptr() as i64;
    for track in [0, 1] {
        for skew in 0..8 {
            ops[0].disp = base + skew;
            let mut tokens = Box::default();
            let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
            for value in [i32::MIN, -1, 0, i32::MAX] {
                unsafe { ((base + skew) as *mut i32).write_unaligned(value) };
                let mut cpu = input();
                cpu.jx.lb_on = track;
                let n = unsafe { scalar::run(&mut cpu, ops.as_ptr(), tokens.as_ptr(), tag, mask) };
                assert_eq!(n, 1);
                assert_eq!(cpu.gpr[10], value as u64);
                check(&ops, &cpu, 1, &mut words);
            }
        }
    }
    for invalid in [0, 0xffff, (1i64 << 47) - 7, -1] {
        ops[0].disp = invalid;
        check(&ops, &input(), 0, &mut words);
    }
    for flag in [B_ADDR32, B_GS] {
        ops[0].base = RNONE | flag;
        assert!(scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none());
    }
}

#[test]
fn scalar_relative_offsets_preserve_the_base_guard_and_signed_sum() {
    let mut ops = assemble(|a| {
        a.sub(r10, r11).unwrap();
        a.lea(rcx, qword_ptr(rdx)).unwrap();
        a.movsxd(rax, dword_ptr(rcx + r13 * 4)).unwrap();
        a.add(rax, rcx).unwrap();
        a.mov(qword_ptr(rdi), rax).unwrap();
        a.jmp(rax).unwrap();
    });
    // Model an already resolved IP-relative LEA with the table in writable
    // storage. Never cache the offsets read from that storage.
    ops[1].base = RNONE;
    let mut words = [0x1234_0000_0000_0000u64; 6];
    let ptr = words.as_mut_ptr() as u64;
    for index in [13, 0] {
        ops[2].index = index;
        let mut tokens = Box::default();
        let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        assert_eq!(scalar::count(tag), 5);
        assert_eq!(tokens[1] as u8, 41 | 128);
        assert_eq!(tokens[1] >> 12, 3);
        for offset in [0, 1, -5, i32::MIN, i32::MAX] {
            for align in 0..16 {
                let base = ptr + align;
                unsafe { core::ptr::write_unaligned((base + 8) as *mut i32, offset) };
                for track in [0, 1] {
                    let mut cpu = input();
                    cpu.jx.lb_on = track;
                    cpu.gpr[index as usize] = 2;
                    for (address, dst, done) in
                        [(base, ptr + 32, 5), (base, 0, 4), (0, ptr + 32, 2)]
                    {
                        ops[1].disp = address as i64;
                        cpu.gpr[7] = dst;
                        check(&ops, &cpu, done, &mut words);
                    }
                }
            }
        }
    }
    // Changing the jump register or using the new base as the index
    // still admits the three-op lookup without an edge specialization.
    for index_alias in [false, true] {
        let mut other = ops.clone();
        if index_alias {
            other[2].index = other[1].r0;
        } else {
            other[5].r0 = 11;
        }
        let mut tokens = Box::default();
        scalar::prepare(&other, &mut tokens, 0, other.len()).unwrap();
        assert_eq!(tokens[1] >> 12, 1);
    }
    for i in 0..9 {
        let mut other = ops.clone();
        match i {
            0 => other[1].w = 32,
            1 => other[1].base = 2,
            2 => other[2].r0 = 1,
            3 => other[2].base = 2,
            4 => other[2].index = RNONE,
            5 => other[2].x = (1 << 6) | 32,
            6 => other[2].disp = -4,
            7 => other[3].w = 32,
            _ => other[3].r1 = 3,
        }
        let mut tokens = Box::default();
        if scalar::prepare(&other, &mut tokens, 0, other.len()).is_some() {
            assert!(
                tokens[1] as u8 != (41 | 128) || tokens[1] >> 12 == 0,
                "case {i}"
            );
        }
    }
}

#[test]
fn scalar_cursor_refill_preserves_guard_prefixes_aliasing_and_live_shift_flags() {
    let mut words = [0u64; 20];
    let base = words.as_mut_ptr() as u64;
    for out in [r11, r8, rdx, rbp] {
        let ops = assemble(|a| {
            a.cmp(rax, rax).unwrap();
            a.cmove(rcx, rsi).unwrap();
            a.mov(edx, ecx).unwrap();
            a.shr(edx, 3).unwrap();
            a.mov(r11, qword_ptr(rbp - 32)).unwrap();
            a.sub(r11, rdx).unwrap();
            a.mov(qword_ptr(rbp - 32), r11).unwrap();
            a.mov(out, qword_ptr(r11)).unwrap();
            a.or(out, 1).unwrap();
            a.and(cl, 7).unwrap();
            a.shl(out, cl).unwrap();
            a.mov(rax, out).unwrap();
            a.adc(ebx, 1).unwrap();
        });
        let mut tokens = Box::default();
        let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        assert_eq!(scalar::count(tag), 12);
        assert_eq!(tokens[2] as u8, 40 | 128);
        for count in [
            0u64,
            1,
            2,
            7,
            8,
            15,
            32,
            63,
            0xffff_ffff,
            0xeeee_ffff_ffff_fff8,
        ] {
            for align in 0..8 {
                let slot = base + 80 + align;
                for (frame, dest, done) in [
                    (slot, base + align, 12),
                    (slot, slot, 12), // the cursor store changes the load
                    (slot, slot - 3, 12),
                    (slot, 3, 7),
                    (slot, u64::MAX, 7),
                    (slot, (1 << 47) - 7, 7),
                    (0, base, 4),
                    (u64::MAX, base, 4),
                ] {
                    for track in [0, 1] {
                        let mut cpu = input();
                        cpu.jx.lb_on = track;
                        cpu.gpr[6] = count;
                        cpu.gpr[5] = frame.wrapping_add(32);
                        words.fill(0x8f20_1165_ffff_fffe);
                        let before = dest.wrapping_add(u64::from(count as u32 >> 3));
                        unsafe { core::ptr::write_unaligned(slot as *mut u64, before) };
                        check(&ops, &cpu, done, &mut words);
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_cursor_refill_requires_the_exact_memory_and_register_dependencies() {
    let ops = assemble(|a| {
        a.mov(r8d, ecx).unwrap();
        a.shr(r8d, 3).unwrap();
        a.mov(r9, qword_ptr(rbp + 0x118)).unwrap();
        a.sub(r9, r8).unwrap();
        a.mov(qword_ptr(rbp + 0x118), r9).unwrap();
        a.mov(rax, qword_ptr(r9)).unwrap();
        a.or(rax, 1).unwrap();
        a.and(cl, 7).unwrap();
        a.shl(rax, cl).unwrap();
        a.adc(ebx, 1).unwrap();
    });
    let fused = |ops: &[FastOp]| {
        let mut tokens = Box::default();
        scalar::prepare(ops, &mut tokens, 0, ops.len()).is_some() && tokens[0] as u8 == 40 | 128
    };
    assert!(fused(&ops));
    for n in 2..ops.len() {
        assert!(!fused(&ops[..n]));
    }
    for edit in 0..22 {
        let mut other = ops.clone();
        match edit {
            0 => other[0].w = 64,
            1 => other[0].r1 = 10,
            2 => other[1].imm = 4,
            3 => other[1].x = S_SAR,
            4 => other[2].index = 3,
            5 => other[2].w = 32,
            6 => other[3].r1 = 2,
            7 => other[3].x = A_ADD,
            8 => other[4].disp += 1,
            9 => other[4].index = 9,
            10 => other[4].r1 = 5,
            11 => other[5].disp = 4,
            12 => other[5].index = 0,
            13 => other[5].base = 8,
            14 => other[6].imm = 0,
            15 => other[7].imm = 31,
            16 => other[7].w = 32,
            17 => other[8].x = S_SHR,
            18 => other[8].r0 = 1,
            19 | 20 => {
                let alias = if edit == 19 { 8 } else { 9 };
                other[2].base = alias;
                other[4].base = alias;
            }
            _ => {
                for i in [5, 6, 8] {
                    other[i].r0 = 1;
                }
            }
        }
        assert!(!fused(&other), "edit={edit}");
    }
}

#[test]
fn scalar_shift_count_and_tag_preserves_both_destinations_and_final_flags() {
    for dst in [ecx, r8d, ebx] {
        for shift in 1..64 {
            for mask in [0x20, -1, i32::MIN] {
                let ops = assemble(|a| {
                    a.shr(rbx, shift).unwrap();
                    a.tzcnt(dst, ebx).unwrap();
                    a.or(dst, mask).unwrap();
                    a.ret().unwrap();
                });
                let mut tokens = Box::default();
                scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
                assert_eq!(tokens[0] as u8, 67 | 128);
                for track in [0, 1] {
                    for src in [0, u64::MAX, 1 << shift, 1 << 63, 0x9ff1_ba51_0000_8408] {
                        let mut cpu = input();
                        cpu.jx.lb_on = track;
                        cpu.gpr[3] = src;
                        check(&ops, &cpu, 3, &mut []);
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_refill_can_save_the_old_cursor_and_restart_at_each_failed_read() {
    let mut data = [0u64; 8];
    let base = data.as_mut_ptr() as u64;
    for output in [rax, rbx, r8] {
        let ops = assemble(|a| {
            a.mov(edx, ecx).unwrap();
            a.shr(edx, 3).unwrap();
            a.mov(rax, r8).unwrap();
            a.mov(r8, qword_ptr(rbp + 16)).unwrap();
            a.sub(r8, rdx).unwrap();
            a.mov(qword_ptr(rbp + 16), r8).unwrap();
            a.mov(output, qword_ptr(r8)).unwrap();
            a.or(output, 1).unwrap();
            a.and(cl, 7).unwrap();
            a.shl(output, cl).unwrap();
            a.adc(edi, 1).unwrap();
        });
        let fused = |ops: &[FastOp]| {
            let mut tokens = Box::default();
            scalar::prepare(ops, &mut tokens, 0, ops.len()).is_some() && tokens[0] as u8 == 68 | 128
        };
        assert!(fused(&ops));
        for align in 0..8 {
            let slot = base + 32 + align;
            for (address, value, done) in [
                (0u64, base, 3),
                (slot, 0, 6),
                (slot, u64::MAX, 6),
                (slot, slot, 10),
                (slot, base + align, 10),
            ] {
                for count in [0u64, 7, 8, 32, 63, 255, u64::MAX] {
                    for track in [0, 1] {
                        let mut cpu = input();
                        cpu.jx.lb_on = track;
                        cpu.gpr[1] = count;
                        cpu.gpr[5] = address.wrapping_sub(16);
                        data.fill(0x0011_ee22_9fef_0080);
                        let before = value.wrapping_add(u64::from(count as u32 >> 3));
                        unsafe { core::ptr::write_unaligned(slot as *mut u64, before) };
                        check(&ops, &cpu, done, &mut data);
                    }
                }
            }
        }
        assert!(!fused(&ops[..10]));
        for edit in 0..6 {
            let mut other = ops.clone();
            match edit {
                0 => other[2].r1 = 2,
                1 => other[2].w = 32,
                2..=5 => other[2].r0 = [1, 2, 5, 8][edit - 2],
                _ => unreachable!(),
            }
            assert!(!fused(&other));
        }
    }
}

fn byte_stream_ops(branch: bool) -> Vec<FastOp> {
    assemble(|a| {
        a.cmp(edi, 0).unwrap();
        a.movzx(eax, byte_ptr(rsi)).unwrap();
        a.mov(ecx, edx).unwrap();
        a.shl(eax, cl).unwrap();
        a.add(eax, r13d).unwrap();
        a.movzx(r13d, byte_ptr(rsi + 1)).unwrap();
        a.lea(ecx, ptr(rdx + 8)).unwrap();
        a.shl(r13d, cl).unwrap();
        a.add(rsi, 2).unwrap();
        a.add(r13d, eax).unwrap();
        a.or(edx, 16).unwrap();
        a.mov(r8d, r13d).unwrap();
        a.and(r8d, r14d).unwrap();
        a.movzx(ecx, byte_ptr(rbx + r8 * 4 + 1)).unwrap();
        a.shr(r13d, cl).unwrap();
        a.lea(rax, ptr(rbx + r8 * 4)).unwrap();
        a.sub(edx, ecx).unwrap();
        a.movzx(ecx, byte_ptr(rbx + r8 * 4)).unwrap();
        a.test(cl, cl).unwrap();
        if branch {
            a.je(BASE).unwrap();
        } else {
            a.adc(edi, 1).unwrap();
        }
    })
}

#[test]
fn scalar_byte_stream_keeps_both_adds_live_and_reads_the_current_table() {
    let mut data = [0u64; 20];
    let start = data.as_mut_ptr() as u64;
    for branch in [false, true] {
        let ops = byte_stream_ops(branch);
        let mut tokens = Box::default();
        let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        assert_eq!(scalar::count(tag), 19);
        assert_eq!(tokens[1] as u8, 70 | 128);
        assert_eq!(tokens[11] as u8, 66 | 128);
        // Use a flag-consuming continuation. The following OR in the
        // combined block proves the earlier flags dead at this cut.
        let mut pair = ops[..11].to_vec();
        pair[10] = assemble(|a| a.adc(edi, 1).unwrap())[0];
        for track in [0, 1] {
            for n in 0..=255u64 {
                let mut cpu = input();
                cpu.jx.lb_on = track;
                cpu.gpr[2] = 0x8822_1188_ffff_ff00 | n;
                cpu.gpr[3] = start + 1 + (n & 7);
                cpu.gpr[6] = start + 120 + (n & 15);
                cpu.gpr[13] = 0xdabc_7712_ff00_00feu64.rotate_left(n as u32);
                cpu.gpr[14] = 0xabba_eec1_0000_000f;
                // Change both inputs on every visit, including zero-length
                // and modulo-32 shifts and both signs of the tested tag.
                data.fill(u64::from_le_bytes([n as u8; 8]));
                data[15..].fill((!n).wrapping_mul(0x7f30_c871_9add_e187));
                check(&pair, &cpu, 10, &mut data);
                check(&ops, &cpu, 19, &mut data);
                check(&ops[11..], &cpu, 8, &mut data);
            }
        }
    }
}

#[test]
fn scalar_byte_stream_declines_before_either_read_and_keeps_previous_flags() {
    let ops = byte_stream_ops(true);
    let mut data = [0xcc33_fbee_00ff_7110u64; 2];
    let start = data.as_mut_ptr() as u64;
    for bad in [0, 0xffff, (1u64 << 47) - 8, (1u64 << 47) - 1, u64::MAX] {
        for track in [0, 1] {
            let mut cpu = input();
            cpu.jx.lb_on = track;
            cpu.gpr[14] = 0;
            cpu.gpr[6] = bad;
            cpu.gpr[3] = start;
            check(&ops, &cpu, 1, &mut data);
            cpu.gpr[6] = start;
            cpu.gpr[3] = bad;
            check(&ops, &cpu, 11, &mut data);
        }
    }
}

#[test]
fn scalar_byte_stream_requires_the_complete_address_and_operation_chain() {
    let ops = byte_stream_ops(true);
    for (start, n, token) in [(1, 9, 70 | 128), (11, 8, 66 | 128)] {
        let fused = |slice: &[FastOp]| {
            let mut tokens = Box::default();
            scalar::prepare(slice, &mut tokens, 0, slice.len()).is_some()
                && tokens[0] as u8 == token
        };
        let window = &ops[start..];
        assert!(fused(window));
        for len in 2..=n {
            assert!(!fused(&window[..len]));
        }
        for i in 0..n {
            let mut other = window.to_vec();
            other[i].kind = K_NOP;
            assert!(!fused(&other), "start={start} op={i}");
        }
    }
    for edit in 0..16 {
        let mut other = ops.clone();
        match edit {
            0 => other[1].index = 3,
            1 => other[3].x = S_SHR,
            2 => other[4].r1 = 12,
            3 => other[5].disp = -1,
            4 => other[6].disp = 9,
            5 => other[8].imm = 1,
            6 => other[9].w = 64,
            7 => {
                other[2].r1 = 6;
                other[6].base = 6;
            }
            8 => other[12].r1 = 13,
            9 => other[13].x = (1 << 6) | 8,
            10 => other[13].disp = 0,
            11 => other[14].x = S_SAR,
            12 => other[15].r0 = 2,
            13 => other[16].r1 = 4,
            14 => other[17].base = 7,
            15 => other[18].w = 32,
            _ => unreachable!(),
        }
        let mut tokens = Box::default();
        if scalar::prepare(&other, &mut tokens, 0, other.len()).is_some() {
            let (i, token) = if edit < 8 {
                (1, 70 | 128)
            } else {
                (11, 66 | 128)
            };
            assert_ne!(tokens[i] as u8, token, "edit={edit}");
        }
    }
}

fn field_ops() -> Vec<FastOp> {
    assemble(|a| {
        a.movzx(r8d, word_ptr(rbx + rax * 8 - 8)).unwrap();
        // The second read overwrites its own index.
        a.movzx(eax, byte_ptr(rbx + rax * 8 - 5)).unwrap();
        a.add(edx, eax).unwrap();
        a.mov(ecx, edx).unwrap();
        a.neg(cl).unwrap();
        a.mov(r9, r15).unwrap();
        a.shr(r9, cl).unwrap();
        a.mov(r14, -1i64).unwrap();
        a.mov(ecx, eax).unwrap();
        a.shl(r14, cl).unwrap();
        a.not(r14).unwrap();
        a.and(r14, r9).unwrap();
        a.add(r14, r8).unwrap();
        a.adc(ebx, 1).unwrap();
    })
}

#[test]
fn scalar_table_field_matches_ordered_reads_shift_counts_and_wrapping_positions() {
    let ops = field_ops();
    let mut tokens = Box::default();
    let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    assert_eq!(scalar::count(tag), 13);
    assert_eq!(tokens[0] as u8, 106 | 128);
    let mut bytes = [0xffu8; 16];
    let start = bytes.as_mut_ptr() as u64;
    for track in [0, 1] {
        let mut cpu = input();
        cpu.jx.lb_on = track;
        cpu.gpr[0] = 1;
        for offset in 0..8 {
            cpu.gpr[3] = start + offset;
            for width in 0u8..=255 {
                // Vary every byte alignment, including a crossing halfword.
                bytes[offset as usize + 3] = width;
                let original = bytes;
                for pos in [0, 1, 63, 64, u32::MAX as u64, u64::MAX - 31] {
                    cpu.gpr[2] = pos;
                    cpu.gpr[15] = 0xf00d_abcd_abc0_def1u64.rotate_left(pos as u32);
                    check(&ops, &cpu, 13, &mut []);
                }
                assert_eq!(bytes, original);
            }
        }
        // The first address can fit while the second does not. Decline
        // both before the first read. No memory access is safe here.
        for bad in [0, 0xffff, (1u64 << 47) - 10, (1u64 << 47) - 8, u64::MAX] {
            cpu.gpr[3] = bad;
            check(&ops, &cpu, 0, &mut []);
        }
    }
}

#[test]
fn scalar_table_field_requires_both_addresses_and_exact_consumers() {
    let ops = field_ops();
    let fused = |ops: &[FastOp]| {
        let mut tokens = Box::default();
        scalar::prepare(ops, &mut tokens, 0, ops.len()).is_some() && tokens[0] as u8 == 106 | 128
    };
    assert!(fused(&ops));
    for len in 2..ops.len() {
        assert!(!fused(&ops[..len]));
    }
    for edit in 0..18 {
        let mut other = ops.clone();
        match edit {
            0 => other[0].x ^= 8 ^ 16,
            1 => other[0].r0 = 3,
            2 => other[0].r0 = 0,
            3 => other[0].w = 64,
            4 => other[1].index = 7,
            5 => other[1].base = 10,
            6 => other[1].x ^= 1 << 6,
            7 => other[1].disp -= 1,
            8 => other[1].r0 = 8,
            9 => other[2].r1 = 3,
            10 => other[2].x = A_SUB,
            11 => other[3].r1 = 7,
            12 => other[5].r1 = 8,
            13 => other[8].r1 = 7,
            14 => other[9].x = S_SHR,
            15 => other[12].r1 = 9,
            16 => other[12].w = 32,
            17 => other[12].r0 = 1,
            _ => unreachable!(),
        }
        assert!(!fused(&other), "edit {edit}");
    }
}

#[test]
fn scalar_extract_keeps_the_shifted_source_and_variable_width_mask() {
    // The position or stream can reuse an output. Both are consumed
    // before the first write to either result.
    for (position, stream) in [(r13d, r15), (r9d, r15), (r13d, r9), (r14d, r14)] {
        let ops = assemble(|a| {
            a.mov(ecx, position).unwrap();
            a.neg(cl).unwrap();
            a.mov(r9, stream).unwrap();
            a.shr(r9, cl).unwrap();
            a.mov(r14, -1i64).unwrap();
            a.mov(ecx, eax).unwrap();
            a.shl(r14, cl).unwrap();
            a.not(r14).unwrap();
            a.and(r14, r9).unwrap();
            a.adc(ebx, 1).unwrap();
        });
        let mut tokens = Box::default();
        let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        assert_eq!(scalar::count(tag), 9);
        assert_eq!(tokens[0] as u8, 90 | 128);
        for track in [0, 1] {
            for pos in 0..=255u64 {
                for width in [0, 1, 7, 15, 31, 32, 63, 64, 65, 127, 255, u32::MAX as u64] {
                    let mut cpu = input();
                    cpu.jx.lb_on = track;
                    cpu.gpr[0] = 0xcafe_0000_0000_0000 | width;
                    cpu.gpr[ops[2].r1 as usize] =
                        0x91af_0420_56f9_7214u64.rotate_left(width as u32);
                    cpu.gpr[ops[0].r1 as usize] = 0x8765_1234_abcd_9800 | pos;
                    check(&ops, &cpu, 9, &mut []);
                }
            }
        }
    }
}

#[test]
fn scalar_extract_rejects_modified_counts_masks_and_aliases() {
    let ops = assemble(|a| {
        a.mov(ecx, r13d).unwrap();
        a.neg(cl).unwrap();
        a.mov(r9, r15).unwrap();
        a.shr(r9, cl).unwrap();
        a.mov(r14, -1i64).unwrap();
        a.mov(ecx, eax).unwrap();
        a.shl(r14, cl).unwrap();
        a.not(r14).unwrap();
        a.and(r14, r9).unwrap();
        a.adc(ebx, 1).unwrap();
    });
    let fused = |ops: &[FastOp]| {
        let mut tokens = Box::default();
        scalar::prepare(ops, &mut tokens, 0, ops.len()).is_some() && tokens[0] as u8 == 90 | 128
    };
    assert!(fused(&ops));
    for n in 2..ops.len() {
        assert!(!fused(&ops[..n]));
    }
    for edit in 0..23 {
        let mut other = ops.clone();
        match edit {
            0 => other[0].w = 64,
            1 => other[0].r0 = 12,
            2 => other[1].kind = K_NOT_R,
            3 => other[1].w = 16,
            4 => other[2].r1 = 1,
            5 => other[2].w = 32,
            6 => other[3].x = S_SAR,
            7 => other[3].r0 = 2,
            8 => other[4].imm = 0xffff_ffff,
            9 => other[4].w = 32,
            10 => other[5].r1 = 1,
            11 => other[5].r1 = 9,
            12 => other[5].r1 = 14,
            13 => other[5].r0 = 8,
            14 => other[5].w = 64,
            15 => other[6].x = S_SHR,
            16 => other[6].w = 32,
            17 => other[7].kind = K_NEG_R,
            18 => other[7].r0 = 9,
            19 => other[8].x = A_OR,
            20 => other[8].r1 = 2,
            21 | 22 => {
                for i in [4, 6, 7, 8] {
                    other[i].r0 = if edit == 21 { 1 } else { 9 };
                }
            }
            _ => unreachable!(),
        }
        assert!(!fused(&other), "edit={edit}");
    }
}

#[test]
fn scalar_table_emit_preserves_aliased_words_and_retires_each_guard_once() {
    let ops = assemble(|a| {
        a.cmp(rax, rax).unwrap();
        a.cmove(r12, r11).unwrap();
        a.mov(rcx, r12).unwrap();
        a.shr(rcx, 60).unwrap();
        a.mov(edx, dword_ptr(r9 + rcx * 4)).unwrap();
        a.mov(word_ptr(r10), dx).unwrap();
        a.mov(ecx, edx).unwrap();
        a.shr(ecx, 16).unwrap();
        a.shl(r12, cl).unwrap();
        a.adc(ebx, 1).unwrap();
    });
    let mut tokens = Box::default();
    let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    assert_eq!(scalar::count(tag), 9);
    assert_eq!(tokens[2] as u8, 30 | 128);
    let mut words = [0u64; 18];
    let p = words.as_mut_ptr() as u64;
    for count in [0u32, 1, 2, 7, 16, 31, 32, 63, 64, 127, 128, 255, 65535] {
        for skew in 0..8 {
            let src = p + 64 + skew;
            for (table, out, done) in [
                (src, p + skew, 9),
                (src, src, 9),
                (src, src + 1, 9),
                (src, src + 2, 9), // overwrites both bytes supplying the shift
                (src, 0, 5),
                (src, u64::MAX, 5),
                (src, (1 << 47) - 7, 5),
                (0, src, 4),
                (u64::MAX, src, 4),
                ((1 << 47) - 7, src, 4),
            ] {
                for track in [0, 1] {
                    for index in [0, 1, 7, 15] {
                        let mut cpu = input();
                        cpu.jx.lb_on = track;
                        cpu.gpr[9] = table.wrapping_sub(4 * index);
                        cpu.gpr[10] = out;
                        cpu.gpr[11] = (index << 60) | 0x0a98_7654_3210_fedc;
                        words.fill(0x6b11_abcd_affe_1234);
                        unsafe {
                            core::ptr::write_unaligned(src as *mut u32, (count << 16) | 0xbf29)
                        };
                        check(&ops, &cpu, done, &mut words);
                    }
                }
            }
        }
    }
}

#[test]
fn scalar_table_emit_requires_full_dependencies_and_bounds() {
    let ops = assemble(|a| {
        a.mov(rcx, r8).unwrap();
        a.shr(rcx, 53).unwrap();
        a.mov(esi, dword_ptr(r13 + rcx * 4)).unwrap();
        a.mov(word_ptr(rdi), si).unwrap();
        a.mov(ecx, esi).unwrap();
        a.shr(ecx, 16).unwrap();
        a.shl(r8, cl).unwrap();
        a.adc(ebx, 1).unwrap();
    });
    let fused = |ops: &[FastOp]| {
        let mut tokens = Box::default();
        scalar::prepare(ops, &mut tokens, 0, ops.len()).is_some() && tokens[0] as u8 == 30 | 128
    };
    assert!(fused(&ops));
    for n in 2..ops.len() {
        assert!(!fused(&ops[..n]));
    }
    for edit in 0..23 {
        let mut other = ops.clone();
        match edit {
            0 => other[0].w = 32,
            1 => other[0].r0 = 2,
            2 => other[1].imm = 0,
            3 => other[1].x = S_SAR,
            4 => other[2].index = 2,
            5 => other[2].w = 64,
            6 => other[2].base = 1,
            7 => other[2].disp = 1,
            8 => other[2].x = 1 << 6,
            9 => other[3].w = 8,
            10 => other[3].r1 = 3,
            11 => other[3].base = 1,
            12 => other[3].index = 7,
            13 => other[3].disp = 3,
            14 => other[4].r0 = 8,
            15 => other[4].w = 64,
            16 => other[4].r1 = 5,
            17 => other[5].imm = 8,
            18 => other[5].w = 64,
            19 => other[6].x = S_SHR,
            20 => other[6].r0 = 6,
            21 => other[3].base = 6,
            _ => {
                other[2].r0 = 8;
                other[3].r1 = 8;
                other[4].r1 = 8;
            }
        }
        assert!(!fused(&other), "edit={edit}");
    }
}

#[test]
fn scalar_fused_table_shift_retains_pending_producer_and_runs_the_actual_accesses() {
    let ops = assemble(|a| {
        a.add(r10, r11).unwrap();
        for i in 0..2 {
            a.mov(rcx, r9).unwrap();
            a.shr(rcx, 60).unwrap();
            a.movzx(ecx, word_ptr(rsi + rcx * 2 + 6)).unwrap();
            a.shl(r9, cl).unwrap();
            a.mov(byte_ptr(rdi + i), ch).unwrap();
        }
        a.adc(ebx, 1).unwrap();
    });
    let mut tokens = Box::default();
    let (tag, _) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    assert_eq!(scalar::count(tag), 11);
    assert_eq!(tokens[1] as u8, 39 | 128);
    assert_eq!(tokens[6] as u8, 39 | 128);
    let mut words = [0u64; 10];
    let p = words.as_mut_ptr() as u64;
    for shift in [0u64, 1, 2, 7, 31, 32, 63, 64, 127, 128, 255] {
        words.fill((0x9300 | shift) * 0x0001_0001_0001_0001);
        for stream in [0, 0x1234_5678_90ab_cdef, u64::MAX] {
            let mut cpu = input();
            cpu.gpr[9] = stream;
            cpu.last_bits[9] = 16;
            for (base, dest, done) in [
                (p, p + 6, 11), // store to the next table entry's low byte
                (p, p + 64, 11),
                (p + 1, p + 64, 1),
                (0, p + 64, 1),
                (p, 0, 5), // stop after the shift and before the store
            ] {
                cpu.gpr[6] = base;
                cpu.gpr[7] = dest;
                check(&ops, &cpu, done, &mut words);
            }
        }
    }
    for i in 0..9 {
        let mut other = ops.clone();
        match i {
            0 => other[1].w = 32,
            1 => other[1].r1 = 1,
            2 => other[2].x = S_SAR,
            3 => other[3].x = 16,
            4 => other[3].index = 9,
            5 => other[3].base = 1,
            6 => other[4].x = S_SHR,
            7 => other[4].r0 = 11,
            _ => other[4].w = 32,
        }
        scalar::prepare(&other, &mut tokens, 0, other.len()).unwrap();
        assert_ne!(tokens[1] as u8, 39 | 128);
    }
}

#[test]
fn scalar_byte_and_word_updates_supersede_only_earlier_conditional_writes() {
    let ops = assemble(|a| {
        a.cmp(r9, r10).unwrap();
        a.cmova(rax, r11).unwrap();
        a.not(ax).unwrap();
        a.mov(bl, al).unwrap();
        a.neg(al).unwrap();
        a.mov(edi, ebx).unwrap();
        a.sub(bx, di).unwrap();
        a.xor(al, bl).unwrap();
        a.add(ax, -8).unwrap();
        a.and(cl, 31).unwrap();
        a.shl(rax, cl).unwrap();
        a.mov(r11, qword_ptr(rsi)).unwrap();
        a.adc(r8, r9).unwrap();
    });
    let mut words = [0x7abc_3091_edef_82f1u64; 2];
    let mut cpu = input();
    for tracking in [0, 1] {
        cpu.jx.lb_on = tracking;
        for first in [0, u64::MAX] {
            cpu.gpr[9] = first;
            for count in [0, 1, 7, 30, 31, 32, 63, 64, 255] {
                cpu.gpr[1] = 0x9876_ffff_ffff_ab00 | count;
                let base = words.as_mut_ptr() as u64;
                for (p, done) in [(base, 12), (base + 1, 12), (0, 11)] {
                    cpu.gpr[6] = p;
                    check(&ops, &cpu, done, &mut words);
                }
            }
        }
    }
}

#[test]
fn scalar_bit_tests_mask_the_index_and_replace_only_carry() {
    let mut ops = assemble(|a| {
        a.cmp(al, 0x7f).unwrap();
        a.imul_2(r8, r9).unwrap();
        a.bsr(r11, r12).unwrap();
        a.bt(rax, rcx).unwrap();
        a.mov(r14d, dword_ptr(rdi)).unwrap();
        a.adc(ebx, ecx).unwrap();
    });
    assert_eq!(ops[3].kind, K_BT_RR);
    let mut words = [0x1111_1111_8888_8888];
    let mut cpu = input();
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        for width in [16, 32, 64] {
            for kind in [K_BT_RR, K_BT_RI] {
                ops[3].kind = kind;
                ops[3].w = width;
                for i in 0..=255 {
                    ops[3].imm = i;
                    cpu.gpr[1] = (!0xff) | i;
                    cpu.gpr[8] = i ^ 1;
                    cpu.gpr[9] = i64::MIN as u64;
                    cpu.gpr[12] = i & 1;
                    for value in [0, !0, 0xd10a_a5b3_6c9f_1208u64.rotate_right(i as u32)] {
                        cpu.gpr[0] = value;
                        cpu.gpr[7] = 0;
                        check(&ops, &cpu, 4, &mut words);
                        cpu.gpr[7] = words.as_mut_ptr() as u64;
                        check(&ops, &cpu, 5, &mut words);
                    }
                }
            }
        }
    }
    // A BT between CMP and a carry consumer invalidates the CMP proof.
    let mut unsafe_proof = assemble(|a| {
        a.cmp(rax, rdx).unwrap();
        a.bt(ecx, ebx).unwrap();
        a.cmovb(r9d, r10d).unwrap();
        a.mov(r10d, ebx).unwrap();
        a.adc(ebx, ecx).unwrap();
    });
    for kind in [K_BT_RR, K_BT_RI] {
        unsafe_proof[1].kind = kind;
        assert!(
            scalar::prepare(&unsafe_proof, &mut Box::default(), 0, unsafe_proof.len()).is_none()
        );
    }
}

#[test]
fn scalar_bit_scans_keep_zero_input_widths_and_reject_unsupported_consumers() {
    let mut ops = assemble(|a| {
        a.bsr(ecx, eax).unwrap();
        a.mov(edi, ecx).unwrap();
        a.shr(edi, 3).unwrap();
        a.mov(byte_ptr(rsi), cl).unwrap();
        a.adc(edx, ecx).unwrap();
    });
    let mut words = [0u64; 1];
    let mut cpu = input();
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    cpu.last_bits[1] = 8;
    for kind in [K_BSF_RR, K_BSR_RR, K_LZCNT_RR, K_TZCNT_RR] {
        for bits in [32, 64] {
            ops[0].kind = kind;
            ops[0].w = bits;
            for src in [0, 1, 4, 0x8000_0000, 1 << 32, 1 << 63, u64::MAX] {
                for track in [0, 1] {
                    cpu.jx.lb_on = track;
                    cpu.gpr[0] = src;
                    check(&ops, &cpu, 4, &mut words);
                }
            }
        }
    }
    for i in 0..8 {
        let mut invalid = ops.clone();
        match i {
            0 => invalid[0].w = 16,
            1 => invalid[1].kind = K_CMOV_RR,
            2 => invalid[1].kind = K_GENERIC,
            3 => invalid[1].r0 = 4,
            4 => invalid[0].r1 = 16,
            5 => invalid[2].kind = K_INC_R,
            6 => invalid[2].imm = 0,
            _ => {
                invalid[2].kind = K_ALU_RI;
                invalid[2].x = A_ADC;
            }
        }
        assert!(scalar::prepare(&invalid, &mut Box::default(), 0, invalid.len()).is_none());
    }
}

#[test]
fn scalar_loads_cover_every_alignment_and_crossing_with_live_flags() {
    let mut words =
        core::array::from_fn::<_, 16, _>(|i| 0x81fa_73ac_6def_1234u64.rotate_left(i as u32 * 13));
    let mut cpu = input();
    let mut ops = assemble(|a| {
        a.movzx(eax, word_ptr(rsi)).unwrap();
        a.movsx(rdx, word_ptr(rsi + 1)).unwrap();
        a.movsxd(r9, dword_ptr(rsi + 2)).unwrap();
        a.mov(r10d, dword_ptr(rsi)).unwrap();
        a.mov(r11, qword_ptr(rsi + 1)).unwrap();
        a.add(r11, qword_ptr(rsi)).unwrap();
        a.xor(eax, dword_ptr(rsi)).unwrap();
        a.cmp(r11, qword_ptr(rsi)).unwrap();
        a.adc(eax, edx).unwrap();
    });
    for skew in 0..32 {
        cpu.gpr[6] = words.as_mut_ptr() as u64 + skew;
        for bits in [16, 32, 64] {
            ops[7].w = bits;
            check(&ops, &cpu, 8, &mut words);
        }
    }
}

#[cfg(target_vendor = "apple")]
#[test]
fn scalar_narrow_load_never_touches_the_next_page() {
    let ops = assemble(|a| {
        a.movzx(ebx, word_ptr(rsi - 3)).unwrap();
        a.movsx(r10, word_ptr(rsi - 3)).unwrap();
        a.movsxd(r11, dword_ptr(rsi - 5)).unwrap();
        a.add(ebx, dword_ptr(rsi - 5)).unwrap();
        a.adc(eax, 1).unwrap();
    });
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    let mut cpu = input();
    let result = before_guard_page(|end| unsafe {
        core::ptr::write_bytes(end.sub(5), 0xfc, 5);
        cpu.gpr[6] = end as u64;
        crate::emu::verify::run_guarded(|| {
            scalar::run(&mut cpu, ops.as_ptr(), tokens.as_ptr(), tag, mask)
        })
    });
    assert_eq!(result, Ok(4));
    assert_eq!(cpu.gpr[3], 0xfcfc_fcfcu32.wrapping_add(0xfcfc) as u64);
    assert_eq!(cpu.gpr[10], 0xfcfcu16 as i16 as u64);
    assert_eq!(cpu.gpr[11], 0xfcfc_fcfcu32 as i32 as u64);
}

#[test]
fn scalar_stores_preserve_order_overlaps_and_live_flags_at_every_alignment() {
    let ops = assemble(|a| {
        a.add(rax, 123).unwrap();
        a.mov(word_ptr(rsi + rdi * 2 - 5), ax).unwrap();
        a.mov(dword_ptr(rsi + 1), -3).unwrap();
        a.mov(qword_ptr(rsi), rax).unwrap();
        a.mov(ebx, dword_ptr(rsi + 2)).unwrap();
        a.mov(word_ptr(rsi + 3), -1).unwrap();
        a.mov(dword_ptr(rsi + 2), ecx).unwrap();
        a.mov(qword_ptr(rsi + 5), -127).unwrap();
        a.mov(rax, qword_ptr(rsi + 3)).unwrap();
        a.adc(eax, ebx).unwrap();
    });
    let mut cpu = input();
    let mut words = [0xab19_3afb_3dfe_1234u64; 8];
    cpu.gpr[7] = 3;
    for skew in 0..32 {
        cpu.gpr[6] = words.as_mut_ptr() as u64 + skew;
        for track in [0, 1] {
            cpu.jx.lb_on = track;
            check(&ops, &cpu, 9, &mut words);
        }
    }
}

#[cfg(target_vendor = "apple")]
#[test]
fn scalar_narrow_store_before_guard_page_writes_only_the_original_bytes() {
    let ops = assemble(|a| {
        a.mov(qword_ptr(rsi - 9), rax).unwrap();
        a.mov(dword_ptr(rsi - 5), edx).unwrap();
        a.mov(word_ptr(rsi - 3), -2).unwrap();
        a.mov(word_ptr(rsi - 3), ax).unwrap();
        a.ret().unwrap();
    });
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    let mut cpu = input();
    cpu.gpr[0] = 0x89ab_cdef_1234_5678;
    cpu.gpr[2] = 0x0123_4567;
    let result = before_guard_page(|end| unsafe {
        core::ptr::write_bytes(end.sub(10), 0x7e, 10);
        cpu.gpr[6] = end as u64;
        let run = crate::emu::verify::run_guarded(|| {
            scalar::run(&mut cpu, ops.as_ptr(), tokens.as_ptr(), tag, mask)
        });
        let bytes = core::ptr::read_unaligned(end.sub(10).cast::<[u8; 10]>());
        (run, bytes)
    });
    assert_eq!(
        result,
        (
            Ok(4),
            [0x7e, 0x78, 0x56, 0x34, 0x12, 0x67, 0x45, 0x78, 0x56, 0x7e]
        )
    );
}

#[test]
fn scalar_unsigned_division_checks_the_full_dividend_before_either_write() {
    for wide in [false, true] {
        for reg in [0, 1, 2, 4, 15] {
            let ops = assemble(|a| {
                a.cmp(r12b, r8b).unwrap();
                a.mov(r11, rax).unwrap();
                match (reg, wide) {
                    (0, false) => a.div(eax),
                    (0, true) => a.div(rax),
                    (1, false) => a.div(ecx),
                    (1, true) => a.div(rcx),
                    (2, false) => a.div(edx),
                    (2, true) => a.div(rdx),
                    (4, false) => a.div(esp),
                    (4, true) => a.div(rsp),
                    (_, false) => a.div(r15d),
                    (_, true) => a.div(r15),
                }
                .unwrap();
                a.mov(r9, rax).unwrap();
                a.mov(r10, rdx).unwrap();
                a.jmp(BASE).unwrap();
            });
            for high in [0, 1, 0x8000_0000, 0xffff_ffff, 1u64 << 32, u64::MAX] {
                for divisor in [0, 1, 2, 0x8000_0001, 1u64 << 32, u64::MAX] {
                    let mut cpu = input();
                    cpu.gpr[0] = 0xfedc_9876_ffff_fffd;
                    cpu.gpr[2] = high;
                    cpu.gpr[reg] = divisor;
                    cpu.last_bits[0] = 8;
                    cpu.last_bits[2] = 16;
                    let fits = if wide {
                        cpu.gpr[2] == 0 && divisor != 0
                    } else {
                        (cpu.gpr[2] as u32) < divisor as u32
                    };
                    check(&ops, &cpu, if fits { 5 } else { 2 }, &mut []);
                }
            }
        }
    }
}

#[test]
fn scalar_setcc_uses_the_saved_inputs_after_both_operands_are_overwritten() {
    let mut ops = assemble(|a| {
        a.cmp(rax, rdx).unwrap();
        a.cmovbe(r8, rax).unwrap();
        a.setle(al).unwrap();
        a.seta(dl).unwrap();
        a.setg(r8b).unwrap();
        a.mov(r9, rax).unwrap();
        a.jmp(BASE).unwrap();
    });
    for width in [8, 16, 32, 64] {
        ops[0].w = width;
        let sign = 1u64 << (width - 1);
        for sub in [A_CMP, A_TEST, A_SUB] {
            ops[0].x = sub;
            for cc in 1..=16 {
                ops[2].x = cc;
                if matches!(cc, 11 | 12) {
                    assert!(scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none());
                    continue;
                }
                for lhs in [0, 1, sign, sign - 1, u64::MAX] {
                    for rhs in [0, 1, sign, sign - 1, u64::MAX] {
                        let mut cpu = input();
                        cpu.gpr[0] = lhs;
                        cpu.gpr[2] = rhs;
                        check(&ops, &cpu, 6, &mut []);
                    }
                }
            }
        }
    }
    ops[2].x = 5;
    for r in [4, 16, 0x80] {
        ops[2].r0 = r;
        assert!(scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none());
    }
    ops[2].r0 = 0;
    ops[2].x = 0x45;
    assert!(scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none());
    ops[2].x = 5;
    ops[1].kind = K_IMUL_RR;
    assert!(scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none());
}

#[test]
fn scalar_scan_and_multiply_merge_partial_flags_until_a_real_overwrite() {
    let ops = assemble(|a| {
        a.sub(rax, rdx).unwrap();
        a.tzcnt(r8d, ecx).unwrap();
        a.imul_2(r9, r10).unwrap();
        a.bsr(r11, r12).unwrap();
        a.shl(r9, cl).unwrap();
        a.lzcnt(r13, rbx).unwrap();
        a.bsf(r8d, r15d).unwrap();
        a.mov(r11, qword_ptr(rdi)).unwrap();
        a.jmp(BASE).unwrap();
    });
    let mut words = [0xdead_beef_u64];
    for first in 0..=3 {
        for last in (first + 1)..=8 {
            let mut block = ops[first..last].to_vec();
            block.push(ops[8]);
            for i in 0..256 {
                let mut cpu = input();
                cpu.jx.lb_on = (i & 1) as u8;
                cpu.cf = i & 1 != 0;
                cpu.of = i & 2 != 0;
                cpu.zf = i & 4 != 0;
                cpu.gpr[0] = if i & 2 == 0 { 0 } else { 1 << 63 };
                cpu.gpr[1] = [0, 1, 32, 64, 1 << 32, 1 << 63, u64::MAX, 3][(i >> 2) & 7];
                cpu.gpr[2] = 1;
                cpu.gpr[3] = if i & 4 == 0 { 0 } else { 1 << 63 };
                cpu.gpr[7] = if i & 1 == 0 {
                    1
                } else {
                    words.as_mut_ptr() as u64
                };
                cpu.gpr[9] = if i & 32 == 0 { 1 } else { 1 << 62 };
                cpu.gpr[10] = 2;
                cpu.gpr[12] = if i & 64 == 0 { 0 } else { 1 << 41 };
                cpu.gpr[15] = if i & 128 == 0 { 1 << 32 } else { 8 };
                let miss = last == 8 && cpu.gpr[7] == 1;
                check(&block, &cpu, last - first - usize::from(miss), &mut words);
            }
        }
    }
}
