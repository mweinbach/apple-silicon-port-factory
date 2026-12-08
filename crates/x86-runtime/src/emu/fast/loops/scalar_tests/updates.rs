use super::*;

#[test]
fn scalar_increment_preserves_carry_and_updates_only_the_selected_width() {
    let mut cpu = input();
    let mut words = [0x3566_7788_99aa_bbccu64; 5];
    let base = words.as_mut_ptr() as u64;
    for kind in [K_INC_R, K_DEC_R, K_INC_M, K_DEC_M] {
        for w in [8, 16, 32, 64] {
            let sign = 1u64 << (w - 1);
            let op = FastOp {
                kind,
                w,
                r0: 9,
                base: 6,
                index: 7,
                x: 2 << 6,
                disp: 4,
                ..Default::default()
            };
            let ops = [
                op,
                FastOp {
                    kind: K_JMP_R,
                    ..Default::default()
                },
            ];
            for track in [0, 1] {
                cpu.jx.lb_on = track;
                for value in [0, 1, sign - 1, sign, sign + 1, u64::MAX] {
                    for cf in [false, true] {
                        words[1] = value;
                        cpu.cf = cf;
                        cpu.gpr[6] = base;
                        cpu.gpr[7] = 1;
                        cpu.gpr[9] = value;
                        check(&ops, &cpu, 1, &mut words);
                    }
                }
            }
            if matches!(kind, K_INC_M | K_DEC_M) {
                for addr in [0, 1 << 47, u64::MAX] {
                    cpu.gpr[6] = addr.wrapping_sub(8);
                    check(&ops, &cpu, 0, &mut words);
                }
                for skew in 1..w / 8 {
                    cpu.gpr[6] = base + u64::from(skew);
                    check(&ops, &cpu, 0, &mut words);
                }
            }
        }
    }
}

#[test]
fn scalar_increment_orders_flag_overrides_and_faults() {
    let ops = assemble(|a| {
        a.cmp(rax, rdx).unwrap();
        a.bt(rbx, 1).unwrap();
        a.inc(r10d).unwrap();
        a.imul_3(r11, r11, -1).unwrap();
        a.dec(byte_ptr(rsi)).unwrap();
        a.bsr(r12, r13).unwrap();
        a.mov(r14w, word_ptr(rdi)).unwrap();
        a.jmp(r15).unwrap();
    });
    let mut words = [0x1234_5678_9abc_def0u64; 3];
    let mut cpu = input();
    let base = words.as_mut_ptr() as u64;
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        for mask in 0u64..64 {
            cpu.gpr[0] = mask & 1;
            cpu.gpr[2] = 1;
            cpu.gpr[3] = mask & 2;
            cpu.gpr[10] = if mask & 4 == 0 { u64::MAX } else { 0x7fff_ffff };
            cpu.gpr[11] = if mask & 8 == 0 { 1 << 63 } else { 1 };
            cpu.gpr[13] = mask & 16;
            for (p, q, n) in [(0, 0, 4), (base + 3, 0, 6), (base + 3, base + 3, 7)] {
                cpu.gpr[6] = p;
                cpu.gpr[7] = q;
                words[0] = if mask & 32 == 0 {
                    0x01_00_00_00
                } else {
                    0x80_00_00_00
                };
                check(&ops, &cpu, n, &mut words);
            }
            // Stop at each producer, including a full replacement after DEC.
            for n in 1..=6 {
                let mut seq = ops[..n].to_vec();
                seq.push(*ops.last().unwrap());
                check(&seq, &cpu, n, &mut words);
            }
            let mut replaced = ops.clone();
            replaced[6] = ops[0];
            check(&replaced, &cpu, 7, &mut words);
        }
    }
}

#[test]
fn scalar_narrow_load_reads_the_old_base_and_retires_conditional_widths() {
    let ops = assemble(|a| {
        a.cmp(rax, rbx).unwrap();
        a.cmovb(r9, r11).unwrap();
        a.mov(r9b, byte_ptr(rsi + rcx * 2)).unwrap();
        a.mov(si, word_ptr(rsi + rcx * 2)).unwrap();
        a.mov(r10b, byte_ptr(rdi)).unwrap();
        a.jmp(r12).unwrap();
    });
    let mut words = [0x0123_4567_89ab_cdefu64, 0xfedc_ba98_7654_3210, 0];
    let mut cpu = input();
    let base = words.as_mut_ptr() as u64;
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        cpu.gpr[1] = 1;
        cpu.gpr[3] = 1;
        for lhs in [0, 1] {
            cpu.gpr[0] = lhs;
            for skew in 0..16 {
                cpu.gpr[6] = base + skew;
                cpu.gpr[7] = base;
                check(&ops, &cpu, 5, &mut words);
                cpu.gpr[7] = 0;
                check(&ops, &cpu, 4, &mut words);
                cpu.gpr[6] = 0;
                check(&ops, &cpu, 2, &mut words);
            }
        }
    }
}

#[test]
fn scalar_increment_stops_unproved_consumers_and_special_addresses() {
    let seq = assemble(|a| {
        a.cmp(rax, rdx).unwrap();
        a.inc(r8).unwrap();
        a.cmove(r9, r10).unwrap();
        a.nop().unwrap();
        a.jmp(r12).unwrap();
    });
    assert!(scalar::prepare(&seq, &mut Box::default(), 0, seq.len()).is_none());
    let tail = *seq.last().unwrap();
    for kind in [K_INC_M, K_DEC_M, K_MOV_RM] {
        for (base, index) in [(RNONE, RNONE), (6, RNONE + 1), (0x40 | 6, RNONE)] {
            let op = FastOp {
                kind,
                w: 8,
                r0: 3,
                base,
                index,
                ..Default::default()
            };
            assert!(scalar::prepare(&[op, tail], &mut Box::default(), 0, 2).is_none());
        }
    }
    for kind in [K_INC_R, K_DEC_R, K_MOV_RM] {
        for r0 in [4, 16, 0x80] {
            let op = FastOp {
                kind,
                w: 8,
                r0,
                base: 6,
                index: RNONE,
                ..Default::default()
            };
            assert!(scalar::prepare(&[op, tail], &mut Box::default(), 0, 2).is_none());
        }
    }
}

#[test]
fn scalar_narrow_logic_keeps_upper_bits_and_observes_live_indexed_memory() {
    let mut words = [0u64; 6];
    for op in [A_OR, A_XOR, A_AND] {
        for w in [8, 16] {
            let mut ops = assemble(|a| {
                a.cmp(rax, rdx).unwrap();
                a.or(r9w, word_ptr(rsi + rdi * 4 - 4)).unwrap();
                a.jmp(r10).unwrap();
            });
            ops[1].x = (2 << 6) | op;
            ops[1].w = w;
            for track in [1, 0] {
                let mut cpu = input();
                cpu.jx.lb_on = track;
                cpu.gpr[9] = 0xcdef_0123_4567_80ff;
                cpu.gpr[7] = 1;
                for skew in 0..32 {
                    cpu.gpr[6] = words.as_mut_ptr() as u64 + skew;
                    words.fill(0xf2a4_0c3b_8571_99e7);
                    check(&ops, &cpu, 2, &mut words);
                }
                cpu.gpr[6] = 0;
                check(&ops, &cpu, 1, &mut words);
            }
            for flag in [B_ADDR32, B_GS] {
                let mut bad = ops.clone();
                bad[1].base |= flag;
                assert!(scalar::prepare(&bad, &mut Box::default(), 0, bad.len()).is_none());
            }
        }
    }
}

#[test]
fn scalar_resolved_dword_tests_load_the_current_operand_before_changing_flags() {
    let mut words = [0u64; 5];
    let mut cpu = input();
    cpu.gpr[9] = 0xaaaa_ffff_8000_0001;
    for kind in [K_ALU_MI, K_ALU_RM, K_CMPJ_RM] {
        for x in [A_CMP, A_TEST] {
            let mut ops = assemble(|a| {
                a.cmp(rax, rdx).unwrap();
                a.cmp(r9d, dword_ptr(rsi)).unwrap();
                a.je(BASE).unwrap();
            });
            ops[1] = FastOp {
                kind,
                x,
                w: 32,
                r0: 9,
                base: RNONE,
                index: RNONE,
                imm: 0x8000_0001,
                ..ops[1]
            };
            for skew in 0..16 {
                ops[1].disp = words.as_mut_ptr() as i64 + skew;
                for value in [0, 1, 0x8000_0001, u64::MAX] {
                    words.fill(value);
                    check(&ops, &cpu, 2, &mut words);
                }
            }
            for disp in [0, 0xffff, 1 << 48, -1] {
                ops[1].disp = disp;
                check(&ops, &cpu, 1, &mut words);
            }
            for (base, index) in [(RNONE | B_GS, RNONE), (RNONE | B_ADDR32, RNONE), (RNONE, 0)] {
                ops[1].base = base;
                ops[1].index = index;
                assert!(scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none());
            }
        }
    }
}
