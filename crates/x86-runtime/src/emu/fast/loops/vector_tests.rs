use super::*;
use crate::emu::avx512::{avx512_restore, avx512_snapshot};

pub(super) fn with_upper_state(run: impl FnOnce(Cpu)) {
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
fn copy_uses_recomputed_address_for_exit_and_preserves_each_overlapping_load() {
    with_upper_state(|mut cpu| {
        for kind in 0..4 {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                a.movups(xmm0, xmmword_ptr(r8 + r10)).unwrap();
                a.movups(xmmword_ptr(rcx + r10), xmm0).unwrap();
                a.movups(xmm0, xmmword_ptr(r8 + r10 + 16)).unwrap();
                a.movups(xmmword_ptr(rcx + r10 + 16), xmm0).unwrap();
                if kind == 0 {
                    a.lea(r11, ptr(rcx + r10)).unwrap();
                    a.add(r11, 32).unwrap();
                } else {
                    a.lea(r11, ptr(r9 + r10 * 2 - 17)).unwrap();
                }
                a.add(r10, 32).unwrap();
                match kind {
                    0 => {
                        a.cmp(r11, rdx).unwrap();
                        a.jb(top).unwrap();
                    }
                    1 => {
                        a.cmp(rdx, r11).unwrap();
                        a.jge(top).unwrap();
                    }
                    2 => {
                        a.cmp(r11d, edx).unwrap();
                        a.jne(top).unwrap();
                    }
                    _ => {
                        a.cmp(r11, rdx).unwrap();
                        a.jle(top).unwrap();
                    }
                }
            });
            assert!(matches!(
                Kernel::compile(&ops),
                Some(Kernel::VectorTransfer(_))
            ));
            for shift in [-19, -1, 0, 1, 16, 23, 439] {
                let mut data: [u8; 1024] = core::array::from_fn(|i| (i * 71 + i / 5) as u8);
                cpu.gpr[8] = data.as_mut_ptr() as u64 + 35;
                cpu.gpr[1] = cpu.gpr[8].wrapping_add_signed(shift);
                cpu.gpr[9] = if kind == 2 {
                    0xffff_ffc0
                } else {
                    u64::MAX - 230
                };
                cpu.gpr[10] = 5;
                cpu.gpr[11] = 0x7fff_ffff_ffff_ffed; // deliberately unrelated to the exit
                let (first, stride) = if kind == 0 {
                    (cpu.gpr[1] + 5 + 32, 32)
                } else {
                    (cpu.gpr[9].wrapping_sub(7), 64)
                };
                for distance in [-1, 0, 1, stride * 3 - 1, stride * 3, stride * 5 + 1] {
                    cpu.gpr[2] = first.wrapping_add_signed(distance);
                    for limit in [0, 1, 2, 4, 9] {
                        cpu.jx.lb_on = (limit & 1) as u8;
                        compare(&ops, &cpu, limit, &mut data);
                    }
                }
            }
        }
    });
}

#[test]
fn recomputed_exit_rejects_changed_address_inputs_and_overflow_before_memory() {
    let ops = assemble(|a| {
        a.movups(xmmword_ptr(rcx + r10), xmm7).unwrap();
        a.lea(r11, ptr(r9 + r10 + 32)).unwrap();
        a.add(r10, 32).unwrap();
        a.cmp(r11, rdx).unwrap();
        a.jb(BASE).unwrap();
    });
    for (i, bad) in [
        (0, FastOp { base: 11, ..ops[0] }),
        (1, FastOp { base: 11, ..ops[1] }),
        (1, FastOp { index: 9, ..ops[1] }),
        (1, FastOp { r0: 10, ..ops[1] }),
        (3, FastOp { r1: 10, ..ops[3] }),
    ] {
        let mut altered = ops.clone();
        altered[i] = bad;
        assert!(vector::VectorTransfer::compile(&altered[..4], 3).is_none());
    }
    let mut data = [0x35u8; 128];
    let mut cpu = input();
    cpu.gpr[1] = data.as_mut_ptr() as u64;
    cpu.gpr[9] = u64::MAX - 7;
    cpu.gpr[10] = 0;
    let mut got = cpu.clone();
    let kernel = Kernel::compile(&ops).unwrap();
    assert_eq!(unsafe { kernel.run(&mut got, 2) }, 0);
    same(&got, &cpu);
    assert_eq!(data, [0x35; 128]);

    // A scalar load must not change an input to the terminal LEA.
    let scalar = assemble(|a| {
        a.mov(r9, qword_ptr(r8 + r10)).unwrap();
        a.mov(qword_ptr(rcx + r10), r9).unwrap();
        a.lea(r11, ptr(r9 + r10 + 8)).unwrap();
        a.add(r10, 8).unwrap();
        a.cmp(r11, rdx).unwrap();
        a.jb(BASE).unwrap();
    });
    assert!(transfer::Transfer::compile(&scalar[..5], 3).is_none());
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

fn horizontal_ops(wide: bool, long: bool, serial: bool) -> Vec<FastOp> {
    assemble(|a| {
        if wide {
            if serial {
                a.vpaddd(ymm12, ymm9, ymm12).unwrap();
                a.vpaddd(ymm12, ymm2, ymm12).unwrap();
                a.vpaddd(ymm12, ymm15, ymm12).unwrap();
            } else {
                a.vpaddd(ymm12, ymm12, ymm9).unwrap();
                a.vpaddd(ymm9, ymm2, ymm15).unwrap();
                a.vpaddd(ymm12, ymm12, ymm9).unwrap();
            }
            a.vextracti128(xmm9, ymm12, 1).unwrap();
            a.vpaddd(xmm12, xmm12, xmm9).unwrap();
            a.vpshufd(xmm9, xmm12, 0xee).unwrap();
            a.vpaddd(xmm12, xmm9, xmm12).unwrap();
            if long {
                a.vpshufd(xmm0, xmm12, 0x55).unwrap();
                a.vpaddd(xmm12, xmm12, xmm0).unwrap();
            }
            a.vmovd(r10d, xmm12).unwrap();
        } else {
            a.paddd(xmm12, xmm9).unwrap();
            a.pshufd(xmm9, xmm12, 0xee).unwrap();
            a.paddd(xmm9, xmm12).unwrap();
            if long {
                a.pshufd(xmm6, xmm9, 0x55).unwrap();
                a.paddd(xmm6, xmm9).unwrap();
                a.movd(r10d, xmm6).unwrap();
            } else {
                a.movq(r10, xmm9).unwrap();
            }
        }
        a.nop().unwrap();
    })
}

#[test]
fn vector_horizontal_preserves_all_registers_on_trees_chains_and_renames() {
    with_upper_state(|mut cpu| {
        let before = avx512_snapshot();
        cpu.xmm = core::array::from_fn(|i| {
            0x789a_bcd0_4321_81ae_bfa0_cafe_1122_aabbu128.rotate_left(11 * i as u32)
        });
        cpu.ymm_hi = core::array::from_fn(|i| !cpu.xmm[15 - i]);
        let check = |ops: &[FastOp]| {
            let Some((tag, data)) = prefix::plan(ops) else {
                return false;
            };
            if tag == VECTOR_TAG {
                return false;
            }
            let n = prefix::count(tag, data);
            let mut expected = cpu.clone();
            let mut actual = cpu.clone();
            avx512_restore(before);
            for op in &ops[..n] {
                assert!(matches!(unsafe { exec(&mut expected, op) }, Fx::Done));
            }
            let state = avx512_snapshot();
            avx512_restore(before);
            assert_eq!(
                unsafe { prefix::execute(&mut actual, &ops[..n], tag, data) },
                n
            );
            same(&expected, &actual);
            assert_eq!(avx512_snapshot(), state);
            true
        };
        let mut twin = horizontal_ops(false, true, false);
        twin.pop();
        twin.extend(horizontal_ops(false, true, false));
        // The second tree consumes the first tree's outputs and clobbers
        // some of its temporaries. Execute both in guest order.
        for op in &mut twin[6..] {
            if op.kind == K_VINT_RR {
                op.x = VI_PMAXUD;
            }
        }
        let (tag, data) = prefix::plan(&twin).unwrap();
        assert_eq!(prefix::count(tag, data), 12);
        assert!(check(&twin));
        twin[7].imm ^= 1;
        assert!(!check(&twin));
        for (wide, serial) in [(false, false), (true, false), (true, true)] {
            for long in [false, true] {
                let mut ops = horizontal_ops(wide, long, serial);
                for kind in [
                    VI_PADDD, VI_PADDQ, VI_PMINUD, VI_PMAXUD, VI_PMINSD, VI_PMAXSD,
                ] {
                    for op in &mut ops {
                        if op.kind == K_VINT_RR {
                            op.x = kind;
                        }
                    }
                    assert!(check(&ops));
                    if wide && long {
                        // Reuse the extract register through both shuffles.
                        // All six integer operations must leave even the
                        // unobserved shuffle lanes and upper masks intact.
                        let mut pair = ops.clone();
                        pair[7].r0 = 9;
                        pair[8].r1 = 9;
                        assert!(check(&pair));
                        assert_ne!(
                            prefix::plan(&ops).unwrap().0,
                            prefix::plan(&pair).unwrap().0
                        );
                    }
                }
                // Mutate each operand independently. Either the proof fails
                // or the changed graph must still match the direct evaluator.
                for i in 0..ops.len() - 1 {
                    for reg in 0..16 {
                        let mut changed = ops.clone();
                        changed[i].r0 = reg;
                        check(&changed);
                        changed[i] = ops[i];
                        changed[i].r1 = reg;
                        check(&changed);
                        if ops[i].kind == K_VINT_RR {
                            changed[i] = ops[i];
                            changed[i].imm = u64::from(reg) << 8;
                            check(&changed);
                        }
                    }
                }
                if wide {
                    ops[3].imm = 0;
                    assert!(!check(&ops));
                    ops[3].imm = 1;
                    ops[1].r1 = ops[0].r1;
                    ops[1].imm = ops[0].imm;
                    assert!(!check(&ops));
                }
            }
        }
    });
}

#[cfg(target_vendor = "apple")]
#[test]
fn vector_loads_stop_exactly_at_a_guard_page_and_keep_halves_in_order() {
    let low = 0x1234_5678_9abc_def0_4321_fedc_ba09_8765u128;
    let high = !low;
    for wide in [false, true] {
        for skew in 0..32 {
            let result = before_guard_page(|end| unsafe {
                let p = end.sub((if wide { 32 } else { 16 }) + skew);
                core::ptr::write_unaligned(p.cast(), low);
                if wide {
                    core::ptr::write_unaligned(p.add(16).cast(), high);
                }
                crate::emu::verify::run_guarded(|| vector::load(p as usize, wide))
            });
            assert_eq!(result, Ok((low, if wide { high } else { 0 })));
        }
    }
}

#[test]
fn packed_reductions_match_full_and_extending_loads_with_interleaved_lanes() {
    with_upper_state(|mut cpu| {
        let mut cases = vec![alternating_lanes()];
        for variant in 0..12 {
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
                    8 => {
                        a.vpmovzxbq(ymm6, dword_ptr(rcx + rdx)).unwrap();
                        a.vpaddq(ymm0, ymm0, ymm6).unwrap();
                        4
                    }
                    9 => {
                        a.vpmovzxbd(ymm7, qword_ptr(rcx + rdx)).unwrap();
                        a.vpaddd(ymm2, ymm7, ymm2).unwrap();
                        8
                    }
                    10 => {
                        a.vpmaxud(ymm0, ymm0, ymmword_ptr(rcx + rdx)).unwrap();
                        a.vpmaxud(ymm2, ymm2, ymmword_ptr(rcx + rdx + 32)).unwrap();
                        64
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

fn mask_total(two: bool, reverse: bool, equal: bool, shift: u32, align: u32) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        for i in 0..if two { 2 } else { 1 } {
            let data = [xmm9, xmm6][i];
            let mask = [xmm8, xmm11][i];
            let bits = [xmm10, xmm12][i];
            let sum = [xmm5, xmm14][i];
            a.vpmovzxbd(data, dword_ptr(rcx + rdx + (i as i32) * 4))
                .unwrap();
            if equal {
                a.vpcmpeqd(mask, data, xmm4).unwrap();
            } else if reverse {
                a.vpcmpgtd(mask, xmm4, data).unwrap();
            } else {
                a.vpcmpgtd(mask, data, xmm4).unwrap();
            }
            a.vpsrld(bits, mask, shift).unwrap();
            a.vpalignr(xmm3, bits, if i == 0 { xmm2 } else { xmm10 }, align)
                .unwrap();
            a.vpxor(xmm3, xmm1, xmm3).unwrap();
            a.vpand(xmm3, mask, xmm3).unwrap();
            a.vpaddd(sum, sum, xmm3).unwrap();
        }
        a.add(rdx, if two { 8 } else { 4 }).unwrap();
        a.vmovdqa(xmm2, if two { xmm12 } else { xmm10 }).unwrap();
        a.cmp(rdx, r8).unwrap();
        a.jb(top).unwrap();
    })
}

#[test]
fn carried_masks_preserve_every_alignment_byte_and_lanes_with_distinct_thresholds() {
    with_upper_state(|mut cpu| {
        let mut data: [u8; 1024] = core::array::from_fn(|i| (i * 71 + i / 5) as u8);
        for variant in 0..8 {
            for offset in 0..16 {
                let ops = mask_total(
                    variant & 1 != 0,
                    variant & 2 != 0,
                    variant & 4 != 0,
                    if offset == 12 { 31 } else { offset * 2 + 1 },
                    offset,
                );
                assert!(
                    matches!(Kernel::compile(&ops), Some(Kernel::Masks(_))),
                    "variant {variant} offset {offset}"
                );
                cpu.gpr[1] = data.as_ptr() as u64 + u64::from(offset);
                cpu.gpr[2] = 0;
                cpu.gpr[8] = 251;
                cpu.xmm[4] = 0xffff_ffff_0000_0041_0000_00b2_0000_005d;
                cpu.xmm[1] = 0x1357_9bdf_0000_0001_ffff_ffff_0101_0101;
                cpu.xmm[2] = 0x9e37_79b9_7f4a_7c15_1234_5678_0fed_cba9;
                for limit in [0, 1, 2, 7, 53, 140] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    });
}

#[test]
fn carried_masks_reject_inconsistent_lane_chains_and_mutable_inputs() {
    let ops = mask_total(true, false, false, 31, 12);
    for i in 0..10 {
        let mut bad = ops.clone();
        match i {
            0 => bad[3].r1 = 8,
            1 => bad[7].disp += 1,
            2 => bad[8].r1 = 9,
            3 => bad[9].imm ^= 1,
            4 => bad[10].r1 = 2,
            5 => bad[10].imm ^= 1,
            6 => bad[11].imm = 5 << 8,
            7 => bad[13].r0 = 5,
            8 => bad[14].imm = 4,
            _ => bad[15].r1 = 10,
        }
        assert!(Kernel::compile(&bad).is_none(), "case {i}");
    }
}

fn scheduled_ops(w: i32, t: i32, pipeline: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let end = w * 32 + t * 16;
        if pipeline {
            let mut prev = xmm8;
            a.movups(prev, xmmword_ptr(rcx)).unwrap();
            for lane in 1..t {
                let next = if lane % 2 == 1 { xmm5 } else { xmm8 };
                a.vmovdqu(next, xmmword_ptr(rcx + lane * 16)).unwrap();
                a.movups(xmmword_ptr(rdx + lane * 16 - 16), prev).unwrap();
                prev = next;
            }
            a.movdqu(xmmword_ptr(rdx + end - 16), prev).unwrap();
        } else {
            for lane in 0..w + t {
                let offset = if lane < w {
                    lane * 32
                } else {
                    w * 32 + (lane - w) * 16
                };
                if lane < w {
                    a.vmovups(ymm0, ymmword_ptr(rcx + offset)).unwrap();
                } else {
                    a.movups(xmm0, xmmword_ptr(rcx + offset)).unwrap();
                }
                if lane == 0 {
                    a.vmovdqu(xmm13, xmmword_ptr(rcx + end)).unwrap();
                }
                if lane < w {
                    a.vmovups(ymmword_ptr(rdx + offset), ymm0).unwrap();
                } else {
                    a.movups(xmmword_ptr(rdx + offset), xmm0).unwrap();
                }
            }
            a.vmovdqu(xmmword_ptr(rdx + end), xmm13).unwrap();
        }
        a.add(rcx, 144).unwrap();
        a.lea(rdx, ptr(rdx + 152)).unwrap();
        a.sub(r9d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

#[test]
fn scheduled_vector_moves_keep_lookahead_and_tail_values_for_overlaps() {
    with_upper_state(|mut cpu| {
        let plans = (2..=10).map(|n| (0, n, true)).chain([
            (0, 3, false),
            (1, 0, false),
            (2, 2, false),
            (3, 1, false),
            (8, 1, false),
        ]);
        for (wide, narrow, pipeline) in plans {
            let ops = scheduled_ops(wide, narrow, pipeline);
            let Some(Kernel::VectorTransfer(plan)) = Kernel::compile(&ops) else {
                panic!()
            };
            assert!(plan.scheduled(), "w={wide} t={narrow} pipeline={pipeline}");
            for dist in [-149i64, -32, -1, 0, 1, 16, 17, 32, 48, 80, 112, 128, 254] {
                let mut data: [u8; 4096] = core::array::from_fn(|i| (i * 19 + i / 37) as u8);
                cpu.gpr[1] = data.as_mut_ptr() as u64 + 165;
                cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(dist);
                cpu.gpr[9] = 19;
                for limit in [0, 1, 2, 7, 23] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
        for mut ops in [scheduled_ops(0, 5, true), scheduled_ops(3, 1, false)] {
            let mut altered = ops.clone();
            altered[1].r0 = ops[0].r0;
            ops[1].disp += 1;
            for bad in [altered, ops] {
                let Some(Kernel::VectorTransfer(plan)) = Kernel::compile(&bad) else {
                    panic!()
                };
                assert!(!plan.scheduled());
            }
        }
    });
}

fn probe(wide: bool, mode: u8, zero: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if wide {
            a.add(r8d, 32).unwrap();
            a.add(edx, r8d).unwrap();
            a.and(edx, 511).unwrap();
            let mem = ymmword_ptr(rdx + rcx + 3);
            match mode {
                0 => a.vmovdqu(ymm7, mem),
                1 => a.vpcmpeqb(ymm7, ymm2, mem),
                _ => a.vpcmpgtb(ymm7, ymm2, mem),
            }
            .unwrap();
            a.vpmovmskb(r9d, ymm7).unwrap();
            a.test(r9d, r9d).unwrap();
        } else {
            a.add(r8, 16).unwrap();
            a.add(rdx, r8).unwrap();
            a.and(rdx, r11).unwrap();
            let mem = xmmword_ptr(rcx + rdx + 3);
            match mode {
                0 => a.vmovdqu(xmm7, mem),
                1 => a.vpcmpeqb(xmm7, xmm2, mem),
                _ => a.vpcmpgtb(xmm7, xmm2, mem),
            }
            .unwrap();
            a.vpmovmskb(r9d, xmm7).unwrap();
            a.test(r9, r9).unwrap();
        }
        if zero { a.je(top) } else { a.jne(top) }.unwrap();
    })
}

#[test]
fn masked_vector_search_preserves_first_match_lane_and_partial_budget() {
    with_upper_state(|mut cpu| {
        for wide in [true, false] {
            for mode in 0..3 {
                for zero in [true, false] {
                    let ops = probe(wide, mode, zero);
                    assert!(matches!(Kernel::compile(&ops), Some(Kernel::Probe(_))));
                    let width = if wide { 32 } else { 16 };
                    for stop in [1, 3, 6, 13] {
                        let hit = if mode == 1 { 0 } else { 0x80 };
                        let mut data = [if zero { 1 } else { hit }; 640];
                        let last = 3 + (width * stop * (stop + 1) / 2) % 512;
                        if zero {
                            data[last + width - 1] = hit;
                        } else {
                            data[last..last + width].fill(1);
                        }
                        cpu.gpr[1] = data.as_ptr() as u64;
                        cpu.gpr[2] = if wide { 0xffff_ffff_0000_0000 } else { 0 };
                        cpu.gpr[8] = cpu.gpr[2];
                        cpu.gpr[11] = 511;
                        cpu.xmm[2] = 0;
                        cpu.set_ymm_hi_only(2, 0);
                        for limit in [0, 1, 2, 4, 9, 31] {
                            assert_eq!(
                                compare(&ops, &cpu, limit, &mut data),
                                limit.min(stop as u32)
                            );
                        }
                        cpu.gpr[8] = u64::MAX - 67;
                        cpu.gpr[2] = 0x789a_1234_0000_00f1;
                        cpu.xmm[2] = 0x00ff_00ff_00ff_1234_8000_0000_0123_fedc;
                        cpu.set_ymm_hi_only(2, 0x80ff_00fd_a5ff_1234_8000_0000_0123_fedc);
                        compare(&ops, &cpu, 17, &mut data);
                    }
                }
            }
        }
    });
}

#[test]
fn probe_rejects_changing_masks_stale_vector_results_and_oversized_tables() {
    let ops = probe(false, 2, true);
    for variant in 0..6 {
        let mut bad = ops.clone();
        match variant {
            0 => bad[2].r1 = 9,
            1 => bad[3].imm = 7 << 8,
            2 => bad[3].base = 8,
            3 => bad[4].x = 1,
            4 => bad[4].r1 = 2,
            _ => bad[5].w = 16,
        }
        assert!(Kernel::compile(&bad).is_none(), "change {variant}");
    }
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 111).unwrap();
    let mut cpu = input();
    let data = [0u8; 256];
    cpu.gpr[1] = data.as_ptr() as u64;
    cpu.gpr[11] = u64::MAX;
    let mut actual = cpu.clone();
    assert_eq!(
        unsafe { plans.run(&mut actual, id, 111, ops.len(), 1024) },
        0
    );
    same(&cpu, &actual);
}

fn wide_masks(lanes: usize, shift: u32, align: u32, mask_first: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let masks = [ymm7, ymm8, ymm9, ymm10];
        let bits = [ymm11, ymm12, ymm13, ymm14];
        let sums = [ymm0, ymm3, ymm4, ymm5];
        for i in 0..lanes {
            a.vpmovzxbd(masks[i], qword_ptr(rcx + rax + i as i32 * 8))
                .unwrap();
            a.vpcmpgtd(masks[i], masks[i], ymm1).unwrap();
            a.vpsrld(bits[i], masks[i], shift).unwrap();
        }
        for i in 0..lanes {
            let prev = if i == 0 { ymm6 } else { bits[i - 1] };
            if i != 0 && mask_first {
                a.vperm2i128(ymm15, masks[i - 1], masks[i], 0x21).unwrap();
                a.vpsrld(ymm15, ymm15, shift).unwrap();
            } else {
                a.vperm2i128(ymm15, prev, bits[i], 0x21).unwrap();
            }
            a.vpalignr(ymm15, bits[i], ymm15, align).unwrap();
            a.vpxor(ymm15, ymm15, ymm2).unwrap();
            a.vpand(ymm15, masks[i], ymm15).unwrap();
            a.vpaddd(sums[i], ymm15, sums[i]).unwrap();
        }
        a.add(rax, 8 * lanes as i32).unwrap();
        a.vmovdqa(ymm6, bits[lanes - 1]).unwrap();
        a.cmp(rax, r8).unwrap();
        a.jb(top).unwrap();
    })
}

#[test]
fn wide_adjacent_masks_preserve_intermediate_halves_and_asymmetric_thresholds() {
    with_upper_state(|mut cpu| {
        let mut data: [u8; 1024] = core::array::from_fn(|i| (i * 71 + i / 3) as u8);
        for lanes in [1, 2, 4] {
            for offset in 0..16 {
                let ops = wide_masks(
                    lanes,
                    if offset == 12 { 31 } else { offset * 2 },
                    offset,
                    offset & 2 == 0,
                );
                assert!(
                    matches!(Kernel::compile(&ops), Some(Kernel::Masks(_))),
                    "lanes={lanes}, offset={offset}"
                );
                cpu.gpr[0] = 0;
                cpu.gpr[1] = data.as_ptr() as u64 + u64::from(offset);
                cpu.gpr[8] = 251;
                cpu.xmm[1] = 0xffff_ffff_0000_0041_0000_00b2_0000_005d;
                cpu.ymm_hi[1] = 0x0000_0020_0000_00bf_0000_0062_0000_0000;
                cpu.xmm[2] = 0x1357_9bdf_0000_0001_ffff_ffff_0101_0101;
                cpu.ymm_hi[2] = 0x0000_0001_0000_0000_f0f0_f0f0_1010_1010;
                cpu.ymm_hi[6] = 0x9e37_79b9_7f4a_7c15_1234_5678_0fed_cba9;
                for limit in [0, 1, 2, 7, 11, 53] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    });
}

#[test]
fn cross_lane_alignment_requires_register_sources_correct_selector_and_chained_carry() {
    let ops = wide_masks(4, 31, 12, true);
    assert_eq!(ops.len(), 39);
    for i in 0..7 {
        let mut bad = ops.clone();
        match i {
            0 => bad[12].imm ^= 1,
            1 => bad[12].w = 1,
            2 => bad[12].x = 3,
            3 => bad[12].r1 = 13,
            4 => bad[13].r1 = 6,
            5 => bad[17].imm = (7 << 8) | 0x22,
            _ => bad[18].imm ^= 1,
        }
        assert!(Kernel::compile(&bad).is_none(), "case {i}");
    }
}

#[test]
fn repeated_vector_stores_preserve_width_gaps_order_and_duplicate_destinations() {
    with_upper_state(|mut cpu| {
        for variant in 0..4 {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                match variant {
                    0 => {
                        for i in 0..8 {
                            a.movups(xmmword_ptr(rcx + 16 * i), xmm7).unwrap();
                        }
                        a.add(rcx, 128).unwrap();
                    }
                    1 => {
                        a.vmovdqu(ymmword_ptr(rcx), ymm10).unwrap();
                        a.lea(rcx, ptr(rcx + 64)).unwrap();
                        a.vmovdqu(ymmword_ptr(rcx - 32), ymm10).unwrap();
                    }
                    2 => {
                        a.movups(xmmword_ptr(rcx), xmm6).unwrap();
                        a.movups(xmmword_ptr(rcx + 16), xmm9).unwrap();
                        a.movups(xmmword_ptr(rcx + 32), xmm2).unwrap();
                        a.add(rcx, 48).unwrap();
                    }
                    _ => {
                        a.vmovdqu(ymmword_ptr(rcx + 19), ymm11).unwrap();
                        a.movups(xmmword_ptr(rcx + 7), xmm8).unwrap();
                        a.movups(xmmword_ptr(rcx + 7), xmm13).unwrap();
                        a.add(rcx, 29).unwrap();
                    }
                }
                a.sub(r11d, 1).unwrap();
                a.jne(top).unwrap();
            });
            for skew in 0..32 {
                let mut data: [u8; 2048] = core::array::from_fn(|i| (i * 19 + i / 3) as u8);
                cpu.gpr[1] = data.as_ptr() as u64 + skew;
                cpu.gpr[11] = 15;
                for limit in [0, 1, 2, 7, 19] {
                    compare(&ops, &cpu, limit, &mut data);
                }
            }
        }
    });
}

#[test]
fn last_vector_load_wins_when_the_same_temporary_feeds_multiple_adds() {
    with_upper_state(|mut cpu| {
        for extend in [false, true] {
            let bytes = if extend { 8 } else { 32 };
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                for i in 0..4 {
                    if extend {
                        a.vpmovzxbd(ymm3, qword_ptr(rcx + rdx + i * bytes)).unwrap();
                    } else {
                        a.vmovdqu(ymm3, ymmword_ptr(rcx + rdx + i * bytes)).unwrap();
                    }
                    a.vpaddd(ymm2, ymm3, ymm2).unwrap();
                }
                a.add(rdx, bytes * 4).unwrap();
                a.cmp(rdx, 1024).unwrap();
                a.jne(top).unwrap();
            });
            let kernel = Kernel::compile(&ops).unwrap();
            assert!(matches!(kernel, Kernel::Packed(_)));
            assert_eq!(kernel.heap_bytes(), 4);
            let mut data: [u8; 1032] = core::array::from_fn(|i| (i * 31 + (i >> 4)) as u8);
            cpu.gpr[1] = data.as_ptr() as u64 + 3;
            cpu.gpr[2] = 0;
            for limit in [0, 1, 2, 7, 8, 19, 33] {
                compare(&ops, &cpu, limit, &mut data);
            }
        }
    });
}

#[test]
fn independent_reductions_consume_each_shared_load_once_per_result() {
    with_upper_state(|mut cpu| {
        for flavor in 0..3 {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                for (r, d) in [(xmm4, 0), (xmm5, 16), (xmm6, 32), (xmm7, 48)] {
                    if flavor == 2 {
                        a.vmovdqu(r, xmmword_ptr(rcx + rdx + d)).unwrap();
                    } else {
                        a.movdqu(r, xmmword_ptr(rcx + rdx + d)).unwrap();
                    }
                }
                for (min, max, src) in [
                    (xmm1, xmm0, xmm4),
                    (xmm3, xmm2, xmm5),
                    (xmm1, xmm0, xmm6),
                    (xmm3, xmm2, xmm7),
                ] {
                    match flavor {
                        0 => {
                            a.pminud(min, src).unwrap();
                            a.pmaxud(max, src).unwrap();
                        }
                        1 => {
                            a.paddb(min, src).unwrap();
                            a.pxor(max, src).unwrap();
                        }
                        _ => {
                            a.vpmaxud(min, src, min).unwrap();
                            a.vpminud(max, max, src).unwrap();
                        }
                    }
                }
                a.add(rdx, 64).unwrap();
                a.cmp(rdx, 1024).unwrap();
                a.jne(top).unwrap();
            });
            assert!(matches!(Kernel::compile(&ops), Some(Kernel::Packed(_))));
            let mut bytes: [u8; 1088] = core::array::from_fn(|i| (i ^ (i >> 2) ^ (i * 99)) as u8);
            for skew in [0, 1, 2, 3, 9, 15] {
                cpu.gpr[1] = bytes.as_ptr() as u64 + skew;
                cpu.gpr[2] = 0;
                for limit in [0, 1, 2, 9, 15, 16, 19] {
                    compare(&ops, &cpu, limit, &mut bytes);
                }
            }
            if flavor == 0 {
                for change in 0..6 {
                    let mut bad = ops.clone();
                    match change {
                        0 => bad[4].r1 = 7,
                        1 => bad[5].r1 = 6,
                        2 => bad[6].x = VI_PSUBD,
                        3 => bad[7].x = VI_PMAXSW,
                        4 => {
                            bad.remove(10);
                            bad.remove(6);
                        }
                        _ => bad[11].imm = 1 << 8,
                    }
                    assert!(Kernel::compile(&bad).is_none(), "change {change}");
                }
            }
        }
    });
}

#[test]
fn vector_prefix_extracts_aliasing_lanes_and_stops_before_memory() {
    with_upper_state(|cpu| {
        let before = avx512_snapshot();
        for lane in [0, 1] {
            for store in [false, true] {
                let ops = assemble(|a| {
                    a.vinserti128(ymm1, ymm1, xmm2, lane).unwrap();
                    a.vinsertf128(ymm2, ymm1, xmm2, 1 - lane).unwrap();
                    a.vextracti128(xmm2, ymm2, lane).unwrap();
                    a.vextractf128(xmm8, ymm1, 1 - lane).unwrap();
                    a.vpaddd(xmm2, xmm8, xmm2).unwrap();
                    a.vzeroupper().unwrap();
                    if store {
                        a.vextracti128(xmmword_ptr(rdi), ymm8, lane)
                    } else {
                        a.vinserti128(ymm8, ymm2, xmmword_ptr(rdi), lane)
                    }
                    .unwrap();
                    a.nop().unwrap();
                });
                assert_eq!(prefix::prepare(&ops), Some(6));
                for end in 1..=6 {
                    let mut expected = cpu.clone();
                    let mut actual = cpu.clone();
                    avx512_restore(before);
                    for op in &ops[..end] {
                        assert!(matches!(unsafe { exec(&mut expected, op) }, Fx::Done));
                    }
                    let state = avx512_snapshot();
                    avx512_restore(before);
                    prefix::run(&mut actual, &ops[..end]);
                    same(&expected, &actual);
                    assert_eq!(avx512_snapshot(), state);
                }
            }
        }
    });
}

#[test]
fn vector_prefix_accepts_only_pure_register_operations_and_matches_both_halves() {
    with_upper_state(|cpu| {
        let mut all = Vec::new();
        for kind in [K_VINT_RR, K_VSHUF_RR] {
            for sub in 0..64 {
                for mode in [VM_LEG, VM_V128, VM_V256] {
                    let op = FastOp {
                        kind,
                        x: sub,
                        w: mode,
                        r0: 7,
                        r1: 5,
                        imm: 0x7ee,
                        ..Default::default()
                    };
                    if prefix::prepare(&[op; 4]) == Some(3) {
                        all.push(op);
                    }
                }
            }
        }
        assert!(all.len() >= 21 * 3);
        let mut before = avx512_snapshot();
        for chunk in all.chunks(8) {
            let mut scalar = cpu.clone();
            let mut packed = cpu.clone();
            for op in chunk {
                assert!(matches!(unsafe { exec(&mut scalar, op) }, Fx::Done));
            }
            let expected = avx512_snapshot();
            avx512_restore(before);
            prefix::run(&mut packed, chunk);
            same(&scalar, &packed);
            assert_eq!(avx512_snapshot(), expected);
            before = expected;
        }
        let mut ops = [all[0]; 7];
        assert_eq!(prefix::prepare(&ops[..3]), None);
        for kind in [K_VINT_RM, K_VSHUF_RM, K_VFP_RR, K_VST, K_CALL, K_MOV_RR] {
            ops[4].kind = kind;
            assert_eq!(prefix::prepare(&ops), Some(4));
        }
        ops[4].kind = K_GENERIC;
        assert_eq!(prefix::prepare(&ops), Some(3));
        ops[1].kind = K_MOVD_GX;
        ops[1].r0 = 4;
        ops[1].w = 64;
        assert_eq!(prefix::prepare(&ops), None);
    });
}

fn compare_memory_prefix(cpu: &Cpu, ops: &[FastOp], expected: usize) -> (u8, usize) {
    let (tag, data) = prefix::plan(ops).expect("recognized memory prefix");
    let len = prefix::count(tag, data);
    let before = avx512_snapshot();
    let mut want = cpu.clone();
    for op in &ops[..expected] {
        assert!(matches!(unsafe { exec(&mut want, op) }, Fx::Done));
    }
    let upper = avx512_snapshot();
    avx512_restore(before);
    let mut got = cpu.clone();
    assert_eq!(
        unsafe { prefix::execute(&mut got, &ops[..len], tag, data) },
        expected
    );
    same(&want, &got);
    assert_eq!(avx512_snapshot(), upper);
    avx512_restore(before);
    (tag, len)
}

#[test]
fn contiguous_vector_prefixes_allow_shared_seeds_and_incomplete_final_groups() {
    let data: [u8; 1024] = core::array::from_fn(|i| (i * 149 + i / 5) as u8);
    with_upper_state(|mut cpu| {
        cpu.ymm_hi = core::array::from_fn(|i| (i as u128 + 1) << 120);
        cpu.jx.ymm_dirty = u16::MAX;
        for lanes in [1usize, 2, 4] {
            for mode in 0..3 {
                let n = 4 * lanes + 1;
                let ops = assemble(|a| {
                    a.mov(r11, rcx).unwrap();
                    a.lea(r10, ptr(r11 + rdx * 2 + 17)).unwrap();
                    let xmm = [xmm3, xmm9, xmm2, xmm1];
                    let ymm = [ymm3, ymm9, ymm2, ymm1];
                    for i in 0..n {
                        let lane = i % lanes;
                        let seed = if i < lanes { lanes - 1 } else { lane };
                        let offset = i as i32 * if mode == 2 { 32 } else { 16 };
                        let p = r10 + rax * 4 + offset;
                        match mode {
                            0 => a.paddq(xmm[lane], xmmword_ptr(p)),
                            1 => a.vpxor(xmm[lane], xmm[seed], xmmword_ptr(p)),
                            _ => a.vpmaxud(ymm[lane], ymm[seed], ymmword_ptr(p)),
                        }
                        .unwrap();
                    }
                    a.nop().unwrap();
                });
                for skew in 0..32 {
                    cpu.gpr[0] = 3;
                    cpu.gpr[1] = data.as_ptr() as u64 + skew;
                    cpu.gpr[2] = 5;
                    assert_eq!(
                        compare_memory_prefix(&cpu, &ops, n + 2),
                        (prefix::LINEAR, n + 2)
                    );
                }
                let mut bad = ops.clone();
                bad[3].disp += 1;
                assert!(
                    prefix::plan(&bad).is_none(),
                    "noncontiguous addresses after setup"
                );
                if lanes > 1 {
                    bad = ops.clone();
                    bad[3].imm = u64::from(bad[2].r0) << 8;
                    assert!(
                        prefix::plan(&bad).is_none(),
                        "a dependent seed cannot be read early"
                    );
                }
                cpu.gpr[1] = 0;
                assert_eq!(compare_memory_prefix(&cpu, &ops, 2).1, n + 2);
            }
        }
    });
}

#[test]
fn mixed_vector_prefix_rebinds_after_a_gpr_write_and_stops_on_a_bad_address() {
    let ops = assemble(|a| {
        a.vpaddd(ymm0, ymm0, ymmword_ptr(rcx)).unwrap();
        a.vmovq(rcx, xmm5).unwrap();
        a.vpminud(xmm1, xmm1, xmmword_ptr(rcx + 7)).unwrap();
        a.vextracti128(xmm2, ymm0, 1).unwrap();
        a.vpxor(xmm1, xmm1, xmm2).unwrap();
        a.nop().unwrap();
    });
    let data: [u8; 256] = core::array::from_fn(|i| (i * 43 + i / 11) as u8);
    with_upper_state(|mut cpu| {
        cpu.gpr[1] = data.as_ptr() as u64 + 3;
        cpu.xmm[5] = (cpu.gpr[1] + 99) as u128;
        assert_eq!(compare_memory_prefix(&cpu, &ops, 5), (prefix::FIRST, 5));
        cpu.xmm[5] = 0;
        assert_eq!(compare_memory_prefix(&cpu, &ops, 2), (prefix::FIRST, 5));
        cpu.gpr[1] = u64::MAX - 12;
        assert_eq!(compare_memory_prefix(&cpu, &ops, 0), (prefix::FIRST, 5));
        let mut bad = ops;
        bad[2].kind = K_GENERIC;
        assert!(prefix::plan(&bad).is_none());
    });
}
