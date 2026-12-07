use super::*;

fn coupled(stages: i32, register: bool, rename: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let mut b = (rax, eax);
        for i in 0..stages {
            let input = if b.0 == rax { (r10, r10d) } else { (rax, eax) };
            a.movzx(input.1, byte_ptr(rcx + rdx + i)).unwrap();
            a.add(input.1, r9d).unwrap();
            if register && i % 2 == 0 {
                a.mov(r9, input.0).unwrap();
                a.imul_2(r9, r8).unwrap();
            } else {
                a.imul_3(r9, input.0, -0x7123_4567).unwrap();
            }
            a.shr(r9, 39 - i).unwrap();
            a.mov(r11d, r9d).unwrap();
            a.shl(r11d, 8 + i).unwrap();
            a.sub(r9d, r11d).unwrap();
            a.add(r9d, input.1).unwrap();
            a.add(b.1, r9d).unwrap();
            if register && i % 2 == 0 {
                a.mov(input.0, b.0).unwrap();
                a.imul_2(input.0, r12).unwrap();
            } else {
                a.imul_3(input.0, b.0, 0x101_0102).unwrap();
            }
            a.shr(input.0, 32 + i).unwrap();
            a.mov(r11d, input.1).unwrap();
            a.shl(r11d, 8).unwrap();
            a.sub(input.1, r11d).unwrap();
            if rename {
                a.add(input.1, b.1).unwrap();
                b = input;
            } else {
                a.add(b.1, input.1).unwrap();
            }
        }
        a.add(rdx, stages).unwrap();
        a.cmp(rdx, 256).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn coupled_sums_prove_both_chains_and_preserve_nonstandard_factors() {
    let mut bytes: [u8; 256] = core::array::from_fn(|i| (i * 151 + i / 5) as u8);
    let mut cpu = input();
    cpu.gpr[1] = bytes.as_ptr() as u64;
    cpu.gpr[2] = 0;
    for (stages, reg) in [(1, false), (1, true), (2, false), (2, true), (4, false)] {
        for rename in [false, true] {
            if stages == 1 && rename {
                continue;
            }
            let ops = coupled(stages, reg, rename);
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Coupled(_))));
            for k in [
                0,
                1,
                0x8080_8081,
                0x1_0000_0001,
                0x4321_0123_2345_8765,
                u64::MAX,
            ] {
                cpu.gpr[8] = k;
                cpu.gpr[12] = !k;
                cpu.gpr[0] = k.rotate_left(13);
                for n in [0, 1, 2, 3, 7, 31, 127, 300] {
                    compare(&ops, &cpu, n, &mut bytes);
                }
            }
        }
    }
}

#[test]
fn coupled_sums_refuse_stale_values_hidden_aliases_and_incorrect_widths() {
    let ops = coupled(2, true, true);
    for change in 0..14 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].base = 11,
            1 => bad[1].w = 64,
            2 => bad[2].r1 = 9,
            3 => bad[3].r1 = 9,
            4 => bad[4].x = S_SAR,
            5 => bad[5].r0 = 0,
            6 => bad[7].r1 = 0,
            7 => bad[9].r0 = 11,
            8 => bad[10].r0 = 9,
            9 => bad[11].r1 = 2,
            10 => bad[17].disp = 0,
            11 => bad[18].r1 = 8,
            12 => bad[19].r1 = 2,
            _ => bad[32].imm = 3,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {change}");
    }
}
