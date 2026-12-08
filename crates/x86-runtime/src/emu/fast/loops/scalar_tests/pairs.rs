use super::*;

#[test]
fn scalar_pairs_forward_aliases_preserve_order_and_restart_at_either_access() {
    let mut cpu = input();
    let mut words = [0u64; 12];
    let base = words.as_mut_ptr() as u64;
    for id in 50..=59 {
        let ops = assemble(|a| {
            match id {
                52 | 56 => a.mov(rax, rsi).unwrap(),
                58 => a.mov(eax, dword_ptr(rsi + 5)).unwrap(),
                59 => a.movsxd(rax, dword_ptr(rsi + 5)).unwrap(),
                _ => a.mov(rax, qword_ptr(rsi + 5)).unwrap(),
            }
            match id {
                50 => a.mov(rax, qword_ptr(rax + 3)).unwrap(),
                51 => a.mov(rdi, qword_ptr(rdi + 3)).unwrap(),
                52 => a.mov(r9, qword_ptr(rax + 3)).unwrap(),
                53 => a.movsxd(r9, dword_ptr(rax + 3)).unwrap(),
                54 => a.mov(qword_ptr(rdi + 3), rax).unwrap(),
                55 => a.add(rax, -7).unwrap(),
                56 => a.mov(r9, rax).unwrap(),
                57 => a.lea(r9, qword_ptr(rax + rax * 8 - 7)).unwrap(),
                58 => a.mov(dword_ptr(rdi + 3), eax).unwrap(),
                59 => a.imul_3(r9, rax, -31).unwrap(),
                _ => unreachable!(),
            }
            a.jmp(r11).unwrap();
        });
        for track in [0, 1] {
            cpu.jx.lb_on = track;
            for skew in 0..8 {
                // Exercise every alignment, including partially overlapping
                // copies. The second pointer can be the first result.
                words.fill(0x80ff_ffff_8102_0304);
                cpu.gpr[6] = base + skew;
                cpu.gpr[7] = base + skew + 3;
                let slot = (cpu.gpr[6] + 5) as *mut u64;
                if matches!(id, 50 | 53) {
                    unsafe { slot.write_unaligned(base + 48 + skew) };
                }
                assert_eq!(check(&ops, &cpu, 2, &mut words), id | 128);
                if matches!(id, 50..=54 | 58) {
                    match id {
                        50 | 53 => unsafe { slot.write_unaligned(u64::MAX - 2) },
                        52 => cpu.gpr[6] = 1 << 47,
                        _ => cpu.gpr[7] = 0,
                    }
                    assert_eq!(check(&ops, &cpu, 1, &mut words), id | 128);
                }
                if !matches!(id, 52 | 56) {
                    cpu.gpr[6] = u64::MAX - 4;
                    assert_eq!(check(&ops, &cpu, 0, &mut words), id | 128);
                }
            }
        }
    }
}

#[test]
fn scalar_pairs_chain_with_other_rows_and_keep_their_own_flags() {
    let ops = assemble(|a| {
        a.cmp(r11, rdx).unwrap();
        a.mov(rsi, qword_ptr(rsi)).unwrap();
        a.mov(qword_ptr(rsi + 8), rsi).unwrap();
        a.mov(rax, qword_ptr(rdi)).unwrap();
        a.add(rax, 1).unwrap();
        a.movsxd(r10, dword_ptr(rsi + 16)).unwrap();
        a.imul_3(r10, r10, -1).unwrap();
        a.mov(rcx, r10).unwrap();
        a.mov(rdx, rax).unwrap();
        a.mov(r9, qword_ptr(rdx)).unwrap();
        a.jmp(r11).unwrap();
    });
    let mut cpu = input();
    let mut words = [0u64; 8];
    let base = words.as_mut_ptr() as u64;
    for track in [0, 1] {
        cpu.jx.lb_on = track;
        cpu.gpr[6] = base;
        cpu.gpr[7] = base + 24;
        for x in [0, 0x8000_0000, 0xffff_ffff] {
            for (y, done) in [(base - 1, 10), (u64::MAX, 9), (i64::MAX as u64, 9)] {
                words[..4].copy_from_slice(&[base, 42, x, y]);
                check(&ops, &cpu, done, &mut words);
            }
        }
    }
}

#[test]
fn scalar_signed_dword_shift_preserves_aliases_and_flag_inputs() {
    let mut words = [0u64; 4];
    let base = words.as_mut_ptr() as u64;
    for dst in [r8, rsi] {
        for shift in [1, 3, 31, 32, 63] {
            let ops = assemble(|a| {
                a.movsxd(dst, dword_ptr(rsi - 3)).unwrap();
                a.shl(dst, shift).unwrap();
                a.mov(r9, dst).unwrap();
                a.jmp(r11).unwrap();
            });
            for track in [0, 1] {
                let mut cpu = input();
                cpu.jx.lb_on = track;
                for skew in 0..8 {
                    cpu.gpr[6] = base + skew + 3;
                    for v in [0, 1, -1, i32::MIN, i32::MAX] {
                        unsafe { ((base + skew) as *mut i32).write_unaligned(v) };
                        assert_eq!(check(&ops, &cpu, 3, &mut words), 102 | 128);
                    }
                }
                cpu.gpr[6] = 2;
                assert_eq!(check(&ops, &cpu, 0, &mut words), 102 | 128);
            }
            let mut other = ops.clone();
            other[1].r0 = 1;
            let mut tokens = Box::default();
            scalar::prepare(&other, &mut tokens, 0, other.len()).unwrap();
            assert_eq!(tokens[0] as u8, 106);
        }
    }
}
