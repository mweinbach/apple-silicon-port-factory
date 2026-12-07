use super::*;

fn predicate_body(reverse: bool, early: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movzx(r12d, byte_ptr(rcx + rdx + 5)).unwrap();
        a.xor(r11d, -33).unwrap();
        a.xor(esi, esi).unwrap();
        if reverse {
            a.cmp(eax, r12d)
        } else {
            a.cmp(r12d, eax)
        }
        .unwrap();
        a.setb(sil).unwrap();
        a.cmovae(r11d, edi).unwrap();
        a.add(r8d, r11d).unwrap();
        if early {
            a.inc(rdx).unwrap();
        }
        a.mov(r11d, esi).unwrap();
        if !early {
            a.add(rdx, 1).unwrap();
        }
        a.cmp(rdx, r9).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn predicates_keep_incoming_non_boolean_state_and_arbitrary_alternative() {
    let mut data: [u8; 288] = core::array::from_fn(|i| (193 * i + 177) as u8);
    for reverse in [false, true] {
        for early in [false, true] {
            let mut ops = predicate_body(reverse, early);
            for cc in [3, 4, 5, 6, 7, 8, 13, 14, 15, 16] {
                for same_condition in [false, true] {
                    ops[4].x = cc;
                    ops[5].x = if same_condition {
                        cc
                    } else {
                        ((cc - 1) ^ 1) + 1
                    };
                    for (k, threshold) in [
                        0,
                        1,
                        72,
                        127,
                        255,
                        256,
                        0x7fff_ffff,
                        0x8000_0000,
                        0xffff_ffff,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        ops[1].x = [A_XOR, A_SUB, A_ADD, A_AND, A_OR][k % 5];
                        let mut cpu = input();
                        cpu.gpr[0] = threshold;
                        cpu.gpr[1] = data.as_ptr() as u64;
                        cpu.gpr[2] = 0;
                        cpu.gpr[9] = 256;
                        cpu.gpr[11] = 0xdead_beef_2345_6789;
                        cpu.gpr[7] = 19327;
                        cpu.jx.lb_on = k as u8 & 1;
                        for limit in [1, 2, 13, 261] {
                            compare(&ops, &cpu, limit, &mut data);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn predicates_reject_hidden_dependencies_and_mismatched_condition_codes() {
    let ops = predicate_body(true, true);
    for (i, field) in [
        (0, 0),
        (1, 0),
        (2, 0),
        (3, 0),
        (4, 0),
        (5, 0),
        (5, 1),
        (6, 0),
        (7, 0),
        (8, 0),
        (9, 0),
    ] {
        let mut bad = ops.clone();
        match i {
            0 => bad[i].base = 6,
            1 => bad[i].x = A_ADC,
            2 => bad[i].r1 = 8,
            3 => bad[i].r0 = 11,
            4 => bad[i].r0 = 11,
            5 if field == 1 => bad[i].r1 = 12,
            5 => bad[i].x = 7,
            6 => bad[i].r1 = 6,
            7 => bad[i].r0 = 9,
            8 => bad[i].w = 8,
            _ => bad[i].r1 = 8,
        }
        assert!(Kernel::compile(&bad).is_none(), "case {i}.{field}");
    }
}
