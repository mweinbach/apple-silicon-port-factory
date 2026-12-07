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
                        assert_eq!(check(&ops, &cpu, 5, &mut words), 108);
                        // Also leave the OR as the final flag producer
                        // immediately before a branch.
                        let mut tail = ops.clone();
                        tail.remove(4);
                        assert_eq!(check(&tail, &cpu, 4, &mut words), 108);
                    }
                }
                for bad in [0, 1 << 47, u64::MAX] {
                    cpu.gpr[6] = bad;
                    assert_eq!(check(&ops, &cpu, 0, &mut words), 108);
                }
            }
        }
    }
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
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
    assert_eq!(tokens[1] as u8, 108 | 128);
    let mut words = [0u64; 3];
    let addr = words.as_mut_ptr() as u64 + 5;
    for track in [0, 1] {
        for data in [0, 0x8000, 0x01ff, 0xff80] {
            unsafe { (addr as *mut u16).write_unaligned(data) };
            for (last, count) in [(addr - 1, 1), (addr, 3), (addr + 1, 5)] {
                let mut actual = input();
                actual.jx.lb_on = track;
                actual.gpr[6] = addr;
                let mut expected = actual.clone();
                for op in &ops[..count] {
                    assert!(matches!(unsafe { exec(&mut expected, op) }, Fx::Done));
                }
                let done = unsafe {
                    scalar::run_guarded(
                        &mut actual,
                        ops.as_ptr(),
                        tokens.as_ptr(),
                        tag,
                        mask,
                        Some(last),
                    )
                };
                assert_eq!(done, count);
                same(&actual, &expected);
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
                        assert_eq!(check(&ops, &cpu, 2, &mut words), 95);
                    }
                }
                cpu.gpr[0] = base.wrapping_neg();
                assert_eq!(check(&ops, &cpu, 1, &mut words), 95);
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
