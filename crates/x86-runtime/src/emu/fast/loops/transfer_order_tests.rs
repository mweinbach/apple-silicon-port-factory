//! Long runs cross the hardware threshold, the eight-element unroll and
//! the last row replay. Compare every byte and all architectural live-outs.
use super::*;

fn scalar(bits: i32, fill: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if !fill {
            match bits {
                16 => a.movsx(rax, word_ptr(rcx)),
                32 => a.mov(eax, dword_ptr(rcx)),
                64 => a.mov(rax, qword_ptr(rcx)),
                _ => unreachable!(),
            }
            .unwrap();
        }
        match bits {
            16 => a.mov(word_ptr(rdx), ax),
            32 => a.mov(dword_ptr(rdx), eax),
            64 => a.mov(qword_ptr(rdx), rax),
            _ => unreachable!(),
        }
        .unwrap();
        if !fill {
            a.add(rcx, bits / 8).unwrap();
        }
        a.add(rdx, bits / 8).unwrap();
        a.sub(r9d, 1).unwrap();
        a.jne(top).unwrap();
    })
}

fn vectors(wide: bool, groups: &[usize], sub: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        let step = if wide { 32 } else { 16 };
        let mut offset = 0;
        for &group in groups {
            for store in [false, true] {
                for i in 0..group {
                    let xmm = [xmm0, xmm7, xmm3, xmm15][i];
                    let ymm = [ymm0, ymm7, ymm3, ymm15][i];
                    let base = if store { rdx } else { rcx };
                    let at = base + r8 + (offset + i as i32 * step);
                    match (wide, store) {
                        (true, false) => a.vmovups(ymm, ymmword_ptr(at)),
                        (true, true) => a.vmovups(ymmword_ptr(at), ymm),
                        (false, false) if i % 2 == 0 => a.movups(xmm, xmmword_ptr(at)),
                        (false, false) => a.vmovdqu(xmm, xmmword_ptr(at)),
                        (false, true) => a.movdqu(xmmword_ptr(at), xmm),
                    }
                    .unwrap();
                }
            }
            offset += group as i32 * step;
        }
        if sub {
            a.sub(r8, -offset).unwrap();
        } else {
            a.add(r8, offset).unwrap();
        }
        a.cmp(r8, r9).unwrap();
        a.jne(top).unwrap();
    })
}

fn vector_fill(wide: bool, uniform: bool) -> Vec<FastOp> {
    assemble(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        if wide {
            a.vmovdqu(ymmword_ptr(rdx + r8), ymm5).unwrap();
            a.vmovdqu(ymmword_ptr(rdx + r8 + 32), ymm5).unwrap();
        } else {
            a.movdqu(xmmword_ptr(rdx + r8), xmm5).unwrap();
            a.movdqu(
                xmmword_ptr(rdx + r8 + 16),
                if uniform { xmm5 } else { xmm7 },
            )
            .unwrap();
        }
        a.add(r8, if wide { 64 } else { 32 }).unwrap();
        a.cmp(r8, r9).unwrap();
        a.jne(top).unwrap();
    })
}

fn check(ops: &[FastOp], bytes: usize, trips: u32, limit: u32, offset: i64) -> usize {
    let total = trips as usize * bytes;
    let mut mem: Vec<u8> = (0..total + offset.unsigned_abs() as usize + 1024)
        .map(|i| (i * 71 + i / 13) as u8)
        .collect();
    #[cfg(target_os = "macos")]
    let before = hw_tso::COMPLETED.get();
    vector_tests::with_upper_state(|mut cpu| {
        let vector = matches!(Kernel::compile(ops), Some(Kernel::VectorTransfer(_)));
        cpu.gpr[1] = ((mem.as_mut_ptr() as u64 + 255) & !63) + 1;
        cpu.gpr[2] = cpu.gpr[1].wrapping_add_signed(offset);
        cpu.gpr[8] = 0;
        cpu.gpr[9] = if vector {
            total as u64
        } else {
            u64::from(trips)
        };
        assert_eq!(compare(ops, &cpu, limit, &mut mem), limit.min(trips));
    });
    #[cfg(target_os = "macos")]
    {
        hw_tso::COMPLETED.get() - before
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

#[test]
fn long_copies_and_fills_preserve_overlap_flags_and_final_registers() {
    for bits in [16, 32, 64] {
        let ops = scalar(bits, false);
        for distance in [-1, 0, 1, 2, 8208] {
            for limit in [511, 512, 1025, 1040] {
                check(&ops, bits as usize / 8, 1031, limit, distance);
            }
        }
        check(&scalar(bits, true), bits as usize / 8, 1031, 1031, 2);
    }
    for (wide, same) in [(false, true), (true, true), (false, false)] {
        let ops = vector_fill(wide, same);
        assert!(matches!(
            Kernel::compile(&ops),
            Some(Kernel::VectorTransfer(_))
        ));
        for offset in [-1, 0, 2, 7, 14] {
            check(&ops, if wide { 64 } else { 32 }, 1031, 1031, offset);
        }
    }
    for wide in [false, true] {
        for groups in [&[1][..], &[2], &[4], &[4, 4], &[4, 2, 2], &[2, 4, 2, 2]] {
            let count: usize = groups.iter().sum();
            let bytes = count * if wide { 32 } else { 16 };
            let ops = vectors(wide, groups, bytes == 128);
            let Some(Kernel::VectorTransfer(plan)) = Kernel::compile(&ops) else {
                panic!()
            };
            assert_eq!(plan.grouped(), count != 1);
            let trips = (1031 / count + 1) as u32;
            for offset in [-63, -1, 0, 1, 17, 63, 33_600] {
                for limit in [1, trips - 3, trips] {
                    check(&ops, bytes, trips, limit, offset);
                }
            }
        }
    }
}

#[test]
fn grouped_copy_rejects_clobbered_inputs_reordered_outputs_and_gaps() {
    let ops = vectors(true, &[4, 2], false);
    for i in 0..6 {
        let mut bad = ops.clone();
        match i {
            0 => {
                bad[1].r0 = bad[0].r0;
                bad[5].r1 = bad[0].r0;
            }
            1 => bad.swap(4, 5),
            2 => bad[7].disp += 1,
            3 => bad[10].r1 = bad[9].r0,
            4 => bad[12].imm += 1,
            _ => bad[9].disp -= 1,
        }
        let Some(Kernel::VectorTransfer(plan)) = Kernel::compile(&bad) else {
            panic!()
        };
        assert!(!plan.grouped(), "case {i}");
    }
    let mut bad = vectors(true, &[4], true);
    bad[8].imm = 128;
    assert!(Kernel::compile(&bad).is_none());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires an entitled arm64 macOS test binary with PORT_INTERP_HW_TSO=1"]
fn entitled_transfers_execute_on_each_worker_and_restore_after_every_run() {
    let worker = || {
        let ops = scalar(64, false);
        // Two misaligned endpoints, then only the source, then a single store.
        assert_eq!(check(&ops, 8, 1031, 511, 2), 0);
        assert_eq!(check(&ops, 8, 1031, 512, 2), 512);
        assert_eq!(check(&ops, 8, 1031, 1031, 2), 1031);
        assert_eq!(check(&ops, 8, 1031, 1023, -1), 0);
        assert_eq!(check(&ops, 8, 1031, 1024, -1), 1024);
        let fill = scalar(64, true);
        assert_eq!(check(&fill, 8, 1031, 1023, 2), 0);
        assert_eq!(check(&fill, 8, 1031, 1024, 2), 1024);
        assert_eq!(check(&fill, 8, 1031, 1031, -1), 0);
        let stores = vector_fill(false, true);
        for offset in [-1, 2] {
            assert_eq!(check(&stores, 32, 1031, 511, offset), 0);
            assert_eq!(check(&stores, 32, 1031, 512, offset), 1024);
            assert_eq!(check(&stores, 32, 1031, 1031, offset), 2062);
        }
        let wide_stores = vector_fill(true, true);
        for offset in [-1, 15] {
            assert_eq!(check(&wide_stores, 64, 1031, 511, offset), 0);
            assert_eq!(check(&wide_stores, 64, 1031, 512, offset), 1024);
            assert_eq!(check(&wide_stores, 64, 1031, 1031, offset), 2062);
        }
        assert_eq!(check(&wide_stores, 64, 1031, 1031, 2), 0);
        assert_eq!(check(&vector_fill(false, false), 32, 1031, 1031, 2), 0);
        for (wide, group) in [(false, 1), (true, 1), (false, 4), (true, 4)] {
            let bytes = group * if wide { 32 } else { 16 };
            let ops = vectors(wide, &[group], bytes == 128);
            // The last row still runs on the ordinary vector path.
            let trips = 1024 / group + 1;
            let threshold = (512 / group) as u32;
            assert_eq!(check(&ops, bytes, trips as u32, threshold, 1), 0);
            assert_eq!(check(&ops, bytes, trips as u32, threshold + 1, 1), 512);
            assert_eq!(check(&ops, bytes, trips as u32, trips as u32, 1), 1024);
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(worker);
        scope.spawn(worker);
        worker();
    });
}
