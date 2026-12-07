use super::*;

fn indirect(variant: usize) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        match variant {
            0 => {
                a.mov(r10, qword_ptr(rcx + rax * 8)).unwrap();
                a.inc(rax).unwrap();
                a.mov(qword_ptr(r10), r11).unwrap();
                a.mov(qword_ptr(r10 + 8), r11).unwrap();
                a.cmp(rax, rdx).unwrap();
                a.jl(top).unwrap();
            }
            1 => {
                a.mov(r10, qword_ptr(rcx)).unwrap();
                a.mov(qword_ptr(r10 + 3), r11).unwrap();
                a.lea(rcx, ptr(rcx + 8)).unwrap();
                a.sub(edx, 1).unwrap();
                a.jne(top).unwrap();
            }
            2 => {
                a.mov(r10, qword_ptr(rcx)).unwrap();
                a.lea(rax, ptr(rax + 7)).unwrap();
                a.mov(dword_ptr(r10 + rax - 7), -17).unwrap();
                a.sub(edx, 1).unwrap();
                a.jne(top).unwrap();
            }
            _ => {
                a.mov(r10, qword_ptr(rcx + rax * 8)).unwrap();
                a.mov(word_ptr(r10 - 1), r11w).unwrap();
                a.inc(rax).unwrap();
                a.mov(byte_ptr(r10 + 2), 77).unwrap();
                a.mov(dword_ptr(r10 + 3), r11d).unwrap();
                a.mov(qword_ptr(r10 + 4), -1).unwrap();
                a.cmp(rax, rdx).unwrap();
                a.jb(top).unwrap();
            }
        }
    })
}

#[test]
fn every_field_width_pair_preserves_overlaps_and_last_pointer() {
    for first in [8, 16, 32, 64] {
        for second in [0, 8, 16, 32, 64] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                a.mov(r10, qword_ptr(rcx + rax * 8)).unwrap();
                a.inc(rax).unwrap();
                for (width, disp) in [(first, 0), (second, 1)] {
                    match width {
                        8 => a.mov(byte_ptr(r10 + disp), r11b),
                        16 => a.mov(word_ptr(r10 + disp), r11w),
                        32 => a.mov(dword_ptr(r10 + disp), r9d),
                        64 => a.mov(qword_ptr(r10 + disp), r9),
                        _ => continue,
                    }
                    .unwrap();
                }
                a.cmp(rax, rdx).unwrap();
                a.jb(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Indirect(_))));
            let mut data = [0u8; 512];
            let base = data.as_mut_ptr() as u64;
            let mut cpu = input();
            cpu.gpr[0] = 0;
            for skew in [0, 3] {
                let start = (base.wrapping_neg() & 7) as usize + skew;
                cpu.gpr[1] = base + start as u64;
                cpu.gpr[2] = 16;
                for i in 0..16 {
                    let slot = start + i * 8;
                    let destination = base + 160 + (i * 13 % 97) as u64;
                    data[slot..slot + 8].copy_from_slice(&destination.to_le_bytes());
                }
                assert_eq!(compare(&ops, &cpu, 20, &mut data), 16);
            }
        }
    }
}

#[test]
fn field_writes_follow_pointers_and_overlaps_in_original_order() {
    for variant in 0..4 {
        let ops = indirect(variant);
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Indirect(_))));
        for skew in 0..8 {
            let mut data = [0u8; 1024];
            let mut cpu = input();
            let base = data.as_mut_ptr() as u64;
            cpu.gpr[0] = 0;
            cpu.gpr[1] = base + skew as u64 + 8;
            cpu.gpr[2] = 24;
            for i in 0..24 {
                let slot = 8 + skew + i * 8;
                let address = base + 287 + (i % 11 * 23 + skew) as u64;
                data[slot..slot + 8].copy_from_slice(&address.to_le_bytes());
            }
            let original = data;
            for n in [0, 1, 2, 7, 18, 24, 33] {
                data = original;
                assert_eq!(compare(&ops, &cpu, n, &mut data), n.min(24));
            }
        }
    }
}

#[test]
fn table_entries_are_reread_after_earlier_stores_retarget_them() {
    for skew in 0..8 {
        let mut data = [0u8; 1024];
        let mut cpu = input();
        let slot = 8 + skew;
        let base = data.as_mut_ptr() as u64;
        cpu.gpr[1] = base + slot as u64;
        cpu.gpr[0] = 0;
        cpu.gpr[2] = 3;
        cpu.gpr[11] = base + 500;
        // The first row overwrites both following slots. The second
        // and third pointers must now both refer to the replacement row.
        let replacement = cpu.gpr[11].to_le_bytes();
        for i in 0..3 {
            let start = slot + i * 8;
            let p = if i == 0 { cpu.gpr[1] + 8 } else { base + 600 };
            data[start..start + 8].copy_from_slice(&p.to_le_bytes());
        }
        compare(&indirect(0), &cpu, 9, &mut data);
        assert_eq!(data[500..508], replacement);
        assert_eq!(data[600..616], [0; 16]);
    }
}

#[test]
fn indirect_store_proof_rejects_unstable_inputs_and_nonunit_pointer_scales() {
    let ops = indirect(0);
    for change in 0..10 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].base = 10,
            1 => bad[0].w = 32,
            2 => bad[0].r0 = 0,
            3 => bad[2].r1 = 0,
            4 => bad[2].r1 = 10,
            5 => bad[3].index = 10,
            6 => bad[3].base = 0,
            7 => bad[3].kind = K_INC_R,
            8 => bad[4].r1 = 10,
            _ => bad[4].r1 = 0,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}

#[test]
fn uniform_indirect_groups_retain_every_destination_and_overwrite_in_order() {
    for count in [3, 4] {
        for width in [32, 64] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                a.mov(r10, qword_ptr(rcx + rax * 8)).unwrap();
                a.add(rax, 1).unwrap();
                for i in 0..count {
                    let off = [-8, 3, -4, 3][i];
                    if width == 32 {
                        a.mov(dword_ptr(r10 + off), [r8d, r9d, r11d, r12d][i])
                            .unwrap();
                    } else {
                        a.mov(qword_ptr(r10 + off), [r8, r9, r11, r12][i]).unwrap();
                    }
                }
                a.cmp(rax, rdx).unwrap();
                a.jne(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Indirect(_))));
            for skew in 0..8 {
                let mut data = [0xa7u8; 512];
                let base = data.as_mut_ptr() as u64;
                let mut cpu = input();
                cpu.gpr[0] = 0;
                cpu.gpr[1] = base + skew as u64;
                cpu.gpr[2] = 17;
                for i in 0..17 {
                    let p = base + 212 + (i * 13 % 91) as u64;
                    data[skew + i * 8..skew + i * 8 + 8].copy_from_slice(&p.to_le_bytes());
                }
                for n in [1, 6, 21] {
                    assert_eq!(compare(&ops, &cpu, n, &mut data), n.min(17));
                }
            }
        }
    }
}
