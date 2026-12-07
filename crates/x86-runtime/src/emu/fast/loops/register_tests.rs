use super::*;

#[test]
fn register_chains_match_mixed_width_arithmetic_and_aliases() {
    for variant in 0..8 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            match variant {
                0 => {
                    a.add(r10, r9).unwrap();
                    a.xor(r9, r10).unwrap();
                    a.shl(r10, 3).unwrap();
                    a.lea(r9, qword_ptr(r9 + r10 * 2 + 7)).unwrap();
                }
                1 => {
                    a.mov(r10d, r11d).unwrap();
                    a.or(r9, r10).unwrap();
                    a.inc(r8d).unwrap();
                    a.neg(r10).unwrap();
                    a.sar(r9d, 19).unwrap();
                    a.imul_3(r8, r9, -12345).unwrap();
                    a.not(r9).unwrap();
                }
                2 => {
                    a.add(r8, r10).unwrap();
                    a.xor(r10d, r8d).unwrap();
                    a.lea(r8, qword_ptr(r8 + r8 * 8 - 23)).unwrap();
                    a.lea(r10d, qword_ptr(r11 + r10 * 4 - 19)).unwrap();
                }
                3 => {
                    a.lea(r8d, qword_ptr(r10 + r9 * 2 - 127)).unwrap();
                    a.dec(r9).unwrap();
                    a.add(r10, r8).unwrap();
                    a.shr(r9d, 1).unwrap();
                    a.imul_2(r8, r9).unwrap();
                }
                4 => {
                    a.mov(r10, -1i64).unwrap();
                    a.add(r8d, r12d).unwrap();
                    a.sar(r8, 42).unwrap();
                    a.add(r9, r8).unwrap();
                    a.not(r9d).unwrap();
                    a.xor(r10d, r9d).unwrap();
                }
                5 => {
                    a.lea(r8d, qword_ptr(r8)).unwrap();
                    a.lea(r9d, qword_ptr(r9 * 4 + 13)).unwrap();
                    a.lea(r10, qword_ptr(r8 + r9 + 0x43)).unwrap();
                }
                6 => {
                    a.add(r9, r10).unwrap();
                    a.xor(r10, r9).unwrap();
                    a.add(r10d, 0x73).unwrap();
                    a.sub(r9, 0x423).unwrap();
                    a.and(r9d, 0x7fff_ffff).unwrap();
                    a.or(r9, r10).unwrap();
                    a.xor(r9, -123).unwrap();
                    a.mov(r8, r9).unwrap();
                    a.add(r10, r8).unwrap();
                    a.add(r9, rdi).unwrap();
                }
                _ => {
                    a.sar(r10, 63).unwrap();
                    a.shr(r9, 32).unwrap();
                    a.shr(r8d, 31).unwrap();
                    a.and(r10, r9).unwrap();
                    a.add(r8d, r10d).unwrap();
                }
            }
            if variant % 2 == 0 {
                a.add(ecx, -1).unwrap();
            } else {
                a.sub(rcx, 1).unwrap();
            }
            a.jne(top).unwrap();
        });
        for trial in 1..=64u64 {
            let mut cpu = input();
            cpu.gpr = core::array::from_fn(|i| {
                trial
                    .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                    .rotate_right((9 * i) as u32)
            });
            cpu.gpr[1] = [0, 1, 2, 11, 65, 1 << 32, u64::MAX, 0x8000_0000][trial as usize % 8];
            cpu.jx.lb_on = (trial & 1) as u8;
            for limit in [0, 1, 7, 64, 131] {
                compare(&ops, &cpu, limit, &mut []);
            }
        }
    }
}

#[test]
fn register_plans_reject_counter_inputs_partial_writes_and_unknown_effects() {
    for variant in 0..11 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.add(r8, r9).unwrap();
            a.xor(r9d, r8d).unwrap();
            a.or(r10d, r11d).unwrap();
            match variant {
                0 => a.xor(ecx, ecx).unwrap(),
                1 => a.add(r9, rcx).unwrap(),
                2 => a.lea(r8, qword_ptr(rcx + r9 * 4)).unwrap(),
                3 => a.xor(sp, r9w).unwrap(),
                4 => a.dec(r8b).unwrap(),
                5 => a.add(r12, r8).unwrap(),
                6 => a.adc(r8, r9).unwrap(),
                7 => a.add(r8, qword_ptr(rdi)).unwrap(),
                8 => a.cmovbe(r8, rdi).unwrap(),
                9 => a.mul(r9).unwrap(),
                _ => {
                    for _ in 0..8 {
                        a.not(r9).unwrap();
                    }
                }
            }
            a.sub(ecx, 1).unwrap();
            a.jne(top).unwrap();
        });
        assert!(Kernel::compile(&ops).is_none(), "variant={variant}");
    }
}

#[test]
fn counter_steps_preserve_wrap_residues_and_original_carry() {
    for wide in [false, true] {
        for delta in [-65535, -257, -4, -2, -1, 1, 2, 6, 65535] {
            for add in [false, true] {
                let ops = assemble(|a| {
                    let mut top = a.create_label();
                    a.set_label(&mut top).unwrap();
                    a.add(rax, r9).unwrap();
                    match (add, wide) {
                        (false, false) => a.sub(ecx, delta),
                        (false, true) => a.sub(rcx, delta),
                        (true, false) => a.add(ecx, delta),
                        (true, true) => a.add(rcx, delta),
                    }
                    .unwrap();
                    a.jne(top).unwrap();
                });
                let distance = if add {
                    -i64::from(delta)
                } else {
                    i64::from(delta)
                };
                for start in [
                    0,
                    distance,
                    distance * 7,
                    distance * 7 + 1,
                    distance * 7 - 1,
                    i32::MIN as i64,
                    i64::MAX,
                ] {
                    let mut cpu = input();
                    cpu.gpr[1] = start as u64;
                    for limit in [1, 6, 7, 8, 29] {
                        compare(&ops, &cpu, limit, &mut []);
                    }
                }
            }
        }
    }
}

#[test]
fn immediate_pointer_end_matches_unsigned_and_not_equal_backedges() {
    for below in [true, false] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.add(rax, qword_ptr(rdx + rcx * 2)).unwrap();
            a.add(rcx, 4).unwrap();
            a.cmp(rcx, 120).unwrap();
            if below {
                a.jb(top).unwrap();
            } else {
                a.jne(top).unwrap();
            }
        });
        for start in [0, 1, 4, 116, 117, 120, 121] {
            let mut cpu = input();
            let mut data: [u8; 640] = core::array::from_fn(|i| (i * 97 + i / 3) as u8);
            cpu.gpr[1] = start;
            cpu.gpr[2] = data.as_ptr() as u64;
            for limit in [1, 4, 33, 45] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    }
}
