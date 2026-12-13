use super::*;

fn check_kernel(f: impl Fn(&mut CodeAssembler)) {
    for wide in [false, true] {
        let mut native = Native::compile(&loop_bytes(wide, &f));
        let mut cpu = input();
        cpu.gpr[0] = 0x9137_6f83_0d75_000d;
        cpu.gpr[8] = 0x6786_8758_9df0_4401;
        for n in [1, 7, 255, 256, 257, 258, 511, 514, 1623] {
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
            for n in [256, 257, 515] {
                for extra in [-1, 0, 1] {
                    native.check_partial(&cpu, n * native.ops.len() as i64 + extra);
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
