//! Guest-local implementation of `netutils.dll!NetpIsRemote` (also exported by
//! `netapi32.dll`), replacing the Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Factual ABI and behavior evidence
//! - **Export and x86 stdcall arity**:
//!   - Wine 12 `dlls/netutils/netutils.spec` (`@ stub NetpIsRemote`) and
//!     `dlls/netapi32/netapi32.spec` (`@ stub NetpIsRemote`).
//!   - MinGW-w64 `lib32/netutils.def` (`NetpIsRemote@20`) and
//!     `lib32/netapi32.def` (`NetpIsRemote@20`), confirming 5 x 4-byte stdcall
//!     arguments on x86 (5 arguments on Win64).
//! - **Verified retail Windows 10 x64 `netutils.dll` (`10b9c6e6ddaac8ff7e85955fe6cc161dba99c03416719c1d29239cb62e4a0a7a`)**:
//!   - Direct read-only static disassembly (`xcrun llvm-objdump -d`) of
//!     `NetpIsRemote` at RVAs `0x23b0..0x2414` and `0x419e..0x42f3` (plus helper
//!     RVA `0x52c0..0x536a`, `NetpwNameCanonicalize` RVA `0x1010`, and
//!     `NetpwNameCompare` RVA `0x11f0`):
//!     - Signature:
//!       - `rcx`: `ComputerName: LPCWSTR` (optional; `NULL` or `L""` means local)
//!       - `rdx`: `LocalOrRemote: *mut DWORD` (`0` = `ISLOCAL`,
//!         `0xFFFF_FFFF` = `ISREMOTE`, written via `negl %eax; sbbl %ecx, %ecx;
//!         movl %ecx, (%rbx)` at RVAs `0x428b..0x428f`)
//!       - `r8`: `CanonicalizedName: LPWSTR` (optional UTF-16 output buffer)
//!       - `r9d`: `cchCanonicalizedName: DWORD` (capacity in UTF-16 code units,
//!         ignored whenever `CanonicalizedName == NULL` or unused)
//!       - `[rsp+0x28]` (frame `[rsp+0x4d0]`): `Flags: DWORD` (only bit 0 is
//!         inspected at RVA `0x4212`: `testb $0x1, 0x4d0(%rsp)`)
//!     - `NULL` or empty (`L""`) `ComputerName` (RVAs `0x23df`, `0x419e`,
//!       `0x23e8`, `0x4212`, `0x23f1`):
//!       - If `CanonicalizedName == NULL` or `(Flags & 1) == 0`: writes
//!         `*LocalOrRemote = 0`, leaves `CanonicalizedName` untouched without
//!         checking `cchCanonicalizedName`, and returns `NERR_Success (0)`.
//!       - If `CanonicalizedName != NULL` and `(Flags & 1) != 0`: queries the
//!         local NetBIOS computer name (`GetComputerNameExW(0, ...)` via helper
//!         RVA `0x52c0`), canonicalizes it via `NetpwNameCanonicalize(..., 0x208,
//!         NAMETYPE_COMPUTER=4, 1)`, writes `*LocalOrRemote = 0`, then writes
//!         `\\<local_name>` into `CanonicalizedName` (or returns `87` =
//!         `ERROR_INVALID_PARAMETER` after writing `*LocalOrRemote` if
//!         `cchCanonicalizedName < wcslen(name) + 3`).
//!     - Non-empty `ComputerName` (RVAs `0x41aa..0x42ef`):
//!       - When `wcslen(ComputerName) > 2` and both leading code units are in
//!         `{'\\', '/'}` (accepting `\\`, `//`, `\/`, and `/\`), advances past
//!         those 2 prefix code units (RVAs `0x41ba..0x41db`).
//!       - Canonicalizes and validates via `NetpwNameCanonicalize(stripped, buf,
//!         0x208, NAMETYPE_COMPUTER=4, 1)` (RVAs `0x41df..0x4202`), which
//!         preserves original case (non-LM2 `NAMETYPE_COMPUTER` does not
//!         uppercase), validates up to 260 units and truncates to 259, and
//!         propagates `ERROR_INVALID_NAME (123)` on invalid names without
//!         modifying outputs.
//!       - Compares directly against the canonicalized local guest computer name
//!         via `NetpwNameCompare(input_canon, local_canon, NAMETYPE_COMPUTER=4,
//!         NAME_ALREADY_CANONICAL=1)` (RVAs `0x426f..0x428f`): equal yields
//!         `0`, unequal yields `0xFFFF_FFFF`. No loopback (`localhost`,
//!         `127.0.0.1`) or server-alias special cases exist.
//!       - Writes `*LocalOrRemote` first; then if `CanonicalizedName != NULL`,
//!         checks `cchCanonicalizedName >= wcslen(canon) + 3` (returning `87` =
//!         `ERROR_INVALID_PARAMETER` after `*LocalOrRemote` was written if too
//!         small) and writes `L"\\\\"` + canonicalized name + NUL.
//!
//! # Scope and limits
//! - Strictly guest-local and offline: uses `crate::config::app_config().computer_name`
//!   (matching `GetComputerNameExW(ComputerNameNetBIOS, ...)`) and never queries
//!   hostnames, host DNS, `/etc/hosts`, or network interfaces.
//! - Uses bounded, checked, unaligned, subpage-aware guest I/O
//!   (`crate::kernel32::guest`) so invalid, read-only, or guard-page-straddling
//!   pointers return `ERROR_NOACCESS` without partial writes.
//! - Preserves thread `LastError` across all paths.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::config::app_config;
use crate::kernel32::guest;
use crate::misc::netapi32::{NetpwNameCanonicalize, NetpwNameCompare};
use crate::strings::to_wide_z;
use crate::types::err::{ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_NOACCESS};
use crate::types::{DWORD, LPCWSTR, LPWSTR};

const ISLOCAL: DWORD = 0;
const ISREMOTE: DWORD = 0xFFFF_FFFF;

const NERR_SUCCESS: DWORD = 0;

// Retail netutils.dll RVA 0x4212: `testb $0x1, 0x4d0(%rsp)`.
const NIRFLAG_LOCAL_CANON: DWORD = 1;

// Retail netutils.dll RVAs 0x41df..0x41fb, 0x4242..0x4259, 0x426f..0x4286.
const NAMETYPE_COMPUTER: DWORD = 4;
const NAME_CANON_LENGTH_CHECK: DWORD = 1;
const NAME_ALREADY_CANONICAL: DWORD = 1;

// `NetpIsRemote` passes 0x208 bytes (260 WCHARs = 259 max chars + NUL) to
// `NetpwNameCanonicalize` for both input and local computer names.
const MAX_CANON_NAME_UNITS: usize = 260;
const CANON_BUF_BYTES: DWORD = (MAX_CANON_NAME_UNITS * std::mem::size_of::<u16>()) as DWORD;

// Maximum accepted input: 2 leading separators + 260 validated WCHARs + NUL.
const MAX_INPUT_WIDE_UNITS: usize = 263;

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;

fn is_unc_sep(unit: u16) -> bool {
    unit == BACKSLASH || unit == SLASH
}

fn wide_len(buf: &[u16]) -> usize {
    buf.iter().position(|&u| u == 0).unwrap_or(buf.len())
}

fn guest_computer_name_wide_z() -> Vec<u16> {
    let cfg = app_config().computer_name;
    let bare = cfg.strip_prefix("\\\\").unwrap_or(&cfg);
    let name = if bare.is_empty() { "WIN64PORT" } else { bare };
    to_wide_z(name)
}

unsafe fn canonicalize_computer_name(name_z: LPCWSTR) -> Result<Vec<u16>, DWORD> {
    let mut buf = [0u16; MAX_CANON_NAME_UNITS];
    let rc = NetpwNameCanonicalize(
        name_z,
        buf.as_mut_ptr(),
        CANON_BUF_BYTES,
        NAMETYPE_COMPUTER,
        NAME_CANON_LENGTH_CHECK,
    );
    if rc != NERR_SUCCESS {
        return Err(rc);
    }
    let len = wide_len(&buf);
    let mut out = Vec::with_capacity(len + 1);
    out.extend_from_slice(&buf[..len]);
    out.push(0);
    Ok(out)
}

unsafe fn write_outputs(
    local_or_remote: *mut DWORD,
    result_flag: DWORD,
    canonicalized_name: LPWSTR,
    canonicalized_name_len: DWORD,
    canon_bare: &[u16],
) -> DWORD {
    if !guest::writable(local_or_remote, std::mem::size_of::<DWORD>()) {
        return ERROR_NOACCESS;
    }

    if canonicalized_name.is_null() {
        return if guest::write(local_or_remote, &result_flag.to_le_bytes()).is_ok() {
            NERR_SUCCESS
        } else {
            ERROR_NOACCESS
        };
    }

    // Retail netutils.dll RVAs 0x4262/0x428f..0x42bd:
    // `*LocalOrRemote` is written before the capacity check; insufficient
    // capacity returns `ERROR_INVALID_PARAMETER` (87) without touching
    // `CanonicalizedName`.
    let needed_units = canon_bare.len() + 3;
    if (canonicalized_name_len as usize) < needed_units {
        if guest::write(local_or_remote, &result_flag.to_le_bytes()).is_err() {
            return ERROR_NOACCESS;
        }
        return ERROR_INVALID_PARAMETER;
    }

    let Some(out_bytes_len) = needed_units.checked_mul(std::mem::size_of::<u16>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if !guest::writable(canonicalized_name, out_bytes_len) {
        return ERROR_NOACCESS;
    }

    if guest::write(local_or_remote, &result_flag.to_le_bytes()).is_err() {
        return ERROR_NOACCESS;
    }

    let mut out_bytes = Vec::with_capacity(out_bytes_len);
    out_bytes.extend_from_slice(&BACKSLASH.to_le_bytes());
    out_bytes.extend_from_slice(&BACKSLASH.to_le_bytes());
    for &unit in canon_bare {
        out_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    out_bytes.extend_from_slice(&0u16.to_le_bytes());

    if guest::write(canonicalized_name, &out_bytes).is_err() {
        return ERROR_NOACCESS;
    }

    NERR_SUCCESS
}

/// Determines whether `computer_name` refers to the local guest machine (`0`)
/// or a remote computer (`0xFFFF_FFFF`), optionally writing the canonical
/// `\\<NAME>` UNC computer name to `canonicalized_name`.
pub unsafe extern "win64" fn NetpIsRemote(
    computer_name: LPCWSTR,
    local_or_remote: *mut DWORD,
    canonicalized_name: LPWSTR,
    canonicalized_name_len: DWORD,
    flags: DWORD,
) -> DWORD {
    if local_or_remote.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let raw_units = if computer_name.is_null() {
        None
    } else {
        match guest::wide(computer_name, MAX_INPUT_WIDE_UNITS) {
            Ok(units) if units.is_empty() => None,
            Ok(units) => Some(units),
            Err(ERROR_NOACCESS) => return ERROR_NOACCESS,
            Err(_) => return ERROR_INVALID_NAME,
        }
    };

    // NULL or empty ComputerName:
    // Always local; only canonicalizes to `\\<guest_computer_name>` when both
    // `canonicalized_name != NULL` and `(flags & 1) != 0`.
    let Some(raw_units) = raw_units else {
        if canonicalized_name.is_null() || (flags & NIRFLAG_LOCAL_CANON) == 0 {
            return if guest::write(local_or_remote, &ISLOCAL.to_le_bytes()).is_ok() {
                NERR_SUCCESS
            } else {
                ERROR_NOACCESS
            };
        }

        let local_z = guest_computer_name_wide_z();
        let local_canon_z = match canonicalize_computer_name(local_z.as_ptr()) {
            Ok(units) => units,
            Err(rc) => return rc,
        };
        let local_bare = &local_canon_z[..local_canon_z.len() - 1];
        return write_outputs(
            local_or_remote,
            ISLOCAL,
            canonicalized_name,
            canonicalized_name_len,
            local_bare,
        );
    };

    // Retail netutils.dll RVAs 0x41ba..0x41db:
    // Strip two leading `\\` or `/` code units (including mixed `\/` and `/\`)
    // strictly when `wcslen(ComputerName) > 2`.
    let stripped = if raw_units.len() > 2 && is_unc_sep(raw_units[0]) && is_unc_sep(raw_units[1]) {
        &raw_units[2..]
    } else {
        &raw_units[..]
    };

    let mut stripped_z = Vec::with_capacity(stripped.len() + 1);
    stripped_z.extend_from_slice(stripped);
    stripped_z.push(0);

    let input_canon_z = match canonicalize_computer_name(stripped_z.as_ptr()) {
        Ok(units) => units,
        Err(rc) => return rc,
    };

    let local_z = guest_computer_name_wide_z();
    let local_canon_z = match canonicalize_computer_name(local_z.as_ptr()) {
        Ok(units) => units,
        Err(rc) => return rc,
    };

    let cmp = NetpwNameCompare(
        input_canon_z.as_ptr(),
        local_canon_z.as_ptr(),
        NAMETYPE_COMPUTER,
        NAME_ALREADY_CANONICAL,
    );
    let result_flag = if cmp == 0 { ISLOCAL } else { ISREMOTE };

    let input_bare = &input_canon_z[..input_canon_z.len() - 1];
    write_outputs(
        local_or_remote,
        result_flag,
        canonicalized_name,
        canonicalized_name_len,
        input_bare,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn read_unaligned_wide_z(ptr: *const u8, max_units: usize) -> String {
        let mut units = Vec::new();
        for i in 0..max_units {
            let lo = unsafe { ptr.add(i * 2).read() };
            let hi = unsafe { ptr.add(i * 2 + 1).read() };
            let u = u16::from_le_bytes([lo, hi]);
            if u == 0 {
                break;
            }
            units.push(u);
        }
        String::from_utf16_lossy(&units)
    }

    fn write_unaligned_wide_z(dst: *mut u8, text: &str) {
        for (i, u) in text.encode_utf16().chain([0]).enumerate() {
            let [lo, hi] = u.to_le_bytes();
            unsafe {
                dst.add(i * 2).write(lo);
                dst.add(i * 2 + 1).write(hi);
            }
        }
    }

    fn guest_computer_name_string() -> String {
        let wide = guest_computer_name_wide_z();
        String::from_utf16_lossy(&wide[..wide.len() - 1])
    }

    #[test]
    fn null_and_empty_inputs_follow_flag1_and_write_flag_before_capacity_error() {
        unsafe {
            let local_name = guest_computer_name_string();
            let expected_local_unc = format!(r"\\{local_name}");
            let needed = expected_local_unc.encode_utf16().count() + 1;
            let empty = [0u16];

            for input in [null(), empty.as_ptr()] {
                // Without flag 1 (flags = 0, 2, 0x8000_0000): optional buffer stays untouched,
                // even when capacity is 0.
                for flags in [0u32, 2u32, 0x8000_0000u32] {
                    let mut flag: DWORD = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, null_mut(), 0, flags),
                        NERR_SUCCESS
                    );
                    assert_eq!(flag, ISLOCAL);

                    flag = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, null_mut(), 16, flags),
                        NERR_SUCCESS
                    );
                    assert_eq!(flag, ISLOCAL);

                    let mut out = [0xBEEFu16; 32];
                    flag = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, out.as_mut_ptr(), 0, flags),
                        NERR_SUCCESS
                    );
                    assert_eq!(flag, ISLOCAL);
                    assert!(out.iter().all(|&u| u == 0xBEEF));

                    flag = 0x1234_5678;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, out.as_mut_ptr(), 32, flags),
                        NERR_SUCCESS
                    );
                    assert_eq!(flag, ISLOCAL);
                    assert!(out.iter().all(|&u| u == 0xBEEF));
                }

                // With flag 1 (flags = 1, 3): NULL buffer still succeeds; non-NULL buffer
                // canonicalizes to `\\<guest_computer_name>` and returns 87 AFTER writing
                // `*local_or_remote = ISLOCAL` when capacity is insufficient.
                for flags in [1u32, 3u32] {
                    let mut flag: DWORD = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, null_mut(), 0, flags),
                        NERR_SUCCESS
                    );
                    assert_eq!(flag, ISLOCAL);

                    let mut out = [0xCAFEu16; 32];
                    flag = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, out.as_mut_ptr(), 0, flags),
                        ERROR_INVALID_PARAMETER
                    );
                    assert_eq!(flag, ISLOCAL);
                    assert!(out.iter().all(|&u| u == 0xCAFE));

                    flag = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(
                            input,
                            &mut flag,
                            out.as_mut_ptr(),
                            (needed - 1) as DWORD,
                            flags,
                        ),
                        ERROR_INVALID_PARAMETER
                    );
                    assert_eq!(flag, ISLOCAL);
                    assert!(out.iter().all(|&u| u == 0xCAFE));

                    flag = 0xDEAD_BEEF;
                    assert_eq!(
                        NetpIsRemote(input, &mut flag, out.as_mut_ptr(), needed as DWORD, flags),
                        NERR_SUCCESS
                    );
                    assert_eq!(flag, ISLOCAL);
                    assert_eq!(
                        read_unaligned_wide_z(out.as_ptr().cast(), needed),
                        expected_local_unc
                    );
                    assert!(out[needed..].iter().all(|&u| u == 0xCAFE));
                }
            }
        }
    }

    #[test]
    fn prefixes_case_direct_comparison_unaligned_and_truncation() {
        unsafe {
            let local_name = guest_computer_name_string();
            let lower_local = local_name.to_ascii_lowercase();
            let mixed_local: String = local_name
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    if i % 2 == 0 {
                        c.to_ascii_uppercase()
                    } else {
                        c.to_ascii_lowercase()
                    }
                })
                .collect();

            let mut in_raw = [0x77u8; 128];
            let mut flag_raw = [0x5Au8; 16];
            let mut out_raw = [0xA5u8; 128];

            let cases = [
                (local_name.clone(), ISLOCAL, format!(r"\\{local_name}")),
                (lower_local.clone(), ISLOCAL, format!(r"\\{lower_local}")),
                (
                    format!(r"\\{lower_local}"),
                    ISLOCAL,
                    format!(r"\\{lower_local}"),
                ),
                (
                    format!("//{lower_local}"),
                    ISLOCAL,
                    format!(r"\\{lower_local}"),
                ),
                (
                    format!(r"\/{mixed_local}"),
                    ISLOCAL,
                    format!(r"\\{mixed_local}"),
                ),
                (
                    format!(r"/\{mixed_local}"),
                    ISLOCAL,
                    format!(r"\\{mixed_local}"),
                ),
                // Direct guest computer-name comparison only: no invented loopback aliases.
                (
                    "localhost".to_string(),
                    ISREMOTE,
                    r"\\localhost".to_string(),
                ),
                (
                    r"\\LOCALHOST".to_string(),
                    ISREMOTE,
                    r"\\LOCALHOST".to_string(),
                ),
                (
                    "127.0.0.1".to_string(),
                    ISREMOTE,
                    r"\\127.0.0.1".to_string(),
                ),
                (
                    "remote.example".to_string(),
                    ISREMOTE,
                    r"\\remote.example".to_string(),
                ),
                (
                    r"\\Remote-Box".to_string(),
                    ISREMOTE,
                    r"\\Remote-Box".to_string(),
                ),
                (
                    "//Remote-Box".to_string(),
                    ISREMOTE,
                    r"\\Remote-Box".to_string(),
                ),
                (
                    r"\/Remote-Box".to_string(),
                    ISREMOTE,
                    r"\\Remote-Box".to_string(),
                ),
                (
                    r"/\Remote-Box".to_string(),
                    ISREMOTE,
                    r"\\Remote-Box".to_string(),
                ),
                (
                    "192.0.2.10".to_string(),
                    ISREMOTE,
                    r"\\192.0.2.10".to_string(),
                ),
                (r"\\hôte".to_string(), ISREMOTE, r"\\hôte".to_string()),
            ];

            for (input, expected_flag, expected_canon) in &cases {
                in_raw.fill(0x77);
                flag_raw.fill(0x5A);
                out_raw.fill(0xA5);

                write_unaligned_wide_z(in_raw.as_mut_ptr().add(1), input);
                let needed_units = expected_canon.encode_utf16().count() + 1;

                // Capacity one WCHAR short writes `*local_or_remote`, preserves `out_raw`,
                // and returns ERROR_INVALID_PARAMETER (87).
                assert_eq!(
                    NetpIsRemote(
                        in_raw.as_ptr().add(1).cast(),
                        flag_raw.as_mut_ptr().add(1).cast(),
                        out_raw.as_mut_ptr().add(3).cast(),
                        (needed_units - 1) as DWORD,
                        0,
                    ),
                    ERROR_INVALID_PARAMETER,
                    "short buffer for {input}"
                );
                assert_eq!(flag_raw[0], 0x5A);
                assert_eq!(
                    u32::from_le_bytes(flag_raw[1..5].try_into().unwrap()),
                    *expected_flag,
                    "short-buffer flag for {input}"
                );
                assert!(flag_raw[5..].iter().all(|&b| b == 0x5A));
                assert!(out_raw.iter().all(|&b| b == 0xA5));

                // Exact capacity succeeds with odd-byte unaligned pointers and intact guards.
                flag_raw.fill(0x5A);
                assert_eq!(
                    NetpIsRemote(
                        in_raw.as_ptr().add(1).cast(),
                        flag_raw.as_mut_ptr().add(1).cast(),
                        out_raw.as_mut_ptr().add(3).cast(),
                        needed_units as DWORD,
                        0,
                    ),
                    NERR_SUCCESS,
                    "exact buffer for {input}"
                );
                assert_eq!(flag_raw[0], 0x5A);
                assert_eq!(
                    u32::from_le_bytes(flag_raw[1..5].try_into().unwrap()),
                    *expected_flag,
                    "locality for {input}"
                );
                assert!(flag_raw[5..].iter().all(|&b| b == 0x5A));
                assert!(out_raw[..3].iter().all(|&b| b == 0xA5));
                assert_eq!(
                    read_unaligned_wide_z(out_raw.as_ptr().add(3), needed_units),
                    *expected_canon
                );
                assert!(out_raw[3 + needed_units * 2..].iter().all(|&b| b == 0xA5));
            }

            // NULL canonicalized_name with non-zero cch and non-zero flags succeed on non-empty input.
            let remote = to_wide_z("//Remote-Flags");
            let mut flag: DWORD = 0x1111_2222;
            assert_eq!(
                NetpIsRemote(remote.as_ptr(), &mut flag, null_mut(), 16, 1),
                NERR_SUCCESS
            );
            assert_eq!(flag, ISREMOTE);

            let mut out = [0u16; 32];
            flag = 0x1111_2222;
            assert_eq!(
                NetpIsRemote(remote.as_ptr(), &mut flag, out.as_mut_ptr(), 32, 0x8000_0001),
                NERR_SUCCESS
            );
            assert_eq!(flag, ISREMOTE);
            assert_eq!(read_unaligned_wide_z(out.as_ptr().cast(), 32), r"\\Remote-Flags");

            // In-place aliasing (`ComputerName == CanonicalizedName`).
            out_raw.fill(0xA5);
            write_unaligned_wide_z(out_raw.as_mut_ptr().add(1), "remote-inplace");
            flag = 99;
            assert_eq!(
                NetpIsRemote(
                    out_raw.as_ptr().add(1).cast(),
                    &mut flag,
                    out_raw.as_mut_ptr().add(1).cast(),
                    32,
                    0,
                ),
                NERR_SUCCESS
            );
            assert_eq!(flag, ISREMOTE);
            assert_eq!(
                read_unaligned_wide_z(out_raw.as_ptr().add(1), 32),
                r"\\remote-inplace"
            );
            assert_eq!(out_raw[0], 0xA5);

            // 260-char computer name is accepted by NetpwNameValidate and truncated to 259 by
            // NetpwNameCanonicalize -> canonical UNC is `\\` + 259 chars + NUL (262 WCHARs).
            let max_valid = format!("//{}", "a".repeat(260));
            let max_valid_w = to_wide_z(&max_valid);
            let mut big_out = [0xBEEFu16; 264];
            flag = 0x3333_4444;
            assert_eq!(
                NetpIsRemote(max_valid_w.as_ptr(), &mut flag, big_out.as_mut_ptr(), 261, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(flag, ISREMOTE);
            assert!(big_out.iter().all(|&u| u == 0xBEEF));

            flag = 0x3333_4444;
            assert_eq!(
                NetpIsRemote(max_valid_w.as_ptr(), &mut flag, big_out.as_mut_ptr(), 262, 0),
                NERR_SUCCESS
            );
            assert_eq!(flag, ISREMOTE);
            let expected_trunc = format!(r"\\{}", "a".repeat(259));
            assert_eq!(
                read_unaligned_wide_z(big_out.as_ptr().cast(), 262),
                expected_trunc
            );
            assert_eq!(big_out[262], 0xBEEF);
        }
    }

    #[test]
    fn rejects_null_flag_ptr_invalid_names_and_bad_memory() {
        unsafe {
            let valid = to_wide_z(r"\\remote.example");
            let mut flag: DWORD = 0x4242_4242;
            let mut out = [0x3333u16; 32];

            assert_eq!(
                NetpIsRemote(valid.as_ptr(), null_mut(), out.as_mut_ptr(), 32, 0),
                ERROR_INVALID_PARAMETER
            );
            assert!(out.iter().all(|&u| u == 0x3333));

            // Invalid computer-name syntax returns ERROR_INVALID_NAME (123) without clobbering.
            let too_long_bare = "a".repeat(261);
            let too_long_unc = format!(r"\\{}", "a".repeat(261));
            for bad in [
                r"\host",
                "/host",
                r"\\",
                "//",
                r"\/",
                r"/\",
                r"\\\",
                "///host",
                ".",
                r"\\.",
                r"\\..",
                "*",
                r"\\*",
                r"\\host\",
                r"\\host\share",
                r"\\host/path",
                r"\\ host",
                r"\\host ",
                r"\\bad?host",
                r"\\bad:host",
                too_long_bare.as_str(),
                too_long_unc.as_str(),
            ] {
                let w = to_wide_z(bad);
                assert_eq!(
                    NetpIsRemote(w.as_ptr(), &mut flag, out.as_mut_ptr(), 32, 0),
                    ERROR_INVALID_NAME,
                    "expected ERROR_INVALID_NAME for {bad}"
                );
                assert_eq!(flag, 0x4242_4242);
                assert!(out.iter().all(|&u| u == 0x3333));
            }

            // Unmapped guest pointers return ERROR_NOACCESS without clobbering sibling outputs.
            let bad_ptr = usize::MAX as *const u16;
            assert_eq!(
                NetpIsRemote(bad_ptr, &mut flag, out.as_mut_ptr(), 32, 0),
                ERROR_NOACCESS
            );
            assert_eq!(
                NetpIsRemote(
                    valid.as_ptr(),
                    usize::MAX as *mut DWORD,
                    out.as_mut_ptr(),
                    32,
                    0,
                ),
                ERROR_NOACCESS
            );
            assert_eq!(
                NetpIsRemote(valid.as_ptr(), &mut flag, usize::MAX as LPWSTR, 32, 0),
                ERROR_NOACCESS
            );
            assert_eq!(flag, 0x4242_4242);
            assert!(out.iter().all(|&u| u == 0x3333));

            // Capacity failure happens before touching CanonicalizedName, after writing flag.
            assert_eq!(
                NetpIsRemote(valid.as_ptr(), &mut flag, usize::MAX as LPWSTR, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(flag, ISREMOTE);
        }
    }
}
