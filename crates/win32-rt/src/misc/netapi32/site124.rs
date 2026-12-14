//! Active Directory subnet name syntax validation (`DsValidateSubnetName`,
//! `DsValidateSubnetNameW`, `DsValidateSubnetNameA`).
//!
//! Corroborated static retail & SDK references:
//! - Retail Windows 10 `netapi32.dll` (10.0.17763.1, x64):
//!   - `@32 DsValidateSubnetNameA -> FWD:LOGONCLI.DsValidateSubnetNameA`
//!   - `@33 DsValidateSubnetNameW -> FWD:LOGONCLI.DsValidateSubnetNameW`
//! - Retail Windows 10 `logoncli.dll` (10.0.10240.18608, x64):
//!   - `DsValidateSubnetNameA` (`0x180014130`): returns `ERROR_INVALID_NAME`
//!     (123 / `0x7b`) on `NULL`, converts ANSI to UTF-16, delegates to
//!     `DsValidateSubnetNameW`.
//!   - `DsValidateSubnetNameW` (`0x180014180`): delegates to
//!     `NlParseSubnetString` (`0x1800176ec..0x180017d12`), retrying once with
//!     `WSAStartup`/`WSACleanup` only on `WSANOTINITIALISED` (`0x276d`).
//!   - `NlParseSubnetString` (`0x1800176ec`): enforces max length `0x8a` (138
//!     UTF-16 units including NUL, i.e. 137 chars), requires `'/'`, selects
//!     IPv6 (`max_bits = 128`) iff `':'` is present in the input string else
//!     IPv4 (`max_bits = 32`), requires canonical decimal prefix length in
//!     `1..=max_bits` (`_ultow_s` round-trip match; rejects `0`, leading zeros,
//!     signs, whitespace, trailing chars), requires canonical address text
//!     (`_wcsicmp` match against `WSAAddressToStringW` / `RtlIpv*AddressToStringExW`),
//!     and enforces zero host bits beyond the prefix mask; for IPv4 also
//!     rejects all-zero (`addr == 0`) and all-one (`addr == mask`, using the
//!     network-order mask table at `0x180031c50`) subnet addresses.
//! - Windows SDK / MinGW-w64 `dsgetdc.h` and `lib32/netapi32.def`
//!   (`DsValidateSubnetNameW@4`, `DsValidateSubnetNameA@4`).
//! - Wine 12 `dlls/netapi32/netapi32.spec` line 21 (`@ stub DsValidateSubnetName`):
//!   unsuffixed export follows the same UTF-16 alias convention as
//!   `DsGetDcNext` -> `DsGetDcNextW` and `DsGetDcClose` -> `DsGetDcCloseW`
//!   in `crates/win32-rt/src/misc/netapi32.rs`.
//!
//! Withheld exports (intentionally left unresolved — no genuine positive path):
//! - `DsAddressToSiteNames`, `DsAddressToSiteNamesEx`, `DsGetDcSiteCoverage`:
//!   - Retail `netapi32.dll` (10.0.17763.1) exports only `A`/`W` variants
//!     (`@7`/`@10`, `@8`/`@9`, `@24`/`@25`) forwarded to `logoncli.dll`;
//!     `logoncli.dll` (`0x180013090`, `0x180012df0`, `0x180013e40`) performs no
//!     local lookup and unconditionally calls `NdrClientCall3` for `[MS-NRPC]`
//!     opnums `0x21` (33 `DsrAddressToSiteNamesW`), `0x25` (37
//!     `DsrAddressToSiteNamesExW`), and `0x26` (38 `DsrGetDcSiteCoverageW`),
//!     returning `ERROR_INVALID_PARAMETER` (87) on `EntryCount == 0`.
//!   - Retail `netlogon.dll` (10.0.16299.1653) server handlers (`0x1800544e0`,
//!     `0x180054070`, `0x180054700`) immediately check
//!     `NlGlobalMemberWorkstation` (`0x1800c3af8`) and return
//!     `ERROR_NOT_SUPPORTED` (50 / `0x32`) on any non-Domain-Controller
//!     (workstations and member servers). Even on a DC, subnet-to-site and
//!     site-coverage results come from Active Directory NTDS (`CN=Sites` /
//!     `CN=Subnets`), not standalone workstation state.
//!   - The guest runtime is strictly a standalone workstation
//!     (`DSROLE_ROLE_STANDALONE_WORKSTATION` in `dsrole.rs`; `DsGetSiteName*`
//!     returns `ERROR_NO_SITENAME`; `DsGetDcName*` returns
//!     `ERROR_NO_SUCH_DOMAIN`) with no guest AD DC, NTDS store, or network RPC.
//!     Providing these three without host/network access or manufactured DC
//!     data would be failure-only, so they remain unresolved.

use crate::kernel32::memory::read_terminated_bytes;
use crate::ntdll::{
    RtlIpv4AddressToStringExW, RtlIpv4StringToAddressW, RtlIpv6AddressToStringExW,
    RtlIpv6StringToAddressW, STATUS_SUCCESS,
};
use crate::teb;
use crate::types::err::{ERROR_INVALID_NAME, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS};
use crate::types::{DWORD, LPCSTR, LPCWSTR};
use std::ptr::null;

/// Retail `NlParseSubnetString` maximum buffer size in UTF-16 units, including
/// the terminating NUL (`0x8a` = 138, so at most 137 characters excluding NUL).
const MAX_SUBNET_UNITS: usize = 0x8a;

/// Retail `NlParseSubnetString` canonical string buffer capacity (`0x46` = 70
/// UTF-16 units, sufficient for any canonical IPv4 or IPv6 address + NUL).
const CANON_BUF_UNITS: usize = 0x46;

fn with_preserved_last_error<R>(f: impl FnOnce() -> R) -> R {
    let saved = (!teb::current_raw().is_null()).then(teb::last_error);
    let result = f();
    if let Some(err) = saved {
        teb::set_last_error(err);
    }
    result
}

/// Parse a canonical decimal prefix bit count in `1..=max_bits`.
/// Mirrors `wcstoul(bits, &end, 10)` + `*end == 0` + `_ultow_s` equality check:
/// rejects empty strings, `0`, values `> max_bits`, leading zeros (`08`),
/// signs (`+8`), whitespace, and trailing characters.
fn parse_canonical_bit_count(bits: &[u8], max_bits: u32) -> Option<u32> {
    if bits.is_empty() || bits.len() > 3 {
        return None;
    }
    // Canonical positive base-10 integer never starts with '0'.
    if bits[0] == b'0' || !bits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut value = 0u32;
    for &b in bits {
        value = value * 10 + u32::from(b - b'0');
    }
    (1..=max_bits).contains(&value).then_some(value)
}

fn eq_ascii_wide_ci(ascii: &[u8], wide: &[u16]) -> bool {
    ascii.len() == wide.len()
        && ascii.iter().zip(wide).all(|(&a, &w)| {
            u8::try_from(w)
                .map(|b| a.eq_ignore_ascii_case(&b))
                .unwrap_or(false)
        })
}

/// Core stateless validator matching `logoncli.dll!NlParseSubnetString`.
fn validate_ascii_subnet(input: &[u8]) -> DWORD {
    if input.is_empty() || input.len() >= MAX_SUBNET_UNITS {
        return ERROR_INVALID_NAME;
    }
    let Some(slash) = input.iter().position(|&b| b == b'/') else {
        return ERROR_INVALID_NAME;
    };
    let addr_bytes = &input[..slash];
    let bits_bytes = &input[slash + 1..];
    if addr_bytes.is_empty() {
        return ERROR_INVALID_NAME;
    }

    // Retail checks `wcschr(SubnetName, L':')` on the full original string.
    let is_v6 = input.contains(&b':');
    let max_bits = if is_v6 { 128u32 } else { 32u32 };
    let Some(bit_count) = parse_canonical_bit_count(bits_bytes, max_bits) else {
        return ERROR_INVALID_NAME;
    };

    // Build NUL-terminated UTF-16 copy of the address prefix on the stack.
    let mut addr_wide = [0u16; MAX_SUBNET_UNITS];
    for (dst, &b) in addr_wide.iter_mut().zip(addr_bytes.iter()) {
        *dst = u16::from(b);
    }
    addr_wide[addr_bytes.len()] = 0;

    let mut canon_buf = [0u16; CANON_BUF_UNITS];
    let mut canon_len = CANON_BUF_UNITS as u32;
    let mut term = null();

    if !is_v6 {
        let mut ip4 = [0u8; 4];
        let parse_st = unsafe {
            RtlIpv4StringToAddressW(addr_wide.as_ptr(), 1, &mut term, &mut ip4)
        };
        if parse_st != STATUS_SUCCESS
            || term != unsafe { addr_wide.as_ptr().add(addr_bytes.len()) }
        {
            return ERROR_INVALID_NAME;
        }
        let fmt_st = unsafe {
            RtlIpv4AddressToStringExW(&ip4, 0, canon_buf.as_mut_ptr(), &mut canon_len)
        };
        if fmt_st != STATUS_SUCCESS || canon_len == 0 || (canon_len as usize) > CANON_BUF_UNITS {
            return ERROR_INVALID_NAME;
        }
        let canon = &canon_buf[..(canon_len as usize - 1)];
        if !eq_ascii_wide_ci(addr_bytes, canon) {
            return ERROR_INVALID_NAME;
        }

        // Network-byte-order mask matching retail table at logoncli.dll 0x180031c50.
        let addr_be = u32::from_be_bytes(ip4);
        let mask_be = u32::MAX << (32 - bit_count);
        // Reject non-zero host bits, all-zero subnet address, and all-one network address.
        if (addr_be & !mask_be) != 0 || addr_be == 0 || addr_be == mask_be {
            return ERROR_INVALID_NAME;
        }
        ERROR_SUCCESS
    } else {
        let mut ip6 = [0u8; 16];
        let parse_st = unsafe { RtlIpv6StringToAddressW(addr_wide.as_ptr(), &mut term, &mut ip6) };
        if parse_st != STATUS_SUCCESS
            || term != unsafe { addr_wide.as_ptr().add(addr_bytes.len()) }
        {
            return ERROR_INVALID_NAME;
        }
        let fmt_st = unsafe {
            RtlIpv6AddressToStringExW(&ip6, 0, 0, canon_buf.as_mut_ptr(), &mut canon_len)
        };
        if fmt_st != STATUS_SUCCESS || canon_len == 0 || (canon_len as usize) > CANON_BUF_UNITS {
            return ERROR_INVALID_NAME;
        }
        let canon = &canon_buf[..(canon_len as usize - 1)];
        if !eq_ascii_wide_ci(addr_bytes, canon) {
            return ERROR_INVALID_NAME;
        }

        // Retail IPv6 host-bit check (`logoncli.dll` 0x180017bc7..0x180017c3b):
        // verify all bits after `bit_count` are zero (all-zero and all-one
        // IPv6 prefixes are permitted by retail Windows).
        let mut byte_idx = (bit_count >> 3) as usize;
        let rem_bits = (bit_count & 7) as u8;
        if rem_bits != 0 {
            if (ip6[byte_idx] << rem_bits) != 0 {
                return ERROR_INVALID_NAME;
            }
            byte_idx += 1;
        }
        if ip6[byte_idx..].iter().any(|&b| b != 0) {
            return ERROR_INVALID_NAME;
        }
        ERROR_SUCCESS
    }
}

fn validate_wide_guest(subnet_name: LPCWSTR) -> DWORD {
    if subnet_name.is_null() {
        return ERROR_INVALID_NAME;
    }
    let raw = match read_terminated_bytes::<2>(subnet_name as usize, MAX_SUBNET_UNITS) {
        Ok(bytes) => bytes,
        Err(ERROR_NOT_ENOUGH_MEMORY) => return ERROR_NOT_ENOUGH_MEMORY,
        Err(_) => return ERROR_INVALID_NAME,
    };
    let mut ascii = [0u8; MAX_SUBNET_UNITS];
    let mut len = 0usize;
    for chunk in raw.chunks_exact(2) {
        let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if unit > 0x7f || len >= MAX_SUBNET_UNITS {
            return ERROR_INVALID_NAME;
        }
        ascii[len] = unit as u8;
        len += 1;
    }
    validate_ascii_subnet(&ascii[..len])
}

fn validate_ansi_guest(subnet_name: LPCSTR) -> DWORD {
    if subnet_name.is_null() {
        return ERROR_INVALID_NAME;
    }
    let raw = match read_terminated_bytes::<1>(subnet_name as usize, MAX_SUBNET_UNITS) {
        Ok(bytes) => bytes,
        Err(ERROR_NOT_ENOUGH_MEMORY) => return ERROR_NOT_ENOUGH_MEMORY,
        Err(_) => return ERROR_INVALID_NAME,
    };
    if raw.len() >= MAX_SUBNET_UNITS || raw.iter().any(|&b| b > 0x7f) {
        return ERROR_INVALID_NAME;
    }
    validate_ascii_subnet(&raw)
}

// ---------------------------------------------------------------------------
// Exported Win64 entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DsValidateSubnetNameW(subnet_name: LPCWSTR) -> DWORD {
    with_preserved_last_error(|| validate_wide_guest(subnet_name))
}

pub unsafe extern "win64" fn DsValidateSubnetNameA(subnet_name: LPCSTR) -> DWORD {
    with_preserved_last_error(|| validate_ansi_guest(subnet_name))
}

pub unsafe extern "win64" fn DsValidateSubnetName(subnet_name: LPCWSTR) -> DWORD {
    unsafe { DsValidateSubnetNameW(subnet_name) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::strings::to_wide_z;
    use std::ptr::{copy_nonoverlapping, null_mut};

    const GUARD_STRIDE: usize = 0x4000;

    fn call_all_variants(text: &str) -> (DWORD, DWORD, DWORD) {
        let wide = to_wide_z(text);
        let mut ansi = Vec::with_capacity(text.len() + 1);
        ansi.extend_from_slice(text.as_bytes());
        ansi.push(0);
        unsafe {
            (
                DsValidateSubnetName(wide.as_ptr()),
                DsValidateSubnetNameW(wide.as_ptr()),
                DsValidateSubnetNameA(ansi.as_ptr()),
            )
        }
    }

    #[test]
    fn ipv4_and_ipv6_valid_and_invalid_match_retail_logoncli() {
        let saved_err = teb::last_error();
        teb::set_last_error(0x1240_55AA);

        let valid = [
            // IPv4 valid across prefix widths 2..=32
            "64.0.0.0/2",
            "128.0.0.0/2",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "192.168.0.0/16",
            "192.168.1.0/24",
            "192.168.1.128/25",
            "192.168.1.252/30",
            "192.168.1.254/31",
            "192.168.1.1/32",
            "0.0.0.1/32",
            "255.255.255.254/32",
            // IPv6 valid (including uppercase canonical hex, ::/N, ffff::/16, partial byte masks, IPv4-mapped)
            "2001:db8::/32",
            "2001:DB8::/32",
            "2001:Db8:AbCd:12::/64",
            "2001:db8:8000::/33",
            "2001:db8::1/128",
            "fe80::/10",
            "fc00::/7",
            "8000::/1",
            "::/1",
            "::/64",
            "::/128",
            "ffff::/16",
            "::ffff:192.0.2.0/120",
            "2001:db8:0:1:2:3:4:5/128",
            "2001:db8:0:1:2:3:4:0/112",
        ];
        for s in valid {
            assert_eq!(
                call_all_variants(s),
                (ERROR_SUCCESS, ERROR_SUCCESS, ERROR_SUCCESS),
                "expected valid subnet: {s}"
            );
        }

        let invalid = [
            // Structural / missing / empty / bit-count errors
            "",
            "/",
            "/8",
            "10.0.0.0",
            "10.0.0.0/",
            "10.0.0.0/0",
            "10.0.0.0/33",
            "10.0.0.0/128",
            "10.0.0.0/08",
            "10.0.0.0/+8",
            "10.0.0.0/-8",
            "10.0.0.0/ 8",
            "10.0.0.0/8 ",
            "10.0.0.0/8/8",
            "10.0.0.0/8x",
            "2001:db8::",
            "2001:db8::/",
            "2001:db8::/0",
            "2001:db8::/129",
            "2001:db8::/032",
            "2001:db8::/+32",
            "2001:db8::/32 ",
            "::/0",
            // Non-canonical IPv4
            "010.0.0.0/8",
            "10.0/16",
            "10.0.0/24",
            "0x0a.0.0.0/8",
            " 10.0.0.0/8",
            "10.0.0.0 /8",
            "256.0.0.0/8",
            "10.0.0.0./8",
            "192.0.2.0:80/24",
            // IPv4 host bits set
            "10.0.0.1/8",
            "192.168.1.1/24",
            "192.168.1.129/25",
            "172.17.0.0/12",
            "1.0.0.0/1",
            // IPv4 all-zero and all-one network addresses (retail 0x180017b85..0x180017b8b)
            "0.0.0.0/1",
            "128.0.0.0/1",
            "0.0.0.0/2",
            "192.0.0.0/2",
            "0.0.0.0/8",
            "255.0.0.0/8",
            "255.255.255.0/24",
            "0.0.0.0/32",
            "255.255.255.255/32",
            // Non-canonical IPv6 / ports / scopes
            "2001:0db8::/32",
            "2001:db8:0:0:0:0:0:0/32",
            "2001:db8:0:0::/32",
            "2001:db8::1:2:3:4:5/128",
            "0:0:0:0:0:0:0:0/64",
            "[2001:db8::]:80/32",
            "fe80::%1/64",
            " 2001:db8::/32",
            "2001:db8:: /32",
            ":::/32",
            "1:2:3:4:5:6:7:8:/128",
            // IPv6 host bits set
            "2001:db8::1/64",
            "2001:db8:1::/32",
            "2001:db8:4000::/33",
            "2001:db8:8000::/32",
            "::1/127",
            "::ffff:192.0.2.1/120",
            "fe80::1/10",
            "fc80::/7",
        ];
        for s in invalid {
            assert_eq!(
                call_all_variants(s),
                (ERROR_INVALID_NAME, ERROR_INVALID_NAME, ERROR_INVALID_NAME),
                "expected invalid subnet: {s}"
            );
        }

        // Overlong input (> 137 chars) and non-ASCII inputs are rejected cleanly.
        let overlong = format!("10.0.0.0/{}", "8".repeat(140));
        assert_eq!(
            call_all_variants(&overlong),
            (ERROR_INVALID_NAME, ERROR_INVALID_NAME, ERROR_INVALID_NAME)
        );
        let non_ascii_w: Vec<u16> = vec![b'1' as u16, 0x00E9, b'/' as u16, b'8' as u16, 0];
        let non_ascii_a: [u8; 5] = [b'1', 0xE9, b'/', b'8', 0];
        unsafe {
            assert_eq!(DsValidateSubnetName(non_ascii_w.as_ptr()), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetNameW(non_ascii_w.as_ptr()), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetNameA(non_ascii_a.as_ptr()), ERROR_INVALID_NAME);
        }

        assert_eq!(teb::last_error(), 0x1240_55AA);
        teb::set_last_error(saved_err);
    }

    #[test]
    fn null_unaligned_guard_pages_and_concurrency() {
        unsafe {
            let saved_err = teb::last_error();
            teb::set_last_error(0x0124_BEEF);

            // NULL and low unmapped pointers never trap and preserve LastError.
            assert_eq!(DsValidateSubnetName(null()), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetNameW(null()), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetNameA(null()), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetName(0x1000usize as LPCWSTR), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetNameW(0x1000usize as LPCWSTR), ERROR_INVALID_NAME);
            assert_eq!(DsValidateSubnetNameA(0x1000usize as LPCSTR), ERROR_INVALID_NAME);

            // Unaligned UTF-16LE (odd byte offset +1) and ANSI buffers with canary bytes.
            let wide_src = to_wide_z("2001:db8::/32");
            let mut wide_raw = [0xA5u8; 64];
            let wide_bytes = wide_src.len() * 2;
            copy_nonoverlapping(wide_src.as_ptr().cast::<u8>(), wide_raw.as_mut_ptr().add(1), wide_bytes);
            assert_eq!(
                DsValidateSubnetName(wide_raw.as_ptr().add(1).cast::<u16>()),
                ERROR_SUCCESS
            );
            assert_eq!(
                DsValidateSubnetNameW(wide_raw.as_ptr().add(1).cast::<u16>()),
                ERROR_SUCCESS
            );
            assert_eq!((wide_raw[0], wide_raw[1 + wide_bytes]), (0xA5, 0xA5));

            let ansi_src = b"192.168.10.0/24\0";
            let mut ansi_raw = [0x5Au8; 40];
            copy_nonoverlapping(ansi_src.as_ptr(), ansi_raw.as_mut_ptr().add(1), ansi_src.len());
            assert_eq!(DsValidateSubnetNameA(ansi_raw.as_ptr().add(1)), ERROR_SUCCESS);
            assert_eq!((ansi_raw[0], ansi_raw[1 + ansi_src.len()]), (0x5A, 0x5A));

            // 0x4000-stride guard pages:
            //   page 0: RW (contains string flush against boundary, then unterminated straddle)
            //   page 1: NOACCESS guard
            let pair = VirtualAlloc(
                null_mut(),
                GUARD_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pair.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(
                    pair.add(GUARD_STRIDE).cast(),
                    GUARD_STRIDE,
                    PAGE_NOACCESS,
                    &mut old_prot
                ),
                0
            );

            // Direct NOACCESS pointer -> ERROR_INVALID_NAME.
            assert_eq!(
                DsValidateSubnetName(pair.add(GUARD_STRIDE).cast::<u16>()),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                DsValidateSubnetNameA(pair.add(GUARD_STRIDE)),
                ERROR_INVALID_NAME
            );

            // Terminated UTF-16LE string ending right at the page boundary -> ERROR_SUCCESS.
            let flush_w = to_wide_z("10.0.0.0/8");
            let flush_w_bytes = flush_w.len() * 2;
            let flush_w_ptr = pair.add(GUARD_STRIDE - flush_w_bytes);
            copy_nonoverlapping(flush_w.as_ptr().cast::<u8>(), flush_w_ptr, flush_w_bytes);
            assert_eq!(DsValidateSubnetName(flush_w_ptr.cast::<u16>()), ERROR_SUCCESS);
            assert_eq!(DsValidateSubnetNameW(flush_w_ptr.cast::<u16>()), ERROR_SUCCESS);

            // Terminated ANSI string ending right at the page boundary -> ERROR_SUCCESS.
            let flush_a = b"10.0.0.0/8\0";
            let flush_a_ptr = pair.add(GUARD_STRIDE - flush_a.len());
            copy_nonoverlapping(flush_a.as_ptr(), flush_a_ptr, flush_a.len());
            assert_eq!(DsValidateSubnetNameA(flush_a_ptr), ERROR_SUCCESS);

            // Unterminated UTF-16LE string straddling into PAGE_NOACCESS -> ERROR_INVALID_NAME.
            let unterm_w: Vec<u16> = "10.0.0.0/8".encode_utf16().collect();
            let unterm_w_bytes = unterm_w.len() * 2;
            let unterm_w_ptr = pair.add(GUARD_STRIDE - unterm_w_bytes);
            copy_nonoverlapping(unterm_w.as_ptr().cast::<u8>(), unterm_w_ptr, unterm_w_bytes);
            assert_eq!(
                DsValidateSubnetName(unterm_w_ptr.cast::<u16>()),
                ERROR_INVALID_NAME
            );

            // Unterminated ANSI string straddling into PAGE_NOACCESS -> ERROR_INVALID_NAME.
            let unterm_a = b"10.0.0.0/8";
            let unterm_a_ptr = pair.add(GUARD_STRIDE - unterm_a.len());
            copy_nonoverlapping(unterm_a.as_ptr(), unterm_a_ptr, unterm_a.len());
            assert_eq!(DsValidateSubnetNameA(unterm_a_ptr), ERROR_INVALID_NAME);

            // Read-only page input -> ERROR_SUCCESS (proves input is never mutated).
            let ro_w = to_wide_z("2001:db8::/32");
            copy_nonoverlapping(ro_w.as_ptr().cast::<u8>(), pair, ro_w.len() * 2);
            assert_ne!(
                VirtualProtect(pair.cast(), GUARD_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(DsValidateSubnetName(pair.cast::<u16>()), ERROR_SUCCESS);
            assert_ne!(VirtualFree(pair.cast(), 0, MEM_RELEASE), 0);

            assert_eq!(teb::last_error(), 0x0124_BEEF);
            teb::set_last_error(saved_err);
        }

        // Stateless multi-threaded reentrancy check.
        let handles: Vec<_> = (0..4)
            .map(|tid| {
                std::thread::spawn(move || {
                    for iter in 0..64u32 {
                        let ok = if (tid + iter) % 2 == 0 {
                            "10.0.0.0/8"
                        } else {
                            "2001:db8::/32"
                        };
                        let bad = if (tid + iter) % 2 == 0 {
                            "255.0.0.0/8"
                        } else {
                            "2001:db8::1/64"
                        };
                        assert_eq!(
                            call_all_variants(ok),
                            (ERROR_SUCCESS, ERROR_SUCCESS, ERROR_SUCCESS)
                        );
                        assert_eq!(
                            call_all_variants(bad),
                            (ERROR_INVALID_NAME, ERROR_INVALID_NAME, ERROR_INVALID_NAME)
                        );
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }
}
