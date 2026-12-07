use super::*;

fn buffer<const N: usize>() -> [u8; N] {
    core::array::from_fn(|i| (137 * i + 127 + i / 31) as u8)
}

#[test]
fn scalar_reductions_keep_partial_writes_and_final_flags() {
    for width in [8, 16, 32, 64] {
        for op in 0..5 {
            for before in [false, true] {
                let ops = assemble(|a| {
                    let mut top = a.create_label();
                    a.set_label(&mut top).unwrap();
                    if before {
                        a.inc(rdx).unwrap();
                    }
                    macro_rules! alu {
                        ($dst:expr, $src:expr) => {
                            match op {
                                0 => a.add($dst, $src),
                                1 => a.sub($dst, $src),
                                2 => a.xor($dst, $src),
                                3 => a.and($dst, $src),
                                _ => a.or($dst, $src),
                            }
                            .unwrap()
                        };
                    }
                    match width {
                        8 => alu!(al, byte_ptr(rcx + rdx)),
                        16 => alu!(ax, word_ptr(rcx + rdx * 2)),
                        32 => alu!(eax, dword_ptr(rcx + rdx * 4)),
                        _ => alu!(rax, qword_ptr(rcx + rdx * 8)),
                    }
                    if !before {
                        a.inc(rdx).unwrap();
                    }
                    a.cmp(rdx, r8).unwrap();
                    a.jb(top).unwrap();
                });
                for skew in 0..8 {
                    let mut data = buffer::<611>();
                    let mut cpu = input();
                    cpu.gpr[1] = data.as_ptr() as u64 + skew;
                    cpu.gpr[2] = 0;
                    cpu.gpr[8] = 71;
                    cpu.jx.lb_on = (skew & 1) as u8;
                    for limit in [1, 3, 4, 5, 6, 7, 8, 33, 80] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
        }
    }
}

#[test]
fn streams_preserve_order_for_overlap_and_invariant_sources() {
    for variant in 0..6 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            match variant {
                0 => {
                    a.mov(al, byte_ptr(rdx)).unwrap();
                    a.mov(byte_ptr(rcx), al).unwrap();
                }
                1 => {
                    a.movzx(eax, word_ptr(rdx)).unwrap();
                    a.mov(word_ptr(rcx), ax).unwrap();
                }
                2 => {
                    a.mov(eax, dword_ptr(rdx)).unwrap();
                    a.mov(dword_ptr(rcx), eax).unwrap();
                }
                3 => {
                    a.mov(rax, qword_ptr(rdx)).unwrap();
                    a.mov(qword_ptr(rcx), rax).unwrap();
                }
                4 => {
                    a.movsx(rax, byte_ptr(rdx)).unwrap();
                    a.mov(byte_ptr(rcx), al).unwrap();
                }
                _ => {
                    a.mov(ax, word_ptr(rdx)).unwrap();
                    a.mov(word_ptr(rcx), ax).unwrap();
                }
            }
            if variant != 2 {
                a.add(rdx, 3).unwrap();
            }
            a.lea(rcx, qword_ptr(rcx + 3)).unwrap();
            if variant & 1 == 1 {
                a.add(r10d, -1).unwrap();
            } else {
                a.sub(r10, 1).unwrap();
            }
            a.jne(top).unwrap();
        });
        for disp in -11..=11 {
            for count in [0, 1, 17, 0x8000_0000u64, u64::MAX] {
                let mut data = buffer::<448>();
                let mut cpu = input();
                cpu.gpr[1] = data.as_mut_ptr() as u64 + 32;
                cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(disp);
                cpu.gpr[10] = count;
                for limit in [1, 7, 128] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

#[test]
fn record_copies_preserve_aliases_and_last_temporary_for_every_field_count() {
    for n in 2..=8 {
        for wide in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                for i in 0..n {
                    let off = (i * 3 % 8) * 8;
                    if wide {
                        a.mov(rax, qword_ptr(rdx + off)).unwrap();
                        a.mov(qword_ptr(rcx + off), rax).unwrap();
                    } else {
                        a.mov(r9d, dword_ptr(rdx + off)).unwrap();
                        a.mov(dword_ptr(rcx + off), r9d).unwrap();
                    }
                }
                a.add(rcx, 64).unwrap();
                a.add(rdx, 64).unwrap();
                a.sub(r10, 1).unwrap();
                a.jne(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Transfer(_))));
            for skew in [0, 1, 4] {
                for shift in [-24i64, 0, 1, 8, 24, 64] {
                    let mut data = buffer::<1664>();
                    let mut cpu = input();
                    cpu.gpr[1] = ((data.as_mut_ptr() as u64 + 71) & !7) + skew;
                    cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(shift);
                    cpu.gpr[10] = 19;
                    for limit in [1, 2, 7, 21] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
        }
    }
}

#[test]
fn interleaved_addresses_use_the_right_side_of_each_update() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(eax, dword_ptr(rcx + r8 * 2)).unwrap();
        a.inc(rcx).unwrap();
        a.mov(dword_ptr(rdx - 3), eax).unwrap();
        a.mov(byte_ptr(rdx + 1), r9b).unwrap();
        a.lea(rdx, qword_ptr(rdx + 8)).unwrap();
        a.movzx(eax, byte_ptr(rcx + 5)).unwrap();
        a.mov(byte_ptr(rdx - 6), al).unwrap();
        a.mov(word_ptr(rdx - 5), -259).unwrap();
        a.mov(ax, word_ptr(rcx + 17)).unwrap();
        a.mov(word_ptr(rdx - 2), ax).unwrap();
        a.cmp(rdx, r11).unwrap();
        a.jb(top).unwrap();
    });
    for skew in 0..8 {
        for distance in [0, 1, 8, 9, 133, 256, 499] {
            let mut data = buffer::<604>();
            let mut cpu = input();
            cpu.gpr[1] = data.as_mut_ptr() as u64 + 10;
            cpu.gpr[2] = data.as_mut_ptr() as u64 + 17 + skew;
            cpu.gpr[8] = 1;
            cpu.gpr[11] = cpu.gpr[2] + distance;
            for limit in [1, 7, 63] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    }
}

fn mixed_fill() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(qword_ptr(rcx), r8).unwrap();
        a.mov(dword_ptr(rdx), -123).unwrap();
        a.lea(rcx, qword_ptr(rcx + 8)).unwrap();
        a.lea(rdx, qword_ptr(rdx + 4)).unwrap();
        a.sub(r9d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn mixed_fill_preflights_every_range_and_bounds_plan_storage() {
    let ops = mixed_fill();
    let mut data = buffer::<312>();
    let mut cpu = input();
    cpu.gpr[1] = data.as_mut_ptr() as u64 + 3;
    cpu.gpr[2] = cpu.gpr[1] + 27;
    cpu.gpr[9] = 36;
    compare(&ops, &cpu, 37, &mut data);
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 20).unwrap();
    for addr in [0u64, 0xffff, 0x7fff_ffff_fffc, u64::MAX] {
        let before = data;
        cpu.gpr[2] = addr;
        let mut actual = cpu.clone();
        assert_eq!(unsafe { plans.run(&mut actual, id, 20, ops.len(), 160) }, 0);
        same(&actual, &cpu);
        assert_eq!(before, data);
    }
    for i in 0..MAX_PLANS * 3 {
        plans.prepare(&ops, 21 + i as u32).unwrap();
        assert!(plans.heap_bytes <= TABLE_BYTES && plans.slots.len() <= MAX_PLANS);
    }
    assert!(plans.heap_bytes > 0 && plans.heap_bytes <= TABLE_BYTES);
    plans.clear();
    assert_eq!(plans.heap_bytes, 0);
}

#[test]
fn pointer_walk_preserves_null_count_and_partial_progress() {
    for do_count in [false, true] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.mov(rax, qword_ptr(rax + rdx + 3)).unwrap();
            if do_count {
                a.sub(r10, 1).unwrap();
            } else {
                a.inc(ecx).unwrap();
                a.test(rax, rax).unwrap();
            }
            a.jne(top).unwrap();
        });
        for skew in 0..8 {
            let mut bytes = [0u8; 1032];
            let mut cpu = input();
            let start = bytes.as_mut_ptr() as u64 + skew as u64;
            cpu.gpr[0] = start;
            cpu.gpr[2] = 2;
            cpu.gpr[10] = 63;
            for i in 0..62 {
                let off = i * 16 + skew + 5;
                bytes[off..off + 8].copy_from_slice(&(start + (i as u64 + 1) * 16).to_le_bytes());
            }
            for limit in [0, 1, 31, 62, 63, 70] {
                compare(&ops, &cpu, limit, &mut bytes);
            }
            if do_count {
                let mut plans = Plans::default();
                let id = plans.prepare(&ops, 20).unwrap();
                cpu.gpr[10] = 72;
                assert_eq!(unsafe { plans.run(&mut cpu, id, 20, ops.len(), 241) }, 63);
                assert_eq!(cpu.gpr[10], 9);
                assert_eq!(cpu.gpr[0], 0);
                let before = cpu.clone();
                assert_eq!(unsafe { plans.run(&mut cpu, id, 20, ops.len(), 241) }, 0);
                same(&before, &cpu);
            }
        }
    }
}

#[test]
fn streams_refuse_hidden_writes_and_data_dependent_addresses() {
    for change in 0..11 {
        let mut bad = mixed_fill();
        match change {
            0 => bad[0].r1 = 1,
            1 => bad[0].r1 = 2,
            2 => bad[0].r1 = 9,
            3 => bad[1].base = 9,
            4 => bad[1].index = 9,
            5 => bad[1].base |= B_GS,
            6 => bad[2].base |= B_ADDR32,
            7 => bad[3].kind = K_GENERIC,
            8 => bad[4].r0 = 2,
            9 => bad[4].r0 = 1,
            _ => bad[4].kind = K_DEC_R,
        }
        assert!(Kernel::compile(&bad).is_none(), "change={change}");
    }
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(rax, qword_ptr(rcx)).unwrap();
        a.mov(qword_ptr(r8 + rcx), rax).unwrap();
        a.add(rcx, 8).unwrap();
        a.cmp(rcx, r9).unwrap();
        a.jne(top).unwrap();
    });
    for change in 0..9 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].index = 0,
            1 => bad[1].index = 0,
            2 => bad[1].r1 = 3,
            3 => bad[1].w = 16,
            4 => bad[0].r0 = 4,
            5 => bad[2].imm = 0,
            6 => bad[2].imm = 65536,
            7 => bad[3].r1 = 0,
            _ => bad[3].r1 = 1,
        }
        assert!(Kernel::compile(&bad).is_none(), "change={change}");
    }
}

#[test]
fn aligned_constant_stride_copies_and_fills_keep_element_order() {
    for width in [8, 16, 32, 64] {
        for copy in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                if copy {
                    match width {
                        8 => a.mov(al, byte_ptr(rdx)),
                        16 => a.mov(ax, word_ptr(rdx)),
                        32 => a.mov(eax, dword_ptr(rdx)),
                        _ => a.mov(rax, qword_ptr(rdx)),
                    }
                    .unwrap();
                }
                match width {
                    8 => a.mov(byte_ptr(rcx), al),
                    16 => a.mov(word_ptr(rcx), ax),
                    32 => a.mov(dword_ptr(rcx), eax),
                    _ => a.mov(qword_ptr(rcx), rax),
                }
                .unwrap();
                if copy {
                    a.add(rdx, width / 8).unwrap();
                }
                a.add(rcx, width / 8).unwrap();
                a.sub(r9d, 1).unwrap();
                a.jne(top).unwrap();
            });
            for skew in [0, 1] {
                for distance in [0, 8, 48, 268] {
                    let mut bytes = buffer::<800>();
                    let mut cpu = input();
                    cpu.gpr[2] = ((bytes.as_mut_ptr() as u64 + 7) & !7) + skew;
                    cpu.gpr[1] = cpu.gpr[2] + distance;
                    cpu.gpr[0] = 0x1234_5678_9876_5432;
                    cpu.gpr[9] = 61;
                    compare(&ops, &cpu, 75, &mut bytes);
                }
            }
        }
    }
}

#[test]
fn dependent_prefix_sums_preserve_wrapping_and_unaligned_loads() {
    for wide in [false, true] {
        for lanes in 1..=8 {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                for i in 0..lanes {
                    if wide {
                        a.add(r8, qword_ptr(rdi + rdx * 8 + i * 8 + 1)).unwrap();
                        a.add(r9, r8).unwrap();
                    } else {
                        a.add(r8d, dword_ptr(rdi + rdx * 4 + i * 4 + 1)).unwrap();
                        a.add(r9d, r8d).unwrap();
                    }
                }
                a.add(rdx, lanes).unwrap();
                a.cmp(rdx, 104).unwrap();
                a.jb(top).unwrap();
            });
            let mut data = buffer::<1024>();
            for skew in 0..8 {
                let mut cpu = input();
                cpu.gpr[7] = data.as_ptr() as u64 + skew;
                cpu.gpr[2] = 0;
                for limit in [0, 1, 5, 32, 150] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
            let mut wrong = ops.clone();
            wrong[1].r1 = 9;
            assert!(Kernel::compile(&wrong).is_none());
            if lanes > 1 {
                wrong = ops;
                wrong[2].disp += 1;
                assert!(Kernel::compile(&wrong).is_none());
            }
        }
    }
}

#[test]
fn conditional_extrema_preserve_comparison_order_equality_and_abi_widths() {
    for wide in [false, true] {
        for reverse in [false, true] {
            let mut ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                if wide {
                    a.mov(r8, qword_ptr(rdi + rdx * 8)).unwrap();
                    if reverse {
                        a.cmp(r9, r8)
                    } else {
                        a.cmp(r8, r9)
                    }
                    .unwrap();
                    a.cmova(r9, r8).unwrap();
                } else {
                    a.mov(r8d, dword_ptr(rdi + rdx * 4)).unwrap();
                    if reverse {
                        a.cmp(r9d, r8d)
                    } else {
                        a.cmp(r8d, r9d)
                    }
                    .unwrap();
                    a.cmova(r9d, r8d).unwrap();
                }
                a.inc(rdx).unwrap();
                a.sub(ecx, 3).unwrap();
                a.jne(top).unwrap();
            });
            for cc in [3, 4, 7, 8, 13, 14, 15, 16] {
                ops[2].x = cc;
                for skew in 0..8 {
                    let mut data = buffer::<512>();
                    for start in [None, Some(0), Some(0xff), Some(0x80)] {
                        let mut cpu = input();
                        cpu.gpr[7] = data.as_ptr() as u64 + skew;
                        cpu.gpr[2] = 0;
                        cpu.gpr[1] = 93;
                        cpu.last_bits[9] = 8;
                        if let Some(v) = start {
                            data.fill(v);
                            cpu.gpr[9] = u64::from_le_bytes([v; 8]);
                        }
                        for limit in [1, 7, 39] {
                            compare(&ops, &cpu, limit, &mut data);
                        }
                    }
                }
            }
            for i in 0..5 {
                let mut bad = ops.clone();
                match i {
                    0 => bad[0].base = 9,
                    1 => bad[1].r1 = 2,
                    2 => bad[2].r1 = 7,
                    3 => bad[2].x = 5,
                    _ => bad[4].r0 = 8,
                }
                assert!(Kernel::compile(&bad).is_none());
            }
        }
    }
}

#[test]
fn packed_scalar_rows_keep_original_widths_and_aliased_bytes() {
    for wide in [true, false] {
        let word = if wide { 8 } else { 4 };
        for tail in 0..word {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                for j in 0..3 {
                    if wide {
                        a.mov(r9, qword_ptr(rdx + j * word)).unwrap();
                        a.mov(qword_ptr(rcx + j * word), r9).unwrap();
                    } else {
                        a.mov(r9d, dword_ptr(rdx + j * word)).unwrap();
                        a.mov(dword_ptr(rcx + j * word), r9d).unwrap();
                    }
                }
                let mut off = word * 3;
                if tail & 4 != 0 {
                    a.mov(eax, dword_ptr(rdx + off)).unwrap();
                    a.mov(dword_ptr(rcx + off), eax).unwrap();
                    off += 4;
                }
                if tail & 2 != 0 {
                    a.movsx(r11, word_ptr(rdx + off)).unwrap();
                    a.mov(word_ptr(rcx + off), r11w).unwrap();
                    off += 2;
                }
                if tail & 1 != 0 {
                    a.movzx(eax, byte_ptr(rdx + off)).unwrap();
                    a.mov(byte_ptr(rcx + off), al).unwrap();
                }
                let stride = if tail == 0 { 3 * word } else { 4 * word };
                a.add(rcx, stride).unwrap();
                a.add(rdx, stride).unwrap();
                a.sub(r10, 1).unwrap();
                a.jne(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Transfer(_))));
            for (src, dst) in [(0, 0), (0, 1), (1, 0), (3, 1), (0, 8), (16, 0), (0, 128)] {
                let mut data = buffer::<2048>();
                let mut cpu = input();
                let base = (data.as_mut_ptr() as u64 + 7) & !7;
                cpu.gpr[1] = base + dst;
                cpu.gpr[2] = base + src;
                cpu.gpr[10] = 39;
                for limit in [1, 2, 5, 38, 41] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

fn node_loop(variant: u8, equal: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        match variant {
            0 => {
                a.mov(r8, qword_ptr(rdx - 3)).unwrap();
                a.mov(rax, rdx).unwrap();
                a.mov(rdx, r8).unwrap();
                a.cmp(byte_ptr(r8 + 17), 0x87).unwrap();
            }
            1 => {
                a.mov(rax, rdx).unwrap();
                a.mov(rdx, qword_ptr(rdx - 3)).unwrap();
                a.cmp(word_ptr(rdx + 17), 0x87).unwrap();
            }
            2 => {
                a.mov(rcx, rdx).unwrap();
                a.mov(r8, qword_ptr(rcx - 3)).unwrap();
                a.mov(rdx, r8).unwrap();
                a.cmp(dword_ptr(rdx + 17), 0x87).unwrap();
            }
            _ => {
                a.mov(rdx, qword_ptr(rdx - 3)).unwrap();
                a.cmp(qword_ptr(rdx + 17), 0x87).unwrap();
            }
        }
        if equal { a.je(top) } else { a.jne(top) }.unwrap();
    })
}

#[test]
fn sentinel_chains_match_renamed_links_and_aliased_cycles() {
    for variant in 0..4 {
        for equal in [false, true] {
            let ops = node_loop(variant, equal);
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Nodes(_))));
            for skew in 0..8 {
                for cycle in [false, true] {
                    let mut data = [0u8; 1024];
                    let mut cpu = input();
                    let base = data.as_mut_ptr() as u64;
                    let at = |i: usize| 16 + 48 * i + skew;
                    cpu.gpr[2] = base + at(0) as u64;
                    for i in 0..18 {
                        let dst = if cycle && i == 17 { 4 } else { i + 1 };
                        let next = base + at(dst) as u64;
                        data[at(i) - 3..at(i) + 5].copy_from_slice(&next.to_le_bytes());
                        data[at(dst) + 17] = if (dst == 18) != equal { 0x87 } else { 0x86 };
                    }
                    for limit in [0, 1, 2, 9, 17, 18, 19, 36, 72] {
                        let trips = compare(&ops, &cpu, limit, &mut data);
                        assert_eq!(trips, if cycle { limit } else { limit.min(18) });
                    }
                }
            }
        }
    }
}

#[test]
fn reject_stale_link_copies_and_markers_on_other_pointers() {
    let ops = node_loop(0, true);
    for variant in 0..7 {
        let mut bad = ops.clone();
        match variant {
            0 => bad[0].index = 10,
            1 => bad[1].r1 = 5,
            2 => bad[2].r1 = 2,
            3 => bad[2].w = 32,
            4 => bad[3].base = 0,
            5 => bad[3].index = 10,
            _ => bad[1].r0 = 4,
        }
        assert!(Kernel::compile(&bad).is_none(), "variant {variant}");
    }
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 41).unwrap();
    let mut cpu = input();
    cpu.gpr[2] = 0;
    let mut actual = cpu.clone();
    assert_eq!(
        unsafe { plans.run(&mut actual, id, 41, ops.len(), 8192) },
        0
    );
    same(&cpu, &actual);
}

#[test]
fn interleaved_fills_and_copies_preserve_reused_temporaries_and_partial_writes() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(qword_ptr(rcx), r10).unwrap();
        a.mov(rax, qword_ptr(rdx + 16)).unwrap();
        a.mov(qword_ptr(rcx + 8), rax).unwrap();
        a.lea(rcx, ptr(rcx + 32)).unwrap();
        a.mov(ax, word_ptr(rdx + 10)).unwrap();
        a.mov(word_ptr(rcx - 7), ax).unwrap();
        a.mov(byte_ptr(rdx + 11), r8b).unwrap();
        a.mov(dword_ptr(rdx + 14), 19).unwrap();
        a.add(rdx, 32).unwrap();
        a.sub(r9d, 1).unwrap();
        a.jne(top).unwrap();
    });
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Transfer(_))));
    for delta in [-33i64, -8, -1, 0, 4, 17, 32, 35, 1024] {
        for skew in 0..8 {
            let mut data = buffer::<2048>();
            let mut cpu = input();
            cpu.gpr[1] = data.as_ptr() as u64 + 80 + skew;
            cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(delta);
            cpu.gpr[9] = 23;
            for limit in [0, 1, 2, 3, 4, 11, 25] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    }
}

#[test]
fn scan_preserves_pre_and_post_increment_addresses_and_compare_flags() {
    for post in [false, true] {
        for repeat in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                if !post {
                    a.lea(rdx, ptr(rdx + 1)).unwrap();
                }
                a.cmp(dword_ptr(rcx + rdx * 4 + 3), -1).unwrap();
                if post {
                    a.lea(rdx, ptr(rdx + 1)).unwrap();
                }
                if repeat { a.je(top) } else { a.jne(top) }.unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Scan(_))));
            for skew in 0..4 {
                for trip in [1, 2, 11, 32] {
                    let mut bytes = [if repeat { 0xff } else { 0 }; 192];
                    let marker = 3 + skew + 4 * (trip - 1);
                    bytes[marker..marker + 4].fill(if repeat { 0 } else { 0xff });
                    let mut cpu = input();
                    cpu.gpr[1] = bytes.as_ptr() as u64 + skew as u64;
                    cpu.gpr[2] = if post { 0 } else { u64::MAX };
                    for limit in [1, 2, 17, 38] {
                        assert_eq!(
                            compare(&ops, &cpu, limit, &mut bytes),
                            limit.min(trip as u32)
                        );
                    }
                }
            }
            if post {
                for change in 0..4 {
                    let mut bad = ops.clone();
                    match change {
                        0 => bad[1].kind = K_INC_R,
                        1 => bad[1].base = 8,
                        2 => bad[1].index = 2,
                        _ => bad[1].disp = 2,
                    }
                    assert!(Kernel::compile(&bad).is_none());
                }
            }
        }
    }
}

#[test]
fn reduction_hoists_only_invariant_bounds_and_commits_after_range_checks() {
    for early in [false, true] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.or(r9d, dword_ptr(rax)).unwrap();
            if early {
                a.add(rax, 4).unwrap();
            }
            a.lea(r8, ptr(rcx + rdx * 2 + 12)).unwrap();
            if !early {
                a.add(rax, 4).unwrap();
            }
            a.cmp(rax, r8).unwrap();
            a.jne(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Reduction(_))));
        let mut bytes = buffer::<200>();
        for skew in 0..4 {
            let mut cpu = input();
            cpu.gpr[0] = bytes.as_ptr() as u64 + skew;
            cpu.gpr[1] = cpu.gpr[0];
            cpu.gpr[2] = 58;
            cpu.gpr[8] = 0;
            for limit in [0, 1, 3, 7, 31, 36] {
                assert_eq!(compare(&ops, &cpu, limit, &mut bytes), limit.min(32));
            }
            cpu.gpr[0] = u64::MAX;
            let mut actual = cpu.clone();
            let mut plans = Plans::default();
            let id = plans.prepare(&ops, 0).unwrap();
            assert_eq!(unsafe { plans.run(&mut actual, id, 0, ops.len(), 123) }, 0);
            same(&cpu, &actual);
        }
        for change in 0..6 {
            let mut bad = ops.clone();
            let bound = 1 + usize::from(early);
            match change {
                0 => bad[bound].base = 9,
                1 => bad[bound].base = 8,
                2 => bad[bound].index = 0,
                3 => bad[bound].r0 = 1,
                4 => bad[bound].w = 32,
                _ => bad[0].index = 8,
            }
            assert!(Kernel::compile(&bad).is_none(), "change {change}");
        }
    }
}

#[test]
fn signed_step_crosses_zero_but_never_assumes_no_signed_overflow() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.add(rax, 3).unwrap();
        a.cmp(rax, rcx).unwrap();
        a.jl(top).unwrap();
    });
    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Advance(_))));
    for start in [-100i64, -17, -1, 0, 1, i64::MIN, i64::MAX - 321] {
        for end in [-72i64, -2, 0, 1, 33, i64::MAX] {
            let mut cpu = input();
            cpu.gpr[0] = start as u64;
            cpu.gpr[1] = end as u64;
            for n in [1, 2, 7, 32, 99] {
                compare(&ops, &cpu, n, &mut []);
            }
        }
    }
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 0).unwrap();
    let mut cpu = input();
    cpu.gpr[0] = i64::MAX as u64 - 1;
    let expected = cpu.clone();
    assert_eq!(unsafe { plans.run(&mut cpu, id, 0, ops.len(), 500) }, 0);
    same(&expected, &cpu);
}

#[test]
fn ordered_pointer_stops_handle_inclusive_endpoints_and_both_operand_orders() {
    for (forward, reverse, sign) in [
        (3, 8, 0),
        (7, 4, 0),
        (13, 16, 1u64 << 63),
        (15, 14, 1u64 << 63),
    ] {
        for delta in [1, 3, 32] {
            let mut ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                a.add(rax, delta).unwrap();
                a.cmp(rax, rcx).unwrap();
                a.jbe(top).unwrap();
            });
            for reversed in [false, true] {
                if reversed {
                    ops[1].r0 = 1;
                    ops[1].r1 = 0;
                }
                ops[2].x = if reversed { reverse } else { forward };
                for (start, end) in [
                    (0, 0),
                    (0, u64::MAX),
                    (1, 0),
                    (43, 43),
                    (1, 2),
                    (1, 4),
                    (0, 32),
                    (0, 65),
                ] {
                    let mut cpu = input();
                    cpu.gpr[0] = start ^ sign;
                    cpu.gpr[1] = end ^ sign;
                    for n in [1, 2, 7, 35, 71] {
                        compare(&ops, &cpu, n, &mut []);
                    }
                }
                let mut cpu = input();
                cpu.gpr[0] = u64::MAX ^ sign;
                cpu.gpr[1] = u64::MAX ^ sign;
                let orig = cpu.clone();
                let mut plans = Plans::default();
                let id = plans.prepare(&ops, 0).unwrap();
                assert_eq!(unsafe { plans.run(&mut cpu, id, 0, ops.len(), 64) }, 0);
                same(&orig, &cpu);
            }
        }
    }
}

#[test]
fn misaligned_acquires_cover_every_granule_position_and_feature_fallback() {
    use crate::emu::features::{host, without_features, HostFeatures};
    fn check<const W: u32>() {
        let data = buffer::<4096>();
        let aligned = (data.as_ptr() as u64 + 15) & !15;
        let bytes = u64::from(W / 8);
        let available = host().has(HostFeatures::LSE2);
        let seed = 0xefff_ffff_ffff_a55a;
        for skew in 0..16 {
            if skew % bytes == 0 {
                continue;
            }
            let first = aligned + skew;
            for stride in [bytes, 2 * bytes, 3 * bytes, 5 * bytes, 64] {
                for n in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 47] {
                    for op in [A_ADD, A_SUB, A_XOR, A_AND] {
                        let got = unsafe { stream::packed_words::<W>(first, stride, n, seed, op) };
                        if !available || n < 8 || op == A_AND {
                            assert!(got.is_none());
                            continue;
                        }
                        let mut expected = seed;
                        for i in 0..n {
                            let offset =
                                (first - data.as_ptr() as u64 + u64::from(i) * stride) as usize;
                            let mut word = [0u8; 8];
                            word[..bytes as usize]
                                .copy_from_slice(&data[offset..offset + bytes as usize]);
                            let v = u64::from_le_bytes(word);
                            expected = match op {
                                A_ADD => expected.wrapping_add(v),
                                A_SUB => expected.wrapping_sub(v),
                                _ => expected ^ v,
                            };
                        }
                        assert_eq!(
                            got,
                            Some(expected),
                            "width={W} skew={skew} stride={stride} length={n} op={op}"
                        );
                    }
                }
            }
            without_features(HostFeatures::LSE2, || {
                assert_eq!(
                    unsafe { stream::packed_words::<W>(first, bytes, 15, seed, A_ADD) },
                    None
                );
            });
        }
    }
    check::<16>();
    check::<32>();
    check::<64>();
    without_features(
        HostFeatures::LSE2,
        scalar_reductions_keep_partial_writes_and_final_flags,
    );
}

#[test]
fn running_sums_follow_the_live_value_through_alternating_registers() {
    for width in [32, 64] {
        for bits in [8, 16, 32, 64] {
            for rename in [false, true] {
                let ops = assemble(|a| {
                    let mut top = a.create_label();
                    a.set_label(&mut top).unwrap();
                    let mut previous = 0;
                    for (i, temp) in [1, 2, 3, if rename { 0 } else { 2 }]
                        .into_iter()
                        .enumerate()
                    {
                        let small = [r8d, r9d, r10d, r11d];
                        let large = [r8, r9, r10, r11];
                        let p = rcx + rdx + (i as i32 * bits / 8);
                        match bits {
                            8 => a.movzx(small[temp], byte_ptr(p)),
                            16 => a.movzx(large[temp], word_ptr(p)),
                            32 => a.mov(small[temp], dword_ptr(p)),
                            _ => a.mov(large[temp], qword_ptr(p)),
                        }
                        .unwrap();
                        let (l, r) = if rename {
                            (temp, previous)
                        } else {
                            (previous, temp)
                        };
                        if width == 64 {
                            a.add(large[l], large[r]).unwrap();
                            a.add(rax, large[l]).unwrap();
                        } else {
                            a.add(small[l], small[r]).unwrap();
                            a.add(eax, small[l]).unwrap();
                        }
                        previous = l;
                    }
                    a.add(rdx, bits / 2).unwrap();
                    a.cmp(rdx, bits / 2 * 27).unwrap();
                    a.jne(top).unwrap();
                });
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Aggregate(_))));
                let mut data = buffer::<1024>();
                for skew in 0..8 {
                    let mut cpu = input();
                    cpu.gpr[1] = data.as_ptr() as u64 + skew;
                    cpu.gpr[2] = 0;
                    cpu.gpr[8] = u64::MAX - 65;
                    cpu.gpr[0] = u64::MAX - 97;
                    for limit in [1, 2, 10, 26, 27, 28] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
                for change in 0..7 {
                    let mut bad = ops.clone();
                    match change {
                        0 => bad[0].r0 = 1,
                        1 => bad[3].r0 = 2,
                        2 => bad[2].r0 = 8,
                        3 => bad[6].disp += 1,
                        4 => bad[4].x = A_SUB,
                        5 => bad[10].r1 = 5,
                        _ => bad[7].w = 16,
                    }
                    assert!(
                        !matches!(Kernel::compile(&bad), Some(Kernel::Aggregate(_))),
                        "{change}"
                    );
                }
            }
        }
    }
}

#[test]
fn running_sums_split_after_32_ops_and_charge_only_whole_groups() {
    for kind in 0..4 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            match kind {
                0 => a.add(r8, -16).unwrap(),
                1 => a.sub(r8d, 16).unwrap(),
                _ => (),
            }
            for i in 0..16 {
                let (old, next) = if i % 2 == 0 { (r9d, r11d) } else { (r11d, r9d) };
                a.movzx(next, byte_ptr(rdx + r10 + i)).unwrap();
                a.add(next, old).unwrap();
                a.add(eax, next).unwrap();
            }
            a.add(r10, 16).unwrap();
            match kind {
                0 => {
                    a.cmp(r8, 15).unwrap();
                    a.ja(top).unwrap();
                }
                1 => {
                    a.cmp(r8d, 16).unwrap();
                    a.jae(top).unwrap();
                }
                2 => {
                    a.cmp(r10d, 128).unwrap();
                    a.jne(top).unwrap();
                }
                _ => {
                    a.cmp(r8d, r10d).unwrap();
                    a.jne(top).unwrap();
                }
            }
        });
        assert!(ops.len() > BLK_MAX_INSNS);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Aggregate(_))));
        let mut data = buffer::<1024>();
        for n in [0, 1, 15, 16, 17, 31, 32, 33, 79, 121, 128, 143, u64::MAX] {
            let mut cpu = input();
            cpu.gpr[8] = if kind == 1 {
                n | 0x7fff_0000_0000_0000
            } else {
                n
            };
            cpu.gpr[10] = if kind < 2 { 0 } else { 0xffff_fff0 };
            cpu.gpr[2] = (data.as_mut_ptr() as u64 + 1).wrapping_sub(cpu.gpr[10]);
            for limit in [0, 1, 2, 7, 8, 9, 17, 33] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
        if kind <= 1 {
            for i in 0..5 {
                let mut bad = ops.clone();
                let cmp = bad.len() - 2;
                match i {
                    0 => bad[cmp].imm = 13,
                    1 => bad[cmp].r0 = 10,
                    2 => bad[0].r0 = 9,
                    3 => bad[0].imm = 0,
                    _ => bad[1].base = 8,
                }
                assert!(Kernel::compile(&bad).is_none(), "kind={kind} change={i}");
            }
        }
    }
}

#[test]
fn reversed_compare_must_not_turn_a_second_cursor_write_into_an_invariant_endpoint() {
    let ops = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.add(eax, dword_ptr(rcx + rdx)).unwrap();
        a.add(rdx, 4).unwrap();
        a.lea(rdx, ptr(r9 + 100)).unwrap();
        a.cmp(r8, rdx).unwrap();
        a.jne(top).unwrap();
    });
    assert!(Kernel::compile(&ops).is_none());
}

#[test]
fn chunked_transfers_consume_only_whole_records_with_ordered_overlap() {
    for vector in [false, true] {
        for before in [false, true] {
            let chunk = if vector { 32 } else { 3 };
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                if vector {
                    a.vmovdqu(ymm5, ymmword_ptr(r8 + rcx - 2)).unwrap();
                    a.vmovdqu(ymmword_ptr(r15 + rcx), ymm5).unwrap();
                } else {
                    for i in 0..chunk {
                        a.movzx(edi, byte_ptr(r8 + rcx + i - 2)).unwrap();
                        a.mov(byte_ptr(r15 + rcx + i), dil).unwrap();
                    }
                }
                if before {
                    a.add(rcx, chunk).unwrap();
                }
                a.add(r9d, -chunk).unwrap();
                if !before {
                    a.add(rcx, chunk).unwrap();
                }
                a.cmp(r9d, chunk - 1).unwrap();
                a.ja(top).unwrap();
            });
            assert!(matches!(
                Kernel::compile(&ops),
                Some(Kernel::Transfer(_) | Kernel::VectorTransfer(_))
            ));
            for delta in [-32i64, -3, -1, 0, 1, 2, 4, 33, 301] {
                for count in [0, chunk - 1, chunk, chunk + 1, 2 * chunk - 1, 7 * chunk + 2] {
                    let mut data = buffer::<1024>();
                    let mut cpu = input();
                    cpu.gpr[1] = 0;
                    cpu.gpr[8] = data.as_mut_ptr() as u64 + 69;
                    cpu.gpr[9] = 0x1234_5678_0000_0000 | count as u64;
                    cpu.gpr[15] = (cpu.gpr[8] - 2).wrapping_add_signed(delta);
                    for limit in [0, 1, 2, 4, 8, 13] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
            for i in 0..4 {
                let mut bad = ops.clone();
                let len = bad.len();
                match i {
                    0 => bad[0].base = 9,
                    1 => bad[len - 2].imm = 1,
                    2 => bad[len - 2].r0 = 1,
                    _ => bad[1].index = 9,
                }
                assert!(
                    Kernel::compile(&bad).is_none(),
                    "change={i} vector={vector}"
                );
            }
        }
    }
}
