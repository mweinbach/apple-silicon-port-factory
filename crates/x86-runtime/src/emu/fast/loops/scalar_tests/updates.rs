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
