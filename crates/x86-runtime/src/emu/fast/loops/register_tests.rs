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

#[test]
fn bit_reversal_preserves_shifted_out_bits_and_signed_saturation() {
    for wide in [false, true] {
        for signed in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                if wide {
                    a.mov(r9, rdx).unwrap();
                    a.shl(rax, 1).unwrap();
                    a.and(r9, 1).unwrap();
                    if signed { a.sar(rdx, 1) } else { a.shr(rdx, 1) }.unwrap();
                    a.xor(rax, r9).unwrap();
                } else {
                    a.mov(r9d, edx).unwrap();
                    a.add(eax, eax).unwrap();
                    a.and(r9d, 1).unwrap();
                    if signed { a.sar(edx, 1) } else { a.shr(edx, 1) }.unwrap();
                    a.or(eax, r9d).unwrap();
                }
                a.sub(ecx, 1).unwrap();
                a.jne(top).unwrap();
            });
            for x in [
                0,
                1,
                2,
                0x8000_0ff9,
                0x8000_0000_0023_4567,
                0x1234_5678_9876_5432,
                u64::MAX,
            ] {
                let mut cpu = input();
                cpu.gpr[2] = x;
                cpu.gpr[0] = 0x4cb9_b6ca_a8ac_de73;
                for n in [1, 3, 31, 32, 33, 63, 64, 65, 127, 144] {
                    cpu.gpr[1] = n;
                    for limit in [1, 8, 128, 192] {
                        compare(&ops, &cpu, limit, &mut []);
                    }
                }
            }
        }
    }
}

#[test]
fn renamed_shift_xor_chains_keep_temporary_values_and_discard_stale_sources() {
    for shape in 0..4 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            for _ in 0..if shape == 0 { 1 } else { 3 } {
                if shape == 3 {
                    a.mov(rdx, rax).unwrap();
                    a.shr(rdx, 41).unwrap();
                    a.xor(rax, rdx).unwrap();
                    a.mov(r8, rax).unwrap();
                    a.shl(r8, 63).unwrap();
                    a.xor(rax, r8).unwrap();
                } else if shape == 2 {
                    a.mov(r9, rax).unwrap();
                    a.shl(r9, 31).unwrap();
                    a.xor(r9, rax).unwrap();
                    a.mov(r8, r9).unwrap();
                    a.shr(r8, 23).unwrap();
                    a.xor(r8, r9).unwrap();
                    a.mov(rax, r8).unwrap();
                    a.shl(rax, 49).unwrap();
                    a.xor(rax, r8).unwrap();
                } else {
                    a.mov(edx, eax).unwrap();
                    a.shl(edx, 29).unwrap();
                    a.xor(edx, eax).unwrap();
                    a.mov(r8d, edx).unwrap();
                    a.shr(r8d, 13).unwrap();
                    a.xor(edx, r8d).unwrap();
                    a.mov(eax, edx).unwrap();
                    a.shl(eax, 3).unwrap();
                    a.xor(eax, edx).unwrap();
                }
            }
            a.add(rcx, -3).unwrap();
            a.jne(top).unwrap();
        });
        for x in 0..16u64 {
            let mut cpu = input();
            cpu.gpr[0] = 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(x);
            cpu.gpr[1] = [0, 1, 3, 9, 321, 324, u64::MAX][x as usize % 7];
            cpu.jx.lb_on = (x & 1) as u8;
            for limit in [1, 2, 7, 49, 128] {
                compare(&ops, &cpu, limit, &mut []);
            }
        }
        if shape != 0 {
            for i in [0, 1, 2, 3, 8] {
                let mut bad = ops.clone();
                bad[i].r0 = 1;
                assert!(Kernel::compile(&bad).is_none());
            }
            let mut bad = ops;
            bad[3].r1 = 14;
            assert!(Kernel::compile(&bad).is_none());
        }
    }
}

#[test]
fn clear_low_bit_matches_zero_and_partial_population_counts() {
    for wide in [true, false] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            if wide {
                a.inc(r9d).unwrap();
                a.lea(r8, ptr(rcx - 1)).unwrap();
                a.and(rcx, r8).unwrap();
            } else {
                a.lea(r8d, ptr(rcx - 1)).unwrap();
                a.add(r9w, 1).unwrap();
                a.and(ecx, r8d).unwrap();
            }
            a.jne(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Registers(_))));
        for bits in [0, 1, 2, 1 << 31, 1 << 63, 0xff12_7890_369c_aa51, u64::MAX] {
            let mut cpu = input();
            cpu.gpr[1] = bits;
            cpu.gpr[9] = u64::MAX - 3;
            for limit in 0..=65 {
                compare(&ops, &cpu, limit, &mut []);
            }
        }
        for variant in 0..4 {
            let mut bad = ops.clone();
            match variant {
                0 => bad[2].r1 = 1,
                1 => bad[usize::from(wide)].disp = 1,
                2 => bad[usize::from(!wide)].r0 = 1,
                _ => bad[3].x = 5,
            }
            assert!(Kernel::compile(&bad).is_none());
        }
    }
}

#[test]
fn unit_counters_require_proven_carry_across_the_backedge() {
    for before in 0..4 {
        for increment in [true, false] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                match before {
                    0 => a.lea(rax, ptr(rax - 11)),
                    1 => a.xor(r9d, eax),
                    2 => a.add(rax, r9),
                    _ => a.shl(rax, 1),
                }
                .unwrap();
                a.mov(r8, rax).unwrap();
                if increment { a.inc(r11) } else { a.dec(r11d) }.unwrap();
                a.jne(top).unwrap();
            });
            if before >= 2 {
                assert!(Kernel::compile(&ops).is_none());
                continue;
            }
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Registers(_))));
            for cf in [false, true] {
                for count in [0, 1, 7, 0x8000_0000, 1 << 63, u64::MAX - 6, u64::MAX] {
                    let mut cpu = input();
                    cpu.cf = cf;
                    cpu.gpr[11] = count;
                    for limit in [1, 2, 6, 7, 8, 17] {
                        compare(&ops, &cpu, limit, &mut []);
                    }
                }
            }
        }
    }
}
