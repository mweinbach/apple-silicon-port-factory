use super::*;
use crate::emu::avx512::{avx512_restore, avx512_snapshot};

#[test]
fn frame_setup_and_restore_keep_every_intermediate_register_and_stack_byte() {
    let ops = assemble(|a| {
        a.push(rsp).unwrap();
        a.push(rbp).unwrap();
        a.sub(rsp, 64).unwrap();
        a.lea(rbp, ptr(rsp + 48)).unwrap();
        a.vmovdqu(xmmword_ptr(rbp - 16), xmm15).unwrap();
        a.movups(xmmword_ptr(rbp - 32), xmm6).unwrap();
        a.mov(r8, qword_ptr(rbp - 13)).unwrap();
        a.movzx(eax, cl).unwrap();
        a.movd(xmm0, eax).unwrap();
        a.pshufd(xmm1, xmm0, 0x4e).unwrap();
        a.vmovq(xmm2, r8).unwrap();
        a.vpbroadcastd(ymm3, xmm2).unwrap();
        a.vpbroadcastd(xmm4, dword_ptr(rbp - 11)).unwrap();
        a.xor(eax, eax).unwrap();
        a.vpxor(xmm15, xmm6, xmm6).unwrap();
        a.vmovdqa(ymm6, ymm3).unwrap();
        a.mov(r9, r8).unwrap();
        a.mov(edx, 123).unwrap();
        a.movups(xmm6, xmmword_ptr(rbp - 32)).unwrap();
        a.vmovdqu(xmm15, xmmword_ptr(rbp - 16)).unwrap();
        a.add(rsp, 64).unwrap();
        a.pop(rbp).unwrap();
        a.pop(rsp).unwrap();
        a.vzeroupper().unwrap();
        a.nop().unwrap();
    });
    vector_tests::with_upper_state(|mut cpu| {
        let before = avx512_snapshot();
        let mut frame = [0x8bu8; 160];
        for skew in 0..16 {
            cpu.gpr[4] = frame.as_mut_ptr() as u64 + 128 + skew;
            cpu.jx.lb_on = (skew & 1) as u8;
            for end in 0..ops.len() {
                let mut want = cpu.clone();
                let mut got = cpu.clone();
                avx512_restore(before);
                frame.fill(0x8b);
                for op in &ops[..end] {
                    assert!(matches!(unsafe { exec(&mut want, op) }, Fx::Done));
                }
                let expected = frame;
                let upper = avx512_snapshot();
                avx512_restore(before);
                frame.fill(0x8b);
                let done = unsafe { frame::run(&mut got, &ops[..=end]) };
                assert_eq!(done, end, "last attempted position {end}");
                same(&want, &got);
                assert_eq!(upper, avx512_snapshot());
                assert_eq!(frame, expected);
            }
        }
    });
}

#[test]
fn frame_memory_guards_and_generic_boundaries_do_not_repeat_a_push() {
    let ops = assemble(|a| {
        a.push(rbx).unwrap();
        a.xor(r8d, r8d).unwrap();
        a.mov(r10, qword_ptr(rdi)).unwrap();
        a.movdqu(xmm7, xmmword_ptr(rsi)).unwrap();
        a.vpbroadcastd(ymm0, dword_ptr(rdx)).unwrap();
        a.movdqu(xmmword_ptr(r9), xmm4).unwrap();
        a.pop(rbx).unwrap();
        a.nop().unwrap();
    });
    let mut data = [0x61u8; 128];
    let base = data.as_mut_ptr() as u64;
    for (reg, end) in [(4, 0), (7, 2), (6, 3), (2, 4), (9, 5)] {
        let mut cpu = input();
        for r in [2, 6, 7, 9] {
            cpu.gpr[r] = base + 1;
        }
        cpu.gpr[4] = base + 99;
        cpu.gpr[reg] = 0;
        let mut want = cpu.clone();
        data.fill(0x61);
        for op in &ops[..end] {
            assert!(matches!(unsafe { exec(&mut want, op) }, Fx::Done));
        }
        let expected = data;
        data.fill(0x61);
        assert_eq!(unsafe { frame::run(&mut cpu, &ops) }, end);
        same(&cpu, &want);
        assert_eq!(data, expected);
    }
    let mut prior = ops;
    prior[1].kind = K_GENERIC;
    let mut cpu = input();
    cpu.gpr[4] = base + 99;
    assert_eq!(unsafe { frame::run(&mut cpu, &prior) }, 0);
    assert_eq!(cpu.gpr[4], base + 99);
}
