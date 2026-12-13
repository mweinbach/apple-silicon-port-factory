use super::*;

fn check_kernel(f: impl Fn(&mut CodeAssembler)) {
    for wide in [false, true] {
        let mut native = Native::compile(&loop_bytes(wide, &f));
        // SAFETY: Both entries and the immutable guest block stay live.
        let mut batch = unsafe { crate::emu::aot::VerifyAotBatch::build(&[native.ip], 1) }.unwrap();
        unsafe { batch.apply_intra_links() };
        let (enter, entry) = batch.block_entry(native.ip).unwrap();
        for (stub, code) in [(None, native.code), (Some(enter), entry)] {
            native.enter = stub;
            native.code = code;
            let mut cpu = input();
            cpu.gpr[0] = 0x9137_6f83_0d75_000d;
            cpu.gpr[8] = 0x6786_8758_9df0_4401;
            for n in [
                1, 7, 64, 65, 66, 255, 256, 257, 258, 511, 512, 513, 514, 1623,
            ] {
                cpu.gpr[9] = n.into();
                native.check(&cpu, n);
                if !wide {
                    cpu.gpr[9] |= 0xdef0_cafe_0000_0000;
                    native.check(&cpu, n);
                }
            }
            // Exercise both wraparound and wide counters. In particular,
            // allow a partial run to end immediately after a full window.
            for start in [0, u64::MAX, (1 << 32) + 2075] {
                cpu.gpr[9] = start;
                for n in [64, 65, 256, 257, 512, 513, 515] {
                    for extra in [-1, 0, 1] {
                        native.check_partial(&cpu, n * native.ops.len() as i64 + extra);
                    }
                }
            }
        }
    }
}

#[test]
fn affine_windows_preserve_nested_updates_and_independent_chains() {
    check_kernel(|a| a.add(rax, r9).unwrap());
    check_kernel(|a| a.sub(eax, r9d).unwrap());
    check_kernel(|a| a.lea(rax, ptr(rax + rax * 2 + 11)).unwrap());
    check_kernel(|a| {
        a.lea(edx, ptr(rdx + r9 * 4 - 19)).unwrap();
        a.imul_3(edx, edx, -27).unwrap();
        a.add(edx, r9d).unwrap();
        a.sub(edi, -47).unwrap();
    });
    check_kernel(|a| {
        a.add(rax, r9).unwrap();
        a.imul_3(rax, rax, -5).unwrap();
        a.sub(rax, 0x1234_6789).unwrap();
        a.add(rsi, rsi).unwrap();
    });
    check_kernel(|a| {
        for _ in 0..2 {
            a.add(rax, r8).unwrap();
            a.imul_3(rcx, rcx, -2581).unwrap();
            a.sub(edx, r8d).unwrap();
            a.imul_3(r15, r15, 32).unwrap();
        }
    });
}

#[test]
fn periodic_windows_preserve_parity_and_high_halves() {
    check_kernel(|a| a.bswap(r8d).unwrap());
    check_kernel(|a| a.bswap(r12).unwrap());
    check_kernel(|a| a.rol(r15, 13).unwrap());
    check_kernel(|a| a.ror(edx, 5).unwrap());
    check_kernel(|a| a.xor(rax, r9).unwrap());
    check_kernel(|a| a.xor(edx, r9d).unwrap());
}

#[test]
fn dependent_or_mixed_width_updates_cannot_look_invariant() {
    check_kernel(|a| {
        a.add(rax, r8).unwrap();
        a.add(r8d, r9d).unwrap();
    });
    check_kernel(|a| {
        a.sub(r8d, 51).unwrap();
        a.add(rax, r8).unwrap();
    });
    check_kernel(|a| {
        a.add(rax, r8).unwrap();
        a.lea(eax, ptr(rax + rax * 8 + 9)).unwrap();
        a.sub(rax, r9).unwrap();
    });
    check_kernel(|a| {
        a.imul_3(r8, rax, -7).unwrap();
        a.add(rax, r8).unwrap();
    });
}

#[test]
fn counter_scans_match_partial_and_wrapping_windows() {
    check_kernel(|a| {
        a.bsr(rsi, r9).unwrap();
        a.add(r8, rsi).unwrap();
    });
    check_kernel(|a| {
        a.popcnt(rsi, r9).unwrap();
        a.add(r8, rsi).unwrap();
    });
    check_kernel(|a| {
        a.bsr(edx, r9d).unwrap();
        a.add(eax, edx).unwrap();
    });
    check_kernel(|a| {
        a.popcnt(r11d, r9d).unwrap();
        a.add(ecx, r11d).unwrap();
    });
    check_kernel(|a| {
        a.bsr(r8, r9).unwrap();
        a.add(r8, r8).unwrap();
    });
}

#[test]
fn shifting_and_crc_keep_byte_order_and_live_suffixes() {
    check_kernel(|a| {
        a.shl(r12, 3).unwrap();
        a.xor(r12, r9).unwrap();
    });
    check_kernel(|a| {
        a.shr(edx, 1).unwrap();
        a.xor(edx, r9d).unwrap();
    });
    check_kernel(|a| {
        a.shr(rax, 63).unwrap();
        a.xor(rax, r9).unwrap();
    });
    if crate::emu::features::host().has(crate::emu::features::HostFeatures::CRC32) {
        check_kernel(|a| a.crc32(eax, r9b).unwrap());
        check_kernel(|a| a.crc32(r15, r9b).unwrap());
    }
}

#[test]
fn paired_adds_keep_carries_and_invariant_operands() {
    check_kernel(|a| {
        a.add(rcx, rdx).unwrap();
        a.adc(rax, 7).unwrap();
    });
    check_kernel(|a| {
        a.add(r8d, edi).unwrap();
        a.adc(eax, -0x4433_2211).unwrap();
    });
    check_kernel(|a| {
        a.add(rax, r8).unwrap();
        a.adc(r8, -5).unwrap();
    });
    check_kernel(|a| {
        a.add(rcx, r9).unwrap();
        a.adc(rax, -3).unwrap();
    });
}

#[test]
fn selects_keep_high_bits_previous_values_and_last_pair() {
    check_kernel(|a| {
        a.test(r9d, 1).unwrap();
        a.setne(dl).unwrap();
        a.add(rax, rdx).unwrap();
    });
    check_kernel(|a| {
        a.test(r9, 0x8a).unwrap();
        a.sete(r8b).unwrap();
        a.add(esi, r8d).unwrap();
    });
    check_kernel(|a| {
        a.test(r9d, 1).unwrap();
        a.cmovne(rdx, r9).unwrap();
        a.add(rax, rdx).unwrap();
    });
    check_kernel(|a| {
        a.test(r9, 1).unwrap();
        a.cmove(esi, r9d).unwrap();
        a.add(eax, esi).unwrap();
    });
    check_kernel(|a| {
        a.test(r9d, 1).unwrap();
        a.cmovne(rax, r9).unwrap();
        a.add(rax, rax).unwrap();
    });
}

#[test]
fn counter_windows_cover_every_low_byte_and_power_of_two_crossings() {
    let mut scans = Vec::new();
    for wide in [false, true] {
        scans.push(Native::compile(&loop_bytes(wide, |a| {
            a.popcnt(rcx, r9).unwrap();
            a.add(rax, rcx).unwrap();
        })));
        scans.push(Native::compile(&loop_bytes(wide, |a| {
            a.bsr(r12, r9).unwrap();
            a.add(r14, r12).unwrap();
        })));
        if crate::emu::features::host().has(crate::emu::features::HostFeatures::CRC32) {
            scans.push(Native::compile(&loop_bytes(wide, |a| {
                a.crc32(r8d, r9b).unwrap();
            })));
        }
    }
    let mut cpu = input();
    for residue in 0..256 {
        cpu.gpr[0] = 0xc58b_c90f_d7f5_db17u64.wrapping_mul(residue);
        cpu.gpr[8] = !cpu.gpr[0];
        cpu.gpr[9] = (1 << (9 + residue % 23)) + residue;
        for native in &mut scans {
            native.check_partial(&cpu, 257 * native.ops.len() as i64);
        }
    }
}

#[test]
fn fenced_windows_require_non_faulting_register_arithmetic() {
    use crate::emu::aot::VerifyAotBatch;
    let barriers = |f: fn(&mut CodeAssembler)| {
        let bytes = loop_bytes(false, f);
        let p = jit_tests::arena_alloc(512, 16);
        // SAFETY: compile one private block, without executing its memory operands.
        let batch = unsafe {
            core::ptr::write_bytes(p, 0xcc, 512);
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            VerifyAotBatch::build_for_text(&[p as u64], 1, &[(p as usize, p as usize + 512)])
        }
        .unwrap();
        let hot = batch.hot_words(p as u64);
        let serial = hot
            .windows(2)
            .filter(|w| *w == [0xd503_3b9f, 0xd503_3fdf])
            .count();
        let dmb = hot.iter().filter(|&&w| w == 0xd503_3bbf).count();
        (serial, dmb)
    };
    for f in [
        (|a: &mut CodeAssembler| {
            a.add(rax, r9).unwrap();
            a.lfence().unwrap();
        }) as fn(&mut CodeAssembler),
        |a| {
            a.sub(eax, r9d).unwrap();
            a.mfence().unwrap();
        },
        |a| {
            a.add(r8, 63).unwrap();
            a.lea(rax, qword_ptr(rax + 7)).unwrap();
            a.sfence().unwrap();
        },
    ] {
        assert_eq!(barriers(f), (2, 1));
        check_kernel(f);
    }
    assert_eq!(
        barriers(|a| {
            a.add(rax, qword_ptr(rdx)).unwrap();
            a.lfence().unwrap();
        }),
        (0, 1)
    );
    assert_eq!(
        barriers(|a| {
            a.mov(qword_ptr(rdx), rax).unwrap();
            a.mfence().unwrap();
        }),
        (0, 1)
    );
    assert_eq!(
        barriers(|a| {
            a.add(rax, r9).unwrap();
            a.serialize().unwrap();
        }),
        (1, 0)
    );
    assert_eq!(
        barriers(|a| {
            a.sfence().unwrap();
            a.add(rax, r9).unwrap();
            a.mfence().unwrap();
        }),
        (0, 2)
    );
}
