use super::*;

fn check(ops: &[FastOp], cpu: &Cpu, expected: usize, bytes: &mut [u64]) -> u8 {
    let mut tokens = Box::default();
    let (tag, mask) = scalar::prepare(ops, &mut tokens, 0, ops.len()).unwrap();
    let mut reference = cpu.clone();
    let saved = bytes.to_vec();
    for op in &ops[..expected] {
        assert!(matches!(unsafe { exec(&mut reference, op) }, Fx::Done));
    }
    let result = bytes.to_vec();
    bytes.copy_from_slice(&saved);
    let mut actual = cpu.clone();
    let done = unsafe { scalar::run(&mut actual, ops.as_ptr(), tokens.as_ptr(), tag, mask) };
    assert_eq!(done, expected);
    same(&actual, &reference);
    assert_eq!(bytes, result);
    (tokens[0] >> 8) as u8
}

#[test]
fn scalar_native_dispatch_covers_every_row_and_live_flag_producer() {
    let nop = FastOp {
        kind: K_NOP,
        ..Default::default()
    };
    let mut words = [0x82f0_1133_d131_8ebbu64; 5];
    let mut cpu = input();
    let mut visited = 0u64;
    for k in [
        K_NOP,
        K_ALU_RR,
        K_MOV_RR,
        K_NOT_R,
        K_NEG_R,
        K_ALU_RI,
        K_MOV_RI,
        K_SHIFT_RI,
        K_SHIFT_RCL,
        K_MOVZX_RR,
        K_MOVSX_RR,
        K_LEA,
        K_MOV_RM,
        K_MOVZX_RM,
        K_MOV_MR,
        K_ALU_RM,
    ] {
        for w in [8, 16, 32, 64] {
            for sub in [0, 1, 2, 3, 4, 8, 16] {
                for iter in 0..8 {
                    let scale = iter & 3;
                    let mut instr = FastOp {
                        kind: k,
                        w,
                        x: sub | (scale << 6),
                        r0: 3,
                        r1: 11,
                        base: 6,
                        index: if iter < 4 { 7 } else { RNONE },
                        disp: if iter < 4 { 16 - (1 << scale) } else { 16 },
                        imm: 0xcaf0_efae_2011_2233,
                        ..Default::default()
                    };
                    if k == K_SHIFT_RI {
                        instr.imm = if iter < 4 { 1 } else { u64::from(w - 1) };
                    }
                    let ops = [
                        instr,
                        nop,
                        nop,
                        nop,
                        FastOp {
                            kind: K_JCC,
                            ..Default::default()
                        },
                    ];
                    if scalar::prepare(&ops, &mut Box::default(), 0, ops.len()).is_none() {
                        continue;
                    }
                    cpu.gpr[1] = [0, 1, 31, 32, 63, 64, 127, 255][iter as usize];
                    cpu.gpr[3] = (0x8000_005a_1f31_7bf1u64).rotate_left(u32::from(iter) * 9);
                    cpu.gpr[6] = words.as_mut_ptr() as u64;
                    cpu.gpr[7] = 1;
                    cpu.gpr[11] = 0xd9e7_ff83_8321_a918;
                    cpu.jx.lb_on = iter & 1;
                    let row = check(&ops, &cpu, 4, &mut words);
                    visited |= 1 << row;
                }
            }
        }
    }
    assert_eq!(visited, u64::MAX);
}

#[test]
fn scalar_guard_restores_flags_and_only_completed_widths_before_fallback() {
    let mut words = [0xc169_ffa0_5a4d_eddau64; 2];
    let mut cpu = input();
    cpu.gpr[6] = words.as_mut_ptr() as u64;
    for kind in [K_MOV_RM, K_MOV_MR, K_ALU_RM] {
        for bad in [0, 0xffff, 0x7fff_ffff_fffc, u64::MAX, cpu.gpr[6] + 1] {
            for count in [0, 1, 31, 64] {
                let mut ops = assemble(|a| {
                    a.add(eax, ebx).unwrap();
                    a.mov(qword_ptr(rsi), rax).unwrap();
                    a.sar(ebx, cl).unwrap();
                    a.mov(r10, qword_ptr(rdi)).unwrap();
                    a.add(r9d, 1).unwrap();
                    a.cmp(r9d, edx).unwrap();
                });
                ops[3].kind = kind;
                ops[3].r1 = 2;
                ops[3].x = A_XOR;
                cpu.gpr[7] = bad;
                cpu.gpr[1] = count;
                check(&ops, &cpu, 3, &mut words);
            }
        }
    }
}

#[test]
fn scalar_keeps_carry_consumers_generic_steps_and_special_addresses_out() {
    let mut ops = assemble(|a| {
        a.mov(eax, ecx).unwrap();
        a.add(ebx, edi).unwrap();
        a.shr(eax, cl).unwrap();
        a.mov(r10, qword_ptr(rdi)).unwrap();
        a.adc(r9d, 1).unwrap();
        a.cmp(r9d, edx).unwrap();
    });
    let classify = |ops: &[FastOp]| {
        scalar::prepare(ops, &mut Box::default(), 0, ops.len()).map(|(tag, _)| scalar::count(tag))
    };
    assert_eq!(classify(&ops), Some(4));
    for change in 0..10 {
        let mut reject = ops.clone();
        match change {
            0 => reject[3].base |= B_ADDR32,
            1 => reject[3].base |= B_GS,
            2 => reject[3].base = RNONE,
            3 => reject[2].w = 64,
            4 => reject[3].r0 = 4,
            5 => reject[1].x = A_SBB,
            6 => reject[2].kind = K_GENERIC,
            7 => reject[2].x = 7,
            8 => reject[3].index = 17,
            _ => reject[4].kind = K_GENERIC,
        }
        assert_eq!(classify(&reject), None);
    }
    ops[4].x = A_SBB;
    let mut words = [1u64];
    let mut cpu = input();
    cpu.gpr[7] = words.as_mut_ptr() as u64;
    check(&ops, &cpu, 4, &mut words);
}
