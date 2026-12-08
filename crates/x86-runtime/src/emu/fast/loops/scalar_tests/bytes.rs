use super::*;

#[test]
fn scalar_merge_keeps_both_loads_and_the_shifted_register_live() {
    let mut words = [0u64; 8];
    let base = words.as_mut_ptr() as u64;
    for scaled in [false, true] {
        for low in [edx, esi, eax] {
            let ops = assemble(|a| {
                if scaled {
                    a.movzx(r9d, byte_ptr(rsi + rax * 2 - 3)).unwrap();
                } else {
                    a.movzx(r9d, byte_ptr(rsi + 3)).unwrap();
                }
                a.shl(r9d, 8).unwrap();
                if scaled {
                    a.movzx(low, byte_ptr(rsi + rax * 2 - 2)).unwrap();
                } else {
                    a.movzx(low, byte_ptr(rsi + 4)).unwrap();
                }
                a.or(low, r9d).unwrap();
                a.mov(r8, r9).unwrap();
                a.jmp(r11).unwrap();
            });
            let mut cpu = input();
            cpu.gpr[0] = 3;
            for track in [0, 1] {
                cpu.jx.lb_on = track;
                for skew in 0..8 {
                    cpu.gpr[6] = base + skew;
                    for data in [0, 0xff, 0x8001, 0x7f80, 0xffff] {
                        unsafe { ((base + skew + 3) as *mut u16).write_unaligned(data) };
                        assert_eq!(check(&ops, &cpu, 5, &mut words), 108 | 128);
                        // Also leave the OR as the final flag producer
                        // immediately before a branch.
                        let mut tail = ops.clone();
                        tail.remove(4);
                        assert_eq!(check(&tail, &cpu, 4, &mut words), 108 | 128);
                    }
                }
                for bad in [0, 1 << 47, u64::MAX] {
                    cpu.gpr[6] = bad;
                    assert_eq!(check(&ops, &cpu, 0, &mut words), 108 | 128);
                }
            }
        }
    }
}

fn check_load_cut(ops: &[FastOp], input: &Cpu, first: u8, last: u64, count: usize) {
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(ops, &mut tokens, 0, ops.len()).unwrap();
    assert_eq!(tokens[1] as u8, first | 128);
    let mut expected = input.clone();
    for op in &ops[..count] {
        assert!(matches!(unsafe { exec(&mut expected, op) }, Fx::Done));
    }
    let mut actual = input.clone();
    // Keep the signal guard around the handler alone. An over-wide
    // access at the last readable byte should fail just this check.
    let done = unsafe {
        crate::emu::verify::run_guarded(|| {
            scalar::run_guarded(
                &mut actual,
                ops.as_ptr(),
                tokens.as_ptr(),
                tag,
                mask,
                Some(last),
            )
        })
    };
    assert_eq!(done, Ok(count));
    same(&actual, &expected);
}

#[test]
fn scalar_merge_stops_at_the_first_unreadable_byte() {
    let ops = assemble(|a| {
        a.cmp(rdx, 1).unwrap();
        a.movzx(r9d, byte_ptr(rsi)).unwrap();
        a.shl(r9d, 8).unwrap();
        a.movzx(esi, byte_ptr(rsi + 1)).unwrap();
        a.or(esi, r9d).unwrap();
        a.jmp(r11).unwrap();
    });
    let mut words = [0u64; 3];
    let addr = words.as_mut_ptr() as u64 + 5;
    for track in [0, 1] {
        for data in [0, 0x8000, 0x01ff, 0xff80] {
            unsafe { (addr as *mut u16).write_unaligned(data) };
            for (last, count) in [(addr - 1, 1), (addr, 3), (addr + 1, 5)] {
                let mut actual = input();
                actual.jx.lb_on = track;
                actual.gpr[6] = addr;
                check_load_cut(&ops, &actual, 108, last, count);
            }
        }
    }
}

#[test]
fn scalar_merge_rejects_dependencies_and_nonadjacent_addresses() {
    let ops = assemble(|a| {
        a.movzx(r9d, byte_ptr(rsi + rax * 2)).unwrap();
        a.shl(r9d, 8).unwrap();
        a.movzx(ecx, byte_ptr(rsi + rax * 2 + 1)).unwrap();
        a.or(ecx, r9d).unwrap();
        a.jmp(r11).unwrap();
    });
    for case in 0..8 {
        let mut changed = ops.clone();
        match case {
            0 => changed[1].imm = 7,
            1 => changed[2].disp = 2,
            2 => changed[3].r1 = 0,
            3 => changed[2].index = 2,
            4 => changed[2].x ^= 64,
            5 => {
                changed[0].base = 9;
                changed[2].base = 9;
            }
            6 => {
                changed[0].index = 9;
                changed[2].index = 9;
            }
            _ => {
                changed[2].r0 = 9;
                changed[3].r0 = 9;
            }
        }
        let mut tokens = Box::default();
        scalar::prepare(&changed, &mut tokens, 0, changed.len()).unwrap();
        assert_ne!(tokens[0] as u8, 108 | 128, "case {case}");
    }
}

fn signed_bytes(three: bool, (dst, full): (AsmRegister32, AsmRegister64)) -> Vec<FastOp> {
    assemble(|a| {
        a.cmp(rax, 5).unwrap();
        a.movsx(r9, byte_ptr(rsi - 1)).unwrap();
        if three {
            a.shl(r9, 16).unwrap();
            a.movzx(edx, byte_ptr(rsi)).unwrap();
            a.shl(edx, 8).unwrap();
            a.or(rdx, r9).unwrap();
            a.movzx(dst, byte_ptr(rsi + 1)).unwrap();
            a.or(full, rdx).unwrap();
        } else {
            a.shl(r9, 8).unwrap();
            a.movzx(dst, byte_ptr(rsi)).unwrap();
            a.or(full, r9).unwrap();
        }
        a.jmp(r11).unwrap();
    })
}

#[test]
fn scalar_signed_bytes_resume_with_the_last_completed_flags() {
    let mut words = [0u64; 4];
    let base = words.as_mut_ptr() as u64;
    for (three, dst) in [
        (false, (eax, rax)),
        (false, (esi, rsi)),
        (true, (eax, rax)),
        (true, (esi, rsi)),
        (true, (r9d, r9)),
    ] {
        let ops = signed_bytes(three, dst);
        for track in [0, 1] {
            for skew in 0..8 {
                let addr = base + skew;
                for bytes in [0, 0x000080, 0xff017f, 0x05ffff, 0xffffff] {
                    unsafe { (addr as *mut u32).write_unaligned(bytes) };
                    // The compare, high-byte shift, middle OR or final OR
                    // must supply both the registers and the saved flags.
                    for (last, count) in [
                        (addr - 1, 1),
                        (addr, 3),
                        (addr + 1, if three { 6 } else { 5 }),
                        (addr + 2, ops.len() - 1),
                    ] {
                        let mut actual = input();
                        actual.jx.lb_on = track;
                        actual.gpr[6] = addr + 1;
                        check_load_cut(&ops, &actual, 103, last, count);
                    }
                }
            }
        }
    }
}

#[cfg(target_vendor = "apple")]
#[test]
fn scalar_signed_loads_stop_at_the_last_byte_before_a_guard_page() {
    let two = signed_bytes(false, (esi, rsi));
    let three = signed_bytes(true, (esi, rsi));
    let word = assemble(|a| {
        a.cmp(rax, 5).unwrap();
        a.movsxd(r9, dword_ptr(rsi - 1)).unwrap();
        a.shl(r9, 1).unwrap();
        a.jmp(r11).unwrap();
    });
    before_guard_page(|end| {
        // SAFETY: only the final seven bytes of the writable page.
        unsafe { core::ptr::write_bytes(end.sub(7), 0x85, 7) };
        // Index by the number of readable bytes. The initial CMP always
        // completes. The dword path needs four bytes even when unaligned.
        for (ops, row, width, retired) in [
            (&two, 103, 1, &[1, 3, 5][..]),
            (&three, 103, 1, &[1, 3, 6, 8]),
            (&word, 102, 4, &[1, 1, 1, 1, 3, 3, 3, 3]),
        ] {
            for (available, &count) in retired.iter().enumerate() {
                let mut cpu = input();
                cpu.gpr[6] = end as u64 + 1 - available as u64;
                check_load_cut(ops, &cpu, row, end as u64 - width, count);
            }
        }
    });
}

#[test]
fn scalar_signed_bytes_require_exact_addresses_registers_and_widths() {
    let ops = signed_bytes(true, (r9d, r9));
    for case in 0..15 {
        let mut changed = ops.clone();
        match case {
            0 => changed[1].base = 9,
            1 => changed[1].index = 0,
            2 => changed[2].imm = 8,
            3 => changed[2].r0 = 0,
            4 => changed[3].disp = 5,
            5 => changed[3].index = 3,
            6 => changed[3].r0 = 9,
            7 => {
                changed[3].r0 = 6;
                changed[4].r0 = 6;
                changed[5].r0 = 6;
                changed[7].r1 = 6;
            }
            8 => changed[4].w = 64,
            9 => changed[4].imm = 7,
            10 => changed[5].r1 = 0,
            11 => changed[6].base = 9,
            12 => changed[6].disp = 3,
            13 => {
                changed[6].r0 = 2;
                changed[7].r0 = 2;
            }
            _ => changed[7].w = 32,
        }
        let mut tokens = Box::default();
        scalar::prepare(&changed, &mut tokens, 0, changed.len()).unwrap();
        assert_ne!(tokens[1] as u8, 103 | 128, "case {case}");
    }
}

#[test]
fn scalar_table_byte_uses_current_memory_and_publishes_the_lea_before_an_exit() {
    let mut words = [0u64; 5];
    let base = words.as_mut_ptr() as u64;
    for swapped in [false, true] {
        for dest in [eax, ecx, r8d] {
            let mut ops = assemble(|a| {
                a.lea(rcx, qword_ptr(rdx)).unwrap();
                if swapped {
                    a.movzx(dest, byte_ptr(rax + rcx)).unwrap();
                } else {
                    a.movzx(dest, byte_ptr(rcx + rax)).unwrap();
                }
                a.jmp(r11).unwrap();
            });
            ops[0].base = RNONE;
            ops[0].disp = base as i64;
            let mut cpu = input();
            for track in [0, 1] {
                cpu.jx.lb_on = track;
                for i in 0..8 {
                    cpu.gpr[0] = i;
                    for value in [0, 0x80, 0xff, 1] {
                        unsafe { ((base + i) as *mut u8).write(value) };
                        assert_eq!(check(&ops, &cpu, 2, &mut words), 95 | 128);
                    }
                }
                cpu.gpr[0] = base.wrapping_neg();
                assert_eq!(check(&ops, &cpu, 1, &mut words), 95 | 128);
            }
            for case in 0..4 {
                let mut changed = ops.clone();
                match case {
                    0 => changed[1].disp = 1,
                    1 => changed[1].x |= 64,
                    2 => changed[0].r0 = 2,
                    _ => {
                        changed[1].base = 1;
                        changed[1].index = 1;
                    }
                }
                let mut tokens = Box::default();
                scalar::prepare(&changed, &mut tokens, 0, changed.len()).unwrap();
                assert_ne!(tokens[0] as u8, 95 | 128);
            }
        }
    }
}

#[test]
fn scalar_sign_fusion_requires_an_equivalent_test_and_rechecks_the_guard() {
    let mut words = [0u64; 3];
    let mut cpu = input();
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    for (case, row) in [
        (0, 74 | 128),
        (1, 75 | 128),
        (2, 98),
        (3, 92),
        (4, 92),
        (5, 92),
        (6, 90),
    ] {
        let ops = assemble(|a| {
            match case {
                1 | 2 => a.movzx(eax, byte_ptr(rsi + 3)),
                3 => a.movsx(rax, byte_ptr(rsi + rdx * 2 + 3)),
                6 => a.movsx(eax, byte_ptr(rsi + 3)),
                _ => a.movsx(rax, byte_ptr(rsi + 3)),
            }
            .unwrap();
            match case {
                1 => a.test(al, al),
                4 => a.test(r8, r8),
                _ => a.test(rax, rax),
            }
            .unwrap();
            if case == 5 { a.jns(BASE) } else { a.js(BASE) }.unwrap();
        });
        for track in [1, 0] {
            cpu.jx.lb_on = track;
            cpu.gpr[2] = 1;
            for byte in [0, 1, 127, 128, 255] {
                words[0] = u64::from_ne_bytes([1, 2, 3, byte, 4, !byte, 6, 7]);
                assert_eq!(check(&ops, &cpu, 2, &mut words), row);
            }
            let mut bad = cpu.clone();
            for source in [0, (1 << 47) - 8, u64::MAX] {
                bad.gpr[6] = source;
                assert_eq!(check(&ops, &bad, 0, &mut words), row);
            }
        }
    }
}

#[test]
fn scalar_mask_shift_and_merge_respect_aliases_width_and_or_flags() {
    for (dst, shift, rhs, expected) in [
        (r8d, 1, rax, 28 | 128),
        (r8d, 7, rax, 28 | 128),
        (r8d, 31, rax, 28 | 128),
        (r8d, 7, r8, 18),
        (r9d, 7, rax, 18),
    ] {
        let ops = assemble(|a| {
            a.and(r8d, -129).unwrap();
            a.shl(dst, shift).unwrap();
            a.or(r8, rhs).unwrap();
            a.jmp(r11).unwrap();
        });
        for track in [0, 1] {
            let mut cpu = input();
            cpu.jx.lb_on = track;
            for data in [0, 0x80, 0x8000_0000, 1u64 << 63, u64::MAX] {
                cpu.gpr[8] = data;
                cpu.gpr[0] = data.rotate_left(17);
                assert_eq!(check(&ops, &cpu, 3, &mut []), expected);
            }
        }
    }
}

#[test]
fn scalar_load_advance_preserves_incoming_flags_at_either_memory_cut() {
    let ops = assemble(|a| {
        a.cmp(rax, rdx).unwrap();
        a.mov(rbx, qword_ptr(rdi + 1)).unwrap();
        a.mov(rsi, qword_ptr(rdi + 10)).unwrap();
        a.add(rsi, -7).unwrap();
        a.jmp(BASE).unwrap();
    });
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    assert_eq!(tokens[1] as u8, 44 | 128);
    let mut words = [u64::MAX; 4];
    let base = words.as_mut_ptr() as u64;
    for track in [1, 0] {
        for (last, retired) in [(0, 1), (1, 2), (9, 2), (10, 4)] {
            let mut cpu = input();
            cpu.jx.lb_on = track;
            cpu.gpr[7] = base;
            let mut reference = cpu.clone();
            for op in &ops[..retired] {
                assert!(matches!(unsafe { exec(&mut reference, op) }, Fx::Done));
            }
            let progress = unsafe {
                scalar::run_guarded(
                    &mut cpu,
                    ops.as_ptr(),
                    tokens.as_ptr(),
                    tag,
                    mask,
                    Some(base + last),
                )
            };
            assert_eq!(progress, retired);
            same(&cpu, &reference);
        }
    }
}

#[test]
fn scalar_paired_byte_comparisons_can_stop_before_either_load() {
    let mut words = [0u64; 4];
    let base = words.as_mut_ptr() as u64;
    for subtract in [false, true] {
        let ops = assemble(|a| {
            // An incomplete comparison must retain this earlier producer.
            a.cmp(r10, r11).unwrap();
            if subtract {
                a.movzx(eax, byte_ptr(rsi + r14 * 2 + 1)).unwrap();
                a.movzx(edx, byte_ptr(rdi + r14 * 2 + 11)).unwrap();
                a.sub(eax, edx).unwrap();
                a.jne(BASE).unwrap();
            } else {
                a.movzx(eax, byte_ptr(rsi + 3)).unwrap();
                a.movzx(edx, byte_ptr(rdi + 13)).unwrap();
                a.xor(dl, al).unwrap();
                a.jns(BASE).unwrap();
            }
        });
        let mut tokens = Box::default();
        let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        assert_eq!(tokens[1] as u8, if subtract { 43 | 128 } else { 47 | 128 });
        for track in [0, 1] {
            for (first, second) in [(0, 255), (128, 127), (129, 255), (127, 127), (255, 0)] {
                words[0] = first << 24;
                words[1] = second << 40;
                for (last, retired) in [(2, 1), (3, 2), (12, 2), (13, 4)] {
                    let mut cpu = input();
                    cpu.gpr[6] = base;
                    cpu.gpr[7] = base;
                    cpu.gpr[14] = 1;
                    cpu.gpr[10] = 1 << 63;
                    cpu.gpr[11] = 1;
                    cpu.jx.lb_on = track;
                    let mut reference = cpu.clone();
                    for op in &ops[..retired] {
                        assert!(matches!(unsafe { exec(&mut reference, op) }, Fx::Done));
                    }
                    let progress = unsafe {
                        scalar::run_guarded(
                            &mut cpu,
                            ops.as_ptr(),
                            tokens.as_ptr(),
                            tag,
                            mask,
                            Some(base + last),
                        )
                    };
                    assert_eq!(progress, retired);
                    same(&cpu, &reference);
                }
            }
        }
    }
}

#[test]
fn scalar_byte_pair_rejects_changed_index_scale_destinations_and_widths() {
    for mode in 0..7 {
        let ops = assemble(|a| {
            if mode < 5 {
                let index = if mode == 0 { rax } else { r14 };
                a.movzx(eax, byte_ptr(rsi + index * 2)).unwrap();
                let index2 = if mode == 1 { r12 } else { index };
                let scale = if mode == 2 { 4 } else { 2 };
                a.movzx(edx, byte_ptr(rdi + index2 * scale + 1)).unwrap();
                a.sub(eax, if mode == 3 { ecx } else { edx }).unwrap();
                if mode == 4 { a.je(BASE) } else { a.jne(BASE) }.unwrap();
            } else {
                a.movzx(eax, byte_ptr(rsi)).unwrap();
                a.movzx(edx, byte_ptr(rdi + 1)).unwrap();
                if mode == 5 {
                    a.xor(dl, cl)
                } else {
                    a.xor(dx, ax)
                }
                .unwrap();
                a.jns(BASE).unwrap();
            }
        });
        let mut bytes = [0x0202_0202_0202_0202; 4];
        let mut cpu = input();
        cpu.gpr[0] = 1;
        cpu.gpr[6] = bytes.as_mut_ptr() as u64;
        cpu.gpr[7] = cpu.gpr[6];
        cpu.gpr[12] = 2;
        cpu.gpr[14] = 1;
        assert_eq!(
            check(&ops, &cpu, 3, &mut bytes),
            if mode < 5 { 42 } else { 98 }
        );
    }
}
