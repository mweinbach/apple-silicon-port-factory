//! MSVC multiprecision helpers for linear_congruential_engine.
//!
//! Names and calling conventions come from the Win64 entries in Wine
//! 12.0-rc2 dlls/msvcp{90,100,110,120,140,_win}/*.spec. The array ABI is
//! documented by Microsoft's STL in stl/inc/random (vs-2019-16.5) and
//! stl/src/multprec.cpp (Microsoft, Apache-2.0 WITH LLVM-exception).
//! Implement the arithmetic directly in Rust. Four 64-bit cells each hold
//! a base-2^32 digit, least significant first. Cell five is scratch space.

use crate::ucrt::errno;

unsafe fn word(p: *const u64) -> u64 {
    (p.add(1).read_unaligned() << 32).wrapping_add(p.read_unaligned())
}

unsafe fn value(p: *const u64) -> u128 {
    u128::from(word(p)) | (u128::from(word(p.add(2))) << 64)
}

unsafe fn store(p: *mut u64, mut n: u128) {
    for i in 0..4 {
        p.add(i).write_unaligned(u64::from(n as u32));
        n >>= 32;
    }
    p.add(4).write_unaligned(0);
}

pub(in crate::misc) unsafe extern "win64" fn get(p: *const u64) -> u64 {
    if p.is_null() {
        errno::set(errno::EINVAL);
        return 0;
    }
    // Only the low two cells participate in narrowing to result_type.
    word(p)
}

pub(in crate::misc) unsafe extern "win64" fn mul(p: *mut u64, seed: u64, multiplier: u64) {
    if p.is_null() {
        errno::set(errno::EINVAL);
        return;
    }
    store(p, u128::from(seed) * u128::from(multiplier));
}

pub(in crate::misc) unsafe extern "win64" fn add(p: *mut u64, increment: u64) {
    if p.is_null() {
        errno::set(errno::EINVAL);
        return;
    }
    // Even UINT64_MAX * UINT64_MAX + UINT64_MAX fits in 128 bits.
    store(p, value(p).wrapping_add(u128::from(increment)));
}

#[cold]
unsafe fn divide_by_zero<const VERSION: u32>() {
    let dll = match VERSION {
        90 => "msvcp90.dll",
        100 => "msvcp100.dll",
        110 => "msvcp110.dll",
        120 => "msvcp120.dll",
        140 => "msvcp140.dll",
        0 => "msvcp_win.dll",
        _ => unreachable!(),
    };
    let name = if matches!(VERSION, 90 | 100) {
        "?_MP_Rem@tr1@std@@YAXQEA_K_K@Z"
    } else {
        "?_MP_Rem@std@@YAXQEA_K_K@Z"
    };
    // The current STL's _Unsigned128::_Modulo performs an unsigned
    // division before any output is stored (__msvc_int128.hpp). Use this
    // same fault for direct calls to older versions outside the engine's
    // contract. Their earlier algorithm requires a nonzero divisor.
    crate::unwind::raise_export_exception(
        rem::<VERSION> as *const () as usize,
        dll,
        name,
        crate::unwind::STATUS_INTEGER_DIVIDE_BY_ZERO,
        &[],
    );
    // No guest context is available for native unit tests. Match the
    // fallback in ucrt/convert.rs and preserve all five input cells.
    errno::set(errno::EDOM);
}

pub(in crate::misc) unsafe extern "win64" fn rem<const VERSION: u32>(p: *mut u64, modulus: u64) {
    if p.is_null() {
        errno::set(errno::EINVAL);
        return;
    }
    if modulus == 0 {
        // The engine uses native unsigned arithmetic when its template
        // modulus is zero, so this path is only reachable from a direct call.
        divide_by_zero::<VERSION>();
        return;
    }
    store(p, value(p) % u128::from(modulus));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::transmute;

    const DLLS: [&str; 6] = [
        "msvcp90.dll",
        "msvcp100.dll",
        "msvcp110.dll",
        "msvcp120.dll",
        "msvcp140.dll",
        "msvcp_win.dll",
    ];

    struct Operations {
        mul: unsafe extern "win64" fn(*mut u64, u64, u64),
        add: unsafe extern "win64" fn(*mut u64, u64),
        rem: unsafe extern "win64" fn(*mut u64, u64),
        get: unsafe extern "win64" fn(*const u64) -> u64,
    }

    unsafe fn resolve(dll: &str) -> Operations {
        let namespace = if matches!(dll, "msvcp90.dll" | "msvcp100.dll") {
            "tr1@std"
        } else {
            "std"
        };
        let entry = |name, args| {
            let sym = format!("?_MP_{name}@{namespace}@@{args}");
            crate::lookup(dll, &sym).unwrap_or_else(|| panic!("missing {dll}!{sym}"))
        };
        Operations {
            mul: transmute(entry("Mul", "YAXQEA_K_K1@Z")),
            add: transmute(entry("Add", "YAXQEA_K_K@Z")),
            rem: transmute(entry("Rem", "YAXQEA_K_K@Z")),
            get: transmute(entry("Get", "YA_KQEA_K@Z")),
        }
    }

    #[test]
    fn exact_product_carry_and_reduction_in_odd_five_cell_arrays() {
        unsafe {
            for dll in DLLS {
                let ops = resolve(dll);
                let mut bytes = [0xacu8; 42];
                let p = bytes.as_mut_ptr().add(1).cast::<u64>();
                let digits = || p.cast::<[u64; 5]>().read_unaligned();
                (ops.mul)(p, u64::MAX, u64::MAX);
                assert_eq!(digits(), [1, 0, 0xffff_fffe, 0xffff_ffff, 0]);
                assert_eq!((ops.get)(p), 1);
                (ops.add)(p, u64::MAX);
                assert_eq!(digits(), [0, 0, 0xffff_ffff, 0xffff_ffff, 0]);
                (ops.rem)(p, u64::MAX - 58);
                assert_eq!(digits(), [0xd5e, 0, 0, 0, 0]);

                (ops.mul)(p, 0xabcd_e123_4567_89ff, 0xfedc_ba98_7654_3211);
                assert_eq!(
                    digits(),
                    [0xa67f_f7ef, 0xc916_8be2, 0x6067_1431, 0xab0a_6788, 0]
                );
                (ops.add)(p, 0x9edc_cbaf_1223_4dae);
                assert_eq!(
                    digits(),
                    [0xb8a3_459d, 0x67f3_5791, 0x6067_1432, 0xab0a_6788, 0]
                );
                (ops.rem)(p, 0xabcd_dcba_1324_aa72);
                assert_eq!((ops.get)(p), 0x2ecd_d61b_b674_55f3);
                assert_eq!(digits(), [0xb674_55f3, 0x2ecd_d61b, 0, 0, 0]);
                (ops.rem)(p, 1);
                assert_eq!(digits(), [0; 5]);
                (ops.mul)(p, 0, u64::MAX);
                (ops.add)(p, 12);
                (ops.rem)(p, 7);
                assert_eq!(digits(), [5, 0, 0, 0, 0]);
                assert_eq!((bytes[0], bytes[41]), (0xac, 0xac));
            }
        }
    }

    #[test]
    fn linear_congruential_sequence_and_invalid_direct_call() {
        unsafe {
            let saved = errno::get();
            for dll in DLLS {
                let ops = resolve(dll);
                let mut seed = 0x1234_5678_9abc_def0;
                let mut digits = [0u64; 5];
                let p = digits.as_mut_ptr();
                for expected in [
                    0x146d_e700_5b5d_ccf0,
                    0x2ddd_e2d2_3a8b_4de2,
                    0xb022_9ef5_40dd_b91f,
                    0x826e_b873_86fe_7267,
                    0xcf9e_bde0_7a4c_2832,
                    0xfab6_b2da_1731_7656,
                    0xc9a9_da47_581d_7249,
                    0xdbea_be0f_f46d_00fc,
                ] {
                    (ops.mul)(p, seed, 6364136223846793005);
                    (ops.add)(p, 1442695040888963407);
                    (ops.rem)(p, u64::MAX - 58);
                    seed = (ops.get)(p);
                    assert_eq!(seed, expected, "{dll}");
                }
                let before = digits;
                errno::set(0);
                (ops.rem)(p, 0);
                assert_eq!(errno::get(), errno::EDOM);
                assert_eq!(digits, before);
                assert_eq!((ops.get)(std::ptr::null()), 0);
                assert_eq!(errno::get(), errno::EINVAL);
            }
            errno::set(saved);
        }
    }
}
