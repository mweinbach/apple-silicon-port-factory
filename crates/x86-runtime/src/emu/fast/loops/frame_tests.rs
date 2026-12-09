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

#[test]
fn prepared_broadcast_retains_the_input_when_the_address_read_fails() {
    vector_tests::with_upper_state(|mut cpu| {
        let before = avx512_snapshot();
        for wide in [false, true] {
            for prologue in [false, true] {
                let mut ops = assemble(|a| {
                    if prologue {
                        a.push(rbp).unwrap();
                        a.mov(rbp, rsp).unwrap();
                    }
                    a.vmovd(xmm11, r10d).unwrap();
                    if wide {
                        a.vpbroadcastd(ymm11, xmm11).unwrap();
                    } else {
                        a.pshufd(xmm11, xmm11, 0).unwrap();
                    }
                    a.xor(r10d, r10d).unwrap();
                    a.mov(r9, qword_ptr(rsi + 1)).unwrap();
                    if wide {
                        a.vmovdqa(ymm13, ymm11).unwrap();
                        a.vmovdqa(ymm8, ymm11).unwrap();
                    } else {
                        a.movdqa(xmm13, xmm11).unwrap();
                        a.movdqa(xmm8, xmm11).unwrap();
                    }
                    a.nop().unwrap();
                    a.add(r8, rcx).unwrap(); // sentinel
                });
                let start = if prologue { 2 } else { 0 };
                let len = ops.len() - 1;
                let mut storage = [0u8; 48];
                let base = storage.as_mut_ptr() as u64;
                for different in [false, true] {
                    ops[start].r0 = if different { 5 } else { 11 };
                    ops[start + 1].r1 = ops[start].r0;
                    let plan = frame::prepare(&ops[..len]).unwrap();
                    assert_eq!(frame::length(plan), len);
                    for track in [0, 1] {
                        cpu.jx.lb_on = track;
                        // The unaligned read can observe the just-pushed
                        // frame pointer. Fail before the first or second access.
                        for (stack_top, src, end) in [
                            (base + 27, base + 18, len),
                            (base + 27, 2, start + 3),
                            (2, base, len),
                        ] {
                            if stack_top == 2 && !prologue {
                                continue;
                            }
                            let end = if stack_top == 2 { 0 } else { end };
                            cpu.gpr[4] = stack_top;
                            cpu.gpr[6] = src;
                            cpu.gpr[10] = 0xfabc_4189_0123_dead;
                            let mut want = cpu.clone();
                            let mut got = cpu.clone();
                            storage.fill(0xc7);
                            avx512_restore(before);
                            for op in &ops[..end] {
                                assert!(matches!(unsafe { exec(&mut want, op) }, Fx::Done));
                            }
                            let bytes = storage;
                            let upper = avx512_snapshot();
                            storage.fill(0xc7);
                            avx512_restore(before);
                            assert_eq!(unsafe { frame::enter(&mut got, &ops, plan) }, end);
                            same(&got, &want);
                            assert_eq!(upper, avx512_snapshot());
                            assert_eq!(storage, bytes);
                        }
                    }
                }
                for i in 0..7 {
                    let mut bad = ops[..len].to_vec();
                    match i {
                        0 => bad[start].imm = 64,
                        1 => bad[start + 1].r1 = 12,
                        2 => bad[start + 2].r1 = 0,
                        3 => bad[start + 3].kind = K_MOV_MR,
                        4 => bad[start + 4].r1 = 0,
                        5 => bad[start + 5].w = VM_V128,
                        _ => bad[start + 6].kind = K_GENERIC,
                    }
                    assert_eq!(frame::prepare(&bad), None, "change {i}");
                }
            }
        }
    });
}

#[test]
fn packed_halves_in_a_frame_match_every_cut_with_live_flags() {
    let mut ops = assemble(|a| {
        a.shl(rcx, 32).unwrap();
        a.or(rax, rcx).unwrap();
        a.mov(r8, qword_ptr(rdx)).unwrap();
        a.nop().unwrap();
    });
    for w in [32, 64] {
        ops[0].w = w;
        for sub in [S_SHL, S_SHR, S_SAR] {
            ops[0].x = sub;
            for shift in 1..w {
                ops[0].imm = u64::from(shift);
                let mut cpu = input();
                cpu.gpr[0] = 0x1234;
                cpu.gpr[1] = 0x4879_1336_809a_2b61;
                cpu.gpr[2] = 3;
                for n in 1..=3 {
                    let mut dst = cpu.clone();
                    let mut reference = cpu.clone();
                    for op in &ops[..n.min(2)] {
                        assert!(matches!(unsafe { exec(&mut reference, op) }, Fx::Done));
                    }
                    assert_eq!(unsafe { frame::run(&mut dst, &ops[..=n]) }, n.min(2));
                    same(&dst, &reference);
                }
            }
        }
    }
}
