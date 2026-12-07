use super::*;

fn tables(extra: usize, indirect: bool) -> Vec<FastOp> {
    assemble(|a| {
        a.set_prefer_short_branch(false);
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(qword_ptr(rbp), rdx).unwrap();
        a.mov(qword_ptr(rbp + 8), r10).unwrap();
        a.xor(eax, dword_ptr(rdx)).unwrap();
        a.movzx(edi, ah).unwrap();
        a.movzx(ebx, al).unwrap();
        a.mov(r8d, eax).unwrap();
        a.mov(qword_ptr(rbp + 16), r8).unwrap();
        a.mov(r11, qword_ptr(rbp + if indirect { 32 } else { 0 }))
            .unwrap();
        a.xor(ecx, dword_ptr(r11 + 4)).unwrap();
        a.mov(eax, dword_ptr(r14 + rdi * 4 + 17)).unwrap();
        a.xor(eax, dword_ptr(r14 + rbx * 4)).unwrap();
        a.mov(r12d, ecx).unwrap();
        a.shr(r12d, 14).unwrap();
        a.and(r12d, 0x3fc).unwrap();
        a.xor(eax, dword_ptr(r12 + r14 + 3)).unwrap();
        a.mov(r13, qword_ptr(rbp + 16)).unwrap();
        a.shr(r13d, 24).unwrap();
        a.xor(ecx, dword_ptr(r14 + r13 * 8 - 2)).unwrap();
        for i in 0..extra {
            a.mov(r9d, eax).unwrap();
            a.shr(r9d, 18).unwrap();
            a.and(r9d, 0x14f).unwrap();
            a.xor(eax, dword_ptr(r14 + r9 * 2 + i as i32)).unwrap();
        }
        a.mov(rdx, qword_ptr(rbp)).unwrap();
        a.mov(r10, qword_ptr(rbp + 8)).unwrap();
        a.add(rdx, 8).unwrap();
        a.add(r10, -1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn ordered_tables_match_overlapping_slots_and_all_three_decoder_lengths() {
    for extra in [0, 3, 9, 11, 16] {
        let ops = tables(extra, false);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::BitTables(_))));
        for skew in [0, 1, 3, 7] {
            for frame in [0, 5, 64, 733, 2400] {
                let mut data: [u8; 2800] = core::array::from_fn(|i| (i * 59 + i / 23) as u8);
                let mut cpu = input();
                let p = data.as_mut_ptr() as u64 + skew;
                cpu.gpr[2] = p;
                cpu.gpr[5] = p + frame;
                cpu.gpr[10] = 17;
                cpu.gpr[14] = p + 4;
                for limit in [0, 1, 2, 3, 7, 16, 17, 27] {
                    assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(17));
                }
            }
        }
    }
}

#[test]
fn ordered_tables_use_reloaded_addresses_and_resume_after_consumed_accesses() {
    let ops = tables(0, true);
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::BitTables(_))));
    for skew in 0..8 {
        let mut data: [u8; 2800] = core::array::from_fn(|i| (i * 43 + i / 17) as u8);
        let p = data.as_mut_ptr() as u64;
        let mut cpu = input();
        cpu.gpr[2] = p + 3;
        cpu.gpr[5] = p + 2200 + skew;
        cpu.gpr[10] = 1;
        cpu.gpr[14] = p + 6;
        for raw in [p + 16, p + 2200 + skew, p + 101, 0, u64::MAX - 2] {
            // The last two addresses force the slow continuation. Unit
            // tests use ordinary FastOp's lenient invalid-address policy.
            let i = 2232 + skew as usize;
            data[i..i + 8].copy_from_slice(&raw.to_le_bytes());
            assert_eq!(compare(&ops, &cpu, 1, &mut data), 1);
        }
    }
}

#[test]
fn ordered_tables_reject_unbounded_indices_clobbered_bases_and_hidden_flags() {
    for i in 0..11 {
        let mut ops = tables(0, false);
        match i {
            0 => ops[0].base = 2,
            1 => ops[1].base = 0,
            2 => ops[2].x = A_ADC,
            3 => ops[3].x = 2,
            4 => ops[4].w = 16,
            5 => ops[6].r1 = 7,
            6 => ops[9].base = 3,
            7 => ops[10].index = 2,
            8 => ops[12].imm = 32,
            9 => ops[13].imm = u64::MAX,
            _ => ops[16].w = 64,
        }
        assert!(Kernel::compile(&ops).is_none(), "case {i}");
    }
    let ops = tables(0, false);
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 314).unwrap();
    let mut bytes = [0x44u8; 128];
    let mut cpu = input();
    cpu.gpr[2] = bytes.as_mut_ptr() as u64;
    cpu.gpr[5] = cpu.gpr[2] + 32;
    cpu.gpr[14] = 0;
    let original = cpu.clone();
    assert_eq!(unsafe { plans.run(&mut cpu, id, 314, ops.len(), 500) }, 0);
    same(&cpu, &original);
    assert_eq!(bytes, [0x44; 128]);
}

#[test]
fn invalid_pointer_on_later_trip_uses_last_complete_state_and_saved_input() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.xor(eax, dword_ptr(rdx)).unwrap();
        a.movzx(ebx, al).unwrap();
        a.movzx(edi, ah).unwrap();
        a.mov(r11, qword_ptr(rbp)).unwrap();
        // First iteration replaces the next pointer. Second iteration
        // overwrites its own input before following the invalid pointer.
        a.mov(qword_ptr(rbp), r15).unwrap();
        a.mov(qword_ptr(rbp + 8), rax).unwrap();
        a.mov(ecx, dword_ptr(r14 + rdi * 4)).unwrap();
        a.xor(ecx, dword_ptr(r14 + rbx * 4 + 1024)).unwrap();
        a.xor(eax, dword_ptr(r11)).unwrap();
        a.add(rdx, 8).unwrap();
        a.sub(r10d, 1).unwrap();
        a.jne(top).unwrap();
    });
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::BitTables(_))));
    for skew in [0, 1, 2, 3] {
        let mut data: [u8; 2400] = core::array::from_fn(|i| (i * 47 + i / 13) as u8);
        let p = data.as_mut_ptr() as u64;
        let mut cpu = input();
        cpu.gpr[2] = p + 2112;
        cpu.gpr[5] = p + 2112;
        cpu.gpr[10] = 0x1234_5678_0000_0002;
        cpu.gpr[14] = p + skew;
        cpu.gpr[15] = 0;
        data[2112..2120].copy_from_slice(&(p + 159).to_le_bytes());
        assert_eq!(compare(&ops, &cpu, 2, &mut data), 2);
    }
}

#[test]
fn longest_table_run_uses_the_final_slot_and_rejects_the_next_access() {
    let make = |lookups: i32| {
        assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.mov(qword_ptr(rbp), rdx).unwrap();
            a.movzx(ecx, al).unwrap();
            for offset in 0..lookups {
                a.xor(eax, dword_ptr(rdi + rcx * 4 + offset * 4)).unwrap();
            }
            a.add(rdx, 4).unwrap();
            a.sub(r10d, 1).unwrap();
            a.jne(top).unwrap();
        })
    };
    let ops = make(47);
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::BitTables(_))));
    assert!(Kernel::compile(&make(48)).is_none());
    let mut data: [u8; 1536] = core::array::from_fn(|i| (13 * i + i / 5) as u8);
    let base = data.as_mut_ptr() as u64;
    for skew in 0..8 {
        let mut cpu = input();
        cpu.gpr[0] = 255;
        cpu.gpr[5] = base + 1024;
        cpu.gpr[7] = base + skew;
        cpu.gpr[10] = 9;
        assert_eq!(compare(&ops, &cpu, 16, &mut data), 9);
    }
}

fn sliced_tables(lanes: usize, change: u8) -> Vec<FastOp> {
    assemble(|a| {
        a.set_prefer_short_branch(false);
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(qword_ptr(rbp), rdx).unwrap();
        a.xor(eax, dword_ptr(rdx)).unwrap();
        let words = [eax, ecx, ebx, esi, r15d];
        let lows = [al, cl, bl, sil, r15b];
        let dst = [r8d, r9d, r11d, r12d, r13d];
        for j in 0..lanes {
            a.mov(edi, words[j]).unwrap();
            a.shr(edi, if j == 1 && change == 1 { 7 } else { 8 })
                .unwrap();
            a.movzx(edi, dil).unwrap();
            a.mov(dst[j], dword_ptr(r14 + rdi * 4 + 32)).unwrap();
            a.movzx(edi, lows[if j == 1 && change == 2 { 0 } else { j }])
                .unwrap();
            let delta = if j == 1 && change == 3 { 1 } else { 0 };
            a.xor(dst[j], dword_ptr(r14 + rdi * 4 + delta)).unwrap();
        }
        for j in 0..lanes {
            a.mov(edi, words[j]).unwrap();
            a.shr(edi, 14).unwrap();
            a.and(edi, if j == 0 && change == 4 { 0x1fc } else { 0x3fc })
                .unwrap();
            let k = if j == 1 && change == 5 { 0 } else { j };
            a.xor(dst[k], dword_ptr(rdi + r14 + 92)).unwrap();
        }
        a.mov(rsi, qword_ptr(rbp + 8)).unwrap();
        a.xor(r12d, dword_ptr(rsi)).unwrap();
        a.add(rdx, 4).unwrap();
        a.add(r10, -1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn interleaved_byte_tables_keep_each_dependency_and_fault_resume_value() {
    for lanes in 2..=5 {
        for change in 0..=5 {
            let ops = sliced_tables(lanes, change);
            let Some(Kernel::BitTables(plan)) = Kernel::compile(&ops) else {
                panic!("missing ordered table plan {lanes} {change}");
            };
            assert_eq!(plan.slice_lanes(), if change == 0 { lanes } else { 0 });
            for skew in 0..4 {
                let mut bytes: [u8; 2048] = core::array::from_fn(|i| (i * 41 ^ i / 7) as u8);
                let p = bytes.as_mut_ptr() as u64;
                let mut cpu = input();
                cpu.gpr[2] = p + 5;
                cpu.gpr[5] = p + 33 + skew;
                cpu.gpr[10] = 9;
                cpu.gpr[14] = p + skew;
                for read in [p + 23, p + 33 + skew, 0, u64::MAX - 1] {
                    let at = 41 + skew as usize;
                    bytes[at..at + 8].copy_from_slice(&read.to_le_bytes());
                    for limit in [1, 3, 8, 9, 12] {
                        // A bad reloaded pointer returns to the ordinary
                        // dispatcher immediately after completing this trip.
                        let cut = if is_valid_guest_range(read, 4) {
                            limit
                        } else {
                            1
                        };
                        assert_eq!(compare(&ops, &cpu, cut, &mut bytes), cut.min(9));
                    }
                }
            }
        }
    }
}

// Deliberately use different registers, arbitrary spill slots and
// independently addressed table planes. The schedule depends only on
// memory actions and the projected values, never a particular binary.
fn four_planes(lanes: usize, change: u8) -> Vec<FastOp> {
    assemble(|a| {
        a.set_prefer_short_branch(false);
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let words = [eax, ecx, ebx, esi, r15d];
        let lo = [al, cl, bl, sil, r15b];
        let out = [r8d, r9d, r11d, r12d, r13d];
        a.mov(qword_ptr(rbp), rdx).unwrap();
        a.mov(qword_ptr(rbp + 8), r10).unwrap();
        for j in 0..lanes - 1 {
            a.xor(words[j], dword_ptr(rdx + (j as i32) * 4)).unwrap();
        }
        a.mov(r8d, eax).unwrap();
        if change == 1 {
            a.mov(r8, qword_ptr(rbp + 8)).unwrap();
        } else {
            a.mov(qword_ptr(rbp + 16), r8).unwrap();
        }
        a.mov(r11, qword_ptr(rbp + if change == 2 { 24 } else { 0 }))
            .unwrap();
        a.xor(words[lanes - 1], dword_ptr(r11 + (lanes as i32 - 1) * 4))
            .unwrap();
        for j in 0..lanes {
            a.mov(edi, words[j]).unwrap();
            a.shr(edi, 8).unwrap();
            a.movzx(edi, dil).unwrap();
            a.mov(out[j], dword_ptr(r14 + rdi * 4 + 2048)).unwrap();
            a.movzx(edi, lo[j]).unwrap();
            a.xor(out[j], dword_ptr(r14 + rdi * 4 + 32)).unwrap();
        }
        for j in 0..lanes {
            a.mov(edi, words[j]).unwrap();
            a.shr(edi, 14).unwrap();
            a.and(edi, 0x3fc).unwrap();
            a.xor(out[j], dword_ptr(r14 + rdi + 1024)).unwrap();
        }
        for j in 0..lanes {
            if j == 0 {
                a.mov(rdi, qword_ptr(rbp + 16)).unwrap();
            } else {
                if j == 1 {
                    a.mov(r10, qword_ptr(rbp + 8)).unwrap();
                }
                if j == lanes - 1 {
                    a.mov(rdx, qword_ptr(rbp)).unwrap();
                }
                a.mov(edi, words[j]).unwrap();
            }
            a.shr(edi, if change == 3 && j == 2 { 25 } else { 24 })
                .unwrap();
            a.xor(out[j], dword_ptr(r14 + rdi * 4 + 3072)).unwrap();
            a.mov(words[j], out[j]).unwrap();
        }
        if change == 4 {
            a.mov(rdi, qword_ptr(rbp + 16)).unwrap();
        }
        a.add(rdx, lanes as i32 * 4).unwrap();
        a.sub(r10d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn scheduled_byte_planes_keep_all_reloads_and_fall_back_on_a_different_schedule() {
    for lanes in 4..=5 {
        for change in 0..=4 {
            let ops = four_planes(lanes, change);
            let Some(Kernel::BitTables(plan)) = Kernel::compile(&ops) else {
                panic!("no plan {change}")
            };
            assert_eq!(
                plan.scheduled_lanes(),
                if matches!(change, 0 | 2) { lanes } else { 0 }
            );
            for skew in [0usize, 1, 3, 7] {
                let mut data: [u8; 5000] = core::array::from_fn(|i| (i * 59 + i / 7) as u8);
                let base = data.as_mut_ptr() as u64;
                let aligned = base.wrapping_neg() as usize & 7;
                let p = base + aligned as u64;
                for frame in [11usize, 520, 4240, 4337] {
                    let mut cpu = input();
                    cpu.gpr[2] = p + 4329 + skew as u64;
                    cpu.gpr[5] = p + frame as u64 + skew as u64;
                    cpu.gpr[10] = 0x9abc_0000_0000_0007;
                    cpu.gpr[14] = p + (skew & 1) as u64;
                    let slot = aligned + frame + skew + 24;
                    for ptr in [p + 4400, 0] {
                        for limit in [0, 1, 3, 7, 11] {
                            // An invalid dynamic reload completes this trip
                            // through FastOp, then returns to the outer loop.
                            let bound = if ptr == 0 && change == 2 {
                                limit.min(1)
                            } else {
                                limit
                            };
                            data[slot..slot + 8].copy_from_slice(&ptr.to_le_bytes());
                            assert_eq!(compare(&ops, &cpu, bound, &mut data), bound.min(7));
                        }
                    }
                }
            }
        }
    }
}
