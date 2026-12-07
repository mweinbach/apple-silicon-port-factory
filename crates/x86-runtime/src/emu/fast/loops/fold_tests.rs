use super::*;

fn alternating() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for (to, from, offset) in [(r11, r9, 0), (r9, r11, 1), (r12, r9, 2), (r9, r12, 3)] {
            a.movzx(to, byte_ptr(rcx + rdx + offset)).unwrap();
            a.xor(to, from).unwrap();
            a.imul_2(to, r10).unwrap();
        }
        a.add(rdx, 4).unwrap();
        a.cmp(rdx, 92).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn recover_alternating_accumulators_across_unrolled_lanes() {
    let reverse = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for off in 0..3 {
            a.mov(r11d, eax).unwrap();
            a.shl(r11d, 11).unwrap();
            a.sub(r11d, eax).unwrap();
            a.movzx(eax, word_ptr(rcx + rdx * 2 + off * 2)).unwrap();
            a.add(eax, r11d).unwrap();
        }
        a.add(rdx, 3).unwrap();
        a.sub(r8d, 3).unwrap();
        a.jne(top).unwrap();
    });
    let scheduled = assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.imul_3(r9, rax, -0x7fed).unwrap();
        a.mov(eax, dword_ptr(rcx + rdx * 4)).unwrap();
        a.mov(r11d, dword_ptr(rcx + rdx * 4 + 4)).unwrap();
        a.add(rax, r9).unwrap();
        a.imul_3(rax, rax, -0x7fed).unwrap();
        a.add(rax, r11).unwrap();
        a.add(rdx, 2).unwrap();
        a.cmp(rdx, r8).unwrap();
        a.jb(top).unwrap();
    });
    for ops in [alternating(), reverse, scheduled] {
        assert!(matches!(Kernel::compile(&ops), Some(Kernel::Fold(_))));
        for skew in 0..8 {
            let mut data: [u8; 512] = core::array::from_fn(|i| (i * 103 + i / 7) as u8);
            let mut cpu = input();
            cpu.jx.lb_on = skew & 1;
            cpu.gpr[1] = data.as_ptr() as u64 + u64::from(skew);
            cpu.gpr[2] = 0;
            cpu.gpr[8] = 51;
            for factor in [0, 1, 3, 0x8765_4321_1234_5678, u64::MAX] {
                cpu.gpr[10] = factor;
                for limit in [0, 1, 2, 7, 14, 26, 31] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    }
}

#[test]
fn reject_data_dependency_changes_and_out_of_order_reads() {
    let ops = alternating();
    let invalid = |i: usize, change: fn(&mut FastOp)| {
        let mut candidate = ops.clone();
        change(&mut candidate[i]);
        assert!(Kernel::compile(&candidate).is_none(), "operation {i}");
    };
    invalid(3, |op| op.disp = 2);
    invalid(6, |op| op.base = 11);
    invalid(0, |op| op.base = 9);
    invalid(2, |op| op.r1 = 2);
    invalid(2, |op| op.r1 = 11);
    invalid(5, |op| op.r1 = 6);
    invalid(8, |op| op.w = 32);
    invalid(9, |op| op.r0 = 4);
    invalid(10, |op| op.r1 = 10);
    invalid(12, |op| op.imm = 2);
    let mut candidate = ops.clone();
    for i in [0, 3, 6, 9] {
        candidate[i].base = 9;
    }
    assert!(Kernel::compile(&candidate).is_none());
    let mut reordered = ops.clone();
    reordered[0].disp = 1;
    reordered[3].disp = 0;
    assert!(Kernel::compile(&reordered).is_none());
}
