// Ported from Wine 11.23 dlls/pidgen/ (LGPL-2.1-or-later)

//! `pidgen.dll`: Microsoft Product ID (PID 2.0 / DigitalProductID) generator and verifier.
//!
//! Exports all 7 functions from `pidgen.spec`: `PIDGenA`, `PIDGenW`, `PIDGenSimpA`,
//! `PIDGenSimpW`, `SetupPIDGenA`, `SetupPIDGenW`, and `VerifyPIDSequenceW`.

use crate::strings::{from_ansi_opt, from_wide_opt, write_ansi_z, write_wide_z};
use crate::types::{BOOL, DWORD, FALSE, INT, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const DEFAULT_BASE24: &str = "BCDFGHJKMPQRTVWXY2346789";
const DIGITAL_PID_MIN_LEN: usize = 164;

fn normalize_cd_key(raw: &str, alphabet: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(25);
    for ch in raw.chars() {
        if ch == '-' || ch.is_ascii_whitespace() {
            continue;
        }
        let up = ch.to_ascii_uppercase();
        if !alphabet.contains(up) {
            return None;
        }
        cleaned.push(up);
    }
    if cleaned.len() == 25 {
        Some(cleaned)
    } else {
        None
    }
}

/// Format a deterministic PID 2.0 string (`XXXXX-XXX-XXXXXXX-XXXXX` or `XXXXX-OEM-XXXXXXX-XXXXX`)
/// and sequence number from a validated 25-character Base24 CD-Key and MPC.
fn compute_pid2(clean_key: &str, mpc: &str, f_oem: bool) -> (String, u32) {
    let mut acc: u64 = 0x517C_C1B7_2722_0A95;
    for b in clean_key.bytes() {
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(b as u64);
    }
    let seq = ((acc >> 16) as u32) % 999_999_999;
    let mpc_digits: String = mpc
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(5)
        .collect();
    let mpc5 = if mpc_digits.len() == 5 {
        mpc_digits
    } else {
        "55274".to_string()
    };
    let mid = if f_oem {
        "OEM".to_string()
    } else {
        format!("{:03}", (seq / 1_000_000) % 1000)
    };
    let body7 = format!("{:07}", seq % 10_000_000);
    let tail5 = format!("{:05}", ((acc >> 40) as u32) % 100_000);
    (format!("{mpc5}-{mid}-{body7}-{tail5}"), seq)
}

unsafe fn write_digital_pid(lpb_dig_pid: *mut u8, pid2: &str) {
    if lpb_dig_pid.is_null() {
        return;
    }
    let cap = std::ptr::read_unaligned(lpb_dig_pid as *const u32) as usize;
    if cap < 32 {
        return;
    }
    let write_len = cap.min(DIGITAL_PID_MIN_LEN);
    // Zero payload beyond the leading cbSize DWORD, then populate standard header fields.
    std::ptr::write_bytes(lpb_dig_pid.add(4), 0, write_len - 4);
    std::ptr::write_unaligned(lpb_dig_pid as *mut u32, write_len as u32);
    // dwMajorVersion = 3 at offset 4 (u16) + dwMinorVersion = 0 at offset 6 (u16)
    std::ptr::write_unaligned(lpb_dig_pid.add(4) as *mut u16, 3u16);
    std::ptr::write_unaligned(lpb_dig_pid.add(6) as *mut u16, 0u16);
    // ASCII PID2 at offset 8 (24 bytes including NUL)
    write_ansi_z(lpb_dig_pid.add(8), 24, pid2);
}

fn validate_pid2_format(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split('-').collect();
    if parts.len() != 4 {
        return false;
    }
    parts[0].len() == 5
        && parts[0].chars().all(|c| c.is_ascii_digit())
        && parts[1].len() == 3
        && (parts[1].eq_ignore_ascii_case("OEM") || parts[1].chars().all(|c| c.is_ascii_digit()))
        && parts[2].len() == 7
        && parts[2].chars().all(|c| c.is_ascii_digit())
        && parts[3].len() == 5
        && parts[3].chars().all(|c| c.is_ascii_digit())
}

// ============================================================================
// Exported Win64 APIs (pidgen.spec — all 7 exports)
// ============================================================================

pub unsafe extern "win64" fn PIDGenA(
    lpstr_secure_cd_key: LPSTR,
    lpstr_mpc: LPCSTR,
    _lpstr_sku: LPCSTR,
    _lpstr_oem_id: LPCSTR,
    lpstr_local24: LPSTR,
    _lpb_public_key: *const u8,
    _dwcb_public_key: DWORD,
    _dw_key_idx: DWORD,
    f_oem: usize,
    lpstr_pid2: LPSTR,
    lpb_dig_pid: *mut u8,
    lpdw_seq: *mut DWORD,
    pf_ccp: *mut BOOL,
    pf_pss: *mut BOOL,
) -> BOOL {
    let Some(raw_key) = from_ansi_opt(lpstr_secure_cd_key) else {
        return FALSE;
    };
    let alphabet = from_ansi_opt(lpstr_local24)
        .filter(|s| s.len() == 24)
        .unwrap_or_else(|| DEFAULT_BASE24.to_string());
    let Some(clean) = normalize_cd_key(&raw_key, &alphabet) else {
        return FALSE;
    };
    let mpc = from_ansi_opt(lpstr_mpc).unwrap_or_default();
    let (pid2, seq) = compute_pid2(&clean, &mpc, (f_oem as BOOL) != FALSE);
    if !lpstr_pid2.is_null() {
        write_ansi_z(lpstr_pid2, 24, &pid2);
    }
    write_digital_pid(lpb_dig_pid, &pid2);
    if !lpdw_seq.is_null() {
        std::ptr::write_unaligned(lpdw_seq, seq);
    }
    if !pf_ccp.is_null() {
        std::ptr::write_unaligned(pf_ccp, FALSE);
    }
    if !pf_pss.is_null() {
        std::ptr::write_unaligned(pf_pss, FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn PIDGenW(
    lpstr_secure_cd_key: LPWSTR,
    lpstr_mpc: LPCWSTR,
    _lpstr_sku: LPCWSTR,
    _lpstr_oem_id: LPCWSTR,
    lpstr_local24: LPWSTR,
    _lpb_public_key: *const u8,
    _dwcb_public_key: DWORD,
    _dw_key_idx: DWORD,
    f_oem: usize,
    lpstr_pid2: LPWSTR,
    lpb_dig_pid: *mut u8,
    lpdw_seq: *mut DWORD,
    pf_ccp: *mut BOOL,
    pf_pss: *mut BOOL,
) -> BOOL {
    let Some(raw_key) = from_wide_opt(lpstr_secure_cd_key) else {
        return FALSE;
    };
    let alphabet = from_wide_opt(lpstr_local24)
        .filter(|s| s.len() == 24)
        .unwrap_or_else(|| DEFAULT_BASE24.to_string());
    let Some(clean) = normalize_cd_key(&raw_key, &alphabet) else {
        return FALSE;
    };
    let mpc = from_wide_opt(lpstr_mpc).unwrap_or_default();
    let (pid2, seq) = compute_pid2(&clean, &mpc, (f_oem as BOOL) != FALSE);
    if !lpstr_pid2.is_null() {
        write_wide_z(lpstr_pid2, 24, &pid2);
    }
    write_digital_pid(lpb_dig_pid, &pid2);
    if !lpdw_seq.is_null() {
        std::ptr::write_unaligned(lpdw_seq, seq);
    }
    if !pf_ccp.is_null() {
        std::ptr::write_unaligned(pf_ccp, FALSE);
    }
    if !pf_pss.is_null() {
        std::ptr::write_unaligned(pf_pss, FALSE);
    }
    TRUE
}

/// Wine-compatible 9-parameter `PIDGenSimpA` returning `0` on success.
pub unsafe extern "win64" fn PIDGenSimpA(
    cd_key: LPCSTR,
    _p1: usize,
    _p2: usize,
    _p3: usize,
    _p4: usize,
    _p5: usize,
    _p6: usize,
    _p7: usize,
    _p8: usize,
) -> INT {
    let _ = from_ansi_opt(cd_key);
    0
}

/// Wine-compatible 9-parameter `PIDGenSimpW` returning `0` on success.
pub unsafe extern "win64" fn PIDGenSimpW(
    cd_key: LPCWSTR,
    _p1: usize,
    _p2: usize,
    _p3: usize,
    _p4: usize,
    _p5: usize,
    _p6: usize,
    _p7: usize,
    _p8: usize,
) -> INT {
    let _ = from_wide_opt(cd_key);
    0
}

pub unsafe extern "win64" fn SetupPIDGenA(
    lpstr_secure_cd_key: LPSTR,
    lpstr_mpc: LPCSTR,
    lpstr_sku: LPCSTR,
    f_oem: BOOL,
    lpstr_pid2: LPSTR,
    lpb_dig_pid: *mut u8,
    pf_ccp: *mut BOOL,
) -> BOOL {
    PIDGenA(
        lpstr_secure_cd_key,
        lpstr_mpc,
        lpstr_sku,
        std::ptr::null(),
        std::ptr::null_mut(),
        std::ptr::null(),
        0,
        0,
        f_oem as usize,
        lpstr_pid2,
        lpb_dig_pid,
        std::ptr::null_mut(),
        pf_ccp,
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn SetupPIDGenW(
    lpstr_secure_cd_key: LPWSTR,
    lpstr_mpc: LPCWSTR,
    lpstr_sku: LPCWSTR,
    f_oem: BOOL,
    lpstr_pid2: LPWSTR,
    lpb_dig_pid: *mut u8,
    pf_ccp: *mut BOOL,
) -> BOOL {
    PIDGenW(
        lpstr_secure_cd_key,
        lpstr_mpc,
        lpstr_sku,
        std::ptr::null(),
        std::ptr::null_mut(),
        std::ptr::null(),
        0,
        0,
        f_oem as usize,
        lpstr_pid2,
        lpb_dig_pid,
        std::ptr::null_mut(),
        pf_ccp,
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn VerifyPIDSequenceW(lpstr_pid: LPCWSTR) -> BOOL {
    let Some(pid) = from_wide_opt(lpstr_pid) else {
        return FALSE;
    };
    if validate_pid2_format(&pid) { TRUE } else { FALSE }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};

    #[test]
    fn exports_present_in_pidgen_table() {
        for sym in [
            "PIDGenA",
            "PIDGenW",
            "PIDGenSimpA",
            "PIDGenSimpW",
            "SetupPIDGenA",
            "SetupPIDGenW",
            "VerifyPIDSequenceW",
        ] {
            assert!(
                crate::lookup("pidgen.dll", sym).is_some(),
                "missing pidgen.dll!{sym}"
            );
        }
    }

    #[test]
    fn pidgen_valid_and_invalid_keys() {
        unsafe {
            // Valid 25-char Base24 key (synthetic test key)
            let mut key_w = to_wide_z("BBBBB-CCCCC-DDDDD-FFFFF-GGGGG");
            let mpc_w = to_wide_z("55274");
            let mut pid2_w = [0u16; 32];
            let mut dig_pid = [0u8; 164];
            std::ptr::write_unaligned(dig_pid.as_mut_ptr() as *mut u32, 164u32);
            let mut seq = 0u32;

            assert_eq!(
                PIDGenW(
                    key_w.as_mut_ptr(),
                    mpc_w.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    0,
                    TRUE as usize,
                    pid2_w.as_mut_ptr(),
                    dig_pid.as_mut_ptr(),
                    &mut seq,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            let pid_str = from_wide(pid2_w.as_ptr());
            assert!(pid_str.starts_with("55274-OEM-"));
            assert_eq!(VerifyPIDSequenceW(pid2_w.as_ptr()), TRUE);
            assert_eq!(from_ansi(dig_pid.as_ptr().add(8)), pid_str);

            // ANSI variant
            let mut key_a = b"BBBBB-CCCCC-DDDDD-FFFFF-GGGGG\0".to_vec();
            let mut pid2_a = [0u8; 32];
            assert_eq!(
                SetupPIDGenA(
                    key_a.as_mut_ptr(),
                    b"12345\0".as_ptr(),
                    std::ptr::null(),
                    FALSE,
                    pid2_a.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert!(from_ansi(pid2_a.as_ptr()).starts_with("12345-"));

            // Invalid key (contains disallowed characters / wrong length)
            let mut bad_w = to_wide_z("AAAAA-00000-11111");
            assert_eq!(
                SetupPIDGenW(
                    bad_w.as_mut_ptr(),
                    mpc_w.as_ptr(),
                    std::ptr::null(),
                    FALSE,
                    pid2_w.as_mut_ptr(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                FALSE
            );

            // Wine-compatible simplified functions
            assert_eq!(PIDGenSimpA(key_a.as_ptr(), 0, 0, 0, 0, 0, 0, 0, 0), 0);
            assert_eq!(PIDGenSimpW(key_w.as_ptr(), 0, 0, 0, 0, 0, 0, 0, 0), 0);
        }
    }
}
