use super::*;
use crate::emu::avx512::{avx512_restore, avx512_snapshot};

fn with_upper_state(run: impl FnOnce(Cpu)) {
    let old = avx512_snapshot();
    let mut seeded = old;
    seeded.zmm_hi = core::array::from_fn(|i| [u128::MAX, 0xa55a ^ i as u128]);
    avx512_restore(seeded);
    let mut cpu = input();
    cpu.jx.zmm_hi_dirty = u16::MAX;
    run(cpu);
    avx512_restore(old);
}

fn moves(variant: u8) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        match variant {
            0 => {
                a.movdqu(xmm5, xmmword_ptr(rcx)).unwrap();
                a.movdqu(xmmword_ptr(rdx), xmm5).unwrap();
                a.vmovups(xmm9, xmmword_ptr(rcx + 16)).unwrap();
                a.vmovups(xmmword_ptr(rdx + 16), xmm9).unwrap();
            }
            1 => {
                a.vmovups(ymm5, ymmword_ptr(rcx)).unwrap();
                a.vmovups(ymmword_ptr(rdx), ymm5).unwrap();
            }
            2 => {
                a.vmovdqu(xmm2, xmmword_ptr(rcx)).unwrap();
                a.vmovdqu(xmm3, xmmword_ptr(rcx + 16)).unwrap();
                a.vmovdqu(xmmword_ptr(rdx), xmm2).unwrap();
                a.vmovdqu(xmmword_ptr(rdx + 16), xmm3).unwrap();
            }
            3 => {
                a.vmovdqu(ymmword_ptr(rdx), ymm15).unwrap();
            }
            4 => {
                a.movups(xmmword_ptr(rdx), xmm7).unwrap();
                a.movups(xmmword_ptr(rdx + 16), xmm7).unwrap();
            }
            _ => {
                a.vmovdqu(ymm4, ymmword_ptr(rcx)).unwrap();
                a.movups(xmm4, xmmword_ptr(rcx + 3)).unwrap();
                a.vmovdqu(ymmword_ptr(rdx), ymm4).unwrap();
            }
        }
        a.lea(rcx, ptr(rcx + 32)).unwrap();
        a.add(rdx, 32).unwrap();
        a.sub(r9d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn vector_copies_preserve_overlap_order_and_architectural_upper_lanes() {
    with_upper_state(|mut cpu| {
        for variant in 0..6 {
            let ops = moves(variant);
            assert!(matches!(
                Kernel::compile(&ops),
                Some(Kernel::VectorTransfer(_))
            ));
            for skew in 0..16 {
                for diff in [-31i64, -17, -1, 0, 1, 7, 16, 17, 32, 80, 484] {
                    let mut data: [u8; 1024] = core::array::from_fn(|i| (i * 71 + i / 5) as u8);
                    if skew == 4 {
                        data.fill(0);
                    }
                    cpu.gpr[1] = data.as_mut_ptr() as u64 + 33 + skew;
                    cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(diff);
                    cpu.gpr[9] = 13;
                    cpu.jx.lb_on = (skew & 1) as u8;
                    for limit in [0, 1, 2, 9, 17] {
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
        }
    });
}

#[test]
fn mixed_pointer_updates_and_nonconsecutive_vector_moves() {
    with_upper_state(|mut cpu| {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.lea(rcx, ptr(rcx + 48)).unwrap();
            a.vmovdqu(ymm7, ymmword_ptr(rcx - 48)).unwrap();
            a.add(rdx, 64).unwrap();
            a.vmovdqu(ymmword_ptr(rdx - 40), ymm7).unwrap();
            a.movdqu(xmm9, xmmword_ptr(rcx - 16)).unwrap();
            a.vmovdqu(xmmword_ptr(rdx - 16), xmm9).unwrap();
            a.cmp(rcx, r8).unwrap();
            a.jb(top).unwrap();
        });
        let mut data: [u8; 2048] = core::array::from_fn(|i| (i * 73 + i / 7) as u8);
        cpu.gpr[1] = data.as_mut_ptr() as u64 + 5;
        cpu.gpr[2] = cpu.gpr[1] + 11;
        cpu.gpr[8] = cpu.gpr[1] + 48 * 23 - 1;
        assert_eq!(compare(&ops, &cpu, 30, &mut data), 23);
    });
}

#[test]
fn vector_plan_rejects_partial_stores_and_declines_without_side_effects() {
    let mut ops = moves(1);
    let mut plans = Plans::default();
    let slot = plans.prepare(&ops, 99).unwrap();
    let mut data = [0x83; 512];
    let mut cpu = input();
    cpu.gpr[1] = data.as_mut_ptr() as u64;
    cpu.gpr[2] = data.as_mut_ptr() as u64 + 16;
    cpu.gpr[9] = 5;
    let mut got = cpu.clone();
    mem::TEST_TSO_VEC.with(|cell| {
        let prev = cell.replace(Some(false));
        let used = unsafe { plans.run(&mut got, slot, 99, ops.len(), 90) };
        cell.set(prev);
        assert_eq!(used, 0);
    });
    same(&got, &cpu);
    got.gpr[1] = u64::MAX - 12;
    let before = got.clone();
    assert_eq!(unsafe { plans.run(&mut got, slot, 99, ops.len(), 90) }, 0);
    same(&got, &before);
    assert_eq!(data, [0x83; 512]);
    ops[1].w = 6 << 4;
    assert!(Kernel::compile(&ops).is_none());
    ops[1].w = 3 << 4;
    assert!(Kernel::compile(&ops).is_none());
    let mut ops = moves(1);
    ops[0].base = 9;
    assert!(Kernel::compile(&ops).is_none());
}

fn alternating_lanes() -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.pmovzxbq(xmm5, word_ptr(rcx + rdx)).unwrap();
        a.paddq(xmm5, xmm7).unwrap();
        a.pmovzxbq(xmm1, word_ptr(rcx + rdx + 2)).unwrap();
        a.paddq(xmm1, xmm9).unwrap();
        a.pmovzxbq(xmm7, word_ptr(rcx + rdx + 4)).unwrap();
        a.pmovzxbq(xmm9, word_ptr(rcx + rdx + 6)).unwrap();
        a.paddq(xmm7, xmm5).unwrap();
        a.paddq(xmm9, xmm1).unwrap();
        a.add(rdx, 8).unwrap();
        a.cmp(rdx, 8 * 17).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn packed_reductions_match_full_and_extending_loads_with_interleaved_lanes() {
    with_upper_state(|mut cpu| {
        let mut cases = vec![alternating_lanes()];
        for variant in 0..9 {
            cases.push(assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                let len = match variant {
                    0 => {
                        a.movdqu(xmm6, xmmword_ptr(rcx + rdx)).unwrap();
                        a.paddd(xmm7, xmm6).unwrap();
                        16
                    }
                    1 => {
                        a.vpaddw(ymm4, ymm4, ymmword_ptr(rcx + rdx)).unwrap();
                        32
                    }
                    2 => {
                        a.vpxor(xmm3, xmm3, xmmword_ptr(rcx + rdx)).unwrap();
                        16
                    }
                    3 => {
                        a.pmaxud(xmm7, xmmword_ptr(rcx + rdx)).unwrap();
                        a.pmaxud(xmm3, xmmword_ptr(rcx + rdx + 16)).unwrap();
                        a.pmaxud(xmm4, xmmword_ptr(rcx + rdx + 32)).unwrap();
                        a.pmaxud(xmm9, xmmword_ptr(rcx + rdx + 48)).unwrap();
                        64
                    }
                    4 => {
                        a.vpmovsxbd(ymm11, qword_ptr(rcx + rdx)).unwrap();
                        a.vpminsd(ymm4, ymm11, ymm4).unwrap();
                        8
                    }
                    5 => {
                        a.vmovups(ymm8, ymmword_ptr(rcx + rdx)).unwrap();
                        a.vpor(ymm14, ymm14, ymm8).unwrap();
                        32
                    }
                    6 => {
                        a.pmovzxbd(xmm3, dword_ptr(rcx + rdx)).unwrap();
                        a.paddd(xmm1, xmm3).unwrap();
                        4
                    }
                    7 => {
                        a.vpmovzxwd(ymm5, xmmword_ptr(rcx + rdx)).unwrap();
                        a.vpaddd(ymm0, ymm0, ymm5).unwrap();
                        16
                    }
                    _ => {
                        a.paddb(xmm3, xmmword_ptr(rcx + rdx)).unwrap();
                        16
                    }
                };
                a.add(rdx, len).unwrap();
                a.sub(r9d, 1).unwrap();
                a.jne(top).unwrap();
            }));
        }
        for (i, ops) in cases.iter().enumerate() {
            assert!(
                matches!(Kernel::compile(ops), Some(Kernel::Packed(_))),
                "case {i}"
            );
            for skew in 0..16 {
                let mut data: [u8; 1300] = core::array::from_fn(|i| (i * 191 + i / 3) as u8);
                cpu.gpr[1] = data.as_mut_ptr() as u64 + skew;
                cpu.gpr[2] = 0;
                cpu.gpr[9] = 17;
                for limit in [0, 1, 2, 3, 4, 8, 16, 24] {
                    assert_eq!(compare(ops, &cpu, limit, &mut data), limit.min(17));
                }
            }
        }
    });
}

#[test]
fn packed_proof_rejects_duplicate_terms_cross_lane_dependencies_and_gaps() {
    let ops = alternating_lanes();
    let invalid = |i: usize, change: fn(&mut FastOp)| {
        let mut c = ops.clone();
        change(&mut c[i]);
        assert!(Kernel::compile(&c).is_none(), "op {i}");
    };
    invalid(0, |op| op.imm = 64);
    invalid(1, |op| op.r1 = 9);
    invalid(2, |op| op.disp = 4);
    invalid(3, |op| op.x = VI_PSUBQ);
    invalid(4, |op| op.w = 3 << 2);
    invalid(5, |op| op.base = 2);
    invalid(6, |op| op.r1 = 7);
    invalid(6, |op| op.r1 = 1);
    invalid(7, |op| op.r1 = 5);
    invalid(8, |op| op.imm = 7);
}

#[test]
fn wide_then_narrow_copies_keep_repeated_sources_live_and_preserve_high_lanes() {
    with_upper_state(|mut cpu| {
        let groups = (0..=4).flat_map(|w| (0..=2).map(move |t| (w, t)));
        for (wide, narrow) in groups
            .filter(|&(w, t)| w + t != 0)
            .chain([(0, 8), (3, 3), (5, 0)])
        {
            for delta in [0, 48, 128, 144] {
                let ops = assemble(|a| {
                    let mut top = a.create_label();
                    a.set_label(&mut top).unwrap();
                    a.lea(rdx, ptr(rdx + 128)).unwrap();
                    for i in 0..wide {
                        a.vmovdqu(ymm5, ymmword_ptr(rcx + i * 32)).unwrap();
                        a.vmovdqu(ymmword_ptr(rdx + (i * 32 - 128)), ymm5).unwrap();
                    }
                    for i in 0..narrow {
                        let offset = wide * 32 + i * 16;
                        if i % 2 == 0 {
                            // A legacy 128-bit write must preserve the high
                            // half of the previous 256-bit assignment.
                            a.movups(xmm5, xmmword_ptr(rcx + offset)).unwrap();
                            a.movups(xmmword_ptr(rdx + (offset - 128)), xmm5).unwrap();
                        } else {
                            a.vmovups(xmm1, xmmword_ptr(rcx + offset)).unwrap();
                            a.vmovups(xmmword_ptr(rdx + (offset - 128)), xmm1).unwrap();
                        }
                    }
                    if delta != 0 {
                        a.add(rcx, delta).unwrap();
                    }
                    a.sub(r9d, 1).unwrap();
                    a.jne(top).unwrap();
                });
                for skew in [0, 1, 7, 15] {
                    for diff in [-127i64, -17, -1, 0, 1, 11, 17, 31, 64, 127, 128, 477] {
                        let mut data: [u8; 4096] = core::array::from_fn(|i| (i * 77 + i / 5) as u8);
                        cpu.gpr[1] = data.as_mut_ptr() as u64 + 160 + skew;
                        cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(diff);
                        cpu.gpr[9] = 21;
                        for cut in [1, 2, 3, 25] {
                            compare(&ops, &cpu, cut, &mut data);
                        }
                    }
                }
            }
        }
    });
}
