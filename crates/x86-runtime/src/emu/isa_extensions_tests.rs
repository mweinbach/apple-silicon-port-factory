//! Known-answer vector, 4-tier differential (Generic vs FastOp vs Live JIT vs Disk AOT),
//! and static Mach-O `.aot.o` inclusion tests for Ops Slice 5 ISA extensions:
//! GFNI, AVX-VNNI, VAES-256, VPCLMULQDQ-256, SERIALIZE, RDRAND/RDSEED, `crc32 r32, hi8`,
//! and `reservednop`.

use super::cpu::{with_test_entropy, EntropyResult};
use super::static_macho::{emit_macho_object_from_aot_bytes, MachoPlatform};
use super::*;
use iced_x86::code_asm::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Run `code` (taking `data` pointer in `rcx`) across all 4 execution tiers
/// (`generic`, `FastOp`, `JIT`, `disk AOT`), checking every tier with `check` and
/// asserting all 4 tiers produce byte-identical output buffers.
fn run_all_tiers_equal(code: &[u8], init: &[u8], mut check: impl FnMut(&str, &[u8])) {
    let mut baseline: Option<Vec<u8>> = None;
    for (name, fast, compiled, cached) in [
        ("generic", false, false, false),
        ("FastOp", true, false, false),
        ("JIT", true, true, false),
        ("disk AOT", true, true, true),
    ] {
        let code_ptr = jit_tests::arena_alloc(code.len() + 16, 16);
        let data = jit_tests::arena_alloc(init.len(), 64);
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), code_ptr, code.len());
            std::ptr::write_bytes(code_ptr.add(code.len()), 0xcc, 16);
            std::ptr::copy_nonoverlapping(init.as_ptr(), data, init.len());
        }
        let fast_off = TEST_FAST_OFF.with(|s| s.replace(!fast));
        jit::force(if compiled { 1 } else { 2 });
        let before = jit::test_aot_installs();
        if cached {
            let ips = Decoder::with_ip(64, code, code_ptr as u64, DecoderOptions::NONE)
                .into_iter()
                .map(|ins| ins.ip())
                .collect::<Vec<_>>();
            assert!(unsafe { aot::test_install(&ips, || {}).0 } > 0);
        }
        let saved_mxcsr = win32_rt::ucrt::runtime::guest_mxcsr();
        win32_rt::ucrt::runtime::set_guest_mxcsr(0x1f80);
        avx512::avx512_reset();
        unsafe {
            emu_run_full(code_ptr as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
        }
        win32_rt::ucrt::runtime::set_guest_mxcsr(saved_mxcsr);
        if cached {
            aot::test_uninstall();
            assert!(jit::test_aot_installs() > before, "{name} must load translated AOT code");
        }
        jit::force(0);
        TEST_FAST_OFF.with(|s| s.set(fast_off));
        let out = unsafe { std::slice::from_raw_parts(data, init.len()) };
        check(name, out);
        if let Some(ref base) = baseline {
            assert_eq!(out, base.as_slice(), "tier `{name}` diverged from `generic`");
        } else {
            baseline = Some(out.to_vec());
        }
    }
}

/// Standard NIST FIPS-197 AES S-Box (256 entries) for verifying `GF2P8AFFINEINVQB`.
#[rustfmt::skip]
const AES_SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

#[test]
fn gfni_known_answers_and_4tier_difftest() {
    // Matrices:
    //   IDENTITY    = 0x0102_0408_1020_4080 (bit i -> bit i)
    //   BIT_REVERSE = 0x8040_2010_0804_0201 (bit i -> bit 7-i)
    //   AES_MAT     = 0xF1E3_C78F_1F3E_7CF8 (+ imm8=0x63 gives AES S-Box on gf2p8affineinvqb)
    const IDENTITY: u64 = 0x0102_0408_1020_4080;
    const BIT_REVERSE: u64 = 0x8040_2010_0804_0201;
    const AES_MAT: u64 = 0xF1E3_C78F_1F3E_7CF8;

    // Layout of `buf` (512 bytes):
    //   0x00..0x20: mul_a (32B)
    //   0x20..0x40: mul_b (32B)
    //   0x40..0x60: affine_mat (q0=IDENTITY, q1=BIT_REVERSE, q2=AES_MAT, q3=AES_MAT)
    //   0x60..0x80: affine_in  (32B sample bytes including 0x00, 0x01, 0x53, 0xFF)
    //   0x80..0xA0: sentinel YMM upper-half pattern
    //   0x100..0x120: out0 = legacy gf2p8mulb (YMM hi must stay intact!)
    //   0x120..0x140: out1 = vex128 vgf2p8mulb RM (YMM hi must be zeroed!)
    //   0x140..0x160: out2 = vex256 vgf2p8mulb RR
    //   0x160..0x180: out3 = vex256 vgf2p8affineqb RR (imm8=0x5A)
    //   0x180..0x1A0: out4 = vex256 vgf2p8affineinvqb RM (imm8=0x63 -> AES S-Box!)
    //   0x1A0..0x1C0: out5 = legacy gf2p8affineinvqb RM (imm8=0x63, YMM hi preserved!)
    //   0x1C0..0x1C8: saved RFLAGS across GFNI (must preserve NZCV!)
    let mut init = vec![0u8; 512];
    let mul_a: [u8; 32] = [
        0x57, 0x00, 0x01, 0xFF, 0x02, 0x80, 0x53, 0xCA, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
        0x88, 0x57, 0xA5, 0x3C, 0x0F, 0xF0, 0x81, 0x7E, 0x99, 0x13, 0x29, 0x47, 0x6B, 0x8D, 0xAF,
        0xC3, 0xE7,
    ];
    let mul_b: [u8; 32] = [
        0x83, 0xAB, 0xCD, 0xFF, 0x80, 0x02, 0xCA, 0x53, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32,
        0x10, 0x13, 0x5A, 0xC3, 0xF0, 0x0F, 0x81, 0x7E, 0x66, 0x01, 0x00, 0x1B, 0x1B, 0x80, 0x80,
        0xFF, 0x57,
    ];
    init[0x00..0x20].copy_from_slice(&mul_a);
    init[0x20..0x40].copy_from_slice(&mul_b);
    init[0x40..0x48].copy_from_slice(&IDENTITY.to_le_bytes());
    init[0x48..0x50].copy_from_slice(&BIT_REVERSE.to_le_bytes());
    init[0x50..0x58].copy_from_slice(&AES_MAT.to_le_bytes());
    init[0x58..0x60].copy_from_slice(&AES_MAT.to_le_bytes());
    let aff_in: [u8; 32] = [
        0x00, 0x01, 0x02, 0x53, 0x80, 0xA5, 0xF0, 0xFF, // q0: IDENTITY ^ 0x5A
        0x00, 0x01, 0x02, 0x53, 0x80, 0xA5, 0xF0, 0xFF, // q1: BIT_REVERSE ^ 0x5A
        0x00, 0x01, 0x02, 0x53, 0x80, 0xCA, 0x7C, 0xFF, // q2: AES SBOX
        0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, // q3: AES SBOX
    ];
    init[0x60..0x80].copy_from_slice(&aff_in);
    init[0x80..0xA0].fill(0xEE);

    let mut a = CodeAssembler::new(64).unwrap();
    // 1. Legacy gf2p8mulb preserves ymm0 upper half.
    a.vmovdqu(ymm0, ymmword_ptr(rcx + 0x80)).unwrap();
    a.movdqu(xmm0, xmmword_ptr(rcx + 0x00)).unwrap();
    a.movdqu(xmm1, xmmword_ptr(rcx + 0x20)).unwrap();
    // Set known flags (CF=1, ZF=0, SF=1, OF=0) and verify GFNI preserves them.
    a.mov(eax, 1).unwrap();
    a.sub(eax, 2).unwrap(); // -1 => CF=1, SF=1, ZF=0, OF=0
    a.gf2p8mulb(xmm0, xmm1).unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x1C0)).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x100), ymm0).unwrap();

    // 2. VEX.128 vgf2p8mulb RM zeroes ymm2 upper half.
    a.vmovdqu(ymm2, ymmword_ptr(rcx + 0x80)).unwrap();
    a.vgf2p8mulb(xmm2, xmm0, xmmword_ptr(rcx + 0x20)).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x120), ymm2).unwrap();

    // 3. VEX.256 vgf2p8mulb RR
    a.vmovdqu(ymm3, ymmword_ptr(rcx + 0x00)).unwrap();
    a.vmovdqu(ymm4, ymmword_ptr(rcx + 0x20)).unwrap();
    a.vgf2p8mulb(ymm5, ymm3, ymm4).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x140), ymm5).unwrap();

    // 4. VEX.256 vgf2p8affineqb RR (imm8 = 0x5A)
    a.vmovdqu(ymm6, ymmword_ptr(rcx + 0x60)).unwrap();
    a.vmovdqu(ymm7, ymmword_ptr(rcx + 0x40)).unwrap();
    a.vgf2p8affineqb(ymm8, ymm6, ymm7, 0x5A).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x160), ymm8).unwrap();

    // 5. VEX.256 vgf2p8affineinvqb RM (imm8 = 0x63)
    a.vgf2p8affineinvqb(ymm9, ymm6, ymmword_ptr(rcx + 0x40), 0x63).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x180), ymm9).unwrap();

    // 6. Legacy gf2p8affineinvqb RM (with AES_MAT at +0x50) preserves upper half of ymm10.
    a.vmovdqu(ymm10, ymmword_ptr(rcx + 0x80)).unwrap();
    a.movdqu(xmm10, xmmword_ptr(rcx + 0x70)).unwrap();
    a.gf2p8affineinvqb(xmm10, xmmword_ptr(rcx + 0x50), 0x63).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x1A0), ymm10).unwrap();

    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1000).unwrap();

    run_all_tiers_equal(&code, &init, |tier, out| {
        // FIPS-197 known vectors: 0x57 * 0x83 = 0xC1, 0 * x = 0, 1 * 0xCD = 0xCD, 0x53 * 0xCA = 0x01 (inverses!).
        assert_eq!(out[0x100], 0xC1, "{tier}: 0x57*0x83");
        assert_eq!(out[0x101], 0x00, "{tier}: 0*0xAB");
        assert_eq!(out[0x102], 0xCD, "{tier}: 1*0xCD");
        assert_eq!(out[0x106], 0x01, "{tier}: 0x53*0xCA == 1");
        assert_eq!(out[0x107], 0x01, "{tier}: 0xCA*0x53 == 1");
        // Legacy gf2p8mulb preserved ymm0[255:128] = 0xEE.
        assert_eq!(&out[0x110..0x120], &[0xEE; 16], "{tier}: legacy YMM hi preserved");
        // VEX.128 vgf2p8mulb zeroed ymm2[255:128].
        assert_eq!(&out[0x130..0x140], &[0x00; 16], "{tier}: VEX.128 YMM hi zeroed");
        // VEX.256 low lane matches legacy lane; high lane 0x57 * 0x13 = 0xFE (FIPS-197!).
        assert_eq!(&out[0x140..0x150], &out[0x100..0x110], "{tier}: VEX.256 lo lane");
        assert_eq!(out[0x150], 0xFE, "{tier}: FIPS-197 0x57*0x13 == 0xFE");
        // Affine q0 = IDENTITY ^ 0x5A, q1 = BIT_REVERSE ^ 0x5A.
        for i in 0..8 {
            assert_eq!(out[0x160 + i], aff_in[i] ^ 0x5A, "{tier}: identity affine[{i}]");
            assert_eq!(
                out[0x168 + i],
                aff_in[8 + i].reverse_bits() ^ 0x5A,
                "{tier}: bit-reverse affine[{i}]"
            );
        }
        // VEX.256 vgf2p8affineinvqb upper 16 bytes (q2, q3 use AES_MAT, imm8=0x63) == AES_SBOX!
        for i in 0..16 {
            assert_eq!(
                out[0x190 + i],
                AES_SBOX[aff_in[16 + i] as usize],
                "{tier}: VEX.256 AES S-Box[{i}]"
            );
        }
        // Legacy gf2p8affineinvqb RM matches AES_SBOX and preserves ymm10[255:128] = 0xEE.
        for i in 0..16 {
            assert_eq!(
                out[0x1A0 + i],
                AES_SBOX[aff_in[16 + i] as usize],
                "{tier}: legacy AES S-Box[{i}]"
            );
        }
        assert_eq!(&out[0x1B0..0x1C0], &[0xEE; 16], "{tier}: legacy affineinv YMM hi preserved");
        // Flags preserved: CF=1 (bit 0), SF=1 (bit 7), ZF=0 (bit 6), OF=0 (bit 11).
        let rflags = u64::from_le_bytes(out[0x1C0..0x1C8].try_into().unwrap());
        assert_eq!(rflags & ((1 << 0) | (1 << 6) | (1 << 7) | (1 << 11)), (1 << 0) | (1 << 7), "{tier}: NZCV preserved");
    });

    // Exhaustive 256-byte AES S-Box verification via VEX.256 vgf2p8affineinvqb!
    let mut sbox_init = vec![0u8; 512];
    for (i, slot) in sbox_init.iter_mut().take(256).enumerate() {
        *slot = i as u8;
    }
    for q in 0..4 {
        sbox_init[0x100 + q * 8..0x108 + q * 8].copy_from_slice(&AES_MAT.to_le_bytes());
    }
    let mut b = CodeAssembler::new(64).unwrap();
    b.vmovdqu(ymm1, ymmword_ptr(rcx + 0x100)).unwrap();
    for chunk in 0..8i32 {
        let off = chunk * 32;
        b.vmovdqu(ymm0, ymmword_ptr(rcx + off)).unwrap();
        b.vgf2p8affineinvqb(ymm0, ymm0, ymm1, 0x63).unwrap();
        b.vmovdqu(ymmword_ptr(rcx + off), ymm0).unwrap();
    }
    b.vzeroupper().unwrap();
    b.ret().unwrap();
    let sbox_code = b.assemble(0x2000).unwrap();
    run_all_tiers_equal(&sbox_code, &sbox_init, |tier, out| {
        assert_eq!(&out[0..256], &AES_SBOX, "{tier}: full 256-entry AES S-Box mismatch");
    });
}

#[test]
fn avx_vnni_saturation_and_4tier_difftest() {
    // Tests all 4 AVX-VNNI mnemonics (vpdpbusd, vpdpbusds, vpdpwssd, vpdpwssds), 128 & 256,
    // RR & RM, aliasing, YMM-hi zeroing on 128-bit, and the critical i32 saturation corner case
    // `(-32768)^2 + (-32768)^2 = +2^31` with dst = -1 and dst = 0.
    let mut init = vec![0u8; 512];
    let put_i32s = |buf: &mut [u8], off: usize, vals: &[i32]| {
        for (i, &v) in vals.iter().enumerate() {
            buf[off + i * 4..off + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    let put_i16s = |buf: &mut [u8], off: usize, vals: &[i16]| {
        for (i, &v) in vals.iter().enumerate() {
            buf[off + i * 2..off + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
    };

    // 0x00..0x20: dst_init (8x i32)
    put_i32s(&mut init, 0x00, &[
        i32::MAX - 10, // pos overflow test
        i32::MIN + 10, // neg overflow test
        -1,            // (-32768)^2 + (-32768)^2 + (-1) = +2^31 - 1 = i32::MAX!
        0,             // (-32768)^2 + (-32768)^2 + 0 = +2^31 -> saturates to i32::MAX!
        1000,
        -1000,
        i32::MAX,
        i32::MIN,
    ]);
    // 0x20..0x40: busd src1 (u8)
    init[0x20..0x40].copy_from_slice(&[
        255, 255, 255, 255, // lane 0: 4 * 255 * 127 = +129540
        255, 255, 255, 255, // lane 1: 4 * 255 * -128 = -130560
        1, 2, 3, 4,         // lane 2
        200, 100, 50, 25,   // lane 3
        10, 20, 30, 40,     // lane 4
        255, 0, 128, 64,    // lane 5
        1, 1, 1, 1,         // lane 6: +4
        1, 1, 1, 1,         // lane 7: -4
    ]);
    // 0x40..0x60: busd src2 (i8 as u8)
    let busd_b: [i8; 32] = [
        127, 127, 127, 127,
        -128, -128, -128, -128,
        10, -20, 30, -40,
        -1, 2, -3, 4,
        1, 2, 3, 4,
        -1, 127, -2, 3,
        1, 1, 1, 1,
        -1, -1, -1, -1,
    ];
    for (i, &v) in busd_b.iter().enumerate() {
        init[0x40 + i] = v as u8;
    }
    // 0x60..0x80: wssd src1 (16x i16)
    put_i16s(&mut init, 0x60, &[
        30000, 30000,       // lane 0: +1.8e9 (overflows i32::MAX-10)
        -30000, -30000,     // lane 1: with +30000 -> -1.8e9 (underflows i32::MIN+10)
        -32768, -32768,     // lane 2: (-32768)^2 + (-32768)^2 = +2^31!
        -32768, -32768,     // lane 3: (-32768)^2 + (-32768)^2 = +2^31!
        100, -200,          // lane 4
        32767, -32768,      // lane 5
        10, 20,             // lane 6
        -10, -20,           // lane 7
    ]);
    // 0x80..0xA0: wssd src2 (16x i16)
    put_i16s(&mut init, 0x80, &[
        30000, 30000,
        30000, 30000,
        -32768, -32768,
        -32768, -32768,
        3, 4,
        1, 1,
        5, 6,
        5, 6,
    ]);
    init[0xA0..0xC0].fill(0xDD); // sentinel

    let mut a = CodeAssembler::new(64).unwrap();
    // out0 (0x100): vpdpbusd ymm (RR)
    a.vmovdqu(ymm0, ymmword_ptr(rcx + 0x00)).unwrap();
    a.vmovdqu(ymm1, ymmword_ptr(rcx + 0x20)).unwrap();
    a.vmovdqu(ymm2, ymmword_ptr(rcx + 0x40)).unwrap();
    a.vpdpbusd(ymm0, ymm1, ymm2).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x100), ymm0).unwrap();

    // out1 (0x120): vpdpbusds ymm (RM)
    a.vmovdqu(ymm0, ymmword_ptr(rcx + 0x00)).unwrap();
    a.vpdpbusds(ymm0, ymm1, ymmword_ptr(rcx + 0x40)).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x120), ymm0).unwrap();

    // out2 (0x140): vpdpwssd ymm (RR)
    a.vmovdqu(ymm3, ymmword_ptr(rcx + 0x00)).unwrap();
    a.vmovdqu(ymm4, ymmword_ptr(rcx + 0x60)).unwrap();
    a.vmovdqu(ymm5, ymmword_ptr(rcx + 0x80)).unwrap();
    a.vpdpwssd(ymm3, ymm4, ymm5).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x140), ymm3).unwrap();

    // out3 (0x160): vpdpwssds ymm (RM) — tests (-32768)^2 + (-32768)^2 saturation!
    a.vmovdqu(ymm3, ymmword_ptr(rcx + 0x00)).unwrap();
    a.vpdpwssds(ymm3, ymm4, ymmword_ptr(rcx + 0x80)).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x160), ymm3).unwrap();

    // out4 (0x180): VEX.128 vpdpwssds RR zeroes upper half of ymm6.
    a.vmovdqu(ymm6, ymmword_ptr(rcx + 0xA0)).unwrap();
    a.movdqu(xmm6, xmmword_ptr(rcx + 0x00)).unwrap();
    a.vpdpwssds(xmm6, xmm4, xmm5).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x180), ymm6).unwrap();

    // out5 (0x1A0): aliasing d == s1 == s2 (`vpdpbusd xmm7, xmm7, xmm7`)
    a.vmovdqu(ymm7, ymmword_ptr(rcx + 0x20)).unwrap();
    a.vpdpbusd(xmm7, xmm7, xmm7).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x1A0), ymm7).unwrap();

    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x3000).unwrap();

    let rd_i32 = |buf: &[u8], off: usize| -> i32 {
        i32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    };
    run_all_tiers_equal(&code, &init, |tier, out| {
        // vpdpbusd (wrapping)
        assert_eq!(rd_i32(out, 0x100), (i32::MAX - 10).wrapping_add(129_540), "{tier}: busd[0]");
        assert_eq!(rd_i32(out, 0x104), (i32::MIN + 10).wrapping_add(-130_560), "{tier}: busd[1]");
        assert_eq!(rd_i32(out, 0x108), -1 + (10 - 40 + 90 - 160), "{tier}: busd[2]");
        // vpdpbusds (saturating)
        assert_eq!(rd_i32(out, 0x120), i32::MAX, "{tier}: busds[0] pos sat");
        assert_eq!(rd_i32(out, 0x124), i32::MIN, "{tier}: busds[1] neg sat");
        assert_eq!(rd_i32(out, 0x138), i32::MAX, "{tier}: busds[6] pos sat");
        assert_eq!(rd_i32(out, 0x13C), i32::MIN, "{tier}: busds[7] neg sat");
        // vpdpwssd (wrapping): (-32768)^2 + (-32768)^2 = 0x8000_0000 (wrapping i32::MIN!)
        assert_eq!(rd_i32(out, 0x148), (-1i32).wrapping_add(i32::MIN), "{tier}: wssd[2] wrap");
        assert_eq!(rd_i32(out, 0x14C), i32::MIN, "{tier}: wssd[3] wrap");
        // vpdpwssds (saturating): MUST be i32::MAX for BOTH lane 2 (dst=-1) and lane 3 (dst=0)!
        assert_eq!(rd_i32(out, 0x160), i32::MAX, "{tier}: wssds[0] pos sat");
        assert_eq!(rd_i32(out, 0x164), i32::MIN, "{tier}: wssds[1] neg sat");
        assert_eq!(rd_i32(out, 0x168), i32::MAX, "{tier}: wssds[2] (-32768)^2*2 + (-1)");
        assert_eq!(rd_i32(out, 0x16C), i32::MAX, "{tier}: wssds[3] (-32768)^2*2 + 0");
        assert_eq!(rd_i32(out, 0x170), 1000 + 300 - 800, "{tier}: wssds[4]");
        assert_eq!(rd_i32(out, 0x174), -1000 + 32767 - 32768, "{tier}: wssds[5]");
        // VEX.128 upper 16 bytes must be zeroed.
        assert_eq!(&out[0x180..0x190], &out[0x160..0x170], "{tier}: wssds 128 lo");
        assert_eq!(&out[0x190..0x1A0], &[0u8; 16], "{tier}: wssds 128 YMM hi zeroed");
        assert_eq!(&out[0x1B0..0x1C0], &[0u8; 16], "{tier}: aliased busd 128 YMM hi zeroed");
    });
}

#[test]
fn vaes256_and_vpclmulqdq256_known_answers_and_4tier_difftest() {
    // NIST FIPS-197 Appendix B AES-128 round 1 & round 10 test vectors across BOTH 128-bit lanes!
    let state0: [u8; 16] = [
        0x19, 0x3d, 0xe3, 0xbe, 0xa0, 0xf4, 0xe2, 0x2b,
        0x9a, 0xc6, 0x8d, 0x2a, 0xe9, 0xf8, 0x48, 0x08,
    ];
    let rk1: [u8; 16] = [
        0xa0, 0xfa, 0xfe, 0x17, 0x88, 0x54, 0x2c, 0xb1,
        0x23, 0xa3, 0x39, 0x39, 0x2a, 0x6c, 0x76, 0x05,
    ];
    let exp_r1: [u8; 16] = [
        0xa4, 0x9c, 0x7f, 0xf2, 0x68, 0x9f, 0x35, 0x2b,
        0x6b, 0x5b, 0xea, 0x43, 0x02, 0x6a, 0x50, 0x49,
    ];
    let state9: [u8; 16] = [
        0xeb, 0x40, 0xf2, 0x1e, 0x59, 0x2e, 0x38, 0x84,
        0x8b, 0xa1, 0x13, 0xe7, 0x1b, 0xc3, 0x42, 0xd2,
    ];
    let rk10: [u8; 16] = [
        0xd0, 0x14, 0xf9, 0xa8, 0xc9, 0xee, 0x25, 0x89,
        0xe1, 0x3f, 0x0c, 0xc8, 0xb6, 0x63, 0x0c, 0xa6,
    ];
    let exp_r10: [u8; 16] = [
        0x39, 0x25, 0x84, 0x1d, 0x02, 0xdc, 0x09, 0xfb,
        0xdc, 0x11, 0x85, 0x97, 0x19, 0x6a, 0x0b, 0x32,
    ];

    let mut init = vec![0u8; 512];
    init[0x00..0x10].copy_from_slice(&state0);
    init[0x10..0x20].copy_from_slice(&state9);
    init[0x20..0x30].copy_from_slice(&rk1);
    init[0x30..0x40].copy_from_slice(&rk10);
    // CLMUL 256-bit operands at 0x40..0x60 and 0x60..0x80:
    // lo lane: a = (0x0000_0000_0000_0002, 0x8000_0000_0000_0000), b = (0x0000_0000_0000_0003, 0x8000_0000_0000_0001)
    // hi lane: a = (0x1234_5678_9ABC_DEF0, 0xFEDC_BA98_7654_3210), b = (0x0F0F_0F0F_0F0F_0F0F, 0x5555_5555_5555_5555)
    let cl_a: [u64; 4] = [0x2, 1u64 << 63, 0x1234_5678_9ABC_DEF0, 0xFEDC_BA98_7654_3210];
    let cl_b: [u64; 4] = [0x3, (1u64 << 63) | 1, 0x0F0F_0F0F_0F0F_0F0F, 0x5555_5555_5555_5555];
    for i in 0..4 {
        init[0x40 + i * 8..0x48 + i * 8].copy_from_slice(&cl_a[i].to_le_bytes());
        init[0x60 + i * 8..0x68 + i * 8].copy_from_slice(&cl_b[i].to_le_bytes());
    }

    let mut a = CodeAssembler::new(64).unwrap();
    a.vmovdqu(ymm0, ymmword_ptr(rcx + 0x00)).unwrap();
    a.vmovdqu(ymm1, ymmword_ptr(rcx + 0x20)).unwrap();
    // vaesenc RR -> 0x100
    a.vaesenc(ymm2, ymm0, ymm1).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x100), ymm2).unwrap();
    // vaesenclast RM -> 0x120
    a.vaesenclast(ymm3, ymm0, ymmword_ptr(rcx + 0x20)).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x120), ymm3).unwrap();
    // vaesdec RR & vaesdeclast RM -> 0x140, 0x160
    a.vaesdec(ymm4, ymm2, ymm1).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x140), ymm4).unwrap();
    a.vaesdeclast(ymm5, ymm3, ymmword_ptr(rcx + 0x20)).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x160), ymm5).unwrap();
    // vpclmulqdq 256-bit across all 4 imm8 selectors (0x00 RR, 0x01 RM, 0x10 RR, 0x11 RM)
    a.vmovdqu(ymm6, ymmword_ptr(rcx + 0x40)).unwrap();
    a.vmovdqu(ymm7, ymmword_ptr(rcx + 0x60)).unwrap();
    a.vpclmulqdq(ymm8, ymm6, ymm7, 0x00).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x180), ymm8).unwrap();
    a.vpclmulqdq(ymm8, ymm6, ymmword_ptr(rcx + 0x60), 0x01).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x1A0), ymm8).unwrap();
    a.vpclmulqdq(ymm8, ymm6, ymm7, 0x10).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x1C0), ymm8).unwrap();
    a.vpclmulqdq(ymm8, ymm6, ymmword_ptr(rcx + 0x60), 0x11).unwrap();
    a.vmovdqu(ymmword_ptr(rcx + 0x1E0), ymm8).unwrap();

    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x4000).unwrap();

    run_all_tiers_equal(&code, &init, |tier, out| {
        assert_eq!(&out[0x100..0x110], &exp_r1, "{tier}: vaesenc lo lane (FIPS-197 R1)");
        assert_eq!(&out[0x130..0x140], &exp_r10, "{tier}: vaesenclast hi lane (FIPS-197 R10)");
        // vpclmulqdq imm8=0x00 lo lane: 0x2 * 0x3 = 0x6 (carryless)
        assert_eq!(u128::from_le_bytes(out[0x180..0x190].try_into().unwrap()), 6u128, "{tier}: clmul 0x00");
        // vpclmulqdq imm8=0x11 lo lane: (1<<63) * ((1<<63)|1) = (1<<126) ^ (1<<63)
        let exp_11 = (1u128 << 126) ^ (1u128 << 63);
        assert_eq!(u128::from_le_bytes(out[0x1E0..0x1F0].try_into().unwrap()), exp_11, "{tier}: clmul 0x11");
    });
}

#[test]
fn serialize_crc32_hi8_and_reservednop_4tier_difftest() {
    let init = vec![0u8; 128];
    let mut a = CodeAssembler::new(64).unwrap();
    // Set known flags & GPRs, execute SERIALIZE, verify GPRs and flags survive intact.
    a.mov(rax, 0x1122_3344_5566_7788u64).unwrap();
    a.mov(rdx, 0x99AA_BBCC_DDEE_FF00u64).unwrap();
    a.add(rax, 1).unwrap(); // CF=0, ZF=0, SF=0, OF=0
    a.serialize().unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x00)).unwrap();
    a.mov(qword_ptr(rcx + 0x08), rax).unwrap();
    a.mov(qword_ptr(rcx + 0x10), rdx).unwrap();

    // `crc32 r32, ah/ch/dh/bh` (legacy dest reg so no REX prefix conflicts with high-8 reg).
    a.mov(esi, 0x1234_5678u32).unwrap();
    a.mov(eax, 0x0000_AB00u32).unwrap();
    a.crc32(esi, ah).unwrap();
    a.mov(edx, 0x0000_CD00u32).unwrap();
    a.crc32(esi, dh).unwrap();
    a.mov(ebx, 0x0000_EF00u32).unwrap();
    a.crc32(esi, bh).unwrap();
    a.mov(dword_ptr(rcx + 0x18), esi).unwrap();

    // `reservednop` multi-byte forms (`0F 1E C0`, `0F 1C 01`) must be clean no-ops.
    a.db(&[0x0F, 0x1E, 0xC0]).unwrap();
    a.db(&[0x0F, 0x1C, 0x01]).unwrap();
    a.mov(qword_ptr(rcx + 0x20), rax).unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x5000).unwrap();

    // Compute reference Castagnoli CRC32C for 0x1234_5678 + [0xAB, 0xCD, 0xEF].
    let mut ref_crc = 0x1234_5678u32;
    for byte in [0xABu8, 0xCD, 0xEF] {
        ref_crc ^= byte as u32;
        for _ in 0..8 {
            ref_crc = if ref_crc & 1 != 0 { (ref_crc >> 1) ^ 0x82F6_3B78 } else { ref_crc >> 1 };
        }
    }

    run_all_tiers_equal(&code, &init, |tier, out| {
        assert_eq!(u64::from_le_bytes(out[0x08..0x10].try_into().unwrap()), 0x1122_3344_5566_7789, "{tier}: rax");
        assert_eq!(u64::from_le_bytes(out[0x10..0x18].try_into().unwrap()), 0x99AA_BBCC_DDEE_FF00, "{tier}: rdx");
        assert_eq!(u32::from_le_bytes(out[0x18..0x1C].try_into().unwrap()), ref_crc, "{tier}: crc32 hi8");
        assert_eq!(u64::from_le_bytes(out[0x20..0x28].try_into().unwrap()), 0x0000_AB00, "{tier}: reservednop");
    });
}

#[test]
fn rdrand_and_rdseed_real_entropy_deterministic_and_failure_semantics() {
    // Build a snippet that tests rdrand/rdseed at 16/32/64-bit, preserves caller-saved guest
    // GPRs (r10..r15) and XMM0 across the OS entropy call, and captures RFLAGS after each op.
    let mut a = CodeAssembler::new(64).unwrap();
    a.mov(r10, 0xA0A1_A2A3_A4A5_A6A7u64).unwrap();
    a.mov(r11, 0xB0B1_B2B3_B4B5_B6B7u64).unwrap();
    a.mov(r12, 0xC0C1_C2C3_C4C5_C6C7u64).unwrap();
    a.mov(r13, 0xD0D1_D2D3_D4D5_D6D7u64).unwrap();
    a.mov(r14, 0xE0E1_E2E3_E4E5_E6E7u64).unwrap();
    a.mov(r15, 0xF0F1_F2F3_F4F5_F6F7u64).unwrap();
    a.movdqu(xmm0, xmmword_ptr(rcx + 0x80)).unwrap();

    // Pre-seed flags to ZF=1, SF=1, OF=1, PF=1 so we verify rdrand/rdseed clear them all!
    a.mov(rax, 0xDEAD_BEEF_CAFE_0000u64).unwrap();
    a.xor(edx, edx).unwrap(); // ZF=1, PF=1
    a.rdrand(ax).unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x00)).unwrap();
    a.mov(qword_ptr(rcx + 0x08), rax).unwrap();

    a.mov(rbx, 0xFFFF_FFFF_FFFF_FFFFu64).unwrap();
    a.rdrand(ebx).unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x10)).unwrap();
    a.mov(qword_ptr(rcx + 0x18), rbx).unwrap();

    a.rdseed(r8).unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x20)).unwrap();
    a.mov(qword_ptr(rcx + 0x28), r8).unwrap();

    a.mov(r9, 0x1111_2222_3333_4444u64).unwrap();
    a.rdseed(r9w).unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x30)).unwrap();
    a.mov(qword_ptr(rcx + 0x38), r9).unwrap();

    // Store caller-saved GPRs and XMM0 to prove zero clobbering across host call.
    a.mov(qword_ptr(rcx + 0x40), r10).unwrap();
    a.mov(qword_ptr(rcx + 0x48), r11).unwrap();
    a.mov(qword_ptr(rcx + 0x50), r12).unwrap();
    a.mov(qword_ptr(rcx + 0x58), r13).unwrap();
    a.mov(qword_ptr(rcx + 0x60), r14).unwrap();
    a.mov(qword_ptr(rcx + 0x68), r15).unwrap();
    a.movdqu(xmmword_ptr(rcx + 0x90), xmm0).unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x6000).unwrap();

    let mut init = vec![0u8; 256];
    init[0x80..0x90].copy_from_slice(&0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210u128.to_le_bytes());

    let rd64 = |buf: &[u8], off: usize| -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    };
    const FLAG_MASK: u64 = (1 << 0) | (1 << 2) | (1 << 6) | (1 << 7) | (1 << 11); // CF,PF,ZF,SF,OF

    // 1. Real OS `getentropy` path: verify CF=1, OF=SF=ZF=PF=0, distinct non-constant 64-bit values!
    let mut real_samples = Vec::new();
    for _ in 0..4 {
        let code_ptr = jit_tests::arena_alloc(code.len() + 16, 16);
        let data = jit_tests::arena_alloc(init.len(), 64);
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), code_ptr, code.len());
            std::ptr::write_bytes(code_ptr.add(code.len()), 0xcc, 16);
            std::ptr::copy_nonoverlapping(init.as_ptr(), data, init.len());
        }
        jit::force(1);
        unsafe {
            emu_run_full(code_ptr as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
        }
        jit::force(0);
        let out = unsafe { std::slice::from_raw_parts(data, init.len()) };
        for flag_off in [0x00, 0x10, 0x20, 0x30] {
            assert_eq!(rd64(out, flag_off) & FLAG_MASK, 1, "real entropy must set CF=1 and clear PF/ZF/SF/OF");
        }
        assert_eq!(rd64(out, 0x08) >> 16, 0xDEAD_BEEF_CAFE, "rdrand r16 must preserve upper 48 bits");
        assert_eq!(rd64(out, 0x18) >> 32, 0, "rdrand r32 must zero-extend to 64 bits");
        assert_eq!(rd64(out, 0x38) >> 16, 0x1111_2222_3333, "rdseed r16 must preserve upper 48 bits");
        assert_eq!(rd64(out, 0x40), 0xA0A1_A2A3_A4A5_A6A7);
        assert_eq!(rd64(out, 0x48), 0xB0B1_B2B3_B4B5_B6B7);
        assert_eq!(rd64(out, 0x50), 0xC0C1_C2C3_C4C5_C6C7);
        assert_eq!(rd64(out, 0x58), 0xD0D1_D2D3_D4D5_D6D7);
        assert_eq!(rd64(out, 0x60), 0xE0E1_E2E3_E4E5_E6E7);
        assert_eq!(rd64(out, 0x68), 0xF0F1_F2F3_F4F5_F6F7);
        assert_eq!(&out[0x90..0xA0], &init[0x80..0x90], "XMM0 must survive entropy call");
        let r8_val = rd64(out, 0x28);
        assert_ne!(r8_val, 0x9E37_79B9_7F4A_7C15, "must not return old hardcoded constant");
        real_samples.push(r8_val);
    }
    real_samples.sort_unstable();
    real_samples.dedup();
    assert_eq!(real_samples.len(), 4, "4 consecutive 64-bit getentropy samples must be distinct");

    // 2. Deterministic success path across all 4 tiers (Generic == FastOp == Live JIT == Disk AOT).
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fn det_ok() -> EntropyResult {
        let i = SEQ.fetch_add(1, Ordering::Relaxed);
        EntropyResult { val: 0x1020_3040_5060_7080u64.wrapping_add(i * 0x1111_2222_3333_4444), ok: 1 }
    }
    with_test_entropy(det_ok, || {
        let mut baseline: Option<Vec<u8>> = None;
        for (name, fast, compiled, cached) in [
            ("generic", false, false, false),
            ("FastOp", true, false, false),
            ("JIT", true, true, false),
            ("disk AOT", true, true, true),
        ] {
            SEQ.store(0, Ordering::Relaxed);
            let code_ptr = jit_tests::arena_alloc(code.len() + 16, 16);
            let data = jit_tests::arena_alloc(init.len(), 64);
            unsafe {
                std::ptr::copy_nonoverlapping(code.as_ptr(), code_ptr, code.len());
                std::ptr::write_bytes(code_ptr.add(code.len()), 0xcc, 16);
                std::ptr::copy_nonoverlapping(init.as_ptr(), data, init.len());
            }
            let fast_off = TEST_FAST_OFF.with(|s| s.replace(!fast));
            jit::force(if compiled { 1 } else { 2 });
            if cached {
                let ips = Decoder::with_ip(64, &code, code_ptr as u64, DecoderOptions::NONE)
                    .into_iter()
                    .map(|ins| ins.ip())
                    .collect::<Vec<_>>();
                assert!(unsafe { aot::test_install(&ips, || {}).0 } > 0);
            }
            unsafe {
                emu_run_full(code_ptr as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
            }
            if cached {
                aot::test_uninstall();
            }
            jit::force(0);
            TEST_FAST_OFF.with(|s| s.set(fast_off));
            let out = unsafe { std::slice::from_raw_parts(data, init.len()) };
            assert_eq!(rd64(out, 0x08), 0xDEAD_BEEF_CAFE_7080, "{name}: rdrand r16");
            assert_eq!(rd64(out, 0x18), 0x8393_B4C4, "{name}: rdrand r32");
            assert_eq!(rd64(out, 0x28), 0x3242_7484_B6C6_F908, "{name}: rdseed r64");
            assert_eq!(rd64(out, 0x38), 0x1111_2222_3333_3D4C, "{name}: rdseed r16");
            for flag_off in [0x00, 0x10, 0x20, 0x30] {
                assert_eq!(rd64(out, flag_off) & FLAG_MASK, 1, "{name}: CF=1 PF=ZF=SF=OF=0");
            }
            if let Some(ref b) = baseline {
                assert_eq!(out, b.as_slice(), "{name} diverged from generic");
            } else {
                baseline = Some(out.to_vec());
            }
        }
    });

    // 3. Failure path (`ok = 0`): Intel SDM requires dst = 0 (r16 preserves upper 48 bits), CF = 0,
    //    OF = SF = ZF = PF = 0 across all 4 tiers.
    fn det_fail() -> EntropyResult {
        EntropyResult { val: 0xBAD0_BAD0_BAD0_BAD0, ok: 0 }
    }
    with_test_entropy(det_fail, || {
        run_all_tiers_equal(&code, &init, |tier, out| {
            assert_eq!(rd64(out, 0x08), 0xDEAD_BEEF_CAFE_0000, "{tier}: fail rdrand r16 zeroes low 16");
            assert_eq!(rd64(out, 0x18), 0, "{tier}: fail rdrand r32 zeroes all 64");
            assert_eq!(rd64(out, 0x28), 0, "{tier}: fail rdseed r64 zeroes all 64");
            assert_eq!(rd64(out, 0x38), 0x1111_2222_3333_0000, "{tier}: fail rdseed r16 zeroes low 16");
            for flag_off in [0x00, 0x10, 0x20, 0x30] {
                assert_eq!(rd64(out, flag_off) & FLAG_MASK, 0, "{tier}: fail clears CF/PF/ZF/SF/OF");
            }
        });
    });
}

#[test]
fn slice5_ops_aot_and_static_macho_inclusion() {
    // Emit a single guest function containing all new Slice 5 ops and verify that:
    //   1. Every instruction lowers to `InstructionLowering::Arm64`;
    //   2. `aot::build_image_for_test` compiles it into a single native AOT block;
    //   3. `emit_macho_object_from_aot_bytes` emits clean static Mach-O `.aot.o` for both
    //      macOS and iOS with `skipped_reloc_blocks == 0` (zero runtime relocations!).
    let mut code_buf = vec![0x90u8; 4096].into_boxed_slice();
    let base = code_buf.as_ptr() as u64;
    let entry_ip = base + 0x100;

    let mut a = CodeAssembler::new(64).unwrap();
    a.gf2p8mulb(xmm0, xmm1).unwrap();
    a.vgf2p8affineqb(ymm0, ymm1, ymm2, 0x5A).unwrap();
    a.vgf2p8affineinvqb(ymm0, ymm1, ymm2, 0x63).unwrap();
    a.vpdpbusd(ymm0, ymm1, ymm2).unwrap();
    a.vpdpbusds(ymm0, ymm1, ymm2).unwrap();
    a.vpdpwssd(ymm0, ymm1, ymm2).unwrap();
    a.vpdpwssds(ymm0, ymm1, ymm2).unwrap();
    a.vaesenc(ymm0, ymm1, ymm2).unwrap();
    a.vaesenclast(ymm0, ymm1, ymm2).unwrap();
    a.vaesdec(ymm0, ymm1, ymm2).unwrap();
    a.vaesdeclast(ymm0, ymm1, ymm2).unwrap();
    a.vpclmulqdq(ymm0, ymm1, ymm2, 0x11).unwrap();
    a.serialize().unwrap();
    a.rdrand(rax).unwrap();
    a.rdseed(edx).unwrap();
    a.crc32(eax, ah).unwrap();
    a.db(&[0x0F, 0x1E, 0xC0]).unwrap(); // reservednop
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let bytes = a.assemble(entry_ip).unwrap();
    code_buf[0x100..0x100 + bytes.len()].copy_from_slice(&bytes);

    let mut dec = Decoder::with_ip(64, &bytes, entry_ip, DecoderOptions::NONE);
    while dec.can_decode() {
        let ins = dec.decode();
        assert_eq!(
            instruction_lowering(&ins),
            InstructionLowering::Arm64,
            "Slice 5 op `{ins}` must lower to Arm64"
        );
    }

    let mut bc = Box::new(block_cache::BlockCache::new());
    let img = unsafe { aot::build_image_for_test(&mut *bc, &[entry_ip]) }
        .expect("build AOT image for Slice 5 ops");
    assert_eq!(img.blocks.len(), 1, "entire Slice 5 sequence must compile as 1 native AOT block");
    let key = aot::AotKey {
        image_hash: [0x51CE_5A07_1111_2222, 0x3333_4444_5555_6666],
        image_base: base,
        image_size: code_buf.len() as u64,
        codegen_hash: aot::codegen_hash(),
        knobs: jit::aot_knob_bits(),
    };
    let aot_bytes = aot::encode_for_test("slice5_isa.dll", &key, &img);
    for plat in [MachoPlatform::MacOs, MachoPlatform::Ios] {
        let (obj, rep) = emit_macho_object_from_aot_bytes(&aot_bytes, plat)
            .unwrap_or_else(|e| panic!("emit_macho_object_from_aot_bytes({plat}) failed: {e}"));
        assert_eq!(rep.emitted_blocks, 1);
        assert_eq!(rep.skipped_reloc_blocks, 0, "{plat}: Slice 5 ops must emit zero skipped reloc blocks");
        assert!(!obj.is_empty());
    }
    drop(code_buf);
}

#[test]
fn xop_vprotd_vprotq_known_answers_and_4tier_difftest() {
    // Buffer layout (256 bytes):
    //   0x00..0x10: dwords = [0x0123_4567, 0x89AB_CDEF, 0xF00D_CAFE, 0x8000_0001]
    //   0x10..0x20: dwords variable counts = [7, -1 (0xFF), -32 (0xE0), -128 (0x80)]
    //   0x20..0x30: qwords = [0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210]
    //   0x30..0x40: qwords variable counts = [13, -5 (0xFB)]
    //   0x40..0x60: sentinel YMM (non-zero upper 128b)
    //   0x60..0x80: out0 = vprotd imm8=7 RR (full YMM stored -> upper 128b MUST be 0)
    //   0x80..0x90: out1 = vprotd imm8=0 RM
    //   0x90..0xA0: out2 = vprotq imm8=19 RR
    //   0xA0..0xB0: out3 = vprotq imm8=63 RM
    //   0xB0..0xC0: out4 = vprotd var RR
    //   0xC0..0xD0: out5 = vprotd var RM (mem op1)
    //   0xD0..0xE0: out6 = vprotq var RM (mem op2)
    //   0xE0..0xE8: flags_before, 0xE8..0xF0: flags_after
    let mut init = vec![0u8; 256];
    let d0: [u32; 4] = [0x0123_4567, 0x89AB_CDEF, 0xF00D_CAFE, 0x8000_0001];
    let dc: [u32; 4] = [7, 0x0000_00FF, 0x1234_56E0, 0xFFFF_FF80];
    let q0: [u64; 2] = [0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210];
    let qc: [u64; 2] = [13, 0xDEAD_BEEF_CAFE_00FB];
    for i in 0..4 {
        init[i * 4..i * 4 + 4].copy_from_slice(&d0[i].to_le_bytes());
        init[0x10 + i * 4..0x10 + i * 4 + 4].copy_from_slice(&dc[i].to_le_bytes());
    }
    for i in 0..2 {
        init[0x20 + i * 8..0x20 + i * 8 + 8].copy_from_slice(&q0[i].to_le_bytes());
        init[0x30 + i * 8..0x30 + i * 8 + 8].copy_from_slice(&qc[i].to_le_bytes());
    }
    init[0x40..0x60].fill(0xAA);

    let mut a = CodeAssembler::new(64).unwrap();
    a.vmovdqu(ymm0, ptr(rcx + 0x40)).unwrap(); // dirty ymm0 upper half
    a.vmovdqu(xmm1, ptr(rcx + 0x00)).unwrap();
    a.vmovdqu(xmm2, ptr(rcx + 0x10)).unwrap();
    a.vmovdqu(xmm3, ptr(rcx + 0x20)).unwrap();
    a.vmovdqu(xmm4, ptr(rcx + 0x30)).unwrap();
    // Set distinctive RFLAGS (CF=1, SF=0, ZF=0, OF=0) and snapshot before XOP ops.
    a.mov(eax, 1).unwrap();
    a.sub(eax, 2).unwrap();
    a.pushfq().unwrap();
    a.pop(rdx).unwrap();
    a.mov(qword_ptr(rcx + 0xE0), rdx).unwrap();
    // XOP ops
    a.vprotd(xmm0, xmm1, 7).unwrap();
    a.vmovdqu(ptr(rcx + 0x60), ymm0).unwrap();
    a.vprotd(xmm5, xmmword_ptr(rcx + 0x00), 0).unwrap();
    a.vmovdqu(ptr(rcx + 0x80), xmm5).unwrap();
    a.vprotq(xmm6, xmm3, 19).unwrap();
    a.vmovdqu(ptr(rcx + 0x90), xmm6).unwrap();
    a.vprotq(xmm7, xmmword_ptr(rcx + 0x20), 63).unwrap();
    a.vmovdqu(ptr(rcx + 0xA0), xmm7).unwrap();
    a.vprotd(xmm8, xmm1, xmm2).unwrap();
    a.vmovdqu(ptr(rcx + 0xB0), xmm8).unwrap();
    a.vprotd(xmm9, xmmword_ptr(rcx + 0x00), xmm2).unwrap();
    a.vmovdqu(ptr(rcx + 0xC0), xmm9).unwrap();
    a.vprotq(xmm10, xmm3, xmmword_ptr(rcx + 0x30)).unwrap();
    a.vmovdqu(ptr(rcx + 0xD0), xmm10).unwrap();
    a.pushfq().unwrap();
    a.pop(rdx).unwrap();
    a.mov(qword_ptr(rcx + 0xE8), rdx).unwrap();
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1_4000_2000).unwrap();

    let rd32 = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap());
    let rd64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());

    run_all_tiers_equal(&code, &init, |tier, out| {
        for i in 0..4 {
            assert_eq!(rd32(out, 0x60 + i * 4), d0[i].rotate_left(7), "{tier}: vprotd imm8=7 lane {i}");
            assert_eq!(rd32(out, 0x80 + i * 4), d0[i], "{tier}: vprotd imm8=0 lane {i}");
        }
        assert_eq!(&out[0x70..0x80], &[0u8; 16], "{tier}: XOP vprotd must zero ymm_hi");
        assert_eq!(rd64(out, 0x90), q0[0].rotate_left(19), "{tier}: vprotq imm8=19 lane 0");
        assert_eq!(rd64(out, 0x98), q0[1].rotate_left(19), "{tier}: vprotq imm8=19 lane 1");
        assert_eq!(rd64(out, 0xA0), q0[0].rotate_left(63), "{tier}: vprotq imm8=63 lane 0");
        assert_eq!(rd64(out, 0xA8), q0[1].rotate_left(63), "{tier}: vprotq imm8=63 lane 1");
        let exp_dvar = [
            d0[0].rotate_left(7),
            d0[1].rotate_right(1),
            d0[2], // -32 mod 32 = 0
            d0[3], // -128 mod 32 = 0
        ];
        for i in 0..4 {
            assert_eq!(rd32(out, 0xB0 + i * 4), exp_dvar[i], "{tier}: vprotd var RR lane {i}");
            assert_eq!(rd32(out, 0xC0 + i * 4), exp_dvar[i], "{tier}: vprotd var RM lane {i}");
        }
        assert_eq!(rd64(out, 0xD0), q0[0].rotate_left(13), "{tier}: vprotq var RM lane 0");
        assert_eq!(rd64(out, 0xD8), q0[1].rotate_right(5), "{tier}: vprotq var RM lane 1");
        assert_eq!(rd64(out, 0xE0) & 0x8D5, rd64(out, 0xE8) & 0x8D5, "{tier}: XOP must preserve RFLAGS");
    });
}

#[test]
fn avx512_kmovw_and_vpmullq_known_answers_and_4tier_difftest() {
    // Buffer layout (512 bytes):
    //   0x00..0x40: A (8 × u64)
    //   0x40..0x80: B (8 × u64)
    //   0x80..0x88: bcast64 = 0x1000_0000_0000_0003
    //   0x88..0x8A: mask_mem16 = 0x005A (bits 1,3,4,6 set)
    //   0x90..0xD0: merge sentinel (8 × 0xDEAD_BEEF_CAFE_0000 + lane)
    //   0x100..0x108: kmovw r32, k result (64b store to check upper 32b zeroed)
    //   0x108..0x10A: kmovw m16, k result
    //   0x110..0x130: vpmullq xmm (128b) + verify ymm_hi zeroed (32B store)
    //   0x130..0x150: vpmullq ymm (256b) unmasked RM
    //   0x150..0x190: vpmullq zmm (512b) {k2} merge-masked + {1to8} broadcast on zmm17
    //   0x190..0x1D0: vpmullq zmm (512b) {k3}{z} zero-masked RR on zmm20
    let mut init = vec![0u8; 512];
    let va: [u64; 8] = [
        3,
        0xFFFF_FFFF_FFFF_FFFF,
        0x1234_5678_9ABC_DEF0,
        0x8000_0000_0000_0001,
        7,
        42,
        0x0000_0001_0000_0001,
        0xFEED_FACE_DEAD_BEEF,
    ];
    let vb: [u64; 8] = [
        5,
        2,
        0x0FED_CBA9_8765_4321,
        3,
        11,
        0xFFFF_FFFF_FFFF_FFFF,
        0x0000_0001_0000_0002,
        13,
    ];
    let bcast64: u64 = 0x1000_0000_0000_0003;
    let mask_m16: u16 = 0x005A; // binary 0101_1010 -> lanes 1, 3, 4, 6
    let sent: [u64; 8] = core::array::from_fn(|i| 0xDEAD_BEEF_CAFE_0000 | (i as u64));
    for i in 0..8 {
        init[i * 8..i * 8 + 8].copy_from_slice(&va[i].to_le_bytes());
        init[0x40 + i * 8..0x40 + i * 8 + 8].copy_from_slice(&vb[i].to_le_bytes());
        init[0x90 + i * 8..0x90 + i * 8 + 8].copy_from_slice(&sent[i].to_le_bytes());
    }
    init[0x80..0x88].copy_from_slice(&bcast64.to_le_bytes());
    init[0x88..0x8A].copy_from_slice(&mask_m16.to_le_bytes());

    let mut a = CodeAssembler::new(64).unwrap();
    // Exercise all 5 kmovw forms (including k0 as general opmask register and r32 zero-ext)
    a.mov(rax, 0xFFFF_FFFF_1234_A5C3u64).unwrap();
    a.kmovw(k0, eax).unwrap();
    a.kmovw(k3, k0).unwrap();
    a.mov(rax, 0xFFFF_FFFF_FFFF_FFFFu64).unwrap();
    a.kmovw(eax, k3).unwrap();
    a.mov(qword_ptr(rcx + 0x100), rax).unwrap();
    a.kmovw(k2, word_ptr(rcx + 0x88)).unwrap();
    a.kmovw(word_ptr(rcx + 0x108), k2).unwrap();
    // 128-bit vpmullq (dirty ymm0 first, verify EVEX.128 zeroes ymm_hi[0])
    a.vmovdqu64(ymm0, ptr(rcx + 0x90)).unwrap();
    a.vmovdqu64(xmm1, ptr(rcx + 0x00)).unwrap();
    a.vpmullq(xmm0, xmm1, xmmword_ptr(rcx + 0x40)).unwrap();
    a.vmovdqu64(ptr(rcx + 0x110), ymm0).unwrap();
    // 256-bit vpmullq
    a.vmovdqu64(ymm2, ptr(rcx + 0x00)).unwrap();
    a.vpmullq(ymm3, ymm2, ymmword_ptr(rcx + 0x40)).unwrap();
    a.vmovdqu64(ptr(rcx + 0x130), ymm3).unwrap();
    // 512-bit vpmullq on zmm17..19 with {k2} merge-masking and {1to8} broadcast
    a.vmovdqu64(zmm17, ptr(rcx + 0x90)).unwrap();
    a.vmovdqu64(zmm18, ptr(rcx + 0x00)).unwrap();
    a.vpmullq(zmm17.k2(), zmm18, qword_bcst(rcx + 0x80)).unwrap();
    a.vmovdqu64(ptr(rcx + 0x150), zmm17).unwrap();
    // 512-bit vpmullq on zmm20 with {k3}{z} zero-masking RR
    a.vmovdqu64(zmm20, ptr(rcx + 0x90)).unwrap();
    a.vmovdqu64(zmm19, ptr(rcx + 0x40)).unwrap();
    a.vpmullq(zmm20.k3().z(), zmm18, zmm19).unwrap();
    a.vmovdqu64(ptr(rcx + 0x190), zmm20).unwrap();
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1_4000_3000).unwrap();

    let rd16 = |b: &[u8], off: usize| u16::from_le_bytes(b[off..off + 2].try_into().unwrap());
    let rd64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());

    run_all_tiers_equal(&code, &init, |tier, out| {
        assert_eq!(rd64(out, 0x100), 0xA5C3, "{tier}: kmovw r32, k zero-extends to 64b");
        assert_eq!(rd16(out, 0x108), mask_m16, "{tier}: kmovw m16, k");
        assert_eq!(rd64(out, 0x110), va[0].wrapping_mul(vb[0]), "{tier}: vpmullq xmm lane 0");
        assert_eq!(rd64(out, 0x118), va[1].wrapping_mul(vb[1]), "{tier}: vpmullq xmm lane 1");
        assert_eq!(rd64(out, 0x120), 0, "{tier}: vpmullq xmm zeroes ymm_hi[0] lo");
        assert_eq!(rd64(out, 0x128), 0, "{tier}: vpmullq xmm zeroes ymm_hi[0] hi");
        for i in 0..4 {
            assert_eq!(rd64(out, 0x130 + i * 8), va[i].wrapping_mul(vb[i]), "{tier}: vpmullq ymm lane {i}");
        }
        for i in 0..8 {
            let exp_merge = if (mask_m16 & (1 << i)) != 0 { va[i].wrapping_mul(bcast64) } else { sent[i] };
            assert_eq!(rd64(out, 0x150 + i * 8), exp_merge, "{tier}: vpmullq zmm merge+bcst lane {i}");
            let exp_zero = if (0xA5C3u16 & (1 << i)) != 0 { va[i].wrapping_mul(vb[i]) } else { 0 };
            assert_eq!(rd64(out, 0x190 + i * 8), exp_zero, "{tier}: vpmullq zmm zero-mask lane {i}");
        }
    });
}

#[test]
fn avx512_int_lane_ops_and_fault_suppression_4tier_difftest() {
    // Buffer layout (768 bytes):
    //   0x00..0x40: D0 (16 × u32)
    //   0x40..0x80: D1 (16 × u32)
    //   0x80..0x90: B128 (4 × u32 for vbroadcasti32x4)
    //   0x90..0x94: bcast32 = 0xA5A5_5A5A
    //   0x100..0x140: out_vprold (512b)
    //   0x140..0x180: out_vpxord (512b, bcast32)
    //   0x180..0x1C0: out_vpandq (512b)
    //   0x1C0..0x200: out_vporq (512b)
    //   0x200..0x220: out_vshufi32x4_256 (imm8 = 0b11 -> lane0=src1[1], lane1=src2[1])
    //   0x220..0x260: out_vshufi32x4_512 (imm8 = 0b11_01_10_00 -> src1[0], src1[2], src2[1], src2[3])
    //   0x260..0x270: out_vextracti32x4 (lane 2 of zmm, masked store k1=0b0101)
    //   0x270..0x290: out_vextracti64x4 (half 1 of zmm)
    //   0x290..0x2D0: out_vbroadcasti32x4 (512b)
    //   0x2D0..0x2F0: out_masked_store64 (pre-filled with 0xCC, masked store k2=0b1010 -> only qwords 1,3 change!)
    //   0x2F0..0x300: out_fault_suppressed_zmm0_lo (zero-masked load from NULL with k5=0 -> must be 0, no fault!)
    let mut init = vec![0u8; 768];
    let d0: [u32; 16] = core::array::from_fn(|i| 0x1000_0001u32.wrapping_mul((i + 1) as u32));
    let d1: [u32; 16] = core::array::from_fn(|i| 0x0101_0101u32.wrapping_mul((i + 17) as u32));
    let b128: [u32; 4] = [0x1122_3344, 0x5566_7788, 0x99AA_BBCC, 0xDDEE_FF00];
    let bcast32: u32 = 0xA5A5_5A5A;
    for i in 0..16 {
        init[i * 4..i * 4 + 4].copy_from_slice(&d0[i].to_le_bytes());
        init[0x40 + i * 4..0x40 + i * 4 + 4].copy_from_slice(&d1[i].to_le_bytes());
    }
    for i in 0..4 {
        init[0x80 + i * 4..0x80 + i * 4 + 4].copy_from_slice(&b128[i].to_le_bytes());
    }
    init[0x90..0x94].copy_from_slice(&bcast32.to_le_bytes());
    init[0x260..0x270].fill(0xEE);
    init[0x2D0..0x2F0].fill(0xCC);
    init[0x2F0..0x300].fill(0x77);

    let mut a = CodeAssembler::new(64).unwrap();
    a.vmovdqa32(zmm0, ptr(rcx + 0x00)).unwrap();
    a.vmovdqa64(zmm1, ptr(rcx + 0x40)).unwrap();
    // vprold 512b
    a.vprold(zmm2, zmm0, 11).unwrap();
    a.vmovdqu32(ptr(rcx + 0x100), zmm2).unwrap();
    // vpxord 512b with {1to16} broadcast
    a.vpxord(zmm3, zmm0, dword_bcst(rcx + 0x90)).unwrap();
    a.vmovdqu32(ptr(rcx + 0x140), zmm3).unwrap();
    // vpandq / vporq 512b
    a.vpandq(zmm4, zmm0, zmm1).unwrap();
    a.vmovdqu64(ptr(rcx + 0x180), zmm4).unwrap();
    a.vporq(zmm5, zmm0, zmm1).unwrap();
    a.vmovdqu64(ptr(rcx + 0x1C0), zmm5).unwrap();
    // vshufi32x4 256b (imm8 = 0b11 -> lane0=src1[1], lane1=src2[1]) and 512b
    a.vshufi32x4(ymm6, ymm0, ymm1, 0b11).unwrap();
    a.vmovdqu32(ptr(rcx + 0x200), ymm6).unwrap();
    a.vshufi32x4(zmm7, zmm0, zmm1, 0b11_01_10_00).unwrap();
    a.vmovdqu32(ptr(rcx + 0x220), zmm7).unwrap();
    // vextracti32x4 masked store {k1} (k1 = 0b0101)
    a.mov(eax, 0b0101).unwrap();
    a.kmovw(k1, eax).unwrap();
    a.vextracti32x4(xmmword_ptr(rcx + 0x260).k1(), zmm0, 2).unwrap();
    // vextracti64x4 half 1
    a.vextracti64x4(ymmword_ptr(rcx + 0x270), zmm0, 1).unwrap();
    // vbroadcasti32x4 512b
    a.vbroadcasti32x4(zmm16, xmmword_ptr(rcx + 0x80)).unwrap();
    a.vmovdqa32(ptr(rcx + 0x290), zmm16).unwrap();
    // vmovdqu64 masked store {k2} (k2 = 0b1010 -> qwords 1 and 3 only)
    a.mov(eax, 0b1010).unwrap();
    a.kmovw(k2, eax).unwrap();
    a.vmovdqu64(ymmword_ptr(rcx + 0x2D0).k2(), ymm0).unwrap();
    // Fault suppression: k5 = 0 -> load & store at NULL (rax = 0) must NOT fault!
    a.xor(eax, eax).unwrap();
    a.kmovw(k5, eax).unwrap();
    a.vmovdqu32(zmm22.k5().z(), zmmword_ptr(rax)).unwrap();
    a.vmovdqu64(zmmword_ptr(rax).k5(), zmm0).unwrap();
    a.vextracti32x4(xmmword_ptr(rcx + 0x2F0), zmm22, 0).unwrap();
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1_4000_4000).unwrap();

    let rd32 = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap());
    let rd64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());

    run_all_tiers_equal(&code, &init, |tier, out| {
        for i in 0..16 {
            assert_eq!(rd32(out, 0x100 + i * 4), d0[i].rotate_left(11), "{tier}: vprold lane {i}");
            assert_eq!(rd32(out, 0x140 + i * 4), d0[i] ^ bcast32, "{tier}: vpxord bcst lane {i}");
            assert_eq!(rd32(out, 0x180 + i * 4), d0[i] & d1[i], "{tier}: vpandq dword {i}");
            assert_eq!(rd32(out, 0x1C0 + i * 4), d0[i] | d1[i], "{tier}: vporq dword {i}");
            assert_eq!(rd32(out, 0x290 + i * 4), b128[i & 3], "{tier}: vbroadcasti32x4 lane {i}");
        }
        // vshufi32x4 256b: [d0[4..8], d1[4..8]]
        for j in 0..4 {
            assert_eq!(rd32(out, 0x200 + j * 4), d0[4 + j], "{tier}: vshufi32x4 256 lo {j}");
            assert_eq!(rd32(out, 0x210 + j * 4), d1[4 + j], "{tier}: vshufi32x4 256 hi {j}");
        }
        // vshufi32x4 512b: [d0[0..4], d0[8..12], d1[4..8], d1[12..16]]
        for j in 0..4 {
            assert_eq!(rd32(out, 0x220 + j * 4), d0[j], "{tier}: vshufi32x4 512 c0 {j}");
            assert_eq!(rd32(out, 0x230 + j * 4), d0[8 + j], "{tier}: vshufi32x4 512 c1 {j}");
            assert_eq!(rd32(out, 0x240 + j * 4), d1[4 + j], "{tier}: vshufi32x4 512 c2 {j}");
            assert_eq!(rd32(out, 0x250 + j * 4), d1[12 + j], "{tier}: vshufi32x4 512 c3 {j}");
        }
        // vextracti32x4 lane 2 with k1=0b0101 (dwords 0 and 2 written, 1 and 3 keep 0xEEEEEEEE)
        assert_eq!(rd32(out, 0x260), d0[8], "{tier}: vextracti32x4 masked lane 0");
        assert_eq!(rd32(out, 0x264), 0xEEEE_EEEE, "{tier}: vextracti32x4 masked lane 1 preserved");
        assert_eq!(rd32(out, 0x268), d0[10], "{tier}: vextracti32x4 masked lane 2");
        assert_eq!(rd32(out, 0x26C), 0xEEEE_EEEE, "{tier}: vextracti32x4 masked lane 3 preserved");
        // vextracti64x4 half 1 = d0[8..16]
        for j in 0..8 {
            assert_eq!(rd32(out, 0x270 + j * 4), d0[8 + j], "{tier}: vextracti64x4 dword {j}");
        }
        // vmovdqu64 masked store k2=0b1010
        assert_eq!(rd64(out, 0x2D0), 0xCCCC_CCCC_CCCC_CCCC, "{tier}: masked store q0 untouched");
        assert_eq!(rd64(out, 0x2D8), (d0[2] as u64) | ((d0[3] as u64) << 32), "{tier}: masked store q1 written");
        assert_eq!(rd64(out, 0x2E0), 0xCCCC_CCCC_CCCC_CCCC, "{tier}: masked store q2 untouched");
        assert_eq!(rd64(out, 0x2E8), (d0[6] as u64) | ((d0[7] as u64) << 32), "{tier}: masked store q3 written");
        // Fault-suppressed zero-masked load from NULL
        assert_eq!(&out[0x2F0..0x300], &[0u8; 16], "{tier}: zero-masked NULL load zeroes dst without fault");
    });
}

#[test]
fn xop_avx512_aot_and_static_macho_inclusion() {
    let mut code_buf = vec![0x90u8; 4096].into_boxed_slice();
    let base = code_buf.as_ptr() as u64;
    let entry_ip = base + 0x100;

    let mut a = CodeAssembler::new(64).unwrap();
    a.kmovw(k1, eax).unwrap();
    a.kmovw(k2, k1).unwrap();
    a.kmovw(edx, k2).unwrap();
    a.vprotd(xmm0, xmm1, 5).unwrap();
    a.vprotq(xmm2, xmm3, 13).unwrap();
    a.vprotd(xmm4, xmm5, xmm6).unwrap();
    a.vprotq(xmm7, xmm8, xmm9).unwrap();
    a.vpmullq(ymm0, ymm1, ymm2).unwrap();
    a.vpmullq(zmm16.k1().z(), zmm17, zmm18).unwrap();
    a.vprold(zmm0, zmm1, 7).unwrap();
    a.vpxord(zmm2, zmm0, zmm1).unwrap();
    a.vpandq(zmm3, zmm0, zmm1).unwrap();
    a.vporq(zmm4, zmm0, zmm1).unwrap();
    a.vmovdqa32(zmm5, zmm0).unwrap();
    a.vmovdqu32(zmm6, zmm1).unwrap();
    a.vmovdqa64(zmm7, zmm2).unwrap();
    a.vmovdqu64(zmm8.k2(), zmm3).unwrap();
    a.vshufi32x4(zmm9, zmm0, zmm1, 0xE4).unwrap();
    a.vextracti32x4(xmm10, zmm9, 2).unwrap();
    a.vextracti64x4(ymm11, zmm9, 1).unwrap();
    a.vbroadcasti32x4(zmm12, xmmword_ptr(rcx)).unwrap();
    a.vpaddq(zmm16, zmm17, zmm18).unwrap();
    a.vpaddd(zmm16, zmm17, zmm18).unwrap();
    a.vpmuludq(zmm16, zmm17, zmm18).unwrap();
    a.vpsrlq(zmm16, zmm17, 5).unwrap();
    a.vpsllq(zmm16, zmm17, 3).unwrap();
    a.vpslld(zmm16, zmm17, 7).unwrap();
    a.vpsrld(zmm16, zmm17, 7).unwrap();
    a.vpsrlvq(zmm16, zmm17, zmm18).unwrap();
    a.vpsllvq(zmm16, zmm17, zmm18).unwrap();
    a.vpsrldq(zmm16, zmm17, 4).unwrap();
    a.vpshufd(zmm16, zmm17, 0xB1).unwrap();
    a.vpermq(zmm16, zmm17, 0x4E).unwrap();
    a.vpermd(zmm16, zmm17, zmm18).unwrap();
    a.vpunpcklqdq(zmm16, zmm17, zmm18).unwrap();
    a.vpunpckhqdq(zmm16, zmm17, zmm18).unwrap();
    a.vpunpckldq(zmm16, zmm17, zmm18).unwrap();
    a.vpunpckhdq(zmm16, zmm17, zmm18).unwrap();
    a.vpbroadcastq(zmm16, rax).unwrap();
    a.vpbroadcastd(zmm17, eax).unwrap();
    a.evex().vmovq(xmm18, rax).unwrap();
    a.evex().vmovq(rdx, xmm18).unwrap();
    a.vpxorq(zmm16, zmm17, zmm18).unwrap();
    a.vpminsq(zmm16, zmm17, zmm18).unwrap();
    a.vpmadd52luq(zmm16, zmm17, zmm18).unwrap();
    a.vpmadd52huq(zmm16, zmm17, zmm18).unwrap();
    a.vshufi64x2(zmm16, zmm17, zmm18, 0xE4).unwrap();
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let bytes = a.assemble(entry_ip).unwrap();
    code_buf[0x100..0x100 + bytes.len()].copy_from_slice(&bytes);

    let mut dec = Decoder::with_ip(64, &bytes, entry_ip, DecoderOptions::NONE);
    while dec.can_decode() {
        let ins = dec.decode();
        assert_eq!(
            instruction_lowering(&ins),
            InstructionLowering::Arm64,
            "XOP/AVX-512 op `{ins}` must lower to Arm64"
        );
    }

    let mut bc = Box::new(block_cache::BlockCache::new());
    let img = unsafe { aot::build_image_for_test(&mut *bc, &[entry_ip]) }
        .expect("build AOT image for XOP/AVX-512 ops");
    assert_eq!(img.blocks.len(), 1, "entire XOP/AVX-512 sequence must compile as 1 native AOT block");
    let key = aot::AotKey {
        image_hash: [0xA512_512A_1111_2222, 0x3333_4444_5555_6666],
        image_base: base,
        image_size: code_buf.len() as u64,
        codegen_hash: aot::codegen_hash(),
        knobs: jit::aot_knob_bits(),
    };
    let aot_bytes = aot::encode_for_test("xop_avx512.dll", &key, &img);
    for plat in [MachoPlatform::MacOs, MachoPlatform::Ios] {
        let (obj, rep) = emit_macho_object_from_aot_bytes(&aot_bytes, plat)
            .unwrap_or_else(|e| panic!("emit_macho_object_from_aot_bytes({plat}) failed: {e}"));
        assert_eq!(rep.emitted_blocks, 1);
        assert_eq!(rep.skipped_reloc_blocks, 0, "{plat}: XOP/AVX-512 ops must emit zero skipped reloc blocks");
        assert!(!obj.is_empty());
    }
    drop(code_buf);
}

#[test]
fn avx512_shared_evex_integer_ops_4tier_difftest() {
    // Verify EVEX encodings of integer SIMD ops shared with VEX/SSE (vpaddq/d, vpmuludq,
    // vpsrlq/vpsllq/vpslld/vpsrldq imm8, vpsrlvq/vpsllvq, vpshufd, vpermq, vpermd,
    // vpunpck{l,h}{qdq,dq}, vpbroadcastq/d from GPR/XMM/mem, and EVEX vmovq GPR<->XMM16+).
    let mut init = vec![0u8; 1024];
    let q0: [u64; 8] = core::array::from_fn(|i| 0x0001_0002_0003_0004u64.wrapping_mul((i + 1) as u64));
    let q1: [u64; 8] = [1, 2, 3, 64, 5, 63, 7, 100];
    let perm_idx: [u32; 16] = core::array::from_fn(|i| (15 - i) as u32);
    for i in 0..8 {
        init[i * 8..i * 8 + 8].copy_from_slice(&q0[i].to_le_bytes());
        init[0x40 + i * 8..0x40 + i * 8 + 8].copy_from_slice(&q1[i].to_le_bytes());
    }
    for i in 0..16 {
        init[0x80 + i * 4..0x80 + i * 4 + 4].copy_from_slice(&perm_idx[i].to_le_bytes());
    }

    let mut a = CodeAssembler::new(64).unwrap();
    a.vmovdqu64(zmm16, ptr(rcx + 0x00)).unwrap();
    a.vmovdqu64(zmm17, ptr(rcx + 0x40)).unwrap();
    a.vmovdqu32(zmm18, ptr(rcx + 0x80)).unwrap();
    // 0x100: vpaddq
    a.vpaddq(zmm19, zmm16, zmm17).unwrap();
    a.vmovdqu64(ptr(rcx + 0x100), zmm19).unwrap();
    // 0x140: vpmuludq
    a.vpmuludq(zmm20, zmm16, zmm17).unwrap();
    a.vmovdqu64(ptr(rcx + 0x140), zmm20).unwrap();
    // 0x180: vpsrlvq (tests >= 64 -> 0 too!)
    a.vpsrlvq(zmm21, zmm16, zmm17).unwrap();
    a.vmovdqu64(ptr(rcx + 0x180), zmm21).unwrap();
    // 0x1C0: vpermd (reverse all 16 dwords of zmm16)
    a.vpermd(zmm22, zmm18, zmm16).unwrap();
    a.vmovdqu32(ptr(rcx + 0x1C0), zmm22).unwrap();
    // 0x200: vpermq imm8=0x1B (reverse 4 qwords inside each 256b half)
    a.vpermq(zmm23, zmm16, 0x1B).unwrap();
    a.vmovdqu64(ptr(rcx + 0x200), zmm23).unwrap();
    // 0x240: vpsrldq imm8=4
    a.vpsrldq(zmm24, zmm16, 4).unwrap();
    a.vmovdqu32(ptr(rcx + 0x240), zmm24).unwrap();
    // 0x280: vpunpcklqdq + vpunpckhqdq
    a.vpunpcklqdq(zmm25, zmm16, zmm17).unwrap();
    a.vmovdqu64(ptr(rcx + 0x280), zmm25).unwrap();
    // 0x2C0: vpbroadcastq from live GPR rax (mutated inside same block!) + EVEX vmovq xmm27, rax -> vmovq rdx, xmm27
    a.mov(rax, 0xCAFE_BABE_1234_5678u64).unwrap();
    a.vpbroadcastq(zmm26, rax).unwrap();
    a.vmovdqu64(ptr(rcx + 0x2C0), zmm26).unwrap();
    a.mov(eax, 0x89AB_CDEFu32).unwrap();
    a.vpbroadcastd(zmm28, eax).unwrap();
    a.vmovdqu32(ptr(rcx + 0x300), zmm28).unwrap();
    a.mov(rax, 0x0123_4567_89AB_CDEFu64).unwrap();
    a.evex().vmovq(xmm27, rax).unwrap();
    a.evex().vmovq(rdx, xmm27).unwrap();
    a.mov(qword_ptr(rcx + 0x340), rdx).unwrap();
    // 0x360: vpshufd imm8=0x1B + vpaddd
    a.vpshufd(zmm29, zmm16, 0x1B).unwrap();
    a.vpaddd(zmm29, zmm29, zmm17).unwrap();
    a.vmovdqu32(ptr(rcx + 0x360), zmm29).unwrap();
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1_4000_5000).unwrap();

    let rd32 = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap());
    let rd64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());

    run_all_tiers_equal(&code, &init, |tier, out| {
        for i in 0..8 {
            assert_eq!(rd64(out, 0x100 + i * 8), q0[i].wrapping_add(q1[i]), "{tier}: vpaddq[{i}]");
            assert_eq!(
                rd64(out, 0x140 + i * 8),
                (q0[i] & 0xFFFF_FFFF).wrapping_mul(q1[i] & 0xFFFF_FFFF),
                "{tier}: vpmuludq[{i}]"
            );
            let exp_srl = if q1[i] >= 64 { 0 } else { q0[i] >> q1[i] };
            assert_eq!(rd64(out, 0x180 + i * 8), exp_srl, "{tier}: vpsrlvq[{i}]");
            assert_eq!(rd64(out, 0x2C0 + i * 8), 0xCAFE_BABE_1234_5678, "{tier}: vpbroadcastq r64[{i}]");
        }
        // vpermd reversed all 16 dwords of q0
        for i in 0..16 {
            let src_i = 15 - i;
            let exp = (q0[src_i / 2] >> ((src_i & 1) * 32)) as u32;
            assert_eq!(rd32(out, 0x1C0 + i * 4), exp, "{tier}: vpermd[{i}]");
            assert_eq!(rd32(out, 0x300 + i * 4), 0x89AB_CDEF, "{tier}: vpbroadcastd r32[{i}]");
        }
        // vpermq imm8=0x1B reverses each 256-bit half
        for c in 0..2 {
            for j in 0..4 {
                assert_eq!(rd64(out, 0x200 + (4 * c + j) * 8), q0[4 * c + (3 - j)], "{tier}: vpermq[{c},{j}]");
            }
        }
        // vpunpcklqdq
        for c in 0..4 {
            assert_eq!(rd64(out, 0x280 + (2 * c) * 8), q0[2 * c], "{tier}: vpunpcklqdq lo {c}");
            assert_eq!(rd64(out, 0x280 + (2 * c + 1) * 8), q1[2 * c], "{tier}: vpunpcklqdq hi {c}");
        }
        assert_eq!(rd64(out, 0x340), 0x0123_4567_89AB_CDEF, "{tier}: EVEX vmovq xmm27<->r64");
    });
}

#[test]
fn avx512_ifma52_vpxorq_vpminsq_vshufi64x2_4tier_difftest() {
    const MASK52: u64 = (1u64 << 52) - 1;
    let mut init = vec![0u8; 512];
    let acc: [u64; 8] = core::array::from_fn(|i| 0x1000_0000_0000_0000u64.wrapping_add(i as u64 * 7));
    let a_vals: [u64; 8] = [
        0xFFFF_FFFF_FFFF_FFFF, // upper 12 bits ignored by IFMA52, negative as i64 for vpminsq
        0x000F_FFFF_FFFF_FFFF,
        0x0008_0000_0000_0001,
        123456789,
        0x8000_0000_0000_0000,
        0x7FFF_FFFF_FFFF_FFFF,
        0x0001_0000_0000_0001,
        42,
    ];
    let b_vals: [u64; 8] = [
        0x000F_FFFF_FFFF_FFFF,
        0x000F_FFFF_FFFF_FFFF,
        0x0000_0000_0000_0002,
        987654321,
        0x7FFF_FFFF_FFFF_FFFF,
        0x8000_0000_0000_0000,
        0x0001_0000_0000_0003,
        100,
    ];
    for i in 0..8 {
        init[i * 8..i * 8 + 8].copy_from_slice(&acc[i].to_le_bytes());
        init[0x40 + i * 8..0x40 + i * 8 + 8].copy_from_slice(&a_vals[i].to_le_bytes());
        init[0x80 + i * 8..0x80 + i * 8 + 8].copy_from_slice(&b_vals[i].to_le_bytes());
    }

    let mut a = CodeAssembler::new(64).unwrap();
    a.vmovdqu64(zmm16, ptr(rcx + 0x00)).unwrap();
    a.vmovdqu64(zmm17, ptr(rcx + 0x40)).unwrap();
    a.vmovdqu64(zmm18, ptr(rcx + 0x80)).unwrap();
    // 0x100: vpmadd52luq
    a.vmovdqa64(zmm19, zmm16).unwrap();
    a.vpmadd52luq(zmm19, zmm17, zmm18).unwrap();
    a.vmovdqu64(ptr(rcx + 0x100), zmm19).unwrap();
    // 0x140: vpmadd52huq
    a.vmovdqa64(zmm20, zmm16).unwrap();
    a.vpmadd52huq(zmm20, zmm17, zmm18).unwrap();
    a.vmovdqu64(ptr(rcx + 0x140), zmm20).unwrap();
    // 0x180: vpxorq + vpminsq + vshufi64x2
    a.vpxorq(zmm21, zmm17, zmm18).unwrap();
    a.vmovdqu64(ptr(rcx + 0x180), zmm21).unwrap();
    a.vpminsq(zmm22, zmm17, zmm18).unwrap();
    a.vmovdqu64(ptr(rcx + 0x1C0), zmm22).unwrap();
    a.vshufi64x2(zmm23, zmm17, zmm18, 0b11_01_10_00).unwrap();
    a.vmovdqu64(ptr(rcx + 0x1C0), zmm22).unwrap();
    a.vextracti64x4(ymm24, zmm23, 1).unwrap();
    a.vmovdqu64(ptr(rcx + 0x0C0), ymm24).unwrap();
    a.vzeroupper().unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1_4000_6000).unwrap();

    let rd64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
    run_all_tiers_equal(&code, &init, |tier, out| {
        for i in 0..8 {
            let p = u128::from(a_vals[i] & MASK52) * u128::from(b_vals[i] & MASK52);
            assert_eq!(rd64(out, 0x100 + i * 8), acc[i].wrapping_add((p as u64) & MASK52), "{tier}: vpmadd52luq[{i}]");
            assert_eq!(rd64(out, 0x140 + i * 8), acc[i].wrapping_add(((p >> 52) as u64) & MASK52), "{tier}: vpmadd52huq[{i}]");
            assert_eq!(rd64(out, 0x180 + i * 8), a_vals[i] ^ b_vals[i], "{tier}: vpxorq[{i}]");
            let exp_min = (a_vals[i] as i64).min(b_vals[i] as i64) as u64;
            assert_eq!(rd64(out, 0x1C0 + i * 8), exp_min, "{tier}: vpminsq[{i}]");
        }
        // Upper 256b half of vshufi64x2(zmm17, zmm18, 0b11_01_10_00) = [b_vals[2], b_vals[3], b_vals[6], b_vals[7]]
        assert_eq!(rd64(out, 0x0C0), b_vals[2], "{tier}: vshufi64x2 q4");
        assert_eq!(rd64(out, 0x0C8), b_vals[3], "{tier}: vshufi64x2 q5");
        assert_eq!(rd64(out, 0x0D0), b_vals[6], "{tier}: vshufi64x2 q6");
        assert_eq!(rd64(out, 0x0D8), b_vals[7], "{tier}: vshufi64x2 q7");
    });
}

/// A VEX lane store has no vector destination. Even when its FastOp leaves
/// r0 at the default zero, it must preserve all 512 bits of ZMM0. Make the
/// store the first op after a branch to exercise the prefix clearing pass.
#[test]
fn vex_lane_stores_preserve_zmm_sources_and_unrelated_registers() {
    let init: Vec<u8> = (0..0x200).map(|i| (i as u8).wrapping_mul(13).wrapping_add(3)).collect();
    for lane in [0i32, 1] {
        let mut a = CodeAssembler::new(64).unwrap();
        a.vmovdqu64(zmm0, zmmword_ptr(rcx)).unwrap();
        a.vmovdqu64(zmm9, zmmword_ptr(rcx + 64)).unwrap();
        let mut stores = a.create_label();
        a.jmp(stores).unwrap();
        a.set_label(&mut stores).unwrap();
        a.vextractf128(xmmword_ptr(rcx + 129), ymm0, lane).unwrap();
        a.vextracti128(xmmword_ptr(rcx + 145), ymm9, lane).unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 192), zmm0).unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 256), zmm9).unwrap();
        // The corresponding register destinations must still zero the upper bits.
        a.vextracti128(xmm0, ymm0, lane).unwrap();
        a.vextractf128(xmm9, ymm9, lane).unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 320), zmm0).unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 384), zmm9).unwrap();
        a.ret().unwrap();
        let code = a.assemble(0x1_4000_8800).unwrap();
        run_all_tiers_equal(&code, &init, |tier, out| {
            assert_eq!(&out[128..129], &init[128..129], "{tier}: before stores");
            assert_eq!(&out[161..192], &init[161..192], "{tier}: after stores");
            for (src, dst, reg) in [(0, 129, 320), (64, 145, 384)] {
                let first = src + 16 * lane as usize;
                let selected = &init[first..first + 16];
                assert_eq!(&out[dst..dst + 16], selected, "{tier}: lane store");
                assert_eq!(&out[192 + src..256 + src], &init[src..src + 64], "{tier}: source");
                assert_eq!(&out[reg..reg + 16], selected, "{tier}: register result");
                assert_eq!(&out[reg + 16..reg + 64], &[0; 48], "{tier}: upper clear");
            }
        });
    }
}

#[test]
fn vex_clears_zmm_hi_across_all_4_tiers_and_encoding() {
    // 1. JIT/AOT encoding verification:
    //    - Pure VEX-128 block checks `XBUD` bit 0 (`(ymm_dirty | zmm_hi_dirty) != 0`), NOT bit 1.
    //    - Pure VEX-256 block checks `XBUD` bit 1 (`zmm_hi_dirty != 0`), NOT bit 0 (zero cold
    //      branch taken in AVX2 hot loops where `ymm_dirty != 0 && zmm_hi_dirty == 0`).
    //    - Legacy SSE block emits neither `tbnz x8, #0` nor `tbnz x8, #1`.
    let is_tbnz_xbud = |w: u32, bit: u32| -> bool {
        (w & 0xFFF8_001F) == (0x3700_0008 | ((bit & 31) << 19))
    };
    let check_encoding = |label: &str, bytes: &[u8], want_bit0: bool, want_bit1: bool| {
        let code_ptr = jit_tests::arena_alloc(bytes.len() + 16, 16);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), code_ptr, bytes.len());
            std::ptr::write_bytes(code_ptr.add(bytes.len()), 0xcc, 16);
        }
        let mut bc = Box::new(block_cache::BlockCache::new());
        let words = unsafe { jit::test_translate_live_words(code_ptr as u64, &mut *bc) }
            .unwrap_or_else(|| panic!("{label}: failed to translate"));
        let has_bit0 = words.iter().any(|&w| is_tbnz_xbud(w, 0));
        let has_bit1 = words.iter().any(|&w| is_tbnz_xbud(w, 1));
        assert_eq!(has_bit0, want_bit0, "{label}: tbnz x8, #0 expectation mismatch");
        assert_eq!(has_bit1, want_bit1, "{label}: tbnz x8, #1 expectation mismatch");
    };
    {
        let mut a = CodeAssembler::new(64).unwrap();
        a.vpxor(xmm0, xmm0, xmm0).unwrap();
        a.ret().unwrap();
        check_encoding("pure VEX-128", &a.assemble(0x1000).unwrap(), true, false);

        let mut b = CodeAssembler::new(64).unwrap();
        b.vpxor(ymm0, ymm0, ymm1).unwrap();
        b.ret().unwrap();
        check_encoding("pure VEX-256", &b.assemble(0x2000).unwrap(), false, true);

        let mut c = CodeAssembler::new(64).unwrap();
        c.pxor(xmm0, xmm0).unwrap();
        c.ret().unwrap();
        check_encoding("legacy SSE", &c.assemble(0x3000).unwrap(), false, false);
    }

    // 2. End-to-end 4-tier behavioral verification (Generic == FastOp == Live JIT == Disk AOT):
    //    Buffer layout (1024 bytes):
    //      0x000..0x040: pat_full (all 64B non-zero)
    //      0x040..0x080: pat_ymm0_zmmnz ([0..16] non-zero, [16..32] == 0, [32..64] non-zero!)
    //      0x080..0x0A0: pat_v256 (32B non-zero pattern for VEX-256 writes)
    //      0x100..0x140: out0 = same-block `vmovdqu64 zmm0; vpxor xmm0,xmm0,xmm0; vmovdqu64 [dst],zmm0`
    //      0x140..0x180: out1 = cross-block `vmovdqu64 zmm1; jmp; vpxor xmm1,xmm1,xmm1; jmp; vmovdqu64`
    //      0x180..0x1C0: out2 = cross-block `ymm_hi == 0 && zmm_hi != 0` cleared by `vpxor xmm2`
    //      0x1C0..0x200: out3 = cross-block VEX-256 `vmovdqu ymm3, [pat_v256]` (pinned r < 8)
    //      0x200..0x240: out4 = cross-block VEX-256 `vpaddd ymm9, ymm3, ymm3` (unpinned r >= 8)
    //      0x240..0x280: out5 = cross-block legacy SSE `pxor xmm4, xmm4` (MUST preserve ymm_hi & zmm_hi!)
    //      0x280..0x2C0: out6 = XOP-128 `vprotd xmm5, xmm5, 3` (MUST zero ymm_hi & zmm_hi!)
    //      0x2C0..0x300: out7 = `zmm6` after cross-block `vzeroupper` (xmm6 kept, [16..64] zero)
    //      0x300..0x340: out8 = `zmm10` after cross-block `vzeroupper` (unpinned: xmm10 kept, [16..64] zero)
    //      0x340..0x380: out9 = `zmm16` after cross-block `vzeroupper` (MUST be 100% preserved!)
    //      0x380..0x3C0: out10 = `zmm7` after cross-block `vzeroall` (all 64B zero)
    //      0x3C0..0x400: out11 = `zmm17` after cross-block `vzeroall` (MUST be 100% preserved!)
    //      0x0A0..0x0B0: flags before/after `vzeroupper`
    let mut init = vec![0u8; 1024];
    for i in 0..64 {
        init[i] = (i as u8).wrapping_mul(3).wrapping_add(1);
    }
    for i in 0..16 {
        init[0x040 + i] = 0xA0 | (i as u8);
        // [0x050..0x060] intentionally stays 0 -> ymm_hi == 0!
    }
    for i in 0..32 {
        init[0x060 + i] = 0xC0 | (i as u8); // zmm_hi != 0!
        init[0x080 + i] = 0x50u8.wrapping_add(i as u8);
    }

    let mut a = CodeAssembler::new(64).unwrap();
    // Same-block Codex repro: vmovdqu64 zmm0,[src]; vpxor xmm0,xmm0,xmm0; vmovdqu64 [dst],zmm0
    a.vmovdqu64(zmm0, zmmword_ptr(rcx + 0x000)).unwrap();
    a.vpxor(xmm0, xmm0, xmm0).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x100), zmm0).unwrap();

    // Load registers before jumping across block boundaries to exercise block-entry XBUD checks.
    a.vmovdqu64(zmm1, zmmword_ptr(rcx + 0x000)).unwrap();
    a.vmovdqu64(zmm2, zmmword_ptr(rcx + 0x040)).unwrap(); // ymm_hi[2]==0, zmm_hi[2]!=0!
    a.vmovdqu64(zmm3, zmmword_ptr(rcx + 0x000)).unwrap();
    a.vmovdqu64(zmm9, zmmword_ptr(rcx + 0x000)).unwrap();
    a.vmovdqu64(zmm4, zmmword_ptr(rcx + 0x000)).unwrap();
    a.vmovdqu64(zmm5, zmmword_ptr(rcx + 0x000)).unwrap();

    // Clear zmm1 (both ymm_hi & zmm_hi dirty) in its own VEX-128 block.
    let mut b_v128_1 = a.create_label();
    a.jmp(b_v128_1).unwrap();
    a.set_label(&mut b_v128_1).unwrap();
    a.vpxor(xmm1, xmm1, xmm1).unwrap();

    // Clear zmm2 (ONLY zmm_hi[2] dirty, ymm_hi[2] == 0!) in a separate block after zeroing
    // all other ymm_hi dirty bits via vmovdqu64 -> specifically test ymm_dirty == 0, zmm_hi_dirty != 0!
    let mut b_v128_2 = a.create_label();
    a.jmp(b_v128_2).unwrap();
    a.set_label(&mut b_v128_2).unwrap();
    a.vpxor(xmm2, xmm2, xmm2).unwrap();

    // VEX-256 writes in a pure VEX-256 block (exercises `tbnz XBUD, #1`).
    let mut b_v256 = a.create_label();
    a.jmp(b_v256).unwrap();
    a.set_label(&mut b_v256).unwrap();
    a.vmovdqu(ymm3, ymmword_ptr(rcx + 0x080)).unwrap();
    a.vpaddd(ymm9, ymm3, ymm3).unwrap();

    // Legacy SSE block (must preserve BOTH ymm_hi[4] and zmm_hi[4]).
    let mut b_sse = a.create_label();
    a.jmp(b_sse).unwrap();
    a.set_label(&mut b_sse).unwrap();
    a.pxor(xmm4, xmm4).unwrap();

    // XOP-128 block (must zero BOTH ymm_hi[5] and zmm_hi[5]).
    let mut b_xop = a.create_label();
    a.jmp(b_xop).unwrap();
    a.set_label(&mut b_xop).unwrap();
    a.vprotd(xmm5, xmm5, 3).unwrap();

    // Store results of blocks 1..5.
    let mut b_store1 = a.create_label();
    a.jmp(b_store1).unwrap();
    a.set_label(&mut b_store1).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x140), zmm1).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x180), zmm2).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x1C0), zmm3).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x200), zmm9).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x240), zmm4).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x280), zmm5).unwrap();

    // Prepare zmm6 (pinned), zmm10 (unpinned), zmm16 (extended) for cross-block `vzeroupper`.
    a.vmovdqu64(zmm6, zmmword_ptr(rcx + 0x000)).unwrap();
    a.vmovdqu64(zmm10, zmmword_ptr(rcx + 0x040)).unwrap();
    a.vmovdqu64(zmm16, zmmword_ptr(rcx + 0x000)).unwrap();
    let mut b_vzu = a.create_label();
    a.jmp(b_vzu).unwrap();
    a.set_label(&mut b_vzu).unwrap();
    a.mov(eax, 1).unwrap();
    a.sub(eax, 2).unwrap(); // CF=1, SF=1, ZF=0, OF=0
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x0A0)).unwrap();
    a.vzeroupper().unwrap();
    a.pushfq().unwrap();
    a.pop(qword_ptr(rcx + 0x0A8)).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x2C0), zmm6).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x300), zmm10).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x340), zmm16).unwrap();

    // Prepare zmm7 and zmm17 for cross-block `vzeroall`.
    a.vmovdqu64(zmm7, zmmword_ptr(rcx + 0x040)).unwrap();
    a.vmovdqu64(zmm17, zmmword_ptr(rcx + 0x000)).unwrap();
    let mut b_vza = a.create_label();
    a.jmp(b_vza).unwrap();
    a.set_label(&mut b_vza).unwrap();
    a.vzeroall().unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x380), zmm7).unwrap();
    a.vmovdqu64(zmmword_ptr(rcx + 0x3C0), zmm17).unwrap();
    a.ret().unwrap();
    let code = a.assemble(0x1_4000_7000).unwrap();

    let rd64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
    run_all_tiers_equal(&code, &init, |tier, out| {
        assert_eq!(&out[0x100..0x140], &[0u8; 64], "{tier}: same-block vpxor xmm0 must zero full zmm0");
        assert_eq!(&out[0x140..0x180], &[0u8; 64], "{tier}: cross-block vpxor xmm1 must zero full zmm1");
        assert_eq!(
            &out[0x180..0x1C0],
            &[0u8; 64],
            "{tier}: vpxor xmm2 with ymm_hi==0 && zmm_hi!=0 must zero zmm_hi[2]"
        );
        // VEX-256 pinned & unpinned: lower 32B written, upper 32B zeroed.
        assert_eq!(&out[0x1C0..0x1E0], &init[0x080..0x0A0], "{tier}: vmovdqu ymm3 lo 32B");
        assert_eq!(&out[0x1E0..0x200], &[0u8; 32], "{tier}: vmovdqu ymm3 must zero zmm_hi[3]");
        for i in 0..8 {
            let v = u32::from_le_bytes(init[0x080 + i * 4..0x084 + i * 4].try_into().unwrap());
            let got = u32::from_le_bytes(out[0x200 + i * 4..0x204 + i * 4].try_into().unwrap());
            assert_eq!(got, v.wrapping_add(v), "{tier}: vpaddd ymm9 lane {i}");
        }
        assert_eq!(&out[0x220..0x240], &[0u8; 32], "{tier}: vpaddd ymm9 must zero zmm_hi[9]");
        // Legacy SSE pxor xmm4: [0..16] zeroed, [16..64] (ymm_hi + zmm_hi) preserved!
        assert_eq!(&out[0x240..0x250], &[0u8; 16], "{tier}: legacy SSE pxor xmm4 lo 16B");
        assert_eq!(&out[0x250..0x280], &init[0x010..0x040], "{tier}: legacy SSE must preserve ymm_hi + zmm_hi");
        // XOP-128 vprotd xmm5: [16..64] zeroed.
        assert_eq!(&out[0x290..0x2C0], &[0u8; 48], "{tier}: XOP vprotd must zero ymm_hi + zmm_hi");
        // vzeroupper: xmm6 & xmm10 kept, [16..64] zeroed, zmm16 intact, RFLAGS intact.
        assert_eq!(&out[0x2C0..0x2D0], &init[0x000..0x010], "{tier}: vzeroupper preserves xmm6");
        assert_eq!(&out[0x2D0..0x300], &[0u8; 48], "{tier}: vzeroupper zeros ymm_hi[6] + zmm_hi[6]");
        assert_eq!(&out[0x300..0x310], &init[0x040..0x050], "{tier}: vzeroupper preserves xmm10");
        assert_eq!(&out[0x310..0x340], &[0u8; 48], "{tier}: vzeroupper zeros ymm_hi[10] + zmm_hi[10]");
        assert_eq!(&out[0x340..0x380], &init[0x000..0x040], "{tier}: vzeroupper must preserve zmm16");
        assert_eq!(
            rd64(out, 0x0A0) & 0x8D5,
            rd64(out, 0x0A8) & 0x8D5,
            "{tier}: vzeroupper must preserve RFLAGS"
        );
        // vzeroall: zmm7 all zero, zmm17 intact.
        assert_eq!(&out[0x380..0x3C0], &[0u8; 64], "{tier}: vzeroall zeros full zmm7");
        assert_eq!(&out[0x3C0..0x400], &init[0x000..0x040], "{tier}: vzeroall must preserve zmm17");
    });

    // Also verify a standalone `ymm_dirty == 0 && zmm_hi_dirty != 0` program where NO register
    // ever has a non-zero `ymm_hi` before a cross-block VEX-128 `vpxor`, PLUS a same-block
    // mixed AVX-512 + pinned VEX-256 sequence (`x_load_256`, `x_logic_rm_256`, `x_move_256`
    // including self-move `vmovdqa ymm, ymm`, `x_fp_packed_256`, and 256-bit `vfmadd213ps`).
    let mut only_zmm = CodeAssembler::new(64).unwrap();
    only_zmm.vmovdqu64(zmm0, zmmword_ptr(rcx + 0x040)).unwrap(); // ymm_hi[0]==0, zmm_hi[0]!=0
    let mut b_clr = only_zmm.create_label();
    only_zmm.jmp(b_clr).unwrap();
    only_zmm.set_label(&mut b_clr).unwrap();
    only_zmm.vpxor(xmm0, xmm0, xmm0).unwrap();
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x100), zmm0).unwrap();

    // Same-block mixed AVX-512 + pinned VEX-256 fast paths (d < 8):
    only_zmm.vmovdqu64(zmm0, zmmword_ptr(rcx + 0x000)).unwrap();
    only_zmm.vmovdqu64(zmm1, zmmword_ptr(rcx + 0x000)).unwrap();
    only_zmm.vmovdqu64(zmm2, zmmword_ptr(rcx + 0x000)).unwrap();
    only_zmm.vmovdqu64(zmm3, zmmword_ptr(rcx + 0x000)).unwrap();
    only_zmm.vmovdqu64(zmm4, zmmword_ptr(rcx + 0x000)).unwrap();
    only_zmm.vmovdqu64(zmm5, zmmword_ptr(rcx + 0x000)).unwrap();
    only_zmm.vmovdqu(ymm0, ymmword_ptr(rcx + 0x080)).unwrap(); // x_load_256
    only_zmm.vpxor(ymm1, ymm1, ymmword_ptr(rcx + 0x080)).unwrap(); // x_logic_rm_256
    only_zmm.vmovdqa(ymm2, ymm0).unwrap(); // x_move_256 (d != s2)
    only_zmm.vmovdqa(ymm3, ymm3).unwrap(); // x_move_256 (d == s2 self-move!)
    only_zmm.vaddps(ymm4, ymm0, ymm2).unwrap(); // x_fp_packed_256
    only_zmm.vfmadd213ps(ymm5, ymm0, ymm2).unwrap(); // emit_vfma_op 256-bit
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x140), zmm0).unwrap();
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x180), zmm1).unwrap();
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x1C0), zmm2).unwrap();
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x200), zmm3).unwrap();
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x240), zmm4).unwrap();
    only_zmm.vmovdqu64(zmmword_ptr(rcx + 0x280), zmm5).unwrap();
    only_zmm.ret().unwrap();
    let only_zmm_code = only_zmm.assemble(0x1_4000_7800).unwrap();
    run_all_tiers_equal(&only_zmm_code, &init, |tier, out| {
        assert_eq!(
            &out[0x100..0x140],
            &[0u8; 64],
            "{tier}: standalone ymm_dirty==0 && zmm_hi_dirty!=0 must still clear zmm_hi[0]"
        );
        for (label, off) in [
            ("x_load_256 ymm0", 0x140usize),
            ("x_logic_rm_256 ymm1", 0x180),
            ("x_move_256 ymm2", 0x1C0),
            ("x_move_256 self ymm3", 0x200),
            ("x_fp_packed_256 ymm4", 0x240),
            ("vfma_256 ymm5", 0x280),
        ] {
            assert_eq!(
                &out[off + 32..off + 64],
                &[0u8; 32],
                "{tier}: same-block {label} must zero zmm_hi"
            );
        }
    });
}

#[test]
fn avx512_masked_perm_and_broadcast_architectural_faults_all_4_tiers() {
    use std::ffi::c_void;
    use win32_rt::unwind::{Context, ExceptionRecord, STATUS_ACCESS_VIOLATION};

    const PROT_NONE: i32 = 0;
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const MAP_PRIVATE: i32 = 0x0002;
    const MAP_ANON: i32 = 0x1000;
    const SC_PAGESIZE: i32 = 29;
    extern "C" {
        fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
        fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
        fn munmap(addr: *mut u8, len: usize) -> i32;
        fn sysconf(name: i32) -> isize;
    }

    struct GuardedPages {
        base: *mut u8,
        page_size: usize,
    }
    impl GuardedPages {
        fn new() -> Self {
            let ps = unsafe { sysconf(SC_PAGESIZE) };
            let page_size = if ps > 0 { ps as usize } else { 16384 };
            let base = unsafe {
                mmap(
                    core::ptr::null_mut(),
                    page_size * 2,
                    PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANON,
                    -1,
                    0,
                )
            };
            assert!(!base.is_null() && base as isize != -1, "mmap 2 pages failed");
            let rc = unsafe { mprotect(base.add(page_size), page_size, PROT_NONE) };
            assert_eq!(rc, 0, "mprotect guard page PROT_NONE failed");
            Self { base, page_size }
        }
        fn guard_addr(&self) -> u64 {
            unsafe { self.base.add(self.page_size) as u64 }
        }
    }
    impl Drop for GuardedPages {
        fn drop(&mut self) {
            unsafe {
                munmap(self.base, self.page_size * 2);
            }
        }
    }

    // 1. Direct `validate_active_mem` boundary checks at `(1<<47) - 4` / `(1<<47) - 8` / `0x1000`.
    let decode_meta = |bytes: &[u8]| -> u64 {
        let ins = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE).decode();
        avx512::decode_avx512_or_xop(&ins).expect("must decode as AVX-512").meta
    };
    let mut st_k1 = avx512::Avx512State::default();
    st_k1.k[1] = 0x1; // only lane 0 active
    let st_k0 = avx512::Avx512State::default(); // k1 = 0 (no active lanes)
    let hi_tail4 = (1u64 << 47) - 4;
    let hi_tail8 = (1u64 << 47) - 8;
    let hi_tail16 = (1u64 << 47) - 16;

    fn asm_one(f: impl FnOnce(&mut CodeAssembler)) -> Vec<u8> {
        let mut a = CodeAssembler::new(64).unwrap();
        f(&mut a);
        a.ret().unwrap();
        a.assemble(0x1_4000_8000).unwrap()
    }

    let code_vpermd = asm_one(|a| a.vpermd(zmm0.k1(), zmm1, zmmword_ptr(rcx)).unwrap());
    let code_vpermd_bcst = asm_one(|a| a.vpermd(zmm0.k1().z(), zmm1, dword_bcst(rcx)).unwrap());
    let code_vpshufd = asm_one(|a| a.vpshufd(zmm0.k1(), zmmword_ptr(rcx), 0x00).unwrap());
    let code_vpshufd_bcst = asm_one(|a| a.vpshufd(zmm0.k1().z(), dword_bcst(rcx), 0x00).unwrap());
    let code_vpermq = asm_one(|a| a.vpermq(zmm0.k1(), zmmword_ptr(rcx), 0x00).unwrap());
    let code_vshufi32x4 = asm_one(|a| a.vshufi32x4(zmm0.k1(), zmm1, zmmword_ptr(rcx), 0x00).unwrap());
    let code_vshufi64x2 = asm_one(|a| a.vshufi64x2(zmm0.k1(), zmm1, zmmword_ptr(rcx), 0x00).unwrap());
    let code_vpunpckldq = asm_one(|a| a.vpunpckldq(zmm0.k1(), zmm1, zmmword_ptr(rcx)).unwrap());
    let code_vpunpcklqdq = asm_one(|a| a.vpunpcklqdq(zmm0.k1(), zmm1, zmmword_ptr(rcx)).unwrap());
    let code_vbcast32x4 = asm_one(|a| a.vbroadcasti32x4(zmm0.k1().z(), xmmword_ptr(rcx)).unwrap());
    let code_vmovdqu32 = asm_one(|a| a.vmovdqu32(zmm0.k1().z(), zmmword_ptr(rcx)).unwrap());
    let code_vpaddd = asm_one(|a| a.vpaddd(zmm0.k1().z(), zmm1, zmmword_ptr(rcx)).unwrap());

    // Type E4NF: NO fault suppression even with k1=1 (lane 0 only) or k1=0!
    for (name, bytes, tail) in [
        ("vpermd", &code_vpermd, hi_tail4),
        ("vpshufd", &code_vpshufd, hi_tail4),
        ("vpermq", &code_vpermq, hi_tail8),
        ("vshufi32x4", &code_vshufi32x4, hi_tail4),
        ("vshufi64x2", &code_vshufi64x2, hi_tail8),
        ("vpunpckldq", &code_vpunpckldq, hi_tail4),
        ("vpunpcklqdq", &code_vpunpcklqdq, hi_tail8),
    ] {
        let meta = decode_meta(bytes);
        assert!(!avx512::validate_active_mem(&st_k1, meta, tail), "{name} (k1=1) must reject straddling 2^47");
        assert!(!avx512::validate_active_mem(&st_k0, meta, tail), "{name} (k1=0) must reject straddling 2^47");
        assert!(!avx512::validate_active_mem(&st_k0, meta, 0x1000), "{name} (k1=0) must reject NULL page");
    }
    // Type E4NF broadcast `{1to16}` reads 4 bytes unconditionally (fits at hi_tail4, rejects 0x1000 even with k1=0).
    for (name, bytes) in [("vpermd bcst", &code_vpermd_bcst), ("vpshufd bcst", &code_vpshufd_bcst)] {
        let meta = decode_meta(bytes);
        assert!(avx512::validate_active_mem(&st_k1, meta, hi_tail4), "{name} fits 4B at hi_tail4");
        assert!(!avx512::validate_active_mem(&st_k0, meta, 0x1000), "{name} (k1=0) still rejects 0x1000");
    }
    // Type E6 (`vbroadcasti32x4`): full 16B when active != 0, suppressed when active == 0.
    let meta_bcast = decode_meta(&code_vbcast32x4);
    assert!(!avx512::validate_active_mem(&st_k1, meta_bcast, hi_tail4), "vbroadcasti32x4 (k1=1) needs 16B");
    assert!(avx512::validate_active_mem(&st_k1, meta_bcast, hi_tail16), "vbroadcasti32x4 (k1=1) fits 16B");
    assert!(avx512::validate_active_mem(&st_k0, meta_bcast, hi_tail4), "vbroadcasti32x4 (k1=0) suppresses fault");
    assert!(avx512::validate_active_mem(&st_k0, meta_bcast, 0x1000), "vbroadcasti32x4 (k1=0) suppresses NULL");
    // Type E4 element-wise (`vmovdqu32`, `vpaddd`): per-element fault suppression.
    for (name, bytes) in [("vmovdqu32", &code_vmovdqu32), ("vpaddd", &code_vpaddd)] {
        let meta = decode_meta(bytes);
        assert!(avx512::validate_active_mem(&st_k1, meta, hi_tail4), "{name} (k1=1) accesses only lane 0");
        let mut st_k2 = avx512::Avx512State::default();
        st_k2.k[1] = 0x2; // lane 1 sits at 2^47 (out-of-range)
        assert!(!avx512::validate_active_mem(&st_k2, meta, hi_tail4), "{name} (k1=2) must reject lane 1");
    }

    // 2. Real OS guard-page (`[RW page | PROT_NONE guard page]`) fault behavior across all 4 tiers
    //    (Generic, FastOp, Live JIT, Disk AOT).
    let gp = GuardedPages::new();
    let guard = gp.guard_addr();
    let tail4 = guard - 4;
    let tail8 = guard - 8;
    let tail16 = guard - 16;
    unsafe {
        core::ptr::write_unaligned(tail16 as *mut u32, 0x1111_1111);
        core::ptr::write_unaligned((tail16 + 4) as *mut u32, 0x2222_2222);
        core::ptr::write_unaligned((tail16 + 8) as *mut u32, 0x3333_3333);
        core::ptr::write_unaligned((tail16 + 12) as *mut u32, 0xCAFE_BABE);
    }

    let mut jc = Box::new(jit::JitCache::new());
    let mut bc = Box::new(block_cache::BlockCache::new());
    let mut run_guard_case = |label: &str, bytes: &[u8], mem_addr: u64, k1_val: u64, expect_fault: bool| {
        let code_ptr = jit_tests::arena_alloc(bytes.len() + 16, 16);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), code_ptr, bytes.len());
            std::ptr::write_bytes(code_ptr.add(bytes.len()), 0xcc, 16);
        }
        let ip = code_ptr as u64;
        let ins = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE).decode();
        let fop = fast::lower(&ins);
        assert_eq!(fop.kind, fast::K_AVX512, "{label}: must lower to K_AVX512");
        let jit_code = unsafe { jc.compile_single_for_verify(ip, &mut *bc) }
            .unwrap_or_else(|| panic!("{label}: failed to JIT compile"));
        let aot_batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }
            .unwrap_or_else(|| panic!("{label}: failed to AOT compile"));
        let (aot_enter, aot_entry) = aot_batch.block_entry(ip).expect("AOT block entry");

        let stack = jit_tests::arena_alloc(4096, 16);
        let guest_sp = stack as u64 + 4088;
        let mut baseline_zmm0: Option<[u128; 4]> = None;

        for tier in ["generic", "FastOp", "JIT", "disk AOT"] {
            let mut cpu = Cpu::new_zeroed();
            unsafe { (guest_sp as *mut u64).write(RET_SENTINEL) };
            cpu.gpr[4] = guest_sp;
            cpu.gpr[1] = mem_addr; // rcx = memory operand address
            cpu.rip = ip;
            // zmm1 = 0 (so vpermd selects index 0 for every lane; vpaddd adds 0)
            // zmm0 = non-zero merge sentinel
            cpu.xmm[0] = 0x5555_5555_5555_5555_5555_5555_5555_5555u128;
            let mut init_st = avx512::Avx512State::default();
            init_st.k[1] = k1_val;
            avx512::avx512_restore(init_st);

            let res = unsafe {
                verify::run_guarded(|| match tier {
                    "generic" => {
                        assert!(avx512::exec_avx512_or_xop_generic(&mut cpu, &ins));
                    }
                    "FastOp" => {
                        fast::exec(&mut cpu, &fop);
                    }
                    "JIT" => {
                        let (ex, _) = jc.run_code_for_verify(&mut cpu, &mut *bc, None, jit_code, 64);
                        assert_ne!(ex, jit::EXIT_SIDE, "{label} ({tier}): valid in-range addr must not side-exit");
                    }
                    "disk AOT" => {
                        let (ex, _) = jc.run_code_for_verify(&mut cpu, &mut *bc, Some(aot_enter), aot_entry, 64);
                        assert_ne!(ex, jit::EXIT_SIDE, "{label} ({tier}): valid in-range addr must not side-exit");
                    }
                    _ => unreachable!(),
                })
            };

            if expect_fault {
                let err = res.expect_err(&format!("{label} ({tier}): expected architectural guard-page fault"));
                assert!(
                    err.0 == 10 || err.0 == 11,
                    "{label} ({tier}): expected SIGBUS(10)/SIGSEGV(11), got sig={}",
                    err.0
                );
                assert_eq!(
                    err.1 as u64, guard,
                    "{label} ({tier}): fault must hit guard page {guard:#x}, got {:#x}",
                    err.1
                );
            } else {
                res.unwrap_or_else(|(sig, addr)| {
                    panic!("{label} ({tier}): unexpected fault sig={sig} addr={addr:#x}")
                });
                let st = avx512::avx512_snapshot();
                let z0 = [cpu.xmm[0], cpu.ymm_hi[0], st.zmm_hi[0][0], st.zmm_hi[0][1]];
                if let Some(base) = baseline_zmm0 {
                    assert_eq!(z0, base, "{label} ({tier}): diverged from generic");
                } else {
                    baseline_zmm0 = Some(z0);
                }
            }
        }
    };

    // Exact Codex repros + every Type E4NF masked perm/shuffle/unpack & Type E6 broadcast:
    run_guard_case("vpermd k1=1 idx=0 @ tail4", &code_vpermd, tail4, 0x1, true);
    run_guard_case("vpermd k1=0 idx=0 @ tail4", &code_vpermd, tail4, 0x0, true);
    run_guard_case("vpshufd k1=1 @ tail4", &code_vpshufd, tail4, 0x1, true);
    run_guard_case("vpermq k1=1 @ tail8", &code_vpermq, tail8, 0x1, true);
    run_guard_case("vshufi32x4 k1=1 @ tail4", &code_vshufi32x4, tail4, 0x1, true);
    run_guard_case("vshufi64x2 k1=1 @ tail8", &code_vshufi64x2, tail8, 0x1, true);
    run_guard_case("vpunpckldq k1=1 @ tail4", &code_vpunpckldq, tail4, 0x1, true);
    run_guard_case("vpunpcklqdq k1=1 @ tail8", &code_vpunpcklqdq, tail8, 0x1, true);
    run_guard_case("vbroadcasti32x4 k1=1 @ tail4", &code_vbcast32x4, tail4, 0x1, true);

    // Fault-suppressed / scalar-broadcast cases that MUST NOT fault at the guard boundary:
    run_guard_case("vmovdqu32 k1=1 @ tail4", &code_vmovdqu32, tail4, 0x1, false);
    run_guard_case("vpaddd k1=1 @ tail4", &code_vpaddd, tail4, 0x1, false);
    run_guard_case("vpermd bcst k1=1 @ tail4", &code_vpermd_bcst, tail4, 0x1, false);
    run_guard_case("vpshufd bcst k1=1 @ tail4", &code_vpshufd_bcst, tail4, 0x1, false);
    run_guard_case("vbroadcasti32x4 k1=0 @ tail4", &code_vbcast32x4, tail4, 0x0, false);
    run_guard_case("vbroadcasti32x4 k1=1 @ tail16", &code_vbcast32x4, tail16, 0x1, false);

    // 3. Invalid-range (`0x1000`) fault behavior with `k1 = 0` across all 4 tiers:
    //    - Generic & FastOp (precise faults): `vpermd` and `vpshufd` (`Type E4NF`) MUST deliver
    //      `STATUS_ACCESS_VIOLATION` (`addr = 0x1000`) to Guest VEH even with `k1 = 0`;
    //      `vbroadcasti32x4` (`Type E6`) and `vmovdqu32` (`Type E4`) MUST suppress the fault.
    //    - Live JIT & Disk AOT: `vpermd` and `vpshufd` (`k1 = 0`, `addr = 0x1000`) MUST return
    //      `EXIT_SIDE` at the exact faulting instruction IP (so the interpreter delivers
    //      `FAULT_PENDING == Some((0x1000, false))`); `vbroadcasti32x4` and `vmovdqu32` MUST
    //      complete cleanly (`ex != EXIT_SIDE`, `cpu.rip == RET_SENTINEL`) without faulting.
    const TAG: u64 = 0xA512_F407;
    unsafe extern "win64" fn veh_catch_e4nf(p: *mut [*mut c_void; 2]) -> i32 {
        let rec = &*((*p)[0] as *const ExceptionRecord);
        let ctx = &mut *((*p)[1] as *mut Context);
        if rec.code != STATUS_ACCESS_VIOLATION || ctx.gpr[14] != TAG {
            return 0;
        }
        ctx.gpr[13] = rec.information[1]; // record faulting address in r13 (non-volatile)
        ctx.rip = ctx.gpr[15]; // resume at epilogue in r15 (non-volatile)
        -1
    }
    let handler = unsafe { win32_rt::unwind::AddVectoredExceptionHandler(1, veh_catch_e4nf) };
    set_precise_faults_local(true);
    let init = vec![0u8; 64];
    for (case_idx, expect_addr) in [(0usize, 0x1000u64), (1, 0x1000), (2, 0), (3, 0)] {
        let mut a = CodeAssembler::new(64).unwrap();
        let mut epilogue = a.create_label();
        a.push(r12).unwrap();
        a.push(r13).unwrap();
        a.push(r14).unwrap();
        a.push(r15).unwrap();
        a.mov(r12, rcx).unwrap();
        a.xor(r13d, r13d).unwrap();
        a.mov(r14, TAG as i64).unwrap();
        a.lea(r15, ptr(epilogue)).unwrap();
        a.xor(eax, eax).unwrap();
        a.kmovw(k1, eax).unwrap(); // k1 = 0
        a.mov(rax, 0x1000u64).unwrap();
        match case_idx {
            0 => a.vpermd(zmm0.k1(), zmm1, zmmword_ptr(rax)).unwrap(),
            1 => a.vpshufd(zmm0.k1(), zmmword_ptr(rax), 0).unwrap(),
            2 => a.vbroadcasti32x4(zmm0.k1().z(), xmmword_ptr(rax)).unwrap(),
            _ => a.vmovdqu32(zmm0.k1().z(), zmmword_ptr(rax)).unwrap(),
        }
        a.set_label(&mut epilogue).unwrap();
        a.mov(qword_ptr(r12), r13).unwrap();
        a.vzeroupper().unwrap();
        a.pop(r15).unwrap();
        a.pop(r14).unwrap();
        a.pop(r13).unwrap();
        a.pop(r12).unwrap();
        a.ret().unwrap();
        let code = a.assemble(0x1_4000_9000).unwrap();
        for (tier, fast) in [("generic", false), ("FastOp", true)] {
            let code_ptr = jit_tests::arena_alloc(code.len() + 16, 16);
            let data = jit_tests::arena_alloc(init.len(), 64);
            unsafe {
                std::ptr::copy_nonoverlapping(code.as_ptr(), code_ptr, code.len());
                std::ptr::write_bytes(code_ptr.add(code.len()), 0xcc, 16);
                std::ptr::copy_nonoverlapping(init.as_ptr(), data, init.len());
            }
            let fast_off = TEST_FAST_OFF.with(|s| s.replace(!fast));
            jit::force(2);
            avx512::avx512_reset();
            unsafe {
                emu_run_full(code_ptr as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
            }
            jit::force(0);
            TEST_FAST_OFF.with(|s| s.set(fast_off));
            let out = unsafe { std::slice::from_raw_parts(data, init.len()) };
            let got = u64::from_le_bytes(out[0..8].try_into().unwrap());
            assert_eq!(got, expect_addr, "VEH case {case_idx} ({tier}): expected fault addr {expect_addr:#x}");
        }
    }
    // Live JIT & Disk AOT side-exit verification at `addr = 0x1000` with `k1 = 0`:
    for (name, bytes, expect_side_exit) in [
        ("vpermd k1=0 @ 0x1000", &code_vpermd, true),
        ("vpshufd k1=0 @ 0x1000", &code_vpshufd, true),
        ("vbroadcasti32x4 k1=0 @ 0x1000", &code_vbcast32x4, false),
        ("vmovdqu32 k1=0 @ 0x1000", &code_vmovdqu32, false),
    ] {
        let code_ptr = jit_tests::arena_alloc(bytes.len() + 16, 16);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), code_ptr, bytes.len());
            std::ptr::write_bytes(code_ptr.add(bytes.len()), 0xcc, 16);
        }
        let ip = code_ptr as u64;
        let ins = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE).decode();
        let fop = fast::lower(&ins);
        let jit_code = unsafe { jc.compile_single_for_verify(ip, &mut *bc) }.expect("JIT compile");
        let aot_batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }.expect("AOT compile");
        let (aot_enter, aot_entry) = aot_batch.block_entry(ip).expect("AOT block entry");
        let stack = jit_tests::arena_alloc(4096, 16);
        let guest_sp = stack as u64 + 4088;

        for (tier, enter_opt, entry) in [("JIT", None, jit_code), ("disk AOT", Some(aot_enter), aot_entry)] {
            let mut cpu = Cpu::new_zeroed();
            unsafe { (guest_sp as *mut u64).write(RET_SENTINEL) };
            cpu.gpr[4] = guest_sp;
            cpu.gpr[1] = 0x1000;
            cpu.rip = ip;
            avx512::avx512_reset(); // k1 = 0
            FAULT_PENDING.with(|p| p.set(None));
            let (ex, _) = unsafe { jc.run_code_for_verify(&mut cpu, &mut *bc, enter_opt, entry, 64) };
            if expect_side_exit {
                assert_eq!(ex, jit::EXIT_SIDE, "{name} ({tier}): E4NF invalid addr must side-exit");
                assert_eq!(cpu.rip, ip, "{name} ({tier}): side-exit RIP must point at faulting op");
                unsafe { fast::exec(&mut cpu, &fop) };
                assert_eq!(
                    FAULT_PENDING.with(|p| p.take()),
                    Some((0x1000, false)),
                    "{name} ({tier}): side-exited op must report FAULT_PENDING at 0x1000"
                );
            } else {
                assert_ne!(ex, jit::EXIT_SIDE, "{name} ({tier}): fault-suppressed k1=0 must not side-exit");
                assert_eq!(cpu.rip, RET_SENTINEL, "{name} ({tier}): must complete and return cleanly");
            }
        }
    }
    set_precise_faults_local(false);
    unsafe {
        win32_rt::unwind::RemoveVectoredExceptionHandler(handler);
    }
}

#[test]
fn vex_zmm_hi_preserved_on_earlier_side_exit_across_jit_and_aot() {
    // Regression test: with `PORT_JIT_HW_RANGE=0` (default in unit tests), block-entry ZMM
    // clearing must NEVER be hoisted across an earlier potentially faulting / side-exiting op
    // (memory load, faulting VEX memory operand, or `#DE` `idiv`). If the earlier op takes
    // `EXIT_SIDE`, `Avx512State::zmm_hi[0]` and `Cpu::jx.zmm_hi_dirty` must remain untouched;
    // when the operand is valid, all 4 tiers complete and clear `zmm_hi[0]`.
    fn asm_case(f: impl FnOnce(&mut CodeAssembler)) -> Vec<u8> {
        let mut a = CodeAssembler::new(64).unwrap();
        f(&mut a);
        a.ret().unwrap();
        a.assemble(0x1_4000_A000).unwrap()
    }

    let cases: [(&str, Vec<u8>, u64, u64); 5] = [
        (
            "mov rax,[rdx]; vpaddq ymm0,ymm0,ymm1",
            asm_case(|a| {
                a.mov(rax, qword_ptr(rdx)).unwrap();
                a.vpaddq(ymm0, ymm0, ymm1).unwrap();
            }),
            0x1000, // bad rdx
            1,      // valid rcx
        ),
        (
            "mov rax,[rdx]; vpxor xmm0,xmm0,xmm0",
            asm_case(|a| {
                a.mov(rax, qword_ptr(rdx)).unwrap();
                a.vpxor(xmm0, xmm0, xmm0).unwrap();
            }),
            0x1000,
            1,
        ),
        (
            "vpxor ymm0,ymm0,[rdx]",
            asm_case(|a| {
                a.vpxor(ymm0, ymm0, ymmword_ptr(rdx)).unwrap();
            }),
            0x1000,
            1,
        ),
        (
            "vmovdqu xmm0,[rdx]",
            asm_case(|a| {
                a.vmovdqu(xmm0, xmmword_ptr(rdx)).unwrap();
            }),
            0x1000,
            1,
        ),
        (
            "mov [rdx],rax; vpaddq ymm0,ymm0,ymm1",
            asm_case(|a| {
                a.mov(qword_ptr(rdx), rax).unwrap();
                a.vpaddq(ymm0, ymm0, ymm1).unwrap();
            }),
            0x1000, // bad rdx (faulting store)
            1,
        ),
    ];

    let sentinel_zmm0_hi: [u128; 2] = [
        0x1122_3344_5566_7788_99AA_BBCC_DDEE_FF01,
        0xCAFE_BABE_DEAD_BEEF_0123_4567_89AB_CDEF,
    ];
    let valid_mem = jit_tests::arena_alloc(64, 32);
    unsafe {
        std::ptr::write_bytes(valid_mem, 0x33, 64);
    }
    let stack = jit_tests::arena_alloc(4096, 16);
    let guest_sp = stack as u64 + 4088;
    let mut jc = Box::new(jit::JitCache::new());
    let mut bc = Box::new(block_cache::BlockCache::new());

    // Encoding check: in `mov rax, [rdx]; vpaddq ymm0, ymm0, ymm1`, `tbnz x8, #1` must appear
    // AFTER the `cbnz` range-check branch (not hoisted before the memory access at block entry).
    {
        let bytes = &cases[0].1;
        let code_ptr = jit_tests::arena_alloc(bytes.len() + 16, 16);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), code_ptr, bytes.len());
            std::ptr::write_bytes(code_ptr.add(bytes.len()), 0xcc, 16);
        }
        let words = unsafe { jit::test_translate_live_words(code_ptr as u64, &mut *bc) }
            .expect("translate mov+vpaddq");
        let is_tbnz_xbud_1 = |w: u32| (w & 0xFFF8_001F) == (0x3700_0008 | (1 << 19));
        let is_cbnz_xs = |w: u32| (w & 0xFF00_001F) == 0xB500_0011; // cbnz x17, #side_exit
        let first_range_chk = words
            .iter()
            .position(|&w| is_cbnz_xs(w))
            .expect("expected software range-check cbnz x17 under PORT_JIT_HW_RANGE=0");
        let first_zmm_chk = words
            .iter()
            .position(|&w| is_tbnz_xbud_1(w))
            .expect("expected per-instruction tbnz x8, #1 for vpaddq ymm0");
        assert!(
            first_zmm_chk > first_range_chk,
            "ZMM clear check (word {first_zmm_chk}) must not be hoisted ahead of faulting range check (word {first_range_chk})"
        );
    }

    for (label, bytes, bad_rdx, bad_rcx) in &cases {
        let code_ptr = jit_tests::arena_alloc(bytes.len() + 16, 16);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), code_ptr, bytes.len());
            std::ptr::write_bytes(code_ptr.add(bytes.len()), 0xcc, 16);
        }
        let ip = code_ptr as u64;
        let jit_code = unsafe { jc.compile_single_for_verify(ip, &mut *bc) }
            .unwrap_or_else(|| panic!("{label}: JIT compile failed"));
        let aot_batch = unsafe { aot::VerifyAotBatch::build(&[ip], 1) }
            .unwrap_or_else(|| panic!("{label}: AOT compile failed"));
        let (aot_enter, aot_entry) = aot_batch.block_entry(ip).expect("AOT block entry");

        // 1. Faulting path: Live JIT and Disk AOT must EXIT_SIDE at `ip` with `zmm_hi[0]` intact!
        for (tier, enter_opt, entry) in [("JIT", None, jit_code), ("disk AOT", Some(aot_enter), aot_entry)] {
            let mut cpu = Cpu::new_zeroed();
            unsafe { (guest_sp as *mut u64).write(RET_SENTINEL) };
            cpu.gpr[4] = guest_sp;
            cpu.gpr[0] = 42; // rax (dividend lo)
            cpu.gpr[2] = *bad_rdx; // rdx (bad ptr or dividend hi=0)
            cpu.gpr[1] = *bad_rcx; // rcx (divisor)
            cpu.rip = ip;
            let mut st = avx512::Avx512State::default();
            st.zmm_hi[0] = sentinel_zmm0_hi;
            avx512::avx512_restore(st);
            let (ex, _) = unsafe { jc.run_code_for_verify(&mut cpu, &mut *bc, enter_opt, entry, 64) };
            assert_eq!(ex, jit::EXIT_SIDE, "{label} ({tier}): must side-exit on faulting first op");
            assert_eq!(cpu.rip, ip, "{label} ({tier}): side-exit RIP must stay at faulting op");
            let after = avx512::avx512_snapshot();
            assert_eq!(
                after.zmm_hi[0], sentinel_zmm0_hi,
                "{label} ({tier}): zmm_hi[0] must remain untouched after earlier side-exit"
            );
            assert_ne!(
                cpu.jx.zmm_hi_dirty & 1,
                0,
                "{label} ({tier}): zmm_hi_dirty bit 0 must remain set after earlier side-exit"
            );
        }

        // 2. Non-faulting path: with valid operands, Live JIT & Disk AOT complete and clear `zmm_hi[0]`.
        for (tier, enter_opt, entry) in [("JIT", None, jit_code), ("disk AOT", Some(aot_enter), aot_entry)] {
            let mut cpu = Cpu::new_zeroed();
            unsafe { (guest_sp as *mut u64).write(RET_SENTINEL) };
            cpu.gpr[4] = guest_sp;
            cpu.gpr[0] = 42;
            cpu.gpr[2] = if *bad_rcx == 0 { 0 } else { valid_mem as u64 };
            cpu.gpr[1] = 3; // valid non-zero divisor
            cpu.rip = ip;
            let mut st = avx512::Avx512State::default();
            st.zmm_hi[0] = sentinel_zmm0_hi;
            avx512::avx512_restore(st);
            let (ex, _) = unsafe { jc.run_code_for_verify(&mut cpu, &mut *bc, enter_opt, entry, 64) };
            assert_ne!(ex, jit::EXIT_SIDE, "{label} ({tier}): valid path must not side-exit");
            assert_eq!(cpu.rip, RET_SENTINEL, "{label} ({tier}): valid path must return cleanly");
            let after = avx512::avx512_snapshot();
            assert_eq!(
                after.zmm_hi[0], [0, 0],
                "{label} ({tier}): valid path must zero zmm_hi[0]"
            );
            assert_eq!(
                cpu.jx.zmm_hi_dirty & 1,
                0,
                "{label} ({tier}): valid path must clear zmm_hi_dirty bit 0"
            );
        }
    }
}

#[test]
fn sequential_and_reentrant_emu_run_full_syncs_zmm_hi_dirty_all_4_tiers() {
    // Regression test for fresh `Cpu` construction (`emu_run_full` -> `emu_run_region`) and
    // re-entrant host->guest callbacks sharing per-thread `TLS_AVX512` state:
    // 1. Sequential `emu_run_full`: call 1 leaves `zmm0[511:256]` non-zero (no `vzeroupper`);
    //    call 2 creates a fresh `Cpu` on the same thread without resetting `TLS_AVX512` and runs
    //    VEX-128 (`vpxor xmm0`), VEX-256 (`vmovdqu ymm0`), or `vzeroupper` followed by EVEX store.
    //    Must neither trigger `JitCache::run()` dirty-mask assertions nor retain stale ZMM bits.
    // 2. Re-entrant callback: outer `emu_run_full` starts with clean `zmm_hi == 0`, calls a host
    //    function which invokes an inner `emu_run_full` that dirties `zmm0[511:256]`, then returns
    //    to the outer `emu_run_full` which runs `vpxor xmm0, xmm0, xmm0; vmovdqu64 [dst], zmm0`.
    let mut init = vec![0u8; 256];
    for i in 0..64 {
        init[i] = (i as u8).wrapping_mul(5).wrapping_add(1);
    }
    for i in 0..32 {
        init[0x40 + i] = 0x70u8.wrapping_add(i as u8);
    }

    // Call 1: dirties `zmm0[511:256]` and returns WITHOUT `vzeroupper`.
    let dirty_code = {
        let mut a = CodeAssembler::new(64).unwrap();
        a.vmovdqu64(zmm0, zmmword_ptr(rcx)).unwrap();
        a.ret().unwrap();
        a.assemble(0x1_4000_B000).unwrap()
    };
    // Call 2a: VEX-128 clear + EVEX store
    let vex128_code = {
        let mut a = CodeAssembler::new(64).unwrap();
        a.vpxor(xmm0, xmm0, xmm0).unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 0x80), zmm0).unwrap();
        a.ret().unwrap();
        a.assemble(0x1_4000_B100).unwrap()
    };
    // Call 2b: VEX-256 write + EVEX store
    let vex256_code = {
        let mut a = CodeAssembler::new(64).unwrap();
        a.vmovdqu(ymm0, ymmword_ptr(rcx + 0x40)).unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 0x80), zmm0).unwrap();
        a.ret().unwrap();
        a.assemble(0x1_4000_B200).unwrap()
    };
    // Call 2c: `vzeroupper` + EVEX store
    let vzu_code = {
        let mut a = CodeAssembler::new(64).unwrap();
        a.vzeroupper().unwrap();
        a.vmovdqu64(zmmword_ptr(rcx + 0x80), zmm0).unwrap();
        a.ret().unwrap();
        a.assemble(0x1_4000_B300).unwrap()
    };

    for (tier, fast, compiled, cached) in [
        ("generic", false, false, false),
        ("FastOp", true, false, false),
        ("JIT", true, true, false),
        ("disk AOT", true, true, true),
    ] {
        let place_code = |bytes: &[u8]| -> *mut u8 {
            let p = jit_tests::arena_alloc(bytes.len() + 16, 16);
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
                std::ptr::write_bytes(p.add(bytes.len()), 0xcc, 16);
            }
            p
        };
        let p_dirty = place_code(&dirty_code);
        let p_v128 = place_code(&vex128_code);
        let p_v256 = place_code(&vex256_code);
        let p_vzu = place_code(&vzu_code);
        let data = jit_tests::arena_alloc(init.len(), 64);

        let fast_off = TEST_FAST_OFF.with(|s| s.replace(!fast));
        jit::force(if compiled { 1 } else { 2 });
        if cached {
            let mut ips = Vec::new();
            for (ptr, bytes) in [
                (p_dirty, &dirty_code),
                (p_v128, &vex128_code),
                (p_v256, &vex256_code),
                (p_vzu, &vzu_code),
            ] {
                ips.extend(
                    Decoder::with_ip(64, bytes, ptr as u64, DecoderOptions::NONE)
                        .into_iter()
                        .map(|ins| ins.ip()),
                );
            }
            assert!(unsafe { aot::test_install(&ips, || {}).0 } > 0);
        }

        // Part 1: sequential `emu_run_full` (no `avx512_reset` between Call 1 and Call 2!)
        for (case, p_second, expect_lo, expect_hi) in [
            ("VEX-128", p_v128, [0u8; 32], [0u8; 32]),
            (
                "VEX-256",
                p_v256,
                init[0x40..0x60].try_into().unwrap(),
                [0u8; 32],
            ),
            ("vzeroupper", p_vzu, [0u8; 32], [0u8; 32]),
        ] {
            unsafe { std::ptr::copy_nonoverlapping(init.as_ptr(), data, init.len()) };
            avx512::avx512_reset();
            unsafe {
                // Call 1 dirties `TLS_AVX512.zmm_hi[0]` and exits.
                emu_run_full(p_dirty as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
                // Call 2 starts a fresh `Cpu` on the same thread inheriting `TLS_AVX512`.
                emu_run_full(p_second as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
            }
            let out = unsafe { std::slice::from_raw_parts(data, init.len()) };
            if case != "vzeroupper" {
                assert_eq!(&out[0x80..0xA0], &expect_lo, "{tier} ({case}): lo 32B mismatch");
            }
            assert_eq!(
                &out[0xA0..0xC0],
                &expect_hi,
                "{tier} ({case}): stale zmm_hi[0] leaked across sequential emu_run_full"
            );
        }

        // Part 2: re-entrant host -> nested `emu_run_full` callback that dirties `zmm0_hi`.
        static INNER_CODE_IP: AtomicU64 = AtomicU64::new(0);
        unsafe extern "win64" fn host_dirty_zmm_cb(buf: u64) -> u64 {
            let ip = INNER_CODE_IP.load(Ordering::Acquire);
            emu_run_full(ip, [buf, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
            0
        }
        INNER_CODE_IP.store(p_dirty as u64, Ordering::Release);
        let host_va = crate::eh_rt::testutil::native_va(host_dirty_zmm_cb as *const () as usize);
        let outer_code = {
            let mut a = CodeAssembler::new(64).unwrap();
            a.sub(rsp, 0x28).unwrap();
            a.mov(qword_ptr(rsp + 0x20), rcx).unwrap();
            a.mov(rax, host_va).unwrap();
            a.call(rax).unwrap(); // re-entrant host call dirties TLS_AVX512.zmm_hi[0]!
            a.mov(rcx, qword_ptr(rsp + 0x20)).unwrap();
            a.vpxor(xmm0, xmm0, xmm0).unwrap();
            a.vmovdqu64(zmmword_ptr(rcx + 0xC0), zmm0).unwrap();
            a.add(rsp, 0x28).unwrap();
            a.ret().unwrap();
            a.assemble(0x1_4000_B400).unwrap()
        };
        let p_outer = place_code(&outer_code);
        if cached {
            aot::test_uninstall();
            let mut ips = Vec::new();
            for (ptr, bytes) in [(p_dirty, &dirty_code), (p_outer, &outer_code)] {
                ips.extend(
                    Decoder::with_ip(64, bytes, ptr as u64, DecoderOptions::NONE)
                        .into_iter()
                        .map(|ins| ins.ip()),
                );
            }
            assert!(unsafe { aot::test_install(&ips, || {}).0 } > 0);
        }
        unsafe { std::ptr::copy_nonoverlapping(init.as_ptr(), data, init.len()) };
        avx512::avx512_reset();
        unsafe {
            emu_run_full(p_outer as u64, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
        }
        let out = unsafe { std::slice::from_raw_parts(data, init.len()) };
        assert_eq!(
            &out[0xC0..0x100],
            &[0u8; 64],
            "{tier}: stale zmm_hi[0] leaked across re-entrant host->guest callback"
        );

        if cached {
            aot::test_uninstall();
        }
        jit::force(0);
        TEST_FAST_OFF.with(|s| s.set(fast_off));
    }
    avx512::avx512_reset();
}
