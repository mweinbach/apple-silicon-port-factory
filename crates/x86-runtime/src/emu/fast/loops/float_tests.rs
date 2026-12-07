use super::*;
use crate::emu::cpu::GuestFpcrGuard;

const SPECIAL32: [u32; 16] = [
    0x3f80_0000,
    0x3380_0000,
    0,
    0x8000_0000,
    1,
    0x8000_0001,
    0x0080_0000,
    0x7f7f_ffff,
    0x7f80_0000,
    0xff80_0000,
    0xffc0_00a5,
    0x7f80_0123,
    0x7fc0_00e1,
    0xbf80_0001,
    0x3e99_999a,
    0x402d_f854,
];
const SPECIAL64: [u64; 16] = [
    0x3ff0_0000_0000_0000,
    0x3ca0_0000_0000_0000,
    0,
    1 << 63,
    1,
    (1 << 63) | 1,
    0x0010_0000_0000_0000,
    0x7fef_ffff_ffff_ffff,
    0x7ff0_0000_0000_0000,
    0xfff0_0000_0000_0000,
    0xfff8_0000_0000_00a5,
    0x7ff0_0000_0000_0123,
    0x7ff8_0000_0000_00e1,
    0xbff0_0000_0000_0001,
    0x3fd3_3333_3333_3333,
    0x4005_bf0a_8b14_5769,
];

fn samples(double: bool, offset: usize) -> Vec<u8> {
    let mut bytes = vec![0; offset];
    for _ in 0..16 {
        if double {
            bytes.extend(SPECIAL64.iter().flat_map(|v| v.to_le_bytes()));
        } else {
            bytes.extend(SPECIAL32.iter().flat_map(|v| v.to_le_bytes()));
        }
    }
    bytes
}

fn modes(mut f: impl FnMut(&mut Cpu)) {
    vector_tests::with_upper_state(|mut cpu| {
        for rc in 0..4 {
            for flush in [0, 1 << 6, 1 << 15, (1 << 6) | (1 << 15)] {
                cpu.jx.mxcsr = 0x1f80 | (rc << 13) | flush;
                if crate::emu::denorm::software_mode(cpu.jx.mxcsr) {
                    continue;
                }
                let _fpcr = unsafe { GuestFpcrGuard::enter(&raw const cpu.jx.mxcsr) };
                f(&mut cpu);
            }
        }
    });
}

fn simple(lanes: u8, vex: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        match (lanes, vex) {
            (0, false) => a.addss(xmm4, dword_ptr(rcx)).unwrap(),
            (0, true) => a.vaddss(xmm4, xmm4, dword_ptr(rcx)).unwrap(),
            (1, false) => a.addsd(xmm4, qword_ptr(rcx)).unwrap(),
            (1, true) => a.vaddsd(xmm4, xmm4, qword_ptr(rcx)).unwrap(),
            (2, false) => a.addps(xmm4, xmmword_ptr(rcx)).unwrap(),
            (2, true) => a.vaddps(xmm4, xmm4, xmmword_ptr(rcx)).unwrap(),
            (3, false) => a.addpd(xmm4, xmmword_ptr(rcx)).unwrap(),
            (3, true) => a.vaddpd(xmm4, xmm4, xmmword_ptr(rcx)).unwrap(),
            _ => unreachable!(),
        }
        a.add(rcx, [4, 8, 16, 16][lanes as usize]).unwrap();
        a.sub(rdx, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn ordered_scalar_and_packed_reductions_match_rounding_denormals_nans_and_upper_lanes() {
    for lanes in 0..4 {
        for vex in [false, true] {
            let mut ops = simple(lanes, vex);
            let offset = usize::from(vex) * 3;
            let mut data = samples(lanes & 1 != 0, offset);
            for op in 0..6 {
                ops[0].x = lanes * 6 + op;
                assert!(matches!(Kernel::compile(&ops), Some(Kernel::Float(_))));
                modes(|cpu| {
                    cpu.gpr[1] = data.as_ptr() as u64 + offset as u64;
                    cpu.gpr[2] = 19;
                    cpu.xmm[4] = 0x7f81_001a_7fc0_0233_fff8_0000_3f80_0000;
                    for limit in [0, 1, 2, 3, 5, 10, 13, 18, 19, 30] {
                        compare(&ops, cpu, limit, &mut data);
                    }
                });
            }
        }
    }
}

#[test]
fn ordered_reductions_prove_all_inputs_even_when_compiler_renames_temporaries() {
    for variant in 0..4 {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            match variant {
                0 | 1 => {
                    a.vmovss(xmm1, dword_ptr(rcx + rax * 4)).unwrap();
                    a.movss(xmm2, dword_ptr(rcx + rax * 4 + 4)).unwrap();
                    if variant == 0 {
                        a.mulss(xmm1, dword_ptr(rcx + rax * 4 + 160)).unwrap();
                        a.mulss(xmm2, dword_ptr(rcx + rax * 4 + 164)).unwrap();
                    } else {
                        a.mulss(xmm1, xmm1).unwrap();
                        a.mulss(xmm2, xmm2).unwrap();
                    }
                    a.addss(xmm1, xmm0).unwrap();
                    a.vmovaps(xmm0, xmm2).unwrap();
                    a.addss(xmm0, xmm1).unwrap();
                }
                2 => {
                    a.mulss(xmm0, xmm4).unwrap();
                    a.addss(xmm0, dword_ptr(rcx + rax * 4)).unwrap();
                    a.mulss(xmm0, xmm4).unwrap();
                    a.addss(xmm0, dword_ptr(rcx + rax * 4 + 4)).unwrap();
                }
                _ => {
                    a.movss(xmm2, dword_ptr(rcx + rax * 4)).unwrap();
                    a.movaps(xmm3, xmm2).unwrap();
                    a.minss(xmm3, xmm0).unwrap();
                    a.movss(xmm0, dword_ptr(rcx + rax * 4 + 4)).unwrap();
                    a.maxss(xmm2, xmm1).unwrap();
                    a.movaps(xmm1, xmm0).unwrap();
                    a.minss(xmm0, xmm3).unwrap();
                    a.maxss(xmm1, xmm2).unwrap();
                }
            }
            a.add(rax, 2).unwrap();
            a.jne(top).unwrap();
        });
        let mut data = samples(false, 3);
        assert!(
            matches!(Kernel::compile(&ops), Some(Kernel::Float(_))),
            "variant {variant}"
        );
        modes(|cpu| {
            cpu.gpr[0] = (-32i64) as u64;
            cpu.gpr[1] = data.as_ptr() as u64 + 131;
            cpu.xmm[0] = 0xa0a0_0000_9999_8888_3e00_0000;
            cpu.xmm[1] = 0x7f80_0567;
            cpu.xmm[4] = 0x3f7f_fffd;
            for limit in 0..=18 {
                compare(&ops, cpu, limit, &mut data);
            }
        });
    }
}

#[test]
fn unmatched_expression_mixed_precision_and_bad_numeric_spans_fall_back() {
    let mut ops = simple(0, false);
    let extra = ops[0];
    ops.insert(1, extra);
    assert!(
        Kernel::compile(&ops).is_none(),
        "duplicate input is a separate read"
    );
    ops[1].x = 6;
    ops[1].w = 3 << 4;
    assert!(Kernel::compile(&ops).is_none());
    ops[1] = simple(0, true)[0];
    ops[1].disp = 4;
    ops[1].r0 = 9;
    assert!(Kernel::compile(&ops).is_none(), "dead extra computation");
    let ops = simple(0, false);
    let kernel = Kernel::compile(&ops).unwrap();
    let mut cpu = input();
    cpu.gpr[1] = u64::MAX - 2;
    cpu.gpr[2] = 4;
    let before = cpu.clone();
    assert_eq!(unsafe { kernel.run(&mut cpu, 40) }, 0);
    same(&cpu, &before);
}
