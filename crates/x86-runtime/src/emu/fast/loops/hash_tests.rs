use super::*;

fn hash64(signed: bool, fold: bool, before: bool, cmp: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if signed {
            a.movsx(r8, byte_ptr(rdi + rcx + 3)).unwrap();
        } else {
            a.movzx(r8d, byte_ptr(rdi + rcx + 3)).unwrap();
        }
        if before {
            a.inc(rcx).unwrap();
        }
        if fold {
            if signed {
                a.or(r8, 0x1a).unwrap();
            } else {
                a.or(r8d, 0x1a).unwrap();
            }
        }
        a.xor(rax, r8).unwrap();
        a.imul_2(rax, rdx).unwrap();
        if !before {
            a.inc(rcx).unwrap();
        }
        a.cmp(rcx, r9).unwrap();
        if cmp {
            a.jne(top).unwrap();
        } else {
            a.jb(top).unwrap();
        }
    })
}

fn hash32() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movsx(edx, byte_ptr(rcx)).unwrap();
        a.or(edx, 0x20).unwrap();
        a.xor(edx, eax).unwrap();
        a.imul_3(eax, edx, -0x33569).unwrap();
        a.lea(rcx, qword_ptr(rcx + 2)).unwrap();
        a.sub(r10d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

fn table(low_first: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if low_first {
            a.movzx(r9d, al).unwrap();
        }
        a.movzx(edx, byte_ptr(rcx)).unwrap();
        if !low_first {
            a.lea(rcx, qword_ptr(rcx + 1)).unwrap();
            a.movzx(r9d, al).unwrap();
        }
        a.xor(r9, rdx).unwrap();
        a.shr(eax, 11).unwrap();
        a.xor(eax, dword_ptr(r8 + r9 * 4 + 3)).unwrap();
        if low_first {
            a.lea(rcx, qword_ptr(rcx + 1)).unwrap();
        }
        a.sub(r10, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn multiply_hash_supports_both_orders_and_exact_live_temporaries() {
    let mut data: [u8; 384] = core::array::from_fn(|i| (137 * i + 91) as u8);
    for variant in 0..16 {
        let ops = hash64(
            variant & 1 == 0,
            variant & 2 == 0,
            variant & 4 == 0,
            variant & 8 == 0,
        );
        for end in [0, 1, 19, 63, 255] {
            for factor in [0, 1, 0x8000_0000, u64::MAX, 0x100_0000_01b3] {
                let mut cpu = input();
                cpu.gpr[1] = 0;
                cpu.gpr[2] = factor;
                cpu.gpr[7] = data.as_ptr() as u64;
                cpu.gpr[9] = end;
                cpu.jx.lb_on = u8::from(factor & 1 != 0);
                for limit in [1, 4, 111] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
    let ops = hash32();
    for count in [0, 1, 53, 128, 1u64 << 32, u64::MAX] {
        let mut cpu = input();
        cpu.gpr[1] = data.as_ptr() as u64 + 1;
        cpu.gpr[10] = count;
        for limit in [1, 2, 32, 130] {
            compare(&ops, &cpu, limit, &mut data);
        }
    }
}

#[test]
fn table_hash_uses_guest_table_and_respects_alignment_and_aliasing() {
    for low_first in [false, true] {
        let ops = table(low_first);
        for skew in 0..8 {
            for count in [0, 1, 3, 37, 255, u64::MAX] {
                let mut data: [u8; 1392] = core::array::from_fn(|i| (139 * i + i / 13 + 5) as u8);
                let mut cpu = input();
                cpu.gpr[1] = data.as_ptr() as u64 + 1;
                cpu.gpr[8] = data.as_ptr() as u64 + 289 + skew;
                cpu.gpr[10] = count;
                for limit in [1, 3, 255] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

#[test]
fn hash_shapes_reject_writable_multipliers_and_hidden_dependencies() {
    for change in 0..11 {
        let mut bad = hash64(true, false, false, true);
        match change {
            0 => bad[0].base = 0, // load depends on evolving hash
            1 => bad[0].index = 8,
            2 => bad[1].r1 = 4,
            3 => bad[2].r1 = 8,
            4 => bad[2].r1 = 1,
            5 => bad[2].r1 = 0,
            6 => bad[4].r1 = 8,
            7 => bad[4].r1 = 0,
            8 => bad[4].r1 = 1,
            9 => bad[4].w = 16,
            _ => bad[5].x = 5,
        }
        assert!(Kernel::compile(&bad).is_none(), "change={change}");
    }
    for change in 0..10 {
        let mut bad = table(false);
        match change {
            0 => bad[0].base |= B_GS,
            1 => bad[0].base |= B_ADDR32,
            2 => bad[5].base = 1,
            3 => bad[5].base = 0,
            4 => bad[5].index = 3,
            5 => bad[4].w = 64,
            6 => bad[6].r0 = 9,
            7 => bad[4].imm = 32,
            8 => bad[3].r0 = 4,
            _ => bad[1].disp = -1,
        }
        assert!(Kernel::compile(&bad).is_none(), "change={change}");
    }
}

#[test]
fn low_word_termination_keeps_the_full_hash_cursor_and_original_cmp_direction() {
    for reverse in [false, true] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.movsx(r8, byte_ptr(rdi + rcx + 3)).unwrap();
            a.xor(rax, r8).unwrap();
            a.imul_2(rax, rdx).unwrap();
            a.inc(rcx).unwrap();
            if reverse {
                a.cmp(r9d, ecx)
            } else {
                a.cmp(ecx, r9d)
            }
            .unwrap();
            a.jne(top).unwrap();
        });
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Multiply(_))));
        let mut data: [u8; 128] = core::array::from_fn(|i| (7 * i + i / 11) as u8);
        let mut cpu = input();
        cpu.gpr[1] = 0x8765_4321_ffff_fff0;
        cpu.gpr[7] = (data.as_ptr() as u64).wrapping_sub(cpu.gpr[1]);
        cpu.gpr[9] = 0x1234_5678_0000_0005;
        for limit in [0, 1, 7, 15, 16, 17, 20, 21, 60] {
            assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(21));
        }
    }
}

fn lane_ops(n: usize, narrow: bool, moving_store: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let base = if moving_store { rdi + rdx } else { rdi + 0 };
        macro_rules! emit {
            ($regs:expr, $ptr:ident, $a:expr, $b:expr, $size:literal, $rotate:ident) => {{
                let regs = $regs;
                for i in 0..n {
                    let tmp = regs[i];
                    let off = i as i32 * $size;
                    a.mov(tmp, $ptr(rdx + off)).unwrap();
                    a.imul_2(tmp, $a).unwrap();
                    a.add(tmp, regs[i + 1]).unwrap();
                    a.$rotate(tmp, 13).unwrap();
                    a.imul_2(tmp, $b).unwrap();
                    a.mov($ptr(base + off), tmp).unwrap();
                }
                a.add(rdx, n as i32 * $size).unwrap();
                for i in (0..n).rev() {
                    a.mov(regs[i + 1], regs[i]).unwrap();
                }
            }};
        }
        if narrow {
            emit!([r8d, r10d, r11d, r9d, ecx], dword_ptr, r14d, r15d, 4, ror);
        } else {
            emit!([r8, r10, r11, r9, rcx], qword_ptr, r14, r15, 8, rol);
        }
        a.cmp(rdx, rax).unwrap();
        a.jbe(top).unwrap();
    })
}

#[test]
fn rotate_lanes_keep_register_permutations_and_aliased_writes_in_order() {
    for n in 1..=4 {
        for narrow in [false, true] {
            for moving_store in [false, true] {
                let ops = lane_ops(n, narrow, moving_store);
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Lanes(_))));
                for skew in 0..8 {
                    let mut data: [u8; 960] = core::array::from_fn(|i| (i * 97 + i / 31) as u8);
                    let base = data.as_mut_ptr() as u64 + skew;
                    let size = if narrow { 4 } else { 8 };
                    for displacement in [0, 1, size, 2 * size, 513] {
                        let mut cpu = input();
                        cpu.gpr[2] = base;
                        cpu.gpr[7] = if moving_store {
                            displacement
                        } else {
                            base + displacement
                        };
                        cpu.gpr[0] = base + size * n as u64 * 9;
                        cpu.gpr[14] = 0x8f34_abcd_70d3_af41;
                        cpu.gpr[15] = [0, 1, u64::MAX, 0x465a_78ef_d532_ab53][skew as usize % 4];
                        cpu.jx.lb_on = skew as u8 & 1;
                        for limit in [0, 1, 3, 9, 10, 23] {
                            assert_eq!(compare(&ops, &cpu, limit, &mut data), limit.min(10));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn rotate_lanes_require_proven_recurrences_and_invariant_factors() {
    let ops = lane_ops(4, false, false);
    for i in 0..12 {
        let mut bad = ops.clone();
        match i {
            0 => bad[2].r1 = bad[0].r0,
            1 => bad[25].r1 = bad[26].r1,
            2 => bad[3].imm = 0,
            3 => bad[11].disp += 1,
            4 => bad[5].base = 8,
            5 => bad[4].w = 32,
            6 => bad[25].r0 = 4,
            7 => bad[18].disp -= 1,
            8 => bad[29].r1 = 10,
            9 => bad[19].r1 = 2,
            10 => bad[3].x = 2,
            _ => {
                for lane in 0..4 {
                    bad[lane * 6 + 4].r1 = 8;
                }
            }
        }
        assert!(
            lanes::Lanes::compile(&bad[..30], bad[30].x).is_none(),
            "variant {i}"
        );
    }
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 0).unwrap();
    for (src, dst) in [(0, BASE), (BASE, 0), (BASE, u64::MAX - 3)] {
        let mut cpu = input();
        cpu.gpr[2] = src;
        cpu.gpr[7] = dst;
        let before = cpu.clone();
        assert_eq!(unsafe { plans.run(&mut cpu, id, 0, ops.len(), 777) }, 0);
        same(&before, &cpu);
    }
}
