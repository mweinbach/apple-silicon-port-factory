use super::*;

fn fields(variant: u8) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(ecx, r8d).unwrap();
        a.inc(r8d).unwrap();
        match variant {
            0 => a.imul_3(rdx, rcx, 29).unwrap(),
            1 => a.lea(rdx, ptr(rcx + rcx * 8)).unwrap(),
            2 => {
                a.lea(rdx, ptr(rcx + rcx * 2)).unwrap();
                a.add(rdx, rdx).unwrap();
            }
            _ => {
                a.shl(rcx, 5).unwrap();
                a.lea(rdx, ptr(rcx * 2)).unwrap();
            }
        }
        a.mov(qword_ptr(rax + rdx + 3), r9).unwrap();
        a.mov(dword_ptr(rax + rdx + 11), r10d).unwrap();
        a.mov(word_ptr(rax + rdx + 8), -9).unwrap();
        a.cmp(r8d, dword_ptr(r11 + 3)).unwrap();
        a.jb(top).unwrap();
    })
}

#[test]
fn field_offsets_and_live_temporaries_match_memory_driven_bounds() {
    for variant in 0..4 {
        let ops = fields(variant);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Records(_))));
        for skew in 0..8 {
            for start in [0, 1, 5, 9, 20] {
                let mut data = [0x87u8; 4096];
                let mut cpu = input();
                cpu.gpr[0] = data.as_mut_ptr() as u64 + skew;
                cpu.gpr[8] = 0x9876_2345_0000_0000 + start;
                cpu.gpr[11] = data.as_mut_ptr() as u64 + 3997;
                data[4000..4004].copy_from_slice(&19u32.to_le_bytes());
                for limit in [0, 1, 2, 9, 17, 29] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
        // Store to the count itself on the first trip. Hoisting that load
        // would either terminate too late or use the initial zero.
        for (initial, written) in [(0u32, 17u32), (75, 1)] {
            let mut data = [0xaau8; 4096];
            let mut cpu = input();
            cpu.gpr[0] = data.as_mut_ptr() as u64;
            cpu.gpr[8] = 0;
            cpu.gpr[9] = u64::from(written);
            cpu.gpr[11] = cpu.gpr[0];
            data[3..7].copy_from_slice(&initial.to_le_bytes());
            assert_eq!(compare(&ops, &cpu, 35, &mut data), written);
        }
    }
}

#[test]
fn record_fill_preflights_all_stores_and_rejects_data_aliases() {
    let ops = fields(2);
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 0).unwrap();
    let mut data = [0x53; 4096];
    let mut cpu = input();
    cpu.gpr[0] = data.as_mut_ptr() as u64;
    cpu.gpr[8] = 0;
    cpu.gpr[11] = u64::MAX - 12;
    let mut copy = cpu.clone();
    assert_eq!(unsafe { plans.run(&mut copy, id, 0, ops.len(), 500) }, 0);
    same(&cpu, &copy);
    assert_eq!(data, [0x53; 4096]);
    for change in 0..6 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].r0 = 8,
            1 => bad[2].base = 10,
            2 => bad[3].r1 = 9,
            3 => bad[4].r1 = 1,
            4 => bad[5].base = 8,
            _ => bad[7].base = 2,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}

#[test]
fn ignored_cache_hints_keep_budget_and_final_flags() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.prefetcht0(byte_ptr(rax + rdx)).unwrap();
        a.add(rax, 64).unwrap();
        a.cmp(rax, 4096).unwrap();
        a.jb(top).unwrap();
    });
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Advance(_))));
    for start in [0, 5, 4095, 4096, 1234567] {
        let mut cpu = input();
        cpu.gpr[0] = start;
        for limit in [1, 2, 8, 64, 1000] {
            compare(&ops, &cpu, limit, &mut []);
        }
    }
    let mut bad = ops;
    bad[0].kind = K_GENERIC;
    assert!(Kernel::compile(&bad).is_none());
}

#[test]
fn shared_flag_loops_take_one_ordered_read_per_test() {
    for variant in 0..4 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.pause().unwrap();
            match variant {
                0 => {
                    a.movzx(eax, byte_ptr(rcx)).unwrap();
                    a.test(al, al).unwrap();
                }
                1 => {
                    a.movzx(rax, word_ptr(rcx)).unwrap();
                    a.test(eax, 0x431).unwrap();
                }
                2 => {
                    a.mov(eax, dword_ptr(rcx)).unwrap();
                    a.cmp(ax, -1).unwrap();
                }
                _ => {
                    a.mov(rax, qword_ptr(rcx)).unwrap();
                    a.test(rax, rax).unwrap();
                }
            }
            if variant % 2 == 0 {
                a.jne(top)
            } else {
                a.je(top)
            }
            .unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Poll(_))));
        for skew in 0..8 {
            for pattern in [0u8, 1, 0x80, 0xff] {
                let mut data = [pattern; 16];
                let mut cpu = input();
                cpu.gpr[1] = data.as_ptr() as u64 + skew;
                compare(&ops, &cpu, 73, &mut data);
            }
        }
        let mut bad = ops;
        bad[1].base = 0;
        assert!(Kernel::compile(&bad).is_none());
    }
}

#[test]
fn ordered_fill_groups_preserve_duplicate_fields_and_reread_every_bound() {
    for size in 1..=8 {
        for narrow in (0..if size == 2 { 3 } else { 1 }).chain([0xff]) {
            for indexed in [true, false] {
                let ops = assemble(|a| {
                    let mut top = a.create_label();
                    a.set_label(&mut top).unwrap();
                    if indexed {
                        a.mov(edx, r8d).unwrap();
                        a.inc(r8d).unwrap();
                        a.shl(rdx, 6).unwrap();
                    }
                    for j in 0..size {
                        let off = ((5 * j + 1) % 7) * 8;
                        let dest = if indexed {
                            ptr(rax + rdx + off)
                        } else {
                            ptr(rax + off)
                        };
                        if narrow & (1 << j) != 0 {
                            a.mov(dest, if j % 2 == 0 { edi } else { esi }).unwrap();
                        } else {
                            a.mov(dest, if j % 2 == 0 { rdi } else { rsi }).unwrap();
                        }
                    }
                    if indexed {
                        a.cmp(r8d, dword_ptr(r11)).unwrap();
                        a.jb(top).unwrap();
                    } else {
                        a.add(rax, 64).unwrap();
                        a.sub(r8d, 1).unwrap();
                        a.jne(top).unwrap();
                    }
                });
                for skew in [0, 1, 4] {
                    let mut data = [0x5a; 4096];
                    let mut cpu = input();
                    let base = (data.as_mut_ptr() as u64 + 7) & !7;
                    cpu.gpr[0] = base + skew;
                    cpu.gpr[8] = if indexed { 0 } else { 31 };
                    cpu.gpr[7] = 0x1234_5678_0000_0001;
                    cpu.gpr[6] = 0xabcd_9876_0000_000c;
                    for alias in [false, true] {
                        cpu.gpr[11] = cpu.gpr[0] + if alias { 8 } else { 4000 };
                        unsafe { std::ptr::write_unaligned(cpu.gpr[11] as *mut u32, 31) };
                        for limit in [1, 7, 32] {
                            compare(&ops, &cpu, limit, &mut data);
                        }
                    }
                }
            }
        }
    }
}
